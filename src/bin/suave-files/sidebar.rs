// SPDX-License-Identifier: GPL-3.0-or-later
//! The sidebar: Home and the standard folders, bookmarks, the Trash, the file system and
//! drives (with eject buttons). Files dropped on a place are moved or copied there.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::rc::Rc;

use crate::drives::Volume;

#[derive(Clone)]
pub enum Place {
    Folder { file: gio::File, bookmark: bool },
    Recent,
    Trash,
    Volume(Volume),
}

impl Place {
    /// The folder this place opens, if it's a folder (or a mounted drive).
    pub fn folder(&self) -> Option<gio::File> {
        match self {
            Place::Folder { file, .. } => Some(file.clone()),
            Place::Volume(v) => v.mount.as_ref().map(gio::File::for_path),
            Place::Recent | Place::Trash => None,
        }
    }
}

type Handler<T> = RefCell<Option<Rc<dyn Fn(T)>>>;

pub struct Sidebar {
    pub widget: gtk::ScrolledWindow,
    list: gtk::ListBox,
    places: RefCell<Vec<Option<Place>>>,
    on_open: Handler<Place>,
    on_menu: Handler<(Place, gtk::Widget, f64, f64)>,
    on_eject: Handler<Volume>,
    on_drop: Handler<(Place, Vec<gio::File>, gdk::DragAction)>,
}

