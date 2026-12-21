//! Screen-sized images for large boards. The original Media is never replaced.
mod formats;
mod opening;
pub use formats::{frame_at, still};
mod tiles;
pub use opening::{begin, clear};
pub fn reset_tiles() {
    tiles::reset();
}
use crate::{
    Result,
    media::{Media, Source},
};
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    ptr::null,
};
use windows::Win32::{Graphics::Imaging::*, System::Com::*};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

const SMALL: u32 = 160;
const HEADER: usize = 122;
const CACHE_LIMIT: u64 = 768 * 1024 * 1024;

// Do not ask WebView2 to decode a full-size local image just to measure it.
// Unrecognized or unusually long headers follow the normal browser load path.
pub fn dimensions(path: &Path) -> Option<[u32; 2]> {
    let mut input = std::io::BufReader::new(fs::File::open(path).ok()?.take(256 * 1024));
    dimensions_reader(&mut input)
}

/// Read source dimensions for archive/database media as well as loose files.
pub fn dimensions_media(media: &Media) -> Option<[u32; 2]> {
    let len = media.info.size.min(256 * 1024) as usize;
    let mut data = Vec::with_capacity(len);
    media.copy(0, len as u64, &mut data).ok()?;
    let mut input: &[u8] = &data;
    dimensions_reader(&mut input)
}

fn dimensions_reader(mut input: &mut impl Read) -> Option<[u32; 2]> {
    let mut first = [0; 2];
    input.read_exact(&mut first).ok()?;
    let [w, h] = match first {
        [0x89, b'P'] => {
            let mut head = [0; 22];
            input.read_exact(&mut head).ok()?;
            if !head.starts_with(b"NG\r\n\x1a\n\0\0\0\rIHDR") {
                return None;
            }
            [
                u32::from_be_bytes(head[14..18].try_into().ok()?),
                u32::from_be_bytes(head[18..22].try_into().ok()?),
            ]
        }
        [0xff, 0xd8] => loop {
            let mut tag = [0; 4];
            input.read_exact(&mut tag).ok()?;
            if tag[0] != 0xff || matches!(tag[1], 0xd9 | 0xda) {
                return None;
            }
            let len = u16::from_be_bytes([tag[2], tag[3]]).checked_sub(2)?;
            if matches!(tag[1],0xc0..=0xc3|0xc5..=0xc7|0xc9..=0xcb|0xcd..=0xcf) && len >= 5 {
                let mut frame = [0; 5];
                input.read_exact(&mut frame).ok()?;
                break [
                    u16::from_be_bytes([frame[3], frame[4]]) as u32,
                    u16::from_be_bytes([frame[1], frame[2]]) as u32,
                ];
            }
            std::io::copy(&mut (&mut input).take(len as u64), &mut std::io::sink()).ok()?;
        },
        [b'8', b'B'] => {
            let mut head = [0; 24];
            input.read_exact(&mut head).ok()?;
            if &head[..4] != b"PS\0\x01" {
                return None;
            }
            [
                u32::from_be_bytes(head[16..20].try_into().ok()?),
                u32::from_be_bytes(head[12..16].try_into().ok()?),
            ]
        }
        _ => return None,
    };
    (w > 0 && h > 0 && w.max(h) <= 1000000).then_some([w, h])
}

fn directory() -> Option<PathBuf> {
    Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("RefBoard/Thumbnails-v1"))
}

// Tile files and overview bitmaps have independent budgets.
pub fn trim_cache() {
    crate::proxy::trim();
    let Some(dir) = directory() else { return };
    tiles::trim(&dir);
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let p = entry.path();
            let key = p.file_stem()?.to_str()?;
            let key = key
                .strip_suffix("-512")
                .or_else(|| key.strip_suffix("-1024"))
                .or_else(|| key.strip_suffix("-2048"))
                .unwrap_or(key);
            if p.extension()? != "bmp"
                || key.len() != 64
                || !key.bytes().all(|c| c.is_ascii_hexdigit())
            {
                return None;
            }
            let meta = entry.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), p))
        })
        .collect();
    entries.sort_unstable_by_key(|e| std::cmp::Reverse(e.0));
    let mut total = 0;
    for (_, n, path) in entries {
        total += n;
        if total > CACHE_LIMIT {
            let _ = fs::remove_file(path);
        }
    }
}

