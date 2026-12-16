// SPDX-License-Identifier: GPL-3.0-or-later
//! Suave — a lightweight desktop shell for niri.
//!
//! One process provides the dock, app launcher, control center, notification daemon,
//! on-screen display and the helper programs (wallpaper, night light, idle). Running
//! `suave <command>` while it's already running forwards the command to the existing
//! instance (via GApplication's D-Bus activation). Settings live in `suave-settings`.

mod activity;
mod agenda;
mod agents;
mod apps;
mod ask;
mod clipboard_panel;
mod control_center;
mod dock;
mod emoji_panel;
mod file_manager;
mod file_search;
mod launcher;
mod layer;
mod lid;
mod lock;
mod media;
mod notifications;
mod osd;
mod pam;
mod polkit;
mod power_menu;
mod privacy;
mod removable;
mod services;
mod shell;
mod status;
mod tray;
mod updates;
mod wifi_repair;

use suave::{audio, brightness, config, niri, niri_config, power, theme, util};

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::OnceCell;
use std::rc::Rc;

const APP_ID: &str = "io.github.nimblebrisk.Suave";

/// Whether a Suave shell owns its name on the session bus.
fn shell_running() -> bool {
    use gtk::prelude::ToVariant;
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else { return false };
    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(APP_ID,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    )
    .ok()
    .and_then(|v| v.child_value(0).get::<bool>())
    .unwrap_or(false)
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if matches!(args.get(1).map(String::as_str), Some("-h" | "--help" | "help")) {
        print!("{}", shell::USAGE);
        return glib::ExitCode::SUCCESS;
    }
    if matches!(args.get(1).map(String::as_str), Some("-V" | "--version" | "version")) {
        println!("suave {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }

    let (config, config_existed) = config::Config::load();

    // The cairo renderer draws on the CPU; for a handful of small panels it's far lighter
    // than loading GL/Vulkan drivers, especially on old GPUs. The config wins over a
    // session-wide GSK_RENDERER; set `renderer = "auto"` to defer to the environment.
    if config.renderer.0 != "auto" {
        // SAFETY: no other threads exist yet.
        unsafe { std::env::set_var("GSK_RENDERER", &config.renderer.0) };
    }

    // Keys and the lid switch run `suave volume|brightness|lid ...`. If the shell isn't
    // running, do the job without starting it (no on-screen display then). This must never
    // start a shell, so it checks the bus directly instead of going through GTK.
    if let Some(cmd @ ("volume" | "brightness" | "lid")) = args.get(1).map(String::as_str)
        && !shell_running()
    {
        let arg = args.get(2).map(String::as_str).unwrap_or("");
        match (cmd, arg) {
            ("volume", "up" | "down" | "mute") => {
                shell::change_volume(arg, config.osd.volume_step);
            }
            ("brightness", "up" | "down") => {
                shell::change_brightness(arg == "up", config.osd.brightness_step, true);
            }
            // Without the shell, logind handles the lid itself.
            ("lid", "close" | "open") => {}
            _ => {
                eprint!("unknown command '{}'\n\n{}", args[1..].join(" "), shell::USAGE);
                return glib::ExitCode::FAILURE;
            }
        }
        return glib::ExitCode::SUCCESS;
    }

    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    let shell: Rc<OnceCell<Rc<shell::Shell>>> = Rc::default();
    let config = std::cell::RefCell::new(Some(config));

    app.connect_command_line(move |app, cmdline| {
        let shell = shell.get_or_init(|| {
            let cfg = config.borrow_mut().take().unwrap_or_default();
            shell::Shell::new(app, cfg, config_existed)
        });
        let args = cmdline.arguments();
        let args: Vec<String> = args.iter().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        if args == ["lock"] {
            // `suave lock` returns once the screen is locked: it waits until `cmdline` is released.
            shell.lock_screen(Some(cmdline.clone()));
            return glib::ExitCode::SUCCESS;
        }
        match shell.handle_command(&args) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(msg) => {
                cmdline.printerr_literal(&msg);
                glib::ExitCode::FAILURE
            }
        }
    });

    app.run()
}
