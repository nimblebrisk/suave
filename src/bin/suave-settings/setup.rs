// SPDX-License-Identifier: GPL-3.0-or-later
//! Export and Import buttons for a whole setup (see `suave::backup`).

use gtk::prelude::*;
use gtk::{gio, glib};
use std::rc::{Rc, Weak};

use suave::config::Config;
use suave::{backup, calendar};

use crate::widgets::{self, Group};
use crate::App;

pub fn add(app: &Rc<App>, parent: &gtk::Box) {
    let group = Group::new(parent, "Your Setup", Some("Settings, pinned apps, shortcuts and calendar events, as one file for another computer."));
    let export = widgets::button("Export…", &[]);
    group.row("Save your setup to a file", None, &export);
    let import = widgets::button("Import…", &[]);
    group.row("Use a saved setup", Some("Replaces your settings. Only use files you trust."), &import);
    let weak = Rc::downgrade(app);
    export.connect_clicked(move |b| save(weak.clone(), b));
    let weak = Rc::downgrade(app);
    import.connect_clicked(move |b| open(weak.clone(), b));
}

fn save(app: Weak<App>, button: &gtk::Button) {
    let dialog = gtk::FileDialog::builder().title("Export Setup").initial_name("suave-setup.toml").build();
    dialog.save(button.root().and_downcast::<gtk::Window>().as_ref(), gio::Cancellable::NONE, move |r| {
        let (Ok(file), Some(app)) = (r, app.upgrade()) else { return };
        let events = std::fs::read_to_string(calendar::own_file()).unwrap_or_default();
        let result = backup::export(&Config::load().0, &events).and_then(|text| {
            // Private: it can hold the secret addresses of calendars.
            file.replace_contents(text.as_bytes(), None, false, gio::FileCreateFlags::PRIVATE, gio::Cancellable::NONE)
                .map(|_| ())
                .map_err(|e| e.message().to_string())
        });
        match result {
            Ok(()) => app.toast("Setup saved"),
            Err(e) => app.toast(&format!("Couldn't save it: {e}")),
        }
    });
}

fn open(app: Weak<App>, button: &gtk::Button) {
    let dialog = gtk::FileDialog::builder().title("Import Setup").build();
    dialog.open(button.root().and_downcast::<gtk::Window>().as_ref(), gio::Cancellable::NONE, move |r| {
        let (Ok(file), Some(app)) = (r, app.upgrade()) else { return };
        match apply(&app, &file) {
            Ok(()) => app.toast("Setup imported. Reopen Settings to see it."),
            Err(e) => app.toast(&e),
        }
    });
}

fn apply(app: &Rc<App>, file: &gio::File) -> Result<(), String> {
    let (bytes, _) = file.load_contents(gio::Cancellable::NONE).map_err(|e| e.message().to_string())?;
    let (config, events) = backup::import(&String::from_utf8_lossy(&bytes), &Config::load().0)?;
    // Keep what was there, in case the import wasn't meant.
    let path = Config::path();
    let _ = std::fs::copy(&path, path.with_extension("toml.before-import"));
    if !events.is_empty() {
        let own = calendar::own_file();
        let _ = std::fs::copy(&own, own.with_extension("ics.before-import"));
        std::fs::create_dir_all(calendar::folder()).and_then(|()| std::fs::write(own, events)).map_err(|e| e.to_string())?;
    }
    app.save_niri(glib::clone!(
        #[strong]
        config,
        move |c| *c = config
    ));
    Ok(())
}
