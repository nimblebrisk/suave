// SPDX-License-Identifier: GPL-3.0-or-later
//! Screen backlight. Reads sysfs; writes through systemd-logind so no root, udev rules or
//! setuid helpers are needed.

use gtk::gio;
use gtk::prelude::*;
use std::path::PathBuf;

pub struct Backlight {
    name: String,
    dir: PathBuf,
    max: u32,
}

/// Lowest brightness the slider allows, so the screen can't be turned fully black.
pub const MIN_FRACTION: f64 = 0.05;

impl Backlight {
    /// Picks the best backlight device, preferring firmware > platform > raw interfaces.
    pub fn find() -> Option<Self> {
        let mut found: Vec<(u8, Self)> = std::fs::read_dir("/sys/class/backlight")
            .ok()?
            .flatten()
            .filter_map(|entry| {
                let dir = entry.path();
                let max = read_u32(&dir.join("max_brightness"))?;
                if max == 0 {
                    return None;
                }
                let kind = std::fs::read_to_string(dir.join("type")).unwrap_or_default();
                let rank = match kind.trim() {
                    "firmware" => 0,
                    "platform" => 1,
                    _ => 2,
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                Some((rank, Self { name, dir, max }))
            })
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        found.into_iter().next().map(|(_, b)| b)
    }

    /// Current brightness, 0.0 – 1.0.
    pub fn get(&self) -> f64 {
        read_u32(&self.dir.join("brightness")).map_or(1.0, |v| v as f64 / self.max as f64)
    }

    pub fn set(&self, fraction: f64) {
        let value = (fraction.clamp(MIN_FRACTION, 1.0) * self.max as f64).round() as u32;
        let name = self.name.clone();
        gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, move |bus| {
            let bus = match bus {
                Ok(bus) => bus,
                Err(e) => return eprintln!("suave: system bus unavailable: {e}"),
            };
            bus.call(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1/session/auto",
                "org.freedesktop.login1.Session",
                "SetBrightness",
                Some(&("backlight", name.as_str(), value).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
                |res| {
                    if let Err(e) = res {
                        eprintln!("suave: logind SetBrightness failed: {e}");
                    }
                },
            );
        });
    }
}

impl Backlight {
    /// Like `set`, but waits for logind to apply it.
    pub fn set_blocking(&self, fraction: f64) {
        let value = (fraction.clamp(MIN_FRACTION, 1.0) * self.max as f64).round() as u32;
        let result = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).and_then(|bus| {
            bus.call_sync(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1/session/auto",
                "org.freedesktop.login1.Session",
                "SetBrightness",
                Some(&("backlight", self.name.as_str(), value).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
            )
        });
        if let Err(e) = result {
            eprintln!("suave: logind SetBrightness failed: {e}");
        }
    }
}

fn read_u32(path: &std::path::Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}
