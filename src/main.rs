// SPDX-License-Identifier: GPL-3.0-or-later
//! Suave — a lightweight desktop shell for niri.
//!
//! One process provides the dock, app launcher, control center, notification daemon and
//! appearance settings. Running `suave <command>` while it's already running forwards the
//! command to the existing instance (via GApplication's D-Bus activation).

mod apps;
mod audio;
mod brightness;
mod color;
mod color_wheel;
mod config;
mod control_center;
mod dock;
mod launcher;
mod layer;
mod niri;
mod notifications;
mod settings;
mod shell;
mod theme;
mod util;

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::OnceCell;
use std::rc::Rc;

const APP_ID: &str = "io.github.nimblebrisk.Suave";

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
    if config.renderer != "auto" {
        // SAFETY: no other threads exist yet.
        unsafe { std::env::set_var("GSK_RENDERER", &config.renderer) };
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
        let command = args.get(1).map(|a| a.to_string_lossy().into_owned());
        match shell.handle_command(command.as_deref()) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(msg) => {
                cmdline.printerr_literal(&msg);
                glib::ExitCode::FAILURE
            }
        }
    });

    app.run()
}
