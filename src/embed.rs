//! Live embedding of already-running application windows.
//!
//! The window picker enumerates visible top-level windows. A chosen window is
//! captured with Windows Graphics Capture (WGC) on a worker thread; frames are
//! JPEG-encoded natively with WIC and streamed to the board as MJPEG over a
//! loopback HTTP connection (with a latest-frame custom-protocol endpoint for
//! exports and tests). The card size and ratio follow the captured window.
use crate::{Msg, Result};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tao::event_loop::EventLoopProxy;
use windows::core::{GUID, HSTRING, Interface, PWSTR};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    UI::WindowId,
    Win32::{
        Foundation::{GENERIC_WRITE, HMODULE},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0,
                D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
            },
            Direct3D11::*,
            Dxgi::{Common::DXGI_SAMPLE_DESC, IDXGIDevice},
            Imaging::*,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
                StructuredStorage::{IPropertyBag2, PROPBAG2},
            },
            Variant::{VARIANT, VT_R4},
            WinRT::Direct3D11::{
                CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
            },
        },
    },
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM},
    System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetClassNameW, GetWindowLongW, GetWindowPlacement, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, WINDOWPLACEMENT, WS_EX_TOOLWINDOW,
    },
};
use windows_sys::core::BOOL;

const MAX_FRAME_SIDE: u32 = 2560;
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const JPEG_QUALITY: f32 = 0.92;

struct Frame {
    jpeg: Arc<Vec<u8>>,
    w: u32,
    h: u32,
}

struct Shared {
    id: u64,
    hwnd: usize,
    stop: AtomicBool,
    active: AtomicBool,
    size: Mutex<(u32, u32)>,
    frame: Mutex<Option<Arc<Frame>>>,
    frame_ready: Condvar,
    frame_seq: AtomicU64,
}

// The WinRT Direct3D device is free-threaded; wrap it so the WGC frame-arrived
// callback can use it to recreate the frame pool after a window resize.
struct SendDevice(IDirect3DDevice);
unsafe impl Send for SendDevice {}
impl SendDevice {
    fn get(&self) -> &IDirect3DDevice {
        &self.0
    }
}

fn registry() -> &'static Mutex<HashMap<u64, Arc<Shared>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<u64, Arc<Shared>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remove_session(shared: &Arc<Shared>) {
    let mut map = registry().lock().unwrap();
    if map
        .get(&shared.id)
        .is_some_and(|cur| Arc::ptr_eq(cur, shared))
    {
        map.remove(&shared.id);
    }
}

/// A JPEG frame for the custom protocol, together with the captured content
/// dimensions that define the card ratio (not the downscaled JPEG size).
pub fn frame(id: u64) -> Option<(Arc<Vec<u8>>, u32, u32)> {
    let shared = registry().lock().unwrap().get(&id).cloned()?;
    let frame = shared.frame.lock().unwrap().clone()?;
    Some((frame.jpeg.clone(), frame.w, frame.h))
}

struct StreamServer {
    port: u16,
    token: u64,
}

fn stream_server() -> Option<&'static StreamServer> {
    static SERVER: OnceLock<Option<StreamServer>> = OnceLock::new();
    SERVER
        .get_or_init(|| {
            let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
            let port = listener.local_addr().ok()?.port();
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_nanos() as u64;
            let token = nanos ^ ((std::process::id() as u64).rotate_left(32));
            thread::Builder::new()
                .name("embed-stream".into())
                .spawn(move || {
                    for stream in listener.incoming().flatten() {
                        thread::spawn(move || serve_stream(stream, token));
                    }
                })
                .ok()?;
            Some(StreamServer { port, token })
        })
        .as_ref()
}

pub fn stream_url(id: u64) -> String {
    match stream_server() {
        Some(server) => format!(
            "http://127.0.0.1:{}/embed/{}?k={:x}",
            server.port, id, server.token
        ),
        None => String::new(),
    }
}

