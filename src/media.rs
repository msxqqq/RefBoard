use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    os::windows::{fs::FileExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use wry::http::{Request, Response, header::*};

#[derive(Clone)]
pub enum Source {
    File(PathBuf, u64),
    /// An owned file kept behind a lock by callers that create a `File`
    /// directly (converted videos). Reads briefly clone the handle and then use
    /// positional I/O, so they do not hold the lock while transferring bytes.
    Board(Arc<Mutex<File>>, u64),
    /// A read-only archive handle shared by every asset in a loaded scene.
    /// `seek_read` neither uses nor moves the shared file cursor, so requests
    /// read concurrently without taking a lock.
    Shared(Arc<File>, u64),
    Database(Arc<crate::pur::PurFile>, i64, Option<u64>),
    Bytes(Arc<Vec<u8>>),
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Info {
    pub id: u64,
    pub name: String,
    pub ext: String,
    pub size: u64,
}
#[derive(Clone)]
pub struct Media {
    pub info: Info,
    pub source: Source,
}
pub type Store = Arc<Mutex<HashMap<u64, Media>>>;
pub fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}
pub fn mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" | "apng" => "image/png",
        "jpg" | "jpeg" | "jfif" | "jpe" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "tif" | "tiff" => "image/tiff",
        "heic" | "heif" => "image/heif",
        "tga" => "image/x-tga",
        "psd" => "image/vnd.adobe.photoshop",
        "mpg" | "mpeg" | "m2v" | "vob" => "video/mpeg",
        "ts" | "mts" | "m2ts" => "video/mp2t",
        "3gp" | "3g2" => "video/3gpp",
        "f4v" => "video/mp4",
        other if crate::MOVIES.contains(&other) || crate::IMAGES.contains(&other) => {
            "application/octet-stream"
        }
        _ => return None,
    })
}
impl Media {
    pub fn ui_info(&self) -> serde_json::Value {
        let mut value = serde_json::json!(self.info);
        value["attachment"] = (self.info.size == 0 || mime(&self.info.ext).is_none()).into();
        let ext = self.info.ext.as_str();
        if crate::MOVIES.contains(&ext) {
            value["movie"] = true.into();
        } else if crate::IMAGES.contains(&ext)
            && !matches!(
                ext,
                "png"
                    | "apng"
                    | "jpg"
                    | "jpeg"
                    | "jpe"
                    | "jfif"
                    | "webp"
                    | "avif"
                    | "bmp"
                    | "gif"
                    | "svg"
                    | "ico"
            )
        {
            value["still"] = true.into();
        }
        if matches!(
            self.info.ext.as_str(),
            "png" | "jpg" | "jpeg" | "jfif" | "psd"
        ) && let Some(dims) = crate::preview::dimensions_media(self)
        {
            value["dimensions"] = serde_json::json!(dims);
        }
        value
    }
    pub fn from_path(path: PathBuf, id: u64) -> Result<Self> {
        let ext = extension(&path);
        let meta = File::open(&path)?.metadata()?;
        if !meta.is_file() {
            return Err("请选择普通文件".into());
        }
        let size = meta.len();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            info: Info {
                id,
                name,
                ext,
                size,
            },
            source: Source::File(path, 0),
        })
    }
    pub fn extract(&self, path: &Path) -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or("目录不可用")?)?;
        self.copy(0, self.info.size, &mut temp)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }
    pub fn copy(&self, offset: u64, len: u64, mut out: impl Write) -> Result<()> {
        if offset
            .checked_add(len)
            .is_none_or(|end| end > self.info.size)
        {
            return Err("无效的媒体范围".into());
        }
        let position = |start: u64| -> Result<u64> {
            start
                .checked_add(offset)
                .ok_or_else(|| "无效的媒体范围".into())
        };
        match &self.source {
            Source::Board(file, start) => {
                // Keep the critical section to a handle duplication: positional
                // reads on the clone do not share a cursor with other requests.
                let handle = file.lock().unwrap().try_clone()?;
                copy_at(&handle, position(*start)?, len, &mut out)?;
            }
            Source::Shared(file, start) => {
                copy_at(file, position(*start)?, len, &mut out)?;
            }
            Source::File(path, start) => {
                let file = File::open(path)?;
                copy_at(&file, position(*start)?, len, &mut out)?;
            }
            Source::Bytes(data) => {
                out.write_all(&data[offset as usize..(offset + len) as usize])?;
            }
            Source::Database(scene, id, _) => {
                let db = scene.connect()?;
                let mut blob = db.blob_open("main", "images", "data", *id, true)?;
                blob.seek(SeekFrom::Start(offset))?;
                let n = std::io::copy(&mut blob.take(len), &mut out)?;
                if n != len {
                    return Err("媒体数据不完整".into());
                }
            }
        }
        Ok(())
    }
}
/// Copy exactly `len` bytes at `offset` with positional reads.
///
/// `FileExt::seek_read` passes an explicit offset to `ReadFile` without
/// touching the handle's shared file pointer, so many protocol workers can
/// read the same `File` at once. 256 KiB chunks cut the syscall count for
/// multi-megabyte responses without allocating a large buffer per request.
fn copy_at(file: &File, offset: u64, len: u64, out: &mut impl Write) -> Result<()> {
    const CHUNK: usize = 256 * 1024;
    let mut buf = vec![0u8; len.min(CHUNK as u64) as usize];
    let mut done = 0u64;
    while done < len {
        let want = (len - done).min(buf.len() as u64) as usize;
        let n = file.seek_read(&mut buf[..want], offset + done)?;
        if n == 0 {
            return Err("媒体数据不完整".into());
        }
        out.write_all(&buf[..n])?;
        done += n as u64;
    }
    Ok(())
}
// At overview scale keep just the first complete GIF frame in memory.
enum GifScan {
    /// Offset just past the first image's block terminator.
    Frame(usize),
    /// The prefix ends before the first frame is complete.
    More,
    /// The block stream is not a GIF image/extension chain.
    Invalid,
}
fn gif_scan(b: &[u8]) -> GifScan {
    fn palette(flags: u8) -> usize {
        if flags & 128 == 0 {
            0
        } else {
            6 << (flags & 7)
        }
    }
    if b.len() < 13 {
        return GifScan::More;
    }
    let mut i = 13 + palette(b[10]);
    loop {
        let Some(&block) = b.get(i) else {
            return GifScan::More;
        };
        let image = match block {
            0x21 => {
                i += 2;
                false
            }
            0x2c => {
                let Some(&flags) = b.get(i + 9) else {
                    return GifScan::More;
                };
                i += 11 + palette(flags);
                true
            }
            _ => return GifScan::Invalid,
        };
        loop {
            let Some(&n) = b.get(i) else {
                return GifScan::More;
            };
            let n = n as usize;
            i += 1 + n;
            if n == 0 {
                break;
            }
        }
        if image {
            return GifScan::Frame(i);
        }
    }
}
/// Read the smallest prefix that holds the first complete GIF frame.
///
/// The previous implementation always copied `min(size, 4 MiB)` before
/// parsing; most GIFs finish their first frame in well under 256 KiB. Growth
/// doubles the window, and malformed or oversized frames still produce the
/// exact same bytes as the old full-window path.
fn gif_poster(item: &Media, size: u64) -> Result<Vec<u8>> {
    const WINDOW: u64 = 4 * 1024 * 1024;
    const FIRST: u64 = 256 * 1024;
    let cap = size.min(WINDOW) as usize;
    let mut data = Vec::with_capacity(cap);
    let mut want = cap.min(FIRST as usize);
    loop {
        if data.len() < want {
            item.copy(data.len() as u64, (want - data.len()) as u64, &mut data)?;
        }
        match gif_scan(&data) {
            GifScan::Frame(end) => {
                data.truncate(end);
                data.push(0x3b);
                return Ok(data);
            }
            GifScan::More if want < cap => want = (want * 2).min(cap),
            GifScan::More | GifScan::Invalid => {
                if data.len() < cap {
                    item.copy(data.len() as u64, (cap - data.len()) as u64, &mut data)?;
                }
                return Ok(data);
            }
        }
    }
}
#[derive(Serialize)]
pub(crate) struct GifTimeline {
    pub(crate) times: Vec<f64>,
    pub(crate) duration: f64,
    pub(crate) loops: u16,
    pub(crate) width: u16,
    pub(crate) height: u16,
}
/// Lightweight GIF timeline, mirroring `gifTimeline` in ui/playback.js so the
/// player can index frames and time playback without downloading and parsing
/// the full GIF in JavaScript. Frame delays are centiseconds; delays below two
/// ticks (including the zero-delay fast path) count as 10 cs, exactly like the
/// browser helper.
pub(crate) fn gif_timeline(bytes: &[u8]) -> Result<GifTimeline> {
    fn palette(flags: u8) -> usize {
        if flags & 128 == 0 {
            0
        } else {
            6 << (flags & 7)
        }
    }
    if bytes.len() < 13 {
        return Err("无法读取 GIF 帧".into());
    }
    let width = u16::from_le_bytes([bytes[6], bytes[7]]);
    let height = u16::from_le_bytes([bytes[8], bytes[9]]);
    let mut pos = 13 + palette(bytes[10]);
    let mut times = Vec::new();
    let mut ticks = 0u64;
    let mut delay = 10u32;
    let mut loops = 0u16;
    while pos < bytes.len() && bytes[pos] != 0x3b {
        match bytes[pos] {
            0x21 => {
                if bytes.get(pos + 1) == Some(&0xf9) {
                    let low = bytes.get(pos + 4).copied().unwrap_or(0) as u32;
                    let high = bytes.get(pos + 5).copied().unwrap_or(0) as u32;
                    delay = low | (high << 8);
                    if delay < 2 {
                        delay = 10;
                    }
                } else if bytes.get(pos + 1) == Some(&0xff)
                    && bytes.get(pos + 2) == Some(&0x0b)
                    && pos + 18 < bytes.len()
                {
                    let name = &bytes[pos + 3..pos + 14];
                    if (name == b"NETSCAPE2.0".as_slice() || name == b"ANIMEXTS1.0".as_slice())
                        && bytes[pos + 14] == 3
                    {
                        loops = u16::from_le_bytes([bytes[pos + 16], bytes[pos + 17]]);
                    }
                }
                pos += 2;
            }
            0x2c => {
                times.push(ticks as f64 / 100.0);
                ticks += u64::from(delay);
                delay = 10;
                let flags = bytes.get(pos + 9).copied().unwrap_or(0);
                pos += 11 + palette(flags);
            }
            _ => return Err("GIF 图像块无效".into()),
        }
        while pos < bytes.len() {
            let length = bytes[pos] as usize;
            pos += 1;
            if length == 0 {
                break;
            }
            pos += length;
        }
    }
    if times.is_empty() || pos > bytes.len() {
        return Err("无法读取 GIF 帧".into());
    }
    Ok(GifTimeline {
        times,
        duration: ticks as f64 / 100.0,
        loops,
        width,
        height,
    })
}
// The metadata request and overview encoder use the same frame delays.
// Hash while reading the timeline so a following cache probe skips a second
// full source read. Cache only small timelines, never the compressed images.
pub(crate) fn gif_info(item: &Media) -> Result<(String, Arc<GifTimeline>)> {
    type Timelines = Mutex<HashMap<String, Arc<GifTimeline>>>;
    static CACHE: OnceLock<Timelines> = OnceLock::new();
    if item.info.size > 512 * 1024 * 1024 {
        return Err("GIF 过大".into());
    }
    let mut data = Vec::new();
    let key = crate::proxy::image_cache_key(item, &mut data)?;
    let cache = CACHE.get_or_init(Default::default);
    if let Some(timeline) = cache.lock().unwrap().get(&key).cloned() {
        return Ok((key, timeline));
    }
    if data.is_empty() {
        item.copy(0, item.info.size, &mut data)?;
    }
    let timeline = Arc::new(gif_timeline(&data)?);
    if timeline.times.len() <= 4096 {
        let mut entries = cache.lock().unwrap();
        if entries.len() >= 512 {
            entries.clear();
        }
        entries.insert(key.clone(), timeline.clone());
    }
    Ok((key, timeline))
}

