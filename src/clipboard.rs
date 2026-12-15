// SPDX-License-Identifier: GPL-3.0-or-later
//! Clipboard history storage, shared by the tiny `suave-clipboard` program (which wl-paste
//! runs on every copy) and the shell's history panel.
//!
//! Each copy is one file in `$XDG_RUNTIME_DIR/suave-clipboard/`, which lives in memory and is
//! wiped when you log out. File names sort newest first and carry a content hash, so copying
//! the same thing again moves it to the top instead of adding it twice. Only the standard
//! library is used here, so storing a copy takes a millisecond or two.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Larger copies aren't remembered.
pub const MAX_TEXT_BYTES: usize = 1 << 20;
pub const MAX_IMAGE_BYTES: usize = 8 << 20;
/// Images take the most memory: keep only the newest few.
pub const MAX_IMAGES: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Text,
    Image(&'static str),
}

impl Kind {
    pub fn extension(self) -> &'static str {
        match self {
            Kind::Text => "txt",
            Kind::Image(mime) => mime.strip_prefix("image/").unwrap_or("img"),
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Kind::Text => "text/plain;charset=utf-8",
            Kind::Image(mime) => mime,
        }
    }

    fn from_extension(ext: &str) -> Option<Kind> {
        Some(match ext {
            "txt" => Kind::Text,
            "png" => Kind::Image("image/png"),
            "jpeg" => Kind::Image("image/jpeg"),
            "gif" => Kind::Image("image/gif"),
            "webp" => Kind::Image("image/webp"),
            _ => return None,
        })
    }
}

/// One remembered copy.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub kind: Kind,
    /// Seconds since 1970 when it was copied.
    pub time: u64,
}

pub fn history_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("suave-clipboard"),
        // Without a runtime dir (unusual), a private folder in /tmp.
        None => std::env::temp_dir().join(format!("suave-clipboard-{}", unsafe { libc::getuid() })),
    }
}

/// What the data is: an image by its first bytes, otherwise text if it's valid UTF-8 with
/// something besides whitespace in it. `None`: not worth remembering.
pub fn classify(data: &[u8]) -> Option<Kind> {
    let image = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if data.len() > 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    };
    match image {
        Some(mime) => (data.len() <= MAX_IMAGE_BYTES).then_some(Kind::Image(mime)),
        None => {
            let text = std::str::from_utf8(data).ok()?;
            (data.len() <= MAX_TEXT_BYTES && !text.trim().is_empty()).then_some(Kind::Text)
        }
    }
}

/// FNV-1a: stable across runs and versions (unlike std's hasher), which is all dedup needs.
pub fn hash(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100000001b3))
}

fn now_nanos() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

/// File name: `<nanoseconds>-<hash>.<ext>`; sorting by name sorts by time.
fn file_name(nanos: u128, hash: u64, kind: Kind) -> String {
    format!("{nanos:024}-{hash:016x}.{}", kind.extension())
}

fn parse_name(name: &str) -> Option<(u128, u64, Kind)> {
    let (stem, ext) = name.rsplit_once('.')?;
    let (nanos, hash) = stem.split_once('-')?;
    Some((nanos.parse().ok()?, u64::from_str_radix(hash, 16).ok()?, Kind::from_extension(ext)?))
}

/// All remembered copies, newest first.
pub fn entries(dir: &Path) -> Vec<Entry> {
    let mut list: Vec<(u128, Entry)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (nanos, _, kind) = parse_name(&name)?;
            Some((nanos, Entry { path: e.path(), kind, time: (nanos / 1_000_000_000) as u64 }))
        })
        .collect();
    list.sort_by_key(|e| std::cmp::Reverse(e.0));
    list.into_iter().map(|(_, e)| e).collect()
}

