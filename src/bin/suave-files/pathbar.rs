// SPDX-License-Identifier: GPL-3.0-or-later
//! The path bar: one button per folder on the way to the current one (Home and drives get
//! their own names and icons). Clicking its empty end, or Ctrl+L, turns it into a text field
//! for typing a location, with Tab completing folder names.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

type Navigate = Rc<dyn Fn(gio::File)>;
type Submit = Rc<dyn Fn(String)>;

pub struct PathBar {
    pub widget: gtk::Stack,
    crumbs_box: gtk::Box,
    scroll: gtk::ScrolledWindow,
    entry: gtk::Entry,
    /// The folders the buttons stand for; deeper ones stay after going up, so you can go
    /// back down with one click.
    crumbs: RefCell<Vec<gio::File>>,
    current: RefCell<Option<gio::File>>,
    /// Named places (Home, drives) that start the button row.
    roots: RefCell<Vec<(PathBuf, String, &'static str)>>,
    on_navigate: RefCell<Option<Navigate>>,
    on_submit: RefCell<Option<Submit>>,
}

impl PathBar {
    pub fn new() -> Rc<Self> {
        let crumbs_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        crumbs_box.add_css_class("suave-pathbar");
        // Clicking past the last button types a location.
        let filler = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        filler.set_hexpand(true);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.append(&crumbs_box);
        row.append(&filler);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::External, gtk::PolicyType::Never);
        // Ask for the buttons' full width, so names are only shortened when space runs out.
        scroll.set_propagate_natural_width(true);
        scroll.set_child(Some(&row));
        scroll.set_hexpand(true);
        let entry = gtk::Entry::new();
        entry.set_hexpand(true);
        entry.set_placeholder_text(Some("Type a location"));
        entry.add_css_class("suave-location");
        let widget = gtk::Stack::new();
        widget.set_hexpand(true);
        widget.set_transition_type(gtk::StackTransitionType::None);
        widget.add_named(&scroll, Some("crumbs"));
        widget.add_named(&entry, Some("entry"));
        widget.add_css_class("suave-pathbar-frame");

        let this = Rc::new(Self {
            widget,
            crumbs_box,
            scroll,
            entry,
            crumbs: RefCell::default(),
            current: RefCell::default(),
            roots: RefCell::default(),
            on_navigate: RefCell::default(),
            on_submit: RefCell::default(),
        });

        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&this);
        click.connect_released(move |g, _, _, _| {
            if let Some(this) = weak.upgrade() {
                g.set_state(gtk::EventSequenceState::Claimed);
                this.edit();
            }
        });
        filler.add_controller(click);

