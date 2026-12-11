// SPDX-License-Identifier: GPL-3.0-or-later
//! User configuration, stored as TOML in `$XDG_CONFIG_HOME/suave/config.toml`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::color::Rgb;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// GTK renderer: "cairo" (CPU, lightest on old GPUs), "gl", "vulkan" or "auto".
    pub renderer: String,
    /// Desktop file IDs pinned to the dock, in order (e.g. "firefox.desktop").
    pub pinned: Vec<String>,
    pub colors: Colors,
    pub dock: DockConfig,
    pub notifications: NotificationConfig,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Colors {
    pub text: String,
    pub accent: String,
    /// Background of the dock, menus and panels.
    pub background: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DockConfig {
    pub icon_size: i32,
    pub show_clock: bool,
    /// strftime-style format, e.g. "%H:%M" (24h) or "%l:%M %p" (12h).
    pub clock_format: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationConfig {
    /// How long popups stay on screen, in milliseconds.
    pub timeout_ms: u32,
    /// How many notifications the control center remembers.
    pub max_history: usize,
    pub do_not_disturb: bool,
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            text: "#e6e7ee".into(),
            accent: "#7aa2f7".into(),
            background: "#1c1d24".into(),
        }
    }
}

impl Colors {
    pub fn text(&self) -> Rgb {
        Rgb::from_hex(&self.text).unwrap_or(Rgb::new(0.9, 0.9, 0.93))
    }
    pub fn accent(&self) -> Rgb {
        Rgb::from_hex(&self.accent).unwrap_or(Rgb::new(0.48, 0.64, 0.97))
    }
    pub fn background(&self) -> Rgb {
        Rgb::from_hex(&self.background).unwrap_or(Rgb::new(0.11, 0.11, 0.14))
    }
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            icon_size: 40,
            show_clock: true,
            clock_format: "%H:%M".into(),
        }
    }
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            timeout_ms: 5000,
            max_history: 50,
            do_not_disturb: false,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            renderer: "cairo".into(),
            pinned: Vec::new(),
            colors: Colors::default(),
            dock: DockConfig::default(),
            notifications: NotificationConfig::default(),
        }
    }
}

/// Apps offered as initial pins, if installed.
const DEFAULT_PIN_CANDIDATES: &[&str] = &[
    "org.gnome.Nautilus.desktop",
    "thunar.desktop",
    "pcmanfm.desktop",
    "firefox.desktop",
    "chromium.desktop",
    "foot.desktop",
    "Alacritty.desktop",
    "kitty.desktop",
    "org.wezfurlong.wezterm.desktop",
];

impl Config {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
            });
        base.join("suave").join("config.toml")
    }

    /// Loads the config. Returns `(config, existed)`; a missing or broken file yields defaults.
    pub fn load() -> (Self, bool) {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str(&text) {
                Ok(cfg) => (cfg, true),
                Err(e) => {
                    eprintln!("suave: {} is invalid, using defaults: {e}", path.display());
                    (Self::default(), true)
                }
            },
            Err(_) => {
                let pinned = DEFAULT_PIN_CANDIDATES
                    .iter()
                    .filter(|id| gio_unix::DesktopAppInfo::new(id).is_some())
                    .map(|id| id.to_string())
                    .collect();
                (Self { pinned, ..Self::default() }, false)
            }
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let text = toml::to_string_pretty(self)?;
            // Write atomically so a crash never leaves a half-written config.
            let tmp = path.with_extension("toml.tmp");
            std::fs::write(&tmp, text)?;
            std::fs::rename(&tmp, &path)?;
            Ok(())
        })();
        if let Err(e) = result {
            eprintln!("suave: could not save {}: {e}", path.display());
        }
    }
}
