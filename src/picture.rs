// SPDX-License-Identifier: GPL-3.0-or-later
//! Reading pictures, shared by Files' previews and Suave Photos: large JPEGs are decoded
//! straight to a smaller size (far quicker than decoding all of it), and photos are turned
//! upright the way the camera says.

use gtk::{gdk, glib};
use gtk::prelude::*;
use std::io::Read;
use std::path::Path;

/// Bigger files are not read for a preview.
pub const MAX_FILE: u64 = 64 << 20;
/// need hundreds of megabytes.
pub const MAX_PIXELS: u64 = 40_000_000;

/// Premultiplied RGBA pixels.
pub struct Pixels {
    pub data: Vec<u8>,
    pub width: usize,
    pub height: usize,
}

pub fn read_limited(path: &Path, max: u64) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > max {
        return None;
    }
    let mut data = Vec::with_capacity(len as usize);
    file.take(max).read_to_end(&mut data).ok()?;
    Some(data)
}

/// Decodes a PNG (or anything GTK reads) into premultiplied RGBA.
pub fn decode_texture(data: Vec<u8>) -> Option<Pixels> {
    let texture = gdk::Texture::from_bytes(&glib::Bytes::from_owned(data)).ok()?;
    let (w, h) = (texture.width() as usize, texture.height() as usize);
    if w == 0 || h == 0 {
        return None;
    }
    let mut downloader = gdk::TextureDownloader::new(&texture);
    downloader.set_format(gdk::MemoryFormat::R8g8b8a8Premultiplied);
    let (bytes, stride) = downloader.download_bytes();
    let mut data = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        data.extend_from_slice(&bytes[row * stride..row * stride + w * 4]);
    }
    Some(Pixels { data, width: w, height: h })
}

pub fn png(path: &Path, size: usize) -> Option<(Pixels, (usize, usize))> {
    let data = read_limited(path, MAX_FILE)?;
    // The header says how big the picture is: skip giant ones before decoding.
    if data.len() < 24 || &data[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(data[16..20].try_into().ok()?) as u64;
    let h = u32::from_be_bytes(data[20..24].try_into().ok()?) as u64;
    if w * h > MAX_PIXELS {
        return None;
    }
    let full = decode_texture(data)?;
    let original = (full.width, full.height);
    Some((fit(full, size), original))
}

pub fn jpeg(path: &Path, size: usize) -> Option<(Pixels, (usize, usize))> {
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_FILE {
        return None;
    }
    let mut decoder = jpeg_decoder::Decoder::new(std::io::BufReader::new(file));
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    let original = (info.width as usize, info.height as usize);
    // Decode at the smallest of 1/8, 1/4, 1/2 or full size that still covers the preview.
    let (w, h) = decoder.scale(size as u16, size as u16).ok()?;
    let (w, h) = (w as usize, h as usize);
    let orientation = decoder.exif_data().map(exif_orientation).unwrap_or(1);
    let raw = decoder.decode().ok()?;
    let mut data = Vec::with_capacity(w * h * 4);
    match info.pixel_format {
        jpeg_decoder::PixelFormat::L8 => raw.iter().take(w * h).for_each(|&g| data.extend([g, g, g, 255])),
        jpeg_decoder::PixelFormat::L16 => raw.as_chunks::<2>().0.iter().take(w * h).for_each(|g| data.extend([g[0], g[0], g[0], 255])),
        jpeg_decoder::PixelFormat::RGB24 => raw.as_chunks::<3>().0.iter().take(w * h).for_each(|p| data.extend([p[0], p[1], p[2], 255])),
        jpeg_decoder::PixelFormat::CMYK32 => raw.as_chunks::<4>().0.iter().take(w * h).for_each(|p| {
            // Photoshop stores CMYK inverted, which is what nearly every CMYK JPEG is.
            let k = u16::from(p[3]);
            let c = |v: u8| (u16::from(v) * k / 255) as u8;
            data.extend([c(p[0]), c(p[1]), c(p[2]), 255]);
        }),
    }
    if data.len() != w * h * 4 {
        return None;
    }
    let pixels = fit(Pixels { data, width: w, height: h }, size);
    // Turned on its side, its width and height trade places.
    let original = if orientation >= 5 { (original.1, original.0) } else { original };
    Some((orient(pixels, orientation), original))
}

/// Shrinks to fit a `size` × `size` square, keeping the shape.
pub fn fit(p: Pixels, size: usize) -> Pixels {
    if p.width <= size && p.height <= size {
        return p;
    }
    let (data, width, height) = crate::util::shrink_rgba(&p.data, p.width, p.height, p.width * 4, size, size);
    Pixels { data, width, height }
}

/// The EXIF orientation tag (1 = upright), from TIFF-structured EXIF data.
pub fn exif_orientation(t: &[u8]) -> u16 {
    let le = match t.get(0..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return 1,
    };
    let u16_at = |o: usize| t.get(o..o + 2).map(|b| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
    let u32_at = |o: usize| {
        t.get(o..o + 4)
            .map(|b| if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) })
    };
    let Some(ifd) = u32_at(4).map(|v| v as usize) else { return 1 };
    let Some(count) = u16_at(ifd) else { return 1 };
    for i in 0..count as usize {
        let entry = ifd + 2 + i * 12;
        if u16_at(entry) == Some(0x0112) {
            return u16_at(entry + 8).filter(|o| (1..=8).contains(o)).unwrap_or(1);
        }
    }
    1
}

