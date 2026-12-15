// SPDX-License-Identifier: GPL-3.0-or-later
//! Clipboard history panel (Super+Alt+V): pick an earlier copy to put it back on the
//! clipboard, then paste it as usual with Ctrl+V.
//!
//! The list is read from the history folder each time the panel opens; nothing runs while
//! it's closed. Image previews are decoded small, in the background, and kept for reuse.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::KeyboardMode;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use suave::clipboard::{self, Entry, Kind};

use crate::layer::popup_panel;
use crate::shell::Shell;
use crate::util::icon_button;

/// Text shown per entry, and searched.
const PREVIEW_BYTES: usize = 16 * 1024;
const THUMB_WIDTH: i32 = 240;
const THUMB_HEIGHT: i32 = 96;

pub struct ClipboardPanel {
    shell: Weak<Shell>,
    window: gtk::Window,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    stack: gtk::Stack,
    empty_title: gtk::Label,
    empty_text: gtk::Label,
    empty_button: gtk::Button,
    clear: gtk::Button,
    /// Entry path for each row, by row index.
    rows: RefCell<Vec<(Entry, String)>>,
    query: Rc<RefCell<String>>,
    thumbnails: RefCell<HashMap<PathBuf, gdk::Texture>>,
}

impl ClipboardPanel {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
        panel.add_css_class("suave-panel");
        panel.add_css_class("suave-clipboard");
        panel.set_size_request(480, 520);
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Center);
        panel.set_vexpand(true);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search clipboard history…"));
        search.set_search_delay(60);
        search.set_hexpand(true);
        header.append(&search);
        let clear = icon_button("user-trash-symbolic", &["suave-btn", "suave-round"]);
        clear.set_tooltip_text(Some("Forget everything"));
        clear.update_property(&[gtk::accessible::Property::Label("Forget everything")]);
        clear.set_valign(gtk::Align::Center);
        header.append(&clear);
        panel.append(&header);

        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Browse);
        list.set_activate_on_single_click(true);
        list.add_css_class("suave-clipboard-list");
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_vexpand(true);
        scroll.set_child(Some(&list));

        // Shown instead of the list when there's nothing to list.
        let empty_icon = gtk::Image::from_icon_name("edit-paste-symbolic");
        empty_icon.set_pixel_size(48);
        empty_icon.add_css_class("suave-dim");
        let empty_title = gtk::Label::new(None);
        empty_title.add_css_class("suave-heading");
        let empty_text = gtk::Label::new(None);
        empty_text.add_css_class("suave-dim");
        empty_text.set_wrap(true);
        empty_text.set_max_width_chars(44);
        empty_text.set_justify(gtk::Justification::Center);
        let empty_button = gtk::Button::new();
        empty_button.add_css_class("suave-btn");
        empty_button.add_css_class("suave-suggested");
        empty_button.set_halign(gtk::Align::Center);
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 10);
        empty.set_valign(gtk::Align::Center);
        for w in [empty_icon.upcast_ref::<gtk::Widget>(), empty_title.upcast_ref(), empty_text.upcast_ref(), empty_button.upcast_ref()] {
            empty.append(w);
        }

        let stack = gtk::Stack::new();
        stack.add_named(&scroll, Some("list"));
        stack.add_named(&empty, Some("empty"));
        stack.set_vexpand(true);
        panel.append(&stack);

        let hint = gtk::Label::new(Some("Enter copies · Delete forgets · Esc closes"));
        hint.add_css_class("suave-dim");
        hint.add_css_class("suave-small");
        panel.append(&hint);

        let (window, root) = popup_panel(&shell.app, "suave-clipboard", KeyboardMode::Exclusive, &panel);
        root.add_css_class("suave-scrim");
        search.set_key_capture_widget(Some(&window));

        let this = Rc::new(Self {
            shell: Rc::downgrade(shell),
            window,
            search,
            list,
            stack,
            empty_title,
            empty_text,
            empty_button,
            clear,
            rows: RefCell::default(),
            query: Rc::default(),
            thumbnails: RefCell::default(),
        });
        this.connect();
        this
    }

    fn connect(self: &Rc<Self>) {
        let (rows, query) = (Rc::downgrade(self), self.query.clone());
        self.list.set_filter_func(move |row| {
            let Some(this) = rows.upgrade() else { return true };
            let query = query.borrow();
            if query.is_empty() {
                return true;
            }
            this.rows.borrow().get(row.index() as usize).is_some_and(|(_, text)| text.to_lowercase().contains(query.as_str()))
        });
        self.search.connect_search_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |search| {
                *this.query.borrow_mut() = search.text().trim().to_lowercase();
                this.list.invalidate_filter();
                this.select_first();
            }
        ));
        // Enter in the search box copies the first match; Down moves into the list.
        self.search.connect_activate(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(row) = this.first_visible() {
                    this.choose(row.index() as usize);
                }
            }
        ));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key == gdk::Key::Down {
                    let row = this.list.selected_row().or_else(|| this.first_visible());
                    if let Some(row) = row {
                        row.grab_focus();
                        this.list.select_row(Some(&row));
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        self.search.add_controller(keys);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if matches!(key, gdk::Key::Delete | gdk::Key::KP_Delete)
                    && let Some(row) = this.list.selected_row()
                {
                    this.forget(row.index() as usize);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        self.list.add_controller(keys);
        self.list.connect_row_activated(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_, row| this.choose(row.index() as usize)
        ));
        self.clear.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                clipboard::clear(&clipboard::history_dir());
                this.thumbnails.borrow_mut().clear();
                this.populate();
            }
        ));
        self.empty_button.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                let Some(shell) = this.shell.upgrade() else { return };
                if shell.config.borrow().clipboard.enabled {
                    this.hide();
                    shell.open_settings(Some("input"));
                } else {
                    shell.update_config(|c| c.clipboard.enabled = true);
                    this.populate();
                }
            }
        ));
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    pub fn hide(&self) {
        self.window.set_visible(false);
    }

    pub fn show(self: &Rc<Self>) {
        self.search.set_text("");
        self.query.borrow_mut().clear();
        self.populate();
        self.window.present();
        self.search.grab_focus();
        self.select_first();
    }

    fn populate(self: &Rc<Self>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.rows.borrow_mut().clear();
        let Some(shell) = self.shell.upgrade() else { return };
        let enabled = shell.config.borrow().clipboard.enabled;
        let installed = suave::have_program("wl-paste") && suave::have_program("wl-copy");
        let entries = if enabled { clipboard::entries(&clipboard::history_dir()) } else { Vec::new() };
        // Forget previews of entries that are gone.
        self.thumbnails.borrow_mut().retain(|path, _| entries.iter().any(|e| &e.path == path));
        self.clear.set_sensitive(!entries.is_empty());
        self.search.set_sensitive(!entries.is_empty());

        if entries.is_empty() {
            let (title, text, button) = if !installed {
                ("Clipboard history needs wl-clipboard", "Install the package \"wl-clipboard\", then open this again.", None)
            } else if !enabled {
                ("Clipboard history is off", "Turn it on to keep the last things you copied, so you can paste them again. They're kept in memory only and forgotten when you log out.", Some("Turn On"))
            } else {
                ("Nothing copied yet", "Text and images you copy will show up here.", None)
            };
            self.empty_title.set_text(title);
            self.empty_text.set_text(text);
            self.empty_button.set_visible(button.is_some());
            if let Some(label) = button {
                self.empty_button.set_label(label);
            }
            self.stack.set_visible_child_name("empty");
            return;
        }
        self.stack.set_visible_child_name("list");
        let now = glib::DateTime::now_local().ok().map(|d| d.to_unix() as u64).unwrap_or(0);
        for entry in entries {
            let text = match entry.kind {
                Kind::Text => read_preview(&entry.path),
                Kind::Image(_) => String::new(),
            };
            let row = self.build_row(&entry, &text, now);
            self.list.append(&row);
            self.rows.borrow_mut().push((entry, text));
        }
    }

    fn build_row(self: &Rc<Self>, entry: &Entry, text: &str, now: u64) -> gtk::ListBoxRow {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        content.add_css_class("suave-clipboard-item");
        match entry.kind {
            Kind::Text => {
                let label = gtk::Label::new(Some(&one_paragraph(text)));
                label.set_xalign(0.0);
                label.set_hexpand(true);
                label.set_wrap(true);
                label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                label.set_lines(3);
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                label.set_max_width_chars(44);
                content.append(&label);
            }
            Kind::Image(_) => {
                // Shown at its own (already small) size; the spacer takes the rest of the row.
                let picture = gtk::Picture::new();
                picture.set_can_shrink(false);
                picture.set_halign(gtk::Align::Start);
                picture.set_valign(gtk::Align::Center);
                picture.add_css_class("suave-clipboard-image");
                picture.update_property(&[gtk::accessible::Property::Label("Image")]);
                self.load_thumbnail(&entry.path, &picture);
                content.append(&picture);
                let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                spacer.set_hexpand(true);
                content.append(&spacer);
            }
        }
        let time = gtk::Label::new(Some(&ago(now, entry.time)));
        time.add_css_class("suave-dim");
        time.add_css_class("suave-small");
        time.set_valign(gtk::Align::Start);
        content.append(&time);
        let forget = icon_button("window-close-symbolic", &["suave-flat", "suave-round"]);
        forget.set_tooltip_text(Some("Forget"));
        forget.update_property(&[gtk::accessible::Property::Label("Forget")]);
        forget.set_valign(gtk::Align::Start);
        forget.set_focusable(false);
        let path = entry.path.clone();
        forget.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(i) = this.rows.borrow().iter().position(|(e, _)| e.path == path) {
                    glib::idle_add_local_once(glib::clone!(
                        #[weak]
                        this,
                        move || this.forget(i)
                    ));
                }
            }
        ));
        content.append(&forget);
        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&content));
        let name = match entry.kind {
            Kind::Text => text.chars().take(80).collect::<String>(),
            Kind::Image(_) => "Image".into(),
        };
        row.update_property(&[gtk::accessible::Property::Label(&name)]);
        row
    }

    fn load_thumbnail(self: &Rc<Self>, path: &Path, picture: &gtk::Picture) {
        if let Some(t) = self.thumbnails.borrow().get(path) {
            picture.set_paintable(Some(t));
            return;
        }
        let (weak, wp, path) = (Rc::downgrade(self), picture.downgrade(), path.to_path_buf());
        glib::spawn_future_local(async move {
            let source = path.clone();
            let texture = gio::spawn_blocking(move || {
                let data = std::fs::read(&source).ok()?;
                suave::util::small_texture(&glib::Bytes::from_owned(data), THUMB_WIDTH, THUMB_HEIGHT)
            })
            .await
            .ok()
            .flatten();
            let Some(texture) = texture else { return };
            if let Some(p) = wp.upgrade() {
                p.set_paintable(Some(&texture));
            }
            if let Some(this) = weak.upgrade() {
                this.thumbnails.borrow_mut().insert(path, texture);
            }
        });
    }

    fn first_visible(&self) -> Option<gtk::ListBoxRow> {
        let mut i = 0;
        while let Some(row) = self.list.row_at_index(i) {
            if row.is_child_visible() {
                return Some(row);
            }
            i += 1;
        }
        None
    }

    fn select_first(&self) {
        let row = self.first_visible();
        self.list.select_row(row.as_ref());
    }

    /// Puts entry `index` back on the clipboard and closes.
    fn choose(&self, index: usize) {
        let Some((entry, _)) = self.rows.borrow().get(index).cloned() else { return };
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
        launcher.set_stdin_file_path(Some(&entry.path));
        let mut argv = vec!["wl-copy"];
        if let Kind::Image(mime) = entry.kind {
            argv.extend(["--type", mime]);
        }
        let argv: Vec<&std::ffi::OsStr> = argv.iter().map(std::ffi::OsStr::new).collect();
        if let Err(e) = launcher.spawn(&argv) {
            eprintln!("suave: couldn't run wl-copy: {e}");
        }
        self.hide();
    }

    fn forget(self: &Rc<Self>, index: usize) {
        let Some((entry, _)) = self.rows.borrow().get(index).cloned() else { return };
        let _ = std::fs::remove_file(&entry.path);
        self.thumbnails.borrow_mut().remove(&entry.path);
        let next = index;
        self.populate();
        // Keep the selection where it was, for deleting several in a row.
        let row = self.list.row_at_index(next as i32).or_else(|| self.list.row_at_index(next as i32 - 1));
        if let Some(row) = row {
            self.list.select_row(Some(&row));
            row.grab_focus();
        } else {
            self.search.grab_focus();
        }
    }
}

fn read_preview(path: &Path) -> String {
    use std::io::Read;
    let mut buf = Vec::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(PREVIEW_BYTES as u64).read_to_end(&mut buf);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Collapses runs of blank lines and indentation, so more of the copy fits in three lines.
fn one_paragraph(text: &str) -> String {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

fn ago(now: u64, then: u64) -> String {
    let s = now.saturating_sub(then);
    match s {
        0..60 => "Now".into(),
        60..3600 => format!("{} min", s / 60),
        3600..86_400 => format!("{} h", s / 3600),
        _ => format!("{} d", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn texts() {
        assert_eq!(super::one_paragraph("  a\n\n\n   b  \n"), "a\nb");
        assert_eq!(super::ago(1000, 990), "Now");
        assert_eq!(super::ago(10_000, 10_000 - 125), "2 min");
        assert_eq!(super::ago(100_000, 100_000 - 7200), "2 h");
    }
}
