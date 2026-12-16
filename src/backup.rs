// SPDX-License-Identifier: GPL-3.0-or-later
//! Your setup as one file: Suave's settings and your own calendar events, to copy to another
//! computer. What belongs to one machine (its screens, its battery and processor) is left out.

use serde::{Deserialize, Serialize};

use crate::config::Config;

#[derive(Serialize, Deserialize)]
struct Backup {
    suave_version: String,
    #[serde(default)]
    events: String,
    config: Config,
}

/// Removes what only fits the computer it was set on.
fn portable(config: &mut Config) {
    config.niri.outputs.clear();
    config.power = Default::default();
    config.dock.screen.clear();
}

pub fn export(config: &Config, events: &str) -> Result<String, String> {
    let mut config = config.clone();
    portable(&mut config);
    let backup = Backup { suave_version: env!("CARGO_PKG_VERSION").into(), events: events.into(), config };
    let text = toml::to_string_pretty(&backup).map_err(|e| e.to_string())?;
    Ok(format!("# A Suave setup. It can hold private calendar addresses: share with care.\n{text}"))
}

/// The settings to use on this computer (keeping what's its own) and the calendar events.
pub fn import(text: &str, current: &Config) -> Result<(Config, String), String> {
    let backup: Backup = toml::from_str(text).map_err(|_| "That isn't a Suave setup file.".to_string())?;
    let mut config = backup.config;
    portable(&mut config);
    config.niri.outputs = current.niri.outputs.clone();
    config.power = current.power.clone();
    config.dock.screen = current.dock.screen.clone();
    Ok((config, backup.events))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_this_machines_parts() {
        let mut old = Config { pinned: vec!["foot.desktop".into()], ..Default::default() };
        old.power.cpu_performance = true;
        old.dock.screen = "DP-1".into();
        let text = export(&old, "BEGIN:VCALENDAR\r\n").unwrap();
        let mut here = Config::default();
        here.dock.screen = "eDP-1".into();
        let (new, events) = import(&text, &here).unwrap();
        assert_eq!(new.pinned, ["foot.desktop"]);
        assert!(!new.power.cpu_performance);
        assert_eq!(new.dock.screen, "eDP-1");
        assert_eq!(events, "BEGIN:VCALENDAR\r\n");
        assert!(import("nonsense = 1", &here).is_err());
    }
}
