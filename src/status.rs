// SPDX-License-Identifier: GPL-3.0-or-later
//! Live system status for the dock icons and the control center's quick toggles: battery
//! (UPower), network (NetworkManager), Bluetooth (BlueZ) and volume (wpctl).
//!
//! Everything but volume follows D-Bus signals, so nothing is polled: when a service says
//! something changed, only that part is read again, without blocking. Services that aren't
//! installed or running are simply reported as unavailable, and picked up if they start.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use suave::{audio, dbus, power};

const UPOWER: &str = "org.freedesktop.UPower";
const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const UPOWER_DEVICE: &str = "org.freedesktop.UPower.Device";
const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const NM_AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
/// Volume has no change signal without linking PipeWire; re-read it this often.
const VOLUME_POLL: Duration = Duration::from_secs(20);
/// A read that fails (e.g. a service still busy after waking from sleep) keeps the last value
/// and is tried again after these many seconds.
const RETRY_SECONDS: [u64; 3] = [1, 3, 10];
/// Reading the battery can take seconds on old laptops just after waking up.
const READ_TIMEOUT_MS: i32 = 10_000;
/// After waking from sleep, everything is read again after these many seconds.
const AFTER_RESUME_SECONDS: [u64; 2] = [2, 8];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum NetKind {
    /// NetworkManager isn't running.
    #[default]
    Unavailable,
    Offline,
    Connecting,
    Wired,
    Wifi,
    /// VPN, mobile broadband, ...
    Other,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Network {
    pub kind: NetKind,
    pub wifi_enabled: bool,
    /// Network name (Wi-Fi) or connection name.
    pub name: String,
    /// Wi-Fi signal, 0–100.
    pub strength: u8,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bluetooth {
    /// There's an adapter (and BlueZ runs).
    pub available: bool,
    pub powered: bool,
    /// Names of connected devices.
    pub connected: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub battery: Option<power::Battery>,
    pub network: Network,
    pub bluetooth: Bluetooth,
    pub volume: Option<audio::Volume>,
}

impl Snapshot {
    pub fn network_icon(&self) -> Option<&'static str> {
        let n = &self.network;
        Some(match n.kind {
            NetKind::Unavailable => return None,
            NetKind::Wired => "network-wired-symbolic",
            NetKind::Wifi => match n.strength {
                80.. => "network-wireless-signal-excellent-symbolic",
                55.. => "network-wireless-signal-good-symbolic",
                30.. => "network-wireless-signal-ok-symbolic",
                5.. => "network-wireless-signal-weak-symbolic",
                _ => "network-wireless-signal-none-symbolic",
            },
            NetKind::Connecting => "network-wireless-acquiring-symbolic",
            NetKind::Other => "network-vpn-symbolic",
            NetKind::Offline if n.wifi_enabled => "network-wireless-offline-symbolic",
            NetKind::Offline => "network-offline-symbolic",
        })
    }

    pub fn network_text(&self) -> String {
        let n = &self.network;
        match n.kind {
            NetKind::Unavailable => "Network unavailable".into(),
            NetKind::Offline if !n.wifi_enabled => "Offline (Wi-Fi is off)".into(),
            NetKind::Offline => "Not connected".into(),
            NetKind::Connecting => format!("Connecting to {}…", n.name),
            NetKind::Wifi => format!("Wi-Fi: {}", n.name),
            NetKind::Wired => "Wired connection".into(),
            NetKind::Other => n.name.clone(),
        }
    }

    pub fn bluetooth_icon(&self) -> Option<&'static str> {
        let b = &self.bluetooth;
        match (b.available && b.powered, b.connected.is_empty()) {
            (false, _) => None,
            (true, true) => Some("bluetooth-symbolic"),
            (true, false) => Some("bluetooth-active-symbolic"),
        }
    }

    pub fn battery_icon(&self) -> Option<String> {
        let b = self.battery.as_ref()?;
        if b.full {
            return Some("battery-level-100-charged-symbolic".into());
        }
        let level = ((b.percent / 10.0).floor() as i32 * 10).clamp(0, 100);
        Some(format!("battery-level-{level}{}-symbolic", if b.charging { "-charging" } else { "" }))
    }
}