fn gif_meta(item: &Media) -> Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Meta<'a> {
        #[serde(flatten)]
        timeline: &'a GifTimeline,
        bytes: u64,
        cached: Vec<u32>,
    }
    let (key, timeline) = gif_info(item)?;
    Ok(serde_json::to_vec(&Meta {
        timeline: &timeline,
        bytes: item.info.size,
        cached: crate::proxy::cached_gif_tiers(&key),
    })?)
}
fn byte_range(header: &str, size: u64) -> Option<(u64, u64)> {
    let (start, end) = header.strip_prefix("bytes=")?.split_once('-')?;
    if start.is_empty() {
        let len = end.parse::<u64>().ok()?.min(size);
        return (len > 0).then_some((size - len, len));
    }
    let start = start.parse::<u64>().ok()?;
    if start >= size {
        return None;
    }
    let last = if end.is_empty() {
        size - 1
    } else {
        end.parse::<u64>().ok()?.min(size - 1)
    };
    if last < start {
        return None;
    }
    Some((start, (last - start + 1).min(4 * 1024 * 1024)))
}
pub fn serve(request: Request<Vec<u8>>, store: &Store) -> Result<Response<Vec<u8>>> {
    let path = request.uri().path();
    let response = Response::builder()
        .header(CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff");
    let resource = match path {
        "/" => Some(("text/html; charset=utf-8", include_str!("../ui/index.html"))),
        "/board.js" => Some((
            "text/javascript; charset=utf-8",
            include_str!("../ui/board.js"),
        )),
        "/frames.js" => Some((
            "text/javascript; charset=utf-8",
            include_str!("../ui/frames.js"),
        )),
        "/previews.js" => Some((
            "text/javascript; charset=utf-8",
            include_str!("../ui/previews.js"),
        )),
        "/playback.js" => Some((
            "text/javascript; charset=utf-8",
            include_str!("../ui/playback.js"),
        )),
        "/cards.js" => Some((
            "text/javascript; charset=utf-8",
            include_str!("../ui/cards.js"),
        )),
        "/style.css" => Some(("text/css; charset=utf-8", include_str!("../ui/style.css"))),
        _ => None,
    };
    if let Some((mime, data)) = resource {
        return Ok(response
            .header(CONTENT_TYPE, mime)
            .body(data.as_bytes().to_vec())?);
    }
    if let Some(rest) = path.strip_prefix("/embed/") {
        let id = rest.parse::<u64>()?;
        if let Some((bytes, w, h)) = crate::embed::frame(id) {
            return Ok(Response::builder()
                .header(CACHE_CONTROL, "no-store")
                .header("X-Content-Type-Options", "nosniff")
                .header(CONTENT_TYPE, "image/jpeg")
                .header("X-Embed-Width", w.to_string())
                .header("X-Embed-Height", h.to_string())
                .header(CONTENT_LENGTH, bytes.len())
                .body(bytes.as_ref().clone())?);
        }
        return Ok(Response::builder().status(404).body(Vec::new())?);
    }
    let id = path
        .strip_prefix("/media/")
        .ok_or("未知路径")?
        .parse::<u64>()?;
    let item = store
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or("素材已失效")?;
    // Keep legacy 360 responses compatible. Adaptive GIFs share the same
    // bounded file reads as videos, including HEAD without a body.
    let query = request.uri().query().unwrap_or("");
    if query == "proxy=360" {
        let spec = "360";
        let data = crate::proxy::render(&item, spec)?;
        let response = response
            .header(CONTENT_TYPE, "image/gif")
            .header(CONTENT_LENGTH, data.len());
        return Ok(if request.method() == "HEAD" {
            response.body(vec![])?
        } else {
            response.body(data)?
        });
    }
    // Probe/generate without transferring a full MP4. The player subsequently
    // uses the same bounded byte-range path as originals, including for seeks.
    if let Some(spec) = query.strip_prefix("vcheck=") {
        let status = crate::proxy::probe_video(&item, spec)?;
        return Ok(response
            .header(CONTENT_TYPE, "text/plain")
            .header(CONTENT_LENGTH, status.len())
            .body(status.as_bytes().to_vec())?);
    }
    if let Some(spec) = query.strip_prefix("vprepare=") {
        crate::proxy::video_file(&item, spec)?;
        return Ok(response.header(CONTENT_LENGTH, 0).body(Vec::new())?);
    }
    let item = if let Some(spec) = query.strip_prefix("proxy=") {
        Media::from_path(crate::proxy::gif_file(&item, spec)?, id)?
    } else if let Some(spec) = query.strip_prefix("vproxy=") {
        Media::from_path(crate::proxy::video_file(&item, spec)?, id)?
    } else {
        item
    };
    let info = &item.info;
    // Lightweight GIF timeline: lets the player index frames and time the
    // native/proxy start without downloading and parsing the full GIF in JS.
    if info.ext == "gif" && request.uri().query() == Some("meta") {
        let meta = gif_meta(&item)?;
        let response = response
            .header(CONTENT_TYPE, "application/json")
            .header(CONTENT_LENGTH, meta.len());
        return Ok(if request.method() == "HEAD" {
            response.body(vec![])?
        } else {
            response.body(meta)?
        });
    }
    if request.uri().query() == Some("still") {
        let (mime, bytes) = crate::preview::still(&item)?;
        return Ok(response
            .header(CONTENT_TYPE, mime)
            .header(CONTENT_LENGTH, bytes.len())
            .body(bytes)?);
    }
    if let Some(spec) = request.uri().query().and_then(|q| q.strip_prefix("frame=")) {
        let seconds: f64 = spec.parse().map_err(|_| "无效的时间点")?;
        let bytes = crate::preview::frame_at(&item, seconds)?;
        return Ok(response
            .header(CONTENT_TYPE, "image/png")
            .header(CONTENT_LENGTH, bytes.len())
            .body(bytes)?);
    }
    if let Some(spec) = request
        .uri()
        .query()
        .and_then(|q| q.strip_prefix("preview="))
    {
        let bytes = crate::preview::render(&item, spec)?;
        return Ok(response
            .header(CONTENT_TYPE, "image/bmp")
            .header(CONTENT_LENGTH, bytes.len())
            .body(bytes)?);
    }
    if request.uri().query() == Some("frames") && crate::MOVIES.contains(&info.ext.as_str()) {
        let times = video_frames(&item)?;
        return Ok(response
            .header(CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&times)?)?);
    }
    let size = info.size;
    let mut response = response
        .header(ACCEPT_RANGES, "bytes")
        .header(CONTENT_TYPE, mime(&info.ext).ok_or("格式无效")?);
    if request.method() == "HEAD" {
        return Ok(response.header(CONTENT_LENGTH, size).body(vec![])?);
    }
    if info.ext == "gif" && request.uri().query() == Some("poster") {
        let data = gif_poster(&item, size)?;
        return Ok(response.header(CONTENT_LENGTH, data.len()).body(data)?);
    }
    let (start, len) = if let Some(range) = request.headers().get(RANGE) {
        let Some((start, len)) = byte_range(range.to_str()?, size) else {
            return Ok(response
                .status(416)
                .header(CONTENT_RANGE, format!("bytes */{size}"))
                .body(vec![])?);
        };
        // Chromium opens every metadata preload with bytes=0-. Limit the
        // initial burst on dense boards, then retain 4 MiB for streaming.
        let len = if range == "bytes=0-" && crate::MOVIES.contains(&info.ext.as_str()) {
            len.min(256 * 1024)
        } else {
            len
        };
        response = response.status(206).header(
            CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", start + len - 1),
        );
        (start, len)
    } else {
        (0, size)
    };
    if len > 512 * 1024 * 1024 {
        return Err("媒体需要分段加载".into());
    }
    let mut data = Vec::with_capacity(len as usize);
    item.copy(start, len, &mut data)?;
    Ok(response.header(CONTENT_LENGTH, data.len()).body(data)?)
}
// Packet order may differ from presentation order (B-frames). Keep real time
// stamps, including unequal gaps, instead of calculating frame/fps.
fn presentation_times(text: &str) -> Result<Vec<f64>> {
    let mut start = None;
    let mut times = Vec::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("start_time=") {
            start = value.parse::<f64>().ok().filter(|v| v.is_finite());
        } else if let Some(value) = line.strip_prefix("pts_time=") {
            let mut fields = value.split('|');
            let stamp = fields.next().unwrap_or_default();
            if fields.any(|f| {
                f.strip_prefix("flags=")
                    .is_some_and(|flags| flags.contains('D'))
            }) {
                continue;
            }
            if let Ok(t) = stamp.parse::<f64>()
                && t.is_finite()
            {
                times.push(t);
            }
        }
    }
    times.sort_unstable_by(f64::total_cmp);
    let first = *times.first().ok_or("视频没有可读取的时间戳")?;
    let origin = start.unwrap_or(first);
    for t in &mut times {
        *t = (*t - origin).max(0.);
    }
    times.dedup();
    Ok(times)
}
pub fn ffmpeg() -> PathBuf {
    if let Some(path) = std::env::var_os("REFBOARD_FFMPEG") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return path;
        }
    }
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|dir| dir.join("Microsoft/WinGet/Links/ffmpeg.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("ffmpeg.exe"))
}

