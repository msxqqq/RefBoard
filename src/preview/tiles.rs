//! Lossless, independently readable blocks. Only the viewport uses this cache.
//! The board, exports and save-as always use the source media.
use super::*;
use std::{
    io::{Seek, SeekFrom},
    os::windows::ffi::OsStrExt,
    sync::Mutex,
};
use windows_sys::Win32::Storage::{Compression::*, FileSystem::GetDiskFreeSpaceExW};

const TILE: u32 = 512;
const LIMIT: u64 = 4 * 1024 * 1024 * 1024;
const MAGIC: &[u8; 4] = b"RBT1";
static WRITER: Mutex<()> = Mutex::new(());
// IDs increase for the lifetime of the process. Resolve the content hash once
// at preparation time, never by rereading a large .rboard for every viewport.
static PATHS: std::sync::LazyLock<Mutex<std::collections::HashMap<u64, PathBuf>>> =
    std::sync::LazyLock::new(Default::default);
pub(super) fn register(id: u64, path: PathBuf) {
    PATHS.lock().unwrap().insert(id, path);
}
pub(super) fn lookup(id: u64) -> Option<PathBuf> {
    PATHS.lock().unwrap().get(&id).cloned()
}
pub(super) fn reset() {
    PATHS.lock().unwrap().clear();
}

fn prune(dir: &Path, reserve: u64) {
    let Ok(files) = fs::read_dir(dir) else { return };
    let mut files: Vec<_> = files
        .flatten()
        .filter_map(|f| {
            let p = f.path();
            let hash = p.file_stem()?.to_str()?;
            if p.extension()? != "rbt"
                || hash.len() != 64
                || !hash.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return None;
            }
            let meta = f.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), p))
        })
        .collect();
    files.sort_unstable_by_key(|f| std::cmp::Reverse(f.0));
    let mut total = reserve;
    for (_, len, path) in files {
        if total + len > LIMIT {
            let _ = fs::remove_file(path);
        } else {
            total += len;
        }
    }
}
pub(super) fn trim(dir: &Path) {
    let _guard = WRITER.lock().unwrap();
    prune(dir, 0);
}

fn header(file: &mut fs::File) -> Result<(u32, u32)> {
    let mut b = [0; 12];
    file.read_exact(&mut b)?;
    let w = u32::from_le_bytes(b[4..8].try_into()?);
    let h = u32::from_le_bytes(b[8..12].try_into()?);
    if &b[..4] != MAGIC || !valid(w, h) {
        return Err("Invalid tile header".into());
    }
    Ok((w, h))
}
fn valid(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && w.max(h) <= 65536 && u64::from(w) * u64::from(h) <= 500_000_000
}
pub(super) fn exists(path: &Path) -> bool {
    fs::File::open(path)
        .ok()
        .and_then(|mut f| header(&mut f).ok())
        .is_some()
}
struct Encoder(COMPRESSOR_HANDLE);
struct Decoder(DECOMPRESSOR_HANDLE);
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            CloseCompressor(self.0);
        }
    }
}
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            CloseDecompressor(self.0);
        }
    }
}

