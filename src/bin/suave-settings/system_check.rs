// SPDX-License-Identifier: GPL-3.0-or-later
//! System Check: programs Suave relies on that are missing, and services that are installed
//! but switched off.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;

use suave::companions::{self, Companion};

use crate::widgets::{self, Group};
use crate::App;

struct Results {
    missing: Vec<&'static Companion>,
    stopped: Vec<&'static Companion>,
}

async fn check() -> Results {
    gio::spawn_blocking(|| Results { missing: companions::missing(), stopped: companions::stopped(companions::unit_active) })
        .await
        .unwrap_or_else(|_| Results { missing: Vec::new(), stopped: Vec::new() })
}

/// Adds the group to `parent`. With `only_problems`, it stays hidden while all is well.
pub fn add(app: &Rc<App>, parent: &gtk::Box, only_problems: bool) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    parent.append(&holder);
    refresh(Rc::downgrade(app), holder, only_problems);
}

fn refresh(app: std::rc::Weak<App>, holder: gtk::Box, only_problems: bool) {
    glib::spawn_future_local(async move {
        let results = check().await;
        suave::util::clear_box(&holder);
        let fine = results.missing.is_empty() && results.stopped.is_empty();
        if fine && only_problems {
            return;
        }
        let group = Group::new(&holder, "System Check", None);
        if fine {
            group.add(&widgets::row_box("Everything is set up", Some("All of Suave's companion programs and services are here.")));
            return;
        }
        if !results.missing.is_empty() {
            let names: Vec<&str> = results.missing.iter().map(|c| c.package).collect();
            let lacking: Vec<&str> = results.missing.iter().map(|c| c.needed_for).collect();
            let install = widgets::button("Install…", &["suave-suggested"]);
            group.row(
                &format!("Not installed: {}", names.join(", ")),
                Some(&format!("Needed for {}.", lacking.join(", "))),
                &install,
            );
            let command = format!("sudo pacman -S --needed {}", names.join(" "));
            let (app2, holder2) = (app.clone(), holder.clone());
            install.connect_clicked(move |button| {
                let script = format!("{command}; printf '\\nPress Enter to close. '; read -r _");
                match suave::terminal::open(&glib::home_dir(), &["sh", "-c", &script]) {
                    Ok(terminal) => {
                        button.set_sensitive(false);
                        let (app, holder) = (app2.clone(), holder2.clone());
                        terminal.wait_async(gio::Cancellable::NONE, move |_| refresh(app, holder, only_problems));
                    }
                    Err(_) => {
                        // No terminal to run it in: hand over the command instead.
                        if let (Some(display), Some(app)) = (gtk::gdk::Display::default(), app2.upgrade()) {
                            display.clipboard().set_text(&command);
                            app.toast("No terminal found: the command was copied");
                        }
                    }
                }
            });
        }
        for c in results.stopped {
            let Some(unit) = c.service else { continue };
            let on = widgets::button("Turn On", &[]);
            group.row(&format!("{} is switched off", c.package), Some(&format!("Needed for {}.", c.needed_for)), &on);
            let (app, holder) = (app.clone(), holder.clone());
            on.connect_clicked(move |button| {
                button.set_sensitive(false);
                let argv: Vec<&std::ffi::OsStr> = ["pkexec", "systemctl", "enable", "--now", unit].into_iter().map(std::ffi::OsStr::new).collect();
                match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
                    Ok(run) => {
                        let (app, holder) = (app.clone(), holder.clone());
                        run.wait_async(gio::Cancellable::NONE, move |_| refresh(app, holder, only_problems));
                    }
                    Err(e) => {
                        if let Some(app) = app.upgrade() {
                            app.toast(&format!("Couldn't turn it on: {}", e.message()));
                        }
                    }
                }
            });
        }
    });
}
