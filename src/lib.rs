// SPDX-License-Identifier: GPL-3.0-or-later
//! Code shared by the `suave` shell and the `suave-settings` app.

pub mod audio;
pub mod backup;
pub mod brightness;
pub mod calc;
pub mod calendar;
pub mod own_updates;
pub mod clipboard;
pub mod color;
pub mod companions;
pub mod config;
pub mod dbus;
pub mod kdl;
pub mod niri;
pub mod niri_config;
pub mod picture;
pub mod power;
pub mod shortcuts;
pub mod terminal;
pub mod theme;
pub mod util;
pub mod xkb;

/// Finds a sibling program (installed next to the running binary), falling back to PATH.
pub fn sibling_program(name: &str) -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(name)))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| name.into())
}

/// Whether a program can be found on PATH.
pub fn have_program(name: &str) -> bool {
    gtk::glib::find_program_in_path(name).is_some()
}
