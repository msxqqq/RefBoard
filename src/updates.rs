use serde::Serialize;
use std::{
    ffi::c_void,
    fs::{self, File},
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::CloseHandle,
        Networking::WinHttp::*,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    },
    core::w,
};

const GITHUB: &str = "https://github.com";
const RELEASES: &str = "/msxqqq/RefBoard/releases";
const MAX_REDIRECTS: usize = 5;
const MIN_EXE_BYTES: u64 = 64 * 1024;
const MAX_EXE_BYTES: u64 = 96 * 1024 * 1024;

#[derive(Clone, Serialize)]
pub struct Notice {
    version: String,
    url: String,
}

impl Notice {
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Download this release's executable, accepting only the expected GitHub
    /// asset URL and its trusted GitHub content-delivery hosts.
    pub fn download(
        &self,
        target: &Path,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<(), String> {
        let mut url = url::Url::parse(&self.url).map_err(|_| "更新地址无效")?;
        if !trusted_asset(&url, &self.version) {
            return Err("更新地址无效".into());
        }
        let session = Handle::new(unsafe {
            WinHttpOpen(
                w!("RefBoard updater"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                null(),
                null(),
                0,
            )
        })
        .ok_or("无法初始化网络连接")?;
        if unsafe { WinHttpSetTimeouts(session.0, 10_000, 15_000, 15_000, 30_000) } == 0 {
            return Err("无法配置网络超时".into());
        }
        for _ in 0..=MAX_REDIRECTS {
            let host = url.host_str().ok_or("更新地址缺少主机名")?;
            let host: Vec<u16> = host.encode_utf16().chain([0]).collect();
            let path = match url.query() {
                Some(query) => format!("{}?{query}", url.path()),
                None => url.path().to_string(),
            };
            let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
            let connection = Handle::new(unsafe {
                WinHttpConnect(session.0, host.as_ptr(), 443, 0)
            })
            .ok_or("无法连接更新服务器")?;
            let request = Handle::new(unsafe {
                WinHttpOpenRequest(
                    connection.0,
                    w!("GET"),
                    path.as_ptr(),
                    null(),
                    null(),
                    null(),
                    WINHTTP_FLAG_SECURE,
                )
            })
            .ok_or("无法创建更新请求")?;
            let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            if unsafe {
                WinHttpSetOption(
                    request.0,
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    (&redirect_policy as *const u32).cast(),
                    size_of_val(&redirect_policy) as u32,
                )
            } == 0
                || unsafe {
                    WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0
                        || WinHttpReceiveResponse(request.0, null_mut()) == 0
                }
            {
                return Err("无法连接更新服务器".into());
            }
            let status = response_status(&request).ok_or("更新服务器未返回状态")?;
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let location = response_location(&request).ok_or("更新跳转地址缺失")?;
                url = url.join(&location).map_err(|_| "更新跳转地址无效")?;
                if !trusted_asset(&url, &self.version) {
                    return Err("更新地址跳转到了不受信任的站点".into());
                }
                continue;
            }
            if status != 200 {
                return Err(format!("更新服务器返回 HTTP {status}"));
            }
            let expected = response_length(&request);
            if let Some(length) = expected
                && !(MIN_EXE_BYTES..=MAX_EXE_BYTES).contains(&length)
            {
                return Err("更新文件大小异常".into());
            }
            progress(0, expected);
            let _ = fs::remove_file(target);
            let file = File::create(target).map_err(|e| format!("无法写入更新文件：{e}"))?;
            let mut file = BufWriter::new(file);
            let mut total = 0u64;
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                let mut available = 0u32;
                if unsafe { WinHttpQueryDataAvailable(request.0, &mut available) } == 0 {
                    drop(file);
                    let _ = fs::remove_file(target);
                    return Err("下载更新时网络中断".into());
                }
                if available == 0 {
                    break;
                }
                let want = available.min(buffer.len() as u32);
                let mut read = 0u32;
                if unsafe {
                    WinHttpReadData(request.0, buffer.as_mut_ptr().cast(), want, &mut read)
                } == 0
                {
                    drop(file);
                    let _ = fs::remove_file(target);
                    return Err("下载更新时网络中断".into());
                }
                if read == 0 {
                    break;
                }
                total += read as u64;
                if total > MAX_EXE_BYTES {
                    drop(file);
                    let _ = fs::remove_file(target);
                    return Err("更新文件过大".into());
                }
                if file.write_all(&buffer[..read as usize]).is_err() {
                    drop(file);
                    let _ = fs::remove_file(target);
                    return Err("无法保存更新文件".into());
                }
                progress(total, expected);
            }
            if file.flush().is_err() {
                drop(file);
                let _ = fs::remove_file(target);
                return Err("无法保存更新文件".into());
            }
            drop(file);
            if let Some(length) = expected
                && total != length
            {
                let _ = fs::remove_file(target);
                return Err("更新文件下载不完整".into());
            }
            if total < MIN_EXE_BYTES {
                let _ = fs::remove_file(target);
                return Err("更新文件不完整".into());
            }
            if !valid_windows_exe(target) {
                let _ = fs::remove_file(target);
                return Err("下载的更新文件不是有效的 Windows 程序".into());
            }
            return Ok(());
        }
        Err("更新地址重定向次数过多".into())
    }
}

