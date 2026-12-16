// SPDX-License-Identifier: GPL-3.0-or-later
//! Accessibility: bigger text and pointer, high contrast and less movement. Text size and
//! the like go to the standard desktop settings (which GTK and browsers follow); pointer
//! size and window animations go to niri.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;

use suave::config::{Colors, Config};

use crate::widgets::{self, Group};
use crate::{App, Page};

/// The desktop's shared interface settings, if their schema is installed.
fn desktop_settings(schema: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    Some(gio::Settings::new(schema))
}

fn high_contrast_colors() -> Colors {
    Colors { text: "#ffffff".into(), accent: "#ffd60a".into(), background: "#000000".into() }
}

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Accessibility.title());
    let connected = widgets::niri_connection(app, &page);
    let interface = desktop_settings("org.gnome.desktop.interface");
    let cfg = Config::load().0;

    let seeing = Group::new(&page, "Seeing", None);
    if let Some(settings) = &interface {
        let sizes = [1.0, 1.15, 1.3, 1.5];
        let current = settings.double("text-scaling-factor");
        let selected = sizes.iter().position(|s| (s - current).abs() < 0.05).unwrap_or(0);
        let s = settings.clone();
        seeing.dropdown("Text size", None, &["Normal", "Large", "Larger", "Largest"], selected, move |i| {
            let _ = s.set_double("text-scaling-factor", sizes[i]);
        });
    }
    let cursors = [24u32, 32, 48, 64];
    let current = cfg.niri.cursor_size.unwrap_or(24);
    let pointer = seeing.dropdown(
        "Pointer size",
        Some("Apps opened from now on use the new size"),
        &["Normal", "Large", "Larger", "Largest"],
        widgets::index_of(&cursors, &current, 0),
        glib::clone!(
            #[weak]
            app,
            #[strong]
            interface,
            move |i| {
                app.save_niri(|c| c.niri.cursor_size = Some(cursors[i]));
                if let Some(s) = &interface {
                    let _ = s.set_int("cursor-size", cursors[i] as i32);
                }
            }
        ),
    );
    pointer.set_sensitive(connected);
    seeing.switch(
        "High contrast",
        Some("White on black with a bright highlight. Turning it off brings your colors back."),
        cfg.colors_before_contrast.is_some(),
        glib::clone!(
            #[weak]
            app,
            #[strong]
            interface,
            move |on| {
                let cfg = app.save(|c| {
                    if on {
                        c.colors_before_contrast.get_or_insert_with(|| c.colors.clone());
                        c.colors = high_contrast_colors();
                    } else if let Some(before) = c.colors_before_contrast.take() {
                        c.colors = before;
                    }
                });
                app.set_colors_live(&cfg.colors);
                if let Some(s) = desktop_settings("org.gnome.desktop.a11y.interface") {
                    let _ = s.set_boolean("high-contrast", on);
                }
                if let Some(s) = &interface {
                    let _ = s.set_string("color-scheme", "prefer-dark");
                }
            }
        ),
    );

    let moving = Group::new(&page, "Movement", None);
    let still = moving.switch(
        "Reduce motion",
        Some("Turns off window and app animations. Also makes slow computers feel quicker."),
        cfg.niri.animations == Some(false),
        glib::clone!(
            #[weak]
            app,
            #[strong]
            interface,
            move |on| {
                app.save_niri(|c| c.niri.animations = on.then_some(false));
                if let Some(s) = &interface {
                    let _ = s.set_boolean("enable-animations", !on);
                }
            }
        ),
    );
    still.set_sensitive(connected);
    if interface.is_none() {
        page.append(&widgets::dim_label(
            "Text size needs the desktop settings schemas (package “gsettings-desktop-schemas”).",
        ));
    }
    page.upcast()
}
