// SPDX-License-Identifier: GPL-3.0-or-later
//! The Properties window: type, size (folders are added up in the background), location,
//! dates, owner and permissions, free space, and the "run as a program" switch.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::{dialogs, item};

const ATTRS: &str = "standard::*,time::modified,time::access,time::created,unix::mode,owner::user,owner::group,access::can-write";

struct Totals {
    files: u64,
    folders: u64,
    bytes: u64,
    done: bool,
}

/// Adds up everything in `paths` (folders included), reporting as it goes.
fn count(paths: Vec<PathBuf>, stop: Arc<AtomicBool>, tx: async_channel::Sender<Totals>) {
    let mut t = Totals { files: 0, folders: 0, bytes: 0, done: false };
    let mut stack = paths;
    let mut last = Instant::now();
    while let Some(p) = stack.pop() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
        if meta.is_dir() {
            t.folders += 1;
            if let Ok(entries) = std::fs::read_dir(&p) {
                stack.extend(entries.flatten().map(|e| e.path()));
            }
        } else {
            t.files += 1;
            t.bytes += meta.len();
        }
        if last.elapsed() > Duration::from_millis(200) {
            last = Instant::now();
            let _ = tx.send_blocking(Totals { done: false, ..t });
        }
    }
    t.done = true;
    let _ = tx.send_blocking(t);
}

fn summary(t: &Totals, top_level_folders: u64) -> String {
    // The folders themselves don't count as items inside them.
    let folders = t.folders.saturating_sub(top_level_folders);
    let items = t.files + folders;
    let what = if items == 1 { "1 item".to_string() } else { format!("{items} items") };
    let text = format!("{what}, {}", glib::format_size(t.bytes));
    if t.done { text } else { format!("{text}…") }
}

fn value_label(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_selectable(true);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l.set_max_width_chars(36);
    l.set_width_chars(24);
    l.set_can_focus(false);
    l
}

struct Rows {
    grid: gtk::Grid,
    row: std::cell::Cell<i32>,
}

impl Rows {
    fn add(&self, title: &str, value: &impl IsA<gtk::Widget>) {
        let t = gtk::Label::new(Some(title));
        t.add_css_class("suave-dim");
        t.set_xalign(1.0);
        t.set_valign(gtk::Align::Start);
        let r = self.row.get();
        self.grid.attach(&t, 0, r, 1, 1);
        self.grid.attach(value, 1, r, 1, 1);
        self.row.set(r + 1);
    }

    fn text(&self, title: &str, value: &str) -> gtk::Label {
        let l = value_label(value);
        self.add(title, &l);
        l
    }
}

fn access_text(mode: u32, shift: u32, is_dir: bool) -> &'static str {
    let bits = (mode >> shift) & 0o7;
    match (bits & 4 != 0, bits & 2 != 0, is_dir) {
        (true, true, false) => "Read and write",
        (true, false, false) => "Read only",
        (true, true, true) => "Open, add and remove",
        (true, false, true) => "Open only",
        (false, true, _) => "Write only",
        (false, false, _) => "None",
    }
}