fn serve_stream(mut stream: TcpStream, token: u64) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(350)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut request = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => {
                request.extend_from_slice(&chunk[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") || request.len() > 8192 {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let request = String::from_utf8_lossy(&request);
    let first = request.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let id = path
        .strip_prefix("/embed/")
        .and_then(|s| s.parse::<u64>().ok());
    let good_token = query.split('&').any(|part| {
        part.strip_prefix("k=")
            .and_then(|value| u64::from_str_radix(value, 16).ok())
            == Some(token)
    });
    let shared = if method == "GET" && good_token {
        id.and_then(|id| registry().lock().unwrap().get(&id).cloned())
    } else {
        None
    };
    let Some(shared) = shared else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    if stream
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\nCache-Control: no-store, no-cache, must-revalidate\r\nPragma: no-cache\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        )
        .is_err()
    {
        return;
    }
    let mut last_seq = 0u64;
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
        let slot = shared.frame.lock().unwrap();
        let seq = shared.frame_seq.load(Ordering::Relaxed);
        if seq != last_seq {
            if let Some(frame) = slot.clone() {
                drop(slot);
                last_seq = seq;
                let header = format!(
                    "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                    frame.jpeg.len()
                );
                if stream.write_all(header.as_bytes()).is_err()
                    || stream.write_all(&frame.jpeg).is_err()
                    || stream.write_all(b"\r\n").is_err()
                {
                    break;
                }
                let _ = stream.flush();
                continue;
            }
        }
        let (guard, _) = shared
            .frame_ready
            .wait_timeout(slot, Duration::from_millis(80))
            .unwrap();
        drop(guard);
    }
}

pub fn set_active(id: u64, active: bool) {
    if let Some(shared) = registry().lock().unwrap().get(&id) {
        shared.active.store(active, Ordering::Relaxed);
    }
}

pub fn stop(id: u64) {
    if let Some(shared) = registry().lock().unwrap().remove(&id) {
        shared.stop.store(true, Ordering::Relaxed);
        shared.frame_ready.notify_all();
    }
}

pub fn stop_all() {
    let mut map = registry().lock().unwrap();
    for (_, shared) in map.drain() {
        shared.stop.store(true, Ordering::Relaxed);
        shared.frame_ready.notify_all();
    }
}

