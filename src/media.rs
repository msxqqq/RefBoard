use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};
use wry::http::{Request, Response, header::*};

#[derive(Clone)]
pub enum Source {
    File(PathBuf, u64),
    Board(Arc<Mutex<File>>, u64),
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
        if let Source::File(path, 0) = &self.source
            && matches!(self.info.ext.as_str(), "png" | "jpg" | "jpeg" | "jfif")
            && let Some(dims) = crate::preview::dimensions(path)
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
        let n = match &self.source {
            Source::Board(file, start) => {
                let mut f = file.lock().unwrap();
                f.seek(SeekFrom::Start(start + offset))?;
                std::io::copy(&mut (&mut *f).take(len), &mut out)?
            }
            Source::File(path, start) => {
                let mut f = File::open(path)?;
                f.seek(SeekFrom::Start(start + offset))?;
                std::io::copy(&mut f.take(len), &mut out)?
            }
            Source::Bytes(data) => {
                out.write_all(&data[offset as usize..(offset + len) as usize])?;
                len
            }
            Source::Database(scene, id, _) => {
                let db = scene.connect()?;
                let mut blob = db.blob_open("main", "images", "data", *id, true)?;
                blob.seek(SeekFrom::Start(offset))?;
                std::io::copy(&mut blob.take(len), &mut out)?
            }
        };
        if n != len {
            return Err("媒体数据不完整".into());
        }
        Ok(())
    }
}
// At overview scale keep just the first complete GIF frame in memory.
fn gif_end(b: &[u8]) -> Option<usize> {
    fn palette(flags: u8) -> usize {
        if flags & 128 == 0 {
            0
        } else {
            6 << (flags & 7)
        }
    }
    let mut i = 13 + palette(*b.get(10)?);
    loop {
        let image = match *b.get(i)? {
            0x21 => {
                i += 2;
                false
            }
            0x2c => {
                i += 11 + palette(*b.get(i + 9)?);
                true
            }
            _ => return None,
        };
        loop {
            let n = *b.get(i)? as usize;
            i += 1 + n;
            if n == 0 {
                break;
            }
        }
        if image {
            return Some(i);
        }
    }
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
    let info = &item.info;
    if request.uri().query() == Some("still") {
        let (mime, bytes) = crate::preview::still(&item)?;
        return Ok(response
            .header(CONTENT_TYPE, mime)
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
    let preview = info.ext == "gif" && request.uri().query() == Some("poster");
    let (start, len) = if preview {
        (0, size.min(4 * 1024 * 1024))
    } else if let Some(range) = request.headers().get(RANGE) {
        let Some((start, len)) = byte_range(range.to_str()?, size) else {
            return Ok(response
                .status(416)
                .header(CONTENT_RANGE, format!("bytes */{size}"))
                .body(vec![])?);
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
    if preview && let Some(end) = gif_end(&data) {
        data.truncate(end);
        data.push(0x3b)
    }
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
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|dir| dir.join("Microsoft/WinGet/Links/ffmpeg.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("ffmpeg.exe"))
}

fn video_frames(item: &Media) -> Result<Vec<f64>> {
    let probe = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|dir| dir.join("Microsoft/WinGet/Links/ffprobe.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("ffprobe.exe"));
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
    presentation_times(std::str::from_utf8(&output.stdout)?)
}
#[cfg(test)]
mod tests {
    use super::*;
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
    }
}
