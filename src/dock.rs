// SPDX-License-Identifier: GPL-3.0-or-later
//! The dock: launcher button, pinned + running apps, clock and control-center button.

use gtk::prelude::*;
use gtk::{gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::apps;
use crate::{audio, status};
use crate::config::DockPosition;
use crate::layer::layer_window;
use crate::niri;
use crate::shell::Shell;

struct Item {
    app: Option<gio::AppInfo>,
    desktop_id: Option<String>,
    app_id: String,
    pinned: bool,
    windows: Vec<niri::Window>,
}

impl Item {
    fn name(&self) -> String {
        self.app.as_ref().map_or_else(|| self.app_id.clone(), |a| a.display_name().to_string())
    }
}

/// What the dock currently shows; used to skip rebuilds when nothing visible changed
/// (e.g. when only a window title changed).
type Signature = Vec<(String, bool, Vec<(u64, bool)>)>;

pub struct Dock {
    shell: Weak<Shell>,
    apps_box: gtk::Box,
    clock: gtk::Label,
    badge: gtk::Label,
    /// Network, Bluetooth, volume and battery icons in the status button.
    status_icons: [gtk::Image; 4],
    status_btn: gtk::Button,
    show_status: bool,
    signature: RefCell<Option<Signature>>,
    menu_open: Cell<bool>,
    refresh_pending: Cell<bool>,
    position: DockPosition,
    window: gtk::Window,
}

impl Dock {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let window = layer_window(&shell.app, "suave-dock", Layer::Top, KeyboardMode::None);
        let (icon_size, show_clock, position, show_status, show_tray) = {
            let cfg = shell.config.borrow();
            let d = &cfg.dock;
            (d.icon_size.clamp(16, 96), d.show_clock, d.position, d.show_status, d.show_tray)
        };
        let edge = match position {
            DockPosition::Bottom => Edge::Bottom,
            DockPosition::Top => Edge::Top,
            DockPosition::Left => Edge::Left,
            DockPosition::Right => Edge::Right,
        };
        window.set_anchor(edge, true);
        window.set_margin(edge, 8);
        window.auto_exclusive_zone_enable();
        let orientation =
            if position.is_vertical() { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };

        let bar = gtk::Box::new(orientation, 2);
        bar.add_css_class("suave-dock");
        if position.is_vertical() {
            bar.add_css_class("vertical");
        }

        // Launcher button.
        let launcher_btn = dock_button(&symbolic_content("view-app-grid-symbolic", icon_size));
        launcher_btn.set_tooltip_text(Some("Applications"));
        launcher_btn.connect_clicked(glib::clone!(
            #[weak]
            shell,
            move |_| shell.toggle_launcher()
        ));
        bar.append(&launcher_btn);
        bar.append(&separator());

        let apps_box = gtk::Box::new(orientation, 2);
        bar.append(&apps_box);
        bar.append(&separator());

        // System tray icons, with their own separator while there are any. (The box itself
        // stays shown: GTK doesn't tell screen readers about buttons added to a hidden box.)
        let tray_box = gtk::Box::new(orientation, 2);
        let tray_sep = separator();
        tray_sep.set_visible(false);
        bar.append(&tray_box);
        bar.append(&tray_sep);

        // Status button: clock + unread badge; opens the control center.
        let clock = gtk::Label::new(None);
        clock.add_css_class("suave-dock-clock");
        clock.set_visible(show_clock);
        let badge = gtk::Label::new(None);
        badge.add_css_class("suave-badge");
        badge.set_valign(gtk::Align::Center);
        badge.set_visible(false);
        let status = gtk::Box::new(orientation, 6);
        if position.is_vertical() {
            status.set_width_request(icon_size);
            clock.set_justify(gtk::Justification::Center);
            badge.set_halign(gtk::Align::Center);
        } else {
            status.set_height_request(icon_size + 7);
        }
        status.set_valign(gtk::Align::Center);
        let status_icons: [gtk::Image; 4] = std::array::from_fn(|_| {
            let image = gtk::Image::new();
            image.set_pixel_size(icon_size * 2 / 5);
            image.set_visible(false);
            image.add_css_class("suave-dock-status-icon");
            image
        });
        if show_status {
            let icons = gtk::Box::new(orientation, 4);
            icons.set_halign(gtk::Align::Center);
            icons.set_valign(gtk::Align::Center);
            for image in &status_icons {
                icons.append(image);
            }
            status.append(&icons);
        }
        if !show_clock && !show_status {
            let icon = gtk::Image::from_icon_name("preferences-system-symbolic");
            icon.set_pixel_size(icon_size * 11 / 20);
            status.append(&icon);
        }
        status.append(&clock);
        status.append(&badge);
        let status_btn = dock_button(&status);
        status_btn.set_tooltip_text(Some("Control Center"));
        status_btn.update_property(&[gtk::accessible::Property::Label("Control Center")]);
        status_btn.connect_clicked(glib::clone!(
            #[weak]
            shell,
            move |_| shell.toggle_control_center()
        ));
        bar.append(&status_btn.clone());

        window.set_child(Some(&bar));

        let dock = Rc::new(Self {
            shell: Rc::downgrade(shell),
            apps_box,
            clock,
            badge,
            status_icons,
            status_btn,
            show_status,
            signature: RefCell::new(None),
            menu_open: Cell::new(false),
            refresh_pending: Cell::new(false),
            position,
            window: window.clone(),
        });
        dock.tick_clock();
        dock.refresh();
        if show_tray {
            let weak = Rc::downgrade(&dock);
            shell.tray().attach(&tray_box, position, icon_size, move |any| {
                tray_sep.set_visible(any);
                if let Some(d) = weak.upgrade() {
                    d.shrink_to_fit();
                }
            });
        }
        let weak = Rc::downgrade(&dock);
        shell.status().connect_changed(move |snap| match weak.upgrade() {
            Some(d) => {
                d.show_status(snap);
                true
            }
            None => false,
        });
        dock.show_status(&shell.status().get());
        window.present();
        dock
    }

    fn show_status(&self, snap: &status::Snapshot) {
        let volume_icon = snap.volume.map(|v| audio::icon_name(Some(v)));
        let battery_icon = snap.battery_icon();
        let icons = [snap.network_icon(), snap.bluetooth_icon(), volume_icon, battery_icon.as_deref()];
        if self.show_status {
            for (image, icon) in self.status_icons.iter().zip(icons) {
                image.set_visible(icon.is_some());
                if let Some(icon) = icon {
                    image.set_icon_name(Some(icon));
                }
            }
        }
        // Tooltip: a short summary of everything.
        let mut lines = vec!["Control Center".to_string()];
        if snap.network_icon().is_some() {
            lines.push(snap.network_text());
        }
        let bt = &snap.bluetooth;
        if bt.available {
            lines.push(match (bt.powered, bt.connected.as_slice()) {
                (false, _) => "Bluetooth off".into(),
                (true, []) => "Bluetooth on".into(),
                (true, names) => format!("Bluetooth: {}", names.join(", ")),
            });
        }
        if let Some(v) = snap.volume {
            lines.push(if v.muted { "Volume muted".into() } else { format!("Volume {}%", (v.level * 100.0).round()) });
        }
        if let Some(b) = &snap.battery {
            let mut text = format!("Battery {}%", b.percent.round());
            if b.full {
                text.push_str(", full");
            } else if b.seconds_left > 0 {
                let left = status::duration_text(b.seconds_left);
                text.push_str(&if b.charging { format!(", full in {left}") } else { format!(", {left} left") });
            } else if b.charging {
                text.push_str(", charging");
            }
            lines.push(text);
        }
        self.status_btn.set_tooltip_text(Some(&lines.join("\n")));
        self.status_btn.update_property(&[gtk::accessible::Property::Description(&lines[1..].join(", "))]);
        self.shrink_to_fit();
    }

    fn tick_clock(self: &Rc<Self>) {
        let Some(shell) = self.shell.upgrade() else { return };
        let Ok(now) = glib::DateTime::now_local() else { return };
        let format = shell.config.borrow().dock.clock_format.clone();
        let text = now.format(&format).unwrap_or_default();
        if self.position.is_vertical() {
            // Stack "14:05" as "14" over "05" so the dock stays narrow.
            let stacked: Vec<&str> = text.split([':', ' ']).filter(|p| !p.is_empty()).collect();
            self.clock.set_text(&stacked.join("\n"));
        } else {
            self.clock.set_text(text.trim());
        }
        self.shrink_to_fit();
        let weak = Rc::downgrade(self);
        let wait = 60u32.saturating_sub(now.second() as u32).max(1);
        glib::timeout_add_seconds_local_once(wait, move || {
            if let Some(dock) = weak.upgrade() {
                dock.tick_clock();
            }
        });
    }

    /// Removes the dock from the screen (it's rebuilt when its settings change).
    pub fn destroy(&self) {
        self.window.destroy();
    }

    pub fn set_unread(&self, count: usize) {
        self.badge.set_visible(count > 0);
        self.badge.set_text(&count.min(99).to_string());
        self.shrink_to_fit();
    }

    /// Forces a rebuild even if nothing appears to have changed (e.g. icon theme change).
    pub fn invalidate(&self) {
        self.signature.replace(None);
    }

    fn collect_items(shell: &Shell) -> Vec<Item> {
        let cfg = shell.config.borrow();
        let apps = shell.apps.borrow();
        let mut items: Vec<Item> = cfg
            .pinned
            .iter()
            .filter_map(|id| {
                let app = apps::app_info(id)?; // skip uninstalled pins
                Some(Item {
                    app: Some(app),
                    desktop_id: Some(id.clone()),
                    app_id: id.trim_end_matches(".desktop").to_string(),
                    pinned: true,
                    windows: Vec::new(),
                })
            })
            .collect();

        for w in shell.windows.borrow().iter() {
            let desktop_id = apps.desktop_id_for(&w.app_id);
            let existing = items.iter_mut().find(|i| match (&desktop_id, &i.desktop_id) {
                (Some(a), Some(b)) => a == b,
                (None, None) => i.app_id == w.app_id,
                _ => false,
            });
            match existing {
                Some(item) => item.windows.push(w.clone()),
                None => items.push(Item {
                    app: desktop_id.as_deref().and_then(apps::app_info),
                    desktop_id,
                    app_id: w.app_id.clone(),
                    pinned: false,
                    windows: vec![w.clone()],
                }),
            }
        }
        items
    }

    pub fn refresh(self: &Rc<Self>) {
        if self.menu_open.get() {
            self.refresh_pending.set(true);
            return;
        }
        let Some(shell) = self.shell.upgrade() else { return };
        let items = Self::collect_items(&shell);

        let signature: Signature = items
            .iter()
            .map(|i| {
                let key = i.desktop_id.clone().unwrap_or_else(|| i.app_id.clone());
                (key, i.pinned, i.windows.iter().map(|w| (w.id, w.is_focused)).collect())
            })
            .collect();
        if self.signature.borrow().as_ref() == Some(&signature) {
            return;
        }
        self.signature.replace(Some(signature));

        crate::util::clear_box(&self.apps_box);
        let icon_size = shell.config.borrow().dock.icon_size;
        for item in items {
            self.apps_box.append(&self.item_button(item, icon_size));
        }
        self.apps_box.set_visible(self.apps_box.first_child().is_some());
        self.shrink_to_fit();
    }

    /// A GTK window grows to fit new content but never shrinks back on its own, so with
    /// fewer apps the dock would keep empty space. Asking for a tiny size makes GTK fall
    /// back to the smallest size the content needs.
    fn shrink_to_fit(&self) {
        self.window.set_default_size(1, 1);
    }

    fn item_button(self: &Rc<Self>, item: Item, icon_size: i32) -> gtk::Button {
        let image = apps::app_image(item.app.as_ref(), &item.app_id, icon_size);
        let dots = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        dots.set_halign(gtk::Align::Center);
        dots.set_height_request(4);
        for w in item.windows.iter().take(3) {
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dot.add_css_class("suave-dot");
            if w.is_focused {
                dot.add_css_class("focused");
            }
            dots.append(&dot);
        }
        let content = gtk::Box::new(gtk::Orientation::Vertical, 3);
        content.append(&image);
        content.append(&dots);

        let button = dock_button(&content);
        button.set_tooltip_text(Some(&item.name()));
        let item = Rc::new(item);

        button.connect_clicked(glib::clone!(
            #[strong]
            item,
            move |_| activate(&item)
        ));

        let middle = gtk::GestureClick::new();
        middle.set_button(2);
        middle.connect_pressed(glib::clone!(
            #[strong]
            item,
            move |_, _, _, _| {
                if let Some(app) = &item.app {
                    apps::launch(app);
                }
            }
        ));
        button.add_controller(middle);

        let right = gtk::GestureClick::new();
        right.set_button(3);
        right.connect_pressed(glib::clone!(
            #[weak(rename_to = dock)]
            self,
            #[weak]
            button,
            #[strong]
            item,
            move |_, _, _, _| dock.show_menu(&button, item.clone())
        ));
        button.add_controller(right);

        button
    }

    fn show_menu(self: &Rc<Self>, button: &gtk::Button, item: Rc<Item>) {
        let Some(shell) = self.shell.upgrade() else { return };
        let popover = gtk::Popover::new();
        popover.add_css_class("suave-popover");
        popover.set_position(match self.position {
            DockPosition::Bottom => gtk::PositionType::Top,
            DockPosition::Top => gtk::PositionType::Bottom,
            DockPosition::Left => gtk::PositionType::Right,
            DockPosition::Right => gtk::PositionType::Left,
        });
        popover.set_has_arrow(false);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let header = gtk::Label::new(Some(&item.name()));
        header.add_css_class("suave-heading");
        header.set_halign(gtk::Align::Start);
        header.set_margin_start(12);
        header.set_margin_end(12);
        header.set_margin_top(4);
        header.set_margin_bottom(4);
        list.append(&header);

        if item.windows.len() > 1 {
            for w in &item.windows {
                let title = if w.title.is_empty() { item.name() } else { w.title.clone() };
                let id = w.id;
                add_menu_entry(&list, &popover, &title, w.is_focused, move || niri::focus_window(id));
            }
            list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }

        if let Some(app) = item.app.clone() {
            add_menu_entry(&list, &popover, "New Window", false, move || apps::launch(&app));
        }
        if let Some(id) = item.desktop_id.clone() {
            let label = if item.pinned { "Unpin from Dock" } else { "Pin to Dock" };
            let pinned = item.pinned;
            let shell = Rc::downgrade(&shell);
            add_menu_entry(&list, &popover, label, false, move || {
                if let Some(shell) = shell.upgrade() {
                    shell.set_pinned(&id, !pinned);
                }
            });
        }
        if !item.windows.is_empty() {
            let ids: Vec<u64> = item.windows.iter().map(|w| w.id).collect();
            let label = if ids.len() > 1 { "Close All Windows" } else { "Close" };
            add_menu_entry(&list, &popover, label, false, move || {
                ids.iter().for_each(|id| niri::close_window(*id))
            });
        }

        popover.set_child(Some(&list));
        popover.set_parent(button);
        self.menu_open.set(true);
        popover.connect_closed(glib::clone!(
            #[weak(rename_to = dock)]
            self,
            move |popover| {
                // Unparent after the current event finishes; GTK dislikes it mid-signal.
                let popover = popover.clone();
                glib::idle_add_local_once(move || {
                    popover.unparent();
                    dock.menu_open.set(false);
                    if dock.refresh_pending.replace(false) {
                        dock.refresh();
                    }
                });
            }
        ));
        popover.popup();
    }
}