pub fn start(
    id: u64,
    hwnd: u64,
    _title: &str,
    _app: &str,
    proxy: EventLoopProxy<Msg>,
) -> Result<()> {
    if hwnd == 0 || unsafe { IsWindow(hwnd as usize as HWND) } == 0 {
        return Err("窗口已关闭".into());
    }
    stop(id);
    let shared = Arc::new(Shared {
        id,
        hwnd: hwnd as usize,
        stop: AtomicBool::new(false),
        active: AtomicBool::new(true),
        size: Mutex::new((0, 0)),
        frame: Mutex::new(None),
        frame_ready: Condvar::new(),
        frame_seq: AtomicU64::new(0),
    });
    registry().lock().unwrap().insert(id, shared.clone());
    let _ = proxy.send_event(Msg::EmbedStarted {
        id,
        url: stream_url(id),
    });
    let worker = shared.clone();
    thread::Builder::new()
        .name(format!("embed-{id}"))
        .spawn(move || {
            let result = run_worker(&worker, proxy.clone());
            worker.frame_ready.notify_all();
            if let Err(error) = result {
                worker.stop.store(true, Ordering::Relaxed);
                worker.frame_ready.notify_all();
                remove_session(&worker);
                let _ = proxy.send_event(Msg::EmbedClosed {
                    id: worker.id,
                    reason: error.to_string(),
                });
            } else if !worker.stop.load(Ordering::Relaxed) {
                remove_session(&worker);
                let _ = proxy.send_event(Msg::EmbedClosed {
                    id: worker.id,
                    reason: "窗口已关闭".into(),
                });
            } else {
                remove_session(&worker);
            }
        })?;
    Ok(())
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct TargetWindow {
    hwnd: u64,
    title: String,
    app: String,
    width: u32,
    height: u32,
    minimized: bool,
}

pub fn windows() -> Vec<Value> {
    let mut found: Vec<TargetWindow> = vec![];
    unsafe {
        let _ = EnumWindows(Some(enum_window), &mut found as *mut _ as LPARAM);
    }
    found.sort_by(|a, b| {
        a.app
            .to_lowercase()
            .cmp(&b.app.to_lowercase())
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    found
        .into_iter()
        .map(|w| {
            json!({
                "hwnd": w.hwnd,
                "title": w.title,
                "app": w.app,
                "width": w.width,
                "height": w.height,
                "minimized": w.minimized,
            })
        })
        .collect()
}

unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        let list = &mut *(lparam as *mut Vec<TargetWindow>);
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW as u32 != 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == std::process::id() {
            return 1;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 || len > 500 {
            return 1;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buf[..n as usize]);
        if title.trim().is_empty() {
            return 1;
        }
        let mut class = [0u16; 128];
        let cn = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        let class = String::from_utf16_lossy(&class[..cn.max(0) as usize]);
        if matches!(
            class.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
        ) {
            return 1;
        }
        let mut rect = windows_sys::Win32::Foundation::RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return 1;
        }
        let width = (rect.right - rect.left).max(0) as u32;
        let height = (rect.bottom - rect.top).max(0) as u32;
        let minimized = IsIconic(hwnd) != 0;
        let (width, height) = if minimized {
            // A minimized window's screen rect lives far off-screen and is
            // tiny; its restored placement holds the meaningful size.
            let mut placement: WINDOWPLACEMENT = std::mem::zeroed();
            placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(hwnd, &mut placement) != 0 {
                let r = placement.rcNormalPosition;
                (
                    (r.right - r.left).max(0) as u32,
                    (r.bottom - r.top).max(0) as u32,
                )
            } else {
                (width, height)
            }
        } else {
            (width, height)
        };
        if width < 120 || height < 80 {
            return 1;
        }
        let app = process_name(pid).unwrap_or_default();
        list.push(TargetWindow {
            hwnd: hwnd as usize as u64,
            title: title.trim().to_string(),
            app,
            width,
            height,
            minimized,
        });
    }
    1
}

unsafe fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
        let _ = CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let path = std::ffi::OsString::from_wide(&buf[..len as usize]);
        Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
    }
}

fn com_init() -> Result<Apartment> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    Ok(Apartment)
}

fn temp_frame_path(id: u64) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("RefBoard")
        .join("Embed")
        .join(format!("frame-{id}.jpg"))
}

