//! On-demand low-resolution GIF proxies for overview playback.
//!
//! A board with dozens of 1080p GIFs keeps the WebView decoding many more
//! pixels than the overview actually shows. The ladder has a time-sampled
//! 240px long-edge overview and full-timeline 480+ width tiers. Legacy
//! 360px previews use a separate directory. The cache name
//! is the SHA-256 of the source content plus the requested profile, so it
//! survives `.rboard` id reassignment and deduplicates identical media.
//!
//! The same module also builds lightweight 640+-wide H.264 video proxies for
//! videos that are shown small or off screen; see `render_video`.
use crate::{
    Result,
    media::{Media, Source},
};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Seek, SeekFrom, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider,
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData,
    BCryptOpenAlgorithmProvider,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

const PROFILE: &str = "360";
const PROFILE_WIDTH: u32 = 360;
const FILTER: &str = "fps=15,scale=360:-2:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=128:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle";
// Only the 240 long-edge overview samples time. The 480+ width tiers
// retain every source frame for frame-indexed resolution changes.
const GIF_OVERVIEW: u32 = 240;
pub(crate) const GIF_WIDTHS: &[u32] = &[GIF_OVERVIEW, 480, 640, 800, 960, 1200, 1440, 1920, 2560];
const CACHE_LIMIT: u64 = 512 * 1024 * 1024;
const GIF_LADDER_CACHE_LIMIT: u64 = 2048 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);
const GIF_LADDER_TIMEOUT: Duration = Duration::from_secs(90);
pub(crate) const MAX_GENERATORS: usize = 3;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
const TEMP_PREFIX: &str = ".tmp-";
/// Video decode ladder. The UI picks the smallest tier whose width covers the
/// card's on-screen width in device pixels (falling back to the original once
/// no tier is smaller than the source). Every tier keeps the source timeline,
/// frame rate and timestamps so two tiers can be frame-locked during a handoff.
// The UI starts at 640 wide (640×360): Chromium software-decodes sub-360p
// H.264, while this tier uses the GPU video decoder. Keep legacy 480 files
// addressable so the existing cache can still be trimmed after upgrading.
pub(crate) const VIDEO_WIDTHS: &[u32] = &[480, 640, 800, 960, 1200, 1440, 1920, 2560];
const VIDEO_CACHE_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
const VIDEO_STALL_TIMEOUT: Duration = Duration::from_secs(120);

#[cfg(test)]
static CACHE_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);
#[cfg(test)]
static GIF_LADDER_CACHE_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);
#[cfg(test)]
static VIDEO_CACHE_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

fn cache_dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = CACHE_OVERRIDE.lock().unwrap().clone() {
        return Some(dir);
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("RefBoard/GifProxy-v1"))
}

#[cfg(test)]
pub(crate) fn use_cache_dir(dir: &Path) {
    *CACHE_OVERRIDE.lock().unwrap() = Some(dir.to_path_buf());
}

#[cfg(test)]
pub(crate) fn use_video_cache_dir(dir: &Path) {
    *VIDEO_CACHE_OVERRIDE.lock().unwrap() = Some(dir.to_path_buf());
}
#[cfg(test)]
pub(crate) fn use_gif_ladder_cache_dir(dir: &Path) {
    *GIF_LADDER_CACHE_OVERRIDE.lock().unwrap() = Some(dir.to_path_buf());
}

fn gif_ladder_cache_dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = GIF_LADDER_CACHE_OVERRIDE.lock().unwrap().clone() {
        return Some(dir);
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("RefBoard/GifProxyLadder-v1"))
}

fn video_cache_dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = VIDEO_CACHE_OVERRIDE.lock().unwrap().clone() {
        return Some(dir);
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("RefBoard/VideoProxy-v1"))
}

#[cfg(test)]
mod stats {
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub static GENERATED: AtomicUsize = AtomicUsize::new(0);
    pub static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    pub static PEAK: AtomicUsize = AtomicUsize::new(0);

    pub fn reset() {
        GENERATED.store(0, Ordering::SeqCst);
        ACTIVE.store(0, Ordering::SeqCst);
        PEAK.store(0, Ordering::SeqCst);
    }

    pub fn generated() -> usize {
        GENERATED.load(Ordering::SeqCst)
    }