// Optional helpers may be absent or broken (for example an FFprobe build that
// lacks its DLLs). Validate once, silently, and never let the Windows loader
// show a blocking "missing DLL" dialog for a tool the app can live without.
fn quiet_helper_errors() {
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode,
        };
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }
}

fn ffprobe() -> Option<PathBuf> {
    static CACHE: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let mut candidates = Vec::new();
            if let Some(path) = std::env::var_os("REFBOARD_FFPROBE") {
                candidates.push(PathBuf::from(path));
            }
            if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
                candidates.push(PathBuf::from(dir).join("Microsoft/WinGet/Links/ffprobe.exe"));
            }
            candidates.push(PathBuf::from("ffprobe.exe"));
            candidates.into_iter().find(|path| ffprobe_works(path))
        })
        .clone()
}

fn ffprobe_works(path: &Path) -> bool {
    let Ok(mut child) = Command::new(path)
        .arg("-version")
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(15)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn normalize_times(times: &mut Vec<f64>) -> Result<()> {
    times.retain(|t| t.is_finite());
    times.sort_unstable_by(f64::total_cmp);
    let first = *times.first().ok_or("视频没有可读取的时间戳")?;
    for t in times.iter_mut() {
        *t = (*t - first).max(0.);
    }
    times.dedup_by(|a, b| (*a - *b).abs() <= 1e-9);
    Ok(())
}

// FFmpeg's framecrc muxer prints each packet without decoding it:
//   0, dts, pts, duration, size, crc, [F=0xflags]
// with the time base in a preceding "#tb 0: n/d" header. This is a fast,
// FFprobe-free fallback for frame stepping (and the only external tool needed
// when FFprobe is missing). AV_PKT_FLAG_DISCARD is 0x4.
fn framecrc_times(text: &str) -> Result<Vec<f64>> {
    let mut timebase = None;
    let mut raw = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("#tb 0:") {
            if let Some((num, den)) = rest.trim().split_once('/')
                && let (Ok(num), Ok(den)) = (num.trim().parse::<f64>(), den.trim().parse::<f64>())
                && num > 0.
                && den > 0.
            {
                timebase = Some((num, den));
            }
            continue;
        }
        if !line.starts_with("0,") {
            continue;
        }
        let cols: Vec<_> = line.split(',').map(str::trim).collect();
        if cols.len() < 3 {
            continue;
        }
        let Ok(pts) = cols[2].parse::<i64>() else {
            continue;
        };
        let Some((num, den)) = timebase else {
            continue;
        };
        let flags = cols
            .iter()
            .skip(5)
            .find_map(|c| {
                c.strip_prefix("F=0x")
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            })
            .unwrap_or(0);
        if flags & 4 != 0 {
            continue;
        }
        raw.push(pts as f64 * num / den);
    }
    normalize_times(&mut raw)?;
    Ok(raw)
}

