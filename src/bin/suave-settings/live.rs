// SPDX-License-Identifier: GPL-3.0-or-later
//! Keeping pages in step with system services without blocking the window.
//!
//! `ObjectCache` reads everything a service exports in one background call when a page opens,
//! then applies the service's change signals to its copy. Nothing is polled, and no call ever
//! waits on the service while the window is drawing.
//!
//! `KeyedList` shows a list of rows that follows changing data by updating rows in place.
//! Rebuilding a list on every change is slow and makes the page jump while scrolling.

use gtk::gio;
use gtk::glib::{self, Variant};
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use suave::dbus::{self, Objects};

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

pub struct ObjectCache {
    bus: gio::DBusConnection,
    service: &'static str,
    /// Where the service's ObjectManager lives.
    root: &'static str,
    objects: RefCell<Objects>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
    /// Bursts of signals (e.g. signal strengths) become one update after this long.
    delay_ms: u64,
    timer: RefCell<Option<glib::SourceId>>,
    /// Counts fetches, so a reply that a newer fetch replaced is ignored.
    generation: Cell<u64>,
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ObjectCache {
    pub fn new(bus: &gio::DBusConnection, service: &'static str, root: &'static str, delay_ms: u64) -> Rc<Self> {
        Rc::new(Self {
            bus: bus.clone(),
            service,
            root,
            objects: RefCell::default(),
            subscriptions: RefCell::default(),
            delay_ms,
            timer: RefCell::default(),
            generation: Cell::new(0),
            on_change: RefCell::default(),
        })
    }

    /// `f` runs (soon) after the objects change.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.on_change.replace(Some(Rc::new(f)));
    }

    pub fn objects(&self) -> std::cell::Ref<'_, Objects> {
        self.objects.borrow()
    }

    /// Starts following the service: subscribes to its signals, then reads everything once.
    pub fn start(self: &Rc<Self>) {
        if self.subscriptions.borrow().is_empty() {
            let weak = Rc::downgrade(self);
            let changed = self.bus.subscribe_to_signal(
                Some(self.service),
                Some(PROPERTIES),
                Some("PropertiesChanged"),
                None,
                None,
                gio::DBusSignalFlags::NONE,
                move |s| {
                    if let Some(cache) = weak.upgrade() {
                        cache.properties_changed(s.object_path, s.parameters);
                    }
                },
            );
            let weak = Rc::downgrade(self);
            let objects = self.bus.subscribe_to_signal(
                Some(self.service),
                Some(OBJECT_MANAGER),
                None,
                Some(self.root),
                None,
                gio::DBusSignalFlags::NONE,
                move |s| {
                    if let Some(cache) = weak.upgrade() {
                        cache.interfaces_changed(s.signal_name, s.parameters);
                    }
                },
            );
            self.subscriptions.replace(vec![changed, objects]);
        }
        // The subscriptions above go out first, so no change between the two is missed.
        self.refetch();
    }

    /// Stops following the service (the page left the screen).
    pub fn stop(&self) {
        self.subscriptions.borrow_mut().clear();
        if let Some(id) = self.timer.take() {
            id.remove();
        }
    }

    /// Reads everything again: after an action, in case a service doesn't signal it.
    pub fn refetch(self: &Rc<Self>) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let weak = Rc::downgrade(self);
        dbus::call_async(&self.bus, self.service, self.root, OBJECT_MANAGER, "GetManagedObjects", None, 10_000, move |r| {
            let Some(cache) = weak.upgrade() else { return };
            if cache.generation.get() != generation {
                return;
            }
            match r.map(|v| dbus::parse_objects(&v.child_value(0))) {
                Ok(Some(objects)) => {
                    cache.objects.replace(objects);
                    cache.notify_now();
                }
                Ok(None) => eprintln!("suave-settings: unexpected reply from {}", cache.service),
                Err(e) => eprintln!("suave-settings: couldn't read {}: {}", cache.service, dbus::error_text(&e)),
            }
        });
    }

    fn properties_changed(self: &Rc<Self>, path: &str, params: &Variant) {
        let Some((iface, changed, invalidated)) = params.get::<(String, HashMap<String, Variant>, Vec<String>)>() else { return };
        {
            let mut objects = self.objects.borrow_mut();
            // Ignore objects we don't know yet; InterfacesAdded or the next fetch brings them.
            let Some(props) = objects.get_mut(path).and_then(|o| o.get_mut(&iface)) else { return };
            props.extend(changed);
            for name in invalidated {
                props.remove(&name);
            }
        }
        self.notify_soon();
    }

    fn interfaces_changed(self: &Rc<Self>, signal: &str, params: &Variant) {
        {
            let mut objects = self.objects.borrow_mut();
            match signal {
                "InterfacesAdded" => {
                    let Some((path, ifaces)) = params.get::<(glib::variant::ObjectPath, HashMap<String, HashMap<String, Variant>>)>() else {
                        return;
                    };
                    objects.entry(path.as_str().to_string()).or_default().extend(ifaces);
                }
                "InterfacesRemoved" => {
                    let Some((path, ifaces)) = params.get::<(glib::variant::ObjectPath, Vec<String>)>() else { return };
                    if let Some(object) = objects.get_mut(path.as_str()) {
                        for iface in ifaces {
                            object.remove(&iface);
                        }
                        if object.is_empty() {
                            objects.remove(path.as_str());
                        }
                    }
                }
                _ => return,
            }
        }
        self.notify_soon();
    }

    fn notify_soon(self: &Rc<Self>) {
        if self.timer.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(self.delay_ms), move || {
            if let Some(cache) = weak.upgrade() {
                cache.timer.replace(None);
                cache.notify_now();
            }
        });
        self.timer.replace(Some(id));
    }

    fn notify_now(&self) {
        let f = self.on_change.borrow().clone();
        if let Some(f) = f {
            f();
        }
    }
}

