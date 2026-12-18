//! PureRef 2 stores the first SQLite pages at the end of its file. Give
//! SQLite a read-only view of those bytes in their logical order. Each
//! connection owns an Arc to the exact file opened during scene import.
use crate::Result;
use rusqlite::{Connection, OpenFlags, ffi::*};
use std::{
    cell::Cell,
    ffi::{c_char, c_void},
    fs::File,
    os::windows::fs::FileExt,
    ptr,
    sync::{Arc, OnceLock},
};

use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::{Foundation::CloseHandle, System::Memory::*};
struct View(MEMORY_MAPPED_VIEW_ADDRESS);
// The file was opened without write sharing or is a private snapshot.
// All readers use the same read-only view until the last Arc is dropped.
unsafe impl Send for View {}
unsafe impl Sync for View {}
impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.0);
        }
    }
}

pub struct PurFile {
    view: Option<View>,
    file: File,
    prefix: Vec<u8>,
    size: u64,
}

impl PurFile {
    pub fn new(file: File, prefix: Vec<u8>, size: u64) -> Self {
        let view = usize::try_from(size)
            .ok()
            .filter(|n| *n <= isize::MAX as usize)
            .and_then(|n| unsafe {
                let section = CreateFileMappingW(
                    file.as_raw_handle(),
                    ptr::null(),
                    PAGE_READONLY,
                    0,
                    0,
                    ptr::null(),
                );
                if section.is_null() {
                    return None;
                }
                let addr = MapViewOfFile(section, FILE_MAP_READ, 0, 0, n);
                CloseHandle(section);
                if addr.Value.is_null() {
                    None
                } else {
                    Some(View(addr))
                }
            });
        Self {
            file,
            view,
            prefix,
            size,
        }
    }
    fn read_at(&self, mut out: &mut [u8], mut offset: u64) -> i32 {
        if offset < self.prefix.len() as u64 {
            let tail = &self.prefix[offset as usize..];
            let n = tail.len().min(out.len());
            out[..n].copy_from_slice(&tail[..n]);
            out = &mut out[n..];
            offset += n as u64;
        }
        while !out.is_empty() && offset < self.size {
            let len = (self.size - offset).min(out.len() as u64) as usize;
            if let Some(view) = &self.view {
                // Mapping covers [0, size). Only the prefix is redirected.
                unsafe {
                    ptr::copy_nonoverlapping(
                        view.0.Value.cast::<u8>().add(offset as usize),
                        out.as_mut_ptr(),
                        len,
                    );
                }
                out = &mut out[len..];
                break;
            }
            match self.file.seek_read(&mut out[..len], offset) {
                Ok(0) => break,
                Ok(n) => {
                    out = &mut out[n..];
                    offset += n as u64;
                }
                Err(_) => return SQLITE_IOERR_READ,
            }
        }
        if out.is_empty() {
            SQLITE_OK
        } else {
            out.fill(0);
            SQLITE_IOERR_SHORT_READ
        }
    }

    pub fn connect(self: &Arc<Self>) -> Result<Connection> {
        static REGISTERED: OnceLock<bool> = OnceLock::new();
        if !*REGISTERED.get_or_init(register) {
            return Err("无法创建只读场景视图".into());
        }
        // xOpen runs synchronously on this thread and takes its own reference.
        // No path from the scene is ever passed to the operating system.
        NEXT.set(Some(self.clone()));
        let result = Connection::open_with_flags_and_vfs(
            "file:refboard.db?immutable=1",
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE,
            "refboard-pur",
        );
        NEXT.take();
        let db = result?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;",
        )?;
        Ok(db)
    }
}

thread_local! {static NEXT:Cell<Option<Arc<PurFile>>>=const {Cell::new(None)};}

