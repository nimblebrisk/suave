// SPDX-License-Identifier: GPL-3.0-or-later
//! Network & Connectivity: Wi-Fi and Ethernet through NetworkManager's D-Bus API, and
//! Bluetooth (see `bluetooth.rs`).

use gtk::glib::{self, Variant, variant::ObjectPath};
use gtk::prelude::*;
use gtk::gio;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use suave::config::Config;
use suave::dbus::{self, Objects};

use crate::live::{self, KeyedList, ListRow, ObjectCache};
use crate::widgets::{self, Group};
use crate::{App, Page};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const IP4_CONFIG: &str = "org.freedesktop.NetworkManager.IP4Config";

const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";

// NetworkManager device states and reasons used below.
const STATE_DISCONNECTED: u32 = 30;
const STATE_ACTIVATED: u32 = 100;
const STATE_FAILED: u32 = 120;
const REASON_NO_SECRETS: u32 = 7;
const REASON_SUPPLICANT_DISCONNECT: u32 = 8;
const REASON_SUPPLICANT_TIMEOUT: u32 = 11;
const REASON_SSID_NOT_FOUND: u32 = 53;

// The secret agent: NetworkManager asks it for Wi-Fi passwords it doesn't have, and for a
// new one when the last one was rejected. That request is the only reliable sign of a wrong
// password: NetworkManager also pauses to ask for one when it just hasn't stored it.
const AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const AGENT_IFACE: &str = "org.freedesktop.NetworkManager.SecretAgent";
const AGENT_XML: &str = r#"
<node>
  <interface name="org.freedesktop.NetworkManager.SecretAgent">
    <method name="GetSecrets">
      <arg type="a{sa{sv}}" direction="in"/><arg type="o" direction="in"/><arg type="s" direction="in"/>
      <arg type="as" direction="in"/><arg type="u" direction="in"/><arg type="a{sa{sv}}" direction="out"/>
    </method>
    <method name="CancelGetSecrets"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
    <method name="SaveSecrets"><arg type="a{sa{sv}}" direction="in"/><arg type="o" direction="in"/></method>
    <method name="DeleteSecrets"><arg type="a{sa{sv}}" direction="in"/><arg type="o" direction="in"/></method>
  </interface>
</node>"#;
const SECRETS_ALLOW_INTERACTION: u32 = 0x1;
const SECRETS_REQUEST_NEW: u32 = 0x2;
const ERROR_NO_SECRETS: &str = "org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
const ERROR_USER_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.UserCanceled";
const WIFI_SECURITY: &str = "802-11-wireless-security";

type Settings = HashMap<String, HashMap<String, Variant>>;

/// How long to wait for a join to finish before giving up, if NetworkManager never says.
const JOIN_TIMEOUT_SECS: u64 = 45;

const TYPE_ETHERNET: u32 = 1;
const TYPE_WIFI: u32 = 2;

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Network.title());
    match dbus::system() {
        Some(bus) if dbus::has_owner(&bus, NM) => {
            let net = Network::new(app, &page, bus);
            let weak = Rc::downgrade(&net);
            // Follow NetworkManager only while the page is on screen.
            app.on_visibility(Page::Network, move |visible| {
                let Some(net) = weak.upgrade() else { return };
                if visible {
                    net.scan_wanted.set(true);
                    net.cache.start();
                } else {
                    net.cache.stop();
                }
            });
            app.keep(net);
        }
        _ => {
            let group = Group::new(&page, "Wi-Fi & Ethernet", None);
            let note = widgets::row_box(
                "NetworkManager isn't running",
                Some("Install networkmanager and enable it with: sudo systemctl enable --now NetworkManager"),
            );
            group.add(&note);
        }
    }
    crate::bluetooth::section(app, &page);
    page.upcast()
}

#[derive(Clone, Debug)]
struct AccessPoint {
    path: String,
    ssid: String,
    strength: u8,
    security: Security,
}