/// A row of a `KeyedList`: icon, title, optional subtitle, and room for buttons at the end.
pub struct ListRow {
    pub root: gtk::Box,
    icon: gtk::Image,
    title: gtk::Label,
    subtitle: gtk::Label,
}

impl ListRow {
    pub fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        root.add_css_class("suave-row");
        let icon = gtk::Image::new();
        root.append(&icon);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(None);
        title.set_xalign(0.0);
        title.set_wrap(true);
        text.append(&title);
        let subtitle = crate::widgets::dim_label("");
        subtitle.add_css_class("suave-small");
        subtitle.set_visible(false);
        text.append(&subtitle);
        root.append(&text);
        Self { root, icon, title, subtitle }
    }

    // Setters skip unchanged values, so an update that changes nothing costs nothing.

    pub fn set_icon(&self, name: &str) {
        if self.icon.icon_name().as_deref() != Some(name) {
            self.icon.set_icon_name(Some(name));
        }
    }

    pub fn set_title(&self, text: &str) {
        set_text(&self.title, text);
    }

    pub fn set_subtitle(&self, text: Option<&str>) {
        set_text(&self.subtitle, text.unwrap_or(""));
        set_visible(&self.subtitle, text.is_some());
    }
}

pub fn set_text(label: &gtk::Label, text: &str) {
    if label.label() != text {
        label.set_label(text);
    }
}

pub fn set_button_label(button: &gtk::Button, text: &str) {
    if button.label().as_deref() != Some(text) {
        button.set_label(text);
    }
}

pub fn set_visible(widget: &impl IsA<gtk::Widget>, visible: bool) {
    if widget.is_visible() != visible {
        widget.set_visible(visible);
    }
}

/// Rows that follow a list of items: matched by key, updated in place, and only moved when the
/// order changes. A note ("Wi-Fi is off") can stand in for the rows.
pub struct KeyedList<R> {
    pub widget: gtk::Box,
    rows_box: gtk::Box,
    note: gtk::Label,
    rows: RefCell<Vec<(String, Rc<R>)>>,
}

impl<R: AsRef<gtk::Widget>> KeyedList<R> {
    pub fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let rows_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let note_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        note_row.add_css_class("suave-row");
        let note = gtk::Label::new(None);
        note.set_xalign(0.0);
        note.set_wrap(true);
        note_row.append(&note);
        note_row.set_visible(false);
        widget.append(&note_row);
        widget.append(&rows_box);
        Self { widget, rows_box, note, rows: RefCell::default() }
    }

    /// Shows `text` instead of the rows (`None`: show the rows).
    pub fn set_note(&self, text: Option<&str>) {
        if let Some(t) = text {
            set_text(&self.note, t);
        }
        if let Some(row) = self.note.parent() {
            set_visible(&row, text.is_some());
        }
        set_visible(&self.rows_box, text.is_none());
    }

    /// Makes the rows match `items`: `create` makes a row for a new key, `update` brings a row
    /// up to date with its item.
    pub fn sync<T>(&self, items: &[T], key: impl Fn(&T) -> String, create: impl Fn(&T) -> R, update: impl Fn(&R, &T)) {
        let mut old: HashMap<String, Rc<R>> = self.rows.take().into_iter().collect();
        let mut rows = Vec::with_capacity(items.len());
        for item in items {
            let k = key(item);
            if rows.iter().any(|(existing, _)| *existing == k) {
                continue; // Duplicate key: keep the first.
            }
            let row = old.remove(&k).unwrap_or_else(|| Rc::new(create(item)));
            update(&row, item);
            rows.push((k, row));
        }
        for row in old.values() {
            self.rows_box.remove(row.as_ref().as_ref());
        }
        // Put rows in order, touching only those out of place.
        let mut previous: Option<gtk::Widget> = None;
        for (_, row) in &rows {
            let widget: &gtk::Widget = row.as_ref().as_ref();
            if widget.parent().is_none() {
                self.rows_box.insert_child_after(widget, previous.as_ref());
            } else if widget.prev_sibling() != previous {
                self.rows_box.reorder_child_after(widget, previous.as_ref());
            }
            previous = Some(widget.clone());
        }
        self.rows.replace(rows);
    }
}