impl Sidebar {
    pub fn new() -> Rc<Self> {
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Single);
        list.add_css_class("suave-places");
        let widget = gtk::ScrolledWindow::new();
        widget.set_hscrollbar_policy(gtk::PolicyType::Never);
        widget.set_child(Some(&list));
        widget.add_css_class("suave-sidebar");
        widget.set_width_request(180);
        let this = Rc::new(Self {
            widget,
            list,
            places: RefCell::default(),
            on_open: RefCell::default(),
            on_menu: RefCell::default(),
            on_eject: RefCell::default(),
            on_drop: RefCell::default(),
        });
        let weak = Rc::downgrade(&this);
        this.list.connect_row_activated(move |_, row| {
            let Some(this) = weak.upgrade() else { return };
            let place = this.places.borrow().get(row.index() as usize).cloned().flatten();
            let handler = this.on_open.borrow().clone();
            if let (Some(place), Some(f)) = (place, handler) {
                f(place);
            }
        });
        this
    }

    pub fn connect_open(&self, f: impl Fn(Place) + 'static) {
        self.on_open.replace(Some(Rc::new(f)));
    }

    pub fn connect_menu(&self, f: impl Fn((Place, gtk::Widget, f64, f64)) + 'static) {
        self.on_menu.replace(Some(Rc::new(f)));
    }

    pub fn connect_eject(&self, f: impl Fn(Volume) + 'static) {
        self.on_eject.replace(Some(Rc::new(f)));
    }

    pub fn connect_drop(&self, f: impl Fn((Place, Vec<gio::File>, gdk::DragAction)) + 'static) {
        self.on_drop.replace(Some(Rc::new(f)));
    }

    fn heading(&self, text: &str) {
        let label = gtk::Label::new(Some(text));
        label.add_css_class("suave-places-heading");
        label.set_xalign(0.0);
        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&label));
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_can_focus(false);
        row.add_css_class("suave-places-heading-row");
        self.list.append(&row);
        self.places.borrow_mut().push(None);
    }

    fn add(self: &Rc<Self>, place: Place, name: &str, icon: &str, tooltip: Option<&str>) {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        content.append(&gtk::Image::from_icon_name(icon));
        let label = gtk::Label::new(Some(name));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        content.append(&label);
        if let Place::Volume(v) = &place
            && v.mount.is_some()
            && v.can_eject
        {
            let eject = gtk::Button::from_icon_name("media-eject-symbolic");
            eject.add_css_class("suave-flat");
            eject.add_css_class("suave-eject");
            eject.set_tooltip_text(Some("Safely Remove"));
            eject.update_property(&[gtk::accessible::Property::Label(&format!("Safely remove {name}"))]);
            let weak = Rc::downgrade(self);
            let v = v.clone();
            eject.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    let handler = this.on_eject.borrow().clone();
                    if let Some(f) = handler {
                        f(v.clone());
                    }
                }
            });
            content.append(&eject);
        }
        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&content));
        row.set_tooltip_text(tooltip.or(Some(name)));
        row.update_property(&[gtk::accessible::Property::Label(name)]);

        // Right-click menu.
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_SECONDARY);
        let weak = Rc::downgrade(self);
        let p = place.clone();
        click.connect_pressed(move |g, _, x, y| {
            let Some(this) = weak.upgrade() else { return };
            g.set_state(gtk::EventSequenceState::Claimed);
            let handler = this.on_menu.borrow().clone();
            if let (Some(f), Some(w)) = (handler, g.widget()) {
                f((p.clone(), w, x, y));
            }
        });
        row.add_controller(click);

        // Dropping files on a folder, drive or the Trash.
        if !matches!(&place, Place::Volume(v) if v.mount.is_none()) {
            let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE);
            let weak = Rc::downgrade(self);
            let p = place.clone();
            drop.connect_drop(move |target, value, _, _| {
                let Some(this) = weak.upgrade() else { return false };
                let Ok(list) = value.get::<gdk::FileList>() else { return false };
                let action = target.current_drop().map(|d| d.actions()).unwrap_or(gdk::DragAction::COPY);
                let handler = this.on_drop.borrow().clone();
                if let Some(f) = handler {
                    f((p.clone(), list.files(), action));
                }
                true
            });
            row.add_controller(drop);
        }
        self.list.append(&row);
        self.places.borrow_mut().push(Some(place));
    }

    /// Rebuilds the list from the current bookmarks and drives.
    pub fn rebuild(self: &Rc<Self>, bookmarks: &[crate::places::Bookmark], volumes: &[Volume], trash_full: bool) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.places.borrow_mut().clear();
        for (name, icon, file) in crate::places::standard() {
            let tip = file.parse_name().to_string();
            self.add(Place::Folder { file, bookmark: false }, &name, icon, Some(&tip));
        }
        self.add(Place::Recent, "Recent", "document-open-recent-symbolic", None);
        self.add(Place::Trash, "Trash", if trash_full { "user-trash-full-symbolic" } else { "user-trash-symbolic" }, None);
        if !bookmarks.is_empty() {
            self.heading("Bookmarks");
            for b in bookmarks {
                let icon = if b.file.path().is_some() { "folder-symbolic" } else { "folder-remote-symbolic" };
                let tip = b.file.parse_name().to_string();
                self.add(Place::Folder { file: b.file.clone(), bookmark: true }, &b.name(), icon, Some(&tip));
            }
        }
        self.heading("Devices");
        self.add(Place::Folder { file: gio::File::for_path("/"), bookmark: false }, "Computer", "drive-harddisk-symbolic", Some("The whole file system"));
        for v in volumes {
            let tip = match (&v.mount, v.locked) {
                (Some(m), _) => m.display().to_string(),
                (None, true) => "Locked: click to unlock".into(),
                (None, false) => "Not open: click to open".into(),
            };
            let icon = if v.locked { "channel-secure-symbolic" } else { v.icon };
            self.add(Place::Volume(v.clone()), &v.name, icon, Some(&tip));
        }
    }

    /// Highlights the place matching the current location.
    pub fn select_recent(&self) {
        let index = self.places.borrow().iter().position(|p| matches!(p, Some(Place::Recent)));
        if let Some(row) = index.and_then(|i| self.list.row_at_index(i as i32)) {
            self.list.select_row(Some(&row));
        }
    }

    pub fn select(&self, folder: Option<&gio::File>, trash: bool) {
        let places = self.places.borrow();
        let index = places.iter().position(|p| match (p, folder) {
            (Some(Place::Trash), _) => trash,
            (Some(place), Some(f)) if !trash => place.folder().is_some_and(|pf| pf.equal(f)),
            _ => false,
        });
        match index.and_then(|i| self.list.row_at_index(i as i32)) {
            Some(row) => self.list.select_row(Some(&row)),
            None => self.list.unselect_all(),
        }
    }
}

/// Mount points of drives, for naming them in the path bar.
pub fn volume_roots(volumes: &[Volume]) -> Vec<(std::path::PathBuf, String, &'static str)> {
    let mut roots = vec![(glib::home_dir(), "Home".to_string(), "user-home-symbolic")];
    for v in volumes {
        if let Some(m) = &v.mount {
            roots.push((m.clone(), v.name.clone(), v.icon));
        }
    }
    roots
}