// Interleave levels for each tile. Each table entry stores an absolute
// offset and length, so even a single pan never scans the preceding rows.
pub(super) fn build(path: &Path, data: &[u8]) -> Result<()> {
    // Called on a dedicated, short-lived protocol thread.
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    let dir = path.parent().ok_or("Missing cache directory")?;
    fs::create_dir_all(dir)?;
    let wide: Vec<_> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    unsafe {
        if GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == 0
            || free < 6 * 1024 * 1024 * 1024
        {
            return Err("Low disk space".into());
        }
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(data)?;
        let decoder =
            factory.CreateDecoderFromStream(&stream, null(), WICDecodeMetadataCacheOnDemand)?;
        let frame = decoder.GetFrame(0)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        if !valid(w, h) {
            return Err("Invalid tile dimensions".into());
        }
        let convert = factory.CreateFormatConverter()?;
        convert.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.,
            WICBitmapPaletteTypeCustom,
        )?;
        let mut handle = std::ptr::null_mut();
        if CreateCompressor(COMPRESS_ALGORITHM_XPRESS, null(), &mut handle) == 0 {
            return Err("XPRESS unavailable".into());
        }
        let encoder = Encoder(handle);
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        let mut table = vec![0u8; 12 + 48 * (w.div_ceil(TILE) * h.div_ceil(TILE)) as usize];
        table[..4].copy_from_slice(MAGIC);
        table[4..8].copy_from_slice(&w.to_le_bytes());
        table[8..12].copy_from_slice(&h.to_le_bytes());
        let mut offset = table.len() as u64;
        tmp.seek(SeekFrom::Start(offset))?;
        let mut entries = table[12..].chunks_exact_mut(12);
        let mut strip = vec![0u8; (w * TILE.min(h) * 4) as usize];
        let mut pixels = vec![0u8; (TILE * TILE * 4) as usize];
        let mut buffer = vec![0u8; pixels.len() + 8192];
        for y in (0..h).step_by(TILE as usize) {
            let rows = TILE.min(h - y);
            let area = WICRect {
                X: 0,
                Y: y as i32,
                Width: w as i32,
                Height: rows as i32,
            };
            convert.CopyPixels(&area, w * 4, &mut strip)?;
            for x in (0..w).step_by(TILE as usize) {
                let mut tw = TILE.min(w - x) as usize;
                let mut th = rows as usize;
                for (dst, src) in pixels
                    .chunks_exact_mut(tw * 4)
                    .zip(strip.chunks_exact(w as usize * 4))
                    .take(th)
                {
                    dst.copy_from_slice(&src[x as usize * 4..(x as usize + tw) * 4]);
                }
                for level in 0..4 {
                    let n = tw * th * 4;
                    let mut size = 0;
                    if Compress(
                        encoder.0,
                        pixels.as_ptr().cast(),
                        n,
                        buffer.as_mut_ptr().cast(),
                        buffer.len(),
                        &mut size,
                    ) == 0
                    {
                        return Err("Tile compression failed".into());
                    }
                    let bytes = if size < n {
                        &buffer[..size]
                    } else {
                        &pixels[..n]
                    };
                    let entry = entries.next().ok_or("Tile count")?;
                    entry[..8].copy_from_slice(&offset.to_le_bytes());
                    entry[8..].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
                    tmp.write_all(bytes)?;
                    offset += bytes.len() as u64;
                    if level < 3 {
                        half(&mut pixels, tw, th);
                        tw = tw.div_ceil(2);
                        th = th.div_ceil(2);
                    }
                }
            }
        }
        tmp.seek(SeekFrom::Start(0))?;
        tmp.write_all(&table)?;
        let _guard = WRITER.lock().unwrap();
        prune(dir, offset);
        tmp.persist(path)?;
    }
    Ok(())
}

fn half(b: &mut [u8], w: usize, h: usize) {
    let mut dst = 0;
    for y in (0..h).step_by(2) {
        let row = y * w * 4;
        let next = (y + 1).min(h - 1) * w * 4;
        for x in (0..w).step_by(2) {
            let right = (x + 1).min(w - 1) * 4;
            let a = row + 4 * x;
            let c = next + 4 * x;
            let b1 = row + right;
            let d = next + right;
            let alpha = |i: usize| u32::from(b[i + 3]);
            let (aa, ab, ac, ad) = (alpha(a), alpha(b1), alpha(c), alpha(d));
            let sum = aa + ab + ac + ad;
            for k in 0..3 {
                b[dst + k] = if sum == 1020 {
                    ((b[a + k] as u16 + b[b1 + k] as u16 + b[c + k] as u16 + b[d + k] as u16 + 2)
                        / 4) as u8
                } else {
                    ((u32::from(b[a + k]) * aa
                        + u32::from(b[b1 + k]) * ab
                        + u32::from(b[c + k]) * ac
                        + u32::from(b[d + k]) * ad
                        + sum / 2)
                        / sum.max(1)) as u8
                };
            }
            b[dst + 3] = ((sum + 2) / 4) as u8;
            dst += 4;
        }
    }
}

