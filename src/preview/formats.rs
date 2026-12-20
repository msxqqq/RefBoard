//! Still previews live separately from the original attachment. In particular,
//! a PSD can have gigabytes of layers before its much smaller merged image.
use super::{HEADER, bitmap, scale};
use crate::{
    IMAGES, MOVIES, Result,
    media::{Media, Source, ffmpeg},
};
use std::{
    io::{BufReader, Read, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

const SIDE: usize = 4096;
const PIXELS: usize = 128 * 1024 * 1024;

// Bound memory and concurrent processes independently of the fast JPEG/PNG path.
static BUSY: Mutex<usize> = Mutex::new(0);
static AVAILABLE: Condvar = Condvar::new();
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        *BUSY.lock().unwrap() -= 1;
        AVAILABLE.notify_one();
    }
}
pub fn still(m: &Media) -> Result<(&'static str, Vec<u8>)> {
    let ext = m.info.ext.as_str();
    if m.info.size == 0 || !(IMAGES.contains(&ext) || MOVIES.contains(&ext)) {
        return Err("不支持预览".into());
    }
    let mut busy = AVAILABLE
        .wait_while(BUSY.lock().unwrap(), |n| *n >= 2)
        .unwrap();
    *busy += 1;
    drop(busy);
    let _slot = Slot;
    let native = match ext {
        "psd" => psd(m),
        "tga" => tga(m),
        "tiff" | "tif" | "heic" | "heif" | "dng" if m.info.size <= 128 * 1024 * 1024 => {
            let mut data = Vec::with_capacity(m.info.size as usize);
            m.copy(0, m.info.size, &mut data)?;
            scale(&data, SIDE as u32, None)
        }
        _ => Err("需要外部解码器".into()),
    };
    if let Ok(bmp) = native {
        return Ok(("image/bmp", bmp));
    }
    Ok(("image/png", first_frame(m)?))
}

/// Small PSD previews for the normal preview pyramid. Decoding a PSD's merged
/// composite is expensive, so it shares `still`'s semaphore and reads the same
/// source while producing a much smaller bitmap for overview/loading states.
pub fn psd_preview(m: &Media, side: usize, region: Option<[u32; 4]>) -> Result<Vec<u8>> {
    let mut busy = AVAILABLE
        .wait_while(BUSY.lock().unwrap(), |n| *n >= 2)
        .unwrap();
    *busy += 1;
    drop(busy);
    let _slot = Slot;
    psd_region(m, side, region)
}

fn first_frame(m: &Media) -> Result<Vec<u8>> {
    frame_png(m, None)
}

/// Extract an original-resolution PNG at `seconds`. Video exports use this
/// while visible players are running their low-resolution proxy.
pub fn frame_at(m: &Media, seconds: f64) -> Result<Vec<u8>> {
    if !MOVIES.contains(&m.info.ext.as_str()) {
        return Err("仅视频支持按时间取帧".into());
    }
    if !seconds.is_finite() || seconds < 0.0 {
        return Err("无效的时间点".into());
    }
    frame_png(m, Some(seconds))
}

fn frame_png(m: &Media, at: Option<f64>) -> Result<Vec<u8>> {
    // Use a seekable source for containers with a trailing index. Do not
    // transcode entire movies, even when WebView has no matching decoder.
    let mut temp;
    let path = match &m.source {
        Source::File(path, 0) => path.as_path(),
        _ => {
            temp = tempfile::Builder::new()
                .suffix(&format!(".{}", m.info.ext))
                .tempfile()?;
            m.copy(0, m.info.size, &mut temp)?;
            temp.flush()?;
            temp.path()
        }
    };
    let output = tempfile::Builder::new().suffix(".png").tempfile()?;
    let mut command = Command::new(ffmpeg());
    command
        .creation_flags(0x08000000)
        .args([
            "-y",
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-threads",
            "2",
            "-max_pixels",
            "134217728",
            "-i",
        ])
        .arg(path);
    if let Some(seconds) = at {
        command.args(["-ss", &format!("{seconds:.3}")]);
    }
    command
        .args([
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-an",
            "-sn",
            "-vf",
            "scale=w='min(4096,iw)':h='min(4096,ih)':force_original_aspect_ratio=decrease",
            "-threads",
            "2",
            "-c:v",
            "png",
            "-pix_fmt",
            "rgba",
            "-f",
            "image2",
            "-update",
            "1",
        ])
        .arg(output.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command.spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() || output.as_file().metadata()?.len() > 72 * 1024 * 1024 {
                return Err("无法读取媒体首帧".into());
            }
            let bytes = std::fs::read(output.path())?;
            if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Err("缺少预览图".into());
            }
            return Ok(bytes);
        }
        if start.elapsed() > Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("预览解码超时".into());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