pub fn show(parent: &gtk::Window, files: Vec<gio::File>, on_error: impl Fn(String) + 'static) {
    let on_error = Rc::new(on_error);
    let title = if files.len() == 1 { format!("{} Properties", crate::ops::display_name(&files[0])) } else { format!("{} Items", files.len()) };
    let dialog = gtk::Window::builder().transient_for(parent).title(&title).resizable(false).build();
    dialog.set_application(parent.application().as_ref());
    dialog.add_css_class("suave-app");
    let header = gtk::HeaderBar::new();
    dialog.set_titlebar(Some(&header));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        dialog,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                dialog.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    dialog.add_controller(keys);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 16);
    body.set_margin_top(20);
    body.set_margin_bottom(22);
    body.set_margin_start(24);
    body.set_margin_end(24);
    body.set_width_request(400);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    let icon = gtk::Image::new();
    icon.set_pixel_size(64);
    let names = gtk::Box::new(gtk::Orientation::Vertical, 2);
    names.set_valign(gtk::Align::Center);
    let name = gtk::Label::new(Some(&title));
    name.add_css_class("suave-title");
    name.set_xalign(0.0);
    name.set_wrap(true);
    name.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    name.set_max_width_chars(30);
    name.set_width_chars(16);
    name.set_selectable(true);
    name.set_can_focus(false);
    let kind = gtk::Label::new(None);
    kind.add_css_class("suave-dim");
    kind.set_xalign(0.0);
    names.append(&name);
    names.append(&kind);
    top.append(&icon);
    top.append(&names);
    body.append(&top);
    let rows = Rc::new(Rows { grid: gtk::Grid::new(), row: std::cell::Cell::new(0) });
    rows.grid.set_column_spacing(14);
    rows.grid.set_row_spacing(8);
    body.append(&rows.grid);
    dialog.set_child(Some(&body));

    // Adding up sizes runs until done or until the window closes.
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    dialog.connect_close_request(move |_| {
        s.store(true, Ordering::Relaxed);
        glib::Propagation::Proceed
    });

    let size_label = rows.text("Size", "");
    let paths: Vec<PathBuf> = files.iter().filter_map(|f| f.path()).collect();

    if files.len() == 1 {
        let file = files[0].clone();
        let info = match file.query_info(ATTRS, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) {
            Ok(i) => i,
            Err(e) => {
                on_error(format!("Couldn't read {}: {}", crate::ops::display_name(&file), e.message()));
                return;
            }
        };
        if !info.has_attribute("standard::file") {
            info.set_attribute_object("standard::file", &file);
        }
        icon.set_from_gicon(&item::icon(&info));
        name.set_text(&info.display_name());
        let ct = info.content_type().map(|c| c.to_string()).unwrap_or_default();
        let is_dir = item::is_dir(&info);
        kind.set_text(&if is_dir { "Folder".to_string() } else { gio::content_type_get_description(&ct).to_string() });
        if !is_dir {
            size_label.set_text(&format!("{} ({} bytes)", glib::format_size(info.size().max(0) as u64), info.size()));
        }
        if let Some(parent) = file.parent() {
            rows.text("Location", &parent.parse_name());
        }
        if info.is_symlink()
            && let Some(target) = file
                .query_info("standard::symlink-target", gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE)
                .ok()
                .and_then(|i| i.symlink_target())
        {
            rows.text("Link to", &target.to_string_lossy());
        }
        for (title, attr) in [("Modified", "time::modified"), ("Accessed", "time::access"), ("Created", "time::created")] {
            let secs = info.attribute_uint64(attr);
            if secs > 0 {
                rows.text(title, &item::full_date(secs));
            }
        }
        if info.has_attribute("unix::mode") {
            let mode = info.attribute_uint32("unix::mode");
            let user = info.attribute_string("owner::user").map(|s| s.to_string()).unwrap_or_default();
            let group = info.attribute_string("owner::group").map(|s| s.to_string()).unwrap_or_default();
            rows.text("Owner", &format!("{user} — {}", access_text(mode, 6, is_dir)));
            rows.text("Group", &format!("{group} — {}", access_text(mode, 3, is_dir)));
            rows.text("Others", access_text(mode, 0, is_dir));
            if !is_dir && info.file_type() == gio::FileType::Regular {
                let exec = gtk::Switch::new();
                exec.set_halign(gtk::Align::Start);
                exec.set_active(mode & 0o111 != 0);
                exec.set_sensitive(info.boolean("access::can-write") || user == glib::user_name().to_string_lossy());
                exec.update_property(&[gtk::accessible::Property::Label("Allow running as a program")]);
                let e = on_error.clone();
                let file = file.clone();
                exec.connect_state_set(move |_, on| {
                    // Run permission for everyone who may read it.
                    let read = mode & 0o444;
                    let new = if on { mode | (read >> 2) } else { mode & !0o111 };
                    if let Err(err) = file.set_attribute_uint32("unix::mode", new, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) {
                        e(format!("Couldn't change permissions: {}", err.message()));
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                });
                rows.add("Run as program", &exec);
            }
        }
        if !is_dir && !ct.is_empty() {
            let app = gio::AppInfo::default_for_type(&ct, false).map(|a| a.display_name().to_string()).unwrap_or_else(|| "No app".into());
            let open_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let app_label = value_label(&app);
            app_label.set_hexpand(true);
            let change = dialogs::button("Change…", &[]);
            open_row.append(&app_label);
            open_row.append(&change);
            let (dialog2, files2, ct2, e2) = (dialog.clone(), files.clone(), ct.clone(), on_error.clone());
            change.connect_clicked(move |_| {
                let e2 = e2.clone();
                crate::launch::choose_app(dialog2.upcast_ref(), files2.clone(), ct2.clone(), move |m| e2(m));
            });
            rows.add("Opens with", &open_row);
        }
        if is_dir {
            free_space(&rows, &file);
        }
    } else {
        icon.set_icon_name(Some("edit-copy-symbolic"));
        kind.set_text("Several items");
        if let Some(parent) = files[0].parent().filter(|p| files.iter().all(|f| f.parent().is_some_and(|q| q.equal(p)))) {
            rows.text("Location", &parent.parse_name());
        }
    }

    let needs_count = files.len() > 1 || paths.iter().any(|p| p.is_dir());
    if needs_count && !paths.is_empty() {
        let top_folders = paths.iter().filter(|p| p.is_dir()).count() as u64;
        let (tx, rx) = async_channel::unbounded();
        let stop2 = stop.clone();
        let _ = std::thread::Builder::new().name("folder-size".into()).spawn(move || count(paths, stop2, tx));
        size_label.set_text("Adding up…");
        let label = size_label.downgrade();
        glib::spawn_future_local(async move {
            while let Ok(t) = rx.recv().await {
                let Some(label) = label.upgrade() else { break };
                label.set_text(&summary(&t, top_folders));
            }
        });
    }
    dialog.present();
}

/// Free space on the drive a folder is on.
fn free_space(rows: &Rows, file: &gio::File) {
    let Ok(info) = file.query_filesystem_info("filesystem::free,filesystem::size", gio::Cancellable::NONE) else { return };
    let (free, size) = (info.attribute_uint64("filesystem::free"), info.attribute_uint64("filesystem::size"));
    if size == 0 {
        return;
    }
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let bar = gtk::LevelBar::for_interval(0.0, 1.0);
    bar.set_value(1.0 - free as f64 / size as f64);
    bar.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_LOW));
    bar.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_HIGH));
    bar.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_FULL));
    b.append(&value_label(&format!("{} free of {}", glib::format_size(free), glib::format_size(size))));
    b.append(&bar);
    rows.add("Drive", &b);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_access() {
        assert_eq!(access_text(0o644, 6, false), "Read and write");
        assert_eq!(access_text(0o644, 0, false), "Read only");
        assert_eq!(access_text(0o755, 3, true), "Open only");
        assert_eq!(access_text(0o700, 0, true), "None");
    }

    #[test]
    fn summarizes_counts() {
        let t = Totals { files: 3, folders: 2, bytes: 2048, done: true };
        // One of the folders is the one being looked at.
        assert_eq!(summary(&t, 1), "4 items, 2.0\u{a0}kB");
        let t = Totals { files: 1, folders: 0, bytes: 10, done: false };
        assert_eq!(summary(&t, 0), "1 item, 10 bytes…");
    }
}
