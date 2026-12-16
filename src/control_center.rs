// SPDX-License-Identifier: GPL-3.0-or-later
//! Control center: quick toggles, media, sound (volume, microphone, devices), brightness,
//! screenshots and notification history.

use gtk::glib;
use gtk::prelude::*;
use gtk4_layer_shell::KeyboardMode;
use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::audio;
use crate::media::MediaCard;
use crate::niri::{self, Screenshot};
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
    keep_awake: Tile,
    tiles: gtk::Grid,
    window: gtk::Window,
    clock: gtk::Label,
    date: gtk::Label,
    volume_scale: gtk::Scale,
    volume_button: gtk::Button,
    volume_label: gtk::Label,
    volume_row: gtk::Box,
    muted: Cell<bool>,
    mic_scale: gtk::Scale,
    mic_button: gtk::Button,
    mic_label: gtk::Label,
    mic_row: gtk::Box,
    mic_muted: Cell<bool>,
    devices_button: gtk::ToggleButton,
    devices: gtk::ScrolledWindow,
    devices_list: gtk::Box,
    media: Rc<MediaCard>,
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
        let clipboard_btn = icon_button("edit-paste-symbolic", &["suave-btn", "suave-round"]);
        clipboard_btn.set_valign(gtk::Align::Center);
        clipboard_btn.set_tooltip_text(Some("Clipboard History (Super+Alt+V)"));
        clipboard_btn.update_property(&[gtk::accessible::Property::Label("Clipboard History")]);
        clipboard_btn.connect_clicked(glib::clone!(
            #[weak]
            shell,
            move |_| shell.toggle_clipboard()
        ));
        header.append(&clipboard_btn);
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
        let keep_awake = Tile::new("Keep Awake", "weather-clear-night-symbolic");
        let tiles = gtk::Grid::new();
        tiles.set_column_spacing(8);
        tiles.set_row_spacing(8);
        tiles.set_column_homogeneous(true);
        tiles.attach(&wifi.button, 0, 0, 1, 1);
        tiles.attach(&bluetooth.button, 1, 0, 1, 1);
        tiles.attach(&night_light.button, 0, 1, 1, 1);
        tiles.attach(&power_mode.button, 1, 1, 1, 1);
        tiles.attach(&keep_awake.button, 0, 2, 2, 1);
        panel.append(&tiles);

        // Shown only while there are updates to install.
        let update_label = gtk::Label::new(None);
        update_label.set_xalign(0.0);
        update_label.set_hexpand(true);
        let update_button = gtk::Button::with_label("Update");
        update_button.add_css_class("suave-btn");
        let update_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        update_row.add_css_class("suave-card");
        update_row.append(&gtk::Image::from_icon_name("software-update-available-symbolic"));
        update_row.append(&update_label);
        update_row.append(&update_button);
        update_row.set_visible(false);
        panel.append(&update_row);
        let weak = Rc::downgrade(shell);
        update_button.connect_clicked(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.hide_panels();
                if let Err(e) = shell.updates().install() {
                    shell.notifications().post(crate::notifications::Post { summary: e, ..Default::default() });
                }
            }
        });
        shell.updates().connect_changed(move |count| {
            update_row.set_visible(count > 0);
            update_label.set_text(&if count == 1 { "1 update available".into() } else { format!("{count} updates available") });
        });

        // Music and videos (hidden while nothing plays).
        let media = MediaCard::new(shell.media(), false);
        panel.append(&media.root);

        // Sliders.
        let sliders = gtk::Box::new(gtk::Orientation::Vertical, 10);
        sliders.add_css_class("suave-card");
        // The device button and its stand-in on the other rows take the same width.
        let ends = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);

        let volume_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        volume_scale.update_property(&[gtk::accessible::Property::Label("Volume")]);
        let volume_button = icon_button("audio-volume-high-symbolic", &["suave-flat", "suave-round"]);
        volume_button.set_tooltip_text(Some("Mute"));
        let volume_label = gtk::Label::new(None);
        let volume_row = slider_row(volume_button.upcast_ref(), &volume_scale, &volume_label);
        let devices_button = gtk::ToggleButton::new();
        devices_button.set_icon_name("pan-down-symbolic");
        devices_button.add_css_class("suave-flat");
        devices_button.add_css_class("suave-round");
        devices_button.set_valign(gtk::Align::Center);
        devices_button.set_tooltip_text(Some("Sound devices"));
        devices_button.update_property(&[gtk::accessible::Property::Label("Sound devices")]);
        ends.add_widget(&devices_button);
        volume_row.append(&devices_button);
        sliders.append(&volume_row);

        // Outputs and inputs to choose from, under the volume.
        let devices_list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        devices_list.add_css_class("suave-devices");
        // Scrolls past a few devices, so a long list can't push the panel off the screen.
        // Hidden outright when folded (a Revealer without animation keeps the list's space).
        let devices = gtk::ScrolledWindow::new();
        devices.set_hscrollbar_policy(gtk::PolicyType::Never);
        devices.set_propagate_natural_height(true);
        devices.set_max_content_height(240);
        devices.set_child(Some(&devices_list));
        devices.set_visible(false);
        sliders.append(&devices);

        let mic_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        mic_scale.update_property(&[gtk::accessible::Property::Label("Microphone volume")]);
        let mic_button = icon_button("audio-input-microphone-symbolic", &["suave-flat", "suave-round"]);
        mic_button.set_tooltip_text(Some("Mute microphone"));
        let mic_label = gtk::Label::new(None);
        let mic_row = slider_row(mic_button.upcast_ref(), &mic_scale, &mic_label);
        let mic_end = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        ends.add_widget(&mic_end);
        mic_row.append(&mic_end);
        mic_row.set_visible(false);
        sliders.append(&mic_row);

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
        brightness_scale.update_property(&[gtk::accessible::Property::Label("Brightness")]);
        let brightness_row = slider_row(sun.upcast_ref(), &brightness_scale, &brightness_label);
        let brightness_end = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        ends.add_widget(&brightness_end);
        brightness_row.append(&brightness_end);
        brightness_row.set_visible(backlight.is_some());
        sliders.append(&brightness_row);
        panel.append(&sliders);

        // Screenshots, taken by niri (saved to its screenshot folder and copied).
        let shots = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        shots.add_css_class("suave-screenshots");
        let camera = gtk::Image::from_icon_name("camera-photo-symbolic");
        camera.add_css_class("suave-dim");
        camera.set_margin_start(4);
        camera.set_margin_end(4);
        camera.set_tooltip_text(Some("Screenshot"));
        shots.append(&camera);
        let kinds = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        kinds.set_homogeneous(true);
        kinds.set_hexpand(true);
        for (kind, icon, label, tip) in [
            (Screenshot::Area, "selection-mode-symbolic", "Area", "Screenshot of an area (or press Space in it for the whole screen)"),
            (Screenshot::Screen, "video-display-symbolic", "Screen", "Screenshot of the screen"),
            (Screenshot::Window, "focus-windows-symbolic", "Window", "Screenshot of the active window"),
        ] {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            content.set_halign(gtk::Align::Center);
            content.append(&gtk::Image::from_icon_name(icon));
            content.append(&gtk::Label::new(Some(label)));
            let button = gtk::Button::new();
            button.add_css_class("suave-btn");
            button.add_css_class("suave-shot");
            button.set_child(Some(&content));
            button.set_tooltip_text(Some(tip));
            button.update_property(&[gtk::accessible::Property::Label(&format!("Screenshot: {label}"))]);
            button.connect_clicked(glib::clone!(
                #[weak]
                shell,
                move |_| {
                    // Out of the picture first: wait for the panel to leave the screen.
                    shell.control_center().hide();
                    glib::timeout_add_local_once(Duration::from_millis(250), move || niri::screenshot(kind));
                }
            ));
            kinds.append(&button);
        }
        shots.append(&kinds);
        panel.append(&shots);

        // Screen recording; the dock shows the button that stops it.
        let records = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        records.add_css_class("suave-screenshots");
        let film = gtk::Image::from_icon_name("media-record-symbolic");
        film.add_css_class("suave-dim");
        film.set_margin_start(4);
        film.set_margin_end(4);
        film.set_tooltip_text(Some("Screen recording"));
        records.append(&film);
        let kinds = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        kinds.set_homogeneous(true);
        kinds.set_hexpand(true);
        for (area, label) in [(true, "Record Area"), (false, "Record Screen")] {
            let button = gtk::Button::with_label(label);
            button.add_css_class("suave-btn");
            button.add_css_class("suave-shot");
            button.connect_clicked(glib::clone!(
                #[weak]
                shell,
                move |_| {
                    shell.control_center().hide();
                    let activity = shell.activity().clone();
                    glib::timeout_add_local_once(Duration::from_millis(250), move || activity.record(area));
                }
            ));
            kinds.append(&button);
        }
        records.append(&kinds);
        panel.append(&records);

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
            keep_awake,
            tiles,
            window,
            clock,
            date,
            volume_scale,
            volume_button,
            volume_label,
            volume_row,
            muted: Cell::new(false),
            mic_scale,
            mic_button,
            mic_label,
            mic_row,
            mic_muted: Cell::new(false),
            devices_button,
            devices,
            devices_list,
            media,
            brightness_scale,
            brightness_label,
            backlight,
            dnd_switch,
            list,
            clear_button,
            updating: Cell::new(false),
        });
        cc.connect_signals();
        cc.connect_sound();
        cc.connect_tiles();
        // The progress bar only moves while the panel is open.
        cc.window.connect_visible_notify(glib::clone!(
            #[weak]
            cc,
            move |w| {
                cc.media.set_ticking(w.is_visible());
                // An auto-hiding dock stays on screen while the panel is open.
                if let Some(shell) = cc.shell.upgrade() {
                    shell.each_dock(|d| d.update_hidden());
                }
            }
        ));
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
        cc.update_keep_awake();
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

    fn connect_sound(self: &Rc<Self>) {
        let mic_throttle = Throttle::new(40, audio::set_mic_level);
        self.mic_scale.connect_value_changed(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |scale| {
                let value = scale.value();
                cc.mic_label.set_text(&format!("{value:.0}%"));
                if cc.updating.get() {
                    return;
                }
                if cc.mic_muted.replace(false) {
                    audio::set_mic_muted(false);
                }
                cc.update_mic_icon(value / 100.0);
                mic_throttle.push(value / 100.0);
            }
        ));
        self.mic_button.connect_clicked(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |_| {
                let muted = !cc.mic_muted.get();
                cc.mic_muted.set(muted);
                audio::set_mic_muted(muted);
                cc.update_mic_icon(cc.mic_scale.value() / 100.0);
            }
        ));
        self.devices_button.connect_toggled(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |b| {
                let open = b.is_active();
                b.set_icon_name(if open { "pan-up-symbolic" } else { "pan-down-symbolic" });
                cc.devices.set_visible(open);
                if open {
                    cc.load_devices();
                } else {
                    // Folded away: give back the room the list took.
                    cc.window.set_default_size(1, 1);
                }
            }
        ));
    }

    /// Lists outputs and inputs; clicking one makes it the default.
    fn load_devices(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        audio::devices_async(move |devices| {
            let Some(cc) = weak.upgrade() else { return };
            crate::util::clear_box(&cc.devices_list);
            let Some(devices) = devices else {
                let none = gtk::Label::new(Some("No sound devices found"));
                none.add_css_class("suave-dim");
                none.add_css_class("suave-small");
                cc.devices_list.append(&none);
                return;
            };
            for (title, list, output) in [("Output", &devices.outputs, true), ("Input", &devices.inputs, false)] {
                if list.is_empty() {
                    continue;
                }
                let heading = gtk::Label::new(Some(title));
                heading.add_css_class("suave-dim");
                heading.add_css_class("suave-small");
                heading.set_halign(gtk::Align::Start);
                heading.set_margin_start(8);
                heading.set_margin_top(4);
                cc.devices_list.append(&heading);
                for device in list {
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                    row.append(&gtk::Image::from_icon_name(device.icon_name(output)));
                    let name = gtk::Label::new(Some(&device.name));
                    name.set_hexpand(true);
                    name.set_xalign(0.0);
                    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    row.append(&name);
                    let check = gtk::Image::from_icon_name("object-select-symbolic");
                    check.set_opacity(if device.is_default { 1.0 } else { 0.0 });
                    row.append(&check);
                    let button = gtk::Button::new();
                    button.add_css_class("suave-flat");
                    button.add_css_class("suave-device");
                    if device.is_default {
                        button.add_css_class("suave-on");
                    }
                    button.set_child(Some(&row));
                    button.set_tooltip_text(Some(&device.name));
                    button.update_property(&[gtk::accessible::Property::Label(&device.name)]);
                    let id = device.id;
                    button.connect_clicked(glib::clone!(
                        #[weak]
                        cc,
                        move |_| {
                            audio::set_default(id);
                            // Show the new device's volume and the new check mark.
                            glib::timeout_add_local_once(Duration::from_millis(250), move || {
                                cc.sync_sound();
                                cc.load_devices();
                            });
                        }
                    ));
                    cc.devices_list.append(&button);
                }
            }
        });
    }

    fn update_mic_icon(&self, level: f64) {
        let v = audio::Volume { level, muted: self.mic_muted.get() };
        self.mic_button.set_icon_name(audio::mic_icon_name(Some(v)));
        self.mic_button.set_tooltip_text(Some(if v.muted { "Unmute microphone" } else { "Mute microphone" }));
    }

    fn connect_tiles(self: &Rc<Self>) {
        // Right-click: the matching Suave Settings page.
        for (tile, page) in [(&self.wifi, "network"), (&self.bluetooth, "network"), (&self.night_light, "display"), (&self.power_mode, "power"), (&self.keep_awake, "power")] {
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
        self.keep_awake.button.connect_clicked(glib::clone!(
            #[weak(rename_to = cc)]
            self,
            move |_| {
                let Some(shell) = cc.shell.upgrade() else { return };
                shell.set_awake(!shell.awake());
                cc.update_keep_awake();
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

    fn update_keep_awake(&self) {
        let on = self.shell.upgrade().is_some_and(|s| s.awake());
        let icon = if on { "weather-clear-symbolic" } else { "weather-clear-night-symbolic" };
        self.keep_awake.set(on, icon, if on { "Screen stays on" } else { "Off" });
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
        self.arrange_tiles();
    }

    /// Closes the gaps left by tiles this computer doesn't have.
    fn arrange_tiles(&self) {
        let shown: Vec<&gtk::Button> = [&self.wifi, &self.bluetooth, &self.night_light, &self.power_mode, &self.keep_awake]
            .into_iter()
            .map(|t| &t.button)
            .filter(|b| b.get_visible())
            .collect();
        while let Some(child) = self.tiles.first_child() {
            self.tiles.remove(&child);
        }
        for (i, button) in shown.iter().enumerate() {
            // A last tile on its own takes the whole row.
            let width = if i % 2 == 0 && i + 1 == shown.len() { 2 } else { 1 };
            self.tiles.attach(*button, (i % 2) as i32, (i / 2) as i32, width, 1);
        }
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
        self.arrange_tiles();
    }

    fn update_volume_icon(&self, level: f64) {
        let v = audio::Volume { level, muted: self.muted.get() };
        self.volume_button.set_icon_name(audio::icon_name(Some(v)));
        self.volume_button.set_tooltip_text(Some(if v.muted { "Unmute" } else { "Mute" }));
    }

    /// Re-reads volume and microphone from the system.
    fn sync_sound(&self) {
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
        let mic = audio::mic_get();
        self.mic_row.set_visible(mic.is_some());
        if let Some(v) = mic {
            self.mic_muted.set(v.muted);
            self.mic_scale.set_value((v.level * 100.0).min(100.0));
            self.mic_label.set_text(&format!("{:.0}%", v.level * 100.0));
            self.update_mic_icon(v.level);
        }
        self.updating.set(false);
        if let Some(shell) = self.shell.upgrade() {
            shell.status().set_volume(audio::get());
        }
    }

    /// Re-reads sound, brightness and the time.
    fn sync_system_state(&self) {
        self.sync_sound();
        self.updating.set(true);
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

    /// Shows a microphone change made with the keyboard while the panel is open.
    pub fn sync_mic(&self, v: audio::Volume) {
        if !self.is_visible() {
            return;
        }
        self.updating.set(true);
        self.mic_muted.set(v.muted);
        self.mic_scale.set_value((v.level * 100.0).min(100.0));
        self.update_mic_icon(v.level);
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
        // Opens with the device list folded away (changed before it's on screen).
        self.devices_button.set_active(false);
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