    pub fn peak() -> usize {
        PEAK.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
pub(crate) fn reset_stats() {
    stats::reset();
}

#[cfg(test)]
pub(crate) fn generations() -> usize {
    stats::generated()
}

#[cfg(test)]
pub(crate) fn peak_active() -> usize {
    stats::peak()
}

/// Only the 360-wide overview profile exists for now. Reject anything else
/// instead of silently generating a differently sized cache entry.
fn profile(spec: &str) -> Result<u32> {
    if spec == PROFILE {
        Ok(PROFILE_WIDTH)
    } else {
        Err("无效的 GIF 代理尺寸".into())
    }
}

fn is_gif(bytes: &[u8]) -> bool {
    bytes.len() > 13 && (bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a"))
}

// Range reads and concurrent waiters must not materialize a full animation
// merely to validate its header. A short GIF needs only its first 14 bytes.
fn valid_cache(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    if path.extension().and_then(|ext| ext.to_str()) == Some("mp4") {
        let mut head = [0; 33];
        file.read_exact(&mut head).is_ok() && is_mp4(&head)
    } else {
        let mut head = [0; 14];
        file.read_exact(&mut head).is_ok() && is_gif(&head)
    }
}

fn read_cache(path: &Path) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    let ok = if path.extension().and_then(|ext| ext.to_str()) == Some("mp4") {
        is_mp4(&bytes)
    } else {
        is_gif(&bytes)
    };
    ok.then_some(bytes)
}

/// A generated proxy that exists in the local cache and can be included at the
/// end of a `.rboard` archive. The scene is content-addressed, so the cache key
/// (source SHA-256 + kind + width) stays valid when the board is moved.
pub(crate) struct PortableProxyFile {
    pub kind: &'static str,
    pub hash: String,
    pub width: u32,
    pub path: PathBuf,
    pub size: u64,
}

const EMBEDDED_PROXY_LIMIT: u64 = 1024 * 1024 * 1024;

/// Existing proxy tiers for the scene's own media, in a deterministic order.
/// Only cache entries requested by the current UI are considered (the legacy
/// 480 video tier is intentionally left out). Missing/unavailable caches are
/// simply skipped; embedding is an optimization, never a save requirement.
pub(crate) fn portable_files(media: &[Media]) -> Vec<PortableProxyFile> {
    let mut out = Vec::new();
    let mut total = 0u64;
    for item in media {
        let ext = item.info.ext.as_str();
        let is_video = crate::MOVIES.contains(&ext);
        let is_gif = ext == "gif";
        if !is_video && !is_gif {
            continue;
        }
        let Ok(hash) = content_hash(item).map(|digest| hex(&digest)) else {
            continue;
        };
        let cache = if is_video {
            video_cache_dir().map(|dir| (dir, "video", VIDEO_WIDTHS, "mp4"))
        } else {
            gif_ladder_cache_dir().map(|dir| (dir, "gif", GIF_WIDTHS, "gif"))
        };
        let Some((dir, kind, widths, suffix)) = cache else {
            continue;
        };
        // Keep overview proxies distinct from the frame-accurate 640 tier.
        if is_video {
            let path = dir.join(format!("{hash}-overview.mp4"));
            if let Ok(meta) = fs::metadata(&path) {
                let size = meta.len();
                if meta.is_file() && size > 32 && total.saturating_add(size) <= EMBEDDED_PROXY_LIMIT
                {
                    total += size;
                    out.push(PortableProxyFile {
                        kind: "overview",
                        hash: hash.clone(),
                        width: 640,
                        path,
                        size,
                    });
                }
            }
        }
        for &width in widths {
            if is_video && width < 640 {
                continue;
            }
            let path = dir.join(format!("{hash}-{width}.{suffix}"));
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let size = meta.len();
            if !meta.is_file() || size <= 13 || total.saturating_add(size) > EMBEDDED_PROXY_LIMIT {
                continue;
            }
            total += size;
            out.push(PortableProxyFile {
                kind,
                hash: hash.clone(),
                width,
                path,
                size,
            });
        }
    }
    out
}

/// Materialize one proxy embedded in a `.rboard` into the normal local cache
/// path. Existing valid entries win, so opening on the original machine does
/// not rewrite unchanged files. Returns whether a new file was installed.
pub(crate) fn restore_embedded_proxy(
    kind: &str,
    hash: &str,
    width: u32,
    source: &fs::File,
    start: u64,
    size: u64,
) -> Result<bool> {
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || size <= 13
        || size > EMBEDDED_PROXY_LIMIT
    {
        return Ok(false);
    }
    let (dir, suffix) = match kind {
        "overview" if width == 640 => (video_cache_dir(), "mp4"),
        "video" if VIDEO_WIDTHS.contains(&width) => (video_cache_dir(), "mp4"),
        "gif" if GIF_WIDTHS.contains(&width) => (gif_ladder_cache_dir(), "gif"),
        _ => return Ok(false),
    };
    let Some(dir) = dir else {
        return Ok(false);
    };
    let profile = if kind == "overview" {
        kind.to_owned()
    } else {
        width.to_string()
    };
    let path = dir.join(format!("{hash}-{profile}.{suffix}"));
    if valid_cache(&path) {
        return Ok(false);
    }
    fs::create_dir_all(&dir)?;
    let mut input = source.try_clone()?;
    input.seek(SeekFrom::Start(start))?;
    let mut temp = tempfile::Builder::new()
        .prefix(".refboard-embedded-")
        .suffix(&format!(".{suffix}"))
        .tempfile_in(&dir)?;
    let copied = std::io::copy(&mut input.take(size), temp.as_file_mut())?;
    if copied != size {
        return Err("内嵌代理数据不完整".into());
    }
    temp.as_file_mut().flush()?;
    temp.as_file_mut().seek(SeekFrom::Start(0))?;
    let mut head = [0u8; 16];
    let mut read = 0;
    while read < head.len() {
        let n = temp.as_file_mut().read(&mut head[read..])?;
        if n == 0 {
            break;
        }
        read += n;
    }
    let valid = if suffix == "mp4" {
        read >= 8 && &head[4..8] == b"ftyp"
    } else {
        head.starts_with(b"GIF89a") || head.starts_with(b"GIF87a")
    };
    if !valid {
        return Err("内嵌代理格式无效".into());
    }
    temp.as_file().sync_all()?;
    install(temp, &path)?;
    Ok(true)
}

#[cfg(test)]
pub(crate) fn cache_key_hex(item: &Media) -> Result<String> {
    Ok(hex(&content_hash(item)?))
}

/// Streaming SHA-256 through BCrypt so large GIFs never have to be loaded in
/// full just to find their cache entry.
struct Sha256 {
    handle: BCRYPT_HASH_HANDLE,
}

impl Sha256 {
    fn new() -> Result<Self> {
        let mut algorithm: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
        let status = unsafe {
            BCryptOpenAlgorithmProvider(
                &mut algorithm,
                BCRYPT_SHA256_ALGORITHM,
                std::ptr::null(),
                0,
            )
        };
        if status != 0 || algorithm.is_null() {
            return Err("无法初始化内容哈希".into());
        }
        let mut handle: BCRYPT_HASH_HANDLE = std::ptr::null_mut();
        let status = unsafe {
            BCryptCreateHash(
                algorithm,
                &mut handle,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                0,
            )
        };
        unsafe { BCryptCloseAlgorithmProvider(algorithm, 0) };
        if status != 0 || handle.is_null() {
            return Err("无法初始化内容哈希".into());
        }
        Ok(Self { handle })
    }

    fn update(&mut self, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(u32::MAX as usize) {
            let status =
                unsafe { BCryptHashData(self.handle, chunk.as_ptr(), chunk.len() as u32, 0) };
            if status != 0 {
                return Err("计算内容哈希失败".into());
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<[u8; 32]> {
        let mut digest = [0u8; 32];
        let status = unsafe { BCryptFinishHash(self.handle, digest.as_mut_ptr(), 32, 0) };
        if status != 0 {
            return Err("计算内容哈希失败".into());
        }
        Ok(digest)
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { BCryptDestroyHash(self.handle) };
        }
    }
}

/// Identity of a media source for the in-process hash cache. Arc-based sources
/// use their allocation address plus a `Weak` owner in the entry, so a later
/// allocation that happens to reuse an address (or a stale weak reference)
/// can never reuse a hash for different content. File sources include the
/// path, range, size and modification time.
#[derive(Clone, PartialEq, Eq, Hash)]
enum HashKey {
    File {
        path: PathBuf,
        start: u64,
        size: u64,
        modified: Option<u128>,
        created: Option<u128>,
    },
    Shared {
        file: usize,
        start: u64,
        size: u64,
    },
    Board {
        file: usize,
        start: u64,
        size: u64,
    },
    Bytes {
        data: usize,
        size: u64,
    },
    Database {
        db: usize,
        id: i64,
        size: u64,
        stamp: Option<u64>,
    },
}

enum Owner {
    Shared(Weak<fs::File>),
    Board(Weak<Mutex<fs::File>>),
    Bytes(Weak<Vec<u8>>),
    Database(Weak<crate::pur::PurFile>),
}

struct CachedHash {
    digest: [u8; 32],
    owner: Option<Owner>,
}

impl CachedHash {
    fn valid(&self) -> bool {
        match &self.owner {
            None => true,
            Some(Owner::Shared(weak)) => weak.upgrade().is_some(),
            Some(Owner::Board(weak)) => weak.upgrade().is_some(),
            Some(Owner::Bytes(weak)) => weak.upgrade().is_some(),
            Some(Owner::Database(weak)) => weak.upgrade().is_some(),
        }
    }
}

static HASH_CACHE: OnceLock<Mutex<HashMap<HashKey, CachedHash>>> = OnceLock::new();

fn hash_cache() -> &'static Mutex<HashMap<HashKey, CachedHash>> {
    HASH_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hash_key(item: &Media) -> Option<HashKey> {
    fn nanos(time: std::io::Result<SystemTime>) -> Option<u128> {
        time.ok()?
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|duration| duration.as_nanos())
    }
    let size = item.info.size;
    match &item.source {
        Source::File(path, start) => {
            let metadata = fs::metadata(path).ok()?;
            Some(HashKey::File {
                path: path.clone(),
                start: *start,
                size,
                modified: nanos(metadata.modified()),
                created: nanos(metadata.created()),
            })
        }
        Source::Shared(file, start) => Some(HashKey::Shared {
            file: Arc::as_ptr(file) as usize,
            start: *start,
            size,
        }),
        Source::Board(file, start) => Some(HashKey::Board {
            file: Arc::as_ptr(file) as usize,
            start: *start,
            size,
        }),
        Source::Bytes(data) => Some(HashKey::Bytes {
            data: Arc::as_ptr(data) as usize,
            size,
        }),
        Source::Database(db, id, stamp) => Some(HashKey::Database {
            db: Arc::as_ptr(db) as usize,
            id: *id,
            size,
            stamp: *stamp,
        }),
    }
}

fn hash_owner(item: &Media) -> Option<Owner> {
    match &item.source {
        Source::File(..) => None,
        Source::Shared(file, _) => Some(Owner::Shared(Arc::downgrade(file))),
        Source::Board(file, _) => Some(Owner::Board(Arc::downgrade(file))),
        Source::Bytes(data) => Some(Owner::Bytes(Arc::downgrade(data))),
        Source::Database(db, _, _) => Some(Owner::Database(Arc::downgrade(db))),
    }
}

/// Content hash with a per-process memo. Hashing a 1080p GIF costs tens of
/// milliseconds; repeated proxy requests (and the UI's warm-cache race) should
/// only pay for reading the small cached proxy, not re-hashing the source.
fn content_hash(item: &Media) -> Result<[u8; 32]> {
    content_hash_for(item, None)
}

fn content_hash_for(item: &Media, token: Option<u64>) -> Result<[u8; 32]> {
    memoized_hash(item, || hash_content(item, token))
}

// Thumbnail and tile files share the content key. On a cold lookup, keep the
// input for WIC. On subsequent lookups, avoid reading the source at all.
pub(crate) fn image_cache_key(item: &Media, input: &mut Vec<u8>) -> Result<String> {
    let digest = memoized_hash(item, || {
        input.clear();
        input.reserve_exact(usize::try_from(item.info.size)?);
        item.copy(0, item.info.size, &mut *input)?;
        let mut hash = Sha256::new()?;
        hash.update(input)?;
        hash.finish()
    })?;
    Ok(hex(&digest))
}

fn memoized_hash(item: &Media, compute: impl FnOnce() -> Result<[u8; 32]>) -> Result<[u8; 32]> {
    let key = hash_key(item);
    if let Some(key) = &key {
        let cached = {
            let cache = hash_cache().lock().unwrap();
            cache
                .get(key)
                .filter(|entry| entry.valid())
                .map(|entry| entry.digest)
        };
        if let Some(digest) = cached {
            return Ok(digest);
        }
    }
    let digest = compute()?;
    if let Some(key) = key {
        let mut cache = hash_cache().lock().unwrap();
        if cache.len() > 2048 {
            cache.retain(|_, entry| entry.valid());
        }
        cache.insert(
            key,
            CachedHash {
                digest,
                owner: hash_owner(item),
            },
        );
    }
    Ok(digest)
}

fn hash_content(item: &Media, token: Option<u64>) -> Result<[u8; 32]> {
    let mut sha = Sha256::new()?;
    let mut buffer = Vec::with_capacity(256 * 1024);
    let mut offset = 0u64;
    while offset < item.info.size {
        if token.is_some_and(generation_cancelled) {
            return Err("视频代理生成已取消".into());
        }
        let len = (item.info.size - offset).min(256 * 1024) as usize;
        buffer.clear();
        item.copy(offset, len as u64, &mut buffer)?;
        sha.update(&buffer)?;
        offset += len as u64;
    }
    sha.finish()
}

fn hex(digest: &[u8; 32]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_cache_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".gif") else {
        return false;
    };
    let Some((hash, profile)) = stem.split_once('-') else {
        return false;
    };
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && !profile.is_empty()
        && profile.bytes().all(|byte| byte.is_ascii_digit())
}

/// Trim the shared proxy cache to its budget and drop stale temp outputs.
pub fn trim() {
    if let Some(dir) = cache_dir() {
        trim_dir(&dir, CACHE_LIMIT);
    }
    if let Some(dir) = gif_ladder_cache_dir() {
        trim_dir(&dir, GIF_LADDER_CACHE_LIMIT);
    }
    if let Some(dir) = video_cache_dir() {
        trim_video_dir(&dir, VIDEO_CACHE_LIMIT);
    }
}

pub(crate) fn trim_dir(dir: &Path, limit: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let mut cached = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_cache_name(&name) {
            cached.push((
                meta.modified().unwrap_or(UNIX_EPOCH),
                meta.len(),
                entry.path(),
            ));
        } else if name.starts_with(TEMP_PREFIX) && name.ends_with(".gif") {
            // Leftovers from an interrupted encode are removed once old; a
            // generation running alongside the startup trim must survive.
            let old = meta
                .modified()
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age >= Duration::from_secs(3600));
            if old {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    cached.sort_unstable_by_key(|(modified, ..)| std::cmp::Reverse(*modified));
    let mut total = 0u64;
    for (_, len, path) in cached {
        total = total.saturating_add(len);
        if total > limit {
            let _ = fs::remove_file(path);
        }
    }
}

fn video_profile(spec: &str) -> Result<u32> {
    spec.parse::<u32>()
        .ok()
        .filter(|width| VIDEO_WIDTHS.contains(width) && width.to_string() == spec)
        .ok_or_else(|| "无效的视频代理尺寸".into())
}

fn video_filter(width: u32) -> String {
    format!("scale=w='min({width},iw)':h=-2:flags=bicubic")
}

/// GPU encoding still needs one software scale/format conversion from 4K
/// 10-bit frames. Bilinear is cheaper than bicubic for these temporary
/// preview tiers while remaining smooth enough at small card sizes.
fn video_filter_hw(width: u32) -> String {
    format!("scale=w='min({width},iw)':h=-2:flags=bilinear")
}

fn is_video_cache_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".mp4") else {
        return false;
    };
    let Some((hash, profile)) = stem.rsplit_once('-') else {
        return false;
    };
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && (profile == "overview" || video_profile(profile).is_ok())
}

fn trim_video_dir(dir: &Path, limit: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let mut cached = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_video_cache_name(&name) {
            cached.push((
                meta.modified().unwrap_or(UNIX_EPOCH),
                meta.len(),
                entry.path(),
            ));
        } else if name.starts_with(TEMP_PREFIX) && name.ends_with(".mp4") {
            let old = meta
                .modified()
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age >= Duration::from_secs(3600));
            if old {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    cached.sort_unstable_by_key(|(modified, ..)| std::cmp::Reverse(*modified));
    let mut total = 0u64;
    for (_, len, path) in cached {
        total = total.saturating_add(len);
        if total > limit {
            let _ = fs::remove_file(path);
        }
    }
}

/// At most three FFmpeg processes run at once so cold boards do not starve
/// the UI and playback threads.
static ACTIVE_SLOTS: Mutex<usize> = Mutex::new(0);
static SLOT_READY: Condvar = Condvar::new();

struct Slot;

fn acquire_slot() -> Slot {
    let mut active = ACTIVE_SLOTS.lock().unwrap();
    while *active >= MAX_GENERATORS {
        active = SLOT_READY.wait(active).unwrap();
    }
    *active += 1;
    #[cfg(test)]
    {
        stats::ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        stats::PEAK.fetch_max(*active, std::sync::atomic::Ordering::SeqCst);
    }
    Slot
}

impl Drop for Slot {
    fn drop(&mut self) {
        #[cfg(test)]
        stats::ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        *ACTIVE_SLOTS.lock().unwrap() -= 1;
        SLOT_READY.notify_one();
    }
}

/// A single background worker owns extraction and encoding. Playback and
/// cache reads do not acquire this slot.
const MAX_VIDEO_GENERATORS: usize = 1;
static VIDEO_SLOTS: Mutex<usize> = Mutex::new(0);
static VIDEO_SLOT_READY: Condvar = Condvar::new();
static GENERATION_EPOCH: AtomicU64 = AtomicU64::new(0);
static ACTIVE_VIDEO_CHILDREN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

struct VideoSlot;

fn generation_token() -> u64 {
    GENERATION_EPOCH.load(Ordering::SeqCst)
}

fn generation_cancelled(token: u64) -> bool {
    GENERATION_EPOCH.load(Ordering::SeqCst) != token
}

/// Scene switches/new-document commands call this to stop proxy work belonging
/// to the old media. Without it, queued HTTP requests keep spawning FFmpeg
/// after the board is already blank and consume CPU/GPU while the app is idle.
pub fn cancel_background_generations() {
    GENERATION_EPOCH.fetch_add(1, Ordering::SeqCst);
    let pids = ACTIVE_VIDEO_CHILDREN.lock().unwrap().clone();
    for pid in pids {
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !process.is_null() {
                TerminateProcess(process, 1);
                CloseHandle(process);
            }
        }
    }
    VIDEO_SLOT_READY.notify_all();
}

fn acquire_video_slot(token: u64) -> Option<VideoSlot> {
    let mut active = VIDEO_SLOTS.lock().unwrap();
    loop {
        if generation_cancelled(token) {
            return None;
        }
        if *active < MAX_VIDEO_GENERATORS {
            *active += 1;
            return Some(VideoSlot);
        }
        let (next, _) = VIDEO_SLOT_READY
            .wait_timeout(active, Duration::from_millis(100))
            .unwrap();
        active = next;
    }
}

impl Drop for VideoSlot {
    fn drop(&mut self) {
        *VIDEO_SLOTS.lock().unwrap() -= 1;
        VIDEO_SLOT_READY.notify_one();
    }
}

/// One in-flight generation per content key. Concurrent requests for the same
/// GIF wait for the leader and then read the finished cache entry instead of
/// starting a second FFmpeg.
#[derive(Default)]
struct Flight {
    state: Mutex<FlightState>,
    ready: Condvar,
}

#[derive(Default)]
struct FlightState {
    done: bool,
    ok: bool,
}

static FLIGHTS: OnceLock<Mutex<HashMap<String, Arc<Flight>>>> = OnceLock::new();

fn flights() -> &'static Mutex<HashMap<String, Arc<Flight>>> {
    FLIGHTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn single_flight(key: &str, path: &Path, build: impl FnOnce() -> Result<()>) -> Result<()> {
    if valid_cache(path) {
        return Ok(());
    }
    let (flight, leader) = {
        let mut map = flights().lock().unwrap();
        match map.get(key) {
            Some(existing) => (existing.clone(), false),
            None => {
                let flight = Arc::new(Flight::default());
                map.insert(key.to_owned(), flight.clone());
                (flight, true)
            }
        }
    };
    if !leader {
        let mut state = flight.state.lock().unwrap();
        while !state.done {
            state = flight.ready.wait(state).unwrap();
        }
        return if state.ok {
            Ok(())
        } else {
            Err("GIF 代理生成失败".into())
        };
    }
    // Always release followers and the key, including on an unwind.
    struct Finish<'a> {
        key: &'a str,
        flight: &'a Flight,
    }
    impl Drop for Finish<'_> {
        fn drop(&mut self) {
            {
                let mut map = flights().lock().unwrap();
                map.remove(self.key);
            }
            let mut state = self.flight.state.lock().unwrap();
            state.done = true;
            self.flight.ready.notify_all();
        }
    }
    let finish = Finish {
        key,
        flight: &flight,
    };
    // Another flight (or instance) may have filled the cache between the
    // initial check and this thread claiming leadership.
    let outcome = if path.exists() {
        if valid_cache(path) {
            Ok(())
        } else {
            // A corrupt cache entry must not be served or preserved.
            let _ = fs::remove_file(path);
            build()
        }
    } else {
        build()
    };
    if outcome.is_ok() {
        flight.state.lock().unwrap().ok = true;
    }
    drop(finish);
    outcome
}

