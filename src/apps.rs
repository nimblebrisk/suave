// SPDX-License-Identifier: GPL-3.0-or-later
//! Installed applications (from .desktop files) and matching windows to them.

use gtk::gio;
use gtk::prelude::*;
use std::collections::HashMap;

pub struct Apps {
    /// Visible apps, sorted by name.
    pub list: Vec<gio::AppInfo>,
    /// Lowercased window app_id → desktop file ID.
    by_key: HashMap<String, String>,
}

impl Apps {
    pub fn load() -> Self {
        let mut list: Vec<gio::AppInfo> = gio::AppInfo::all()
            .into_iter()
            .filter(|a| a.should_show())
            .collect();
        list.sort_by_cached_key(|a| a.display_name().to_lowercase());

        let mut by_key = HashMap::new();
        for app in gio::AppInfo::all() {
            let Some(id) = app.id() else { continue };
            let id = id.to_string();
            let stem = id.trim_end_matches(".desktop").to_lowercase();
            if let Some(desktop) = app.downcast_ref::<gio_unix::DesktopAppInfo>()
                && let Some(class) = desktop.startup_wm_class()
            {
                by_key.entry(class.to_lowercase()).or_insert_with(|| id.clone());
            }
            // "org.gnome.Nautilus" should also match an app_id of "nautilus".
            if let Some(last) = stem.rsplit('.').next() {
                by_key.entry(last.to_string()).or_insert_with(|| id.clone());
            }
            if let Some(name) = app.executable().as_deref().and_then(|e| e.file_name()) {
                by_key
                    .entry(name.to_string_lossy().to_lowercase())
                    .or_insert_with(|| id.clone());
            }
            // Exact desktop-ID stems win over the looser matches above.
            by_key.insert(stem, id);
        }
        Self { list, by_key }
    }

    /// Finds the desktop file for a window's app_id.
    pub fn desktop_id_for(&self, app_id: &str) -> Option<String> {
        if app_id.is_empty() {
            return None;
        }
        let key = app_id.to_lowercase();
        self.by_key
            .get(&key)
            .or_else(|| self.by_key.get(key.rsplit('.').next()?))
            .cloned()
    }
}

pub fn app_info(desktop_id: &str) -> Option<gio::AppInfo> {
    gio_unix::DesktopAppInfo::new(desktop_id).map(|d| d.upcast())
}

/// Launches an app with a Wayland activation token so it gets focus.
pub fn launch(app: &gio::AppInfo) {
    let ctx = gtk::gdk::Display::default().map(|d| d.app_launch_context());
    if let Err(e) = app.launch(&[], ctx.as_ref()) {
        eprintln!("suave: failed to launch {}: {e}", app.display_name());
    }
}

/// Icon widget for an app, with a generic fallback.
pub fn app_image(app: Option<&gio::AppInfo>, app_id: &str, size: i32) -> gtk::Image {
    let image = match app.and_then(|a| a.icon()) {
        Some(icon) => gtk::Image::from_gicon(&icon),
        None => {
            let theme = gtk::IconTheme::for_display(&gtk::gdk::Display::default().unwrap());
            if !app_id.is_empty() && theme.has_icon(app_id) {
                gtk::Image::from_icon_name(app_id)
            } else {
                gtk::Image::from_icon_name("application-x-executable")
            }
        }
    };
    image.set_pixel_size(size);
    image
}