// Two access points look the same on the page if they differ only in exact signal strength.
impl PartialEq for AccessPoint {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
            && self.ssid == other.ssid
            && self.security == other.security
            && signal_level(self.strength) == signal_level(other.strength)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Security {
    Open,
    Psk,
    Sae,
    Enterprise,
    Wep,
}

#[derive(Clone, Debug, PartialEq)]
struct Device {
    path: String,
    interface: String,
    kind: u32,
    state: u32,
    ip: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Snapshot {
    wifi_enabled: bool,
    wifi_hw_enabled: bool,
    wifi: Option<Device>,
    active_ap: Option<String>,
    aps: Vec<AccessPoint>,
    /// SSID -> saved connection paths.
    saved: Vec<(String, String)>,
    ethernet: Vec<Device>,
}

struct Network {
    app: Weak<App>,
    bus: gio::DBusConnection,
    /// NetworkManager's devices and access points, kept up to date from its signals.
    cache: Rc<ObjectCache>,
    /// Saved connection → its Wi-Fi network name ("" if not Wi-Fi; `None` while reading).
    /// Read once per connection: these aren't in NetworkManager's object list.
    saved: RefCell<HashMap<String, Option<String>>>,
    /// Scan for networks once the Wi-Fi device is known (the page just opened).
    scan_wanted: std::cell::Cell<bool>,
    wifi_switch: gtk::Switch,
    wifi_rows: KeyedList<WifiRow>,
    hidden_button: gtk::Button,
    ethernet_group: Group,
    ethernet_rows: KeyedList<EthernetRow>,
    last: RefCell<Option<Snapshot>>,
    updating: std::cell::Cell<bool>,
    /// A network we asked to join, to report it if joining fails.
    pending: RefCell<Option<Pending>>,
    /// NetworkManager's device state changes, so a failed join is reported right away.
    _state_signal: RefCell<Option<gio::SignalSubscription>>,
    agent_registered: std::cell::Cell<bool>,
    /// The password dialog open for NetworkManager.
    secret_dialog: RefCell<Option<SecretRequest>>,
}

/// NetworkManager's unanswered request for a password, and the dialog asking for it.
struct SecretRequest {
    connection: String,
    dialog: gtk::Window,
    reply: Reply,
}

/// Taken (left empty) once answered, so NetworkManager gets exactly one answer.
type Reply = Rc<RefCell<Option<gio::DBusMethodInvocation>>>;

#[derive(Clone)]
struct Pending {
    ssid: String,
    device: String,
    /// The saved connection being activated, once known.
    connection: Option<String>,
    /// True if that connection was made for this attempt (and so is deleted if it's abandoned).
    created: bool,
    /// The password typed for this attempt, given to NetworkManager if it asks for it.
    password: Option<String>,
    /// The person cancelled a password request, so a failure needs no message.
    canceled: bool,
    since: std::time::Instant,
}

/// What a Wi-Fi row shows; its buttons act on the latest one.
#[derive(Clone, PartialEq)]
struct WifiModel {
    ap: AccessPoint,
    active: bool,
    connecting: bool,
    /// Saved connections for this network.
    saved: Vec<String>,
    device: String,
}

struct WifiRow {
    row: ListRow,
    lock: gtk::Image,
    forget: gtk::Button,
    action: gtk::Button,
    model: Rc<RefCell<Option<WifiModel>>>,
}

impl AsRef<gtk::Widget> for WifiRow {
    fn as_ref(&self) -> &gtk::Widget {
        self.row.root.upcast_ref()
    }
}

impl WifiRow {
    fn update(&self, m: &WifiModel) {
        if self.model.borrow().as_ref() == Some(m) {
            return;
        }
        self.row.set_icon(signal_icon(m.ap.strength));
        self.row.set_title(&m.ap.ssid);
        let subtitle = if m.active {
            Some(if m.connecting { "Connecting…" } else { "Connected" })
        } else if !m.saved.is_empty() {
            Some("Saved")
        } else {
            None
        };
        self.row.set_subtitle(subtitle);
        live::set_visible(&self.lock, m.ap.security != Security::Open);
        live::set_visible(&self.forget, !m.saved.is_empty());
        live::set_button_label(&self.action, if m.active { "Disconnect" } else { "Connect" });
        self.model.replace(Some(m.clone()));
    }
}

struct EthernetRow {
    row: ListRow,
    button: gtk::Button,
    model: Rc<RefCell<Option<Device>>>,
}

impl AsRef<gtk::Widget> for EthernetRow {
    fn as_ref(&self) -> &gtk::Widget {
        self.row.root.upcast_ref()
    }
}

impl EthernetRow {
    fn update(&self, dev: &Device) {
        if self.model.borrow().as_ref() == Some(dev) {
            return;
        }
        let (status, connected) = ethernet_status(dev);
        self.row.set_title(&format!("Wired ({})", dev.interface));
        self.row.set_subtitle(Some(&status));
        // Nothing to do with an unplugged or unmanaged port.
        live::set_visible(&self.button, dev.state != 20 && dev.state != 10);
        live::set_button_label(&self.button, if connected { "Disconnect" } else { "Connect" });
        self.model.replace(Some(dev.clone()));
    }
}

fn ethernet_status(dev: &Device) -> (String, bool) {
    match dev.state {
        100 => (format!("Connected{}", dev.ip.as_ref().map(|ip| format!(" — {ip}")).unwrap_or_default()), true),
        40..=90 => ("Connecting…".to_string(), true),
        20 => ("Cable unplugged".to_string(), false),
        10 => ("Not managed by NetworkManager".to_string(), false),
        _ => ("Disconnected".to_string(), false),
    }
}

impl Network {
    fn new(app: &Rc<App>, page: &gtk::Box, bus: gio::DBusConnection) -> Rc<Self> {
        let wifi = Group::new(page, "Wi-Fi", None);
        let wifi_switch = gtk::Switch::new();
        let hidden_button = widgets::button("Hidden Network…", &[]);
        hidden_button.set_tooltip_text(Some("Connect to a network that doesn't broadcast its name"));
        let header = widgets::row_box("Wi-Fi", None);
        hidden_button.set_valign(gtk::Align::Center);
        wifi_switch.set_valign(gtk::Align::Center);
        header.append(&hidden_button);
        header.append(&wifi_switch);
        wifi.add(&header);
        let weak = Rc::downgrade(app);
        wifi.switch(
            "Fix Wi-Fi after sleep",
            Some("Turns Wi-Fi off and on if it wakes up connected but not working."),
            !Config::load().0.skip_wifi_repair,
            move |on| {
                if let Some(app) = weak.upgrade() {
                    app.save(|c| c.skip_wifi_repair = !on);
                }
            },
        );
        let wifi_rows = KeyedList::new();
        wifi.add(&wifi_rows.widget);

        let ethernet_group = Group::new(page, "Ethernet", None);
        let ethernet_rows = KeyedList::new();
        ethernet_group.add(&ethernet_rows.widget);
        ethernet_group.set_visible(false);

        // NetworkManager sends signal-strength changes often; show them at most twice a second.
        let cache = ObjectCache::new(&bus, NM, "/org/freedesktop", 500);
        let net = Rc::new(Self {
            app: Rc::downgrade(app),
            bus,
            cache,
            saved: RefCell::default(),
            scan_wanted: std::cell::Cell::new(false),
            wifi_switch,
            wifi_rows,
            hidden_button,
            ethernet_group,
            ethernet_rows,
            last: RefCell::default(),
            updating: std::cell::Cell::new(false),
            pending: RefCell::default(),
            _state_signal: RefCell::default(),
            agent_registered: std::cell::Cell::new(false),
            secret_dialog: RefCell::default(),
        });
        let weak = Rc::downgrade(&net);
        let subscription = net.bus.subscribe_to_signal(
            Some(NM),
            Some(DEVICE),
            Some("StateChanged"),
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some(net) = weak.upgrade() else { return };
                if let Some((new, old, reason)) = signal.parameters.get::<(u32, u32, u32)>() {
                    net.device_state_changed(signal.object_path, new, old, reason);
                }
            },
        );
        net._state_signal.replace(Some(subscription));
        net.wifi_switch.connect_active_notify(glib::clone!(
            #[weak]
            net,
            move |s| {
                if net.updating.get() {
                    return;
                }
                let on = s.is_active();
                let weak = Rc::downgrade(&net);
                dbus::set_async(&net.bus, NM, NM_PATH, NM, "WirelessEnabled", on.to_variant(), move |r| {
                    if let Some(net) = weak.upgrade() {
                        if let Err(e) = r {
                            net.toast(&format!("Couldn't turn Wi-Fi {}: {}", if on { "on" } else { "off" }, dbus::error_text(&e)));
                        }
                        net.refresh();
                    }
                });
            }
        ));
        net.hidden_button.connect_clicked(glib::clone!(
            #[weak]
            net,
            move |_| net.connect_hidden()
        ));
        let weak = Rc::downgrade(&net);
        net.cache.connect_changed(move || {
            if let Some(net) = weak.upgrade() {
                net.update();
            }
        });
        net
    }