fn ffmpeg_command(input: &Path, output: &Path) -> Command {
    ffmpeg_command_filtered(input, output, FILTER, None)
}

fn ffmpeg_command_filtered(
    input: &Path,
    output: &Path,
    filter: &str,
    final_delay: Option<u16>,
) -> Command {
    let mut command = Command::new(crate::media::ffmpeg());
    // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS: a cold board can start
    // several encoders, and they must not compete with playback or the UI.
    command
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .args([
            "-y",
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-threads",
            "2",
            "-i",
        ])
        .arg(input)
        .args(["-filter_threads", "2"])
        .args(["-vf", filter, "-loop", "0", "-threads", "2"]);
    if let Some(delay) = final_delay {
        command
            .args([
                "-fps_mode",
                "passthrough",
                "-enc_time_base",
                "1:100",
                "-final_delay",
            ])
            .arg(delay.to_string());
    }
    command.arg(output);
    command
}

fn wait_timeout(child: &mut Child, timeout: Duration) -> Result<ExitStatus> {
    wait_timeout_labeled(child, timeout, "GIF 代理")
}

fn wait_timeout_labeled(child: &mut Child, timeout: Duration, what: &str) -> Result<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{what}生成超时").into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        }
    }
}

fn run_ffmpeg(
    input: &Path,
    output: &Path,
    filter: &str,
    timeout: Duration,
    final_delay: Option<u16>,
) -> Result<()> {
    // stderr goes to an anonymous file: `-loglevel error` stays small, and a
    // file cannot fill up and block FFmpeg the way an unread pipe would.
    let mut log = tempfile::tempfile()?;
    let log_child = log.try_clone()?;
    let mut command = ffmpeg_command_filtered(input, output, filter, final_delay);
    command.stderr(Stdio::from(log_child));
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Err(format!("无法启动 FFmpeg：{error}").into()),
    };
    let status = wait_timeout(&mut child, timeout)?;
    if !status.success() {
        let mut bytes = Vec::new();
        let _ = log.seek(SeekFrom::Start(0));
        let _ = (&mut log).take(4096).read_to_end(&mut bytes);
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim();
        if text.is_empty() {
            return Err(format!(
                "FFmpeg 无法生成 GIF 代理（{}）",
                status.code().unwrap_or(-1)
            )
            .into());
        }
        return Err(format!("FFmpeg 无法生成 GIF 代理：{text}").into());
    }
    Ok(())
}

