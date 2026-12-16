// SPDX-License-Identifier: GPL-3.0-or-later
//! What the views show for each file: name, icon, size and date, read from the `FileInfo`s
//! that `GtkDirectoryList` loads, plus sorting and the hidden-file filter.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::prefs::SortBy;

/// Everything the views need, and nothing that makes listing a folder slower: the content
/// type is guessed from the name only (no reading of files), the icon is picked from it here.
pub const ATTRIBUTES: &str = "standard::name,standard::display-name,standard::type,standard::is-hidden,standard::is-backup,\
standard::is-symlink,standard::size,standard::fast-content-type,time::modified,unix::mode";

pub fn file_of(info: &gio::FileInfo) -> Option<gio::File> {
    info.attribute_object("standard::file").and_then(|o| o.downcast::<gio::File>().ok())
}

pub fn is_dir(info: &gio::FileInfo) -> bool {
    info.file_type() == gio::FileType::Directory
}

pub fn content_type(info: &gio::FileInfo) -> String {
    if is_dir(info) {
        return "inode/directory".into();
    }
    info.attribute_string("standard::fast-content-type")
        .or_else(|| info.content_type())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "application/octet-stream".into())
}

pub fn mtime(info: &gio::FileInfo) -> u64 {
    info.attribute_uint64("time::modified")
}

pub fn hidden(info: &gio::FileInfo) -> bool {
    info.is_hidden() || info.is_backup()
}

/// Builds a `FileInfo` for a search result, with the same attributes a folder listing has.
pub fn info_for_hit(hit: &crate::search::Hit) -> gio::FileInfo {
    let info = gio::FileInfo::new();
    let name = hit.path.file_name().unwrap_or_default();
    info.set_name(name);
    info.set_display_name(&name.to_string_lossy());
    info.set_file_type(if hit.is_dir { gio::FileType::Directory } else { gio::FileType::Regular });
    info.set_is_symlink(hit.is_symlink);
    info.set_size(hit.size as i64);
    info.set_attribute_uint64("time::modified", hit.mtime.max(0) as u64);
    let name = name.to_string_lossy();
    if !hit.is_dir {
        let (guess, _) = gio::content_type_guess(Some(&*name), None);
        info.set_attribute_string("standard::fast-content-type", &guess);
    }
    info.set_is_hidden(name.starts_with('.'));
    info.set_attribute_boolean("standard::is-backup", false);
    info.set_attribute_object("standard::file", &gio::File::for_path(&hit.path));
    info
}

thread_local! {
    static ICONS: RefCell<HashMap<String, gio::Icon>> = RefCell::default();
    static SPECIAL: RefCell<Option<HashMap<PathBuf, &'static str>>> = const { RefCell::new(None) };
}

/// The XDG folders (Documents, Pictures, …) and their own folder icons.
pub fn special_folder_icon(path: &Path) -> Option<&'static str> {
    SPECIAL.with(|cell| {
        let mut cell = cell.borrow_mut();
        let map = cell.get_or_insert_with(|| {
            let mut map = HashMap::new();
            let home = glib::home_dir();
            map.insert(home.clone(), "user-home");
            for (dir, icon) in [
                (glib::UserDirectory::Desktop, "user-desktop"),
                (glib::UserDirectory::Documents, "folder-documents"),
                (glib::UserDirectory::Downloads, "folder-download"),
                (glib::UserDirectory::Music, "folder-music"),
                (glib::UserDirectory::Pictures, "folder-pictures"),
                (glib::UserDirectory::PublicShare, "folder-publicshare"),
                (glib::UserDirectory::Templates, "folder-templates"),
                (glib::UserDirectory::Videos, "folder-videos"),
            ] {
                if let Some(p) = glib::user_special_dir(dir).filter(|p| *p != home) {
                    map.insert(p, icon);
                }
            }
            map
        });
        map.get(path).copied()
    })
}

/// The icon for a file, from its type (cached per type: listing a folder of photos looks
/// the icon up once).
pub fn icon(info: &gio::FileInfo) -> gio::Icon {
    if is_dir(info) {
        let special = file_of(info).and_then(|f| f.path()).and_then(|p| special_folder_icon(&p));
        return gio::ThemedIcon::with_default_fallbacks(special.unwrap_or("folder")).upcast();
    }
    let ct = content_type(info);
    ICONS.with(|icons| {
        icons
            .borrow_mut()
            .entry(ct.clone())
            .or_insert_with(|| {
                let icon = gio::content_type_get_icon(&ct);
                // Executables and unknown files: a plain document rather than nothing.
                if let Some(themed) = icon.downcast_ref::<gio::ThemedIcon>() {
                    themed.append_name("text-x-generic");
                }
                icon
            })
            .clone()
    })
}