fn run_worker(shared: &Arc<Shared>, proxy: EventLoopProxy<Msg>) -> Result<()> {
    let _apartment = com_init()?;
    if !unsafe { GraphicsCaptureSession::IsSupported()? } {
        return Err("当前系统不支持窗口嵌入".into());
    }
    let hwnd = shared.hwnd as u64;
    let item = unsafe { GraphicsCaptureItem::TryCreateFromWindowId(WindowId { Value: hwnd })? };
    let initial = unsafe { item.Size()? };
    if initial.Width <= 0 || initial.Height <= 0 {
        return Err("窗口尺寸不可用".into());
    }

    let (device, context, rt_device) = create_device()?;
    let pool = unsafe {
        Direct3D11CaptureFramePool::CreateFreeThreaded(
            &rt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            initial,
        )?
    };
    let session = unsafe { pool.CreateCaptureSession(&item)? };
    let _ = unsafe { session.SetIsCursorCaptureEnabled(false) };
    let _ = unsafe { session.SetIsBorderRequired(false) };

    publish_size(shared, &proxy, initial.Width as u32, initial.Height as u32);

    // Keep at most two frames queued. If JPEG encoding is slower than the
    // compositor, stale frames are dropped instead of accumulating in memory.
    let (tx, rx) = mpsc::sync_channel::<Direct3D11CaptureFrame>(2);
    let handler = {
        let shared = shared.clone();
        let proxy = proxy.clone();
        let device = SendDevice(rt_device.clone());
        TypedEventHandler::<Direct3D11CaptureFramePool, windows::core::IInspectable>::new(
            move |sender, _| {
                let Some(pool) = sender.as_ref() else {
                    return Ok(());
                };
                let frame = pool.TryGetNextFrame()?;
                let content = frame.ContentSize()?;
                let (w, h) = (content.Width.max(1) as u32, content.Height.max(1) as u32);
                let changed = {
                    let mut size = shared.size.lock().unwrap();
                    if *size != (w, h) {
                        *size = (w, h);
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    let _ = pool.Recreate(
                        device.get(),
                        DirectXPixelFormat::B8G8R8A8UIntNormalized,
                        2,
                        content,
                    );
                    let _ = proxy.send_event(Msg::EmbedSize {
                        id: shared.id,
                        w,
                        h,
                    });
                }
                let _ = tx.try_send(frame);
                Ok(())
            },
        )
    };
    let _token = unsafe { pool.FrameArrived(&handler)? };
    unsafe { session.StartCapture()? };

    let frame_path = temp_frame_path(shared.id);
    if let Some(parent) = frame_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
    let mut staging: Option<(u32, u32, ID3D11Texture2D)> = None;
    let mut last_minimized = false;
    let mut last_encoded: Option<Instant> = None;
    let mut last_encoded_size: Option<(u32, u32)> = None;

    while !shared.stop.load(Ordering::Relaxed) {
        if unsafe { IsWindow(shared.hwnd as HWND) } == 0 {
            let _ = unsafe { session.Close() };
            let _ = unsafe { pool.Close() };
            let _ = fs::remove_file(&frame_path);
            return Err("窗口已关闭".into());
        }
        let minimized = unsafe { IsIconic(shared.hwnd as HWND) } != 0;
        if minimized != last_minimized {
            last_minimized = minimized;
            let _ = proxy.send_event(Msg::EmbedMinimized {
                id: shared.id,
                minimized,
            });
        }

        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(frame) => {
                if shared.stop.load(Ordering::Relaxed) {
                    break;
                }
                let content = unsafe { frame.ContentSize()? };
                let (cw, ch) = (content.Width.max(1) as u32, content.Height.max(1) as u32);
                // A frame that still carries the old texture after a resize must
                // not consume the throttle slot: the next frame with the new
                // size has to be encoded even if the static window then stops
                // producing frames.
                let resized = last_encoded_size != Some((cw, ch));
                let due = resized || last_encoded.is_none_or(|at| at.elapsed() >= FRAME_INTERVAL);
                if shared.active.load(Ordering::Relaxed) && due {
                    match copy_frame(&device, &context, &frame, &mut staging) {
                        Ok((bgra, w, h)) => {
                            if let Ok(Some(bytes)) = encode_jpeg(&factory, &bgra, w, h, &frame_path)
                            {
                                let frame = Arc::new(Frame {
                                    jpeg: Arc::new(bytes),
                                    w: cw,
                                    h: ch,
                                });
                                *shared.frame.lock().unwrap() = Some(frame);
                                shared.frame_seq.fetch_add(1, Ordering::Relaxed);
                                shared.frame_ready.notify_all();
                                last_encoded = Some(Instant::now());
                                if (w, h) == (cw, ch) {
                                    last_encoded_size = Some((cw, ch));
                                }
                            }
                        }
                        Err(_) => {}
                    }
                }
                let _ = frame.Close();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
    }

    let _ = unsafe { session.Close() };
    let _ = unsafe { pool.Close() };
    drop(handler);
    let _ = fs::remove_file(&frame_path);
    Ok(())
}

fn publish_size(shared: &Shared, proxy: &EventLoopProxy<Msg>, w: u32, h: u32) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    let mut size = shared.size.lock().unwrap();
    if *size != (w, h) {
        *size = (w, h);
        let _ = proxy.send_event(Msg::EmbedSize {
            id: shared.id,
            w,
            h,
        });
        true
    } else {
        false
    }
}

fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice)> {
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    let mut level = D3D_FEATURE_LEVEL::default();
    let levels = [
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            Some(&mut level),
            Some(&mut context),
        )?;
    }
    let device = device.ok_or("无法创建设备")?;
    let context = context.ok_or("无法创建设备上下文")?;
    let dxgi: IDXGIDevice = device.cast()?;
    let rt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()? };
    Ok((device, context, rt))
}

