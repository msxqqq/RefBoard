use serde::Serialize;
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
use windows_sys::{Win32::Networking::WinHttp::*, core::w};

const GITHUB: &str = "https://github.com";
const RELEASES: &str = "/msxqqq/RefBoard/releases";

#[derive(Serialize)]
pub struct Notice {
    version: String,
    url: String,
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
}
