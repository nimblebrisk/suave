// SPDX-License-Identifier: GPL-3.0-or-later
//! On-screen display for volume and brightness keys.

use gtk::glib;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::config::{OsdConfig, OsdPosition};
use crate::layer::layer_window;

pub struct Osd {
    app: gtk::Application,
    window: RefCell<Option<(gtk::Window, gtk::Image, gtk::ProgressBar, gtk::Label)>>,
    /// Bumped on every show, so only the latest timeout hides the popup.
    generation: Cell<u64>,
}

impl Osd {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        Rc::new(Self { app: app.clone(), window: RefCell::default(), generation: Cell::new(0) })
    }

    fn widgets(&self) -> (gtk::Window, gtk::Image, gtk::ProgressBar, gtk::Label) {
        if let Some(w) = self.window.borrow().as_ref() {
            return w.clone();
        }
        let window = layer_window(&self.app, "suave-osd", Layer::Overlay, KeyboardMode::None);
        window.set_exclusive_zone(-1); // don't move for the dock
        let bar_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        bar_box.add_css_class("suave-osd");
        bar_box.set_can_target(false);
        let icon = gtk::Image::new();
        icon.set_pixel_size(22);
        let bar = gtk::ProgressBar::new();
        bar.set_hexpand(true);
        bar.set_valign(gtk::Align::Center);
        bar.set_width_request(200);
        let value = gtk::Label::new(None);
        value.add_css_class("suave-osd-value");
        value.set_width_chars(4);
        value.set_xalign(1.0);
        bar_box.append(&icon);
        bar_box.append(&bar);
        bar_box.append(&value);
        window.set_child(Some(&bar_box));
        let w = (window, icon, bar, value);
        self.window.replace(Some(w.clone()));
        w
    }

    /// Shows `level` (0.0 – 1.0) with an icon for a moment.
    pub fn show(self: &Rc<Self>, cfg: &OsdConfig, icon: &str, level: f64, muted: bool) {
        if !cfg.enabled {
            return;
        }
        let (window, image, bar, value) = self.widgets();
        image.set_icon_name(Some(icon));
        bar.set_fraction(level.clamp(0.0, 1.0));
        bar.set_sensitive(!muted);
        value.set_text(&if muted { "Off".into() } else { format!("{:.0}%", level * 100.0) });

        for edge in [Edge::Top, Edge::Bottom] {
            window.set_anchor(edge, false);
        }
        match cfg.position {
            OsdPosition::Top => {
                window.set_anchor(Edge::Top, true);
                window.set_margin(Edge::Top, 60);
            }
            OsdPosition::Bottom => {
                window.set_anchor(Edge::Bottom, true);
                window.set_margin(Edge::Bottom, 90);
            }
            OsdPosition::Center => {}
        }
        window.set_visible(true);

        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let weak = Rc::downgrade(self);
        let timeout = cfg.timeout_ms.clamp(500, 10_000) as u64;
        glib::timeout_add_local_once(std::time::Duration::from_millis(timeout), move || {
            if let Some(osd) = weak.upgrade()
                && osd.generation.get() == generation
                && let Some((window, ..)) = osd.window.borrow().as_ref()
            {
                window.set_visible(false);
            }
        });
    }
}