/// Atomically install a finished temp file at `path`. The normal path is
/// MoveFileEx; if another reader briefly holds the target, fall back to the
/// POSIX rename used by `scene::save` and otherwise accept a valid entry that
/// a concurrent instance already installed.
fn install(temp: tempfile::NamedTempFile, path: &Path) -> Result<()> {
    match temp.persist(path) {
        Ok(_) => Ok(()),
        Err(error) => {
            let temp = error.file;
            let (file, temp_path) = temp.keep()?;
            drop(file);
            match fs::rename(&temp_path, path) {
                Ok(()) => Ok(()),
                Err(rename_error) => {
                    let _ = fs::remove_file(&temp_path);
                    if valid_cache(path) {
                        Ok(())
                    } else {
                        Err(rename_error.into())
                    }
                }
            }
        }
    }
}

fn generate(
    item: &Media,
    dir: &Path,
    cache_path: &Path,
    filter: &str,
    timeout: Duration,
    overview: bool,
) -> Result<()> {
    let _slot = acquire_slot();
    let final_delay = if overview {
        // Keep the first presentation in each 1/15s bucket. FFmpeg normally
        // repeats the penultimate delay on the last frame, which would drift
        // against the original clock on every loop (especially long holds).
        let (_, timeline) = crate::media::gif_info(item)?;
        let bucket = |time: f64| (time * 15.0 + 0.00001).floor() as u64;
        let last = bucket(*timeline.times.last().ok_or("GIF 缺少帧")?);
        let index = timeline.times.partition_point(|t| bucket(*t) < last);
        if index == 0 && timeline.times.len() > 1 {
            return Err("GIF 周期过短".into());
        }
        Some(((timeline.duration - timeline.times[index]) * 100.0).round() as u16)
    } else {
        None
    };
    fs::create_dir_all(dir)?;
    // Embedded sources (Shared/Board/Bytes/Database) need a real seekable file
    // for FFmpeg; plain File sources can be passed straight through.
    let mut temporary;
    let input = match &item.source {
        Source::File(path, 0) if path.is_file() => path.as_path(),
        _ => {
            temporary = tempfile::Builder::new()
                .prefix(".refboard-proxy-in-")
                .suffix(".gif")
                .tempfile()?;
            item.copy(0, item.info.size, &mut temporary)?;
            temporary.flush()?;
            temporary.path()
        }
    };
    let output = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .suffix(".gif")
        .tempfile_in(dir)?;
    #[cfg(test)]
    stats::GENERATED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    run_ffmpeg(input, output.path(), filter, timeout, final_delay)?;
    if !valid_cache(output.path()) {
        return Err("FFmpeg 未生成有效的 GIF 代理".into());
    }
    output.as_file().sync_all()?;
    install(output, cache_path)
}

