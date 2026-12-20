use crate::{Result, media::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    sync::Arc,
};
use tempfile::NamedTempFile;
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Item {
    pub id: u64,
    pub asset: u64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub angle: f64,
    #[serde(flatten)]
    pub props: serde_json::Map<String, Value>,
}
#[derive(Serialize, Deserialize)]
pub struct Scene {
    pub items: Vec<Item>,
    pub camera: [f64; 3],
    #[serde(default)]
    pub preview: String,
    /// Persistent bottom-to-top card order saved by the UI. Older scenes omit it.
    #[serde(rename = "layerOrder", default, skip_serializing_if = "Vec::is_empty")]
    pub layer_order: Vec<u64>,
}
#[derive(Serialize, Deserialize)]
struct Header {
    scene: Scene,
    assets: Vec<Info>,
    /// Generated GIF/video proxy tiers travel with the archive so a moved or
    /// freshly installed board does not have to transcode them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    proxies: Vec<EmbeddedProxy>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct EmbeddedProxy {
    kind: String,
    hash: String,
    width: u32,
    size: u64,
    /// Byte offset relative to the payload start (directly after the header).
    offset: u64,
}
pub struct Loaded {
    pub scene: Scene,
    pub assets: Vec<Media>,
    pub skipped: usize,
    /// Bytes copied into a private fallback snapshot while opening. Zero means
    /// the archive is read directly through a shared read-only handle.
    #[allow(dead_code)]
    pub copied: u64,
}
const MAGIC: &[u8; 8] = b"RBOARD01";