pub fn check() -> Option<Notice> {
    const TIMEOUT_MS: i32 = 4_000;
    // Keep the session alive until the connection and its requests are closed.
    let session = Handle::new(unsafe {
        WinHttpOpen(
            w!("RefBoard update check"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        )
    })?;
    (unsafe { WinHttpSetTimeouts(session.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS) } != 0)
        .then_some(())?;
    let connection = Handle::new(unsafe { WinHttpConnect(session.0, w!("github.com"), 443, 0) })?;
    find_update(env!("CARGO_PKG_VERSION"), |path| {
        redirect(&connection, path)
    })
}

fn version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.');
    let mut version = [0; 3];
    for number in &mut version {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *number = part.parse().ok()?;
    }
    parts.next().is_none().then_some(version)
}

fn find_update(current: &str, redirect: impl Fn(&str) -> Option<String>) -> Option<Notice> {
    // GitHub's /latest path redirects to the latest published stable tag.
    let latest = redirect(&format!("{RELEASES}/latest"))?;
    let tag_path = latest.strip_prefix(GITHUB).unwrap_or(&latest);
    let tag = tag_path.strip_prefix(&format!("{RELEASES}/tag/v"))?;
    if version(tag)? <= version(current)? {
        return None;
    }
    let path = format!("{RELEASES}/download/v{tag}/RefBoard-v{tag}-windows-x64.exe");
    // Check that the executable exists without following the redirect or downloading it.
    let asset = url::Url::parse(&redirect(&path)?).ok()?;
    if asset.scheme() != "https"
        || !matches!(
            asset.host_str(),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        )
    {
        return None;
    }
    Some(Notice {
        version: format!("v{tag}"),
        url: format!("{GITHUB}{path}"),
    })
}

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Option<Self> {
        (!raw.is_null()).then(|| Self(raw))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn redirect(connection: &Handle, path: &str) -> Option<String> {
    let path: Vec<_> = path.encode_utf16().chain([0]).collect();
    let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    let mut status = 0u32;
    let mut status_size = size_of_val(&status) as u32;
    let mut location = [0u16; 4096];
    let mut location_size = size_of_val(&location) as u32;
    unsafe {
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("HEAD"),
            path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        if WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            (&redirect_policy as *const u32).cast(),
            size_of_val(&redirect_policy) as u32,
        ) == 0
            || WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.0, null_mut()) == 0
            || WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&mut status as *mut u32).cast(),
                &mut status_size,
                null_mut(),
            ) == 0
            || !matches!(status, 301 | 302 | 303 | 307 | 308)
            || WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_LOCATION,
                null(),
                location.as_mut_ptr().cast(),
                &mut location_size,
                null_mut(),
            ) == 0
        {
            return None;
        }
    }
    String::from_utf16(&location[..location_size as usize / size_of::<u16>()]).ok()
}

fn trusted_asset(url: &url::Url, version: &str) -> bool {
    if url.scheme() != "https" || url.port_or_known_default() != Some(443) {
        return false;
    }
    match url.host_str() {
        Some("github.com") => {
            let tag = version.strip_prefix('v').unwrap_or(version);
            url.path()
                == format!(
                    "/msxqqq/RefBoard/releases/download/v{tag}/RefBoard-v{tag}-windows-x64.exe"
                )
        }
        Some("release-assets.githubusercontent.com")
        | Some("objects.githubusercontent.com")
        | Some("github-releases.githubusercontent.com") => true,
        _ => false,
    }
}

fn response_status(request: &Handle) -> Option<u32> {
    let mut status = 0u32;
    let mut size = size_of_val(&status) as u32;
    (unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status as *mut u32).cast(),
            &mut size,
            null_mut(),
        )
    } != 0)
        .then_some(status)
}

fn response_location(request: &Handle) -> Option<String> {
    let mut location = [0u16; 4096];
    let mut size = size_of_val(&location) as u32;
    (unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_LOCATION,
            null(),
            location.as_mut_ptr().cast(),
            &mut size,
            null_mut(),
        )
    } != 0)
        .then(|| String::from_utf16(&location[..size as usize / size_of::<u16>()]).ok())
        .flatten()
}

fn response_length(request: &Handle) -> Option<u64> {
    let mut length = 0u64;
    let mut size = size_of_val(&length) as u32;
    (unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
            null(),
            (&mut length as *mut u64).cast(),
            &mut size,
            null_mut(),
        )
    } != 0)
        .then_some(length)
}

fn valid_windows_exe(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Ok(metadata) = file.metadata() else {
        return false;
    };
    let mut dos = [0u8; 64];
    if file.read_exact(&mut dos).is_err() || &dos[..2] != b"MZ" {
        return false;
    }
    let offset = u32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]) as u64;
    if offset + 4 > metadata.len() || file.seek(SeekFrom::Start(offset)).is_err() {
        return false;
    }
    let mut signature = [0u8; 4];
    file.read_exact(&mut signature).is_ok() && &signature == b"PE\0\0"
}