/// Remembers `data` (unless it isn't worth it), keeping at most `max_items` copies.
pub fn store(dir: &Path, data: &[u8], max_items: usize) -> io::Result<bool> {
    let Some(kind) = classify(data) else { return Ok(false) };
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let hash = hash(data);
    // The same copy again: drop the old one, so it moves to the top.
    for entry in fs::read_dir(dir)?.flatten() {
        if let Some(name) = entry.file_name().to_str()
            && parse_name(name).is_some_and(|(_, h, _)| h == hash)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    let name = file_name(now_nanos(), hash, kind);
    // Written under a temporary name and renamed, so a half-written file is never listed.
    let tmp = dir.join(format!(".{name}.tmp"));
    {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        file.write_all(data)?;
    }
    fs::rename(&tmp, dir.join(&name))?;
    prune(dir, max_items);
    Ok(true)
}

/// Deletes the oldest copies beyond `max_items`, and images beyond [`MAX_IMAGES`].
pub fn prune(dir: &Path, max_items: usize) {
    let mut images = 0;
    for (i, entry) in entries(dir).into_iter().enumerate() {
        let is_image = matches!(entry.kind, Kind::Image(_));
        images += usize::from(is_image);
        if i >= max_items.max(1) || (is_image && images > MAX_IMAGES) {
            let _ = fs::remove_file(&entry.path);
        }
    }
}

/// Forgets everything.
pub fn clear(dir: &Path) {
    let _ = fs::remove_dir_all(dir);
}

/// For `suave-clipboard store MAX`: reads one copy from stdin, as wl-paste --watch gives it.
pub fn store_from_stdin(max_items: usize) -> io::Result<bool> {
    // wl-paste tells us when there's nothing to store: "nil" (empty), "clear" (cleared), or
    // "sensitive" (a password manager marked the copy as secret).
    if let Ok(state) = std::env::var("CLIPBOARD_STATE")
        && state != "data"
    {
        io::copy(&mut io::stdin().lock(), &mut io::sink())?;
        return Ok(false);
    }
    let mut data = Vec::new();
    io::stdin().lock().take(MAX_IMAGE_BYTES as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MAX_IMAGE_BYTES {
        // Too big to remember; let the rest go.
        io::copy(&mut io::stdin().lock(), &mut io::sink())?;
        return Ok(false);
    }
    store(&history_dir(), &data, max_items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("suave-clip-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn classifies() {
        assert_eq!(classify(b"hello"), Some(Kind::Text));
        assert_eq!(classify(b"  \n\t "), None);
        assert_eq!(classify(&[0xff, 0xfe, 0x00]), None);
        assert_eq!(classify(b"\x89PNG\r\n\x1a\nrest"), Some(Kind::Image("image/png")));
        assert_eq!(classify(b"RIFF\0\0\0\0WEBPVP8 "), Some(Kind::Image("image/webp")));
        assert_eq!(parse_name(&file_name(42, 0xabc, Kind::Image("image/jpeg"))), Some((42, 0xabc, Kind::Image("image/jpeg"))));
    }

    #[test]
    fn stores_dedups_and_prunes() {
        let dir = temp_dir("store");
        assert!(store(&dir, b"one", 3).unwrap());
        assert!(store(&dir, b"two", 3).unwrap());
        assert!(!store(&dir, b"   ", 3).unwrap());
        // Copying "one" again moves it to the top instead of adding it twice.
        assert!(store(&dir, b"one", 3).unwrap());
        let list = entries(&dir);
        assert_eq!(list.len(), 2);
        assert_eq!(fs::read(&list[0].path).unwrap(), b"one");
        store(&dir, b"three", 3).unwrap();
        store(&dir, b"four", 3).unwrap();
        let list = entries(&dir);
        assert_eq!(list.iter().map(|e| fs::read_to_string(&e.path).unwrap()).collect::<Vec<_>>(), ["four", "three", "one"]);
        // Private: only the user can read it.
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&list[0].path).unwrap().permissions().mode() & 0o777, 0o600);
        clear(&dir);
        assert!(!dir.exists());
    }

    #[test]
    fn keeps_few_images() {
        let dir = temp_dir("images");
        for i in 0..MAX_IMAGES + 3 {
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            png.push(i as u8);
            store(&dir, &png, 100).unwrap();
        }
        store(&dir, b"text", 100).unwrap();
        let list = entries(&dir);
        assert_eq!(list.iter().filter(|e| matches!(e.kind, Kind::Image(_))).count(), MAX_IMAGES);
        assert_eq!(list[0].kind, Kind::Text);
        clear(&dir);
    }
}
