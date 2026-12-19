//! System clipboard integration for copied media.
//!
//! Copying material puts the real files (CF_HDROP) on the Windows clipboard so
//! other applications receive an image, GIF or video file instead of a
//! flattened screenshot. Copying inside RefBoard keeps using the in-memory
//! item clipboard; the clipboard sequence number tells the two cases apart and
//! also lets another RefBoard window paste the files as real assets.
use crate::{Result, Store};
use std::{
    collections::HashSet,
    ffi::c_void,
    fs::{self, File},
    io::Write,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::GlobalFree,
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
            OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    },
    UI::Shell::DragQueryFileW,
};
const CF_HDROP: u32 = 15;
const CF_UNICODETEXT: u32 = 13;

/// Current Windows clipboard sequence number. It changes whenever any process
/// replaces the clipboard, so an in-app copy is still current only while the
/// number matches the one recorded after writing it.
pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Paths from a CF_HDROP file list currently on the clipboard.
pub fn files() -> Vec<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    let mut paths = vec![];
    // The clipboard owns the drop handle. Copy the paths while it remains open.
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return paths;
        }
        let h = GetClipboardData(CF_HDROP);
        if !h.is_null() {
            for i in 0..DragQueryFileW(h, u32::MAX, null_mut(), 0) {
                let size = DragQueryFileW(h, i, null_mut(), 0);
                if !(1..=32767).contains(&size) {
                    continue;
                }
                let mut buf = vec![0; size as usize + 1];
                if DragQueryFileW(h, i, buf.as_mut_ptr(), size + 1) == size {
                    paths.push(PathBuf::from(OsString::from_wide(&buf[..size as usize])));
                }
            }
        }
        CloseClipboard();
    }
    paths
}

struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn alloc_global(bytes: &[u8]) -> Result<*mut c_void> {
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
        if handle.is_null() {
            return Err("无法分配剪贴板内存".into());
        }
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            GlobalFree(handle);
            return Err("无法写入剪贴板内存".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
        GlobalUnlock(handle);
        Ok(handle)
    }
}

/// DROPFILES header + a double-NUL-terminated UTF-16 file list.
fn dropfiles_payload(paths: &[PathBuf]) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&20u32.to_le_bytes()); // pFiles: offset to the list
    data.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    data.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    data.extend_from_slice(&0i32.to_le_bytes()); // fNC
    data.extend_from_slice(&1i32.to_le_bytes()); // fWide
    for path in paths {
        for unit in path.as_os_str().encode_wide() {
            data.extend_from_slice(&unit.to_le_bytes());
        }
        data.extend_from_slice(&[0, 0]);
    }
    data.extend_from_slice(&[0, 0]);
    data
}

fn safe_name(name: &str, ext: &str, id: u64, used: &mut HashSet<String>) -> String {
    let raw = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut clean: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    clean = clean.trim().trim_end_matches(['.', ' ']).to_string();
    if clean.is_empty() {
        clean = format!("asset-{id}");
    }
    let path = Path::new(&clean);
    let mut stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("asset")
        .to_string();
    if stem.chars().count() > 80 {
        stem = stem.chars().take(80).collect();
    }
    let mut suffix = path
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(|s| format!(".{s}"))
        .unwrap_or_default();
    if suffix.is_empty() && !ext.is_empty() {
        suffix = format!(".{ext}");
    }
    let mut candidate = format!("{stem}{suffix}");
    let mut n = 2;
    while used.contains(&candidate.to_lowercase()) {
        candidate = format!("{stem} ({n}){suffix}");
        n += 1;
    }
    used.insert(candidate.to_lowercase());
    candidate
}

/// Remove old materialised copies. Recent copies are kept because another
/// RefBoard window may still reference their files after pasting the CF_HDROP
/// list, and external applications may paste them later.
pub fn trim(base: &Path, max_age: Duration) {
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|time| now.duration_since(time).ok())
            .is_some_and(|age| age > max_age);
        if old {
            let _ = fs::remove_dir_all(path);
        }
    }
}

