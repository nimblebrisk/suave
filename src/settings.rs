// SPDX-License-Identifier: GPL-3.0-or-later
//! Appearance settings: pick text, accent and menu colors with a color wheel.

use gtk::glib;
use gtk::prelude::*;
use gtk4_layer_shell::KeyboardMode;
use std::cell::Cell;
use std::rc::{Rc, Weak};

use crate::color::Rgb;
use crate::color_wheel::{ColorWheel, Swatch};
use crate::config::Colors;
use crate::layer::popup_panel;
use crate::shell::Shell;
use crate::util::Throttle;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Text,
    Accent,
    Background,
}

impl Target {
    const ALL: [Target; 3] = [Target::Text, Target::Accent, Target::Background];

    fn label(self) -> &'static str {
        match self {
            Target::Text => "Text",
            Target::Accent => "Accent",
            Target::Background => "Menus",
        }
    }

    fn get(self, c: &Colors) -> Rgb {
        match self {
            Target::Text => c.text(),
            Target::Accent => c.accent(),
            Target::Background => c.background(),
        }
    }

    fn set(self, c: &mut Colors, rgb: Rgb) {
        let hex = rgb.to_hex();
        match self {
            Target::Text => c.text = hex,
            Target::Accent => c.accent = hex,
            Target::Background => c.background = hex,
        }
    }

    fn presets(self) -> &'static [&'static str] {
        match self {
            Target::Text => &["#ffffff", "#e6e7ee", "#c0caf5", "#cdd6f4", "#eceff4", "#ebdbb2", "#4c4f69", "#1f2328", "#000000"],
            Target::Accent => &[
                "#7aa2f7", "#89b4fa", "#bb9af7", "#f5c2e7", "#f7768e", "#ff9e64", "#e0af68", "#9ece6a", "#73daca", "#7dcfff",
                "#88c0d0", "#d79921",
            ],
            Target::Background => &["#1c1d24", "#11111b", "#1e1e2e", "#1a1b26", "#24283b", "#2e3440", "#282828", "#000000", "#eff1f5", "#fafafa"],
        }
    }
}

pub struct Settings {
    shell: Weak<Shell>,
    window: gtk::Window,
    wheel: Rc<ColorWheel>,
    lightness: gtk::Scale,
    hex: gtk::Entry,
    presets: gtk::FlowBox,
    target: Cell<Target>,
    target_swatches: Vec<(Target, Swatch)>,
    /// True while we update widgets from code, so they don't feed back into the colors.
    updating: Cell<bool>,
    apply: Throttle<Colors>,
}