pub fn save(path: &Path, scene: Scene, store: &Store) -> Result<()> {
    if extension(path) != "rboard" {
        return Err("请选择 .rboard 文件名".into());
    }
    let mut ids = HashSet::new();
    let media = {
        let map = store.lock().unwrap();
        scene
            .items
            .iter()
            .filter(|i| i.asset != 0 && ids.insert(i.asset))
            .map(|i| map.get(&i.asset).cloned().ok_or("找不到素材"))
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    let proxy_files = crate::proxy::portable_files(&media);
    let mut proxies = Vec::with_capacity(proxy_files.len());
    let mut proxy_offset = media
        .iter()
        .try_fold(0u64, |total, item| total.checked_add(item.info.size))
        .ok_or("素材目录损坏")?;
    for proxy in &proxy_files {
        let Some(end) = proxy_offset.checked_add(proxy.size) else {
            break;
        };
        proxies.push(EmbeddedProxy {
            kind: proxy.kind.to_owned(),
            hash: proxy.hash.clone(),
            width: proxy.width,
            size: proxy.size,
            offset: proxy_offset,
        });
        proxy_offset = end;
    }
    let proxy_count = proxies.len();
    let header = serde_json::to_vec(&Header {
        scene,
        assets: media.iter().map(|m| m.info.clone()).collect(),
        proxies,
    })?;
    if header.len() > 64 * 1024 * 1024 {
        return Err("场景描述过大".into());
    }
    let mut temp = NamedTempFile::new_in(path.parent().ok_or("目录不可用")?)?;
    {
        let mut out = BufWriter::with_capacity(1 << 20, temp.as_file_mut());
        out.write_all(MAGIC)?;
        out.write_all(&(header.len() as u64).to_le_bytes())?;
        out.write_all(&header)?;
        for m in media {
            m.copy(0, m.info.size, &mut out)?
        }
        for proxy in &proxy_files[..proxy_count] {
            let mut file = File::open(&proxy.path)?;
            if std::io::copy(&mut file, &mut out)? != proxy.size {
                return Err("代理缓存数据不完整".into());
            }
        }
        out.flush()?;
    }
    temp.as_file().sync_all()?;
    persist(temp, path)
}
/// Move a finished archive over `path`, replacing an older one.
///
/// `NamedTempFile::persist` calls `MoveFileExW`, which refuses to replace a
/// file that another handle still has open, even when that handle shares
/// delete access. A loaded scene keeps its archive open for playback and undo,
/// so saving over the same path needs POSIX rename semantics instead: the
/// path switches atomically to the new archive while existing readers keep
/// serving the previous file. NTFS/ReFS support this on Windows 10 1809+.
fn persist(temp: NamedTempFile, path: &Path) -> Result<()> {
    let error = match temp.persist(path) {
        Ok(_) => return Ok(()),
        Err(error) => error,
    };
    if !matches!(error.error.raw_os_error(), Some(5) | Some(32)) {
        return Err(error.into());
    }
    let (file, temp_path) = error.file.keep()?;
    drop(file);
    match std::fs::rename(&temp_path, path) {
        Ok(()) => Ok(()),
        Err(error) if matches!(error.raw_os_error(), Some(5) | Some(32)) => {
            replace_by_backup(&temp_path, path).inspect_err(|_| {
                let _ = std::fs::remove_file(&temp_path);
            })
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temp_path);
            Err(error.into())
        }
    }
}
/// Last resort for volumes without POSIX rename semantics (exFAT or some
/// network shares): move the old archive aside, put the new one in place and
/// delete the old one. Not atomic, but saving still works where the shared
/// read handle would otherwise make replacement fail. The previous archive is
/// restored if the new file cannot be put in place.
fn replace_by_backup(temp_path: &Path, path: &Path) -> Result<()> {
    let parent = path.parent().ok_or("目录不可用")?;
    // Reserve a unique name and remove the placeholder: renaming the open
    // archive must not be a replace-existing move, which is what fails.
    let backup_path = {
        let placeholder = tempfile::Builder::new()
            .prefix(".refboard-")
            .suffix(".old")
            .tempfile_in(parent)?;
        placeholder.path().to_path_buf()
    };
    if let Err(error) = std::fs::rename(path, &backup_path) {
        return Err(error.into());
    }
    if let Err(error) = std::fs::rename(temp_path, path) {
        // Never lose the archive we just moved aside.
        let _ = std::fs::rename(&backup_path, path);
        return Err(error.into());
    }
    // Readers that already hold the old archive keep it alive; the name is
    // released as soon as the last one closes.
    let _ = std::fs::remove_file(&backup_path);
    Ok(())
}
fn header(f: &mut File) -> Result<Header> {
    let mut buf = [0; 8];
    f.read_exact(&mut buf)?;
    if &buf != MAGIC {
        return Err("场景版本不支持".into());
    }
    f.read_exact(&mut buf)?;
    let size = u64::from_le_bytes(buf);
    if size > 64 * 1024 * 1024 {
        return Err("场景描述过大".into());
    }
    let mut bytes = vec![0; size as usize];
    f.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
pub fn preview(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    Ok(header(&mut file)?.scene.preview)
}
pub fn load(path: &Path) -> Result<Loaded> {
    if extension(path) == "pur" {
        return import_pur(path);
    }
    // Prefer a zero-copy shared read-only handle. Omitting FILE_SHARE_WRITE
    // keeps the bytes we serve stable, like the old private copy, while
    // FILE_SHARE_DELETE keeps the archive replaceable or deletable; `persist`
    // swaps in a new archive with POSIX rename while this handle is still
    // open. If this open is refused for any reason (e.g. another process holds
    // a conflicting handle or the filesystem does not support the share
    // mode), keep the snapshot fallback.
    match File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(path)
    {
        Ok(file) => load_shared(file),
        Err(_) => load_copied(path),
    }
}
fn load_shared(mut archive: File) -> Result<Loaded> {
    let Header {
        scene,
        assets: info,
        proxies,
    } = header(&mut archive)?;
    let size = archive.metadata()?.len();
    let data_start = archive.stream_position()?;
    let available = size.checked_sub(data_start).ok_or("素材目录损坏")?;
    finish_load(
        scene,
        info,
        proxies,
        Arc::new(archive),
        data_start,
        available,
        0,
    )
}
/// Compatibility fallback: snapshot the payload into an anonymous temp file.
/// Used when the archive cannot be opened with the restricted share mode, so
/// opening behaves exactly like the previous implementation in that case.
fn load_copied(path: &Path) -> Result<Loaded> {
    let mut archive = File::open(path)?;
    let Header {
        scene,
        assets: info,
        proxies,
    } = header(&mut archive)?;
    let size = archive.metadata()?.len();
    let data_start = archive.stream_position()?;
    let available = size.checked_sub(data_start).ok_or("素材目录损坏")?;
    let mut backing = tempfile::tempfile()?;
    let copied = std::io::copy(
        &mut std::io::BufReader::with_capacity(1024 * 1024, &mut archive),
        &mut backing,
    )?;
    if copied != available {
        return Err("场景数据不完整".into());
    }
    finish_load(
        scene,
        info,
        proxies,
        Arc::new(backing),
        0,
        available,
        copied,
    )
}
fn finish_load(
    mut scene: Scene,
    info: Vec<Info>,
    proxies: Vec<EmbeddedProxy>,
    file: Arc<File>,
    base: u64,
    available: u64,
    copied: u64,
) -> Result<Loaded> {
    let mut assets = Vec::new();
    let mut seen = HashSet::new();
    let mut offset = 0u64;
    for entry in info {
        let Some(end) = offset.checked_add(entry.size) else {
            return Err("素材目录损坏".into());
        };
        if entry.id == 0 || !seen.insert(entry.id) || end > available {
            return Err("素材目录损坏".into());
        }
        let Some(start) = base.checked_add(offset) else {
            return Err("素材目录损坏".into());
        };
        let source = Source::Shared(file.clone(), start);
        offset = end;
        assets.push(Media {
            info: entry,
            source,
        });
    }
    // Populate the local proxy cache without blocking playback on any damaged
    // cache entry; a missing proxy can always be regenerated later.
    let mut embedded_total = 0u64;
    for proxy in proxies {
        let Some(end) = proxy.offset.checked_add(proxy.size) else {
            continue;
        };
        if proxy.offset < offset || end > available {
            continue;
        }
        embedded_total = embedded_total.saturating_add(proxy.size);
        if embedded_total > 1024 * 1024 * 1024 {
            break;
        }
        let Some(start) = base.checked_add(proxy.offset) else {
            continue;
        };
        let _ = crate::proxy::restore_embedded_proxy(
            &proxy.kind,
            &proxy.hash,
            proxy.width,
            file.as_ref(),
            start,
            proxy.size,
        );
    }
    let mut item_ids = HashSet::new();
    for i in &scene.items {
        if !item_ids.insert(i.id)
            || (i.asset != 0 && !seen.contains(&i.asset))
            || i.w <= 0.
            || i.h <= 0.
        {
            return Err("场景项目无效".into());
        }
    }
    scene.camera[2] = scene.camera[2].clamp(0.001, 500.);
    Ok(Loaded {
        scene,
        assets,
        skipped: 0,
        copied,
    })
}
fn transform(raw: &str) -> Option<[f64; 9]> {
    // Qt stores QTransform as a serialized QVariant mapped through Latin-1.
    let bytes: Vec<u8> = raw.chars().map(|c| c as u8).collect();
    let mut m = [0.; 9];
    for (i, v) in bytes.get(5..77)?.chunks_exact(8).enumerate() {
        m[i] = f64::from_be_bytes(v.try_into().ok()?);
        if !m[i].is_finite() {
            return None;
        }
    }
    Some(m)
}
fn import_pur_notes(conn: &rusqlite::Connection, items: &mut Vec<Item>) -> Result<()> {
    use rusqlite::OptionalExtension;
    if !conn.table_exists(None, "items_notes")? {
        return Ok(());
    }
    let mut notes = conn.prepare(
        "SELECT i.id,i.parent,i.transform,coalesce(i.opacity,1),coalesce(i.locked,0),
                coalesce(n.text,i.name,'')
         FROM items_notes n JOIN items i ON i.id=n.id ORDER BY i.z",
    )?;
    let mut ancestor = conn.prepare("SELECT parent,transform FROM items WHERE id=?")?;
    let mut rows = notes.query([])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let Some(mut m) = row
            .get::<_, Option<String>>(2)?
            .as_deref()
            .and_then(transform)
        else {
            continue;
        };
        // Qt child transforms are relative. Resolve their position without
        // transferring the PureRef parent link into RefBoard membership.
        let mut parent: Option<i64> = row.get(1)?;
        let mut visited = HashSet::new();
        while let Some(key) = parent.filter(|&k| k >= 0 && k != id && visited.insert(k)) {
            let Some((next, raw)) = ancestor
                .query_row([key], |r| {
                    Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<String>>(1)?))
                })
                .optional()?
            else {
                break;
            };
            let Some(p) = raw.as_deref().and_then(transform) else {
                break;
            };
            for j in [0, 3, 6] {
                let (x, y) = (m[j], m[j + 1]);
                m[j] = x * p[0] + y * p[3];
                m[j + 1] = x * p[1] + y * p[4];
            }
            m[6] += p[6];
            m[7] += p[7];
            parent = next;
        }
        let (sx, sy) = (m[0].hypot(m[1]), m[3].hypot(m[4]));
        let (w, h) = (320. * sx, 200. * sy);
        if w <= 0. || h <= 0. || ![w, h, m[6], m[7]].iter().all(|v| v.is_finite()) {
            continue;
        }
        // The WebView extracts Qt rich text and measures the actual title
        // before fitting the camera. An explicit [] disables legacy auto-grouping.
        let props = json!({
            "type":"note", "frame":true, "memberIds":[], "text":row.get::<_,String>(5)?,
            "baseW":w,"baseH":h,"titleH":44.*sy,
            "opacity":row.get::<_,f64>(3)?, "locked":row.get::<_,i64>(4)?!=0
        });
        items.push(Item {
            id: u64::try_from(id)? + 1,
            asset: 0,
            x: m[6],
            y: m[7],
            w,
            h,
            angle: m[1].atan2(m[0]),
            props: props.as_object().unwrap().clone(),
        });
    }
    Ok(())
}