fn backup_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".old.{}", process::id()));
    exe.with_file_name(name)
}

/// Replace the running executable with a downloaded copy, then start the new
/// version. The child waits for this process to exit so the WebView and app
/// data are never opened by two versions at once.
pub fn install(staged: &Path) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| format!("无法定位当前程序：{e}"))?;
    let backup = backup_path(&current);
    fs::rename(&current, &backup).map_err(|e| format!("无法替换当前程序：{e}"))?;
    if let Err(error) = fs::rename(staged, &current) {
        let _ = fs::rename(&backup, &current);
        return Err(format!("无法安装更新：{error}"));
    }
    let mut command = Command::new(&current);
    command
        .args(std::env::args_os().skip(1))
        .env("REFBOARD_WAIT_PID", process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Err(error) = command.spawn() {
        let mut failed_name = current.file_name().unwrap_or_default().to_os_string();
        failed_name.push(format!(".failed.{}", process::id()));
        let failed = current.with_file_name(failed_name);
        let _ = fs::rename(&current, &failed);
        let _ = fs::rename(&backup, &current);
        let _ = fs::remove_file(&failed);
        return Err(format!("无法启动新版本：{error}"));
    }
    Ok(())
}

/// Called at startup by the freshly spawned version. Wait for the previous
/// process (which is using the renamed executable) to finish before opening
/// the shared WebView data directory.
pub fn wait_for_previous_process() {
    let Some(pid) = std::env::var("REFBOARD_WAIT_PID")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
    else {
        return;
    };
    unsafe { std::env::remove_var("REFBOARD_WAIT_PID") };
    if pid == process::id() {
        return;
    }
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if !handle.is_null() {
        unsafe {
            WaitForSingleObject(handle, 30_000);
            CloseHandle(handle);
        }
    }
}

/// Remove backups left by earlier self-updates. A backup still used by another
/// running window is left alone and can be cleaned up on a later launch.
pub fn cleanup_old() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let Some(name) = exe.file_name() else {
        return;
    };
    let base = format!("{}.old", name.to_string_lossy());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if file_name == base || file_name.starts_with(&format!("{base}.")) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CDN: &str = "https://release-assets.githubusercontent.com/asset";

    fn check_tag(tag: &str, asset: Option<&str>) -> Option<Notice> {
        find_update("0.1.9", |path| {
            if path == format!("{RELEASES}/latest") {
                Some(format!("{GITHUB}{RELEASES}/tag/{tag}"))
            } else {
                assert_eq!(
                    path,
                    format!("{RELEASES}/download/{tag}/RefBoard-{tag}-windows-x64.exe")
                );
                asset.map(str::to_owned)
            }
        })
    }

    #[test]
    fn offers_only_a_newer_stable_release() {
        assert!(matches!(
            check_tag("v0.1.10", Some(CDN)),
            Some(Notice { version, url })
                if version == "v0.1.10" && url.ends_with("/v0.1.10/RefBoard-v0.1.10-windows-x64.exe")
        ));
        assert!(check_tag("v0.1.9", Some(CDN)).is_none());
        assert!(check_tag("v0.1.8", Some(CDN)).is_none());
        assert!(check_tag("v0.2.0-beta.1", Some(CDN)).is_none());
    }

    #[test]
    fn stays_silent_without_a_verified_executable() {
        assert!(find_update("0.1.9", |_| None).is_none());
        assert!(check_tag("v1.0.0", None).is_none());
        assert!(check_tag("v1.0.0", Some("https://example.com/asset")).is_none());
    }

    #[test]
    fn downloads_only_trusted_release_urls() {
        let version = "v0.1.26";
        let valid = url::Url::parse(
            "https://github.com/msxqqq/RefBoard/releases/download/v0.1.26/RefBoard-v0.1.26-windows-x64.exe",
        )
        .unwrap();
        assert!(trusted_asset(&valid, version));
        assert!(trusted_asset(
            &url::Url::parse("https://release-assets.githubusercontent.com/asset").unwrap(),
            version
        ));
        for invalid in [
            "http://github.com/msxqqq/RefBoard/releases/download/v0.1.26/RefBoard-v0.1.26-windows-x64.exe",
            "https://example.com/asset",
            "https://github.com/msxqqq/RefBoard/releases/download/v0.1.25/RefBoard-v0.1.25-windows-x64.exe",
        ] {
            assert!(!trusted_asset(&url::Url::parse(invalid).unwrap(), version));
        }
    }

    #[test]
    fn validates_downloaded_pe_headers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update.exe");
        std::fs::write(&path, b"MZ").unwrap();
        assert!(!valid_windows_exe(&path));
        let mut pe = vec![0u8; 0x80];
        pe[0] = b'M';
        pe[1] = b'Z';
        pe[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        std::fs::write(&path, &pe).unwrap();
        assert!(valid_windows_exe(&path));
    }
}
