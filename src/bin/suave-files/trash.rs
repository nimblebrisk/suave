// SPDX-License-Identifier: GPL-3.0-or-later
//! The Trash, read straight from disk as the freedesktop spec lays it out (no GVfs needed):
//! `~/.local/share/Trash` for the home drive, and `.Trash-UID` (or `.Trash/UID`) at the top of
//! other drives such as USB sticks. Each trashed item sits in `files/`, and a matching
//! `info/NAME.trashinfo` remembers where it came from and when.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A trash folder: where it is (with `files/` and `info/` inside) and the top of the drive it
/// belongs to (relative "Path=" entries are relative to that).
#[derive(Clone, Debug)]
pub struct TrashDir {
    pub root: PathBuf,
    pub top: PathBuf,
}

impl TrashDir {
    pub fn files(&self) -> PathBuf {
        self.root.join("files")
    }

    pub fn info(&self) -> PathBuf {
        self.root.join("info")
    }
}

/// One trashed item.
#[derive(Clone, Debug)]
pub struct Item {
    /// Where it is now, in the trash's `files/`.
    pub path: PathBuf,
    pub info: PathBuf,
    pub original: PathBuf,
}

pub fn home_trash() -> TrashDir {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| gtk::glib::home_dir().join(".local/share"));
    TrashDir { root: data.join("Trash"), top: PathBuf::from("/") }
}

/// The home trash and the trash folders of other mounted drives that have one.
pub fn dirs() -> Vec<TrashDir> {
    let mut dirs = vec![home_trash()];
    // SAFETY: getuid can't fail.
    let uid = unsafe { libc::getuid() };
    for top in mount_points() {
        for root in [top.join(".Trash").join(uid.to_string()), top.join(format!(".Trash-{uid}"))] {
            if root.join("files").is_dir() {
                dirs.push(TrashDir { root, top: top.clone() });
            }
        }
    }
    dirs
}

/// Mount points of drives that can have their own trash (USB sticks, extra disks).
fn mount_points() -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string("/proc/self/mountinfo") else { return Vec::new() };
    let mut out = Vec::new();
    for line in text.lines() {
        // Field 5 is the mount point (with spaces etc. as octal escapes).
        let Some(point) = line.split(' ').nth(4) else { continue };
        let point = PathBuf::from(OsString::from_vec(unescape_octal(point)));
        let under = |p: &str| point.starts_with(p) && point != Path::new(p);
        if under("/run/media") || under("/media") || under("/mnt") {
            out.push(point);
        }
    }
    out.sort();
    out.dedup();
    out
}

fn unescape_octal(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// Decodes `%XX` escapes (trashinfo paths are URL-escaped).
fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// Reads a `.trashinfo` file: the original location and the deletion date.
pub fn read_info(info: &Path, top: &Path) -> Option<(PathBuf, String)> {
    let text = std::fs::read_to_string(info).ok()?;
    let mut path = None;
    let mut date = String::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("Path=") {
            let p = PathBuf::from(OsString::from_vec(percent_decode(v.trim())));
            path = Some(if p.is_absolute() { p } else { top.join(p) });
        } else if let Some(v) = line.strip_prefix("DeletionDate=") {
            date = v.trim().to_string();
        }
    }
    Some((path?, date))
}

/// The trash folder a trashed file (directly inside some `files/`) belongs to.
pub fn dir_of(path: &Path) -> Option<TrashDir> {
    let files = path.parent()?;
    if files.file_name()? != "files" {
        return None;
    }
    dirs().into_iter().find(|d| d.files() == files)
}

/// Original location and deletion date of a trashed file.
pub fn info_for(path: &Path, dir: &TrashDir) -> Option<(PathBuf, String)> {
    let mut name = path.file_name()?.to_os_string();
    name.push(".trashinfo");
    read_info(&dir.info().join(name), &dir.top)
}

/// Whether every trash folder is empty.
pub fn is_empty() -> bool {
    dirs().iter().all(|d| std::fs::read_dir(d.files()).map(|mut r| r.next().is_none()).unwrap_or(true))
}

/// Finds the trash entries of files just trashed from `originals` (for Undo): GIO doesn't
/// say what name a file got in the trash, so look for fresh info files pointing back.
pub fn find_trashed(originals: &[PathBuf], since: SystemTime) -> Vec<Item> {
    let since = since.checked_sub(std::time::Duration::from_secs(2)).unwrap_or(since);
    let mut found = Vec::new();
    for dir in dirs() {
        let Ok(entries) = std::fs::read_dir(dir.info()) else { continue };
        for entry in entries.flatten() {
            let info = entry.path();
            if info.extension().is_none_or(|e| e != "trashinfo") {
                continue;
            }
            if entry.metadata().and_then(|m| m.modified()).is_ok_and(|m| m < since) {
                continue;
            }
            let Some((original, _)) = read_info(&info, &dir.top) else { continue };
            if !originals.contains(&original) {
                continue;
            }
            let Some(stem) = info.file_stem() else { continue };
            let path = dir.files().join(stem);
            if path.symlink_metadata().is_ok() {
                found.push(Item { path, info: info.clone(), original });
            }
        }
    }
    found
}

/// Moves a trashed file back where it came from (or next to it, if the name is taken now).
/// Returns where it ended up.
pub fn restore(item: &Item) -> Result<PathBuf, String> {
    let parent = item.original.parent().ok_or("invalid location")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't recreate {}: {e}", parent.display()))?;
    let mut target = item.original.clone();
    if target.symlink_metadata().is_ok() {
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        target = crate::ops::unique_path(parent, &name);
    }
    std::fs::rename(&item.path, &target).map_err(|e| format!("Couldn't restore {}: {e}", item.original.display()))?;
    let _ = std::fs::remove_file(&item.info);
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_paths() {
        assert_eq!(percent_decode("/home/a/My%20File%25.txt"), b"/home/a/My File%.txt");
        assert_eq!(unescape_octal(r"/run/media/u/MY\040DISK"), b"/run/media/u/MY DISK");
    }

    #[test]
    fn reads_trashinfo() {
        let dir = std::env::temp_dir().join(format!("suave-trash-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let info = dir.join("a.trashinfo");
        std::fs::write(&info, "[Trash Info]\nPath=/home/u/a%20b.txt\nDeletionDate=2026-12-16T10:00:00\n").unwrap();
        let (p, d) = read_info(&info, Path::new("/")).unwrap();
        assert_eq!(p, PathBuf::from("/home/u/a b.txt"));
        assert_eq!(d, "2026-12-16T10:00:00");
        // Relative paths are relative to the drive's top.
        std::fs::write(&info, "[Trash Info]\nPath=docs/x\nDeletionDate=2026-12-16T10:00:00\n").unwrap();
        assert_eq!(read_info(&info, Path::new("/run/media/u/USB")).unwrap().0, PathBuf::from("/run/media/u/USB/docs/x"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
