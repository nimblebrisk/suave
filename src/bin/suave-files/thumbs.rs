// SPDX-License-Identifier: GPL-3.0-or-later
//! Picture previews (thumbnails). They're made on one or two background threads, newest
//! request first (so what's on screen comes first while scrolling), and saved in the
//! shared freedesktop thumbnail cache (~/.cache/thumbnails), where other apps find them too
//! and from which the next visit loads them in a moment.
//!
//! JPEG photos are decoded at 1/2, 1/4 or 1/8 of their size directly (a big photo never
//! exists in memory at full size), PNGs with GTK's own decoder. Other picture types only
//! show previews that another app already left in the cache.

use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// Memory for previews kept ready (a 128 px one takes 64 KB, a 256 px one 256 KB).
const MEMORY_BUDGET: usize = 24 << 20;
/// Bigger files are not read for a preview.
const MAX_FILE: u64 = 64 << 20;
/// Pictures with more pixels than this (other than JPEG) are skipped: decoding them would
/// need hundreds of megabytes.
const MAX_PIXELS: u64 = 40_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Format {
    Jpeg,
    Png,
    /// Only previews already in the cache.
    CacheOnly,
}

fn format_for(content_type: &str) -> Option<Format> {
    match content_type {
        "image/jpeg" | "image/pjpeg" => Some(Format::Jpeg),
        "image/png" => Some(Format::Png),
        t if t.starts_with("image/") || t.starts_with("video/") || t == "application/pdf" => Some(Format::CacheOnly),
        _ => None,
    }
}

/// Size class of the freedesktop cache: 128 px ("normal") or 256 px ("large").
pub fn size_for(pixels: i32) -> u32 {
    if pixels > 128 { 256 } else { 128 }
}

type Key = (PathBuf, u64, u32);

struct Job {
    id: u64,
    path: PathBuf,
    uri: String,
    mtime: u64,
    size: u32,
    format: Format,
    wanted: Arc<AtomicBool>,
}

/// Premultiplied RGBA pixels.
struct Pixels {
    data: Vec<u8>,
    width: usize,
    height: usize,
}

enum Outcome {
    Made(glib::Bytes, usize, usize),
    Failed,
    Skipped,
}

#[derive(Default)]
struct Queue {
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
}

type Callback = Box<dyn FnOnce(&gdk::Texture)>;

struct Waiting {
    id: u64,
    wanted: Arc<AtomicBool>,
    callbacks: Vec<(u64, Callback)>,
}

pub struct Thumbs {
    queue: Arc<Queue>,
    next_id: Cell<u64>,
    waiting: RefCell<HashMap<Key, Waiting>>,
    by_id: RefCell<HashMap<u64, Key>>,
    memory: RefCell<(HashMap<Key, gdk::Texture>, VecDeque<Key>)>,
    failed: RefCell<HashSet<Key>>,
    cache_root: PathBuf,
}

/// Keeps a preview request alive; dropping it (when the row scrolls away) withdraws it.
pub struct Ticket {
    thumbs: Weak<Thumbs>,
    key: Key,
    callback: u64,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Some(thumbs) = self.thumbs.upgrade() {
            thumbs.withdraw(&self.key, self.callback);
        }
    }
}

