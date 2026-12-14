// SPDX-License-Identifier: GPL-3.0-or-later
//! Control center: clock, volume, brightness and notification history.

use gtk::glib;
use gtk::prelude::*;
use gtk4_layer_shell::KeyboardMode;
use std::cell::Cell;
use std::rc::{Rc, Weak};

use crate::audio;
use crate::config::NightLightSchedule;
use crate::power;
use crate::status::{NetKind, Snapshot};
use crate::brightness::{self, Backlight};
use crate::layer::popup_panel;
use crate::notifications::build_card;
use crate::shell::Shell;
use crate::util::{Throttle, clear_box, icon_button};

/// A quick-toggle tile: icon, title and a line of state ("HomeNet", "Off", ...).
struct Tile {
    button: gtk::Button,
    icon: gtk::Image,
    subtitle: gtk::Label,
}

impl Tile {
    fn new(title: &str, icon: &str) -> Tile {
        let image = gtk::Image::from_icon_name(icon);
        image.add_css_class("suave-tile-icon");
        let name = gtk::Label::new(Some(title));
        name.add_css_class("suave-tile-title");
        name.set_halign(gtk::Align::Start);
        let subtitle = gtk::Label::new(None);
        subtitle.add_css_class("suave-tile-subtitle");
        subtitle.set_halign(gtk::Align::Start);
        subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
        subtitle.set_max_width_chars(14);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_valign(gtk::Align::Center);
        text.append(&name);
        text.append(&subtitle);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&image);
        row.append(&text);
        let button = gtk::Button::new();
        button.add_css_class("suave-tile");
        button.set_child(Some(&row));
        button.set_hexpand(true);
        button.update_property(&[gtk::accessible::Property::Label(title)]);
        Tile { button, icon: image, subtitle }
    }

    fn set(&self, on: bool, icon: &str, subtitle: &str) {
        if on {
            self.button.add_css_class("suave-on");
        } else {
            self.button.remove_css_class("suave-on");
        }
        self.icon.set_icon_name(Some(icon));
        self.subtitle.set_text(subtitle);
        self.button.set_tooltip_text(Some(&format!("{subtitle}\nRight-click for settings")));
    }
}

pub struct ControlCenter {
    shell: Weak<Shell>,
    wifi: Tile,
    bluetooth: Tile,
    night_light: Tile,
    power_mode: Tile,
    window: gtk::Window,
    clock: gtk::Label,
    date: gtk::Label,
    volume_scale: gtk::Scale,
    volume_button: gtk::Button,
    volume_label: gtk::Label,
    volume_row: gtk::Box,
    muted: Cell<bool>,
    brightness_scale: gtk::Scale,
    brightness_label: gtk::Label,
    backlight: Option<Rc<Backlight>>,
    dnd_switch: gtk::Switch,
    list: gtk::Box,
    clear_button: gtk::Button,
    /// True while we set slider values ourselves, so we don't echo them back.
    updating: Cell<bool>,
}

fn slider_row(icon: &gtk::Widget, scale: &gtk::Scale, value: &gtk::Label) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    scale.set_hexpand(true);
    scale.set_draw_value(false);
    value.set_width_chars(4);
    value.set_xalign(1.0);
    value.add_css_class("suave-dim");
    value.add_css_class("suave-small");
    row.append(icon);
    row.append(scale);
    row.append(value);
    row
}

impl ControlCenter {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
        panel.add_css_class("suave-panel");
        panel.set_width_request(380);
        panel.set_halign(gtk::Align::End);
        panel.set_valign(gtk::Align::End);
        panel.set_vexpand(true);
        panel.set_margin_end(12);
        panel.set_margin_bottom(12);
        panel.set_margin_top(12);

        // Header: clock + date, settings button.
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let clock_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        clock_box.set_hexpand(true);
        let clock = gtk::Label::new(None);
        clock.add_css_class("suave-clock-big");
        clock.set_halign(gtk::Align::Start);
        let date = gtk::Label::new(None);
        date.add_css_class("suave-dim");
        date.set_halign(gtk::Align::Start);
        clock_box.append(&clock);
        clock_box.append(&date);
        header.append(&clock_box);
        let settings_btn = icon_button("preferences-system-symbolic", &["suave-btn", "suave-round"]);
        settings_btn.set_valign(gtk::Align::Center);
        settings_btn.set_tooltip_text(Some("Settings"));
        settings_btn.connect_clicked(glib::clone!(
            #[weak]
            shell,
            move |_| shell.open_settings(None)
        ));
        header.append(&settings_btn);
        let power_btn = icon_button("system-shutdown-symbolic", &["suave-btn", "suave-round"]);
        power_btn.set_valign(gtk::Align::Center);
        power_btn.set_tooltip_text(Some("Power Off / Log Out"));
        power_btn.connect_clicked(glib::clone!(
            #[weak]
            shell,
            move |_| shell.show_power_menu()
        ));
        header.append(&power_btn);
        panel.append(&header);

