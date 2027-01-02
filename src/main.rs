#![windows_subsystem = "windows"]
mod clipboard;
mod direct;
mod embed;
mod media;
mod overlay;
mod preview;
mod proxy;
mod pur;
mod scene;
mod updates;
#[cfg(test)]
mod tests;
use base64::{Engine, engine::general_purpose::STANDARD};
use media::*;
use rfd::FileDialog;
use scene::{Loaded, Scene};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env, fs,
    io::Write,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    thread,
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    platform::windows::{IconExtWindows, WindowBuilderExtWindows, WindowExtWindows},
    window::{Icon, ResizeDirection::*, Window, WindowBuilder},
};
use wry::{DragDropEvent, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
enum Msg {
    Input(Value),
    Hover(bool),
    Drop(Vec<PathBuf>, (i32, i32)),
    Loaded(PathBuf, Loaded),
    Saved(PathBuf),
    Failed(String),
    Added(Vec<(Media, Value)>, usize, Value),
    Converted(u64, Media),
    ClipboardCopied { token: String, seq: u32 },
    ClipboardCopyFailed { token: String, error: String },
    Update(updates::Notice),
    UpdateProgress(u64, Option<u64>),
    UpdateReady(PathBuf),
    UpdateFailed(String),
    EmbedSize { id: u64, w: u32, h: u32 },
    EmbedClosed { id: u64, reason: String },
    EmbedMinimized { id: u64, minimized: bool },
    EmbedStarted { id: u64, url: String },
    Extracted,
    Exit,
}
const MOVIES: &[&str] = &[
    "mp4", "webm", "mov", "m4v", "mkv", "avi", "wmv", "flv", "ogv", "mpg", "mpeg", "ts", "mts",
    "m2ts", "m2v", "3gp", "3g2", "asf", "vob", "mxf", "rm", "rmvb", "f4v",
];
const IMAGES: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "avif", "gif", "bmp", "svg", "ico", "jfif", "tif", "tiff", "tga",
    "heif", "heic", "psd", "jpe", "apng", "jxl", "jp2", "j2k", "dds", "exr", "hdr", "ppm", "pgm",
    "pbm", "qoi", "pcx", "dng",
];
fn send(web: &WebView, v: Value) {
    let _ = web.evaluate_script(&format!("window.receive({v})"));
}
fn picker() -> FileDialog {
    FileDialog::new()
        .add_filter("所有文件", &["*"])
        .add_filter("场景", &["rboard", "pur"])
        .add_filter("视频", MOVIES)
        .add_filter("图像", IMAGES)
}
fn web_url(text: &str) -> Result<url::Url> {
    let url = url::Url::parse(text)?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("请输入有效的 HTTP 或 HTTPS 网页地址".into());
    }
    Ok(url)
}
fn open_web(text: &str) -> Result<()> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let address: Vec<_> = web_url(text)?.as_str().encode_utf16().chain([0]).collect();
    // Only pass a canonical HTTP(S) URL to the default browser, with no command line.
    let status = unsafe {
        ShellExecuteW(
            null_mut(),
            windows_sys::core::w!("open"),
            address.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if status as isize <= 32 {
        return Err("无法启动默认浏览器".into());
    }
    Ok(())
}
// The asset IDs are reserved while input is blocked by the load operation.
// Start the slow thumbnails here so the UI thread never waits on their setup.
fn load_scene(path: PathBuf, mut next: u64) -> Result<Msg> {
    let mut data = scene::load(&path)?;
    let mut map = std::collections::HashMap::new();
    for m in &mut data.assets {
        next += 1;
        map.insert(m.info.id, next);
        m.info.id = next;
    }
    for item in &mut data.scene.items {
        if item.asset != 0 {
            item.asset = map[&item.asset];
        }
    }
    preview::clear();
    if extension(&path) == "pur" && data.scene.items.len() >= 32 {
        preview::begin(&data.scene.items, &data.assets);
    }
    Ok(Msg::Loaded(path, data))
}
fn stage_update(
    notice: &updates::Notice,
    proxy: &EventLoopProxy<Msg>,
) -> std::result::Result<PathBuf, String> {
    let exe = env::current_exe().map_err(|e| format!("无法定位当前程序：{e}"))?;
    let dir = exe
        .parent()
        .ok_or_else(|| "无法定位程序目录".to_string())?
        .to_path_buf();
    let temp = env::temp_dir().join(format!(
        "RefBoard-update-{}-{}.exe",
        notice.version(),
        std::process::id()
    ));
    let _ = fs::remove_file(&temp);
    if let Err(error) = notice.download(&temp, |done, total| {
        let _ = proxy.send_event(Msg::UpdateProgress(done, total));
    }) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    let staged = dir.join(format!(".RefBoard-update-{}.exe", std::process::id()));
    let _ = fs::remove_file(&staged);
    if let Err(error) = fs::copy(&temp, &staged) {
        let _ = fs::remove_file(&temp);
        return Err(format!("无法写入程序目录：{error}"));
    }
    let _ = fs::remove_file(&temp);
    Ok(staged)
}
struct App {
    startup: Option<thread::JoinHandle<Result<Msg>>>,
    check_updates_on_ready: bool,
    update: Option<updates::Notice>,
    updating: bool,
    title_file: Option<String>,
    web: WebView,
    win: Window,
    proxy: EventLoopProxy<Msg>,
    store: Store,
    current: Option<PathBuf>,
    pending: Vec<PathBuf>,
    recent: Vec<PathBuf>,
    dir: PathBuf,
    next: u64,
    busy: bool,
    loading: bool,
    dirty: bool,
    drag_origin: Option<tao::dpi::PhysicalPosition<i32>>,
    overlay: overlay::Overlay,
    deferred_drops: VecDeque<(Vec<PathBuf>, Value)>,
}
impl App {
    fn notify(&self, v: Value) {
        send(&self.web, v)
    }
    fn title(&self) {
        let name = self
            .current
            .as_deref()
            .and_then(Path::file_stem)
            .unwrap_or_default()
            .to_string_lossy();
        self.win.set_title(&format!(
            "{}{}{}RefBoard",
            if self.dirty { "*" } else { "" },
            name,
            if name.is_empty() { "" } else { " - " }
        ));
        let label = self.title_file.as_deref().unwrap_or("RefBoard");
        self.notify(json!({
            "event":"title",
            "text":if self.dirty { format!("*{label}") } else { label.to_string() }
        }));
    }
    fn update_recent(&mut self, path: PathBuf) {
        self.recent.retain(|p| p != &path && p.exists());
        self.recent.insert(0, path);
        self.recent.truncate(8);
        if let Ok(raw) = serde_json::to_vec(&self.recent) {
            let _ = fs::write(self.dir.join("recent.json"), raw);
        }
    }
    fn home(&self) {
        let recent:Vec<_>=self.recent.iter().enumerate().map(|(index,p)|{
            let age=p.metadata().ok().and_then(|m|m.modified().ok()).and_then(|t|t.elapsed().ok()).map(|d|d.as_secs()/60).unwrap_or(0);
            json!({"index":index,"name":p.file_stem().unwrap_or_default().to_string_lossy(),"age":age,"preview":scene::preview(p).unwrap_or_default()})
        }).collect();
        self.notify(json!({"event":"home","recent":recent}))
    }
    fn task(&mut self, label: &str, job: impl FnOnce() -> Result<Msg> + Send + 'static) {
        self.busy = true;
        self.notify(json!({"event":"busy","text":label}));
        let proxy = self.proxy.clone();
        thread::spawn(move || {
            let msg = job().unwrap_or_else(|e| Msg::Failed(e.to_string()));
            let _ = proxy.send_event(msg);
        });
    }
    /// A non-blocking loading task: the window and cards stay interactive.
    /// Backend input is still guarded by `busy`, but window movement and
    /// pointer-driven edits are allowed through the busy allowlist below.
    fn task_loading(&mut self, label: &str, job: impl FnOnce() -> Result<Msg> + Send + 'static) {
        self.busy = true;
        self.loading = true;
        self.notify(json!({"event":"loading","text":label}));
        let proxy = self.proxy.clone();
        thread::spawn(move || {
            let msg = job().unwrap_or_else(|e| Msg::Failed(e.to_string()));
            let _ = proxy.send_event(msg);
        });
    }
    fn add(&mut self, assets: Vec<Media>, position: Value) {
        let infos: Vec<_> = assets.iter().map(Media::ui_info).collect();
        self.store
            .lock()
            .unwrap()
            .extend(assets.into_iter().map(|m| (m.info.id, m)));
        self.notify(json!({"event":"add","assets":infos,"position":position}))
    }
    fn files(&mut self, paths: Vec<PathBuf>, position: Value) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        if self.busy || self.startup.is_some() {
            return Err("请等待当前操作完成".into());
        }
        if let [board] = paths.as_slice()
            && board.is_file()
            && matches!(extension(board).as_str(), "rboard" | "pur")
        {
            self.pending = vec![board.clone()];
            self.notify(json!({"event":"request","action":"load"}));
            return Ok(());
        }
        self.attach(paths, position)
    }
    fn attach(&mut self, paths: Vec<PathBuf>, position: Value) -> Result<()> {
        let mut all = vec![];
        for p in paths {
            if p.is_dir() {
                let mut sub: Vec<_> = fs::read_dir(p)?
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file())
                    .collect();
                sub.sort();
                all.extend(sub)
            } else {
                all.push(p)
            }
        }
        let count = all.len();
        if count == 0 {
            return Err("未找到可读取的文件".into());
        }
        // Reserve IDs on the UI thread, then do the filesystem metadata and
        // header-dimension reads in the worker. Reading many large headers
        // synchronously here used to delay drag/window input.
        let base = self.next + 1;
        self.next += count as u64;
        let label = if count == 1 {
            "正在读取文件…".to_string()
        } else {
            format!("正在读取 {count} 个文件…")
        };
        self.task_loading(&label, move || {
            let mut assets = vec![];
            let mut skipped = 0usize;
            for (index, path) in all.into_iter().enumerate() {
                let id = base + index as u64;
                match Media::from_path(path, id) {
                    Ok(m) => {
                        let info = m.ui_info();
                        assets.push((m, info));
                    }
                    Err(_) => skipped += 1,
                }
            }
            Ok(Msg::Added(assets, skipped, position))
        });
        Ok(())
    }
    /// A drop while a load/save is in flight must never fail hard or block the
    /// UI thread. Queue it and add it as soon as the current operation ends.
    fn queue_files(&mut self, paths: Vec<PathBuf>, position: Value) -> Result<()> {
        if self.busy {
            self.deferred_drops.push_back((paths, position));
            self.notify(json!({
                "event":"toast",
                "text":"正在加载，拖入的文件会在当前操作完成后添加"
            }));
            return Ok(());
        }
        self.files(paths, position)
    }
    fn drain_deferred(&mut self) {
        while !self.busy && self.startup.is_none() {
            let Some((paths, position)) = self.deferred_drops.pop_front() else {
                break;
            };
            if let Err(error) = self.files(paths, position) {
                self.notify(json!({"event":"error","text":error.to_string()}));
            }
        }
    }
    fn input(&mut self, v: Value) -> Result<()> {
        let kind = v["kind"].as_str().unwrap_or("");
        if self.busy
            && !matches!(
                kind,
                "endMove"
                    | "resize"
                    | "minimize"
                    | "maximize"
                    | "shiftWindow"
                    | "opacity"
                    | "exit"
                    | "dirty"
                    | "pass"
                    | "addPaths"
                    | "openWeb"
                    | "updateInstall"
            )
        {
            return Ok(());
        }
        match kind {
            "ready" => {
                if std::mem::take(&mut self.check_updates_on_ready) {
                    let proxy = self.proxy.clone();
                    thread::spawn(move || {
                        if let Some(notice) = updates::check() {
                            let _ = proxy.send_event(Msg::Update(notice));
                        }
                    });
                }
                if let Some(worker) = self.startup.take() {
                    self.task_loading("正在打开场景…", move || {
                        worker.join().map_err(|_| "场景读取中断")?
                    });
                } else {
                    self.home();
                    self.files(
                        env::args_os().skip(1).map(PathBuf::from).collect(),
                        Value::Null,
                    )?
                }
            }
            "updateInstall" => {
                if self.updating {
                    return Ok(());
                }
                if self.busy {
                    self.notify(json!({
                        "event":"updateStatus",
                        "state":"error",
                        "text":"正在处理当前操作，请稍候再更新"
                    }));
                    return Ok(());
                }
                let Some(notice) = self.update.clone() else {
                    self.notify(json!({
                        "event":"updateStatus",
                        "state":"error",
                        "text":"当前没有可用的更新"
                    }));
                    return Ok(());
                };
                self.updating = true;
                let version = notice.version().to_string();
                self.notify(json!({
                    "event":"updateStatus",
                    "state":"downloading",
                    "text":format!("正在下载 {version}…")
                }));
                let proxy = self.proxy.clone();
                thread::spawn(move || {
                    let message = match stage_update(&notice, &proxy) {
                        Ok(path) => Msg::UpdateReady(path),
                        Err(error) => Msg::UpdateFailed(error),
                    };
                    let _ = proxy.send_event(message);
                });
            }
            "dirty" => {
                self.dirty = v["value"] == true;
                self.title()
            }
            "files" => {
                if let Some(paths) = FileDialog::new()
                    .set_parent(&self.win)
                    .set_title("添加文件")
                    .add_filter("所有文件", &["*"])
                    .pick_files()
                {
                    self.attach(paths, v["position"].clone())?;
                }
            }
            "addPaths" => {
                let paths: Vec<PathBuf> = v["paths"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter_map(Value::as_str)
                            .map(PathBuf::from)
                            .collect()
                    })
                    .unwrap_or_default();
                self.queue_files(paths, v["position"].clone())?;
            }
            "copyMedia" => {
                let token = v["token"].as_str().unwrap_or("").to_string();
                let assets: Vec<u64> = v["assets"]
                    .as_array()
                    .map(|list| list.iter().filter_map(Value::as_u64).collect())
                    .unwrap_or_default();
                let text = v["text"].as_str().map(str::to_string);
                let store = self.store.clone();
                let dir = self.dir.join("Clipboard");
                let proxy = self.proxy.clone();
                thread::spawn(move || {
                    let msg = match clipboard::copy_assets(
                        &store,
                        &assets,
                        text.as_deref(),
                        &token,
                        &dir,
                    ) {
                        Ok(seq) => Msg::ClipboardCopied { token, seq },
                        Err(error) => Msg::ClipboardCopyFailed {
                            token,
                            error: error.to_string(),
                        },
                    };
                    let _ = proxy.send_event(msg);
                });
            }
            "pasteFiles" => {
                let expect = v["expectSeq"].as_u64().unwrap_or(0);
                if expect != 0 && expect == clipboard::sequence() as u64 {
                    self.notify(json!({"event":"pasteInternal"}));
                } else {
                    let paths = clipboard::files();
                    if paths.is_empty() {
                        self.notify(json!({"event":"pasteContent"}));
                    } else {
                        self.attach(paths, v["position"].clone())?;
                    }
                }
            }
            "embedList" => {
                self.notify(json!({"event":"embedWindows","windows":embed::windows()}));
            }
            "embedStart" => {
                let id = v["id"].as_u64().unwrap_or(0);
                let hwnd = v["hwnd"].as_u64().unwrap_or(0);
                if id != 0
                    && let Err(error) = embed::start(
                        id,
                        hwnd,
                        v["title"].as_str().unwrap_or(""),
                        v["app"].as_str().unwrap_or(""),
                        self.proxy.clone(),
                    )
                {
                    self.notify(json!({"event":"embedClosed","id":id,"reason":error.to_string()}));
                }
            }
            "embedStop" => {
                if let Some(id) = v["id"].as_u64() {
                    embed::stop(id);
                }
            }
            "embedActive" => {
                if let Some(id) = v["id"].as_u64() {
                    embed::set_active(id, v["active"].as_bool().unwrap_or(true));
                }
            }
            "embedDirectStart" => {
                let id = v["id"].as_u64().unwrap_or(0);
                let hwnd = v["hwnd"].as_u64().unwrap_or(0);
                if let Err(error) =
                    direct::attach(id, hwnd, self.win.hwnd() as usize, self.proxy.clone())
                {
                    self.notify(
                        json!({"event":"embedDirectFailed","id":id,"reason":error.to_string()}),
                    );
                }
            }
            "embedDirectStop" => {
                if let Some(id) = v["id"].as_u64() {
                    direct::detach(id);
                }
            }
            "embedDirectRect" => {
                if let Some(id) = v["id"].as_u64() {
                    let scale = self.win.scale_factor();
                    let x = (v["x"].as_f64().unwrap_or(0.) * scale).round() as i32;
                    let y = (v["y"].as_f64().unwrap_or(0.) * scale).round() as i32;
                    let w = (v["w"].as_f64().unwrap_or(1.) * scale).round() as i32;
                    let h = (v["h"].as_f64().unwrap_or(1.) * scale).round() as i32;
                    let z = v["z"].as_i64().unwrap_or(0);
                    let occluders: Vec<(i32, i32, i32, i32)> = v["occluders"]
                        .as_array()
                        .map(|rects| {
                            rects
                                .iter()
                                .take(128)
                                .filter_map(|rect| {
                                    let r = rect.as_array()?;
                                    if r.len() < 4 {
                                        return None;
                                    }
                                    let n = |i: usize| {
                                        r[i].as_f64().map(|x| (x * scale).round() as i32)
                                    };
                                    Some((n(0)?, n(1)?, n(2)?, n(3)?))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    direct::set_rect(
                        id,
                        x,
                        y,
                        w,
                        h,
                        v["visible"].as_bool().unwrap_or(true),
                        z,
                        &occluders,
                    );
                }
            }
            "openWeb" => open_web(v["url"].as_str().ok_or("无效的网页链接")?)?,
            "extract" => {
                let id = v["asset"].as_u64().ok_or("找不到文件")?;
                let src = self
                    .store
                    .lock()
                    .unwrap()
                    .get(&id)
                    .cloned()
                    .ok_or("找不到文件")?;
                let name = Path::new(&src.info.name)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.contains([':', '\0']))
                    .unwrap_or("附件");
                // Imported scenes may label images without their format suffix.
                let mut name = PathBuf::from(name);
                let ext = &src.info.ext;
                if mime(ext).is_some() && name.extension().is_none() {
                    name.set_extension(ext);
                }
                if let Some(mut path) = FileDialog::new()
                    .set_parent(&self.win)
                    .set_title("另存附件")
                    .set_file_name(name.to_string_lossy())
                    .save_file()
                {
                    if mime(ext).is_some() && path.extension().is_none() {
                        path.set_extension(ext);
                        if path.exists() {
                            return Err("同名文件已存在，请选择其他文件名或输入完整扩展名".into());
                        }
                    }
                    if self.current.as_ref() == Some(&path) {
                        return Err("请选择其他文件名，避免覆盖当前场景".into());
                    }
                    self.task("正在另存附件…", move || {
                        src.extract(&path)?;
                        Ok(Msg::Extracted)
                    });
                }
            }
            "open" | "images" => {
                let dialog = if kind == "images" {
                    FileDialog::new()
                        .add_filter("图像", IMAGES)
                        .add_filter("视频", MOVIES)
                } else {
                    picker()
                };
                if let Some(paths) = dialog.set_parent(&self.win).pick_files() {
                    self.files(paths, Value::Null)?
                }
            }
            "recent" => {
                if let Some(p) = v["index"]
                    .as_u64()
                    .and_then(|i| self.recent.get(i as usize))
                {
                    self.files(vec![p.clone()], Value::Null)?
                }
            }
            "load" => {
                if let Some(path) = self.pending.pop() {
                    let next = self.next;
                    self.task_loading("正在打开场景…", move || load_scene(path, next));
                }
            }
            "new" => {
                self.current = None;
                self.title_file = None;
                self.dirty = false;
                self.title();
                crate::proxy::cancel_background_generations();
                self.store.lock().unwrap().clear();
                preview::clear();
                preview::reset_tiles();
                self.home()
            }
            "paste" => {
                let bytes = STANDARD.decode(v["data"].as_str().ok_or("剪贴板为空")?)?;
                self.next += 1;
                let info = Info {
                    id: self.next,
                    size: bytes.len() as u64,
                    name: "粘贴图像.png".into(),
                    ext: "png".into(),
                };
                self.add(
                    vec![Media {
                        info,
                        source: Source::Bytes(Arc::new(bytes)),
                    }],
                    Value::Null,
                )
            }
            "layout" => {
                let mut items: Vec<scene::Item> = serde_json::from_value(v["items"].clone())?;
                let arranged = scene::layout(
                    &mut items,
                    &serde_json::from_value(v["selected"].clone())?,
                    v["action"].as_str().unwrap_or(""),
                );
                self.notify(
                    json!({"event":"layout","items":items,"arranged":arranged,"fit":v["fit"]}),
                )
            }
            "save" => {
                let path = if v["as"] == true {
                    None
                } else {
                    self.current.clone()
                }
                .or_else(|| {
                    FileDialog::new()
                        .set_parent(&self.win)
                        .add_filter("RefBoard 场景", &["rboard"])
                        .set_file_name("场景.rboard")
                        .save_file()
                });
                if let Some(mut path) = path {
                    if path.extension().is_none() {
                        path.set_extension("rboard");
                    }
                    let scene: Scene = serde_json::from_value(v["scene"].clone())?;
                    let store = self.store.clone();
                    self.task("正在打包场景…", move || {
                        scene::save(&path, scene, &store)?;
                        Ok(Msg::Saved(path))
                    })
                } else {
                    self.notify(json!({"event":"cancel"}))
                }
            }
            "export" => {
                if let Some(path) = FileDialog::new()
                    .set_parent(&self.win)
                    .add_filter("PNG 图像", &["png"])
                    .set_file_name("场景.png")
                    .save_file()
                {
                    if extension(&path) != "png" {
                        return Err("请选择 .png 文件名".into());
                    }
                    let mut temp =
                        tempfile::NamedTempFile::new_in(path.parent().ok_or("目录不可用")?)?;
                    temp.write_all(&STANDARD.decode(v["data"].as_str().ok_or("图像为空")?)?)?;
                    temp.persist(path)?;
                    self.notify(json!({"event":"toast","text":"图像已导出"}))
                }
            }
            "convertFormats" => {
                let id = v["asset"].as_u64().ok_or("找不到素材")?;
                let src = self
                    .store
                    .lock()
                    .unwrap()
                    .get(&id)
                    .cloned()
                    .ok_or("找不到素材")?;
                let kind = ConvertKind::of(&src.info.ext).ok_or("仅支持转换图像或视频")?;
                let ffmpeg = media::ffmpeg();
                let caps = ConvertCapabilities::probe(&ffmpeg);
                let formats = caps
                    .as_ref()
                    .map(|caps| convert_formats(kind, caps))
                    .unwrap_or_default();
                let error = if caps.is_none() {
                    Some(
                        "未找到可用的 FFmpeg。请安装完整版 FFmpeg，例如：winget install --id Gyan.FFmpeg -e --scope user"
                            .to_string(),
                    )
                } else if formats.is_empty() {
                    Some("当前 FFmpeg 缺少可用的转换编码器，请安装完整版 FFmpeg 后重试".to_string())
                } else {
                    None
                };
                self.notify(json!({
                    "event": "convertFormats",
                    "asset": id,
                    "name": src.info.name,
                    "kind": kind.id(),
                    "formats": formats.iter().map(ConvertFormat::json).collect::<Vec<_>>(),
                    "error": error,
                }));
            }
            "convert" => {
                let id = v["asset"].as_u64().ok_or("找不到素材")?;
                let format = v["format"].as_str().unwrap_or("").to_string();
                if format.is_empty() {
                    return Err("请先选择目标格式".into());
                }
                let src = self
                    .store
                    .lock()
                    .unwrap()
                    .get(&id)
                    .cloned()
                    .ok_or("找不到素材")?;
                self.next += 1;
                let next = self.next;
                let label = format.to_uppercase();
                self.task(
                    &format!("正在用 FFmpeg 转换为 {label}…"),
                    move || Ok(Msg::Converted(id, convert(src, next, &format)?)),
                )
            }
            "shiftWindow" => {
                let origin = *self.drag_origin.get_or_insert(self.win.outer_position()?);
                let scale = self.win.scale_factor();
                let dx = (v["x"].as_f64().unwrap_or(0.) * scale).round() as i32;
                let dy = (v["y"].as_f64().unwrap_or(0.) * scale).round() as i32;
                self.win.set_outer_position(tao::dpi::PhysicalPosition::new(
                    origin.x + dx,
                    origin.y + dy,
                ));
            }
            "endMove" => self.drag_origin = None,
            "pass" => {
                let enabled = self.overlay.toggle(&self.win)?;
                let text = if enabled {
                    "鼠标穿透已开启，按 Ctrl+T 恢复操作"
                } else {
                    "已恢复鼠标操作"
                };
                self.notify(json!({"event":"toast","text":text}));
            }
            "opacity" => {
                let target = v["level"].as_i64().and_then(|n| i32::try_from(n).ok());
                let level = self
                    .overlay
                    .opacity(&self.win, target, v["increase"] == true)?;
                self.notify(json!({"event":"opacity","level":level,"shortcut":target.is_none()}));
            }
            "fitWindow" => {
                let w = v["width"].as_f64().unwrap_or(800.);
                let h = v["height"].as_f64().unwrap_or(500.);
                if let Some(monitor) = self.win.current_monitor() {
                    let screen = monitor.size().to_logical::<f64>(self.win.scale_factor());
                    self.win.set_inner_size(LogicalSize::new(
                        w.min(screen.width),
                        h.min(screen.height),
                    ));
                }
            }
            "resize" => {
                let dir = match v["dir"].as_str() {
                    Some("n") => North,
                    Some("s") => South,
                    Some("e") => East,
                    Some("w") => West,
                    Some("nw") => NorthWest,
                    Some("ne") => NorthEast,
                    Some("sw") => SouthWest,
                    _ => SouthEast,
                };
                let _ = self.win.drag_resize_window(dir);
            }
            "minimize" => self.win.set_minimized(true),
            "maximize" => {
                self.win.set_maximized(!self.win.is_maximized());
            }
            "layer" => {
                self.win.set_always_on_bottom(false);
                self.win.set_always_on_top(false);
                if v["mode"] == "top" {
                    self.win.set_always_on_top(true)
                }
                if v["mode"] == "bottom" {
                    self.win.set_always_on_bottom(true)
                }
            }
            "newWindow" => {
                Command::new(env::current_exe()?).spawn()?;
            }
            "exit" => {
                let _ = self.proxy.send_event(Msg::Exit);
            }
            _ => (),
        }
        Ok(())
    }
    fn handle(&mut self, msg: Msg) -> Result<()> {
        match msg {
            Msg::Input(v) => return self.input(v),
            Msg::Update(notice) => {
                self.update = Some(notice.clone());
                self.notify(json!({"event":"update","notice":notice}));
                return Ok(());
            }
            Msg::UpdateProgress(done, total) => {
                self.notify(json!({"event":"updateProgress","done":done,"total":total}));
                return Ok(());
            }
            Msg::UpdateReady(path) => {
                self.notify(json!({
                    "event":"updateStatus",
                    "state":"installing",
                    "text":"正在安装更新并重启…"
                }));
                match updates::install(&path) {
                    Ok(()) => {
                        let _ = self.proxy.send_event(Msg::Exit);
                    }
                    Err(error) => {
                        let _ = fs::remove_file(&path);
                        self.updating = false;
                        self.notify(json!({
                            "event":"updateStatus",
                            "state":"error",
                            "text":format!("更新失败：{error}")
                        }));
                    }
                }
                return Ok(());
            }
            Msg::UpdateFailed(error) => {
                self.updating = false;
                self.notify(json!({
                    "event":"updateStatus",
                    "state":"error",
                    "text":format!("更新失败：{error}")
                }));
                return Ok(());
            }
            Msg::Hover(active) => {
                self.notify(json!({"event":"hover","active":active}));
                return Ok(());
            }
            Msg::Drop(paths, (x, y)) => {
                self.notify(json!({"event":"hover","active":false}));
                let scale = self.win.scale_factor();
                return self.queue_files(paths, json!([x as f64 / scale, y as f64 / scale]));
            }
            Msg::ClipboardCopied { .. } | Msg::ClipboardCopyFailed { .. } => {}
            Msg::EmbedSize { .. }
            | Msg::EmbedClosed { .. }
            | Msg::EmbedMinimized { .. }
            | Msg::EmbedStarted { .. } => {}
            _ => {
                self.busy = false;
                self.notify(json!({"event":"busy","text":""}));
                if self.loading {
                    self.loading = false;
                    self.notify(json!({"event":"loading","text":""}));
                }
            }
        }
        match msg {
            Msg::Loaded(path, data) => {
                embed::stop_all();
                direct::detach_all();
                crate::proxy::cancel_background_generations();
                let pur = extension(&path) == "pur";
                self.current = if pur { None } else { Some(path.clone()) };
                self.title_file = path
                    .file_stem()
                    .map(|name| name.to_string_lossy().into_owned());
                if !pur {
                    self.update_recent(path)
                }
                self.dirty = pur;
                self.title();
                let mut store = self.store.lock().unwrap();
                store.clear();
                preview::reset_tiles();
                for m in data.assets {
                    self.next = self.next.max(m.info.id);
                    store.insert(m.info.id, m);
                }
                let tiled: std::collections::HashSet<_> = data
                    .scene
                    .items
                    .iter()
                    .filter(|i| {
                        pur && i.props.get("baseW").and_then(Value::as_f64).unwrap_or(0.)
                            * i.props.get("baseH").and_then(Value::as_f64).unwrap_or(0.)
                            >= 16_000_000.
                    })
                    .map(|i| i.asset)
                    .collect();
                let infos: Vec<_> = store
                    .values()
                    .map(|m| {
                        let mut info = m.ui_info();
                        if tiled.contains(&m.info.id) && preview::reuse_tiles(m) {
                            info["tileReady"] = true.into();
                        }
                        info
                    })
                    .collect();
                drop(store);
                self.notify(json!({"event":"loaded","items":data.scene.items,"camera":data.scene.camera,"layerOrder":data.scene.layer_order,"assets":infos,"pur":pur,"skipped":data.skipped}))
            }
            Msg::Added(assets, skipped, position) => {
                let mut store = self.store.lock().unwrap();
                let mut infos = Vec::with_capacity(assets.len());
                for (media, info) in assets {
                    store.insert(media.info.id, media);
                    infos.push(info);
                }
                drop(store);
                if skipped > 0 {
                    self.notify(json!({
                        "event": "toast",
                        "text": format!("跳过 {skipped} 个无法读取的文件")
                    }));
                }
                if infos.is_empty() {
                    self.notify(json!({"event":"toast","text":"未找到可读取的文件"}));
                } else {
                    self.notify(json!({"event":"add","assets":infos,"position":position}));
                }
            }
            Msg::Extracted => self.notify(json!({"event":"toast","text":"附件已另存"})),
            Msg::Saved(path) => {
                self.current = Some(path.clone());
                self.title_file = path
                    .file_stem()
                    .map(|name| name.to_string_lossy().into_owned());
                self.update_recent(path);
                self.dirty = false;
                self.title();
                self.notify(json!({"event":"saved"}));
            }
            Msg::Converted(old, m) => {
                let info = m.ui_info();
                self.store.lock().unwrap().insert(m.info.id, m);
                self.notify(json!({"event":"converted","old":old,"info":info}))
            }
            Msg::ClipboardCopied { token, seq } => {
                self.notify(json!({"event":"clipboardCopied","token":token,"seq":seq}))
            }
            Msg::ClipboardCopyFailed { token, error } => {
                self.notify(json!({"event":"clipboardCopyFailed","token":token,"error":error}))
            }
            Msg::EmbedSize { id, w, h } => {
                self.notify(json!({"event":"embedSize","id":id,"w":w,"h":h}))
            }
            Msg::EmbedClosed { id, reason } => {
                self.notify(json!({"event":"embedClosed","id":id,"reason":reason}))
            }
            Msg::EmbedMinimized { id, minimized } => {
                self.notify(json!({"event":"embedMinimized","id":id,"minimized":minimized}))
            }
            Msg::EmbedStarted { id, url } => {
                self.notify(json!({"event":"embedStarted","id":id,"url":url}))
            }
            Msg::Failed(s) => {
                if self.current.is_none() && self.store.lock().unwrap().is_empty() {
                    self.home();
                }
                return Err(s.into());
            }
            _ => (),
        }
        Ok(())
    }
}
impl Drop for App {
    fn drop(&mut self) {
        direct::detach_all();
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoEncoder {
    LibX264,
    MediaFoundation,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConvertKind {
    Video,
    Image,
}
impl ConvertKind {
    fn of(ext: &str) -> Option<Self> {
        if MOVIES.contains(&ext) {
            Some(Self::Video)
        } else if IMAGES.contains(&ext) {
            Some(Self::Image)
        } else {
            None
        }
    }
    fn id(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Image => "image",
        }
    }
}
#[derive(Clone, Debug, Default)]
struct ConvertCapabilities {
    encoders: String,
    filters: String,
}
impl ConvertCapabilities {
    fn probe(ffmpeg: &Path) -> Option<Self> {
        let encoders = ffmpeg_listing(ffmpeg, "-encoders")?;
        let filters = ffmpeg_listing(ffmpeg, "-filters").unwrap_or_default();
        Some(Self { encoders, filters })
    }
    fn encoder(&self, name: &str) -> bool {
        encoder_listed(&self.encoders, name)
    }
    fn filter(&self, name: &str) -> bool {
        encoder_listed(&self.filters, name)
    }
}
fn ffmpeg_listing(ffmpeg: &Path, flag: &str) -> Option<String> {
    let output = Command::new(ffmpeg)
        .creation_flags(0x08000000)
        .args(["-hide_banner", flag])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}
fn encoder_listed(listing: &str, name: &str) -> bool {
    listing
        .lines()
        .any(|line| line.split_whitespace().nth(1) == Some(name))
}
fn pick_video_encoder(listing: &str) -> Option<VideoEncoder> {
    if encoder_listed(listing, "libx264") {
        Some(VideoEncoder::LibX264)
    } else if encoder_listed(listing, "h264_mf") {
        Some(VideoEncoder::MediaFoundation)
    } else {
        None
    }
}
#[derive(Clone, Debug)]
struct ConvertFormat {
    id: &'static str,
    label: &'static str,
    hint: String,
    recommended: bool,
}
impl ConvertFormat {
    fn new(
        id: &'static str,
        label: &'static str,
        hint: impl Into<String>,
        recommended: bool,
    ) -> Self {
        Self {
            id,
            label,
            hint: hint.into(),
            recommended,
        }
    }
    fn json(&self) -> Value {
        json!({
            "id": self.id,
            "label": self.label,
            "hint": self.hint,
            "recommended": self.recommended,
        })
    }
}
fn webm_codec(caps: &ConvertCapabilities) -> Option<(&'static str, &'static str, &'static str)> {
    if caps.encoder("libvpx-vp9") && caps.encoder("libopus") {
        Some(("libvpx-vp9", "libopus", "VP9 + Opus"))
    } else if caps.encoder("libvpx") && caps.encoder("libopus") {
        Some(("libvpx", "libopus", "VP8 + Opus"))
    } else if caps.encoder("libvpx") && caps.encoder("libvorbis") {
        Some(("libvpx", "libvorbis", "VP8 + Vorbis"))
    } else {
        None
    }
}
fn convert_formats(kind: ConvertKind, caps: &ConvertCapabilities) -> Vec<ConvertFormat> {
    let mut formats = Vec::new();
    match kind {
        ConvertKind::Video => {
            if pick_video_encoder(&caps.encoders).is_some() {
                formats.push(ConvertFormat::new(
                    "mp4",
                    "MP4",
                    "H.264 + AAC · 兼容性最好，可直接播放",
                    true,
                ));
                formats.push(ConvertFormat::new(
                    "mov",
                    "MOV",
                    "H.264 + AAC · QuickTime 容器",
                    false,
                ));
                formats.push(ConvertFormat::new(
                    "mkv",
                    "MKV",
                    "H.264 + AAC · Matroska 容器，适合外部播放器",
                    false,
                ));
            }
            if let Some((_, _, codecs)) = webm_codec(caps) {
                formats.push(ConvertFormat::new(
                    "webm",
                    "WebM",
                    format!("{codecs} · 适合网页，编码较慢"),
                    false,
                ));
            }
            if caps.encoder("gif")
                && ["palettegen", "paletteuse", "fps", "scale"]
                    .iter()
                    .all(|filter| caps.filter(filter))
            {
                formats.push(ConvertFormat::new(
                    "gif",
                    "GIF 动图",
                    "15 fps · 宽 ≤ 720 · 无声，长视频文件较大",
                    false,
                ));
            }
        }
        ConvertKind::Image => {
            if caps.encoder("png") {
                formats.push(ConvertFormat::new("png", "PNG", "无损，支持透明", true));
            }
            if caps.encoder("mjpeg") {
                formats.push(ConvertFormat::new(
                    "jpg",
                    "JPEG",
                    "有损压缩，体积较小，不支持透明",
                    false,
                ));
            }
            if caps.encoder("bmp") {
                formats.push(ConvertFormat::new(
                    "bmp",
                    "BMP",
                    "无压缩位图，体积较大",
                    false,
                ));
            }
            if caps.encoder("libwebp") {
                formats.push(ConvertFormat::new(
                    "webp",
                    "WebP",
                    "高压缩，支持透明",
                    false,
                ));
            }
        }
    }
    formats
}
fn ffmpeg_failure_detail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    line.chars().take(180).collect()
}
fn convert(src: Media, id: u64, format: &str) -> Result<Media> {
    let ffmpeg = media::ffmpeg();
    let kind = ConvertKind::of(&src.info.ext).ok_or("仅支持转换图像或视频")?;
    // A trimmed FFmpeg build may not include libx264 (for example the FDM
    // build only ships Windows Media Foundation's h264_mf and a few image
    // codecs). Show only formats this FFmpeg can actually encode, and pick
    // an available H.264 encoder rather than failing with a generic error.
    let caps = ConvertCapabilities::probe(&ffmpeg).ok_or(
        "未找到可用的 FFmpeg。请安装完整版 FFmpeg，例如：winget install --id Gyan.FFmpeg -e --scope user",
    )?;
    let formats = convert_formats(kind, &caps);
    if !formats.iter().any(|f| f.id == format) {
        return Err(format!("当前 FFmpeg 不支持转换为 {format}").into());
    }
    let mut input = tempfile::Builder::new()
        .suffix(&format!(".{}", src.info.ext))
        .tempfile()?;
    src.copy(0, src.info.size, &mut input)?;
    input.flush()?;
    let ext = format;
    let out = tempfile::Builder::new()
        .suffix(&format!(".{ext}"))
        .tempfile()?;
    let mut cmd = Command::new(ffmpeg);
    cmd.creation_flags(0x08000000)
        .args([
            "-y",
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
        ])
        .arg(input.path());
    match (kind, format) {
        (ConvertKind::Video, "mp4" | "mov" | "mkv") => {
            cmd.args(["-map", "0:v:0", "-map", "0:a:0?", "-c:v"]);
            match pick_video_encoder(&caps.encoders) {
                Some(VideoEncoder::LibX264) => {
                    cmd.args(["libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p"]);
                }
                Some(VideoEncoder::MediaFoundation) => {
                    cmd.args([
                        "h264_mf",
                        "-rate_control",
                        "quality",
                        "-quality",
                        "80",
                        "-pix_fmt",
                        "yuv420p",
                    ]);
                }
                None => return Err("当前 FFmpeg 缺少 H.264 编码器".into()),
            }
            cmd.args([
                "-vf",
                "pad=ceil(iw/2)*2:ceil(ih/2)*2",
                "-c:a",
                "aac",
                "-b:a",
                "160k",
            ]);
            match format {
                "mp4" => cmd.args(["-movflags", "+faststart"]),
                "mov" => cmd.args(["-movflags", "+faststart", "-f", "mov"]),
                _ => cmd.args(["-f", "matroska"]),
            };
        }
        (ConvertKind::Video, "webm") => {
            let (video_codec, audio_codec, _) =
                webm_codec(&caps).ok_or("当前 FFmpeg 缺少 WebM 编码器")?;
            cmd.args(["-map", "0:v:0", "-map", "0:a:0?", "-c:v", video_codec]);
            if video_codec == "libvpx-vp9" {
                cmd.args([
                    "-b:v",
                    "0",
                    "-crf",
                    "32",
                    "-row-mt",
                    "1",
                    "-deadline",
                    "good",
                    "-cpu-used",
                    "2",
                ]);
            } else {
                cmd.args([
                    "-b:v",
                    "4M",
                    "-crf",
                    "30",
                    "-deadline",
                    "good",
                    "-cpu-used",
                    "2",
                ]);
            }
            cmd.args([
                "-vf",
                "scale=trunc(iw/2)*2:trunc(ih/2)*2",
                "-c:a",
                audio_codec,
                "-b:a",
                "128k",
                "-f",
                "webm",
            ]);
        }
        (ConvertKind::Video, "gif") => {
            cmd.args([
                "-map",
                "0:v:0",
                "-an",
                "-sn",
                "-vf",
                "fps=15,scale='min(720,iw)':-2:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=128:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle",
                "-loop",
                "0",
                "-f",
                "gif",
            ]);
        }
        (ConvertKind::Image, "png") => {
            cmd.args(["-frames:v", "1", "-an", "-sn", "-c:v", "png"]);
        }
        (ConvertKind::Image, "jpg") => {
            cmd.args([
                "-frames:v",
                "1",
                "-an",
                "-sn",
                "-c:v",
                "mjpeg",
                "-q:v",
                "2",
                "-pix_fmt",
                "yuvj420p",
            ]);
        }
        (ConvertKind::Image, "bmp") => {
            cmd.args([
                "-frames:v",
                "1",
                "-an",
                "-sn",
                "-c:v",
                "bmp",
                "-pix_fmt",
                "bgr24",
            ]);
        }
        (ConvertKind::Image, "webp") => {
            cmd.args([
                "-frames:v",
                "1",
                "-an",
                "-sn",
                "-c:v",
                "libwebp",
                "-quality",
                "90",
                "-compression_level",
                "4",
            ]);
        }
        _ => return Err("不支持的目标格式".into()),
    }
    let output = cmd.arg(out.path()).output()?;
    if !output.status.success() {
        let detail = ffmpeg_failure_detail(&output.stderr);
        return Err(if detail.is_empty() {
            "FFmpeg 无法转换这个文件".into()
        } else {
            format!("FFmpeg 无法转换这个文件：{detail}").into()
        });
    }
    let size = out.as_file().metadata()?.len();
    let name = Path::new(&src.info.name)
        .with_extension(ext)
        .to_string_lossy()
        .into_owned();
    Ok(Media {
        info: Info {
            id,
            name,
            ext: ext.into(),
            size,
        },
        source: Source::Board(Arc::new(std::sync::Mutex::new(out.into_file())), 0),
    })
}
fn run() -> Result<()> {
    let dir =
        PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("本地数据目录不可用")?).join("RefBoard");
    fs::create_dir_all(&dir)?;
    thread::spawn(preview::trim_cache);
    let clipboard_dir = dir.join("Clipboard");
    thread::spawn(move || {
        clipboard::trim(&clipboard_dir, std::time::Duration::from_secs(7 * 86400))
    });
    let recent = fs::read(dir.join("recent.json"))
        .ok()
        .and_then(|s| serde_json::from_slice(&s).ok())
        .unwrap_or_default();
    // A double-click can start reading the scene while WebView2 initializes.
    let mut args = env::args_os().skip(1);
    let startup = match (args.next(), args.next()) {
        (Some(path), None)
            if matches!(extension(Path::new(&path)).as_str(), "pur" | "rboard")
                && Path::new(&path).is_file() =>
        {
            Some(thread::spawn(move || load_scene(path.into(), 0)))
        }
        _ => None,
    };
    let events = overlay::event_loop(EventLoopBuilder::<Msg>::with_user_event());
    let icon = |size| Icon::from_resource(101, Some(tao::dpi::PhysicalSize::new(size, size))).ok();
    let win = WindowBuilder::new()
        .with_window_icon(icon(32))
        .with_taskbar_icon(icon(256))
        .with_title("RefBoard")
        .with_decorations(false)
        // Tao initializes OLE here, before Wry registers the WebView child drop targets.
        .with_drag_and_drop(true)
        .with_inner_size(LogicalSize::new(1159., 708.))
        .with_min_inner_size(LogicalSize::new(280., 180.))
        .build(&events)?;
    let ipc = events.create_proxy();
    let drop_proxy = events.create_proxy();
    let store = Store::default();
    let media = store.clone();
    let mut context = WebContext::new(Some(dir.join("WebView")));
    let mut web_builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_background_color((24, 24, 24, 255))
        .with_autoplay(true)
        .with_hotkeys_zoom(false)
        .with_default_context_menus(false)
        .with_browser_accelerator_keys(false)
        .with_asynchronous_custom_protocol("board".into(), move |_, req, responder| {
            let media = media.clone();
            let background = req.uri().query().is_some_and(|q| {
                (q.contains("preview=") && !q.starts_with("preview=window,"))
                    || q.contains("still")
                    || q.starts_with("proxy=")
                    || q == "meta"
                    || q.starts_with("vcheck=")
                    || q.starts_with("vprepare=")
            });
            thread::spawn(move || {
                if background {
                    // Thumbnails, previews and PSD stills can decode very large
                    // images. Keep those protocol workers below the UI thread
                    // so loading a board never starves window/pointer input.
                    unsafe {
                        windows_sys::Win32::System::Threading::SetThreadPriority(
                            windows_sys::Win32::System::Threading::GetCurrentThread(),
                            windows_sys::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL,
                        );
                    }
                }
                let response = serve(req, &media).unwrap_or_else(|_| {
                    wry::http::Response::builder()
                        .status(404)
                        .body(Vec::new())
                        .unwrap()
                });
                responder.respond(response);
            });
        })
        .with_navigation_handler(|url| {
            url.starts_with("http://board.localhost/") || url.starts_with("board://localhost/")
        })
        .with_ipc_handler(move |req| {
            if let Ok(v) = serde_json::from_str(req.body()) {
                let _ = ipc.send_event(Msg::Input(v));
            }
        })
        .with_drag_drop_handler(move |ev| {
            let msg = match ev {
                DragDropEvent::Enter { .. } => Msg::Hover(true),
                DragDropEvent::Leave => Msg::Hover(false),
                DragDropEvent::Drop { paths, position } => Msg::Drop(paths, position),
                _ => return true,
            };
            let _ = drop_proxy.send_event(msg);
            true
        });
    // Allow performance diagnostics and user-level GPU tuning without
    // rebuilding. WebView2 ignores the usual environment variable when wry
    // creates its environment options, so forward it explicitly.
    if let Some(args) = env::var("REFBOARD_BROWSER_ARGS")
        .ok()
        .or_else(|| env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").ok())
        .filter(|value| !value.trim().is_empty())
    {
        web_builder = web_builder.with_additional_browser_args(args);
    }
    let web = web_builder.with_url("board://localhost/").build(&win)?;
    let mut app = App {
        startup,
        check_updates_on_ready: true,
        update: None,
        updating: false,
        title_file: None,
        web,
        win,
        proxy: events.create_proxy(),
        store,
        current: None,
        pending: vec![],
        recent,
        dir,
        next: 0,
        dirty: false,
        drag_origin: None,
        overlay: overlay::Overlay::default(),
        deferred_drops: VecDeque::new(),
        busy: false,
        loading: false,
    };
    // Windows routes a drag to one target. Tao reports one event per file
    // for drops on the parent, whereas Wry supplies the entire selection.
    let mut dropped = Vec::new();
    let mut maximized = false;
    events.run(move |event, _, control| {
        *control = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } => {
                let current = app.win.is_maximized();
                if current != maximized {
                    maximized = current;
                    app.notify(json!({"event":"max","value":current}));
                }
                // Windows / tao may drop WS_EX_LAYERED while maximizing,
                // restoring or minimizing. Put the chosen transparency back.
                let _ = app.overlay.restore(&app.win);
            }
            Event::WindowEvent {
                event: WindowEvent::HoveredFile(_),
                ..
            } => {
                app.notify(json!({"event":"hover","active":true}));
            }
            Event::WindowEvent {
                event: WindowEvent::HoveredFileCancelled,
                ..
            } => {
                app.notify(json!({"event":"hover","active":false}));
            }
            Event::WindowEvent {
                event: WindowEvent::DroppedFile(path),
                ..
            } => dropped.push(path),
            Event::MainEventsCleared if !dropped.is_empty() => {
                let point = match (app.win.cursor_position(), app.win.inner_position()) {
                    (Ok(cursor), Ok(origin)) => {
                        (cursor.x as i32 - origin.x, cursor.y as i32 - origin.y)
                    }
                    _ => {
                        let size = app.win.inner_size();
                        (size.width as i32 / 2, size.height as i32 / 2)
                    }
                };
                if let Err(e) = app.handle(Msg::Drop(std::mem::take(&mut dropped), point)) {
                    app.notify(json!({"event":"error","text":e.to_string()}));
                }
                app.drain_deferred();
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if !app.busy {
                    if app.dirty {
                        app.notify(json!({"event":"request","action":"exit"}))
                    } else {
                        crate::proxy::cancel_background_generations();
                        direct::detach_all();
                        *control = ControlFlow::Exit
                    }
                }
            }
            Event::UserEvent(Msg::Exit) => {
                crate::proxy::cancel_background_generations();
                direct::detach_all();
                *control = ControlFlow::Exit
            }
            Event::UserEvent(msg) => {
                if let Err(e) = app.handle(msg) {
                    app.notify(json!({"event":"error","text":e.to_string()}))
                }
                app.drain_deferred();
            }
            _ => (),
        }
    })
}
fn main() {
    updates::wait_for_previous_process();
    updates::cleanup_old();
    // A broken optional helper (for example an FFprobe missing a DLL) must be
    // reported as a normal error/toast, not an OS loader dialog that blocks the
    // caller. Child processes inherit this error mode.
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode,
        };
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }
    if let Err(e) = run() {
        rfd::MessageDialog::new()
            .set_title("RefBoard")
            .set_description(e.to_string())
            .show();
    }
}
