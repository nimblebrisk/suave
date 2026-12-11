// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared state and the glue between the dock, launcher, control center and settings.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use crate::apps::Apps;
use crate::config::{Colors, Config};
use crate::control_center::ControlCenter;
use crate::dock::Dock;
use crate::launcher::Launcher;
use crate::niri;
use crate::notifications::Notifications;
use crate::settings::Settings;
use crate::theme::Theme;

pub struct Shell {
    pub app: gtk::Application,
    pub config: RefCell<Config>,
    pub apps: RefCell<Apps>,
    pub windows: RefCell<Vec<niri::Window>>,
    theme: Theme,
    dock: OnceCell<Rc<Dock>>,
    launcher: OnceCell<Rc<Launcher>>,
    control_center: OnceCell<Rc<ControlCenter>>,
    settings: OnceCell<Rc<Settings>>,
    notifications: OnceCell<Rc<Notifications>>,
    app_monitor: gio::AppInfoMonitor,
}

pub const USAGE: &str = "\
Usage: suave [COMMAND]

Commands:
  (none)            start the shell (dock, notifications)
  launcher          toggle the app launcher
  control-center    toggle the control center
  settings          open appearance settings
  quit              stop the running shell
  --version         print the version
";

impl Shell {
    pub fn new(app: &gtk::Application, config: Config, config_existed: bool) -> Rc<Self> {
        if !config_existed {
            config.save();
        }
        let theme = Theme::new();
        theme.apply(&config.colors);

        let shell = Rc::new(Self {
            app: app.clone(),
            config: RefCell::new(config),
            apps: RefCell::new(Apps::load()),
            windows: RefCell::default(),
            theme,
            dock: OnceCell::new(),
            launcher: OnceCell::new(),
            control_center: OnceCell::new(),
            settings: OnceCell::new(),
            notifications: OnceCell::new(),
            app_monitor: gio::AppInfoMonitor::get(),
        });
        // Stay alive even while no window is mapped.
        std::mem::forget(app.hold());

        let _ = shell.notifications.set(Notifications::new(&shell));
        let _ = shell.control_center.set(ControlCenter::new(&shell));
        let _ = shell.dock.set(Dock::new(&shell));
        let _ = shell.launcher.set(Launcher::new(&shell));
        let _ = shell.settings.set(Settings::new(&shell));

        // Window list from niri.
        let rx = niri::spawn_event_stream();
        let weak = Rc::downgrade(&shell);
        glib::spawn_future_local(async move {
            while let Ok(windows) = rx.recv().await {
                let Some(shell) = weak.upgrade() else { break };
                *shell.windows.borrow_mut() = windows;
                shell.dock().refresh();
            }
        });

        // Apps installed or removed.
        let weak = Rc::downgrade(&shell);
        shell.app_monitor.connect_changed(move |_| {
            let Some(shell) = weak.upgrade() else { return };
            *shell.apps.borrow_mut() = Apps::load();
            shell.launcher().mark_dirty();
            shell.dock().invalidate();
            shell.dock().refresh();
        });

        shell
    }

    pub fn dock(&self) -> &Rc<Dock> {
        self.dock.get().expect("dock initialized")
    }
    pub fn dock_opt(&self) -> Option<&Rc<Dock>> {
        self.dock.get()
    }
    pub fn launcher(&self) -> &Rc<Launcher> {
        self.launcher.get().expect("launcher initialized")
    }
    pub fn control_center(&self) -> &Rc<ControlCenter> {
        self.control_center.get().expect("control center initialized")
    }
    pub fn control_center_opt(&self) -> Option<&Rc<ControlCenter>> {
        self.control_center.get()
    }
    pub fn settings(&self) -> &Rc<Settings> {
        self.settings.get().expect("settings initialized")
    }
    pub fn notifications(&self) -> &Rc<Notifications> {
        self.notifications.get().expect("notifications initialized")
    }

    /// Runs a command-line command. Returns an error message for unknown commands.
    pub fn handle_command(&self, command: Option<&str>) -> Result<(), String> {
        match command {
            None | Some("start") => Ok(()),
            Some("launcher") => {
                self.toggle_launcher();
                Ok(())
            }
            Some("control-center") => {
                self.toggle_control_center();
                Ok(())
            }
            Some("settings") => {
                self.open_settings();
                Ok(())
            }
            Some("quit") => {
                self.app.quit();
                Ok(())
            }
            Some(other) => Err(format!("unknown command '{other}'\n\n{USAGE}")),
        }
    }

    fn hide_panels(&self) {
        self.launcher().hide();
        self.control_center().hide();
        self.settings().hide();
    }

    pub fn toggle_launcher(&self) {
        let open = self.launcher().is_visible();
        self.hide_panels();
        if !open {
            self.launcher().show();
        }
    }

    pub fn toggle_control_center(&self) {
        let open = self.control_center().is_visible();
        self.hide_panels();
        if !open {
            self.control_center().show();
        }
    }

    pub fn open_settings(&self) {
        let open = self.settings().is_visible();
        self.hide_panels();
        if !open {
            self.settings().show();
        }
    }

    pub fn is_pinned(&self, desktop_id: &str) -> bool {
        self.config.borrow().pinned.iter().any(|p| p == desktop_id)
    }

    pub fn set_pinned(&self, desktop_id: &str, pinned: bool) {
        {
            let mut cfg = self.config.borrow_mut();
            cfg.pinned.retain(|p| p != desktop_id);
            if pinned {
                cfg.pinned.push(desktop_id.to_string());
            }
        }
        self.save_config();
        self.dock().refresh();
    }

    /// Applies new colors live. Call `save_config` to persist them.
    pub fn set_colors(&self, colors: Colors) {
        self.theme.apply(&colors);
        self.config.borrow_mut().colors = colors;
    }

    pub fn save_config(&self) {
        self.config.borrow().save();
    }
}