fn read_cached(path: &Path, side: u32) -> Option<Vec<u8>> {
    if fs::metadata(path).ok()?.len() > HEADER as u64 + 4 * u64::from(side).pow(2) {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() <= HEADER || !bytes.starts_with(b"BM") {
        return None;
    }
    let w = u32::from_le_bytes(bytes[18..22].try_into().ok()?);
    let h = u32::from_le_bytes(bytes[22..26].try_into().ok()?).wrapping_neg();
    (w > 0 && h > 0 && w.max(h) <= side && HEADER + (w * h * 4) as usize == bytes.len())
        .then_some(bytes)
}
fn write_cached(path: &Path, bytes: &[u8]) {
    if let Some(dir) = path.parent()
        && fs::create_dir_all(dir).is_ok()
        && let Ok(mut f) = tempfile::NamedTempFile::new_in(dir)
        && f.write_all(bytes).is_ok()
    {
        let _ = f.persist(path);
    }
}

fn stamp(media: &Media) -> Option<String> {
    match &media.source {
        Source::Database(_, id, Some(stamp)) => {
            Some(format!("pur:{stamp}:{id}:{}", media.info.size))
        }
        _ => None,
    }
}
fn cache_for(input: &[u8]) -> Option<(PathBuf, String)> {
    directory().and_then(|dir| {
        let mut digest = [0u8; 32];
        if unsafe {
            BCryptHash(
                BCRYPT_SHA256_ALG_HANDLE,
                null(),
                0,
                input.as_ptr(),
                input.len() as u32,
                digest.as_mut_ptr(),
                32,
            )
        } != 0
        {
            return None;
        }
        let name: String = digest.iter().map(|v| format!("{v:02x}")).collect();
        Some((dir, name))
    })
}
// On reopen, reuse existing tile packs without starting the encoder or
// reading an image blob. Missing packs are built only after interaction.
pub fn reuse_tiles(media: &Media) -> bool {
    let Some(key) = stamp(media) else {
        return false;
    };
    let Some((dir, name)) = cache_for(key.as_bytes()) else {
        return false;
    };
    let path = dir.join(format!("{name}.rbt"));
    if !tiles::exists(&path) {
        return false;
    }
    tiles::register(media.info.id, path);
    true
}

pub fn render(media: &Media, spec: &str) -> Result<Vec<u8>> {
    if spec == "160"
        && let Some(bytes) = opening::take(media)
    {
        return Ok(bytes);
    }
    if media.info.ext == "psd" {
        let mut values = spec.split(',').map(str::parse::<u32>);
        let side = values.next().ok_or("缺少缩略图尺寸")??;
        if !matches!(side, SMALL | 512 | 1024 | 2048 | 4096) {
            return Err("无效 PSD 预览尺寸".into());
        }
        let region = if let Some(x) = values.next() {
            let mut next = || values.next().ok_or("无效预览区域");
            let rect = [x?, next()??, next()??, next()??];
            if values.next().is_some() {
                return Err("无效预览区域".into());
            }
            Some(rect)
        } else {
            None
        };
        return formats::psd_preview(media, side as usize, region);
    }
    decode(media, spec)
}

fn decode(media: &Media, spec: &str) -> Result<Vec<u8>> {
    if !matches!(
        media.info.ext.as_str(),
        "jpg" | "jpeg" | "jfif" | "png" | "bmp"
    ) || media.info.size > 256 * 1024 * 1024
    {
        return Err("不支持缩略图".into());
    }
    let prepare = spec == "tiles";
    // A viewport request may arrive before JS knows that a cached pyramid
    // exists, or after its pack has been evicted. Both paths use source pixels.
    let window = spec.starts_with("window,");
    let quick = window || spec.starts_with("tile,");
    let spec = if prepare {
        "2048"
    } else {
        spec.strip_prefix("tile,")
            .or_else(|| spec.strip_prefix("window,"))
            .unwrap_or(spec)
    };
    let (spec, warm) = match spec.split_once("&warm=") {
        Some(("160", "1024")) => ("160", Some(1024)),
        Some(("160", "2048")) => ("160", Some(2048)),
        Some(("512", "1024")) => ("512", Some(1024)),
        Some(("512", "2048")) => ("512", Some(2048)),
        Some(("1024", "2048")) => ("1024", Some(2048)),
        Some(_) => return Err("无效预加载尺寸".into()),
        None => (spec, None),
    };
    let mut values = spec.split(',').map(str::parse::<u32>);
    let mut side = values.next().ok_or("缺少缩略图尺寸")??;
    if !(if quick {
        matches!(side, 1 | 2 | 4 | 8)
    } else {
        matches!(side, SMALL | 512 | 1024 | 2048 | 4096 | 8192)
    }) {
        return Err("无效缩略图尺寸".into());
    }
    let region = if let Some(x) = values.next() {
        let mut next = || values.next().ok_or("无效预览区域");
        let rect = [x?, next()??, next()??, next()??];
        if values.next().is_some() {
            return Err("无效预览区域".into());
        }
        Some(rect)
    } else {
        None
    };
    let mut data = Vec::new();
    if quick {
        let rect = region.ok_or("缺少预览区域")?;
        if let Some(path) = tiles::lookup(media.info.id) {
            match tiles::crop(&path, side, rect) {
                Ok(bytes) => return Ok(bytes),
                Err(error) if !window => return Err(error),
                Err(_) => (), // Missing or invalid pack: use the source below.
            }
        } else if !window {
            return Err("分块尚未就绪".into());
        }
        let [x, y, w, h] = rect;
        if w == 0 || h == 0 || w.max(h) > 4096 * side || x % side != 0 || y % side != 0 {
            return Err("无效预览区域".into());
        }
        side = w.max(h).div_ceil(side);
    }
    let cache = if prepare || (matches!(side, SMALL | 512 | 1024 | 2048) && region.is_none()) {
        if let Some(key) = stamp(media) {
            cache_for(key.as_bytes())
        } else if let Some(dir) = directory() {
            let name = crate::proxy::image_cache_key(media, &mut data)?;
            Some((dir, name))
        } else {
            None
        }
    } else {
        None
    };
    // Discover existing .rbt files as soon as a thumbnail is requested. This
    // also covers .rboard and loose files, without blocking the window thread.
    if !prepare
        && region.is_none()
        && tiles::lookup(media.info.id).is_none()
        && let Some((dir, name)) = &cache
    {
        let path = dir.join(format!("{name}.rbt"));
        if tiles::exists(&path) {
            tiles::register(media.info.id, path);
        }
    }
    let cache_path = |size| {
        cache.as_ref().map(|(dir, name)| {
            if size == SMALL {
                dir.join(format!("{name}.bmp"))
            } else {
                dir.join(format!("{name}-{size}.bmp"))
            }
        })
    };
    if prepare {
        let (dir, name) = cache.ok_or("缓存不可用")?;
        let path = dir.join(format!("{name}.rbt"));
        if !tiles::exists(&path) {
            if data.is_empty() {
                media.copy(0, media.info.size, &mut data)?;
            }
            tiles::build(&path, &data)?;
        }
        tiles::register(media.info.id, path);
        return Ok(bitmap(1, 1));
    }
    let path = cache_path(side);
    let bridge = warm.and_then(cache_path);
    if let Some(p) = &path
        && let Some(bytes) = read_cached(p, side)
    {
        return Ok(bytes);
    }
    if let (Some(tier), Some(bridge)) = (warm, bridge.as_ref())
        && let Some(medium) = read_cached(bridge, tier)
    {
        let small = overview(&medium, side);
        if let Some(p) = path {
            write_cached(&p, &small);
        }
        return Ok(small);
    }
    // Upgrades can populate an overview from a previous version's previews.
    if side == SMALL
        && region.is_none()
        && warm.is_none()
        && let Some(p) = &path
    {
        for size in [512, 1024, 2048] {
            if let Some(other) = cache_path(size)
                && let Some(medium) = read_cached(&other, size)
            {
                let small = overview(&medium, SMALL);
                write_cached(p, &small);
                return Ok(small);
            }
        }
    }
    if data.is_empty() {
        data.reserve_exact(media.info.size as usize);
        media.copy(0, media.info.size, &mut data)?;
    }
    // Decode the original once. The small thumbnail is then derived from
    // the intermediate bitmap rather than decoding the source a second time.
    let bytes = if let (Some(tier), Some(bridge)) = (warm, bridge) {
        let medium = scale(&data, tier, None)?;
        write_cached(&bridge, &medium);
        overview(&medium, side)
    } else {
        scale(&data, side, region)?
    };
    if let Some(p) = path {
        write_cached(&p, &bytes);
    }
    Ok(bytes)
}

fn scale_large(
    factory: &IWICImagingFactory,
    source: &IWICBitmapSource,
    w: usize,
    h: usize,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    unsafe {
        let convert = factory.CreateFormatConverter()?;
        convert.Initialize(
            source,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.,
            WICBitmapPaletteTypeCustom,
        )?;
        let mut out = bitmap(width, height);
        if width as usize == w && height as usize == h {
            convert.CopyPixels(null(), width * 4, &mut out[HEADER..])?;
            return Ok(out);
        }
        let ow = width as usize;
        let oh = height as usize;
        let row_bytes = w.checked_mul(4).ok_or("图像尺寸错误")?;
        let stride = u32::try_from(row_bytes)?;
        let mut strip = Vec::new();
        for y in 0..oh {
            let top = y * h / oh;
            let bottom = (y + 1) * h / oh;
            let rows = (bottom - top).max(1).min(h - top);
            let area = WICRect {
                X: 0,
                Y: top as i32,
                Width: w as i32,
                Height: rows as i32,
            };
            strip.resize(rows * row_bytes, 0);
            convert.CopyPixels(&area, stride, &mut strip)?;
            for x in 0..ow {
                let left = x * w / ow;
                let right = (x + 1) * w / ow;
                let mut sum = [0u64; 4];
                let mut count = 0u64;
                for row in strip.chunks_exact(row_bytes) {
                    for pixel in row[left * 4..right * 4].chunks_exact(4) {
                        let alpha = u64::from(pixel[3]);
                        for c in 0..3 {
                            sum[c] += u64::from(pixel[c]) * alpha;
                        }
                        sum[3] += alpha;
                        count += 1;
                    }
                }
                let dst = HEADER + (y * ow + x) * 4;
                for c in 0..3 {
                    out[dst + c] = ((sum[c] + sum[3] / 2) / sum[3].max(1)) as u8;
                }
                out[dst + 3] = ((sum[3] + count / 2) / count.max(1)) as u8;
            }
        }
        Ok(out)
    }
}

fn overview(bmp: &[u8], target: u32) -> Vec<u8> {
    let w = u32::from_le_bytes(bmp[18..22].try_into().unwrap());
    let h = u32::from_le_bytes(bmp[22..26].try_into().unwrap()).wrapping_neg();
    let side = w.max(h);
    if side <= target {
        return bmp.to_vec();
    }
    let width = ((w * target + side / 2) / side).max(1);
    let height = ((h * target + side / 2) / side).max(1);
    let mut out = bitmap(width, height);
    // Area filter in premultiplied alpha, so transparent edge pixels don't bleed.
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0u32; 4];
            let mut count = 0;
            for row in y * h / height..(y + 1) * h / height {
                let start = HEADER + ((row * w + x * w / width) * 4) as usize;
                let end = HEADER + ((row * w + (x + 1) * w / width) * 4) as usize;
                for pixel in bmp[start..end].chunks_exact(4) {
                    let alpha = u32::from(pixel[3]);
                    for c in 0..3 {
                        sum[c] += u32::from(pixel[c]) * alpha;
                    }
                    sum[3] += alpha;
                    count += 1;
                }
            }
            let dst = HEADER + ((y * width + x) * 4) as usize;
            for c in 0..3 {
                out[dst + c] = ((sum[c] + sum[3] / 2) / sum[3].max(1)) as u8;
            }
            out[dst + 3] = ((sum[3] + count / 2) / count) as u8;
        }
    }
    out
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn scale(data: &[u8], side: u32, region: Option<[u32; 4]>) -> Result<Vec<u8>> {
    // Each protocol worker owns its COM apartment. The input buffer outlives
    // the WIC stream and all lazy transforms that refer to it.
    unsafe {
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
        if w == 0 || h == 0 || w.max(h) > i32::MAX as u32 {
            return Err("图像尺寸错误".into());
        }
        // Use a matching EXIF thumbnail for overview scale only. A rotated
        // or letterboxed thumbnail must not change the image geometry.
        let thumb = if region.is_none() && side == SMALL && data.starts_with(&[0xff, 0xd8]) {
            frame.GetThumbnail().ok().filter(|thumb| {
                let (mut tw, mut th) = (0, 0);
                thumb.GetSize(&mut tw, &mut th).is_ok()
                    && tw.max(th) >= 128
                    && tw.min(th) > 0
                    && ((tw as f64 * h as f64) / (th as f64 * w as f64) - 1.).abs() < 0.025
            })
        } else {
            None
        };
        let clip;
        let source: &IWICBitmapSource = if let Some([x, y, cw, ch]) = region {
            if cw == 0 || ch == 0 || x >= w || y >= h || cw > w - x || ch > h - y {
                return Err("预览区域越界".into());
            }
            clip = factory.CreateBitmapClipper()?;
            clip.Initialize(
                &frame,
                &WICRect {
                    X: x as i32,
                    Y: y as i32,
                    Width: cw as i32,
                    Height: ch as i32,
                },
            )?;
            (w, h) = (cw, ch);
            &clip
        } else if let Some(thumb) = &thumb {
            thumb
        } else {
            &frame
        };
        let factor = (side as f64 / w.max(h) as f64).min(1.);
        let width = ((w as f64 * factor).round() as u32).max(1);
        let height = ((h as f64 * factor).round() as u32).max(1);
        if factor == 1. && thumb.is_none() {
            // Direct BGRA copy avoids a redundant scaler for native windows.
            return scale_large(&factory, source, w as usize, h as usize, width, height);
        }
        let scaler = factory.CreateBitmapScaler()?;
        if scaler
            .Initialize(source, width, height, WICBitmapInterpolationModeLinear)
            .is_err()
        {
            // WIC's scaler rejects some very large PNG/JPEG frames even when
            // region crops decode fine. Fall back to streaming area samples.
            return scale_large(&factory, source, w as usize, h as usize, width, height);
        }
        let scaled = (|| -> Result<Vec<u8>> {
            let convert = factory.CreateFormatConverter()?;
            convert.Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.,
                WICBitmapPaletteTypeCustom,
            )?;
            let mut bmp = bitmap(width, height);
            convert.CopyPixels(null(), width * 4, &mut bmp[HEADER..])?;
            Ok(bmp)
        })();
        if let Ok(bmp) = scaled {
            return Ok(bmp);
        }
        scale_large(&factory, source, w as usize, h as usize, width, height)
    }
}