// Buffer only a window of the file. The same code works with imported files,
// embedded board assets and read-only PureRef blobs.
struct Reader<'a>(&'a Media, u64);
impl Read for Reader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let len = (buf.len() as u64).min(self.0.info.size.saturating_sub(self.1));
        if len == 0 {
            return Ok(0);
        }
        self.0
            .copy(self.1, len, &mut buf[..len as usize])
            .map_err(std::io::Error::other)?;
        self.1 += len;
        Ok(len as usize)
    }
}
fn bytes<const N: usize>(input: &mut impl Read) -> Result<[u8; N]> {
    let mut data = [0; N];
    input.read_exact(&mut data)?;
    Ok(data)
}
fn dimensions(w: usize, h: usize) -> Result<(usize, usize)> {
    dimensions_at(w, h, SIDE)
}
fn dimensions_at(w: usize, h: usize, side_limit: usize) -> Result<(usize, usize)> {
    if w == 0 || h == 0 || w.max(h) > 65535 || w * h > PIXELS {
        return Err("图像尺寸超出预览范围".into());
    }
    let side = w.max(h);
    let resize = |n: usize| ((n * side.min(side_limit) + side / 2) / side).max(1);
    Ok((resize(w), resize(h)))
}

fn tga(m: &Media) -> Result<Vec<u8>> {
    let mut input = BufReader::with_capacity(256 * 1024, Reader(m, 0));
    let header = bytes::<18>(&mut input)?;
    let w = u16::from_le_bytes([header[12], header[13]]) as usize;
    let h = u16::from_le_bytes([header[14], header[15]]) as usize;
    let (ow, oh) = dimensions(w, h)?;
    let (kind, bits, flags) = (header[2], header[16], header[17]);
    if header[1] != 0
        || flags & 0xc0 != 0
        || !matches!((kind, bits), (2 | 10, 16 | 24 | 32) | (3 | 11, 8 | 16))
    {
        return Err("不支持的 TGA 编码".into());
    }
    input.read_exact(&mut [0; 255][..header[0] as usize])?;
    let mut bmp = bitmap(ow as u32, oh as u32);
    let mut pixel = [0, 0, 0, 255];
    let mut remain = 0;
    let mut repeat = false;
    for y in 0..h {
        let dy = y * oh / h;
        let dest_y = if flags & 32 != 0 { dy } else { oh - 1 - dy };
        for x in 0..w {
            let first = remain == 0;
            if first {
                let packet = if kind >= 8 {
                    bytes::<1>(&mut input)?[0]
                } else {
                    0
                };
                remain = 1 + (packet & 127) as usize;
                repeat = packet & 128 != 0;
            }
            if first || !repeat {
                input.read_exact(&mut pixel[..bits as usize / 8])?;
                if bits == 16 && matches!(kind, 2 | 10) {
                    let word = u16::from_le_bytes([pixel[0], pixel[1]]);
                    let expand = |n: u16| ((n & 31) * 255 / 31) as u8;
                    pixel = [
                        expand(word),
                        expand(word >> 5),
                        expand(word >> 10),
                        if flags & 15 == 0 || word & 0x8000 != 0 {
                            255
                        } else {
                            0
                        },
                    ];
                } else if bits <= 16 {
                    pixel = [
                        pixel[0],
                        pixel[0],
                        pixel[0],
                        if bits == 16 { pixel[1] } else { 255 },
                    ];
                } else if bits == 32 && flags & 15 == 0 {
                    pixel[3] = 255;
                }
            }
            remain -= 1;
            let dx = x * ow / w;
            let dest_x = if flags & 16 != 0 { ow - 1 - dx } else { dx };
            let offset = HEADER + 4 * (dest_y * ow + dest_x);
            bmp[offset..offset + 4].copy_from_slice(&pixel);
        }
    }
    if remain != 0 {
        return Err("TGA 数据包越界".into());
    }
    // Texture exporters sometimes mark the spare 16-bit attribute as alpha
    // but write zeros everywhere. Keep the RGB reference visible in that case.
    if matches!(kind, 2 | 10)
        && matches!(bits, 16 | 32)
        && bmp[HEADER..].chunks_exact(4).all(|p| p[3] == 0)
    {
        for pixel in bmp[HEADER..].chunks_exact_mut(4) {
            pixel[3] = 255;
        }
    }
    Ok(bmp)
}