    fn toast(&self, text: &str) {
        if let Some(app) = self.app.upgrade() {
            app.toast(text);
        }
    }

    /// After an action: read everything again, in case NetworkManager doesn't signal it.
    fn refresh(&self) {
        self.cache.refetch();
    }

    /// Shows the cached state; cheap, as only what changed is redrawn.
    fn update(self: &Rc<Self>) {
        self.read_saved_connections();
        let snap = snapshot(&self.cache.objects(), &self.saved.borrow());
        if self.scan_wanted.get() && snap.wifi.is_some() {
            self.scan_wanted.set(false);
            self.scan(&snap);
        }
        if self.last.borrow().as_ref() == Some(&snap) {
            return;
        }
        self.updating.set(true);
        if self.wifi_switch.is_active() != snap.wifi_enabled {
            self.wifi_switch.set_active(snap.wifi_enabled);
        }
        self.updating.set(false);
        self.wifi_switch.set_sensitive(snap.wifi.is_some() && snap.wifi_hw_enabled);
        self.hidden_button.set_sensitive(snap.wifi.is_some() && snap.wifi_enabled);
        self.render_wifi(&snap);
        self.render_ethernet(&snap);
        self.last.replace(Some(snap));
    }

    /// Reads the network name of saved connections not seen yet, in the background.
    fn read_saved_connections(self: &Rc<Self>) {
        let paths: Vec<String> = self.cache.objects().iter().filter(|(_, i)| i.contains_key(CONNECTION)).map(|(p, _)| p.clone()).collect();
        let mut saved = self.saved.borrow_mut();
        saved.retain(|p, _| paths.contains(p));
        for path in paths {
            if saved.contains_key(&path) {
                continue;
            }
            saved.insert(path.clone(), None);
            let weak = Rc::downgrade(self);
            dbus::call_async(&self.bus, NM, &path.clone(), CONNECTION, "GetSettings", None, 10_000, move |r| {
                let Some(net) = weak.upgrade() else { return };
                let ssid = r
                    .ok()
                    .and_then(|v| v.child_value(0).get::<Settings>())
                    .and_then(|s| s.get("802-11-wireless").and_then(|w| dbus::prop::<Vec<u8>>(w, "ssid")))
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                if let Some(entry) = net.saved.borrow_mut().get_mut(&path) {
                    *entry = Some(ssid);
                }
                net.update();
            });
        }
    }

    /// The fallback for a join NetworkManager never reports back on: give up after a while.
    /// (The usual results arrive through `device_state_changed`.)
    fn give_up_later(self: &Rc<Self>, since: std::time::Instant) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local_once(JOIN_TIMEOUT_SECS as u32, move || {
            let Some(net) = weak.upgrade() else { return };
            let timed_out = net.pending.borrow().as_ref().is_some_and(|p| p.since == since);
            if timed_out {
                let ssid = net.pending.take().map(|p| p.ssid).unwrap_or_default();
                net.close_secret_dialog();
                net.toast(&format!("Couldn't connect to “{ssid}”. The network didn't respond."));
            }
        });
    }

    fn expect(self: &Rc<Self>, ssid: &str, device: &str, connection: Option<&str>, password: Option<String>) {
        self.ensure_agent();
        // A new attempt replaces any earlier one still asking for a password.
        self.close_secret_dialog();
        let since = std::time::Instant::now();
        self.pending.replace(Some(Pending {
            ssid: ssid.to_string(),
            device: device.to_string(),
            connection: connection.map(str::to_string),
            created: false,
            password,
            canceled: false,
            since,
        }));
        self.give_up_later(since);
    }

    /// Reports how a join ended as soon as NetworkManager says. (Asking again for a wrong
    /// password is the secret agent's job, in `get_secrets`.)
    fn device_state_changed(self: &Rc<Self>, device: &str, new: u32, old: u32, reason: u32) {
        let Some(p) = self.pending.borrow().clone().filter(|p| p.device == device) else { return };
        match new {
            STATE_ACTIVATED => {
                self.pending.replace(None);
                self.store_password(&p);
            }
            STATE_FAILED => {
                self.pending.replace(None);
                self.close_secret_dialog();
                if p.canceled {
                    // Don't keep a new network saved with a password that doesn't work.
                    if p.created
                        && let Some(c) = &p.connection
                    {
                        dbus::call_async(&self.bus, NM, c, CONNECTION, "Delete", None, 10_000, |_| {});
                    }
                } else if matches!(reason, REASON_NO_SECRETS | REASON_SUPPLICANT_DISCONNECT) {
                    self.toast(&format!("“{}” didn't accept the password.", p.ssid));
                } else {
                    self.toast(&format!("Couldn't connect to “{}”. {}", p.ssid, failure_reason(reason)));
                }
            }
            // Cancelled from elsewhere (e.g. Wi-Fi switched off) before it finished.
            STATE_DISCONNECTED if old > STATE_DISCONNECTED => {
                self.pending.replace(None);
                self.close_secret_dialog();
            }
            _ => {}
        }
        self.update();
    }