/// Return the cached GIF tier, generating it on demand.
pub fn render(item: &Media, spec: &str) -> Result<Vec<u8>> {
    if item.info.ext != "gif" {
        return Err("仅 GIF 支持低清代理".into());
    }
    if item.info.size == 0 {
        return Err("GIF 数据为空".into());
    }
    if spec != PROFILE {
        return Ok(fs::read(gif_file(item, spec)?)?);
    }
    let width = profile(spec)?;
    let dir = cache_dir().ok_or("GIF 代理缓存目录不可用")?;
    let key = format!("{}-{width}.gif", hex(&content_hash(item)?));
    let cache = dir.join(&key);
    if let Some(bytes) = read_cache(&cache) {
        return Ok(bytes);
    }
    single_flight(&key, &cache, || {
        generate(item, &dir, &cache, FILTER, TIMEOUT, false)
    })?;
    read_cache(&cache).ok_or_else(|| "GIF 代理缓存不可用".into())
}

fn gif_ladder_width(spec: &str) -> Result<u32> {
    spec.parse::<u32>()
        .ok()
        .filter(|width| GIF_WIDTHS.contains(width) && width.to_string() == spec)
        .ok_or_else(|| "无效的 GIF 自适应尺寸".into())
}

pub(crate) fn cached_gif_tiers(key: &str) -> Vec<u32> {
    let Some(dir) = gif_ladder_cache_dir() else {
        return Vec::new();
    };
    GIF_WIDTHS
        .iter()
        .copied()
        .filter(|w| dir.join(format!("{key}-{w}.gif")).is_file())
        .collect()
}

