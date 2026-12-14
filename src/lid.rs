// SPDX-License-Identifier: GPL-3.0-or-later
//! Custom lid-close actions.
//!
//! By default logind suspends when the lid closes and Suave stays out of the way. When the
//! user picks something else, the shell takes logind's "handle-lid-switch" lock, and niri
//! (via suave.kdl) runs `suave lid close` / `suave lid open`, which end up here.

use gtk::gio;
use std::cell::{Cell, RefCell};

use crate::config::{LidAction, LidConfig};
use crate::{niri, power};

#[derive(Default)]
pub struct Lid {
    config: RefCell<LidConfig>,
    /// Holds logind's inhibitor lock; dropping it gives lid handling back to logind.
    inhibitor: RefCell<Option<gio::UnixFDList>>,
    screen_off: Cell<bool>,
}

impl Lid {
    pub fn apply(&self, cfg: &LidConfig) {
        *self.config.borrow_mut() = cfg.clone();
        let mut inhibitor = self.inhibitor.borrow_mut();
        if cfg.is_custom() {
            if inhibitor.is_none() {
                *inhibitor = power::inhibit_lid_switch();
            }
        } else {
            // Closing the fd list's descriptors releases the lock.
            *inhibitor = None;
        }
    }

    /// Whether closing the lid now would only turn the screen off.
    pub fn closing_turns_screen_off(&self) -> bool {
        if self.inhibitor.borrow().is_none() || power::docked() {
            return false;
        }
        let cfg = self.config.borrow();
        let action = if power::on_battery().unwrap_or(false) { cfg.on_battery } else { cfg.on_ac };
        action == LidAction::ScreenOff
    }

    pub fn closed(&self) {
        if self.inhibitor.borrow().is_none() {
            return; // logind handles it
        }
        // With an external screen attached, logind's convention is to ignore the lid.
        if power::docked() {
            return;
        }
        let cfg = self.config.borrow().clone();
        let action = if power::on_battery().unwrap_or(false) { cfg.on_battery } else { cfg.on_ac };
        match action {
            LidAction::Suspend => power::suspend(),
            LidAction::Hibernate => power::hibernate(),
            LidAction::ScreenOff => {
                self.screen_off.set(true);
                niri::power_off_monitors();
            }
            LidAction::Nothing => {}
        }
    }

    pub fn opened(&self) {
        if self.screen_off.replace(false) {
            niri::power_on_monitors();
        }
    }
}