fn bitmap(width: u32, height: u32) -> Vec<u8> {
    // A top-down BITMAPV4HEADER preserves alpha without re-encoding as JPEG.
    let len = HEADER + (width * height * 4) as usize;
    let mut bmp = vec![0; len];
    bmp[..2].copy_from_slice(b"BM");
    for (offset, value) in [
        (2, len as u32),
        (10, HEADER as u32),
        (14, 108),
        (18, width),
        (22, height.wrapping_neg()),
        (26, 0x00200001),
        (30, 3),
        (34, width * height * 4),
        (54, 0xff0000),
        (58, 0xff00),
        (62, 0xff),
        (66, 0xff000000),
        (70, 0x73524742),
    ] {
        bmp[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    bmp
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};

    #[test]
    fn overview_averages_alpha_without_bleeding_transparent_colors() {
        let mut medium = bitmap(320, 2);
        for pair in medium[HEADER..].chunks_exact_mut(8) {
            pair.copy_from_slice(&[0, 0, 255, 255, 255, 0, 0, 0]);
        }
        let small = overview(&medium, SMALL);
        assert_eq!(&small[..HEADER], &bitmap(160, 1)[..HEADER]);
        assert!(
            small[HEADER..]
                .chunks_exact(4)
                .all(|p| p == [0, 0, 255, 128])
        );
    }

    #[test]
    fn native_previews_preserve_alpha_and_crop_in_original_coordinates() -> Result<()> {
        let bytes = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAQAAAACCAYAAAB/qH1jAAAAHklEQVR4nGP4z8DwHwwZ/v8HUg0MIBIEGMAS//8DADMGE25+2GNjAAAAAElFTkSuQmCC")?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sample.png");
        fs::write(&path, &bytes)?;
        assert_eq!(dimensions(&path), Some([4, 2]));
        let media = Media::from_path(path, 1)?;
        let bmp = render(&media, "512")?;
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(&bmp[HEADER..HEADER + 4], &[0, 0, 255, 255]);
        assert_eq!(&bmp[HEADER + 12..HEADER + 16], &[255, 0, 255, 128]);
        let crop = render(&media, "512,1,0,2,1")?;
        assert_eq!(&crop[HEADER..], &[0, 255, 0, 255, 255, 0, 0, 255]);
        let tiny = scale(&bytes, 2, None)?;
        assert_eq!(tiny.len(), HEADER + 2 * 4);
        for bad in [
            "0",
            "65535",
            "160,1",
            "160&warm=8192",
            "1024&warm=1024",
            "160,0,0,1,1&warm=2048",
            "512,4,0,1,1",
            "512,0,0,8,2",
            "512,0,0,0,0",
        ] {
            assert!(render(&media, bad).is_err());
        }
        let mut original = Vec::new();
        media.copy(0, media.info.size, &mut original)?;
        assert_eq!(original, bytes);
        Ok(())
    }

    #[test]
    fn viewport_uses_registered_tiles_and_falls_back_after_eviction() -> Result<()> {
        let mut pixels = bitmap(1111, 777);
        for (n, px) in pixels[HEADER..].chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(&[(n / 1111) as u8, n as u8, 55, 255]);
        }
        let media = Media {
            info: crate::media::Info {
                id: 923456,
                name: "area.bmp".into(),
                ext: "bmp".into(),
                size: pixels.len() as u64,
            },
            source: Source::Bytes(pixels.clone().into()),
        };
        let expected = scale(&pixels, 1024, Some([245, 235, 793, 538]))?;
        let spec = "window,1,245,235,793,538";
        assert_eq!(render(&media, spec)?, expected);
        let dir = tempfile::tempdir()?;
        let pack = dir.path().join("area.rbt");
        tiles::build(&pack, &pixels)?;
        tiles::register(media.info.id, pack.clone());
        assert_eq!(render(&media, spec)?, expected);
        assert_eq!(
            render(&media, "window,4,232,204,879,573")?,
            tiles::crop(&pack, 4, [232, 204, 879, 573])?
        );
        fs::remove_file(pack)?;
        assert_eq!(render(&media, spec)?, expected);
        for bad in [
            "window,3,0,0,30,30",
            "window,4,3,0,100,100",
            "window,1,0,0,5000,100",
            "window,1,1024,0,100,100",
            "window,8",
            "window,2,0,0,0,1",
        ] {
            assert!(render(&media, bad).is_err());
        }
        Ok(())
    }

    #[test]
    fn repeated_image_cache_lookups_do_not_copy_source_bytes() -> Result<()> {
        let data = vec![74; 1024 * 1024];
        let media = Media {
            info: crate::media::Info {
                id: 923457,
                name: "cache.png".into(),
                ext: "png".into(),
                size: data.len() as u64,
            },
            source: Source::Bytes(data.clone().into()),
        };
        let mut first = Vec::new();
        let key = crate::proxy::image_cache_key(&media, &mut first)?;
        assert_eq!(key, cache_for(&data).unwrap().1);
        assert_eq!(first, data);
        let mut again = Vec::new();
        assert_eq!(crate::proxy::image_cache_key(&media, &mut again)?, key);
        assert!(again.is_empty());
        Ok(())
    }

    #[test]
    fn psd_preview_accepts_every_ladder_tier_including_4096() -> Result<()> {
        let mut data = b"8BPS\0\x01".to_vec();
        data.extend_from_slice(&[0; 6]);
        data.extend_from_slice(&[0, 3, 0, 0, 0, 1, 0, 0, 0, 2, 0, 8, 0, 3]);
        for block in [b"color".as_slice(), b"resources", b"layer data"] {
            data.extend_from_slice(&(block.len() as u32).to_be_bytes());
            data.extend_from_slice(block);
        }
        data.extend_from_slice(&[0, 1, 0, 3, 0, 2, 0, 3, 1, 250, 11, 255, 22, 1, 33, 44]);
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("probe.psd");
        fs::write(&path, &data)?;
        assert_eq!(dimensions(&path), Some([2, 1]));
        let media = Media {
            info: crate::media::Info {
                id: 1,
                name: "test.psd".into(),
                ext: "psd".into(),
                size: data.len() as u64,
            },
            source: Source::Bytes(data.into()),
        };
        for spec in ["160", "512", "1024", "2048", "4096"] {
            let bmp = render(&media, spec)?;
            assert_eq!(&bmp[..2], b"BM");
        }
        let whole = render(&media, "512,0,0,2,1")?;
        assert_eq!(&whole[HEADER..], &[33, 22, 250, 255, 44, 22, 11, 255]);
        let crop = render(&media, "512,1,0,1,1")?;
        assert_eq!(&crop[HEADER..], &[44, 22, 11, 255]);
        assert!(render(&media, "512,2,0,1,1").is_err());
        assert!(render(&media, "4095").is_err());
        Ok(())
    }
}