fn gif_ladder_filter(width: u32) -> String {
    if width == GIF_OVERVIEW {
        // Select before scaling; do not duplicate frames on slow/variable GIFs.
        return "select='isnan(prev_selected_t)+gt(floor(t*15+0.00001),floor(prev_selected_t*15+0.00001))',scale=w='min(240,iw)':h='min(240,ih)':force_original_aspect_ratio=decrease:flags=bilinear,split[s0][s1];[s0]palettegen=max_colors=192:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle".into();
    }
    format!(
        "scale=w='min({width},iw)':h=-2:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=256:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle"
    )
}

/// The overview and full-timeline tiers have separate content cache keys.
pub(crate) fn gif_file(item: &Media, spec: &str) -> Result<PathBuf> {
    if item.info.ext != "gif" || item.info.size == 0 {
        return Err("GIF 素材无效".into());
    }
    let width = gif_ladder_width(spec)?;
    let dir = gif_ladder_cache_dir().ok_or("GIF 自适应代理缓存目录不可用")?;
    let key = format!("{}-{width}.gif", hex(&content_hash(item)?));
    let cache = dir.join(&key);
    if valid_cache(&cache) {
        return Ok(cache);
    }
    let filter = gif_ladder_filter(width);
    single_flight(&key, &cache, || {
        generate(
            item,
            &dir,
            &cache,
            &filter,
            GIF_LADDER_TIMEOUT,
            width == GIF_OVERVIEW,
        )
    })?;
    Ok(cache)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoCodec {
    LibX264,
    MediaFoundation,
}

fn video_codec() -> Option<VideoCodec> {
    static CACHE: OnceLock<Option<VideoCodec>> = OnceLock::new();
    *CACHE.get_or_init(|| {
        let output = Command::new(crate::media::ffmpeg())
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-hide_banner", "-encoders"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let listing = String::from_utf8_lossy(&output.stdout);
        let has = |name: &str| {
            listing
                .lines()
                .any(|line| line.split_whitespace().nth(1) == Some(name))
        };
        if has("libx264") {
            Some(VideoCodec::LibX264)
        } else if has("h264_mf") {
            Some(VideoCodec::MediaFoundation)
        } else {
            None
        }
    })
}

#[derive(Clone, Copy)]
struct VideoProfile {
    width: u32,
    overview: bool,
}

impl VideoProfile {
    fn parse(spec: &str) -> Result<Self> {
        let overview = spec == "overview";
        let width = if overview { 640 } else { video_profile(spec)? };
        Ok(Self { width, overview })
    }

    fn filter(self, hardware: bool) -> String {
        let scale = if hardware {
            video_filter_hw(self.width)
        } else {
            video_filter(self.width)
        };
        if self.overview {
            // Drop frames before scaling. Preserve audio and the playback timeline.
            format!("fps=15:round=near:eof_action=pass,{scale}")
        } else {
            scale
        }
    }
}

fn video_ffmpeg_command(
    input: &Path,
    output: &Path,
    profile: VideoProfile,
    hardware_encode: bool,
) -> Result<Command> {
    let codec = video_codec().ok_or("当前 FFmpeg 缺少 H.264 编码器，无法生成视频代理")?;
    let hardware_encode = hardware_encode && codec == VideoCodec::MediaFoundation;
    let mut command = Command::new(crate::media::ffmpeg());
    command
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .args([
            "-y",
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-threads",
            "2",
            "-filter_threads",
            "2",
        ]);
    command
        .arg("-i")
        .arg(input)
        .arg("-map")
        .arg("0:v:0")
        .arg("-map")
        .arg("0:a:0?")
        .arg("-vf")
        .arg(profile.filter(hardware_encode))
        .arg("-c:v");
    match codec {
        VideoCodec::LibX264 => {
            command.args([
                "libx264", "-threads", "2", "-preset", "veryfast", "-crf", "24", "-pix_fmt",
                "yuv420p",
            ]);
        }
        VideoCodec::MediaFoundation => {
            if hardware_encode {
                // h264_mf's hardware MFT accepts NV12 only; with yuv420p it
                // falls back (or fails) with "format negotiation failed".
                command.args([
                    "h264_mf",
                    "-hw_encoding",
                    "1",
                    "-rate_control",
                    "quality",
                    "-quality",
                    "70",
                    "-pix_fmt",
                    "nv12",
                ]);
            } else {
                command.args([
                    "h264_mf",
                    "-rate_control",
                    "quality",
                    "-quality",
                    "85",
                    "-pix_fmt",
                    "yuv420p",
                ]);
            }
        }
    }
    command
        .args([
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-movflags",
            "+faststart",
            "-sn",
            "-dn",
        ])
        .arg(output);
    Ok(command)
}

fn run_video_ffmpeg(input: &Path, output: &Path, profile: VideoProfile, token: u64) -> Result<()> {
    // Background proxy transcodes deliberately decode with FFmpeg's CPU
    // decoder. A 4K60 HEVC hardware decode alone can saturate the GPU's fixed
    // function decoder and starve canvas pan/zoom and video playback; the
    // CPU cost is bounded to one below-normal worker. Prefer libx264 when
    // installed, otherwise try Media Foundation hardware then software.
    for hardware_encode in [true, false] {
        if generation_cancelled(token) {
            return Err("视频代理生成已取消".into());
        }
        let mut log = tempfile::tempfile()?;
        let log_child = log.try_clone()?;
        let mut command = video_ffmpeg_command(input, output, profile, hardware_encode)?;
        command.stderr(Stdio::from(log_child));
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => return Err(format!("无法启动 FFmpeg：{error}").into()),
        };
        let pid = child.id();
        ACTIVE_VIDEO_CHILDREN.lock().unwrap().push(pid);
        let waited = wait_video_progress(&mut child, output, token);
        ACTIVE_VIDEO_CHILDREN
            .lock()
            .unwrap()
            .retain(|&other| other != pid);
        let status = waited?;
        if generation_cancelled(token) {
            return Err("视频代理生成已取消".into());
        }
        if status.success() {
            return Ok(());
        }
        if hardware_encode && video_codec() == Some(VideoCodec::MediaFoundation) {
            // The hardware MFT depends on the GPU/driver and the source
            // profile. A fast failure falls back to software encoding.
            continue;
        }
        let mut bytes = Vec::new();
        let _ = log.seek(SeekFrom::Start(0));
        let _ = (&mut log).take(4096).read_to_end(&mut bytes);
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim();
        if text.is_empty() {
            return Err(
                format!("FFmpeg 无法生成视频代理（{}）", status.code().unwrap_or(-1)).into(),
            );
        }
        return Err(format!("FFmpeg 无法生成视频代理：{text}").into());
    }
    unreachable!()
}

