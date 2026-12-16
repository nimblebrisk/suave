// SPDX-License-Identifier: GPL-3.0-or-later
//! Recently used files: the list GTK apps (and most others) keep in
//! `~/.local/share/recently-used.xbel`.

use gtk::prelude::*;
use gtk::gio;
use std::os::unix::fs::MetadataExt;

use crate::item;
use crate::search::Hit;

const LIMIT: usize = 60;

/// Files that still exist, newest first.
pub fn list() -> Vec<gio::FileInfo> {
    let mut entries: Vec<(i64, std::path::PathBuf)> = gtk::RecentManager::default()
        .items()
        .iter()
        .filter_map(|i| Some((i.modified().to_unix(), gio::File::for_uri(&i.uri()).path()?)))
        .collect();
    entries.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
    entries
        .into_iter()
        .filter_map(|(_, path)| {
            let meta = std::fs::metadata(&path).ok()?;
            (!meta.is_dir()).then(|| {
                item::info_for_hit(&Hit {
                    is_dir: false,
                    is_symlink: path.is_symlink(),
                    size: meta.len(),
                    mtime: meta.mtime(),
                    path,
                })
            })
        })
        .take(LIMIT)
        .collect()
}

/// Remembers that a file was opened.
pub fn add(file: &gio::File) {
    let manager = gtk::RecentManager::default();
    manager.add_item(&file.uri());
}