// Photoshop PackBits packets cannot cross scanlines.
fn unpack(mut encoded: &[u8], mut row: &mut [u8]) -> Result<()> {
    while !row.is_empty() {
        let tag = bytes::<1>(&mut encoded)?[0];
        if tag == 128 {
            continue;
        }
        let n = if tag < 128 {
            tag as usize + 1
        } else {
            257 - tag as usize
        };
        let (packet, rest) = row.split_at_mut_checked(n).ok_or("PSD 行数据越界")?;
        if tag < 128 {
            encoded.read_exact(packet)?;
        } else {
            packet.fill(bytes::<1>(&mut encoded)?[0]);
        }
        row = rest;
    }
    Ok(())
}
fn psd(m: &Media) -> Result<Vec<u8>> {
    psd_at(m, SIDE)
}
fn psd_at(m: &Media, side_limit: usize) -> Result<Vec<u8>> {
    psd_region(m, side_limit, None)
}
fn psd_region(m: &Media, side_limit: usize, region: Option<[u32; 4]>) -> Result<Vec<u8>> {
    let mut cursor = Reader(m, 0);
    let head = bytes::<26>(&mut cursor)?;
    if &head[..6] != b"8BPS\0\x01" {
        return Err("不是 PSD 文件".into());
    }
    let channels = u16::from_be_bytes(head[12..14].try_into()?) as usize;
    let h = u32::from_be_bytes(head[14..18].try_into()?) as usize;
    let w = u32::from_be_bytes(head[18..22].try_into()?) as usize;
    let depth = u16::from_be_bytes(head[22..24].try_into()?);
    let mode = u16::from_be_bytes(head[24..26].try_into()?);
    let colors = match mode {
        1 => 1,
        3 => 3,
        _ => return Err("不支持的 PSD 颜色模式".into()),
    };
    if w == 0 || h == 0 || w.max(h) > 65535 {
        return Err("图像尺寸超出预览范围".into());
    }
    let (sx, sy, sw, sh) = if let Some([x, y, rw, rh]) = region {
        let (x, y, rw, rh) = (x as usize, y as usize, rw as usize, rh as usize);
        if rw == 0 || rh == 0 || x >= w || y >= h || rw > w - x || rh > h - y {
            return Err("PSD 预览区域越界".into());
        }
        (x, y, rw, rh)
    } else {
        (0, 0, w, h)
    };
    let side = sw.max(sh);
    let limit = side.min(side_limit);
    let ow = ((sw * limit + side / 2) / side).max(1);
    let oh = ((sh * limit + side / 2) / side).max(1);
    if !(colors..=56).contains(&channels) || !matches!(depth, 8 | 16) {
        return Err("不支持的 PSD 通道".into());
    }
    // Skip color data, resources and layer pixels. A negative layer count
    // designates the merged transparency channel, unlike saved selections.
    let mut alpha = false;
    for section in 0..3 {
        let length = u32::from_be_bytes(bytes(&mut cursor)?) as u64;
        let end = cursor.1 + length;
        if end > m.info.size {
            return Err("PSD 区块不完整".into());
        }
        if section == 2 && channels > colors && length >= 6 {
            let layer_size = u32::from_be_bytes(bytes(&mut cursor)?);
            alpha = layer_size >= 2 && i16::from_be_bytes(bytes(&mut cursor)?) < 0;
        }
        cursor.1 = end;
    }
    let compression = u16::from_be_bytes(bytes(&mut cursor)?);
    if compression > 3 || (compression == 3 && depth != 8) {
        return Err("不支持的 PSD 压缩".into());
    }
    let data_start = cursor.1;
    let total_channels = colors + usize::from(alpha);
    let mut bmp = bitmap(ow as u32, oh as u32);
    let step = depth as usize / 8;
    let mut row = vec![0; w * step];
    let stride = w * step;
    match compression {
        0 => {
            let stride = stride as u64;
            for channel in 0..total_channels {
                let channel_start = data_start + channel as u64 * h as u64 * stride;
                for rel_y in 0..sh {
                    let dy = rel_y * oh / sh;
                    if rel_y > 0 && (rel_y - 1) * oh / sh == dy {
                        continue;
                    }
                    let mut reader = Reader(m, channel_start + (sy + rel_y) as u64 * stride);
                    reader.read_exact(&mut row)?;
                    psd_row(
                        &mut bmp, &row, channel, colors, ow, oh, sw, sh, sx, rel_y, step,
                    );
                }
            }
        }
        1 => {
            let count = h * total_channels;
            let mut lengths = vec![0u8; 2 * h * channels];
            Reader(m, data_start).read_exact(&mut lengths)?;
            let mut offsets = vec![0u64; count + 1];
            for i in 0..count {
                offsets[i + 1] =
                    offsets[i] + u16::from_be_bytes(lengths[2 * i..2 * i + 2].try_into()?) as u64;
            }
            let payload_start = data_start + lengths.len() as u64;
            let mut packed = vec![];
            for channel in 0..total_channels {
                for rel_y in 0..sh {
                    let dy = rel_y * oh / sh;
                    if rel_y > 0 && (rel_y - 1) * oh / sh == dy {
                        continue;
                    }
                    let idx = channel * h + sy + rel_y;
                    let len = (offsets[idx + 1] - offsets[idx]) as usize;
                    packed.resize(len, 0);
                    Reader(m, payload_start + offsets[idx]).read_exact(&mut packed)?;
                    unpack(&packed, &mut row)?;
                    psd_row(
                        &mut bmp, &row, channel, colors, ow, oh, sw, sh, sx, rel_y, step,
                    );
                }
            }
        }
        _ => {
            let input = BufReader::with_capacity(256 * 1024, Reader(m, data_start));
            let mut stream = flate2::read::ZlibDecoder::new(input);
            for channel in 0..total_channels {
                for y in 0..h {
                    stream.read_exact(&mut row)?;
                    if compression == 3 {
                        for x in 1..row.len() {
                            row[x] = row[x].wrapping_add(row[x - 1]);
                        }
                    }
                    if y >= sy && y < sy + sh {
                        psd_row(
                            &mut bmp,
                            &row,
                            channel,
                            colors,
                            ow,
                            oh,
                            sw,
                            sh,
                            sx,
                            y - sy,
                            step,
                        );
                    }
                }
            }
        }
    }
    Ok(bmp)
}