        let weak = Rc::downgrade(&this);
        this.entry.connect_activate(move |e| {
            let Some(this) = weak.upgrade() else { return };
            let text = e.text().to_string();
            this.show_crumbs();
            let submit = this.on_submit.borrow().clone();
            if let Some(f) = submit {
                f(text);
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&this);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Escape => {
                    this.show_crumbs();
                    glib::Propagation::Stop
                }
                gdk::Key::Tab => {
                    this.complete();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        this.entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(&this);
        focus.connect_leave(move |_| {
            if let Some(this) = weak.upgrade() {
                // Leaving the field without pressing Enter puts the buttons back.
                let this2 = this.clone();
                glib::idle_add_local_once(move || {
                    if !this2.entry.has_focus() {
                        this2.show_crumbs();
                    }
                });
            }
        });
        this.entry.add_controller(focus);
        this
    }

    pub fn connect_navigate(&self, f: impl Fn(gio::File) + 'static) {
        self.on_navigate.replace(Some(Rc::new(f)));
    }

    pub fn connect_submit(&self, f: impl Fn(String) + 'static) {
        self.on_submit.replace(Some(Rc::new(f)));
    }

    pub fn set_roots(&self, roots: Vec<(PathBuf, String, &'static str)>) {
        self.roots.replace(roots);
        let current = self.current.borrow().clone();
        if let Some(current) = current {
            self.crumbs.borrow_mut().clear();
            self.set_location(&current);
        }
    }

    pub fn is_editing(&self) -> bool {
        self.widget.visible_child_name().as_deref() == Some("entry")
    }

    pub fn edit(&self) {
        let text = self.current.borrow().as_ref().map(|f| {
            let name = f.parse_name().to_string();
            if name.ends_with('/') { name } else { format!("{name}/") }
        });
        self.entry.set_text(&text.unwrap_or_default());
        self.widget.set_visible_child_name("entry");
        self.entry.grab_focus();
        self.entry.set_position(-1);
        self.entry.select_region(0, -1);
    }

    pub fn show_crumbs(&self) {
        self.widget.set_visible_child_name("crumbs");
    }

    /// A one-label bar for places that aren't folders (Trash, search).
    pub fn set_title(&self, icon: &str, title: &str) {
        self.current.replace(None);
        self.crumbs.borrow_mut().clear();
        suave::util::clear_box(&self.crumbs_box);
        let b = crumb_button(Some(icon), title);
        b.add_css_class("suave-crumb-current");
        self.crumbs_box.append(&b);
    }

    pub fn set_location(&self, file: &gio::File) {
        self.current.replace(Some(file.clone()));
        // Keep deeper buttons when going up along the same path.
        let keep = self.crumbs.borrow().iter().any(|c| c.equal(file));
        if !keep {
            let mut chain = Vec::new();
            let mut at = Some(file.clone());
            let roots = self.roots.borrow();
            while let Some(f) = at {
                let is_root = f.path().is_some_and(|p| roots.iter().any(|(r, _, _)| *r == p));
                at = if is_root { None } else { f.parent() };
                chain.push(f);
            }
            chain.reverse();
            self.crumbs.replace(chain);
        }
        self.rebuild();
    }

    fn label_for(&self, file: &gio::File) -> (Option<&'static str>, String) {
        if let Some(path) = file.path()
            && let Some((_, name, icon)) = self.roots.borrow().iter().find(|(r, _, _)| *r == path)
        {
            return (Some(icon), name.clone());
        }
        match file.basename() {
            Some(n) if n.as_os_str() != "/" => (None, n.to_string_lossy().into_owned()),
            _ if file.path().as_deref() == Some(Path::new("/")) => (Some("drive-harddisk-symbolic"), "Computer".into()),
            _ => (Some("folder-remote-symbolic"), file.uri().to_string()),
        }
    }

    fn rebuild(&self) {
        suave::util::clear_box(&self.crumbs_box);
        let current = self.current.borrow().clone();
        let crumbs = self.crumbs.borrow().clone();
        for (i, crumb) in crumbs.iter().enumerate() {
            if i > 0 {
                let sep = gtk::Image::from_icon_name("go-next-symbolic");
                sep.add_css_class("suave-crumb-sep");
                sep.set_pixel_size(12);
                self.crumbs_box.append(&sep);
            }
            let (icon, label) = self.label_for(crumb);
            let b = crumb_button(icon, &label);
            if current.as_ref().is_some_and(|c| c.equal(crumb)) {
                b.add_css_class("suave-crumb-current");
            }
            let file = crumb.clone();
            let nav = self.on_navigate.borrow().clone();
            b.connect_clicked(move |_| {
                if let Some(f) = &nav {
                    f(file.clone());
                }
            });
            self.crumbs_box.append(&b);
        }
        // Show the current folder's end of a long path.
        let scroll = self.scroll.clone();
        glib::idle_add_local_once(move || {
            let adj = scroll.hadjustment();
            adj.set_value(adj.upper() - adj.page_size());
        });
    }

    /// Completes the last part of the typed location from the folder names there.
    fn complete(&self) {
        let text = self.entry.text().to_string();
        let expanded = expand(&text, None);
        let (dir, prefix) = if text.ends_with('/') {
            (expanded.clone(), String::new())
        } else {
            (expanded.parent().map(Path::to_path_buf).unwrap_or_default(), expanded.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
        };
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        let show_hidden = prefix.starts_with('.');
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(&prefix) && (show_hidden || !n.starts_with('.')))
            .collect();
        if names.is_empty() {
            return;
        }
        names.sort();
        let common = common_prefix(&names);
        let mut completed = common.clone();
        if names.len() == 1 {
            completed.push('/');
        }
        if completed.len() <= prefix.len() && names.len() > 1 {
            return;
        }
        let base = &text[..text.len() - prefix.len()];
        self.entry.set_text(&format!("{base}{completed}"));
        self.entry.set_position(-1);
    }
}

fn crumb_button(icon: Option<&str>, label: &str) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    if let Some(icon) = icon {
        content.append(&gtk::Image::from_icon_name(icon));
    }
    let l = gtk::Label::new(Some(label));
    l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    l.set_max_width_chars(24);
    content.append(&l);
    let b = gtk::Button::new();
    b.set_child(Some(&content));
    b.add_css_class("suave-flat");
    b.add_css_class("suave-crumb");
    b.set_tooltip_text(Some(label));
    b
}

fn common_prefix(names: &[String]) -> String {
    let first = &names[0];
    let mut end = first.len();
    for n in &names[1..] {
        end = end.min(first.char_indices().zip(n.chars()).take_while(|((_, a), b)| a == b).map(|((i, a), _)| i + a.len_utf8()).last().unwrap_or(0));
    }
    first[..end].to_string()
}

/// Turns typed text into a path: "~" is home, relative paths start at `base`.
pub fn expand(text: &str, base: Option<&Path>) -> PathBuf {
    let text = text.trim();
    let home = glib::home_dir();
    if text == "~" {
        return home;
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return home.join(rest);
    }
    let p = PathBuf::from(text);
    if p.is_absolute() {
        p
    } else {
        base.map(Path::to_path_buf).unwrap_or(home).join(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_locations() {
        let home = glib::home_dir();
        assert_eq!(expand("~", None), home);
        assert_eq!(expand("~/Music", None), home.join("Music"));
        assert_eq!(expand("/etc", None), PathBuf::from("/etc"));
        assert_eq!(expand("sub", Some(Path::new("/tmp"))), PathBuf::from("/tmp/sub"));
    }

    #[test]
    fn finds_common_prefix() {
        assert_eq!(common_prefix(&["Documents".into(), "Downloads".into()]), "Do");
        assert_eq!(common_prefix(&["Music".into()]), "Music");
        assert_eq!(common_prefix(&["é1".into(), "é2".into()]), "é");
    }
}