impl Settings {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 14);
        panel.add_css_class("suave-panel");
        panel.set_width_request(540);
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Center);
        panel.set_vexpand(true);

        let title = gtk::Label::new(Some("Appearance"));
        title.add_css_class("suave-title");
        title.set_halign(gtk::Align::Start);
        panel.append(&title);
        let subtitle = gtk::Label::new(Some("Choose what to color, then pick from the wheel. Changes apply instantly."));
        subtitle.add_css_class("suave-dim");
        subtitle.add_css_class("suave-small");
        subtitle.set_halign(gtk::Align::Start);
        subtitle.set_wrap(true);
        subtitle.set_xalign(0.0);
        panel.append(&subtitle);

        // Target selector.
        let targets = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        targets.set_homogeneous(true);
        let colors = shell.config.borrow().colors.clone();
        let mut target_swatches = Vec::new();
        let mut toggles: Vec<(Target, gtk::ToggleButton)> = Vec::new();
        for t in Target::ALL {
            let swatch = Swatch::new(t.get(&colors), 16);
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            content.set_halign(gtk::Align::Center);
            content.append(&swatch.widget);
            content.append(&gtk::Label::new(Some(t.label())));
            let toggle = gtk::ToggleButton::new();
            toggle.add_css_class("suave-btn");
            toggle.set_child(Some(&content));
            if let Some((_, first)) = toggles.first() {
                toggle.set_group(Some(first));
            }
            targets.append(&toggle);
            target_swatches.push((t, swatch));
            toggles.push((t, toggle));
        }
        panel.append(&targets);

        // Wheel + controls.
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 20);
        let wheel = ColorWheel::new(230);
        body.append(&wheel.area);

        let side = gtk::Box::new(gtk::Orientation::Vertical, 8);
        side.set_hexpand(true);
        side.set_valign(gtk::Align::Center);
        let heading = |text: &str| {
            let l = gtk::Label::new(Some(text));
            l.add_css_class("suave-dim");
            l.add_css_class("suave-small");
            l.set_halign(gtk::Align::Start);
            l
        };
        side.append(&heading("Lightness"));
        let lightness = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
        lightness.set_draw_value(false);
        side.append(&lightness);
        side.append(&heading("Hex"));
        let hex = gtk::Entry::new();
        hex.set_max_length(7);
        side.append(&hex);
        side.append(&heading("Presets"));
        let presets = gtk::FlowBox::new();
        presets.set_selection_mode(gtk::SelectionMode::None);
        presets.set_max_children_per_line(6);
        presets.set_min_children_per_line(6);
        presets.set_homogeneous(true);
        side.append(&presets);
        body.append(&side);
        panel.append(&body);

        // Footer.
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let reset = gtk::Button::with_label("Reset to Defaults");
        reset.add_css_class("suave-btn");
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        let done = gtk::Button::with_label("Done");
        done.add_css_class("suave-btn");
        done.add_css_class("suave-suggested");
        footer.append(&reset);
        footer.append(&spacer);
        footer.append(&done);
        panel.append(&footer);

        let (window, _) = popup_panel(&shell.app, "suave-settings", KeyboardMode::OnDemand, &panel);

        let weak_shell = Rc::downgrade(shell);
        let apply = Throttle::new(30, move |colors: Colors| {
            if let Some(shell) = weak_shell.upgrade() {
                shell.set_colors(colors);
            }
        });

        let settings = Rc::new(Self {
            shell: Rc::downgrade(shell),
            window,
            wheel,
            lightness,
            hex,
            presets,
            target: Cell::new(Target::Accent),
            target_swatches,
            updating: Cell::new(false),
            apply,
        });

        for (t, toggle) in &toggles {
            let t = *t;
            toggle.set_active(t == Target::Accent);
            toggle.connect_toggled(glib::clone!(
                #[weak]
                settings,
                move |b| {
                    if b.is_active() {
                        settings.select_target(t);
                    }
                }
            ));
        }

        let weak = Rc::downgrade(&settings);
        settings.wheel.connect_changed(move |rgb| {
            if let Some(s) = weak.upgrade() {
                s.color_picked(rgb, true);
            }
        });

        settings.lightness.connect_value_changed(glib::clone!(
            #[weak]
            settings,
            move |scale| {
                if !settings.updating.get() {
                    settings.wheel.set_value(scale.value());
                }
            }
        ));

        settings.hex.connect_activate(glib::clone!(
            #[weak]
            settings,
            move |entry| settings.hex_entered(&entry.text())
        ));
        settings.hex.connect_changed(glib::clone!(
            #[weak]
            settings,
            move |entry| {
                // Apply as soon as a full 6-digit color is typed.
                let text = entry.text();
                if !settings.updating.get() && text.trim_start_matches('#').len() == 6 {
                    settings.hex_entered(&text);
                }
            }
        ));

        reset.connect_clicked(glib::clone!(
            #[weak]
            settings,
            move |_| {
                if let Some(shell) = settings.shell.upgrade() {
                    shell.set_colors(Colors::default());
                    settings.select_target(settings.target.get());
                }
            }
        ));

        done.connect_clicked(glib::clone!(
            #[weak]
            settings,
            move |_| settings.window.set_visible(false)
        ));

        // Save whenever the panel closes (Done, Escape or click outside).
        settings.window.connect_visible_notify(glib::clone!(
            #[weak]
            settings,
            move |w| {
                if !w.is_visible()
                    && let Some(shell) = settings.shell.upgrade()
                {
                    shell.save_config();
                }
            }
        ));

        settings.select_target(Target::Accent);
        settings
    }

    fn colors(&self) -> Colors {
        self.shell.upgrade().map(|s| s.config.borrow().colors.clone()).unwrap_or_default()
    }

    fn select_target(self: &Rc<Self>, target: Target) {
        self.target.set(target);
        let colors = self.colors();
        let rgb = target.get(&colors);
        self.show_color(rgb, true);
        for (t, swatch) in &self.target_swatches {
            swatch.set(t.get(&colors));
        }

        self.presets.remove_all();
        for hex in target.presets() {
            let Some(rgb) = Rgb::from_hex(hex) else { continue };
            let swatch = Swatch::new(rgb, 22);
            let button = gtk::Button::new();
            button.add_css_class("suave-flat");
            button.add_css_class("suave-round");
            button.set_tooltip_text(Some(hex));
            button.set_child(Some(&swatch.widget));
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = settings)]
                self,
                move |_| {
                    settings.show_color(rgb, true);
                    settings.color_picked(rgb, false);
                }
            ));
            self.presets.append(&button);
        }
    }

    /// Puts a color into the wheel/slider/entry without treating it as a user edit.
    fn show_color(&self, rgb: Rgb, update_wheel: bool) {
        self.updating.set(true);
        if update_wheel {
            self.wheel.set_rgb(rgb);
        }
        self.lightness.set_value(self.wheel.value());
        if !self.hex.has_focus() || update_wheel {
            self.hex.set_text(&rgb.to_hex());
        }
        self.updating.set(false);
    }

    fn hex_entered(&self, text: &str) {
        if let Some(rgb) = Rgb::from_hex(text) {
            self.updating.set(true);
            self.wheel.set_rgb(rgb);
            self.lightness.set_value(self.wheel.value());
            self.updating.set(false);
            self.color_picked(rgb, false);
        }
    }

    /// The user chose a color for the current target.
    fn color_picked(&self, rgb: Rgb, from_wheel: bool) {
        if from_wheel {
            self.show_color(rgb, false);
        }
        let target = self.target.get();
        if let Some((_, swatch)) = self.target_swatches.iter().find(|(t, _)| *t == target) {
            swatch.set(rgb);
        }
        let mut colors = self.colors();
        target.set(&mut colors, rgb);
        // Update the config right away; restyling is throttled for smooth dragging.
        if let Some(shell) = self.shell.upgrade() {
            shell.config.borrow_mut().colors = colors.clone();
        }
        self.apply.push(colors);
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    pub fn hide(&self) {
        self.window.set_visible(false);
    }

    pub fn show(self: &Rc<Self>) {
        self.select_target(self.target.get());
        self.window.present();
    }
}