    /// Registers the secret agent, once, before the first join. NetworkManager forgets it
    /// when this program exits.
    fn ensure_agent(self: &Rc<Self>) {
        if self.agent_registered.get() {
            return;
        }
        let Ok(node) = gio::DBusNodeInfo::for_xml(AGENT_XML) else { return };
        let Some(iface) = node.lookup_interface(AGENT_IFACE) else { return };
        let weak = Rc::downgrade(self);
        let registered = self
            .bus
            .register_object(AGENT_PATH, &iface)
            .method_call(move |_, sender, _, _, method, params, invocation| match weak.upgrade() {
                Some(net) => net.agent_call(sender, method, &params, invocation),
                None => invocation.return_dbus_error(ERROR_NO_SECRETS, "Settings closed"),
            })
            .build();
        if let Err(e) = registered {
            return eprintln!("suave-settings: couldn't export the Wi-Fi secret agent: {e}");
        }
        let manager = "org.freedesktop.NetworkManager.AgentManager";
        let id = "io.github.nimblebrisk.Suave.Settings";
        match dbus::call(&self.bus, NM, "/org/freedesktop/NetworkManager/AgentManager", manager, "Register", Some(&(id,).to_variant())) {
            Ok(_) => self.agent_registered.set(true),
            Err(e) => eprintln!("suave-settings: Wi-Fi secret agent not registered: {}", dbus::error_text(&e)),
        }
    }

    fn agent_call(self: &Rc<Self>, sender: Option<&str>, method: &str, params: &Variant, invocation: gio::DBusMethodInvocation) {
        // Only NetworkManager may ask: the reply can hold the password just typed.
        let nm_owner = dbus::call(&self.bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetNameOwner", Some(&(NM,).to_variant()))
            .ok()
            .and_then(|v| v.child_value(0).get::<String>());
        if sender.is_none() || sender.map(str::to_string) != nm_owner {
            return invocation.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "Only NetworkManager may call this");
        }
        match method {
            "GetSecrets" => {
                let connection = params.child_value(0).get::<Settings>().unwrap_or_default();
                let path = params.child_value(1).str().unwrap_or_default().to_string();
                let setting = params.child_value(2).str().unwrap_or_default().to_string();
                let flags = params.child_value(4).get::<u32>().unwrap_or(0);
                self.get_secrets(connection, path, &setting, flags, invocation);
            }
            "CancelGetSecrets" => {
                let path = params.child_value(0).str().unwrap_or_default().to_string();
                if self.secret_dialog.borrow().as_ref().is_some_and(|r| r.connection == path) {
                    self.close_secret_dialog();
                }
                invocation.return_value(None);
            }
            // Passwords stay with NetworkManager (see `store_password`); nothing to keep here.
            _ => invocation.return_value(None),
        }
    }

    fn get_secrets(self: &Rc<Self>, connection: Settings, path: String, setting: &str, flags: u32, invocation: gio::DBusMethodInvocation) {
        let key_mgmt = connection.get(WIFI_SECURITY).and_then(|s| dbus::prop::<String>(s, "key-mgmt"));
        let ssid = connection
            .get("802-11-wireless")
            .and_then(|w| dbus::prop::<Vec<u8>>(w, "ssid"))
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        if setting != WIFI_SECURITY || !matches!(key_mgmt.as_deref(), Some("wpa-psk" | "sae")) {
            // Not a plain Wi-Fi password (e.g. a VPN, or a network with a username).
            return invocation.return_dbus_error(ERROR_NO_SECRETS, "Not handled by Suave Settings");
        }
        let wrong = flags & SECRETS_REQUEST_NEW != 0;
        let ours = |p: &Pending| p.ssid == ssid || p.connection.as_deref() == Some(path.as_str());
        if let Some(p) = self.pending.borrow_mut().as_mut().filter(|p| ours(p)) {
            // Learn which connection this attempt uses, to fix or delete it later.
            p.connection.get_or_insert_with(|| path.clone());
            if !wrong && let Some(password) = &p.password {
                return invocation.return_value(Some(&(psk_secrets(password),).to_variant()));
            }
        }
        if flags & SECRETS_ALLOW_INTERACTION == 0 {
            return invocation.return_dbus_error(ERROR_NO_SECRETS, "No password stored");
        }
        let is_psk = key_mgmt.as_deref() == Some("wpa-psk");
        self.ask_secret(ssid, path, wrong, is_psk, Rc::new(RefCell::new(Some(invocation))));
    }

