// SPDX-License-Identifier: GPL-3.0-or-later
//! The color editor: pick text, accent and menu colors with a color wheel.

use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use suave::color::Rgb;
use suave::config::{Colors, Config};
use suave::util::Throttle;

use crate::App;
use crate::color_wheel::{ColorWheel, Swatch};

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

pub struct ColorEditor {
    pub widget: gtk::Box,
    colors: RefCell<Colors>,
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

impl ColorEditor {
    pub fn new(app: &Rc<App>) -> Rc<Self> {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 14);
        widget.add_css_class("suave-row");

        let colors = Config::load().0.colors;
        let targets = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        targets.set_homogeneous(true);
        let mut target_swatches = Vec::new();
        let mut toggles: Vec<(Target, gtk::ToggleButton)> = Vec::new();
        for t in Target::ALL {
            let swatch = Swatch::new(t.get(&colors), 16);
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            content.set_halign(gtk::Align::Center);
            content.append(&swatch.widget);
            content.append(&gtk::Label::new(Some(t.label())));
            let toggle = gtk::ToggleButton::new();
            toggle.set_child(Some(&content));
            if let Some((_, first)) = toggles.first() {
                toggle.set_group(Some(first));
            }
            targets.append(&toggle);
            target_swatches.push((t, swatch));
            toggles.push((t, toggle));
        }
        widget.append(&targets);

        let body = gtk::Box::new(gtk::Orientation::Horizontal, 20);
        let wheel = ColorWheel::new(210);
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
        let reset = gtk::Button::with_label("Reset Colors");
        reset.set_halign(gtk::Align::Start);
        side.append(&reset);
        body.append(&side);
        widget.append(&body);

        let weak_app = Rc::downgrade(app);
        let apply = Throttle::new(60, move |colors: Colors| {
            if let Some(app) = weak_app.upgrade() {
                app.set_colors_live(&colors);
            }
            Config::update(|c| c.colors = colors);
        });

        let editor = Rc::new(Self {
            widget,
            colors: RefCell::new(colors),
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
                editor,
                move |b| {
                    if b.is_active() {
                        editor.select_target(t);
                    }
                }
            ));
        }
        let weak = Rc::downgrade(&editor);
        editor.wheel.connect_changed(move |rgb| {
            if let Some(e) = weak.upgrade() {
                e.color_picked(rgb, true);
            }
        });
        editor.lightness.connect_value_changed(glib::clone!(
            #[weak]
            editor,
            move |scale| {
                if !editor.updating.get() {
                    editor.wheel.set_value(scale.value());
                }
            }
        ));
        editor.hex.connect_activate(glib::clone!(
            #[weak]
            editor,
            move |entry| editor.hex_entered(&entry.text())
        ));
        editor.hex.connect_changed(glib::clone!(
            #[weak]
            editor,
            move |entry| {
                let text = entry.text();
                if !editor.updating.get() && text.trim_start_matches('#').len() == 6 {
                    editor.hex_entered(&text);
                }
            }
        ));
        reset.connect_clicked(glib::clone!(
            #[weak]
            editor,
            move |_| {
                editor.colors.replace(Colors::default());
                editor.apply.push(Colors::default());
                editor.select_target(editor.target.get());
            }
        ));
        editor.select_target(Target::Accent);
        editor
    }

    fn select_target(self: &Rc<Self>, target: Target) {
        self.target.set(target);
        let colors = self.colors.borrow().clone();
        self.show_color(target.get(&colors), true);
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
                #[weak(rename_to = editor)]
                self,
                move |_| {
                    editor.show_color(rgb, true);
                    editor.color_picked(rgb, false);
                }
            ));
            self.presets.append(&button);
        }
    }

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

    fn color_picked(&self, rgb: Rgb, from_wheel: bool) {
        if from_wheel {
            self.show_color(rgb, false);
        }
        let target = self.target.get();
        if let Some((_, swatch)) = self.target_swatches.iter().find(|(t, _)| *t == target) {
            swatch.set(rgb);
        }
        let mut colors = self.colors.borrow().clone();
        target.set(&mut colors, rgb);
        self.colors.replace(colors.clone());
        self.apply.push(colors);
    }
}