// Last-resort fallback: decode through FFmpeg's showinfo filter and take the
// presentation timestamps it prints. Slower than framecrc, but works for
// containers/codecs where stream copy into framecrc is unavailable.
fn showinfo_times(text: &str) -> Result<Vec<f64>> {
    let mut raw = Vec::new();
    for line in text.lines() {
        if !line.contains("Parsed_showinfo") {
            continue;
        }
        let Some(pos) = line.find("pts_time:") else {
            continue;
        };
        let token = line[pos + 9..].split_whitespace().next().unwrap_or("");
        if let Ok(t) = token.parse::<f64>()
            && t.is_finite()
        {
            raw.push(t);
        }
    }
    normalize_times(&mut raw)?;
    Ok(raw)
}

fn ffmpeg_framecrc(path: &Path) -> Result<Vec<f64>> {
    let output = Command::new(ffmpeg())
        .creation_flags(0x08000000)
        .args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
        ])
        .arg(path)
        .args([
            "-map", "0:v:0", "-an", "-sn", "-c", "copy", "-f", "framecrc", "-",
        ])
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err("FFmpeg 无法读取视频帧索引".into());
    }
    framecrc_times(&String::from_utf8_lossy(&output.stdout))
}

fn ffmpeg_showinfo(path: &Path) -> Result<Vec<f64>> {
    let output = Command::new(ffmpeg())
        .creation_flags(0x08000000)
        .args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "info",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
        ])
        .arg(path)
        .args([
            "-map", "0:v:0", "-an", "-sn", "-vf", "showinfo", "-f", "null", "-",
        ])
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err("FFmpeg 无法解码视频帧时间戳".into());
    }
    showinfo_times(&String::from_utf8_lossy(&output.stderr))
}

