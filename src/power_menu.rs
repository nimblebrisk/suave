// SPDX-License-Identifier: GPL-3.0-or-later
//! Power menu: Lock, Suspend, Log Out, Restart and Shut Down, as large round buttons over
//! a dimmed screen. Log Out, Restart and Shut Down ask for a second click, so a stray click
//! never ends the session.

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::layer::popup_panel;
use crate::shell::Shell;
use crate::{niri, power};

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Lock,
    Suspend,
    LogOut,
    Restart,
    ShutDown,
}

impl Action {
    const ALL: [Action; 5] = [Action::Lock, Action::Suspend, Action::LogOut, Action::Restart, Action::ShutDown];

    fn label(self) -> &'static str {
        match self {
            Action::Lock => "Lock",
            Action::Suspend => "Suspend",
            Action::LogOut => "Log Out",
            Action::Restart => "Restart",
            Action::ShutDown => "Shut Down",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Action::Lock => "system-lock-screen-symbolic",
            Action::Suspend => "weather-clear-night-symbolic",
            Action::LogOut => "system-log-out-symbolic",
            Action::Restart => "system-reboot-symbolic",
            Action::ShutDown => "system-shutdown-symbolic",
        }
    }

    fn needs_confirm(self) -> bool {
        matches!(self, Action::LogOut | Action::Restart | Action::ShutDown)
    }
}

struct Choice {
    action: Action,
    button: gtk::Button,
    label: gtk::Label,
}

pub struct PowerMenu {
    shell: Weak<Shell>,
    window: gtk::Window,
    choices: Vec<Choice>,
    status: gtk::Label,
    /// The action waiting for its second click, and the timer that cancels it.
    armed: RefCell<Option<(Action, glib::SourceId)>>,
}

impl PowerMenu {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 18);
        panel.add_css_class("suave-power-menu");
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Center);
        panel.set_vexpand(true);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 22);
        row.set_halign(gtk::Align::Center);
        let mut choices = Vec::new();
        for action in Action::ALL {
            let circle = gtk::Image::from_icon_name(action.icon());
            circle.set_pixel_size(26);
            circle.add_css_class("suave-power-circle");
            let label = gtk::Label::new(Some(action.label()));
            label.add_css_class("suave-power-label");
            let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
            content.append(&circle);
            content.append(&label);
            let button = gtk::Button::new();
            button.add_css_class("suave-power-choice");
            button.set_child(Some(&content));
            button.update_property(&[gtk::accessible::Property::Label(action.label())]);
            row.append(&button);
            choices.push(Choice { action, button, label });
        }
        panel.append(&row);
        let status = gtk::Label::new(None);
        status.add_css_class("suave-power-status");
        status.set_wrap(true);
        status.set_max_width_chars(60);
        status.set_justify(gtk::Justification::Center);
        panel.append(&status);

        let (window, root) = popup_panel(&shell.app, "suave-power-menu", KeyboardMode::Exclusive, &panel);
        root.add_css_class("suave-power-scrim");
        // Cover the dock as well, like the lock screen.
        window.set_exclusive_zone(-1);
        let menu = Rc::new(Self { shell: Rc::downgrade(shell), window, choices, status, armed: RefCell::default() });
        for c in &menu.choices {
            let action = c.action;
            let weak = Rc::downgrade(&menu);
            c.button.connect_clicked(move |_| {
                if let Some(m) = weak.upgrade() {
                    m.chosen(action);
                }
            });
        }
        // Arrow keys move between the buttons.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&menu);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(m) = weak.upgrade() else { return glib::Propagation::Proceed };
            let step = match key {
                gdk::Key::Left => -1,
                gdk::Key::Right => 1,
                _ => return glib::Propagation::Proceed,
            };
            let n = m.choices.len() as i32;
            let current = m.choices.iter().position(|c| c.button.has_focus()).map_or(0, |i| i as i32);
            m.choices[((current + step).rem_euclid(n)) as usize].button.grab_focus();
            glib::Propagation::Stop
        });
        menu.window.add_controller(keys);
        menu.window.connect_hide({
            let weak = Rc::downgrade(&menu);
            move |_| {
                if let Some(m) = weak.upgrade() {
                    m.disarm();
                }
            }
        });
        menu
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    pub fn hide(&self) {
        self.window.set_visible(false);
    }

    pub fn show(&self) {
        self.disarm();
        self.status.set_text("");
        self.window.present();
        if let Some(c) = self.choices.first() {
            c.button.grab_focus();
        }
    }

    fn disarm(&self) {
        if let Some((_, id)) = self.armed.take() {
            id.remove();
        }
        for c in &self.choices {
            c.button.remove_css_class("suave-armed");
            c.label.set_text(c.action.label());
        }
        self.status.remove_css_class("suave-power-error");
    }

    fn chosen(self: &Rc<Self>, action: Action) {
        let confirmed = self.armed.borrow().as_ref().is_some_and(|(a, _)| *a == action);
        if action.needs_confirm() && !confirmed {
            self.disarm();
            let Some(c) = self.choices.iter().find(|c| c.action == action) else { return };
            c.button.add_css_class("suave-armed");
            c.label.set_text(&format!("{}?", action.label()));
            self.status.set_text(&format!("Click {} again to confirm.", action.label()));
            let weak = Rc::downgrade(self);
            let id = glib::timeout_add_local_once(Duration::from_secs(5), move || {
                if let Some(m) = weak.upgrade() {
                    m.armed.take();
                    m.disarm();
                    m.status.set_text("");
                }
            });
            self.armed.replace(Some((action, id)));
            return;
        }
        self.disarm();
        let Some(shell) = self.shell.upgrade() else { return };
        let failed = {
            let weak = Rc::downgrade(self);
            move |what: &'static str| {
                move |r: Result<(), String>| {
                    if let (Err(e), Some(m)) = (r, weak.upgrade()) {
                        m.window.present();
                        m.status.add_css_class("suave-power-error");
                        m.status.set_text(&format!("Couldn't {what}: {e}"));
                    }
                }
            }
        };
        self.hide();
        match action {
            Action::Lock => shell.lock_screen(None),
            // Suave locks first by itself, if that's switched on.
            Action::Suspend => power::suspend(),
            Action::LogOut => niri::quit(),
            Action::Restart => power::reboot(failed("restart")),
            Action::ShutDown => power::power_off(failed("shut down")),
        }
    }
}
