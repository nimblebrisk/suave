// SPDX-License-Identifier: GPL-3.0-or-later
//! The grid and list item widgets, and the mouse: right-click menus, middle-click, drag and
//! drop, Ctrl+scroll zoom, and typing to search.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::rc::Rc;

use crate::item;
use crate::prefs::ViewMode;
use crate::window::{Bound, Location, Window, cb};

/// Widths (in characters) of the list's Size and Modified columns.
pub const SIZE_CHARS: i32 = 8;
pub const DATE_CHARS: i32 = 12;

const ITEM_CLASS: &str = "suave-item";

fn key(widget: &impl IsA<gtk::Widget>) -> usize {
    widget.as_ref().as_ptr() as usize
}

impl Window {
    pub(crate) fn grid_factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let size = crate::prefs::GRID_SIZES[self.files.prefs.borrow().grid_zoom];
        let width = (size + 48).max(96);
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(cb!(self, this => move |_, obj| {
            let Some(li) = obj.downcast_ref::<gtk::ListItem>() else { return };
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 6);
            tile.add_css_class(ITEM_CLASS);
            tile.add_css_class("suave-tile");
            tile.set_width_request(width);
            let image = gtk::Image::new();
            image.set_pixel_size(size);
            image.set_size_request(size, size);
            image.set_halign(gtk::Align::Center);
            let label = gtk::Label::new(None);
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.set_lines(2);
            label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            label.set_justify(gtk::Justification::Center);
            label.set_max_width_chars(1);
            label.set_width_request(width - 12);
            label.set_valign(gtk::Align::Start);
            tile.append(&image);
            tile.append(&label);
            li.set_child(Some(&tile));
            this.setup_item(tile.upcast_ref(), &image);
        }));
        factory.connect_bind(cb!(self, this => move |_, obj| {
            if let Some(li) = obj.downcast_ref::<gtk::ListItem>() {
                this.bind_item(li, ViewMode::Grid, size);
            }
        }));
        factory.connect_unbind(cb!(self, this => move |_, obj| {
            if let Some(li) = obj.downcast_ref::<gtk::ListItem>() {
                this.unbind_item(li);
            }
        }));
        factory
    }

    pub(crate) fn list_factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let size = crate::prefs::LIST_SIZES[self.files.prefs.borrow().list_zoom];
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(cb!(self, this => move |_, obj| {
            let Some(li) = obj.downcast_ref::<gtk::ListItem>() else { return };
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class(ITEM_CLASS);
            row.add_css_class("suave-row");
            let image = gtk::Image::new();
            image.set_pixel_size(size);
            let names = gtk::Box::new(gtk::Orientation::Vertical, 0);
            names.set_hexpand(true);
            names.set_valign(gtk::Align::Center);
            let name = gtk::Label::new(None);
            name.set_xalign(0.0);
            name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            name.set_width_chars(12);
            let place = gtk::Label::new(None);
            place.set_xalign(0.0);
            place.set_ellipsize(gtk::pango::EllipsizeMode::Start);
            place.add_css_class("suave-dim");
            place.add_css_class("suave-small");
            names.append(&name);
            names.append(&place);
            let size_label = gtk::Label::new(None);
            size_label.set_width_chars(SIZE_CHARS);
            size_label.set_xalign(1.0);
            size_label.add_css_class("suave-dim");
            let date = gtk::Label::new(None);
            date.set_width_chars(DATE_CHARS);
            date.set_xalign(0.0);
            date.add_css_class("suave-dim");
            row.append(&image);
            row.append(&names);
            row.append(&size_label);
            row.append(&date);
            li.set_child(Some(&row));
            this.setup_item(row.upcast_ref(), &image);
        }));
        factory.connect_bind(cb!(self, this => move |_, obj| {
            if let Some(li) = obj.downcast_ref::<gtk::ListItem>() {
                this.bind_item(li, ViewMode::List, size);
            }
        }));
        factory.connect_unbind(cb!(self, this => move |_, obj| {
            if let Some(li) = obj.downcast_ref::<gtk::ListItem>() {
                this.unbind_item(li);
            }
        }));
        factory
    }

    /// Where a trashed file came from ("Documents/Work"), read from its trash entry once.
    fn trash_origin(&self, path: &std::path::Path) -> Option<String> {
        if let Some(o) = self.trash_origins.borrow().get(path) {
            return Some(o.clone());
        }
        let parent = path.parent()?;
        let dir = self.files.trash_dirs().into_iter().find(|d| d.files() == parent)?;
        let (original, _) = crate::trash::info_for(path, &dir)?;
        let shown = home_relative(original.parent()?);
        self.trash_origins.borrow_mut().insert(path.to_path_buf(), shown.clone());
        Some(shown)
    }

    fn bind_item(self: &Rc<Self>, li: &gtk::ListItem, mode: ViewMode, size: i32) {
        let (Some(info), Some(widget)) = (li.item().and_downcast::<gio::FileInfo>(), li.child()) else { return };
        let Some(image) = widget.first_child().and_downcast::<gtk::Image>() else { return };
        let name = info.display_name();
        let file = item::file_of(&info);
        let path = file.as_ref().and_then(|f| f.path());
        // Search results and trashed items say where they are.
        let place = if self.searching() {
            path.as_ref().and_then(|p| p.parent()).map(home_relative)
        } else if matches!(*self.location.borrow(), Location::Trash) {
            path.as_ref().and_then(|p| self.trash_origin(p))
        } else {
            None
        };
        match mode {
            ViewMode::Grid => {
                if let Some(label) = widget.last_child().and_downcast::<gtk::Label>() {
                    label.set_text(&name);
                }
                let tip = match &place {
                    Some(p) => format!("{name}\n{p}"),
                    None => name.to_string(),
                };
                widget.set_tooltip_text(Some(&tip));
            }
            ViewMode::List => {
                let names = image.next_sibling();
                let size_label = names.as_ref().and_then(|n| n.next_sibling()).and_downcast::<gtk::Label>();
                let date = size_label.as_ref().and_then(|s| s.next_sibling()).and_downcast::<gtk::Label>();
                if let Some(names) = &names {
                    if let Some(l) = names.first_child().and_downcast::<gtk::Label>() {
                        l.set_text(&name);
                    }
                    if let Some(l) = names.last_child().and_downcast::<gtk::Label>() {
                        l.set_text(place.as_deref().unwrap_or_default());
                        l.set_visible(place.is_some());
                    }
                }
                if let Some(l) = size_label {
                    l.set_text(&item::size_text(&info));
                }
                if let Some(l) = date {
                    let secs = item::mtime(&info);
                    l.set_text(&item::date_text(secs));
                    l.set_tooltip_text(Some(&item::full_date(secs)));
                }
            }
        }
        image.remove_css_class("suave-thumb");
        image.set_from_gicon(&item::icon(&info));
        image.set_pixel_size(size);
        widget.update_property(&[gtk::accessible::Property::Label(&name)]);
        if item::hidden(&info) {
            widget.add_css_class("suave-hidden-item");
        } else {
            widget.remove_css_class("suave-hidden-item");
        }
        if file.as_ref().is_some_and(|f| self.files.is_cut(f)) {
            widget.add_css_class("suave-cut");
        } else {
            widget.remove_css_class("suave-cut");
        }

        // A picture preview replaces the icon when it's ready.
        if self.files.prefs.borrow().thumbnails
            && size >= 32
            && !item::is_dir(&info)
            && let Some(file) = &file
        {
            let pixels = size * widget.scale_factor();
            let image_weak = image.downgrade();
            let li_weak = li.downgrade();
            let expected = info.clone();
            let ticket = self.files.thumbs.request(file, &item::content_type(&info), item::mtime(&info), pixels, move |texture| {
                // Only if the row still shows the same file.
                let (Some(image), Some(li)) = (image_weak.upgrade(), li_weak.upgrade()) else { return };
                if li.item().is_some_and(|i| i == expected.clone().upcast::<glib::Object>()) {
                    image.set_paintable(Some(texture));
                    image.add_css_class("suave-thumb");
                }
            });
            if let Some(t) = ticket {
                self.tickets.borrow_mut().insert(key(&widget), t);
            }
        }
        self.bound.borrow_mut().insert(key(&widget), Bound { item: li.clone(), info });
    }

    fn unbind_item(&self, li: &gtk::ListItem) {
        if let Some(widget) = li.child() {
            self.tickets.borrow_mut().remove(&key(&widget));
            self.bound.borrow_mut().remove(&key(&widget));
        }
    }

    /// Marks cut items (dimmed) in the rows on screen.
    pub fn refresh_cut(&self) {
        for b in self.bound.borrow().values() {
            if let Some(widget) = b.item.child() {
                let cut = item::file_of(&b.info).is_some_and(|f| self.files.is_cut(&f));
                if cut {
                    widget.add_css_class("suave-cut");
                } else {
                    widget.remove_css_class("suave-cut");
                }
            }
        }
    }

    /// The bound item under a point of `widget`.
    fn item_at(&self, widget: &gtk::Widget, x: f64, y: f64) -> Option<(gtk::ListItem, gio::FileInfo)> {
        let mut at = widget.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(w) = at {
            if w.has_css_class(ITEM_CLASS) {
                let bound = self.bound.borrow();
                let b = bound.get(&key(&w))?;
                return Some((b.item.clone(), b.info.clone()));
            }
            if w == *widget {
                return None;
            }
            at = w.parent();
        }
        None
    }

    /// Drag a file out, drop files onto a folder.
    fn setup_item(self: &Rc<Self>, widget: &gtk::Widget, image: &gtk::Image) {
        let source = gtk::DragSource::new();
        source.set_actions(gdk::DragAction::COPY | gdk::DragAction::MOVE);
        let w = widget.downgrade();
        let weak = Rc::downgrade(self);
        source.connect_prepare(move |_, _, _| {
            let this = weak.upgrade()?;
            let widget = w.upgrade()?;
            let li = this.bound.borrow().get(&key(&widget)).map(|b| b.item.clone())?;
            // Dragging an unselected item drags just that one.
            if !li.is_selected() {
                this.selection.select_item(li.position(), true);
            }
            let files = this.selected_files();
            if files.is_empty() {
                return None;
            }
            this.files.dragging.replace(files.clone());
            Some(gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()))
        });
        let img = image.downgrade();
        source.connect_drag_begin(move |source, _| {
            if let Some(image) = img.upgrade() {
                source.set_icon(Some(&gtk::WidgetPaintable::new(Some(&image))), 16, 16);
            }
        });
        source.connect_drag_end(cb!(self, this => move |_, _, _| {
            this.files.dragging.borrow_mut().clear();
        }));
        widget.add_controller(source);

        // Dropping onto a folder puts things inside it.
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE);
        let w = widget.downgrade();
        let weak = Rc::downgrade(self);
        let folder_under = move || -> Option<gio::File> {
            let this = weak.upgrade()?;
            let widget = w.upgrade()?;
            let info = this.bound.borrow().get(&key(&widget)).map(|b| b.info.clone())?;
            let folder = item::is_dir(&info).then(|| item::file_of(&info)).flatten()?;
            // Not onto itself.
            if this.files.dragging.borrow().iter().any(|d| d.equal(&folder)) {
                return None;
            }
            Some(folder)
        };
        let f = folder_under.clone();
        target.connect_enter(cb_action(self, move |this, t| match f() {
            Some(folder) => this.choose_drop_action(t, &folder),
            None => gdk::DragAction::empty(),
        }));
        let f = folder_under.clone();
        target.connect_motion(cb_action(self, move |this, t| match f() {
            Some(folder) => this.choose_drop_action(t, &folder),
            None => gdk::DragAction::empty(),
        }));
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            let (Some(this), Some(folder)) = (weak.upgrade(), folder_under()) else { return false };
            let Ok(list) = value.get::<gdk::FileList>() else { return false };
            this.drop_files(list.files(), &folder, this.drop_action.get());
            true
        });
        widget.add_controller(target);
    }

    /// Move within a drive, copy across drives (like other file managers); Shift and Ctrl
    /// change it while dragging.
    fn choose_drop_action(&self, target: &gtk::DropTarget, folder: &gio::File) -> gdk::DragAction {
        let Some(drop) = target.current_drop() else { return gdk::DragAction::empty() };
        let offered = drop.actions();
        let action = if offered == gdk::DragAction::COPY || offered == gdk::DragAction::MOVE {
            offered
        } else {
            let dragging = self.files.dragging.borrow();
            let same = dragging.first().is_some_and(|f| same_filesystem(f, folder));
            if same { gdk::DragAction::MOVE } else { gdk::DragAction::COPY }
        };
        self.drop_action.set(action);
        action
    }

    pub(crate) fn connect_views(self: &Rc<Self>) {
        for scroll in [self.grid.parent().and_downcast::<gtk::ScrolledWindow>(), self.list.parent().and_downcast::<gtk::ScrolledWindow>()].into_iter().flatten() {
            // Clicks: right for menus, middle for new windows, left on empty space unselects.
            let click = gtk::GestureClick::new();
            click.set_button(0);
            click.set_propagation_phase(gtk::PropagationPhase::Capture);
            let s = scroll.downgrade();
            click.connect_pressed(cb!(self, this => move |g, n, x, y| {
                let Some(scroll) = s.upgrade() else { return };
                let hit = this.item_at(scroll.upcast_ref(), x, y);
                match (g.current_button(), hit) {
                    (gdk::BUTTON_SECONDARY, Some((li, _))) => {
                        g.set_state(gtk::EventSequenceState::Claimed);
                        if !li.is_selected() {
                            this.selection.select_item(li.position(), true);
                        }
                        let menu = this.item_menu();
                        this.popup_menu(&menu, scroll.upcast_ref(), x, y);
                    }
                    (gdk::BUTTON_SECONDARY, None) => {
                        g.set_state(gtk::EventSequenceState::Claimed);
                        this.selection.unselect_all();
                        let menu = this.background_menu();
                        this.popup_menu(&menu, scroll.upcast_ref(), x, y);
                    }
                    (gdk::BUTTON_MIDDLE, Some((_, info))) if item::is_dir(&info) => {
                        g.set_state(gtk::EventSequenceState::Claimed);
                        if let Some(f) = item::file_of(&info) {
                            this.files.open_window(Location::Folder(f), Vec::new());
                        }
                    }
                    (gdk::BUTTON_PRIMARY, None) if n == 1 && !g.current_event_state().intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK) => {
                        this.selection.unselect_all();
                    }
                    _ => {}
                }
            }));
            scroll.add_controller(click);

            // Ctrl+scroll changes the icon size.
            let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE);
            wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
            let weak = Rc::downgrade(self);
            wheel.connect_scroll(move |c, _, dy| {
                let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
                if !c.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                    return glib::Propagation::Proceed;
                }
                let action = if dy < 0.0 { "win.zoom-in" } else { "win.zoom-out" };
                let _ = WidgetExt::activate_action(&this.window, action, None);
                glib::Propagation::Stop
            });
            scroll.add_controller(wheel);

            // Typing starts a search; Backspace goes up.
            let keys = gtk::EventControllerKey::new();
            let weak = Rc::downgrade(self);
            keys.connect_key_pressed(move |_, key, _, state| {
                let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
                if state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK) {
                    return glib::Propagation::Proceed;
                }
                if key == gdk::Key::BackSpace && !this.searching() {
                    this.go_up();
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Menu || (key == gdk::Key::F10 && state.contains(gdk::ModifierType::SHIFT_MASK)) {
                    this.keyboard_menu();
                    return glib::Propagation::Stop;
                }
                if let Some(c) = key.to_unicode().filter(|c| !c.is_control() && !c.is_whitespace()) {
                    this.start_search_mode(&c.to_string());
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            scroll.add_controller(keys);

            // Files dropped on empty space go into this folder.
            let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE);
            let weak = Rc::downgrade(self);
            let writable_folder = move || -> Option<gio::File> {
                let this = weak.upgrade()?;
                if this.searching() {
                    return None;
                }
                let folder = this.folder()?;
                // Dropping where the files already are does nothing.
                let dragging = this.files.dragging.borrow();
                if !dragging.is_empty() && dragging.iter().all(|f| f.parent().is_some_and(|p| p.equal(&folder))) {
                    return None;
                }
                Some(folder)
            };
            let f = writable_folder.clone();
            target.connect_enter(cb_action(self, move |this, t| match f() {
                Some(folder) => this.choose_drop_action(t, &folder),
                None => gdk::DragAction::empty(),
            }));
            let f = writable_folder.clone();
            target.connect_motion(cb_action(self, move |this, t| match f() {
                Some(folder) => this.choose_drop_action(t, &folder),
                None => gdk::DragAction::empty(),
            }));
            let weak = Rc::downgrade(self);
            target.connect_drop(move |_, value, _, _| {
                let (Some(this), Some(folder)) = (weak.upgrade(), writable_folder()) else { return false };
                let Ok(list) = value.get::<gdk::FileList>() else { return false };
                this.drop_files(list.files(), &folder, this.drop_action.get());
                true
            });
            scroll.add_controller(target);
        }
    }

    /// The menu key: the item menu next to the focused item.
    fn keyboard_menu(&self) {
        let selected = gtk::BitsetIter::init_first(&self.selection.selection()).map(|(_, p)| p);
        let widget = selected.and_then(|pos| self.bound.borrow().iter().find(|(_, b)| b.item.position() == pos).and_then(|(_, b)| b.item.child()));
        match widget {
            Some(w) => {
                let menu = self.item_menu();
                let (x, y) = (w.width() as f64 / 2.0, w.height() as f64 / 2.0);
                self.popup_menu(&menu, &w, x, y);
            }
            None => {
                let menu = self.background_menu();
                let view: gtk::Widget = match self.files.prefs.borrow().view {
                    ViewMode::Grid => self.grid.clone().upcast(),
                    ViewMode::List => self.list.clone().upcast(),
                };
                self.popup_menu(&menu, &view, 24.0, 24.0);
            }
        }
    }
}

/// A drop-target handler that returns an action.
fn cb_action(
    win: &Rc<Window>,
    f: impl Fn(&Rc<Window>, &gtk::DropTarget) -> gdk::DragAction + 'static,
) -> impl Fn(&gtk::DropTarget, f64, f64) -> gdk::DragAction + 'static {
    let weak = Rc::downgrade(win);
    move |t, _, _| match weak.upgrade() {
        Some(this) => f(&this, t),
        None => gdk::DragAction::empty(),
    }
}

fn same_filesystem(a: &gio::File, b: &gio::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (a.path().and_then(|p| std::fs::symlink_metadata(p).ok()), b.path().and_then(|p| std::fs::metadata(p).ok())) {
        (Some(x), Some(y)) => x.dev() == y.dev(),
        _ => false,
    }
}

/// "~/Documents/Work" instead of "/home/me/Documents/Work".
pub fn home_relative(path: &std::path::Path) -> String {
    let home = glib::home_dir();
    match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "Home".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}