// The timeout protects against a stalled encoder, not a long recording.
fn wait_video_progress(child: &mut Child, output: &Path, token: u64) -> Result<ExitStatus> {
    let mut size = 0;
    let mut progress = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => (),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        }
        if let Ok(meta) = fs::metadata(output)
            && meta.len() > size
        {
            size = meta.len();
            progress = Instant::now();
        }
        if generation_cancelled(token) || progress.elapsed() >= VIDEO_STALL_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if generation_cancelled(token) {
                "视频代理生成已取消"
            } else {
                "视频代理生成超时"
            }
            .into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn is_mp4(bytes: &[u8]) -> bool {
    bytes.len() > 32 && &bytes[4..8] == b"ftyp"
}

fn generate_video(
    item: &Media,
    dir: &Path,
    cache_path: &Path,
    profile: VideoProfile,
    token: u64,
) -> Result<()> {
    // Reserve before extraction: queued videos must not hold full-size temp copies.
    let _video_slot = acquire_video_slot(token).ok_or("视频代理生成已取消")?;
    fs::create_dir_all(dir)?;
    let mut temporary;
    let input = match &item.source {
        Source::File(path, 0) if path.is_file() => path.as_path(),
        _ => {
            temporary = tempfile::Builder::new()
                .prefix(".refboard-vproxy-in-")
                .suffix(&format!(".{}", item.info.ext))
                .tempfile()?;
            let mut offset = 0;
            while offset < item.info.size {
                if generation_cancelled(token) {
                    return Err("视频代理生成已取消".into());
                }
                let len = (item.info.size - offset).min(4 * 1024 * 1024);
                item.copy(offset, len, &mut temporary)?;
                offset += len;
            }
            temporary.flush()?;
            if generation_cancelled(token) {
                return Err("视频代理生成已取消".into());
            }
            temporary.path()
        }
    };
    let output = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .suffix(".mp4")
        .tempfile_in(dir)?;
    {
        let _slot = acquire_slot();
        if generation_cancelled(token) {
            return Err("视频代理生成已取消".into());
        }
        run_video_ffmpeg(input, output.path(), profile, token)?;
    }
    if !valid_cache(output.path()) {
        return Err("FFmpeg 未生成有效的视频代理".into());
    }
    output.as_file().sync_all()?;
    install(output, cache_path)
}

fn video_path(item: &Media, spec: &str, token: u64) -> Result<PathBuf> {
    VideoProfile::parse(spec)?;
    if !crate::MOVIES.contains(&item.info.ext.as_str()) || item.info.size == 0 {
        return Err("视频素材无效".into());
    }
    let dir = video_cache_dir().ok_or("视频代理缓存目录不可用")?;
    let digest = hex(&content_hash_for(item, Some(token))?);
    Ok(dir.join(format!("{digest}-{spec}.mp4")))
}

// Probe independently of the encoder queue so a long job cannot hide warm tiers.
pub fn probe_video(item: &Media, spec: &str) -> Result<&'static str> {
    let path = video_path(item, spec, generation_token())?;
    if valid_cache(&path) {
        return Ok("ready");
    }
    if spec == "overview" && valid_cache(&video_path(item, "640", generation_token())?) {
        return Ok("640");
    }
    Ok("missing")
}

pub fn video_file(item: &Media, spec: &str) -> Result<PathBuf> {
    let token = generation_token();
    let cache = video_path(item, spec, token)?;
    if !valid_cache(&cache) {
        let profile = VideoProfile::parse(spec)?;
        let key = cache.file_name().unwrap().to_string_lossy();
        single_flight(&key, &cache, || {
            generate_video(item, cache.parent().unwrap(), &cache, profile, token)
        })?;
    }
    Ok(cache)
}