fn psd_row(
    bmp: &mut [u8],
    row: &[u8],
    channel: usize,
    colors: usize,
    ow: usize,
    oh: usize,
    sw: usize,
    sh: usize,
    sx: usize,
    rel_y: usize,
    step: usize,
) {
    let dy = rel_y * oh / sh;
    if rel_y > 0 && (rel_y - 1) * oh / sh == dy {
        return;
    }
    let start = HEADER + dy * ow * 4;
    for (x, pixel) in bmp[start..start + 4 * ow].chunks_exact_mut(4).enumerate() {
        let v = row[(sx + x * sw / ow) * step];
        if channel == 0 {
            pixel[3] = 255;
        }
        if channel == colors {
            // Photoshop's merged RGB is composited over white.
            pixel[3] = v;
            if v > 0 && v < 255 {
                for c in &mut pixel[..3] {
                    *c = ((u16::from(c.saturating_sub(255 - v)) * 255) / u16::from(v)) as u8;
                }
            }
        } else if colors == 1 {
            pixel[..3].fill(v);
        } else {
            pixel[2 - channel] = v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Info;
    fn asset(ext: &str, data: Vec<u8>) -> Media {
        Media {
            info: Info {
                id: 1,
                name: format!("测试.{ext}"),
                ext: ext.to_owned(),
                size: data.len() as u64,
            },
            source: Source::Bytes(data.into()),
        }
    }
    #[test]
    fn targa_origin_and_rle_alpha() -> Result<()> {
        let mut data = vec![0; 18];
        data[2] = 10;
        data[12..].copy_from_slice(&[2, 0, 2, 0, 32, 8]);
        // Bottom row repeats red, top row has translucent blue and green.
        data.extend_from_slice(&[129, 0, 0, 255, 255, 1, 255, 0, 0, 70, 0, 255, 0, 255]);
        let m = asset("tga", data);
        assert_eq!(m.ui_info()["still"], true);
        assert_eq!(
            &tga(&m)?[HEADER..],
            &[
                255, 0, 0, 70, 0, 255, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255
            ]
        );
        Ok(())
    }
    #[test]
    fn targa_16bit_unused_attribute() -> Result<()> {
        let mut data = vec![0; 18];
        data[2] = 2;
        data[12..].copy_from_slice(&[2, 0, 1, 0, 16, 1]);
        data.extend_from_slice(&[0, 124, 31, 0]);
        assert_eq!(
            &tga(&asset("tga", data))?[HEADER..],
            &[0, 0, 255, 255, 255, 0, 0, 255]
        );
        Ok(())
    }
    #[test]
    fn psd_skips_layers_and_decodes_merged_rows() -> Result<()> {
        let mut data = b"8BPS\0\x01".to_vec();
        data.extend_from_slice(&[0; 6]);
        data.extend_from_slice(&[0, 3, 0, 0, 0, 1, 0, 0, 0, 2, 0, 8, 0, 3]);
        for block in [b"color".as_slice(), b"resources", b"layer data"] {
            data.extend_from_slice(&(block.len() as u32).to_be_bytes());
            data.extend_from_slice(block);
        }
        data.extend_from_slice(&[0, 1, 0, 3, 0, 2, 0, 3, 1, 250, 11, 255, 22, 1, 33, 44]);
        let m = asset("psd", data.clone());
        assert_eq!(m.ui_info()["still"], true);
        assert_eq!(&psd(&m)?[HEADER..], &[33, 22, 250, 255, 44, 22, 11, 255]);
        data.pop();
        assert!(psd(&asset("psd", data)).is_err());
        assert!(unpack(&[254, 0], &mut [0; 2]).is_err());
        Ok(())
    }
}