/// Materialise the selected assets into a temporary folder, then replace the
/// Windows clipboard with a CF_HDROP list. Text-only copies put plain text on
/// the clipboard. A private marker format lets RefBoard identify its own copy.
pub fn copy_assets(
    store: &Store,
    assets: &[u64],
    text: Option<&str>,
    token: &str,
    base: &Path,
) -> Result<u32> {
    let mut media = Vec::new();
    {
        let guard = store.lock().unwrap();
        let mut seen = HashSet::new();
        for id in assets {
            if seen.insert(*id)
                && let Some(m) = guard.get(id)
            {
                media.push(m.clone());
            }
        }
    }
    let text = text.filter(|text| !text.is_empty());
    let dir_name: String = token
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = base.join(dir_name);
    let mut paths = Vec::new();
    if !media.is_empty() {
        fs::create_dir_all(&dir)?;
        let mut used = HashSet::new();
        for m in media {
            let name = safe_name(&m.info.name, &m.info.ext, m.info.id, &mut used);
            let path = dir.join(name);
            let mut file = File::create(&path)?;
            m.copy(0, m.info.size, &mut file)?;
            file.flush()?;
            paths.push(path);
        }
    }
    let text = if paths.is_empty() { text } else { None };
    let result = (|| -> Result<u32> {
        let mut opened = false;
        for _ in 0..30 {
            unsafe {
                if OpenClipboard(null_mut()) != 0 {
                    opened = true;
                    break;
                }
            }
            thread::sleep(Duration::from_millis(15));
        }
        if !opened {
            return Err("系统剪贴板正被占用，请稍后重试".into());
        }
        let guard = ClipboardGuard;
        unsafe {
            if EmptyClipboard() == 0 {
                return Err("无法清空系统剪贴板".into());
            }
            if !paths.is_empty() {
                let payload = dropfiles_payload(&paths);
                let handle = alloc_global(&payload)?;
                if SetClipboardData(CF_HDROP, handle).is_null() {
                    GlobalFree(handle);
                    return Err("无法写入剪贴板文件列表".into());
                }
            }
            if let Some(text) = text {
                let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
                let mut bytes = Vec::with_capacity(units.len() * 2);
                for unit in units {
                    bytes.extend_from_slice(&unit.to_le_bytes());
                }
                let handle = alloc_global(&bytes)?;
                if SetClipboardData(CF_UNICODETEXT, handle).is_null() {
                    GlobalFree(handle);
                    return Err("无法写入剪贴板文字".into());
                }
            }
            let format = RegisterClipboardFormatW(wide("RefBoardClipboard").as_ptr());
            if format != 0 {
                let handle = alloc_global(token.as_bytes())?;
                if SetClipboardData(format, handle).is_null() {
                    GlobalFree(handle);
                }
            }
            drop(guard);
            Ok(GetClipboardSequenceNumber())
        }
    })();
    match result {
        Ok(seq) => Ok(seq),
        Err(error) => {
            if !paths.is_empty() {
                let _ = fs::remove_dir_all(&dir);
            }
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropfiles_payload_is_a_wide_double_terminated_list() {
        let paths = vec![PathBuf::from(r"C:\临时\a.gif"), PathBuf::from(r"D:\b.mp4")];
        let data = dropfiles_payload(&paths);
        assert_eq!(u32::from_le_bytes(data[..4].try_into().unwrap()), 20);
        assert_eq!(i32::from_le_bytes(data[16..20].try_into().unwrap()), 1);
        let units: Vec<u16> = data[20..]
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        let end = units.iter().position(|&u| u == 0).unwrap();
        assert_eq!(String::from_utf16(&units[..end]).unwrap(), r"C:\临时\a.gif");
        let rest = &units[end + 1..];
        let end2 = rest.iter().position(|&u| u == 0).unwrap();
        assert_eq!(String::from_utf16(&rest[..end2]).unwrap(), r"D:\b.mp4");
        assert_eq!(&rest[end2..], &[0, 0]);
    }

    #[test]
    fn clipboard_file_names_are_sanitized_and_unique() {
        let mut used = HashSet::new();
        assert_eq!(safe_name("a/b:c?.gif", "gif", 1, &mut used), "b_c_.gif");
        assert_eq!(safe_name("b_c_.gif", "gif", 2, &mut used), "b_c_ (2).gif");
        assert_eq!(safe_name("..", "gif", 3, &mut used), "asset-3.gif");
        assert_eq!(
            safe_name("no-extension", "mp4", 4, &mut used),
            "no-extension.mp4"
        );
    }
}