/// Turns a picture upright according to its EXIF orientation.
pub fn orient(p: Pixels, orientation: u16) -> Pixels {
    if !(2..=8).contains(&orientation) {
        return p;
    }
    let (w, h) = (p.width, p.height);
    let swap = orientation >= 5;
    let (dw, dh) = if swap { (h, w) } else { (w, h) };
    let mut data = vec![0u8; dw * dh * 4];
    for y in 0..dh {
        for x in 0..dw {
            let (sx, sy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            let s = (sy * w + sx) * 4;
            let d = (y * dw + x) * 4;
            data[d..d + 4].copy_from_slice(&p.data[s..s + 4]);
        }
    }
    Pixels { data, width: dw, height: dh }
}

/// Loads any picture GTK can read, shrunk to fit `max` × `max`. Also returns its real size.
pub fn load(path: &Path, max: usize) -> Option<(Pixels, (usize, usize))> {
    let mut header = [0u8; 3];
    std::fs::File::open(path).ok()?.read_exact(&mut header).ok()?;
    if header == [0xff, 0xd8, 0xff] {
        return jpeg(path, max);
    }
    let data = read_limited(path, MAX_FILE)?;
    let full = decode_texture(data)?;
    let original = (full.width, full.height);
    Some((fit(full, max), original))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_exif_orientation() {
        // Big-endian TIFF with one IFD entry: orientation = 6.
        let t: &[u8] = &[b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0];
        assert_eq!(exif_orientation(t), 6);
        assert_eq!(exif_orientation(b"junk"), 1);
    }

    #[test]
    fn rotates_upright() {
        // 2×1: red, blue. Orientation 6 (turn clockwise) → 1×2: red on top, blue below.
        let p = Pixels { data: vec![255, 0, 0, 255, 0, 0, 255, 255], width: 2, height: 1 };
        let r = orient(p, 6);
        assert_eq!((r.width, r.height), (1, 2));
        assert_eq!(r.data, vec![255, 0, 0, 255, 0, 0, 255, 255]);
        // Orientation 8 (turn counter-clockwise) → blue on top.
        let p = Pixels { data: vec![255, 0, 0, 255, 0, 0, 255, 255], width: 2, height: 1 };
        let r = orient(p, 8);
        assert_eq!(r.data, vec![0, 0, 255, 255, 255, 0, 0, 255]);
    }
}