#[cfg(test)]
pub fn render_video(item: &Media, spec: &str) -> Result<Vec<u8>> {
    Ok(fs::read(video_file(item, spec)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Info;

    #[test]
    fn ffmpeg_arguments_match_the_360_profile() {
        let command = ffmpeg_command(Path::new("in.gif"), Path::new("out.gif"));
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "-y",
                "-nostdin",
                "-loglevel",
                "error",
                "-protocol_whitelist",
                "file,pipe",
                "-threads",
                "2",
                "-i",
                "in.gif",
                "-filter_threads",
                "2",
                "-vf",
                FILTER,
                "-loop",
                "0",
                "-threads",
                "2",
                "out.gif",
            ]
        );
        assert_eq!(
            FILTER,
            "fps=15,scale=360:-2:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=128:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle"
        );
        assert_eq!(args.iter().filter(|arg| *arg == "-threads").count(), 2);
        assert_eq!(PROFILE, "360");
        assert_eq!(PROFILE_WIDTH, 360);
        assert_eq!(TIMEOUT, Duration::from_secs(20));
        assert!((2..=3).contains(&MAX_GENERATORS));
    }

    #[test]
    fn only_the_360_profile_is_accepted() {
        assert_eq!(profile("360").unwrap(), 360);
        for bad in ["", "0", "72", "359", "360.0", "720", "abc", "-360", "+360"] {
            assert!(profile(bad).is_err(), "profile {bad:?} must be rejected");
        }
    }

    #[test]
    fn gif_ladder_profiles_keep_the_source_timeline() {
        assert_eq!(gif_ladder_width("480").unwrap(), 480);
        assert_eq!(gif_ladder_width("1440").unwrap(), 1440);
        for bad in ["", "0", "360", "720", "480.0", "abc", "-480", "0480"] {
            assert!(
                gif_ladder_width(bad).is_err(),
                "ladder profile {bad:?} must be rejected"
            );
        }
        let filter = gif_ladder_filter(960);
        assert!(filter.contains("min(960,iw)"));
        assert!(filter.contains("max_colors=256"));
        assert!(!filter.contains("fps=15"));
        assert_eq!(
            video_filter(960),
            "scale=w='min(960,iw)':h=-2:flags=bicubic"
        );
    }

    #[test]
    fn cache_names_are_hash_plus_profile() {
        let hash = "0123456789abcdef".repeat(4);
        assert!(is_cache_name(&format!("{hash}-360.gif")));
        assert!(!is_cache_name(&format!("{hash}.gif")));
        assert!(!is_cache_name(&format!("{hash}-.gif")));
        assert!(!is_cache_name(&format!("{hash}-x.gif")));
        assert!(!is_cache_name(&format!("{}-360.gif", &hash[..63])));
        assert!(!is_cache_name(&format!("{}-360.gif", hash.to_uppercase())));
        assert!(!is_cache_name(&format!(".tmp-{}-360.gif", &hash[..8])));
        assert!(!is_cache_name(&format!("{hash}-360.gif.tmp")));
    }

    #[test]
    fn sha256_matches_known_vectors() {
        let mut sha = Sha256::new().unwrap();
        sha.update(b"abc").unwrap();
        assert_eq!(
            hex(&sha.finish().unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut sha = Sha256::new().unwrap();
        sha.update(b"").unwrap();
        assert_eq!(
            hex(&sha.finish().unwrap()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // Chunked updates must match a single update.
        let data: Vec<u8> = (0..200_000u32).map(|n| (n >> 3) as u8).collect();
        let mut whole = Sha256::new().unwrap();
        whole.update(&data).unwrap();
        let mut split = Sha256::new().unwrap();
        for chunk in data.chunks(777) {
            split.update(chunk).unwrap();
        }
        assert_eq!(whole.finish().unwrap(), split.finish().unwrap());
    }

    #[test]
    fn hash_cache_is_validated_by_source_identity() -> Result<()> {
        let data = Arc::new(b"first content".to_vec());
        let media = Media {
            info: Info {
                id: 1,
                name: "a.gif".into(),
                ext: "gif".into(),
                size: data.len() as u64,
            },
            source: Source::Bytes(data.clone()),
        };
        let first = content_hash(&media)?;
        assert_eq!(content_hash(&media)?, first, "same source reuses the hash");
        let weak = Arc::downgrade(&data);
        drop(media);
        drop(data);
        assert!(weak.upgrade().is_none());
        // A fresh allocation (possibly at the same address) must never reuse
        // the old hash: the cached entry's Weak owner is dead.
        let data = Arc::new(b"second content".to_vec());
        let media = Media {
            info: Info {
                id: 2,
                name: "b.gif".into(),
                ext: "gif".into(),
                size: data.len() as u64,
            },
            source: Source::Bytes(data),
        };
        assert_ne!(content_hash(&media)?, first);
        Ok(())
    }

    #[test]
    fn trim_removes_oldest_entries_and_stale_temps() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let now = SystemTime::now();
        let write = |age_secs: u64, name: &str, len: usize| -> Result<()> {
            let path = dir.path().join(name);
            fs::write(&path, vec![0u8; len])?;
            let file = fs::File::options().write(true).open(&path)?;
            file.set_modified(now - Duration::from_secs(age_secs))?;
            Ok(())
        };
        let hash = |c: char| c.to_string().repeat(64);
        write(300, &format!("{}-360.gif", hash('a')), 400)?;
        write(200, &format!("{}-360.gif", hash('b')), 200)?;
        write(100, &format!("{}-360.gif", hash('c')), 300)?;
        write(7200, ".tmp-stale.gif", 10)?;
        write(0, ".tmp-fresh.gif", 10)?;
        write(50, "other.txt", 10)?;
        write(60, "not-a-cache.gif", 10)?;
        trim_dir(dir.path(), 450);
        assert!(dir.path().join(format!("{}-360.gif", hash('c'))).exists());
        assert!(!dir.path().join(format!("{}-360.gif", hash('a'))).exists());
        assert!(!dir.path().join(format!("{}-360.gif", hash('b'))).exists());
        assert!(!dir.path().join(".tmp-stale.gif").exists());
        assert!(dir.path().join(".tmp-fresh.gif").exists());
        assert!(dir.path().join("other.txt").exists());
        assert!(dir.path().join("not-a-cache.gif").exists());
        // A generous limit removes nothing else, and a missing directory is fine.
        trim_dir(dir.path(), 1 << 30);
        assert!(dir.path().join(format!("{}-360.gif", hash('c'))).exists());
        trim_dir(&dir.path().join("missing"), 0);
        Ok(())
    }

    #[test]
    fn only_the_ladder_video_profiles_are_accepted() {
        for width in VIDEO_WIDTHS {
            assert_eq!(video_profile(&width.to_string()).unwrap(), *width);
        }
        for bad in [
            "", "0", "360", "479", "480.0", "abc", "-480", "0480", "99999",
        ] {
            assert!(
                video_profile(bad).is_err(),
                "profile {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn video_cache_names_accept_only_ladder_widths() {
        let hash = "0123456789abcdef".repeat(4);
        assert!(is_video_cache_name(&format!("{hash}-480.mp4")));
        assert!(is_video_cache_name(&format!("{hash}-960.mp4")));
        assert!(is_video_cache_name(&format!("{hash}-2560.mp4")));
        assert!(!is_video_cache_name(&format!("{hash}-360.mp4")));
        assert!(!is_video_cache_name(&format!("{hash}-0480.mp4")));
        assert!(!is_video_cache_name(&format!("{hash}-999.mp4")));
        assert!(!is_video_cache_name(&format!("{hash}-480.gif")));
        assert!(!is_video_cache_name(&format!("{hash}-480.gif.mp4")));
        assert!(!is_video_cache_name(&format!("{}-480.mp4", &hash[..63])));
        assert!(!is_video_cache_name(&format!(
            "{}-480.mp4",
            hash.to_uppercase()
        )));
        assert!(!is_video_cache_name(&format!(
            ".tmp-{}-480.mp4",
            &hash[..8]
        )));
    }

    #[test]
    fn video_trim_removes_oldest_entries_and_stale_temps() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let now = SystemTime::now();
        let write = |age_secs: u64, name: &str, len: usize| -> Result<()> {
            let path = dir.path().join(name);
            fs::write(&path, vec![0u8; len])?;
            let file = fs::File::options().write(true).open(&path)?;
            file.set_modified(now - Duration::from_secs(age_secs))?;
            Ok(())
        };
        let hash = |c: char| c.to_string().repeat(64);
        write(300, &format!("{}-480.mp4", hash('a')), 400)?;
        write(200, &format!("{}-480.mp4", hash('b')), 200)?;
        write(100, &format!("{}-480.mp4", hash('c')), 300)?;
        write(7200, ".tmp-stale.mp4", 10)?;
        write(0, ".tmp-fresh.mp4", 10)?;
        write(50, "other.txt", 10)?;
        write(60, "not-a-cache.mp4", 10)?;
        trim_video_dir(dir.path(), 450);
        assert!(dir.path().join(format!("{}-480.mp4", hash('c'))).exists());
        assert!(!dir.path().join(format!("{}-480.mp4", hash('a'))).exists());
        assert!(!dir.path().join(format!("{}-480.mp4", hash('b'))).exists());
        assert!(!dir.path().join(".tmp-stale.mp4").exists());
        assert!(dir.path().join(".tmp-fresh.mp4").exists());
        assert!(dir.path().join("other.txt").exists());
        assert!(dir.path().join("not-a-cache.mp4").exists());
        trim_video_dir(dir.path(), 1 << 30);
        assert!(dir.path().join(format!("{}-480.mp4", hash('c'))).exists());
        trim_video_dir(&dir.path().join("missing"), 0);
        Ok(())
    }
}