    /// Asks for the password NetworkManager wants, and answers it.
    fn ask_secret(self: &Rc<Self>, ssid: String, path: String, wrong: bool, is_psk: bool, reply: Reply) {
        let Some(app) = self.app.upgrade() else {
            if let Some(inv) = reply.take() {
                inv.return_dbus_error(ERROR_NO_SECRETS, "Settings closed");
            }
            return;
        };
        self.close_secret_dialog();
        let (title, message) = if wrong {
            ("Wrong Password", format!("“{ssid}” didn't accept that password. Try again:"))
        } else {
            ("Password Required", format!("Enter the password for “{ssid}”."))
        };
        let dialog = widgets::ask_text(
            &app,
            title,
            &message,
            true,
            "Connect",
            glib::clone!(
                #[weak(rename_to = net)]
                self,
                #[strong]
                reply,
                #[strong]
                ssid,
                #[strong]
                path,
                move |password| {
                    net.secret_dialog.replace(None);
                    // NetworkManager may have stopped waiting (CancelGetSecrets).
                    let Some(inv) = reply.borrow_mut().take() else { return };
                    match password {
                        Some(pw) if is_psk && pw.len() < 8 => {
                            net.toast("Wi-Fi passwords are at least 8 characters long.");
                            // A new dialog takes over the request; this one is destroyed next.
                            let next = Rc::new(RefCell::new(Some(inv)));
                            net.ask_secret(ssid.clone(), path.clone(), wrong, is_psk, next);
                        }
                        Some(pw) => {
                            if let Some(p) = net.pending.borrow_mut().as_mut() {
                                p.password = Some(pw.clone());
                            }
                            inv.return_value(Some(&(psk_secrets(&pw),).to_variant()));
                        }
                        None => {
                            if let Some(p) = net.pending.borrow_mut().as_mut() {
                                p.canceled = true;
                            }
                            inv.return_dbus_error(ERROR_USER_CANCELED, "Cancelled");
                        }
                    }
                }
            ),
        );
        self.secret_dialog.replace(Some(SecretRequest { connection: path, dialog, reply }));
    }

    /// Closes the password dialog without an answer from the person (NetworkManager stopped
    /// waiting, or the attempt ended). NetworkManager still gets a reply, as it expects.
    fn close_secret_dialog(&self) {
        let request = self.secret_dialog.take();
        if let Some(r) = request {
            if let Some(inv) = r.reply.take() {
                inv.return_dbus_error(ERROR_USER_CANCELED, "Cancelled");
            }
            r.dialog.destroy();
        }
    }

    /// After a successful join, makes sure NetworkManager keeps the password itself, so the
    /// laptop reconnects on its own later (when Suave Settings isn't running to answer).
    fn store_password(self: &Rc<Self>, p: &Pending) {
        let (Some(path), Some(password)) = (p.connection.clone(), p.password.clone()) else { return };
        let Some(mut settings) = self.connection_settings(&path) else { return };
        let Some(security) = settings.get_mut(WIFI_SECURITY) else { return };
        if dbus::prop::<u32>(security, "psk-flags").unwrap_or(0) == 0 {
            return; // Already kept by NetworkManager.
        }
        security.insert("psk".to_string(), password.to_variant());
        security.insert("psk-flags".to_string(), 0u32.to_variant());
        dbus::call_async(&self.bus, NM, &path, CONNECTION, "Update", Some(&(settings,).to_variant()), 10_000, |r| {
            if let Err(e) = r {
                eprintln!("suave-settings: couldn't store the Wi-Fi password: {}", dbus::error_text(&e));
            }
        });
    }

    fn connection_settings(&self, path: &str) -> Option<Settings> {
        let reply = dbus::call(&self.bus, NM, path, CONNECTION, "GetSettings", None).ok()?;
        reply.child_value(0).get()
    }

    fn render_wifi(self: &Rc<Self>, snap: &Snapshot) {
        let note = match &snap.wifi {
            None => Some("No Wi-Fi adapter found."),
            Some(_) if !snap.wifi_hw_enabled => Some("Wi-Fi is switched off with a hardware switch or key."),
            Some(_) if !snap.wifi_enabled => Some("Wi-Fi is off."),
            Some(_) if snap.aps.is_empty() => Some("Looking for networks…"),
            Some(_) => None,
        };
        self.wifi_rows.set_note(note);
        let Some(dev) = snap.wifi.as_ref().filter(|_| note.is_none()) else {
            return self.wifi_rows.sync(&[] as &[WifiModel], |_| String::new(), |_| self.new_wifi_row(), |_, _| {});
        };
        let models: Vec<WifiModel> = snap
            .aps
            .iter()
            .map(|ap| WifiModel {
                ap: ap.clone(),
                active: snap.active_ap.as_deref() == Some(ap.path.as_str()),
                connecting: (40..100).contains(&dev.state),
                saved: snap.saved.iter().filter(|(s, _)| *s == ap.ssid).map(|(_, p)| p.clone()).collect(),
                device: dev.path.clone(),
            })
            .collect();
        self.wifi_rows.sync(&models, |m| m.ap.ssid.clone(), |_| self.new_wifi_row(), WifiRow::update);
    }

    fn new_wifi_row(self: &Rc<Self>) -> WifiRow {
        let row = ListRow::new();
        let lock = gtk::Image::from_icon_name("system-lock-screen-symbolic");
        lock.add_css_class("suave-dim");
        lock.set_tooltip_text(Some("Secured"));
        row.root.append(&lock);
        let forget = widgets::icon_button("user-trash-symbolic", "Forget this network");
        row.root.append(&forget);
        let action = widgets::button("Connect", &[]);
        action.set_valign(gtk::Align::Center);
        row.root.append(&action);
        let model: Rc<RefCell<Option<WifiModel>>> = Rc::default();
        forget.connect_clicked(glib::clone!(
            #[weak(rename_to = net)]
            self,
            #[strong]
            model,
            move |_| {
                if let Some(m) = model.borrow().clone() {
                    net.forget(&m.ap.ssid, &m.saved);
                }
            }
        ));
        action.connect_clicked(glib::clone!(
            #[weak(rename_to = net)]
            self,
            #[strong]
            model,
            move |_| {
                let Some(m) = model.borrow().clone() else { return };
                if m.active {
                    net.disconnect(&m.device);
                } else if let Some(saved) = m.saved.first() {
                    net.expect(&m.ap.ssid, &m.device, Some(saved), None);
                    net.activate(saved, &m.device, &m.ap.path);
                } else {
                    net.connect_new(&m.device, &m.ap);
                }
            }
        ));
        WifiRow { row, lock, forget, action, model }
    }

    fn render_ethernet(self: &Rc<Self>, snap: &Snapshot) {
        self.ethernet_group.set_visible(!snap.ethernet.is_empty());
        self.ethernet_rows.sync(&snap.ethernet, |d| d.path.clone(), |_| self.new_ethernet_row(), EthernetRow::update);
    }