fn activate(item: &Item) {
    if item.windows.is_empty() {
        if let Some(app) = &item.app {
            apps::launch(app);
        }
        return;
    }
    // Focused already? Cycle to the app's next window. Otherwise focus its most recent one.
    let target = match item.windows.iter().position(|w| w.is_focused) {
        Some(i) => &item.windows[(i + 1) % item.windows.len()],
        None => item.windows.iter().max_by_key(|w| w.focus_serial).unwrap(),
    };
    niri::focus_window(target.id);
}

fn add_menu_entry(
    list: &gtk::Box,
    popover: &gtk::Popover,
    label: &str,
    bold: bool,
    action: impl Fn() + 'static,
) {
    let text = gtk::Label::new(Some(label));
    text.set_halign(gtk::Align::Start);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_max_width_chars(36);
    if bold {
        text.add_css_class("suave-heading");
    }
    let button = gtk::Button::new();
    button.add_css_class("suave-flat");
    button.set_child(Some(&text));
    button.connect_clicked(glib::clone!(
        #[weak]
        popover,
        move |_| {
            popover.popdown();
            action();
        }
    ));
    list.append(&button);
}

fn dock_button(child: &impl IsA<gtk::Widget>) -> gtk::Button {
    let button = gtk::Button::new();
    button.add_css_class("suave-dock-item");
    button.set_child(Some(child));
    button.set_valign(gtk::Align::Center);
    button
}

/// A symbolic icon sized to sit in line with full-color app icons.
fn symbolic_content(icon: &str, icon_size: i32) -> gtk::Box {
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(icon_size * 11 / 20);
    image.set_size_request(icon_size, icon_size);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 3);
    content.append(&image);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_height_request(4);
    content.append(&spacer);
    content
}

fn separator() -> gtk::Box {
    let sep = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep.add_css_class("suave-dock-sep");
    sep
}
