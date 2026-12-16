// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening a terminal: the one chosen in Suave Settings, else `$TERMINAL`, else the first
//! one installed.

use gtk::gio;
use gtk::prelude::*;
use gtk::glib;
use std::ffi::{OsStr, OsString};
use std::path::Path;

const KNOWN: &[&str] = &[
    "xdg-terminal-exec",
    "foot",
    "alacritty",
    "kitty",
    "ghostty",
    "wezterm",
    "ptyxis",
    "gnome-terminal",
    "kgx",
    "konsole",
    "xfce4-terminal",
    "tilix",
    "terminator",
    "xterm",
];

/// Whether any terminal this can open is installed.
pub fn installed() -> bool {
    KNOWN.iter().any(|t| *t != "xdg-terminal-exec" && crate::have_program(t))
}

/// The words that go between a terminal and the command it should run.
fn run_flag(program: &str) -> &'static [&'static str] {
    match program {
        "xdg-terminal-exec" | "foot" => &[],
        "wezterm" => &["start", "--"],
        "ptyxis" | "gnome-terminal" | "kgx" => &["--"],
        "xfce4-terminal" | "terminator" => &["-x"],
        _ => &["-e"],
    }
}

/// Opens a terminal in `dir`, running `command` if it isn't empty. The process ends when
/// the terminal closes (for most terminals).
pub fn open(dir: &Path, command: &[&str]) -> Result<gio::Subprocess, String> {
    let mut candidates: Vec<String> = Vec::new();
    let chosen = crate::config::Config::load().0.terminal;
    if !chosen.is_empty()
        && let Some(exe) = gio_unix::DesktopAppInfo::new(&chosen).and_then(|a| a.executable())
    {
        candidates.push(exe.to_string_lossy().into_owned());
    }
    if let Ok(t) = std::env::var("TERMINAL")
        && !t.trim().is_empty()
    {
        candidates.push(t);
    }
    candidates.extend(KNOWN.iter().map(|s| s.to_string()));
    for name in candidates {
        let mut parts = name.split_whitespace();
        let Some(program) = parts.next().and_then(glib::find_program_in_path) else { continue };
        let base = program.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut args: Vec<OsString> = vec![program.into_os_string()];
        args.extend(parts.map(Into::into));
        if !command.is_empty() {
            args.extend(run_flag(&base).iter().map(Into::into));
            args.extend(command.iter().map(Into::into));
        }
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
        launcher.set_cwd(dir);
        let argv: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
        return launcher.spawn(&argv).map_err(|e| format!("Couldn't start {name}: {}", e.message()));
    }
    Err("No terminal app is installed (choose one in Suave Settings).".into())
}
