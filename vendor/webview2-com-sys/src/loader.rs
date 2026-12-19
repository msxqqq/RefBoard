//! Self-contained WebView2 loader.
//!
//! The normal webview2-com-sys build imports `WebView2Loader.dll` from disk and
//! therefore requires shipping that file next to RefBoard.exe (or static-link
//! it against the MSVC C++ runtime, which the GNU toolchain cannot do).
//! Instead, embed the official Microsoft x64 loader in the executable, write it
//! once to LocalAppData, and resolve the five loader entry points with
//! GetProcAddress. The executable then has no WebView2Loader.dll import.
use std::{ffi::c_void, fs, path::Path, sync::OnceLock};
use windows_core::{HRESULT, PCWSTR, PWSTR};

const DLL: &[u8] = include_bytes!("../x64/WebView2Loader.dll");
const E_FAIL: HRESULT = HRESULT(0x80004005u32 as i32);
const E_MODNOTFOUND: HRESULT = HRESULT(0x8007007Eu32 as i32);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

type CompareBrowserVersionsFn =
    unsafe extern "system" fn(PCWSTR, PCWSTR, *mut i32) -> HRESULT;
type CreateEnvironmentFn = unsafe extern "system" fn(*mut c_void) -> HRESULT;
type CreateEnvironmentWithOptionsFn =
    unsafe extern "system" fn(PCWSTR, PCWSTR, *mut c_void, *mut c_void) -> HRESULT;
type GetVersionFn = unsafe extern "system" fn(PCWSTR, *mut PWSTR) -> HRESULT;
type GetVersionWithOptionsFn =
    unsafe extern "system" fn(PCWSTR, *mut c_void, *mut PWSTR) -> HRESULT;

struct Api {
    compare_versions: CompareBrowserVersionsFn,
    create_environment: CreateEnvironmentFn,
    create_environment_with_options: CreateEnvironmentWithOptionsFn,
    get_version: GetVersionFn,
    get_version_with_options: GetVersionWithOptionsFn,
}

unsafe impl Send for Api {}
unsafe impl Sync for Api {}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| unsafe { load_api().ok() }).as_ref()
}

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn load_path(path: &Path) -> *mut c_void {
    let name = wide(path);
    unsafe { LoadLibraryW(name.as_ptr()) }
}

fn extract_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    // Versioned name avoids colliding with a loader already mapped by another
    // running RefBoard instance when the embedded loader is updated.
    Some(
        base.join("RefBoard")
            .join("Runtime")
            .join("WebView2Loader-0.39.1.dll"),
    )
}

unsafe fn load_api() -> Result<Api, ()> {
    let mut module = std::ptr::null_mut();
    // Existing installations may still have the DLL next to the executable;
    // prefer their copy when it loads, otherwise use the embedded loader.
    if let Ok(exe) = std::env::current_exe() {
        let beside = exe.with_file_name("WebView2Loader.dll");
        if beside.is_file() {
            module = load_path(&beside);
        }
    }
    if module.is_null() {
        if let Some(path) = extract_path() {
            let current = fs::read(&path).ok();
            if current.as_deref() != Some(DLL) {
                if let Some(dir) = path.parent() {
                    let _ = fs::create_dir_all(dir);
                }
                let temp = path.with_extension("dll.tmp");
                let _ = fs::remove_file(&path);
                if fs::write(&temp, DLL).is_ok() && fs::rename(&temp, &path).is_err() {
                    let _ = fs::remove_file(&temp);
                }
            }
            // Only load exactly the bytes embedded in this executable. If the
            // cache cannot be written, fail rather than run a tampered file.
            if fs::read(&path).ok().as_deref() == Some(DLL) {
                module = load_path(&path);
            }
        }
    }
    if module.is_null() {
        return Err(());
    }
    let symbol = |name: &[u8]| -> *mut c_void {
        unsafe { GetProcAddress(module, name.as_ptr()) }
    };
    let compare_versions = symbol(b"CompareBrowserVersions\0") as *const c_void;
    let create_environment = symbol(b"CreateCoreWebView2Environment\0") as *const c_void;
    let create_environment_with_options =
        symbol(b"CreateCoreWebView2EnvironmentWithOptions\0") as *const c_void;
    let get_version = symbol(b"GetAvailableCoreWebView2BrowserVersionString\0") as *const c_void;
    let get_version_with_options =
        symbol(b"GetAvailableCoreWebView2BrowserVersionStringWithOptions\0") as *const c_void;
    if [compare_versions, create_environment, create_environment_with_options, get_version, get_version_with_options]
        .iter()
        .any(|p| p.is_null())
    {
        return Err(());
    }
    Ok(Api {
        compare_versions: std::mem::transmute::<*const c_void, CompareBrowserVersionsFn>(
            compare_versions,
        ),
        create_environment: std::mem::transmute::<*const c_void, CreateEnvironmentFn>(
            create_environment,
        ),
        create_environment_with_options:
            std::mem::transmute::<*const c_void, CreateEnvironmentWithOptionsFn>(
                create_environment_with_options,
            ),
        get_version: std::mem::transmute::<*const c_void, GetVersionFn>(get_version),
        get_version_with_options:
            std::mem::transmute::<*const c_void, GetVersionWithOptionsFn>(
                get_version_with_options,
            ),
    })
}

pub(crate) unsafe fn compare_browser_versions(
    version1: PCWSTR,
    version2: PCWSTR,
    result: *mut i32,
) -> HRESULT {
    match api() {
        Some(api) => unsafe { (api.compare_versions)(version1, version2, result) },
        None => E_MODNOTFOUND,
    }
}

pub(crate) unsafe fn create_environment(handler: *mut c_void) -> HRESULT {
    match api() {
        Some(api) => unsafe { (api.create_environment)(handler) },
        None => E_MODNOTFOUND,
    }
}

pub(crate) unsafe fn create_environment_with_options(
    browser_folder: PCWSTR,
    user_data_folder: PCWSTR,
    options: *mut c_void,
    handler: *mut c_void,
) -> HRESULT {
    match api() {
        Some(api) => unsafe {
            (api.create_environment_with_options)(browser_folder, user_data_folder, options, handler)
        },
        None => E_MODNOTFOUND,
    }
}

pub(crate) unsafe fn get_version(folder: PCWSTR, version: *mut PWSTR) -> HRESULT {
    match api() {
        Some(api) => unsafe { (api.get_version)(folder, version) },
        None => E_MODNOTFOUND,
    }
}

pub(crate) unsafe fn get_version_with_options(
    folder: PCWSTR,
    options: *mut c_void,
    version: *mut PWSTR,
) -> HRESULT {
    match api() {
        Some(api) => unsafe { (api.get_version_with_options)(folder, options, version) },
        None => E_MODNOTFOUND,
    }
}

#[allow(dead_code)]
fn _keep_e_fail() -> HRESULT {
    E_FAIL
}