fn import_pur(path: &Path) -> Result<Loaded> {
    // Permit atomic replacement but keep the open snapshot immutable. If an
    // editor already holds a write handle, retain the copy-based fallback.
    let mut file = match File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.raw_os_error() == Some(32) => {
            let mut snapshot = tempfile::tempfile()?;
            std::io::copy(&mut File::open(path)?, &mut snapshot)?;
            snapshot.rewind()?;
            snapshot
        }
        Err(e) => return Err(e.into()),
    };
    let mut head = [0u8; 22];
    file.read_exact(&mut head)?;
    if !head.starts_with(b"\x00\x00\x00\x06\x002\x00.\x00") {
        return Err("仅支持 PureRef 2.x 的 SQLite 场景".into());
    }
    let size = u64::from_be_bytes(head[14..22].try_into()?);
    let total = file.metadata()?.len();
    if size < 4096 || size >= total || total - size > size || total - size > 128 * 1024 * 1024 {
        return Err("未识别此版本的 .pur 文件头".into());
    }
    file.seek(SeekFrom::Start(size))?;
    let mut prefix = vec![0; (total - size) as usize];
    file.read_exact(&mut prefix)?;
    if !prefix.starts_with(b"SQLite format 3\0") {
        return Err("场景缺少 SQLite 数据".into());
    }
    // Identify an unchanged scene without reading every image blob on reopen.
    // Include the SQLite change counter as well as the source file metadata.
    let stamp = file.metadata()?.modified().ok().map(|modified| {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        (path, modified, total, &prefix[..prefix.len().min(100)]).hash(&mut h);
        h.finish()
    });
    let db = Arc::new(crate::pur::PurFile::new(file, prefix, size));
    let conn = db.connect()?;
    let count =
        usize::try_from(conn.query_row("SELECT count(*) FROM items", [], |r| r.get::<_, i64>(0))?)?;
    let mut items = vec![];
    let mut assets = vec![];
    import_pur_notes(&conn, &mut items)?;
    if conn.table_exists(None, "items_images")? && conn.table_exists(None, "images")? {
        import_pur_images(&conn, &db, stamp, &mut items, &mut assets)?;
    }
    if items.is_empty() {
        return Err("没有可导入的内嵌图像或注释".into());
    }
    let skipped = count.saturating_sub(items.len());
    Ok(Loaded {
        scene: Scene {
            items,
            camera: [0., 0., 1.],
            preview: String::new(),
            layer_order: Vec::new(),
        },
        assets,
        skipped,
        copied: 0,
    })
}