    fn new_ethernet_row(self: &Rc<Self>) -> EthernetRow {
        let row = ListRow::new();
        row.set_icon("network-wired-symbolic");
        let button = widgets::button("Connect", &[]);
        button.set_valign(gtk::Align::Center);
        row.root.append(&button);
        let model: Rc<RefCell<Option<Device>>> = Rc::default();
        button.connect_clicked(glib::clone!(
            #[weak(rename_to = net)]
            self,
            #[strong]
            model,
            move |_| {
                let Some(dev) = model.borrow().clone() else { return };
                if ethernet_status(&dev).1 {
                    net.disconnect(&dev.path);
                } else {
                    net.activate("/", &dev.path, "/");
                }
            }
        ));
        EthernetRow { row, button, model }
    }

    fn scan(&self, snap: &Snapshot) {
        let Some(dev) = &snap.wifi else { return };
        let options: HashMap<String, Variant> = HashMap::new();
        // Results arrive as NetworkManager signals over the next seconds.
        dbus::call_async(&self.bus, NM, &dev.path, WIRELESS, "RequestScan", Some(&(options,).to_variant()), 10_000, |_| {});
    }

    fn after(self: &Rc<Self>, what: &'static str) -> impl FnOnce(Result<Variant, glib::Error>) + 'static {
        let weak = Rc::downgrade(self);
        move |r| {
            if let Some(net) = weak.upgrade() {
                if let Err(e) = r {
                    net.pending.replace(None);
                    net.toast(&format!("{what}: {}", dbus::error_text(&e)));
                }
                net.refresh();
            }
        }
    }

    fn disconnect(self: &Rc<Self>, device: &str) {
        dbus::call_async(&self.bus, NM, device, DEVICE, "Disconnect", None, 10_000, self.after("Couldn't disconnect"));
    }

    fn activate(self: &Rc<Self>, connection: &str, device: &str, specific: &str) {
        let (Ok(c), Ok(d), Ok(s)) = (ObjectPath::try_from(connection), ObjectPath::try_from(device), ObjectPath::try_from(specific)) else {
            return;
        };
        dbus::call_async(&self.bus, NM, NM_PATH, NM, "ActivateConnection", Some(&(c, d, s).to_variant()), 30_000, self.after("Couldn't connect"));
    }

    fn add_and_activate(self: &Rc<Self>, ssid: &str, settings: Settings, device: &str, ap: &str) {
        let (Ok(d), Ok(a)) = (ObjectPath::try_from(device), ObjectPath::try_from(ap)) else { return };
        let password = settings.get(WIFI_SECURITY).and_then(|s| dbus::prop::<String>(s, "psk"));
        self.expect(ssid, device, None, password);
        let after = self.after("Couldn't connect");
        let weak = Rc::downgrade(self);
        dbus::call_async(&self.bus, NM, NM_PATH, NM, "AddAndActivateConnection", Some(&(settings, d, a).to_variant()), 30_000, move |r| {
            // Remember the new connection, to fix its password or delete it if joining fails.
            if let (Some(net), Ok(reply)) = (weak.upgrade(), &r)
                && let Some(path) = reply.child_value(0).str()
                && let Some(p) = net.pending.borrow_mut().as_mut()
            {
                p.connection = Some(path.to_string());
                p.created = true;
            }
            after(r);
        });
    }

    fn connect_new(self: &Rc<Self>, device: &str, ap: &AccessPoint) {
        let Some(app) = self.app.upgrade() else { return };
        let key_mgmt = match ap.security {
            Security::Open => return self.add_and_activate(&ap.ssid, HashMap::new(), device, &ap.path),
            Security::Psk => "wpa-psk",
            Security::Sae => "sae",
            Security::Enterprise | Security::Wep => {
                return self.toast(&format!(
                    "\"{}\" uses a kind of security Suave Settings can't set up yet. Use nmtui or nm-connection-editor for it.",
                    ap.ssid
                ));
            }
        };
        let device = device.to_string();
        let ap_path = ap.path.clone();
        let ssid = ap.ssid.clone();
        widgets::ask_text(
            &app,
            &format!("Connect to “{}”", ap.ssid),
            "Enter the network's password.",
            true,
            "Connect",
            glib::clone!(
                #[weak(rename_to = net)]
                self,
                move |password| {
                    let Some(password) = password else { return };
                    if password.len() < 8 && key_mgmt == "wpa-psk" {
                        net.toast("Wi-Fi passwords are at least 8 characters long.");
                        return;
                    }
                    let mut security = HashMap::new();
                    security.insert("key-mgmt".to_string(), key_mgmt.to_variant());
                    security.insert("psk".to_string(), password.to_variant());
                    // Kept by NetworkManager, so it reconnects later without asking.
                    security.insert("psk-flags".to_string(), 0u32.to_variant());
                    let mut settings = HashMap::new();
                    settings.insert(WIFI_SECURITY.to_string(), security);
                    net.add_and_activate(&ssid, settings, &device, &ap_path);
                }
            ),
        );
    }

    fn connect_hidden(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else { return };
        let Some(dev) = self.last.borrow().as_ref().and_then(|s| s.wifi.clone()) else { return };
        widgets::ask_text(&app, "Hidden Network", "The network's name (SSID):", false, "Next", glib::clone!(
            #[weak(rename_to = net)]
            self,
            #[weak]
            app,
            move |ssid| {
                let Some(ssid) = ssid.filter(|s| !s.trim().is_empty()) else { return };
                let dev = dev.clone();
                widgets::ask_text(&app, &format!("Connect to “{ssid}”"), "Password (leave empty for an open network):", true, "Connect", glib::clone!(
                    #[weak]
                    net,
                    move |password| {
                        let Some(password) = password else { return };
                        let mut wireless = HashMap::new();
                        wireless.insert("ssid".to_string(), ssid.as_bytes().to_vec().to_variant());
                        wireless.insert("hidden".to_string(), true.to_variant());
                        let mut settings = HashMap::new();
                        settings.insert("802-11-wireless".to_string(), wireless);
                        if !password.is_empty() {
                            let mut security = HashMap::new();
                            security.insert("key-mgmt".to_string(), "wpa-psk".to_variant());
                            security.insert("psk".to_string(), password.to_variant());
                            security.insert("psk-flags".to_string(), 0u32.to_variant());
                            settings.insert(WIFI_SECURITY.to_string(), security);
                        }
                        net.add_and_activate(&ssid, settings, &dev.path, "/");
                    }
                ));
            }
        ));
    }

    fn forget(self: &Rc<Self>, ssid: &str, paths: &[String]) {
        let Some(app) = self.app.upgrade() else { return };
        let paths = paths.to_vec();
        widgets::ask_yes_no(
            &app,
            &format!("Forget “{ssid}”?"),
            "Its saved password is deleted, and this computer stops connecting to it automatically.",
            "Forget",
            "Cancel",
            glib::clone!(
                #[weak(rename_to = net)]
                self,
                move |yes| {
                    if yes {
                        for path in &paths {
                            dbus::call_async(&net.bus, NM, path, CONNECTION, "Delete", None, 10_000, net.after("Couldn't forget the network"));
                        }
                    }
                }
            ),
        );
    }
}

/// Why joining failed, for the reasons people can do something about.
fn failure_reason(reason: u32) -> &'static str {
    match reason {
        REASON_SSID_NOT_FOUND => "The network is out of range.",
        REASON_SUPPLICANT_TIMEOUT => "The network didn't respond. Move closer, or check the password.",
        _ => "Try again, or move closer to the router.",
    }
}