impl Thumbs {
    pub fn new() -> Rc<Self> {
        let queue = Arc::new(Queue::default());
        let (tx, rx) = async_channel::unbounded::<(u64, Outcome)>();
        // Old machines get one thread, so previews never take all of the processor.
        let threads = if std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) >= 4 { 2 } else { 1 };
        for i in 0..threads {
            let queue = queue.clone();
            let tx = tx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("thumbnails-{i}"))
                .stack_size(512 << 10)
                .spawn(move || worker(&queue, &tx));
        }
        let this = Rc::new(Self {
            queue,
            next_id: Cell::new(1),
            waiting: RefCell::default(),
            by_id: RefCell::default(),
            memory: RefCell::default(),
            failed: RefCell::default(),
            cache_root: cache_root(),
        });
        let weak = Rc::downgrade(&this);
        glib::spawn_future_local(async move {
            while let Ok((id, outcome)) = rx.recv().await {
                let Some(this) = weak.upgrade() else { break };
                this.finished(id, outcome);
            }
        });
        this
    }

    /// Asks for a preview of `file` at `pixels` size. Calls `done` right away if one is in
    /// memory (and returns `None`), otherwise later, as long as the ticket is kept.
    pub fn request(
        self: &Rc<Self>,
        file: &gtk::gio::File,
        content_type: &str,
        mtime: u64,
        pixels: i32,
        done: impl FnOnce(&gdk::Texture) + 'static,
    ) -> Option<Ticket> {
        let format = format_for(content_type)?;
        let path = file.path()?;
        if path.starts_with(&self.cache_root) {
            return None;
        }
        let size = size_for(pixels);
        let key = (path, mtime, size);
        if let Some(texture) = self.memory_get(&key) {
            done(&texture);
            return None;
        }
        if self.failed.borrow().contains(&key) {
            return None;
        }
        let callback = self.next_id.get();
        self.next_id.set(callback + 1);
        let mut waiting = self.waiting.borrow_mut();
        if let Some(w) = waiting.get_mut(&key) {
            w.callbacks.push((callback, Box::new(done)));
        } else {
            let id = callback;
            let wanted = Arc::new(AtomicBool::new(true));
            let job = Job {
                id,
                path: key.0.clone(),
                uri: file.uri().to_string(),
                mtime,
                size,
                format,
                wanted: wanted.clone(),
            };
            waiting.insert(key.clone(), Waiting { id, wanted, callbacks: vec![(callback, Box::new(done))] });
            self.by_id.borrow_mut().insert(id, key.clone());
            self.queue.jobs.lock().unwrap().push_back(job);
            self.queue.ready.notify_one();
        }
        Some(Ticket { thumbs: Rc::downgrade(self), key, callback })
    }

    fn withdraw(&self, key: &Key, callback: u64) {
        let mut waiting = self.waiting.borrow_mut();
        let Some(w) = waiting.get_mut(key) else { return };
        w.callbacks.retain(|(id, _)| *id != callback);
        if w.callbacks.is_empty() {
            // Not needed any more: the worker skips it if it hasn't started yet.
            w.wanted.store(false, Ordering::Relaxed);
            let id = w.id;
            waiting.remove(key);
            self.by_id.borrow_mut().remove(&id);
        }
    }

    fn finished(&self, id: u64, outcome: Outcome) {
        let Some(key) = self.by_id.borrow_mut().remove(&id) else { return };
        let Some(waiting) = self.waiting.borrow_mut().remove(&key) else { return };
        match outcome {
            Outcome::Made(bytes, w, h) => {
                let texture: gdk::Texture =
                    gdk::MemoryTexture::new(w as i32, h as i32, gdk::MemoryFormat::R8g8b8a8Premultiplied, &bytes, w * 4).upcast();
                self.memory_put(key, texture.clone());
                for (_, callback) in waiting.callbacks {
                    callback(&texture);
                }
            }
            Outcome::Failed => {
                self.failed.borrow_mut().insert(key);
            }
            Outcome::Skipped => {}
        }
    }

    fn memory_get(&self, key: &Key) -> Option<gdk::Texture> {
        let mut memory = self.memory.borrow_mut();
        let texture = memory.0.get(key)?.clone();
        // Most recently used goes to the back.
        if let Some(i) = memory.1.iter().position(|k| k == key) {
            let k = memory.1.remove(i).unwrap();
            memory.1.push_back(k);
        }
        Some(texture)
    }

    fn memory_put(&self, key: Key, texture: gdk::Texture) {
        let mut memory = self.memory.borrow_mut();
        if memory.0.insert(key.clone(), texture).is_none() {
            memory.1.push_back(key);
        }
        let bytes = |t: &gdk::Texture| t.width().max(0) as usize * t.height().max(0) as usize * 4;
        let mut total: usize = memory.0.values().map(bytes).sum();
        // Keep the newest one even if it alone is over budget.
        while total > MEMORY_BUDGET && memory.1.len() > 1 {
            if let Some(old) = memory.1.pop_front()
                && let Some(t) = memory.0.remove(&old)
            {
                total -= bytes(&t);
            }
        }
    }

    /// Forgets previews of a changed or deleted file.
    pub fn forget(&self, path: &Path) {
        let mut memory = self.memory.borrow_mut();
        memory.0.retain(|k, _| k.0 != path);
        memory.1.retain(|k| k.0 != path);
        self.failed.borrow_mut().retain(|k| k.0 != path);
    }
}