fn import_pur_images(
    conn: &rusqlite::Connection,
    db: &Arc<crate::pur::PurFile>,
    stamp: Option<u64>,
    items: &mut Vec<Item>,
    assets: &mut Vec<Media>,
) -> Result<()> {
    let mut q = conn.prepare(
        "SELECT i.id, i.transform, i.opacity, i.locked, m.id, m.format,
                m.width, m.height, length(m.data), i.name
         FROM items i
         JOIN items_images a ON a.id = i.id
         JOIN images m ON m.id = a.image
         ORDER BY i.z",
    )?;
    let mut rows = q.query([])?;
    let mut seen = HashSet::new();
    while let Some(row) = rows.next()? {
        let Some(m) = transform(&row.get::<_, String>(1)?) else {
            continue;
        };
        let image: i64 = row.get(4)?;
        let asset = u64::try_from(image)? + 1;
        let ext = row.get::<_, String>(5)?.to_lowercase();
        let size = u64::try_from(row.get::<_, Option<i64>>(8)?.unwrap_or_default())?;
        if size == 0 || mime(&ext).is_none() {
            continue;
        }
        let w = row.get::<_, f64>(6)? * m[0].hypot(m[1]);
        let h = row.get::<_, f64>(7)? * m[3].hypot(m[4]);
        if w <= 0. || h <= 0. {
            continue;
        }
        if seen.insert(asset) {
            let name = row
                .get::<_, Option<String>>(9)?
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("图像 {asset}.{ext}"));
            assets.push(Media {
                info: Info {
                    id: asset,
                    name,
                    ext,
                    size,
                },
                source: Source::Database(db.clone(), image, stamp),
            })
        }
        let props = json!({"opacity":row.get::<_,f64>(2)?,"locked":row.get::<_,i64>(3)?!=0,
            "baseW":row.get::<_,f64>(6)?,"baseH":row.get::<_,f64>(7)?,
            "flipY":m[0]*m[4]<m[1]*m[3]});
        items.push(Item {
            id: u64::try_from(row.get::<_, i64>(0)?)? + 1,
            asset,
            x: m[6],
            y: m[7],
            w,
            h,
            angle: m[1].atan2(m[0]),
            props: props.as_object().unwrap().clone(),
        });
    }
    Ok(())
}