/// What the page shows, worked out from NetworkManager's objects and the saved connections.
fn snapshot(objects: &Objects, saved: &HashMap<String, Option<String>>) -> Snapshot {
    let nm = objects.get(NM_PATH).and_then(|o| o.get(NM));
    let mut snap = Snapshot {
        wifi_enabled: nm.and_then(|p| dbus::prop::<bool>(p, "WirelessEnabled")).unwrap_or(false),
        wifi_hw_enabled: nm.and_then(|p| dbus::prop::<bool>(p, "WirelessHardwareEnabled")).unwrap_or(true),
        ..Default::default()
    };
    // Devices in the order NetworkManager numbered them (".../Devices/2" before ".../Devices/10").
    let mut devices: Vec<&String> = objects.iter().filter(|(_, i)| i.contains_key(DEVICE)).map(|(p, _)| p).collect();
    devices.sort_by_key(|p| (p.len(), p.as_str()));
    for path in devices {
        let p = &objects[path][DEVICE];
        let kind = dbus::prop::<u32>(p, "DeviceType").unwrap_or(0);
        // Skip other kinds, and devices NetworkManager doesn't manage (e.g. virtual ones).
        if (kind != TYPE_WIFI && kind != TYPE_ETHERNET) || dbus::prop::<bool>(p, "Managed") == Some(false) {
            continue;
        }
        let ip = dbus::prop::<ObjectPath>(p, "Ip4Config")
            .and_then(|o| objects.get(o.as_str())?.get(IP4_CONFIG)?.get("AddressData")?.get::<Vec<HashMap<String, Variant>>>())
            .and_then(|list| list.first().and_then(|a| dbus::prop::<String>(a, "address")));
        let device = Device {
            path: path.clone(),
            interface: dbus::prop::<String>(p, "Interface").unwrap_or_default(),
            kind,
            state: dbus::prop::<u32>(p, "State").unwrap_or(0),
            ip,
        };
        if kind == TYPE_ETHERNET {
            snap.ethernet.push(device);
        } else if snap.wifi.is_none() {
            snap.wifi = Some(device);
        }
    }

    if let Some(dev) = &snap.wifi {
        let wireless = objects.get(&dev.path).and_then(|o| o.get(WIRELESS));
        snap.active_ap = wireless
            .and_then(|w| dbus::prop::<ObjectPath>(w, "ActiveAccessPoint"))
            .map(|o| o.as_str().to_string())
            .filter(|p| p != "/");
        let ap_paths: Vec<String> = wireless
            .and_then(|w| dbus::prop::<Vec<ObjectPath>>(w, "AccessPoints"))
            .map(|v| v.iter().map(|o| o.as_str().to_string()).collect())
            .unwrap_or_default();
        let mut by_ssid: HashMap<String, AccessPoint> = HashMap::new();
        for path in ap_paths {
            let Some(p) = objects.get(&path).and_then(|o| o.get(AP)) else { continue };
            let Some(ap) = access_point(&path, p) else { continue };
            let is_active = snap.active_ap.as_deref() == Some(path.as_str());
            // One row per network name: the connected access point, or else the strongest.
            match by_ssid.get(&ap.ssid) {
                Some(existing) if !is_active && existing.strength >= ap.strength => {}
                Some(existing) if snap.active_ap.as_deref() == Some(existing.path.as_str()) => {}
                _ => {
                    by_ssid.insert(ap.ssid.clone(), ap);
                }
            }
        }
        let mut aps: Vec<AccessPoint> = by_ssid.into_values().collect();
        let active = snap.active_ap.clone();
        // Sorted by the signal level the icon shows, not the exact strength, which changes all
        // the time: rows then stay put unless their icon changes.
        aps.sort_by(|a, b| {
            let a_active = active.as_deref() == Some(a.path.as_str());
            let b_active = active.as_deref() == Some(b.path.as_str());
            b_active
                .cmp(&a_active)
                .then(signal_level(b.strength).cmp(&signal_level(a.strength)))
                .then(a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase()))
        });
        snap.aps = aps;
    }

    snap.saved = saved
        .iter()
        .filter_map(|(path, ssid)| Some((ssid.clone().filter(|s| !s.is_empty())?, path.clone())))
        .collect();
    snap.saved.sort();
    snap
}