        // Quick toggles, two per row.
        let wifi = Tile::new("Wi-Fi", "network-wireless-signal-excellent-symbolic");
        let bluetooth = Tile::new("Bluetooth", "bluetooth-symbolic");
        let night_light = Tile::new("Night Light", "night-light-symbolic");
        let power_mode = Tile::new("Power Mode", "power-profile-balanced-symbolic");
        let tiles = gtk::Grid::new();
        tiles.set_column_spacing(8);
        tiles.set_row_spacing(8);
        tiles.set_column_homogeneous(true);
        tiles.attach(&wifi.button, 0, 0, 1, 1);
        tiles.attach(&bluetooth.button, 1, 0, 1, 1);
        tiles.attach(&night_light.button, 0, 1, 1, 1);
        tiles.attach(&power_mode.button, 1, 1, 1, 1);
        panel.append(&tiles);

        // Sliders.
        let sliders = gtk::Box::new(gtk::Orientation::Vertical, 10);
        sliders.add_css_class("suave-card");

        let volume_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        let volume_button = icon_button("audio-volume-high-symbolic", &["suave-flat", "suave-round"]);
        volume_button.set_tooltip_text(Some("Mute"));
        let volume_label = gtk::Label::new(None);
        let volume_row = slider_row(volume_button.upcast_ref(), &volume_scale, &volume_label);
        sliders.append(&volume_row);

        let backlight = Backlight::find().map(Rc::new);
        let brightness_scale = gtk::Scale::with_range(
            gtk::Orientation::Horizontal,
            brightness::MIN_FRACTION * 100.0,
            100.0,
            1.0,
        );
        let brightness_label = gtk::Label::new(None);
        let sun = gtk::Image::from_icon_name("display-brightness-symbolic");
        sun.set_margin_start(6);
        sun.set_margin_end(6);
        let brightness_row = slider_row(sun.upcast_ref(), &brightness_scale, &brightness_label);
        brightness_row.set_visible(backlight.is_some());
        sliders.append(&brightness_row);
        panel.append(&sliders);

        // Notifications header.
        let notif_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = gtk::Label::new(Some("Notifications"));
        title.add_css_class("suave-heading");
        title.set_hexpand(true);
        title.set_halign(gtk::Align::Start);
        notif_header.append(&title);
        let dnd_label = gtk::Label::new(Some("Do not disturb"));
        dnd_label.add_css_class("suave-dim");
        dnd_label.add_css_class("suave-small");
        notif_header.append(&dnd_label);
        let dnd_switch = gtk::Switch::new();
        dnd_switch.set_valign(gtk::Align::Center);
        dnd_switch.set_active(shell.config.borrow().notifications.do_not_disturb);
        notif_header.append(&dnd_switch);
        let clear_button = icon_button("edit-clear-all-symbolic", &["suave-flat", "suave-round"]);
        clear_button.set_tooltip_text(Some("Clear all"));
        notif_header.append(&clear_button);
        panel.append(&notif_header);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(420);
        scroll.set_min_content_height(80);
        scroll.set_child(Some(&list));
        panel.append(&scroll);

        let (window, _root) = popup_panel(&shell.app, "suave-control-center", KeyboardMode::OnDemand, &panel);