// Crop coordinates are in the original image, aligned to the sample grid.
pub(super) fn crop(path: &Path, step: u32, [x, y, w, h]: [u32; 4]) -> Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let (iw, ih) = header(&mut file)?;
    if !matches!(step, 1 | 2 | 4 | 8)
        || x >= iw
        || y >= ih
        || w == 0
        || h == 0
        || w > iw - x
        || h > ih - y
        || x % step != 0
        || y % step != 0
        || w.max(h) > 4096 * step
    {
        return Err("Invalid tile crop".into());
    }
    let mut handle = std::ptr::null_mut();
    if unsafe { CreateDecompressor(COMPRESS_ALGORITHM_XPRESS, null(), &mut handle) } == 0 {
        return Err("XPRESS unavailable".into());
    }
    let decoder = Decoder(handle);
    let (ow, oh) = (w.div_ceil(step), h.div_ceil(step));
    let mut out = bitmap(ow, oh);
    let mut packed = vec![0u8; ((TILE / step).pow(2) * 4) as usize];
    let mut pixels = vec![0u8; packed.len()];
    // Read a contiguous directory span once instead of seeking back to the
    // table between every pair of compressed blocks.
    let cols = iw.div_ceil(TILE);
    let first = (y / TILE * cols + x / TILE) * 4 + step.trailing_zeros();
    let last = ((y + h - 1) / TILE * cols + (x + w - 1) / TILE) * 4 + step.trailing_zeros();
    let mut table = vec![0; (last - first + 1) as usize * 12];
    file.seek(SeekFrom::Start(12 + u64::from(first) * 12))?;
    file.read_exact(&mut table)?;
    for ty in y / TILE..(y + h).div_ceil(TILE) {
        for tx in x / TILE..(x + w).div_ceil(TILE) {
            let id = (ty * cols + tx) * 4 + step.trailing_zeros();
            let start = (id - first) as usize * 12;
            let entry = &table[start..start + 12];
            let offset = u64::from_le_bytes(entry[..8].try_into()?);
            let len = u32::from_le_bytes(entry[8..].try_into()?) as usize;
            let (l, t) = (tx * TILE, ty * TILE);
            let tw = (iw - l).min(TILE).div_ceil(step);
            let th = (ih - t).min(TILE).div_ceil(step);
            let n = (tw * th * 4) as usize;
            if len == 0 || len > n {
                return Err("Invalid tile size".into());
            }
            file.seek(SeekFrom::Start(offset))?;
            if len == n {
                file.read_exact(&mut pixels[..n])?;
            } else {
                file.read_exact(&mut packed[..len])?;
                let mut size = 0;
                if unsafe {
                    Decompress(
                        decoder.0,
                        packed.as_ptr().cast(),
                        len,
                        pixels.as_mut_ptr().cast(),
                        n,
                        &mut size,
                    )
                } == 0
                    || size != n
                {
                    return Err("Invalid compressed tile".into());
                }
            }
            let sx = x.saturating_sub(l) / step;
            let sy = y.saturating_sub(t) / step;
            let dx = l.saturating_sub(x) / step;
            let dy = t.saturating_sub(y) / step;
            let bytes = ((tw - sx).min(ow - dx) * 4) as usize;
            for j in 0..(th - sy).min(oh - dy) {
                let src = ((sx + (sy + j) * tw) * 4) as usize;
                let dst = HEADER + ((dx + (dy + j) * ow) * 4) as usize;
                out[dst..dst + bytes].copy_from_slice(&pixels[src..src + bytes]);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_crops_cross_tile_boundaries_and_odd_edges() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.rbt");
        let mut bmp = bitmap(529, 517);
        for (i, px) in bmp[HEADER..].chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(&[(i / 529) as u8, (i % 529) as u8, 63, 255]);
        }
        build(&path, &bmp)?;
        assert!(exists(&path));
        let area = [504, 496, 25, 21];
        let full = crop(&path, 1, area)?;
        assert_eq!(full, scale(&bmp, 512, Some(area))?);
        let mut reduced = full[HEADER..].to_vec();
        let (mut w, mut h) = (25usize, 21usize);
        for step in [2, 4, 8] {
            half(&mut reduced, w, h);
            w = w.div_ceil(2);
            h = h.div_ceil(2);
            let region = crop(&path, step, area)?;
            assert_eq!(&region[HEADER..], &reduced[..4 * w * h]);
        }
        assert!(crop(&path, 2, [1, 0, 20, 10]).is_err());
        assert!(crop(&path, 1, [511, 511, 19, 7]).is_err());
        assert!(crop(&path, 3, area).is_err());
        fs::write(&path, b"RBT1")?;
        assert!(!exists(&path));
        assert!(crop(&path, 1, area).is_err());
        Ok(())
    }

    #[test]
    fn downsampling_respects_alpha() {
        let mut b = [255, 0, 0, 0, 0, 0, 255, 255, 255, 0, 0, 0, 0, 0, 255, 255];
        half(&mut b, 2, 2);
        assert_eq!(&b[..4], &[0, 0, 255, 128]);
    }
}
