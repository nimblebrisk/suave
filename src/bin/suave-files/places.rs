// SPDX-License-Identifier: GPL-3.0-or-later
//! The sidebar's places: the home folder and its standard folders, bookmarks (shared with
//! GTK's file chooser through `~/.config/gtk-3.0/bookmarks`), the Trash and drives.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// Home and the standard folders that exist, with their sidebar icons.
pub fn standard() -> Vec<(String, &'static str, gio::File)> {
    let home = glib::home_dir();
    let mut out = vec![("Home".to_string(), "user-home-symbolic", gio::File::for_path(&home))];
    for (dir, icon) in [
        (glib::UserDirectory::Desktop, "user-desktop-symbolic"),
        (glib::UserDirectory::Documents, "folder-documents-symbolic"),
        (glib::UserDirectory::Downloads, "folder-download-symbolic"),
        (glib::UserDirectory::Music, "folder-music-symbolic"),
        (glib::UserDirectory::Pictures, "folder-pictures-symbolic"),
        (glib::UserDirectory::Videos, "folder-videos-symbolic"),
    ] {
        if let Some(path) = glib::user_special_dir(dir).filter(|p| *p != home && p.is_dir()) {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            out.push((name, icon, gio::File::for_path(path)));
        }
    }
    out
}

#[derive(Clone)]
pub struct Bookmark {
    pub file: gio::File,
    pub label: Option<String>,
}

impl Bookmark {
    pub fn name(&self) -> String {
        if let Some(l) = &self.label {
            return l.clone();
        }
        self.file.basename().map(|n| n.to_string_lossy().into_owned()).filter(|n| n != "/").unwrap_or_else(|| self.file.parse_name().to_string())
    }
}

pub struct Bookmarks {
    list: RefCell<Vec<Bookmark>>,
    listeners: RefCell<Vec<Box<dyn Fn()>>>,
    _monitor: Option<gio::FileMonitor>,
}

fn bookmarks_path() -> PathBuf {
    suave::config::config_home().join("gtk-3.0").join("bookmarks")
}

fn read() -> Vec<Bookmark> {
    let Ok(text) = std::fs::read_to_string(bookmarks_path()) else { return Vec::new() };
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            let (uri, label) = match line.split_once(' ') {
                Some((u, l)) => (u, Some(l.trim().to_string()).filter(|l| !l.is_empty())),
                None => (line, None),
            };
            Some(Bookmark { file: gio::File::for_uri(uri), label })
        })
        .collect()
}

impl Bookmarks {
    pub fn new() -> Rc<Self> {
        let monitor = gio::File::for_path(bookmarks_path()).monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE).ok();
        let this = Rc::new(Self { list: RefCell::new(read()), listeners: RefCell::default(), _monitor: monitor.clone() });
        if let Some(monitor) = monitor {
            let weak = Rc::downgrade(&this);
            // Other apps (and our other windows) edit the same file.
            monitor.connect_changed(move |_, _, _, event| {
                if matches!(event, gio::FileMonitorEvent::ChangesDoneHint | gio::FileMonitorEvent::Deleted | gio::FileMonitorEvent::Created | gio::FileMonitorEvent::Renamed)
                    && let Some(this) = weak.upgrade()
                {
                    this.reload();
                }
            });
        }
        this
    }

    fn reload(&self) {
        let fresh = read();
        let same = {
            let list = self.list.borrow();
            list.len() == fresh.len() && list.iter().zip(&fresh).all(|(a, b)| a.file.equal(&b.file) && a.label == b.label)
        };
        if !same {
            self.list.replace(fresh);
            for f in self.listeners.borrow().iter() {
                f();
            }
        }
    }

    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    pub fn list(&self) -> Vec<Bookmark> {
        self.list.borrow().clone()
    }

    pub fn contains(&self, file: &gio::File) -> bool {
        self.list.borrow().iter().any(|b| b.file.equal(file))
    }

    pub fn add(&self, file: &gio::File) {
        if self.contains(file) {
            return;
        }
        self.list.borrow_mut().push(Bookmark { file: file.clone(), label: None });
        self.write();
    }

    pub fn remove(&self, file: &gio::File) {
        self.list.borrow_mut().retain(|b| !b.file.equal(file));
        self.write();
    }

    fn write(&self) {
        let text: String = self
            .list
            .borrow()
            .iter()
            .map(|b| match &b.label {
                Some(l) => format!("{} {l}\n", b.file.uri()),
                None => format!("{}\n", b.file.uri()),
            })
            .collect();
        let path = bookmarks_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("suave-tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
        // The file monitor reports it shortly; tell our windows now.
        for f in self.listeners.borrow().iter() {
            f();
        }
    }
}