pub fn size_text(info: &gio::FileInfo) -> String {
    if is_dir(info) { String::new() } else { glib::format_size(info.size().max(0) as u64).to_string() }
}

/// "14:32" today, "Dec 3" this year, "Dec 3, 2023" before.
pub fn date_text(secs: u64) -> String {
    if secs == 0 {
        return String::new();
    }
    let Ok(when) = glib::DateTime::from_unix_local(secs as i64) else { return String::new() };
    let Ok(now) = glib::DateTime::now_local() else { return String::new() };
    let format = if when.year() == now.year() && when.day_of_year() == now.day_of_year() {
        "%H:%M"
    } else if when.year() == now.year() {
        "%b %-d"
    } else {
        "%b %-d, %Y"
    };
    when.format(format).map(|s| s.to_string()).unwrap_or_default()
}

/// Full date and time, for tooltips and Properties.
pub fn full_date(secs: u64) -> String {
    glib::DateTime::from_unix_local(secs as i64)
        .ok()
        .and_then(|d| d.format("%A, %B %-d, %Y at %H:%M").ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

const KEY: &str = "suave-name-key";

/// The name's sort key, worked out once per item: "file2" comes before "file10".
fn name_key(info: &gio::FileInfo) -> &glib::FilenameCollationKey {
    // SAFETY: only this function stores data under KEY, always as a FilenameCollationKey;
    // the reference lives no longer than `info`, which owns the data.
    unsafe {
        if let Some(key) = info.data::<glib::FilenameCollationKey>(KEY) {
            return key.as_ref();
        }
        // Lowercased first so "alpha" and "Zeta" sort together in any locale.
        info.set_data(KEY, glib::FilenameCollationKey::from(info.display_name().to_lowercase().as_str()));
        info.data::<glib::FilenameCollationKey>(KEY).unwrap().as_ref()
    }
}

/// Folders first, then by the chosen column; equal ones by name.
pub fn compare(a: &gio::FileInfo, b: &gio::FileInfo, by: SortBy, reversed: bool) -> Ordering {
    let folders = is_dir(b).cmp(&is_dir(a));
    if folders != Ordering::Equal {
        return folders;
    }
    let by_name = || name_key(a).cmp(name_key(b));
    let primary = match by {
        SortBy::Name => by_name(),
        SortBy::Size => a.size().cmp(&b.size()),
        SortBy::Modified => mtime(a).cmp(&mtime(b)),
        SortBy::Type => content_type(a).cmp(&content_type(b)),
    };
    let primary = if reversed { primary.reverse() } else { primary };
    primary.then_with(by_name)
}

pub fn sorter(by: SortBy, reversed: bool) -> gtk::CustomSorter {
    gtk::CustomSorter::new(move |a, b| {
        let (Some(a), Some(b)) = (a.downcast_ref::<gio::FileInfo>(), b.downcast_ref::<gio::FileInfo>()) else {
            return gtk::Ordering::Equal;
        };
        compare(a, b, by, reversed).into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str, dir: bool, size: i64) -> gio::FileInfo {
        let i = gio::FileInfo::new();
        i.set_name(name);
        i.set_display_name(name);
        i.set_file_type(if dir { gio::FileType::Directory } else { gio::FileType::Regular });
        i.set_size(size);
        i
    }

    #[test]
    fn sorts_folders_first_and_numbers_naturally() {
        let mut items = [info("file10.txt", false, 5), info("Zeta", true, 0), info("file2.txt", false, 9), info("alpha", true, 0)];
        items.sort_by(|a, b| compare(a, b, SortBy::Name, false));
        let names: Vec<_> = items.iter().map(|i| i.display_name().to_string()).collect();
        assert_eq!(names, ["alpha", "Zeta", "file2.txt", "file10.txt"]);
        items.sort_by(|a, b| compare(a, b, SortBy::Size, true));
        let names: Vec<_> = items.iter().map(|i| i.display_name().to_string()).collect();
        assert_eq!(names, ["alpha", "Zeta", "file2.txt", "file10.txt"]);
        items.sort_by(|a, b| compare(a, b, SortBy::Name, true));
        let names: Vec<_> = items.iter().map(|i| i.display_name().to_string()).collect();
        assert_eq!(names, ["Zeta", "alpha", "file10.txt", "file2.txt"]);
    }
}