pub fn duration_text(seconds: i64) -> String {
    let minutes = seconds / 60;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// Returns false to stop listening (e.g. its widget is gone).
type Listener = Box<dyn Fn(&Snapshot) -> bool>;
type SignalHandler = Box<dyn Fn(&Rc<Status>, gio::DBusSignalRef)>;

pub struct Status {
    bus: Option<gio::DBusConnection>,
    snapshot: RefCell<Snapshot>,
    listeners: RefCell<Vec<Listener>>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
    /// The active Wi-Fi access point we follow for signal strength.
    access_point: RefCell<Option<(String, gio::SignalSubscription)>>,
    /// Drops replies that arrive after a newer request.
    network_generation: Cell<u64>,
    bluetooth_pending: Cell<bool>,
    _watchers: RefCell<Vec<gio::WatcherId>>,
}

impl Status {
    pub fn new() -> Rc<Self> {
        let status = Rc::new(Self {
            bus: dbus::system(),
            snapshot: RefCell::default(),
            listeners: RefCell::default(),
            subscriptions: RefCell::default(),
            access_point: RefCell::default(),
            network_generation: Cell::new(0),
            bluetooth_pending: Cell::new(false),
            _watchers: RefCell::default(),
        });
        status.start();
        status
    }

    /// Calls `f` whenever something changes (and not when nothing did), until it returns false.
    pub fn connect_changed(&self, f: impl Fn(&Snapshot) -> bool + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    pub fn get(&self) -> Snapshot {
        self.snapshot.borrow().clone()
    }

    fn update(&self, change: impl FnOnce(&mut Snapshot)) {
        let mut next = self.snapshot.borrow().clone();
        change(&mut next);
        if *self.snapshot.borrow() == next {
            return;
        }
        self.snapshot.replace(next.clone());
        // Taken out while calling, so a listener may read the status or add listeners.
        let mut listeners = self.listeners.take();
        listeners.retain(|f| f(&next));
        let added = self.listeners.replace(Vec::new());
        listeners.extend(added);
        self.listeners.replace(listeners);
    }

    fn start(self: &Rc<Self>) {
        self.refresh_volume();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(VOLUME_POLL, move || match weak.upgrade() {
            Some(s) => {
                s.refresh_volume();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        let Some(bus) = self.bus.clone() else { return };

        let subscribe = |sender: &str, iface: &str, member: Option<&str>, path: Option<&str>, f: SignalHandler| {
            let weak = Rc::downgrade(self);
            bus.subscribe_to_signal(Some(sender), Some(iface), member, path, None, gio::DBusSignalFlags::NONE, move |s| {
                if let Some(status) = weak.upgrade() {
                    f(&status, s);
                }
            })
        };
        let subs = vec![
            // Battery: UPower's combined "display device".
            subscribe(UPOWER, PROPERTIES, Some("PropertiesChanged"), Some(DISPLAY_DEVICE), Box::new(|s, _| s.refresh_battery())),
            // Network: NetworkManager's main object (state, primary connection, Wi-Fi switch).
            subscribe(NM, PROPERTIES, Some("PropertiesChanged"), Some(NM_PATH), Box::new(|s, _| s.refresh_network())),
            // Bluetooth: only the properties shown here; BlueZ is chatty while searching.
            subscribe(BLUEZ, PROPERTIES, Some("PropertiesChanged"), None, Box::new(|s, sig| {
                let Some((iface, changed, _)) = sig.parameters.get::<(String, HashMap<String, glib::Variant>, Vec<String>)>() else { return };
                let relevant = match iface.as_str() {
                    ADAPTER => changed.contains_key("Powered"),
                    DEVICE => ["Connected", "Alias", "Name"].iter().any(|k| changed.contains_key(*k)),
                    _ => false,
                };
                if relevant {
                    s.refresh_bluetooth();
                }
            })),
            subscribe(BLUEZ, OBJECT_MANAGER, None, Some("/"), Box::new(|s, _| s.refresh_bluetooth())),
        ];
        self.subscriptions.replace(subs);

        // Services are often busy or restarting for a few seconds after the computer wakes up,
        // and some changes then come without a signal: read everything again.
        let weak = Rc::downgrade(self);
        if let Some(sub) = power::on_prepare_for_sleep(move |sleeping| {
            if sleeping {
                return;
            }
            for secs in AFTER_RESUME_SECONDS {
                let weak = weak.clone();
                glib::timeout_add_local_once(Duration::from_secs(secs), move || {
                    if let Some(s) = weak.upgrade() {
                        s.refresh_all();
                    }
                });
            }
        }) {
            self.subscriptions.borrow_mut().push(sub);
        }

        // Read each service when it appears (now, or when it starts later), and clear it when
        // it goes away.
        let watch = |name: &'static str, appeared: fn(&Rc<Self>), vanished: fn(&Rc<Self>)| {
            let (w1, w2) = (Rc::downgrade(self), Rc::downgrade(self));
            gio::bus_watch_name_on_connection(
                &bus,
                name,
                gio::BusNameWatcherFlags::NONE,
                move |_, _, _| {
                    if let Some(s) = w1.upgrade() {
                        appeared(&s);
                    }
                },
                move |_, _| {
                    if let Some(s) = w2.upgrade() {
                        vanished(&s);
                    }
                },
            )
        };
        let watchers = vec![
            watch(UPOWER, |s| s.refresh_battery(), |s| s.update(|n| n.battery = None)),
            watch(NM, |s| s.refresh_network(), |s| {
                s.access_point.replace(None);
                s.update(|n| n.network = Network::default());
            }),
            watch(BLUEZ, |s| s.refresh_bluetooth(), |s| s.update(|n| n.bluetooth = Bluetooth::default())),
        ];
        self._watchers.replace(watchers);
    }

    fn refresh_all(self: &Rc<Self>) {
        self.refresh_volume();
        self.refresh_battery();
        self.refresh_network();
        self.refresh_bluetooth();
    }

    /// Runs `read` again after the next retry delay. False when out of retries.
    fn retry(self: &Rc<Self>, attempt: usize, read: fn(&Rc<Self>, usize)) -> bool {
        let Some(secs) = RETRY_SECONDS.get(attempt) else { return false };
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(*secs), move || {
            if let Some(s) = weak.upgrade() {
                read(&s, attempt + 1);
            }
        });
        true
    }

    pub fn refresh_volume(self: &Rc<Self>) {
        self.read_volume(0);
    }

    fn read_volume(self: &Rc<Self>, attempt: usize) {
        let argv = ["wpctl", "get-volume", "@DEFAULT_AUDIO_SINK@"].map(std::ffi::OsStr::new);
        let Ok(process) = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE) else {
            return;
        };
        let weak = Rc::downgrade(self);
        process.communicate_utf8_async(None, gio::Cancellable::NONE, move |r| {
            let volume = r.ok().and_then(|(out, _)| out).and_then(|out| audio::parse(&out));
            let Some(s) = weak.upgrade() else { return };
            // The sound device can be missing for a moment (e.g. just after waking up).
            if volume.is_none() && s.snapshot.borrow().volume.is_some() && s.retry(attempt, Self::read_volume) {
                return;
            }
            s.update(|n| n.volume = volume);
        });
    }

    /// Shows a volume change made by Suave right away.
    pub fn set_volume(&self, volume: Option<audio::Volume>) {
        self.update(|n| n.volume = volume);
    }

    fn refresh_battery(self: &Rc<Self>) {
        self.read_battery(0);
    }

    fn read_battery(self: &Rc<Self>, attempt: usize) {
        let Some(bus) = &self.bus else { return };
        let weak = Rc::downgrade(self);
        let args = (UPOWER_DEVICE,).to_variant();
        dbus::call_async(bus, UPOWER, DISPLAY_DEVICE, PROPERTIES, "GetAll", Some(&args), READ_TIMEOUT_MS, move |r| {
            let Some(s) = weak.upgrade() else { return };
            let Some(props) = r.ok().and_then(|v| v.child_value(0).get::<HashMap<String, glib::Variant>>()) else {
                // No answer: keep showing the last battery state and ask again.
                s.retry(attempt, Self::read_battery);
                return;
            };
            let battery = power::parse_battery(&props);
            // While waking up, UPower can briefly report no battery at all.
            if battery.is_none() && s.snapshot.borrow().battery.is_some() && s.retry(attempt, Self::read_battery) {
                return;
            }
            s.update(|n| n.battery = battery);
        });
    }

    fn refresh_network(self: &Rc<Self>) {
        self.read_network(0);
    }

    fn read_network(self: &Rc<Self>, attempt: usize) {
        let Some(bus) = self.bus.clone() else { return };
        let generation = self.network_generation.get() + 1;
        self.network_generation.set(generation);
        let weak = Rc::downgrade(self);
        dbus::get_all_async(&bus.clone(), NM, NM_PATH, NM, move |nm| {
            let Some(s) = weak.upgrade() else { return };
            if s.network_generation.get() != generation {
                return;
            }
            if nm.is_empty() {
                s.retry(attempt, Self::read_network);
                return;
            }
            let wifi_enabled = dbus::prop::<bool>(&nm, "WirelessEnabled").unwrap_or(false);
            let path = |key: &str| {
                nm.get(key).and_then(|v| v.str().map(str::to_string)).filter(|p| p != "/")
            };
            let (active, connecting) = match (path("PrimaryConnection"), path("ActivatingConnection")) {
                (Some(p), _) => (p, false),
                (None, Some(p)) => (p, true),
                (None, None) => {
                    s.follow_access_point(None);
                    s.update(|n| n.network = Network { kind: NetKind::Offline, wifi_enabled, ..Default::default() });
                    return;
                }
            };
            let weak = Rc::downgrade(&s);
            dbus::get_all_async(&bus, NM, &active, NM_ACTIVE, move |conn| {
                let Some(s) = weak.upgrade() else { return };
                if s.network_generation.get() != generation {
                    return;
                }
                if conn.is_empty() {
                    s.retry(attempt, Self::read_network);
                    return;
                }
                let name = dbus::prop::<String>(&conn, "Id").unwrap_or_default();
                let ctype = dbus::prop::<String>(&conn, "Type").unwrap_or_default();
                let kind = match ctype.as_str() {
                    _ if connecting => NetKind::Connecting,
                    "802-11-wireless" => NetKind::Wifi,
                    "802-3-ethernet" => NetKind::Wired,
                    _ => NetKind::Other,
                };
                let ap = (ctype == "802-11-wireless")
                    .then(|| conn.get("SpecificObject").and_then(|v| v.str().map(str::to_string)))
                    .flatten()
                    .filter(|p| p != "/");
                let network = Network { kind, wifi_enabled, name, strength: s.snapshot.borrow().network.strength };
                s.update(|n| n.network = network);
                s.follow_access_point(ap);
            });
        });
    }

    /// Follows the Wi-Fi access point's signal strength (one object, not every network).
    fn follow_access_point(self: &Rc<Self>, path: Option<String>) {
        if self.access_point.borrow().as_ref().map(|(p, _)| p) == path.as_ref() {
            return;
        }
        let (Some(path), Some(bus)) = (path, self.bus.clone()) else {
            self.access_point.replace(None);
            return;
        };
        let weak = Rc::downgrade(self);
        let sub = bus.subscribe_to_signal(Some(NM), Some(PROPERTIES), Some("PropertiesChanged"), Some(&path), None, gio::DBusSignalFlags::NONE, move |sig| {
            let Some(s) = weak.upgrade() else { return };
            if let Some((_, changed, _)) = sig.parameters.get::<(String, HashMap<String, glib::Variant>, Vec<String>)>()
                && let Some(strength) = changed.get("Strength").and_then(|v| v.get::<u8>())
            {
                s.update(|n| n.network.strength = strength);
            }
        });
        self.access_point.replace(Some((path.clone(), sub)));
        let weak: Weak<Self> = Rc::downgrade(self);
        dbus::get_all_async(&bus, NM, &path, NM_AP, move |ap| {
            if let (Some(s), Some(strength)) = (weak.upgrade(), dbus::prop::<u8>(&ap, "Strength")) {
                s.update(|n| n.network.strength = strength);
            }
        });
    }

    fn refresh_bluetooth(self: &Rc<Self>) {
        self.read_bluetooth(0);
    }

    fn read_bluetooth(self: &Rc<Self>, attempt: usize) {
        // Several signals usually arrive together; read once for all of them.
        if self.bluetooth_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(250), move || {
            let Some(s) = weak.upgrade() else { return };
            s.bluetooth_pending.set(false);
            let Some(bus) = s.bus.clone() else { return };
            let weak = Rc::downgrade(&s);
            dbus::call_async(&bus, BLUEZ, "/", OBJECT_MANAGER, "GetManagedObjects", None, READ_TIMEOUT_MS, move |r| {
                let Some(s) = weak.upgrade() else { return };
                let Some(objects) = r.ok().and_then(|v| dbus::parse_objects(&v.child_value(0))) else {
                    // No answer (BlueZ busy, e.g. just after waking up): keep the last state.
                    s.retry(attempt, Self::read_bluetooth);
                    return;
                };
                let mut bt = Bluetooth::default();
                let mut names: Vec<String> = Vec::new();
                for ifaces in objects.values() {
                    if let Some(a) = ifaces.get(ADAPTER) {
                        bt.available = true;
                        bt.powered |= dbus::prop::<bool>(a, "Powered").unwrap_or(false);
                    }
                    if let Some(d) = ifaces.get(DEVICE)
                        && dbus::prop::<bool>(d, "Connected") == Some(true)
                    {
                        let name = dbus::prop::<String>(d, "Alias").or_else(|| dbus::prop::<String>(d, "Name")).unwrap_or_default();
                        names.push(name);
                    }
                }
                names.sort();
                bt.connected = names;
                // Many laptops remove the Bluetooth adapter while asleep and add it back a few
                // seconds after waking up.
                if !bt.available && s.snapshot.borrow().bluetooth.available && s.retry(attempt, Self::read_bluetooth) {
                    return;
                }
                s.update(|n| n.bluetooth = bt);
            });
        });
    }

    /// Turns Wi-Fi on or off. `done` gets an error message to show.
    pub fn set_wifi(&self, on: bool, done: impl FnOnce(Result<(), String>) + 'static) {
        let Some(bus) = &self.bus else { return done(Err("NetworkManager isn't running".into())) };
        dbus::set_async(bus, NM, NM_PATH, NM, "WirelessEnabled", on.to_variant(), move |r| {
            done(r.map(|_| ()).map_err(|e| dbus::error_text(&e)))
        });
    }

    /// Turns every Bluetooth adapter on or off.
    pub fn set_bluetooth(&self, on: bool, done: impl FnOnce(Result<(), String>) + 'static) {
        let Some(bus) = self.bus.clone() else { return done(Err("Bluetooth isn't available".into())) };
        dbus::call_async(&bus.clone(), BLUEZ, "/", OBJECT_MANAGER, "GetManagedObjects", None, 5000, move |r| {
            let objects = r.ok().and_then(|v| dbus::parse_objects(&v.child_value(0))).unwrap_or_default();
            let adapters: Vec<String> = objects.iter().filter(|(_, i)| i.contains_key(ADAPTER)).map(|(p, _)| p.clone()).collect();
            let Some(first) = adapters.first() else { return done(Err("no Bluetooth adapter".into())) };
            for other in &adapters[1..] {
                dbus::set_async(&bus, BLUEZ, other, ADAPTER, "Powered", on.to_variant(), |_| ());
            }
            dbus::set_async(&bus, BLUEZ, first, ADAPTER, "Powered", on.to_variant(), move |r| {
                done(r.map(|_| ()).map_err(|e| dbus::error_text(&e)))
            });
        });
    }
}