fn cache_root() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(".cache"))
        .join("thumbnails")
}

fn worker(queue: &Queue, tx: &async_channel::Sender<(u64, Outcome)>) {
    let root = cache_root();
    loop {
        let job = {
            let mut jobs = queue.jobs.lock().unwrap();
            loop {
                // Newest first: that's what is on screen now.
                if let Some(job) = jobs.pop_back() {
                    break job;
                }
                jobs = queue.ready.wait(jobs).unwrap();
            }
        };
        let outcome = if job.wanted.load(Ordering::Relaxed) {
            match make(&root, &job) {
                Some(p) => Outcome::Made(glib::Bytes::from_owned(p.data), p.width, p.height),
                None => Outcome::Failed,
            }
        } else {
            Outcome::Skipped
        };
        if tx.send_blocking((job.id, outcome)).is_err() {
            return;
        }
        if queue.jobs.lock().unwrap().is_empty() {
            // Decoding needed big temporary buffers; give that memory back while idle.
            #[cfg(target_env = "gnu")]
            // SAFETY: malloc_trim only releases free heap memory.
            unsafe {
                libc::malloc_trim(0);
            }
        }
    }
}

fn make(root: &Path, job: &Job) -> Option<Pixels> {
    let dir = root.join(if job.size > 128 { "large" } else { "normal" });
    let name = format!("{}.png", glib::compute_checksum_for_string(glib::ChecksumType::Md5, &job.uri)?);
    let cached = dir.join(&name);
    if let Some(p) = read_cached(&cached, job.mtime) {
        return Some(p);
    }
    let size = job.size as usize;
    let (pixels, original) = match job.format {
        Format::Jpeg => jpeg(&job.path, size)?,
        Format::Png => png(&job.path, size)?,
        Format::CacheOnly => return None,
    };
    // Pictures as small as a preview aren't worth saving again.
    if original.0 > size || original.1 > size {
        write_cached(&dir, &name, &pixels, &job.uri, job.mtime, original);
    }
    Some(pixels)
}