        let cc = Rc::new(Self {
            shell: Rc::downgrade(shell),
            wifi,
            bluetooth,
            night_light,
            power_mode,
            window,
            clock,
            date,
            volume_scale,
            volume_button,
            volume_label,
            volume_row,
            muted: Cell::new(false),
            brightness_scale,
            brightness_label,
            backlight,
            dnd_switch,
            list,
            clear_button,
            updating: Cell::new(false),
        });
        cc.connect_signals();
        cc.connect_tiles();
        cc.refresh_notifications();
        let weak = Rc::downgrade(&cc);
        shell.status().connect_changed(move |snap| match weak.upgrade() {
            Some(cc) => {
                cc.update_status_tiles(snap);
                true
            }
            None => false,
        });
        cc.update_status_tiles(&shell.status().get());
        cc
    }

    fn connect_signals(self: &Rc<Self>) {
        let volume_throttle = Throttle::new(40, audio::set_level);
        self.volume_scale.connect_value_changed(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |scale| {
                let value = scale.value();
                cc.volume_label.set_text(&format!("{value:.0}%"));
                if cc.updating.get() {
                    return;
                }
                if cc.muted.replace(false) {
                    audio::set_muted(false);
                }
                cc.update_volume_icon(value / 100.0);
                volume_throttle.push(value / 100.0);
                cc.tell_status_volume();
            }
        ));

        self.volume_button.connect_clicked(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |_| {
                let muted = !cc.muted.get();
                cc.muted.set(muted);
                audio::set_muted(muted);
                cc.update_volume_icon(cc.volume_scale.value() / 100.0);
                cc.tell_status_volume();
            }
        ));

        if let Some(backlight) = self.backlight.clone() {
            let throttle = Throttle::new(40, move |v: f64| backlight.set(v));
            self.brightness_scale.connect_value_changed(glib::clone!(
                #[weak(rename_to = cc)]
                self,
                move |scale| {
                    let value = scale.value();
                    cc.brightness_label.set_text(&format!("{value:.0}%"));
                    if !cc.updating.get() {
                        throttle.push(value / 100.0);
                    }
                }
            ));
        }

        self.dnd_switch.connect_active_notify(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |switch| {
                if cc.updating.get() {
                    return;
                }
                if let Some(shell) = cc.shell.upgrade() {
                    let on = switch.is_active();
                    shell.update_config(|c| c.notifications.do_not_disturb = on);
                    if on {
                        shell.notifications().hide_all_popups();
                    }
                }
            }
        ));

        self.clear_button.connect_clicked(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |_| {
                if let Some(shell) = cc.shell.upgrade() {
                    shell.notifications().clear_all();
                }
            }
        ));
    }

    fn connect_tiles(self: &Rc<Self>) {
        // Right-click: the matching Suave Settings page.
        for (tile, page) in [(&self.wifi, "network"), (&self.bluetooth, "network"), (&self.night_light, "display"), (&self.power_mode, "power")] {
            let click = gtk::GestureClick::new();
            click.set_button(3);
            let weak = self.shell.clone();
            click.connect_released(move |_, _, _, _| {
                if let Some(shell) = weak.upgrade() {
                    shell.open_settings(Some(page));
                }
            });
            tile.button.add_controller(click);
        }
        self.wifi.button.connect_clicked(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |_| {
                let Some(shell) = cc.shell.upgrade() else { return };
                let on = !shell.status().get().network.wifi_enabled;
                let weak = Rc::downgrade(&cc);
                shell.status().set_wifi(on, move |r| {
                    if let (Err(e), Some(cc)) = (r, weak.upgrade()) {
                        cc.wifi.subtitle.set_text(&e);
                    }
                });
            }
        ));
        self.bluetooth.button.connect_clicked(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |_| {
                let Some(shell) = cc.shell.upgrade() else { return };
                let on = !shell.status().get().bluetooth.powered;
                let weak = Rc::downgrade(&cc);
                shell.status().set_bluetooth(on, move |r| {
                    if let (Err(e), Some(cc)) = (r, weak.upgrade()) {
                        cc.bluetooth.subtitle.set_text(&e);
                    }
                });
            }
        ));
        self.night_light.button.connect_clicked(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |_| {
                let Some(shell) = cc.shell.upgrade() else { return };
                shell.update_config(|c| c.night_light.enabled = !c.night_light.enabled);
                cc.update_night_light();
            }
        ));
        self.power_mode.button.connect_clicked(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |_| {
                let modes = power::power_modes();
                let Some(next) = modes.next().cloned() else {
                    if let Some(shell) = cc.shell.upgrade() {
                        shell.open_settings(Some("power"));
                    }
                    return;
                };
                cc.power_mode.subtitle.set_text("Switching…");
                let weak = Rc::downgrade(&cc);
                power::set_power_mode(&next, &modes, move |r| {
                    if let Some(cc) = weak.upgrade() {
                        cc.update_power_mode();
                        if let Err(e) = r {
                            cc.power_mode.subtitle.set_text(&e);
                        }
                    }
                });
            }
        ));
    }

    /// Shows the slider's volume in the dock right away.
    fn tell_status_volume(&self) {
        if let Some(shell) = self.shell.upgrade() {
            let v = audio::Volume { level: self.volume_scale.value() / 100.0, muted: self.muted.get() };
            shell.status().set_volume(Some(v));
        }
    }

    fn update_status_tiles(&self, snap: &Snapshot) {
        let n = &snap.network;
        self.wifi.button.set_visible(n.kind != NetKind::Unavailable);
        let wifi_text = match n.kind {
            _ if !n.wifi_enabled => "Off".to_string(),
            NetKind::Wifi | NetKind::Connecting => n.name.clone(),
            NetKind::Wired => "On (using cable)".into(),
            _ => "Not connected".into(),
        };
        let wifi_icon = if !n.wifi_enabled {
            "network-wireless-disabled-symbolic"
        } else if n.kind == NetKind::Wifi {
            snap.network_icon().unwrap_or("network-wireless-signal-excellent-symbolic")
        } else {
            "network-wireless-signal-excellent-symbolic"
        };
        self.wifi.set(n.wifi_enabled, wifi_icon, &wifi_text);
        let b = &snap.bluetooth;
        self.bluetooth.button.set_visible(b.available);
        let bt_text = match (b.powered, b.connected.as_slice()) {
            (false, _) => "Off".to_string(),
            (true, []) => "On".into(),
            (true, [one]) => one.clone(),
            (true, many) => format!("{} devices", many.len()),
        };
        self.bluetooth.set(b.powered, if b.powered { "bluetooth-active-symbolic" } else { "bluetooth-disabled-symbolic" }, &bt_text);
    }

    fn update_night_light(&self) {
        let Some(shell) = self.shell.upgrade() else { return };
        let nl = shell.config.borrow().night_light.clone();
        let text = match (nl.enabled, nl.schedule) {
            (false, _) => "Off".to_string(),
            (true, NightLightSchedule::Always) => "On".into(),
            (true, _) => format!("{} – {}", nl.start, nl.end),
        };
        self.night_light.set(nl.enabled, "night-light-symbolic", &text);
    }

    fn update_power_mode(&self) {
        let modes = power::power_modes();
        let usable = modes.modes.iter().filter(|m| m.unavailable.is_none()).count();
        self.power_mode.button.set_visible(usable > 1);
        let icon = format!("power-profile-{}-symbolic", modes.active);
        self.power_mode.set(modes.active != "balanced", &icon, power::profile_label(&modes.active));
    }

    fn update_volume_icon(&self, level: f64) {
        let v = audio::Volume { level, muted: self.muted.get() };
        self.volume_button.set_icon_name(audio::icon_name(Some(v)));
        self.volume_button.set_tooltip_text(Some(if v.muted { "Unmute" } else { "Mute" }));
    }

    /// Re-reads volume and brightness from the system.
    fn sync_system_state(&self) {
        self.updating.set(true);
        match audio::get() {
            Some(v) => {
                self.volume_row.set_sensitive(true);
                self.muted.set(v.muted);
                self.volume_scale.set_value((v.level * 100.0).min(100.0));
                self.volume_label.set_text(&format!("{:.0}%", v.level * 100.0));
                self.update_volume_icon(v.level);
            }
            None => {
                self.volume_row.set_sensitive(false);
                self.volume_label.set_text("—");
            }
        }
        if let Some(b) = &self.backlight {
            let v = b.get() * 100.0;
            self.brightness_scale.set_value(v);
            self.brightness_label.set_text(&format!("{v:.0}%"));
        }
        self.updating.set(false);

        if let Ok(now) = glib::DateTime::now_local() {
            let format = self
                .shell
                .upgrade()
                .map_or_else(|| "%H:%M".to_string(), |s| s.config.borrow().dock.clock_format.clone());
            self.clock.set_text(now.format(&format).unwrap_or_default().trim());
            self.date.set_text(&now.format("%A, %B %e").unwrap_or_default());
        }
    }

    pub fn refresh_notifications(self: &Rc<Self>) {
        let Some(shell) = self.shell.upgrade() else { return };
        let notifications = shell.notifications();
        clear_box(&self.list);

        if let Some(err) = notifications.error.borrow().as_ref() {
            let label = gtk::Label::new(Some(err));
            label.set_wrap(true);
            label.set_xalign(0.0);
            label.add_css_class("suave-dim");
            label.add_css_class("suave-card");
            self.list.append(&label);
        }

        let items = notifications.items();
        self.clear_button.set_sensitive(!items.is_empty());
        if items.is_empty() {
            let empty = gtk::Label::new(Some("No notifications"));
            empty.add_css_class("suave-dim");
            empty.set_margin_top(24);
            empty.set_margin_bottom(24);
            self.list.append(&empty);
        }
        for n in items {
            let card = build_card(notifications, &n, false);
            card.add_css_class("suave-card");
            self.list.append(&card);
        }
    }

    /// Shows a do-not-disturb change made elsewhere (e.g. in Suave Settings).
    pub fn sync_dnd(&self) {
        let Some(shell) = self.shell.upgrade() else { return };
        let on = shell.config.borrow().notifications.do_not_disturb;
        self.updating.set(true);
        self.dnd_switch.set_active(on);
        self.updating.set(false);
    }

    /// Shows a volume change made with the keyboard while the panel is open.
    pub fn sync_volume(&self, v: audio::Volume) {
        if !self.is_visible() {
            return;
        }
        self.updating.set(true);
        self.muted.set(v.muted);
        self.volume_scale.set_value((v.level * 100.0).min(100.0));
        self.update_volume_icon(v.level);
        self.updating.set(false);
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    pub fn hide(&self) {
        self.window.set_visible(false);
    }

    pub fn show(&self) {
        self.sync_system_state();
        self.update_night_light();
        self.update_power_mode();
        if let Some(shell) = self.shell.upgrade() {
            shell.notifications().hide_all_popups();
            shell.notifications().mark_read();
        }
        self.window.present();
    }
}