mod arrange;

impl Item {
    fn is_frame(&self) -> bool {
        self.props.get("type").and_then(Value::as_str) == Some("note")
            && self.props.get("frame") == Some(&Value::Bool(true))
    }

    fn locked(&self) -> bool {
        self.props.get("locked") == Some(&Value::Bool(true))
    }
}

pub fn layout(items: &mut [Item], selected: &HashSet<u64>, action: &str) -> Vec<u64> {
    if matches!(action, "pack" | "byName" | "byOrder") {
        return arrange::arrange(items, selected, action);
    }
    let group: Vec<_> = items
        .iter_mut()
        .filter(|i| {
            (selected.is_empty() || selected.contains(&i.id)) && !i.locked() && !i.is_frame()
        })
        .collect();
    if group.len() < 2 {
        return vec![];
    }
    let mut bounds = HashMap::new();
    for i in &group {
        let (s, c) = i.angle.sin_cos();
        bounds.insert(
            i.id,
            (i.w * c.abs() + i.h * s.abs(), i.h * c.abs() + i.w * s.abs()),
        );
    }
    let (mut left, mut right, mut top, mut bottom) = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    for i in &group {
        let (w, h) = bounds[&i.id];
        left = left.min(i.x - w / 2.);
        right = right.max(i.x + w / 2.);
        top = top.min(i.y - h / 2.);
        bottom = bottom.max(i.y + h / 2.);
    }
    let first = (group[0].w, group[0].h);
    for i in group {
        let (w, h) = bounds[&i.id];
        match action {
            "left" => i.x = left + w / 2.,
            "right" => i.x = right - w / 2.,
            "top" => i.y = top + h / 2.,
            "bottom" => i.y = bottom - h / 2.,
            "stack" => {
                i.x = (left + right) / 2.;
                i.y = (top + bottom) / 2.
            }
            "width" => {
                i.h *= first.0 / i.w;
                i.w = first.0
            }
            "height" => {
                i.w *= first.1 / i.h;
                i.h = first.1
            }
            "size" => {
                // Fit inside the first item's box without changing the aspect
                // ratio. Stretching a portrait into a landscape box (or the
                // reverse) used to squash every differently-shaped image.
                let scale = (first.0 / i.w).min(first.1 / i.h);
                i.w *= scale;
                i.h *= scale
            }
            "area" => {
                let scale = (first.0 * first.1 / (i.w * i.h)).sqrt();
                i.w *= scale;
                i.h *= scale
            }
            _ => {}
        }
    }
    vec![]
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::windows::fs::FileExt};

    #[test]
    fn backup_replacement_keeps_existing_readers_valid() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("scene.rboard");
        let temp_path = dir.path().join("scene.new");
        fs::write(&target, b"old archive")?;
        fs::write(&temp_path, b"new archive")?;
        let old = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(&target)?;
        replace_by_backup(&temp_path, &target)?;
        assert_eq!(fs::read(&target)?, b"new archive");
        assert!(!temp_path.exists());
        let mut bytes = [0u8; 11];
        old.seek_read(&mut bytes, 0)?;
        assert_eq!(&bytes, b"old archive");
        drop(old);
        let names: Vec<_> = fs::read_dir(&dir)?
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        Ok(())
    }
}
