// SPDX-License-Identifier: GPL-3.0-or-later
//! Small helpers shared by the UI modules.

use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// Coalesces rapid updates (e.g. slider drags) so the action runs at most once per `delay`.
/// The latest value always wins.
pub struct Throttle<T: 'static> {
    pending: Rc<RefCell<Option<T>>>,
    scheduled: Rc<Cell<bool>>,
    delay: Duration,
    action: Rc<dyn Fn(T)>,
}

impl<T: 'static> Throttle<T> {
    pub fn new(delay_ms: u64, action: impl Fn(T) + 'static) -> Self {
        Self {
            pending: Rc::default(),
            scheduled: Rc::default(),
            delay: Duration::from_millis(delay_ms),
            action: Rc::new(action),
        }
    }

    pub fn push(&self, value: T) {
        *self.pending.borrow_mut() = Some(value);
        if self.scheduled.replace(true) {
            return;
        }
        let pending = self.pending.clone();
        let scheduled = self.scheduled.clone();
        let action = self.action.clone();
        glib::timeout_add_local_once(self.delay, move || {
            scheduled.set(false);
            if let Some(v) = pending.borrow_mut().take() {
                action(v);
            }
        });
    }
}

/// Removes every child of a `gtk::Box`.
pub fn clear_box(b: &gtk::Box) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}

/// An icon-only button with the given CSS classes.
pub fn icon_button(icon: &str, classes: &[&str]) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    for c in classes {
        button.add_css_class(c);
    }
    button
}

/// Builds an image from a notification/app icon string, which may be an icon name,
/// an absolute path or a `file://` URI.
pub fn image_from_icon_str(icon: &str, size: i32) -> Option<gtk::Image> {
    let icon = icon.trim();
    if icon.is_empty() {
        return None;
    }
    let path = icon.strip_prefix("file://").unwrap_or(icon);
    let image = if path.starts_with('/') {
        // Pictures sent as icons can be big (even whole screenshots): keep a small copy
        // instead of the full-size one. Larger files than this aren't worth reading.
        let data = std::fs::metadata(path).ok().filter(|m| m.is_file() && m.len() <= 8 << 20).and_then(|_| std::fs::read(path).ok())?;
        let texture = small_texture(&glib::Bytes::from_owned(data), size * 2, size * 2)?;
        gtk::Image::from_paintable(Some(&texture))
    } else {
        gtk::Image::from_icon_name(icon)
    };
    image.set_pixel_size(size);
    Some(image)
}

/// Decodes a picture and shrinks it to fit `max_width` × `max_height` (keeping its shape).
/// PNG, JPEG and TIFF use GTK's own small decoders; going through gdk-pixbuf instead loads
/// its image-loading framework, which keeps a few megabytes for good. The full-size picture
/// only exists while this runs. Safe to call on any thread (do: big pictures take a moment).
pub fn small_texture(data: &glib::Bytes, max_width: i32, max_height: i32) -> Option<gtk::gdk::Texture> {
    use gtk::gdk;
    let texture = gdk::Texture::from_bytes(data).ok()?;
    let (w, h) = (texture.width(), texture.height());
    if w <= 0 || h <= 0 {
        return None;
    }
    if w <= max_width && h <= max_height {
        return Some(texture);
    }
    let mut downloader = gdk::TextureDownloader::new(&texture);
    downloader.set_format(gdk::MemoryFormat::R8g8b8a8Premultiplied);
    let (pixels, stride) = downloader.download_bytes();
    drop(texture);
    let (small, sw, sh) = shrink_rgba(&pixels, w as usize, h as usize, stride, max_width.max(1) as usize, max_height.max(1) as usize);
    drop(pixels);
    let small = gdk::MemoryTexture::new(sw as i32, sh as i32, gdk::MemoryFormat::R8g8b8a8Premultiplied, &glib::Bytes::from_owned(small), sw * 4);
    // The full-size picture took megabytes; the C library keeps freed memory for reuse
    // unless asked to give it back.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0);
    }
    Some(small.upcast())
}

/// Box-filter downscale of RGBA pixels to fit inside `max_w` × `max_h`: each new pixel is the
/// average of the block of old pixels it covers, which keeps photos smooth.
pub fn shrink_rgba(src: &[u8], w: usize, h: usize, stride: usize, max_w: usize, max_h: usize) -> (Vec<u8>, usize, usize) {
    let scale = (w as f64 / max_w as f64).max(h as f64 / max_h as f64).max(1.0);
    let (nw, nh) = (((w as f64 / scale).round() as usize).max(1), ((h as f64 / scale).round() as usize).max(1));
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..nh {
        let (y0, y1) = (y * h / nh, ((y + 1) * h / nh).max(y * h / nh + 1));
        for x in 0..nw {
            let (x0, x1) = (x * w / nw, ((x + 1) * w / nw).max(x * w / nw + 1));
            let mut sum = [0u32; 4];
            for yy in y0..y1 {
                for px in src[yy * stride + x0 * 4..yy * stride + x1 * 4].as_chunks::<4>().0 {
                    for (s, p) in sum.iter_mut().zip(px) {
                        *s += u32::from(*p);
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let o = (y * nw + x) * 4;
            for (d, s) in out[o..o + 4].iter_mut().zip(sum) {
                *d = ((s + n / 2) / n) as u8;
            }
        }
    }
    (out, nw, nh)
}

#[cfg(test)]
mod tests {
    #[test]
    fn shrinks_by_averaging() {
        // 4×2 picture: left half white, right half black → 2×1: one white, one black pixel.
        let mut src = Vec::new();
        for _ in 0..2 {
            src.extend([255u8; 8]);
            src.extend([0u8, 0, 0, 255, 0, 0, 0, 255]);
        }
        let (out, w, h) = super::shrink_rgba(&src, 4, 2, 16, 2, 2);
        assert_eq!((w, h), (2, 1));
        assert_eq!(out, [255, 255, 255, 255, 0, 0, 0, 255]);
        // Keeps the shape: 300×100 into 64×64 → 64×21.
        let big = vec![128u8; 300 * 100 * 4];
        let (_, w, h) = super::shrink_rgba(&big, 300, 100, 1200, 64, 64);
        assert_eq!((w, h), (64, 21));
    }
}
