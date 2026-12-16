// SPDX-License-Identifier: GPL-3.0-or-later
//! Some Wi-Fi drivers wake from sleep still "connected" but passing no traffic, until Wi-Fi is
//! switched off and on. After waking, test the connection and do that switch if it's dead.

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use suave::{dbus, power};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
/// Time NetworkManager gets to reconnect before the first look.
const SETTLE_SECONDS: u64 = 10;
const RETRY_SECONDS: u64 = 5;
/// Looks at a network that hasn't reconnected yet before leaving it alone.
const MAX_WAITS: u32 = 4;
/// How long Wi-Fi stays off.
const OFF_SECONDS: u64 = 2;
/// NetworkManager's connectivity states that mean the network is answering.
const PORTAL: u32 = 2;
const FULL: u32 = 4;

#[derive(Clone, Copy)]
struct Look {
    /// Which wake-up this belongs to; a newer one replaces it.
    wake: u32,
    waits: u32,
    failed_before: bool,
}

pub struct WifiRepair {
    wake: Cell<u32>,
    enabled: Box<dyn Fn() -> bool>,
}

impl WifiRepair {
    /// Watches for wake-ups for as long as the returned subscription lives.
    pub fn start(enabled: impl Fn() -> bool + 'static) -> Option<gio::SignalSubscription> {
        let this = Rc::new(Self { wake: Cell::new(0), enabled: Box::new(enabled) });
        power::on_prepare_for_sleep(move |sleeping| {
            let wake = this.wake.get() + 1;
            this.wake.set(wake);
            if !sleeping {
                this.later(SETTLE_SECONDS, Look { wake, waits: 0, failed_before: false });
            }
        })
    }

    fn later(self: &Rc<Self>, seconds: u64, look: Look) {
        let this = self.clone();
        glib::timeout_add_local_once(Duration::from_secs(seconds), move || this.look(look));
    }

    fn look(self: &Rc<Self>, look: Look) {
        if look.wake != self.wake.get() || !(self.enabled)() {
            return;
        }
        let Some(bus) = dbus::system() else { return };
        let this = self.clone();
        dbus::get_all_async(&bus.clone(), NM, NM_PATH, NM, move |nm| {
            if look.wake != this.wake.get() || dbus::prop::<bool>(&nm, "WirelessEnabled") != Some(true) {
                return;
            }
            // The connection carrying the default route: Wi-Fi, or a VPN on top of it.
            let kind = dbus::prop::<String>(&nm, "PrimaryConnectionType").unwrap_or_default();
            if kind == "802-3-ethernet" {
                return;
            }
            if kind.is_empty() {
                if look.waits < MAX_WAITS {
                    this.later(RETRY_SECONDS, Look { waits: look.waits + 1, ..look });
                }
                return;
            }
            let can_test = dbus::prop::<bool>(&nm, "ConnectivityCheckAvailable") == Some(true)
                && dbus::prop::<bool>(&nm, "ConnectivityCheckEnabled") == Some(true);
            if !can_test {
                // No way to tell whether it works, so reconnect to be sure.
                return restart_wifi(&bus);
            }
            let again = bus.clone();
            dbus::call_async(&bus, NM, NM_PATH, NM, "CheckConnectivity", None, 30_000, move |r| {
                if look.wake != this.wake.get() {
                    return;
                }
                let state = r.ok().and_then(|v| v.child_value(0).get::<u32>());
                match state {
                    Some(PORTAL | FULL) => {}
                    // Name lookups can be slow to come back: ask twice before acting.
                    _ if !look.failed_before => this.later(RETRY_SECONDS, Look { failed_before: true, ..look }),
                    _ => restart_wifi(&again),
                }
            });
        });
    }
}

fn restart_wifi(bus: &gio::DBusConnection) {
    eprintln!("suave: Wi-Fi may not have recovered from sleep; turning it off and on");
    let on = bus.clone();
    dbus::set_async(bus, NM, NM_PATH, NM, "WirelessEnabled", false.to_variant(), move |r| {
        if let Err(e) = r {
            eprintln!("suave: couldn't turn Wi-Fi off: {}", dbus::error_text(&e));
            return;
        }
        // Not tied to the wake-up: Wi-Fi must come back on whatever happens in between.
        glib::timeout_add_local_once(Duration::from_secs(OFF_SECONDS), move || {
            dbus::set_async(&on, NM, NM_PATH, NM, "WirelessEnabled", true.to_variant(), |r| {
                if let Err(e) = r {
                    eprintln!("suave: couldn't turn Wi-Fi back on: {}", dbus::error_text(&e));
                }
            });
        });
    });
}
