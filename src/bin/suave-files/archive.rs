// SPDX-License-Identifier: GPL-3.0-or-later
//! Compressing and extracting with `bsdtar` (part of libarchive, which pacman itself needs,
//! so it's always there). Extraction goes into a scratch folder first, so an archive can
//! never overwrite what's already there.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::ops::unique_path;

const ENDINGS: &[&str] = &[
    ".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tgz", ".txz", ".tbz2", ".tar", ".zip", ".7z", ".rar", ".iso", ".cpio", ".jar",
];

/// The archive's name without its ending, or `None` if it isn't an archive we open.
pub fn stem(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    ENDINGS.iter().find(|e| lower.ends_with(*e) && lower.len() > e.len()).map(|e| &name[..name.len() - e.len()])
}

/// Arguments that pack `names` (in `folder`) into `dest`; the ending of `dest` picks the format.
pub fn compress_args(folder: &Path, names: &[OsString], dest: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["bsdtar".into(), "-a".into(), "-cf".into(), dest.into(), "-C".into(), folder.into()];
    for name in names {
        // "./" keeps names starting with "-" or "@" from being read as instructions.
        let mut safe = OsString::from("./");
        safe.push(name);
        args.push(safe);
    }
    args
}

pub fn extract_args(archive: &Path, into: &Path) -> Vec<OsString> {
    // bsdtar refuses absolute paths and ".." inside archives unless told otherwise.
    vec!["bsdtar".into(), "-xf".into(), archive.into(), "-C".into(), into.into()]
}

/// A new, empty folder next to the archive to unpack into.
pub fn scratch(folder: &Path) -> std::io::Result<PathBuf> {
    let dir = unique_path(folder, ".extracting");
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

/// Moves what was unpacked into place: a single item as it is, several inside a folder
/// named after the archive. Returns where it ended up.
pub fn settle(scratch: &Path, folder: &Path, stem: &str) -> std::io::Result<PathBuf> {
    let entries: Vec<PathBuf> = std::fs::read_dir(scratch)?.map(|e| e.map(|e| e.path())).collect::<Result<_, _>>()?;
    match entries.as_slice() {
        [only] => {
            let name = only.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let dest = free_path(folder, &name);
            std::fs::rename(only, &dest)?;
            std::fs::remove_dir(scratch)?;
            Ok(dest)
        }
        _ => {
            let dest = free_path(folder, stem);
            std::fs::rename(scratch, &dest)?;
            Ok(dest)
        }
    }
}

/// `name` in `folder`, numbered if it's taken.
pub fn free_path(folder: &Path, name: &str) -> PathBuf {
    let path = folder.join(name);
    if path.symlink_metadata().is_ok() { unique_path(folder, name) } else { path }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_names() {
        assert_eq!(stem("photos.tar.gz"), Some("photos"));
        assert_eq!(stem("Photos.ZIP"), Some("Photos"));
        assert_eq!(stem("notes.txt"), None);
        assert_eq!(stem(".zip"), None);
    }

    #[test]
    fn round_trip() {
        let base = std::env::temp_dir().join(format!("suave-archive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("stuff")).unwrap();
        std::fs::write(base.join("stuff/a.txt"), "a").unwrap();
        std::fs::write(base.join("-b"), "b").unwrap();
        let zip = base.join("both.zip");
        let run = |args: Vec<OsString>| assert!(std::process::Command::new(&args[0]).args(&args[1..]).status().unwrap().success());
        run(compress_args(&base, &["stuff".into(), "-b".into()], &zip));
        let tmp = scratch(&base).unwrap();
        run(extract_args(&zip, &tmp));
        // Two items: a folder named after the archive, and nothing overwritten.
        let out = settle(&tmp, &base, "both").unwrap();
        assert_eq!(out, base.join("both"));
        assert_eq!(std::fs::read_to_string(out.join("stuff/a.txt")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(out.join("-b")).unwrap(), "b");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