fn access_point(path: &str, p: &HashMap<String, Variant>) -> Option<AccessPoint> {
    let ssid = dbus::prop::<Vec<u8>>(p, "Ssid").map(|b| String::from_utf8_lossy(&b).into_owned()).filter(|s| !s.is_empty())?;
    let flags = dbus::prop::<u32>(p, "Flags").unwrap_or(0);
    let wpa = dbus::prop::<u32>(p, "WpaFlags").unwrap_or(0);
    let rsn = dbus::prop::<u32>(p, "RsnFlags").unwrap_or(0);
    let security = if (wpa | rsn) & 0x200 != 0 {
        Security::Enterprise
    } else if (wpa | rsn) & 0x100 != 0 {
        Security::Psk
    } else if rsn & 0x400 != 0 {
        Security::Sae
    } else if flags & 0x1 != 0 && wpa == 0 && rsn == 0 {
        Security::Wep
    } else {
        Security::Open
    };
    Some(AccessPoint { path: path.to_string(), ssid, strength: dbus::prop::<u8>(p, "Strength").unwrap_or(0), security })
}

fn psk_secrets(password: &str) -> Settings {
    HashMap::from([(WIFI_SECURITY.to_string(), HashMap::from([("psk".to_string(), password.to_variant())]))])
}

/// Signal strength in the steps the icons show (0 = none … 4 = excellent).
fn signal_level(strength: u8) -> u8 {
    match strength {
        80.. => 4,
        55.. => 3,
        30.. => 2,
        5.. => 1,
        _ => 0,
    }
}

fn signal_icon(strength: u8) -> &'static str {
    match signal_level(strength) {
        4 => "network-wireless-signal-excellent-symbolic",
        3 => "network-wireless-signal-good-symbolic",
        2 => "network-wireless-signal-ok-symbolic",
        1 => "network-wireless-signal-weak-symbolic",
        _ => "network-wireless-signal-none-symbolic",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ap(ssid: &str, strength: u8, rsn: u32) -> HashMap<String, HashMap<String, Variant>> {
        HashMap::from([(
            AP.to_string(),
            HashMap::from([
                ("Ssid".to_string(), ssid.as_bytes().to_vec().to_variant()),
                ("Strength".to_string(), strength.to_variant()),
                ("Flags".to_string(), 1u32.to_variant()),
                ("WpaFlags".to_string(), 0u32.to_variant()),
                ("RsnFlags".to_string(), rsn.to_variant()),
            ]),
        )])
    }

    fn path(p: &str) -> Variant {
        ObjectPath::try_from(p).unwrap().to_variant()
    }

    #[test]
    fn snapshot_from_objects() {
        let dev = "/org/freedesktop/NetworkManager/Devices/3";
        let aps = ["/org/freedesktop/NetworkManager/AccessPoint/1", "/org/freedesktop/NetworkManager/AccessPoint/2",
            "/org/freedesktop/NetworkManager/AccessPoint/3", "/org/freedesktop/NetworkManager/AccessPoint/4",
            "/org/freedesktop/NetworkManager/AccessPoint/5"];
        let mut objects: Objects = HashMap::new();
        objects.insert(NM_PATH.into(), HashMap::from([(NM.to_string(), HashMap::from([("WirelessEnabled".to_string(), true.to_variant())]))]));
        objects.insert(dev.into(), HashMap::from([
            (DEVICE.to_string(), HashMap::from([
                ("DeviceType".to_string(), TYPE_WIFI.to_variant()),
                ("Interface".to_string(), "wlan0".to_variant()),
                ("State".to_string(), 100u32.to_variant()),
                ("Ip4Config".to_string(), path("/")),
            ])),
            (WIRELESS.to_string(), HashMap::from([
                ("ActiveAccessPoint".to_string(), path(aps[4])),
                ("AccessPoints".to_string(), aps.iter().map(|p| ObjectPath::try_from(*p).unwrap()).collect::<Vec<_>>().to_variant()),
            ])),
        ]));
        objects.insert(aps[0].into(), ap("Zebra", 90, 0x100));
        objects.insert(aps[1].into(), ap("apple", 85, 0x100)); // same level as Zebra: sorted by name
        objects.insert(aps[2].into(), ap("Zebra", 20, 0x100)); // weaker duplicate: dropped
        objects.insert(aps[3].into(), ap("", 99, 0)); // hidden network: skipped
        objects.insert(aps[4].into(), ap("Home", 40, 0x400)); // connected: first, whatever its strength
        let saved = HashMap::from([
            ("/org/freedesktop/NetworkManager/Settings/2".to_string(), Some("Home".to_string())),
            ("/org/freedesktop/NetworkManager/Settings/3".to_string(), Some(String::new())), // wired
            ("/org/freedesktop/NetworkManager/Settings/4".to_string(), None), // still reading
        ]);
        let snap = snapshot(&objects, &saved);
        assert!(snap.wifi_enabled);
        assert_eq!(snap.wifi.as_ref().map(|d| d.interface.as_str()), Some("wlan0"));
        let names: Vec<&str> = snap.aps.iter().map(|a| a.ssid.as_str()).collect();
        assert_eq!(names, ["Home", "apple", "Zebra"]);
        assert_eq!(snap.aps[0].security, Security::Sae);
        assert_eq!(snap.saved, [("Home".to_string(), "/org/freedesktop/NetworkManager/Settings/2".to_string())]);
    }

    #[test]
    fn small_strength_changes_look_the_same() {
        let a = AccessPoint { path: "/a".into(), ssid: "x".into(), strength: 60, security: Security::Psk };
        assert_eq!(a, AccessPoint { strength: 70, ..a.clone() });
        assert_ne!(a, AccessPoint { strength: 85, ..a.clone() });
    }
}