// SQLite allocates szOsFile bytes and calls xClose once if pMethods is non-null.
#[repr(C)]
struct Handle {
    base: sqlite3_file,
    file: Arc<PurFile>,
}
unsafe extern "C" fn open(
    _: *mut sqlite3_vfs,
    _: *const c_char,
    raw: *mut sqlite3_file,
    flags: i32,
    actual: *mut i32,
) -> i32 {
    unsafe {
        (*raw).pMethods = ptr::null();
    }
    if flags & SQLITE_OPEN_MAIN_DB == 0 || flags & SQLITE_OPEN_READONLY == 0 {
        return SQLITE_CANTOPEN;
    }
    let Some(file) = NEXT.take() else {
        return SQLITE_CANTOPEN;
    };
    unsafe {
        raw.cast::<Handle>().write(Handle {
            base: sqlite3_file { pMethods: &METHODS },
            file,
        });
        if !actual.is_null() {
            *actual = SQLITE_OPEN_READONLY;
        }
    }
    SQLITE_OK
}
unsafe extern "C" fn close(raw: *mut sqlite3_file) -> i32 {
    unsafe {
        (*raw).pMethods = ptr::null();
        ptr::drop_in_place(raw.cast::<Handle>());
    }
    SQLITE_OK
}
unsafe extern "C" fn read(raw: *mut sqlite3_file, out: *mut c_void, len: i32, offset: i64) -> i32 {
    if len <= 0 || offset < 0 {
        return SQLITE_IOERR_READ;
    }
    unsafe {
        let handle = &*raw.cast::<Handle>();
        handle.file.read_at(
            std::slice::from_raw_parts_mut(out.cast(), len as usize),
            offset as u64,
        )
    }
}
unsafe extern "C" fn size(raw: *mut sqlite3_file, out: *mut i64) -> i32 {
    unsafe {
        let handle = &*raw.cast::<Handle>();
        *out = handle.file.size as i64;
    }
    SQLITE_OK
}
unsafe extern "C" fn readonly(_: *mut sqlite3_file, _: *const c_void, _: i32, _: i64) -> i32 {
    SQLITE_READONLY
}
unsafe extern "C" fn truncate(_: *mut sqlite3_file, _: i64) -> i32 {
    SQLITE_READONLY
}
unsafe extern "C" fn noop(_: *mut sqlite3_file, _: i32) -> i32 {
    SQLITE_OK
}
unsafe extern "C" fn lock(_: *mut sqlite3_file, res: *mut i32) -> i32 {
    unsafe {
        *res = 0;
    }
    SQLITE_OK
}
unsafe extern "C" fn control(_: *mut sqlite3_file, _: i32, _: *mut c_void) -> i32 {
    SQLITE_NOTFOUND
}
unsafe extern "C" fn sector(_: *mut sqlite3_file) -> i32 {
    4096
}
unsafe extern "C" fn capabilities(_: *mut sqlite3_file) -> i32 {
    SQLITE_IOCAP_IMMUTABLE
}
static METHODS: sqlite3_io_methods = sqlite3_io_methods {
    iVersion: 1,
    xClose: Some(close),
    xRead: Some(read),
    xWrite: Some(readonly),
    xTruncate: Some(truncate),
    xSync: Some(noop),
    xFileSize: Some(size),
    xLock: Some(noop),
    xUnlock: Some(noop),
    xCheckReservedLock: Some(lock),
    xFileControl: Some(control),
    xSectorSize: Some(sector),
    xDeviceCharacteristics: Some(capabilities),
    xShmMap: None,
    xShmLock: None,
    xShmBarrier: None,
    xShmUnmap: None,
    xFetch: None,
    xUnfetch: None,
};
unsafe extern "C" fn deny_delete(_: *mut sqlite3_vfs, _: *const c_char, _: i32) -> i32 {
    SQLITE_READONLY
}
unsafe extern "C" fn access(_: *mut sqlite3_vfs, _: *const c_char, _: i32, res: *mut i32) -> i32 {
    unsafe {
        *res = 0;
    }
    SQLITE_OK
}
fn register() -> bool {
    // Keep SQLite's platform clock, random number and pathname routines.
    // Register once for the process, without replacing the default VFS.
    unsafe {
        let Some(base) = sqlite3_vfs_find(ptr::null()).as_ref() else {
            return false;
        };
        let vfs = Box::new(sqlite3_vfs {
            zName: c"refboard-pur".as_ptr(),
            szOsFile: size_of::<Handle>() as i32,
            pNext: ptr::null_mut(),
            xOpen: Some(open),
            xDelete: Some(deny_delete),
            xAccess: Some(access),
            ..*base
        });
        sqlite3_vfs_register(Box::leak(vfs), 0) == SQLITE_OK
    }
}
