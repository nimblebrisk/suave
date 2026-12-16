// SPDX-License-Identifier: GPL-3.0-or-later
//! Default Apps: which app opens web links, folders, pictures, music and so on. Choices are
//! saved in `mimeapps.list`, the standard file every desktop app reads.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;

use suave::config::{Config, config_home};

use crate::widgets::{self, Group};
use crate::{App, Page};

/// A kind of file: its title, the type that decides what's shown, and the types set with it.
struct Kind {
    title: &'static str,
    main: &'static str,
    also: &'static [&'static str],
}

const INTERNET: &[Kind] = &[
    Kind { title: "Web browser", main: "x-scheme-handler/https", also: &["x-scheme-handler/http", "text/html", "application/xhtml+xml"] },
    Kind { title: "Email", main: "x-scheme-handler/mailto", also: &[] },
];

const FILES: &[Kind] = &[
    Kind { title: "File manager", main: "inode/directory", also: &[] },
    Kind {
        title: "Pictures",
        main: "image/png",
        also: &["image/jpeg", "image/gif", "image/webp", "image/bmp", "image/tiff", "image/svg+xml", "image/avif", "image/heif"],
    },
    Kind {
        title: "Text files",
        main: "text/plain",
        also: &["text/markdown", "application/x-shellscript", "application/toml", "application/json", "text/x-log"],
    },
    Kind { title: "PDF documents", main: "application/pdf", also: &[] },
    Kind {
        title: "Videos",
        main: "video/mp4",
        also: &["video/x-matroska", "video/webm", "video/quicktime", "video/x-msvideo", "video/mpeg", "video/ogg"],
    },
    Kind {
        title: "Music",
        main: "audio/mpeg",
        also: &["audio/flac", "audio/ogg", "audio/mp4", "audio/x-wav", "audio/aac", "audio/x-opus+ogg"],
    },
    Kind {
        title: "Archives",
        main: "application/zip",
        also: &["application/x-tar", "application/x-compressed-tar", "application/x-xz-compressed-tar", "application/x-7z-compressed"],
    },
];

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Defaults.title());
    let internet = Group::new(&page, "Internet", None);
    for kind in INTERNET {
        row(app, &internet, kind);
    }
    let files = Group::new(&page, "Files", None);
    for kind in FILES {
        row(app, &files, kind);
    }
    terminal(app, &Group::new(&page, "Tools", None));
    page.upcast()
}

/// Apps that can open `kind`, with the current default first in line.
fn candidates(kind: &Kind) -> (Vec<gio::AppInfo>, Option<usize>) {
    let current = gio::AppInfo::default_for_type(kind.main, false);
    let mut apps: Vec<gio::AppInfo> = Vec::new();
    for app in current.clone().into_iter().chain(gio::AppInfo::all_for_type(kind.main)) {
        if app.should_show() && !apps.iter().any(|a| a.id() == app.id()) {
            apps.push(app);
        }
    }
    apps.sort_by_cached_key(|a| a.display_name().to_lowercase());
    let selected = current.and_then(|c| apps.iter().position(|a| a.id() == c.id()));
    (apps, selected)
}

fn row(app: &Rc<App>, group: &Group, kind: &'static Kind) {
    let (apps, selected) = candidates(kind);
    if apps.is_empty() {
        let none = widgets::dim_label("No app installed");
        group.row(kind.title, None, &none);
        return;
    }
    let dd = app_dropdown(&apps, selected);
    let weak = Rc::downgrade(app);
    dd.connect_selected_notify(move |d| {
        let Some(chosen) = apps.get(d.selected() as usize) else { return };
        let supported = chosen.supported_types();
        // The main type, plus the related ones this app says it can open.
        let types = std::iter::once(kind.main)
            .chain(kind.also.iter().copied().filter(|t| supported.iter().any(|s| s == t)));
        for t in types {
            if let Err(e) = chosen.set_as_default_for_type(t) {
                if let Some(app) = weak.upgrade() {
                    app.toast(&format!("Couldn't change the default: {e}"));
                }
                return;
            }
        }
    });
    group.row(kind.title, None, &dd);
}

/// A drop-down of apps with their icons. Nothing is selected when there's no default yet.
fn app_dropdown(apps: &[gio::AppInfo], selected: Option<usize>) -> gtk::DropDown {
    let store = gio::ListStore::new::<gio::AppInfo>();
    for a in apps {
        store.append(a);
    }
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&gtk::Image::new());
        let label = gtk::Label::new(None);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(24);
        row.append(&label);
        item.set_child(Some(&row));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let (Some(a), Some(row)) = (item.item().and_downcast::<gio::AppInfo>(), item.child()) else { return };
        let icon = row.first_child().and_downcast::<gtk::Image>();
        let label = row.last_child().and_downcast::<gtk::Label>();
        if let (Some(icon), Some(label)) = (icon, label) {
            match a.icon() {
                Some(i) => icon.set_from_gicon(&i),
                None => icon.set_icon_name(Some("application-x-executable")),
            }
            label.set_text(&a.display_name());
        }
    });
    let dd = gtk::DropDown::new(Some(store), gtk::Expression::NONE);
    dd.set_factory(Some(&factory));
    dd.set_selected(selected.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
    dd
}

/// Terminals aren't a file type, so this is kept in Suave's config (used by Suave Files and
/// the shell) and in `xdg-terminals.list` (used by `xdg-terminal-exec`).
fn terminal(app: &Rc<App>, group: &Group) {
    let apps: Vec<gio::AppInfo> = gio::AppInfo::all()
        .into_iter()
        .filter(|a| {
            a.should_show()
                && a.downcast_ref::<gio_unix::DesktopAppInfo>()
                    .and_then(|d| d.categories())
                    .is_some_and(|c| c.split(';').any(|c| c == "TerminalEmulator"))
        })
        .collect();
    if apps.is_empty() {
        group.row("Terminal", None, &widgets::dim_label("No terminal installed"));
        return;
    }
    let current = Config::load().0.terminal;
    let selected = apps.iter().position(|a| a.id().is_some_and(|i| i == current.as_str()));
    let dd = app_dropdown(&apps, selected);
    let weak = Rc::downgrade(app);
    dd.connect_selected_notify(glib::clone!(move |d: &gtk::DropDown| {
        let Some(id) = apps.get(d.selected() as usize).and_then(|a| a.id()) else { return };
        let Some(app) = weak.upgrade() else { return };
        app.save(|c| c.terminal = id.to_string());
        if let Err(e) = std::fs::write(config_home().join("xdg-terminals.list"), format!("{id}\n")) {
            app.toast(&format!("Couldn't save the terminal choice: {e}"));
        }
    }));
    group.row("Terminal", Some("Opened by “Open in Terminal” in Files"), &dd);
}