fn copy_frame(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    frame: &Direct3D11CaptureFrame,
    staging: &mut Option<(u32, u32, ID3D11Texture2D)>,
) -> Result<(Vec<u8>, u32, u32)> {
    unsafe {
        let surface = frame.Surface()?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
        let texture: ID3D11Texture2D = access.GetInterface()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let (w, h) = (desc.Width, desc.Height);
        if w == 0 || h == 0 {
            return Err("窗口画面为空".into());
        }
        let recreate = !matches!(staging.as_ref(), Some((sw, sh, _)) if *sw == w && *sh == h);
        if recreate {
            let padding = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut target: Option<ID3D11Texture2D> = None;
            device.CreateTexture2D(&padding, None, Some(&mut target))?;
            *staging = Some((w, h, target.ok_or("无法创建读取纹理")?));
        }
        let (_, _, target) = staging.as_ref().unwrap();
        let dst: ID3D11Resource = target.cast()?;
        let src: ID3D11Resource = texture.cast()?;
        context.CopyResource(&dst, &src);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&dst, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let rows = h as usize;
        let row_bytes = w as usize * 4;
        let mut pixels = vec![0u8; rows * row_bytes];
        for y in 0..rows {
            let src = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize);
            std::ptr::copy_nonoverlapping(src, pixels.as_mut_ptr().add(y * row_bytes), row_bytes);
        }
        context.Unmap(&dst, 0);
        Ok((pixels, w, h))
    }
}

fn encode_jpeg(
    factory: &IWICImagingFactory,
    bgra: &[u8],
    w: u32,
    h: u32,
    path: &Path,
) -> Result<Option<Vec<u8>>> {
    unsafe {
        let bitmap =
            factory.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGRA, w * 4, bgra)?;
        let factor = (MAX_FRAME_SIDE as f64 / w.max(h) as f64).min(1.0);
        let ow = ((w as f64 * factor).round() as u32).max(1);
        let oh = ((h as f64 * factor).round() as u32).max(1);
        // Common windows fit under the cap and are encoded at native pixel
        // resolution without any resampling. Only very large windows are
        // downscaled (with a high-quality filter) before encoding.
        let mut scaler: Option<IWICBitmapScaler> = None;
        if ow != w || oh != h {
            let resized = factory.CreateBitmapScaler()?;
            resized.Initialize(&bitmap, ow, oh, WICBitmapInterpolationModeHighQualityCubic)?;
            scaler = Some(resized);
        }

        let _ = fs::remove_file(path);
        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(path.as_os_str()), GENERIC_WRITE.0 as u32)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatJpeg, null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut jpeg_name: Vec<u16> = "BitmapEncoderQuality".encode_utf16().chain([0]).collect();
        let option = PROPBAG2 {
            dwType: 0,
            vt: VT_R4,
            cfType: 0,
            dwHint: 0,
            pstrName: PWSTR(jpeg_name.as_mut_ptr()),
            clsid: GUID::from_u128(0),
        };
        let mut props: Option<IPropertyBag2> = None;
        let component: windows::core::Result<IWICComponentFactory> = factory.cast();
        if let Ok(component) = component {
            if let Ok(created) = component.CreateEncoderPropertyBag(&[option]) {
                let mut value = VARIANT::default();
                {
                    let inner = &mut *value.Anonymous.Anonymous;
                    inner.vt = VT_R4;
                    inner.Anonymous.fltVal = JPEG_QUALITY;
                }
                if created.Write(1, &option, &value).is_ok() {
                    props = Some(created);
                }
            }
        }
        let mut frame: Option<IWICBitmapFrameEncode> = None;
        encoder.CreateNewFrame(&mut frame, &mut props)?;
        let frame = frame.ok_or("无法创建编码帧")?;
        frame.Initialize(None)?;
        frame.SetSize(ow, oh)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format)?;
        if let Some(resized) = &scaler {
            frame.WriteSource(resized, null())?;
        } else {
            frame.WriteSource(&bitmap, null())?;
        }
        frame.Commit()?;
        encoder.Commit()?;
        drop(stream);
        let bytes = fs::read(path)?;
        let _ = fs::remove_file(path);
        Ok(Some(bytes))
    }
}