fn ffprobe_frames(probe: &Path, path: &Path) -> Result<Vec<f64>> {
    let output = Command::new(probe)
        .creation_flags(0x08000000)
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts_time,flags:format=start_time",
            "-of",
            "compact=p=0:nk=0",
            "-i",
        ])
        .arg(path)
        .output()?;
    if !output.status.success() {
        return Err("无法读取视频帧索引".into());
    }
    let times = presentation_times(std::str::from_utf8(&output.stdout)?)?;
    if times.is_empty() {
        return Err("视频没有可读取的时间戳".into());
    }
    Ok(times)
}

fn video_frames(item: &Media) -> Result<Vec<f64>> {
    quiet_helper_errors();
    // Media embedded in a scene needs a seekable source for containers with
    // the index at the end. The temporary file is released after probing.
    let mut temporary;
    let path = match &item.source {
        Source::File(path, 0) => path.as_path(),
        _ => {
            temporary = tempfile::Builder::new()
                .suffix(&format!(".{}", item.info.ext))
                .tempfile()?;
            item.copy(0, item.info.size, &mut temporary)?;
            temporary.flush()?;
            temporary.path()
        }
    };
    if let Some(probe) = ffprobe() {
        if let Ok(times) = ffprobe_frames(&probe, path) {
            return Ok(times);
        }
    }
    if let Ok(times) = ffmpeg_framecrc(path) {
        return Ok(times);
    }
    ffmpeg_showinfo(path)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn gif_image(frame_data: &[u8]) -> Vec<u8> {
        // 1x1 GIF89a, two-entry global colour table, one image frame. The
        // payload is split into legal sub-blocks and terminated by a zero
        // length block just like a real GIF's first frame.
        let mut gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00".to_vec();
        gif.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
        gif.extend_from_slice(&[0x21, 0xf9, 0x04, 0, 0, 0, 0, 0]);
        gif.extend_from_slice(&[0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2]);
        for block in frame_data.chunks(255) {
            gif.push(block.len() as u8);
            gif.extend_from_slice(block);
        }
        gif.push(0);
        gif
    }
    fn media_of(ext: &str, data: Vec<u8>) -> Media {
        Media {
            info: Info {
                id: 1,
                name: format!("sample.{ext}"),
                ext: ext.into(),
                size: data.len() as u64,
            },
            source: Source::Bytes(Arc::new(data)),
        }
    }
    #[test]
    fn framecrc_timeline_sorts_drops_discarded_packets_and_uses_time_base() {
        let data = "#tb 0: 1/1000\n\
            0, 0, 0, 40, 9, 0x0\n\
            0, 40, 80, 40, 9, 0x0\n\
            0, 80, 40, 40, 9, 0x0, F=0x0\n\
            0, 120, 120, 40, 9, 0x0, F=0x4\n\
            0, 160, N/A, 40, 9, 0x0\n";
        let times = framecrc_times(data).unwrap();
        assert_eq!(times.len(), 3);
        assert!((times[0] - 0.).abs() < 1e-9);
        assert!((times[1] - 0.04).abs() < 1e-9);
        assert!((times[2] - 0.08).abs() < 1e-9);
        assert!(framecrc_times("#tb 0: 1/1000\n").is_err());
    }
    #[test]
    fn showinfo_timeline_is_sorted_and_origin_relative() {
        let data = "[Parsed_showinfo_0 @ 0x1] n: 1 pts: 2 pts_time:0.080000 pos: 1 fmt:yuv420p\n\
            [Parsed_showinfo_0 @ 0x1] n: 0 pts: 1 pts_time:0.040000 pos: 0 fmt:yuv420p\n\
            unrelated line\n\
            [Parsed_showinfo_0 @ 0x1] n: 2 pts: 3 pts_time:0.120000 pos: 2 fmt:yuv420p\n";
        let times = showinfo_times(data).unwrap();
        assert_eq!(times.len(), 3);
        assert!((times[0] - 0.).abs() < 1e-9);
        assert!((times[1] - 0.04).abs() < 1e-9);
        assert!((times[2] - 0.08).abs() < 1e-9);
        assert!(showinfo_times("no frames here").is_err());
    }
    #[test]
    fn variable_frame_spacing_and_decode_order() {
        let data = "pts_time=0.500000|flags=K__\npts_time=0.720000|flags=___\npts_time=0.540000|flags=___\npts_time=0.400000|flags=_D_\nstart_time=0.500000\n";
        let times = presentation_times(data).unwrap();
        assert_eq!(times.len(), 3);
        assert!((times[1] - 0.04).abs() < 0.000001);
        assert!((times[2] - 0.22).abs() < 0.000001);
    }
    #[test]
    fn seeking() {
        assert_eq!(byte_range("bytes=20-30", 24), Some((20, 4)));
        assert_eq!(byte_range("bytes=-3", 24), Some((21, 3)));
        assert_eq!(byte_range("bytes=24-", 24), None);
        assert_eq!(byte_range("bytes=0-", 1 << 33), Some((0, 4194304)));
        assert_eq!(byte_range("bytes=0-0", 24), Some((0, 1)));
        assert_eq!(byte_range("bytes=-30", 24), Some((0, 24)));
        assert_eq!(byte_range("bytes=-0", 24), None);
        assert_eq!(byte_range("bytes=5-2", 24), None);
        assert_eq!(byte_range("bytes=0-", 0), None);
        assert_eq!(byte_range("bytes=0-1,3-4", 24), None);
        assert_eq!(byte_range("items=0-1", 24), None);
    }
    #[test]
    fn gif_scan_waits_for_each_part_of_the_first_frame() {
        let gif = gif_image(&[1, 2, 3]);
        let end = gif.len();
        assert!(matches!(gif_scan(&gif), GifScan::Frame(i) if i == end));
        // Every prefix short of the block terminator must ask for more data;
        // none of them may be mistaken for a complete frame.
        for cut in 0..end {
            assert!(
                matches!(gif_scan(&gif[..cut]), GifScan::More),
                "prefix {cut}"
            );
        }
        let mut two = gif.clone();
        two.extend_from_slice(&gif_image(&[9; 600]));
        two.push(0x3b);
        assert!(matches!(gif_scan(&two), GifScan::Frame(i) if i == end));
        assert!(matches!(
            gif_scan(b"not a gif, just some bytes"),
            GifScan::Invalid
        ));
    }
    #[test]
    fn gif_poster_stops_at_the_end_of_the_first_frame() -> Result<()> {
        // Above the initial 256 KiB window so the doubled reads are exercised.
        let frame_data: Vec<u8> = (0..700_000u32).map(|n| (n >> 3) as u8).collect();
        let mut gif = gif_image(&frame_data);
        let first_end = gif.len();
        gif.extend_from_slice(&gif_image(&[7; 4096]));
        gif.push(0x3b);
        let total = gif.len() as u64;
        let poster = gif_poster(&media_of("gif", gif.clone()), total)?;
        assert_eq!(poster.len(), first_end + 1);
        assert_eq!(&poster[..first_end], &gif[..first_end]);
        assert_eq!(poster[first_end], 0x3b);
        Ok(())
    }
    #[test]
    fn gif_poster_keeps_window_limit_for_oversized_frames() -> Result<()> {
        // The first frame terminator lies beyond the legacy 4 MiB window, so
        // the response must be exactly the first 4 MiB of the file, unchanged.
        let frame = vec![0x55u8; 4 * 1024 * 1024 + 4096];
        let mut gif = gif_image(&frame);
        gif.push(0x3b);
        let total = gif.len() as u64;
        let poster = gif_poster(&media_of("gif", gif.clone()), total)?;
        assert_eq!(poster.len(), 4 * 1024 * 1024);
        assert_eq!(poster, &gif[..4 * 1024 * 1024]);
        Ok(())
    }
    #[test]
    fn gif_poster_preserves_window_for_malformed_or_short_gifs() -> Result<()> {
        let short = b"not a gif".to_vec();
        assert_eq!(
            gif_poster(&media_of("gif", short.clone()), short.len() as u64)?,
            short
        );
        // Valid header, but the file ends before any image block.
        let mut header_only = b"GIF89a\x01\x00\x01\x00\x80\x00\x00".to_vec();
        header_only.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
        let n = header_only.len() as u64;
        assert_eq!(
            gif_poster(&media_of("gif", header_only.clone()), n)?,
            header_only
        );
        Ok(())
    }
    fn gif_timeline_header(width: u16, height: u16) -> Vec<u8> {
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&width.to_le_bytes());
        gif.extend_from_slice(&height.to_le_bytes());
        gif.extend_from_slice(&[0x80, 0, 0]);
        gif.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
        gif
    }
    fn gif_loop_extension(name: &[u8; 11], loops: u16) -> Vec<u8> {
        let mut ext = vec![0x21, 0xff, 0x0b];
        ext.extend_from_slice(name);
        ext.extend_from_slice(&[3, 1]);
        ext.extend_from_slice(&loops.to_le_bytes());
        ext.push(0);
        ext
    }
    fn gif_tick_frame(width: u16, height: u16, delay: Option<u16>, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(delay) = delay {
            out.extend_from_slice(&[0x21, 0xf9, 0x04, 0, delay as u8, (delay >> 8) as u8, 0, 0]);
        }
        out.push(0x2c);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.push(0);
        out.push(2);
        for block in data.chunks(255) {
            out.push(block.len() as u8);
            out.extend_from_slice(block);
        }
        out.push(0);
        out
    }
    #[test]
    fn gif_timeline_follows_the_ui_gif_timeline_rules() -> Result<()> {
        let mut gif = gif_timeline_header(640, 360);
        gif.extend_from_slice(&gif_loop_extension(b"NETSCAPE2.0", 3));
        gif.extend_from_slice(&gif_tick_frame(640, 360, Some(7), &[1, 2, 3]));
        gif.extend_from_slice(&gif_tick_frame(640, 360, Some(0), &[4, 5]));
        gif.extend_from_slice(&gif_tick_frame(640, 360, Some(1), &[6, 7]));
        gif.extend_from_slice(&gif_tick_frame(640, 360, Some(2), &[8]));
        gif.extend_from_slice(&gif_tick_frame(640, 360, None, &[9]));
        gif.push(0x3b);
        // Bytes after the trailer are ignored, just like the browser helper.
        gif.extend_from_slice(b"trailing garbage");
        let timeline = gif_timeline(&gif)?;
        assert_eq!((timeline.width, timeline.height), (640, 360));
        assert_eq!(timeline.loops, 3);
        // 7 cs; 0 cs -> 10 cs; 1 cs -> 10 cs; 2 cs; no GCE -> 10 cs.
        assert_eq!(timeline.times, vec![0.0, 0.07, 0.17, 0.27, 0.29]);
        assert_eq!(timeline.duration, 0.39);
        Ok(())
    }
    #[test]
    fn gif_timeline_reads_loop_count_and_defaults() -> Result<()> {
        let mut infinite = gif_timeline_header(10, 20);
        infinite.extend_from_slice(&gif_loop_extension(b"NETSCAPE2.0", 0));
        infinite.extend_from_slice(&gif_tick_frame(10, 20, Some(15), &[1]));
        infinite.push(0x3b);
        let timeline = gif_timeline(&infinite)?;
        assert_eq!(
            (timeline.width, timeline.height, timeline.loops),
            (10, 20, 0)
        );
        assert_eq!(timeline.times, vec![0.0]);
        assert_eq!(timeline.duration, 0.15);

        // ANIMEXTS1.0 is accepted as another loop extension name.
        let mut anim = gif_timeline_header(30, 40);
        anim.extend_from_slice(&gif_loop_extension(b"ANIMEXTS1.0", 2));
        anim.extend_from_slice(&gif_tick_frame(30, 40, None, &[1, 2]));
        anim.push(0x3b);
        let timeline = gif_timeline(&anim)?;
        assert_eq!((timeline.width, timeline.height), (30, 40));
        assert_eq!(timeline.loops, 2);
        assert_eq!(timeline.times, vec![0.0]);
        assert_eq!(timeline.duration, 0.10);

        // Without a loop extension (or GCE), the browser helper reports 0 loops
        // and a default 10 cs frame delay.
        let mut plain = gif_timeline_header(5, 6);
        plain.extend_from_slice(&gif_tick_frame(5, 6, None, &[1]));
        plain.push(0x3b);
        let timeline = gif_timeline(&plain)?;
        assert_eq!(timeline.loops, 0);
        assert_eq!(timeline.duration, 0.10);
        Ok(())
    }
    #[test]
    fn gif_timeline_rejects_invalid_streams() {
        assert!(gif_timeline(b"not a gif").is_err());
        let mut no_frames = gif_timeline_header(10, 10);
        no_frames.push(0x3b);
        assert!(gif_timeline(&no_frames).is_err());
        let mut bad_block = gif_timeline_header(10, 10);
        bad_block.push(0x99);
        assert!(gif_timeline(&bad_block).is_err());
        // A sub-block that claims more bytes than remain overruns the buffer.
        let mut truncated = gif_timeline_header(10, 10);
        let frame = gif_tick_frame(10, 10, None, &[1, 2, 3]);
        truncated.extend_from_slice(&frame[..frame.len() - 2]);
        assert!(gif_timeline(&truncated).is_err());
    }
}