fn read_limited(path: &Path, max: u64) -> Option<Vec<u8>> {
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
fn decode_texture(data: Vec<u8>) -> Option<Pixels> {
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

fn read_cached(path: &Path, mtime: u64) -> Option<Pixels> {
    let data = read_limited(path, 4 << 20)?;
    // A preview of an older version of the file doesn't count.
    if png_text(&data, "Thumb::MTime")?.trim().parse::<u64>().ok()? != mtime {
        return None;
    }
    decode_texture(data)
}

fn png(path: &Path, size: usize) -> Option<(Pixels, (usize, usize))> {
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

fn jpeg(path: &Path, size: usize) -> Option<(Pixels, (usize, usize))> {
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
    Some((orient(pixels, orientation), original))
}

/// Shrinks to fit a `size` × `size` square, keeping the shape.
fn fit(p: Pixels, size: usize) -> Pixels {
    if p.width <= size && p.height <= size {
        return p;
    }
    let (data, width, height) = suave::util::shrink_rgba(&p.data, p.width, p.height, p.width * 4, size, size);
    Pixels { data, width, height }
}

/// The EXIF orientation tag (1 = upright), from TIFF-structured EXIF data.
fn exif_orientation(t: &[u8]) -> u16 {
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
fn orient(p: Pixels, orientation: u16) -> Pixels {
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

fn write_cached(dir: &Path, name: &str, p: &Pixels, uri: &str, mtime: u64, original: (usize, usize)) {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let texture = gdk::MemoryTexture::new(
        p.width as i32,
        p.height as i32,
        gdk::MemoryFormat::R8g8b8a8Premultiplied,
        &glib::Bytes::from(&p.data[..]),
        p.width * 4,
    );
    let png = texture.save_to_png_bytes();
    let mtime = mtime.to_string();
    let (w, h) = (original.0.to_string(), original.1.to_string());
    let Some(png) = png_with_text(
        &png,
        &[
            ("Thumb::URI", uri),
            ("Thumb::MTime", &mtime),
            ("Thumb::Image::Width", &w),
            ("Thumb::Image::Height", &h),
            ("Software", "Suave Files"),
        ],
    ) else {
        return;
    };
    if std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).is_err() {
        return;
    }
    // Written under a temporary name and renamed, so no app ever reads half a file.
    let tmp = dir.join(format!(".{name}.suave-{}", std::process::id()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, &png));
    if written.is_err() || std::fs::rename(&tmp, dir.join(name)).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The value of a PNG `tEXt` entry.
fn png_text(data: &[u8], key: &str) -> Option<String> {
    let mut at = 8;
    if data.get(..8)? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    while at + 8 <= data.len() {
        let len = u32::from_be_bytes(data[at..at + 4].try_into().ok()?) as usize;
        let kind = &data[at + 4..at + 8];
        let body = data.get(at + 8..at + 8 + len)?;
        match kind {
            b"tEXt" => {
                if let Some(nul) = body.iter().position(|&b| b == 0)
                    && &body[..nul] == key.as_bytes()
                {
                    return Some(String::from_utf8_lossy(&body[nul + 1..]).into_owned());
                }
            }
            b"IDAT" | b"IEND" => return None,
            _ => {}
        }
        at += 12 + len;
    }
    None
}

/// Adds `tEXt` entries to a PNG, right after its header (where readers look first).
fn png_with_text(data: &[u8], entries: &[(&str, &str)]) -> Option<Vec<u8>> {
    if data.get(..8)? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let ihdr_len = u32::from_be_bytes(data.get(8..12)?.try_into().ok()?) as usize;
    let after_ihdr = 8 + 12 + ihdr_len;
    if data.get(12..16)? != b"IHDR" || after_ihdr > data.len() {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() + 512);
    out.extend_from_slice(&data[..after_ihdr]);
    for (key, value) in entries {
        let mut chunk = Vec::with_capacity(4 + key.len() + 1 + value.len());
        chunk.extend_from_slice(b"tEXt");
        chunk.extend_from_slice(key.as_bytes());
        chunk.push(0);
        chunk.extend_from_slice(value.as_bytes());
        out.extend_from_slice(&((chunk.len() - 4) as u32).to_be_bytes());
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&crc32(&chunk).to_be_bytes());
    }
    out.extend_from_slice(&data[after_ihdr..]);
    Some(out)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_reference() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn png_text_round_trip() {
        // Smallest valid PNG: 1×1 gray.
        let png: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0,
            0x3A, 0x7E, 0x9B, 0x55, 0, 0, 0, 10, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0x60, 0, 0, 0, 2, 0, 1, 0xE5, 0x27, 0xDE,
            0xFC, 0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
        ];
        let out = png_with_text(png, &[("Thumb::MTime", "1234"), ("Thumb::URI", "file:///a%20b.png")]).unwrap();
        assert_eq!(png_text(&out, "Thumb::MTime").as_deref(), Some("1234"));
        assert_eq!(png_text(&out, "Thumb::URI").as_deref(), Some("file:///a%20b.png"));
        assert_eq!(png_text(&out, "Missing"), None);
        assert_eq!(png_text(png, "Thumb::MTime"), None);
    }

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
