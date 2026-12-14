// SPDX-License-Identifier: GPL-3.0-or-later
//! Bluetooth through BlueZ's D-Bus API, with a pairing agent for PIN and passkey prompts.

use gtk::glib::{self, Variant, variant::ObjectPath};
use gtk::prelude::*;
use gtk::gio;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use suave::dbus::{self, Objects};

use crate::live::{self, KeyedList, ListRow, ObjectCache};
use crate::widgets::{self, Group};
use crate::{App, Page};

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const AGENT_PATH: &str = "/io/github/nimblebrisk/Suave/BluetoothAgent";

const AGENT_XML: &str = r#"
<node>
  <interface name="org.bluez.Agent1">
    <method name="Release"/>
    <method name="RequestPinCode"><arg type="o" direction="in"/><arg type="s" direction="out"/></method>
    <method name="DisplayPinCode"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
    <method name="RequestPasskey"><arg type="o" direction="in"/><arg type="u" direction="out"/></method>
    <method name="DisplayPasskey"><arg type="o" direction="in"/><arg type="u" direction="in"/><arg type="q" direction="in"/></method>
    <method name="RequestConfirmation"><arg type="o" direction="in"/><arg type="u" direction="in"/></method>
    <method name="RequestAuthorization"><arg type="o" direction="in"/></method>
    <method name="AuthorizeService"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
    <method name="Cancel"/>
  </interface>
</node>"#;

pub fn section(app: &Rc<App>, page: &gtk::Box) {
    match dbus::system() {
        Some(bus) if dbus::has_owner(&bus, BLUEZ) => {
            let bt = Bluetooth::new(app, page, bus);
            let weak = Rc::downgrade(&bt);
            // Follow BlueZ only while the page is on screen.
            app.on_visibility(Page::Network, move |visible| {
                let Some(bt) = weak.upgrade() else { return };
                if visible {
                    bt.cache.start();
                } else {
                    bt.stop_discovery();
                    bt.cache.stop();
                }
            });
            app.keep(bt);
        }
        _ => {
            let group = Group::new(page, "Bluetooth", None);
            group.add(&widgets::row_box(
                "The Bluetooth service isn't running",
                Some("Install bluez and bluez-utils, then: sudo systemctl enable --now bluetooth"),
            ));
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Device {
    path: String,
    name: String,
    icon: String,
    paired: bool,
    connected: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Snapshot {
    adapter: Option<String>,
    powered: bool,
    discovering: bool,
    devices: Vec<Device>,
}

struct Bluetooth {
    app: Weak<App>,
    bus: gio::DBusConnection,
    /// BlueZ's adapters and devices, kept up to date from its signals.
    cache: Rc<ObjectCache>,
    power: gtk::Switch,
    search: gtk::Button,
    rows: KeyedList<DeviceRow>,
    last: RefCell<Option<Snapshot>>,
    /// Devices with an operation in progress, and what it is.
    busy: RefCell<HashMap<String, &'static str>>,
    updating: Cell<bool>,
    agent_registered: Cell<bool>,
    /// The open pairing dialog, closed when BlueZ cancels.
    dialog: RefCell<Option<gtk::Window>>,
    /// Devices we started pairing; others asking to pair are confirmed with the user.
    pairing: RefCell<HashSet<String>>,
}

/// What a device row shows; its buttons act on the latest one.
#[derive(Clone, PartialEq)]
struct DeviceModel {
    device: Device,
    /// What's in progress ("Pairing…"), if anything.
    busy: Option<&'static str>,
}

struct DeviceRow {
    row: ListRow,
    remove: gtk::Button,
    button: gtk::Button,
    model: Rc<RefCell<Option<DeviceModel>>>,
}

impl AsRef<gtk::Widget> for DeviceRow {
    fn as_ref(&self) -> &gtk::Widget {
        self.row.root.upcast_ref()
    }
}

impl DeviceRow {
    fn update(&self, m: &DeviceModel) {
        if self.model.borrow().as_ref() == Some(m) {
            return;
        }
        let dev = &m.device;
        self.row.set_icon(&device_icon(&dev.icon));
        self.row.set_title(&dev.name);
        let status = m.busy.unwrap_or(if dev.connected {
            "Connected"
        } else if dev.paired {
            "Paired"
        } else {
            "Not paired"
        });
        self.row.set_subtitle(Some(status));
        live::set_visible(&self.remove, dev.paired);
        live::set_button_label(&self.button, match (dev.paired, dev.connected) {
            (false, _) => "Pair",
            (true, true) => "Disconnect",
            (true, false) => "Connect",
        });
        self.button.set_sensitive(m.busy.is_none());
        self.model.replace(Some(m.clone()));
    }
}

impl Bluetooth {
    fn new(app: &Rc<App>, page: &gtk::Box, bus: gio::DBusConnection) -> Rc<Self> {
        let group = Group::new(page, "Bluetooth", None);
        let header = widgets::row_box("Bluetooth", None);
        let search = widgets::button("Search for Devices", &[]);
        search.set_valign(gtk::Align::Center);
        let power = gtk::Switch::new();
        power.set_valign(gtk::Align::Center);
        header.append(&search);
        header.append(&power);
        group.add(&header);
        let rows = KeyedList::new();
        group.add(&rows.widget);

        // While searching, BlueZ reports signal strengths many times a second.
        let cache = ObjectCache::new(&bus, BLUEZ, "/", 400);
        let bt = Rc::new(Self {
            app: Rc::downgrade(app),
            bus,
            cache,
            power,
            search,
            rows,
            last: RefCell::default(),
            busy: RefCell::default(),
            updating: Cell::new(false),
            agent_registered: Cell::new(false),
            dialog: RefCell::default(),
            pairing: RefCell::default(),
        });
        bt.power.connect_active_notify(glib::clone!(
            #[weak]
            bt,
            move |s| {
                if bt.updating.get() {
                    return;
                }
                let Some(adapter) = bt.adapter() else { return };
                let on = s.is_active();
                let weak = Rc::downgrade(&bt);
                dbus::set_async(&bt.bus, BLUEZ, &adapter, ADAPTER, "Powered", on.to_variant(), move |r| {
                    if let Some(bt) = weak.upgrade() {
                        if let Err(e) = r {
                            bt.toast(&format!("Couldn't turn Bluetooth {}: {}", if on { "on" } else { "off" }, dbus::error_text(&e)));
                        }
                        bt.refresh();
                    }
                });
            }
        ));
        bt.search.connect_clicked(glib::clone!(
            #[weak]
            bt,
            move |_| bt.toggle_discovery()
        ));
        let weak = Rc::downgrade(&bt);
        bt.cache.connect_changed(move || {
            if let Some(bt) = weak.upgrade() {
                bt.update();
            }
        });
        bt
    }

    fn toast(&self, text: &str) {
        if let Some(app) = self.app.upgrade() {
            app.toast(text);
        }
    }

    fn adapter(&self) -> Option<String> {
        self.last.borrow().as_ref().and_then(|s| s.adapter.clone())
    }

    /// After an action: read everything again, in case BlueZ doesn't signal it.
    fn refresh(&self) {
        self.cache.refetch();
    }

    /// Shows the cached state; cheap, as only what changed is redrawn.
    fn update(self: &Rc<Self>) {
        let snap = snapshot(&self.cache.objects());
        if self.last.borrow().as_ref() == Some(&snap) {
            return;
        }
        self.updating.set(true);
        if self.power.is_active() != snap.powered {
            self.power.set_active(snap.powered);
        }
        self.updating.set(false);
        self.power.set_sensitive(snap.adapter.is_some());
        self.search.set_sensitive(snap.powered);
        live::set_button_label(&self.search, if snap.discovering { "Stop Searching" } else { "Search for Devices" });
        self.last.replace(Some(snap));
        self.render();
    }

    fn render(self: &Rc<Self>) {
        let Some(snap) = self.last.borrow().clone() else { return };
        let note = if snap.adapter.is_none() {
            Some("No Bluetooth adapter found.")
        } else if !snap.powered {
            Some("Bluetooth is off.")
        } else if snap.devices.is_empty() {
            Some(if snap.discovering { "Searching…" } else { "No devices. Put a device in pairing mode, then search." })
        } else {
            None
        };
        self.rows.set_note(note);
        let models: Vec<DeviceModel> = if note.is_some() {
            Vec::new()
        } else {
            let busy = self.busy.borrow();
            snap.devices.iter().map(|d| DeviceModel { device: d.clone(), busy: busy.get(&d.path).copied() }).collect()
        };
        self.rows.sync(&models, |m| m.device.path.clone(), |_| self.new_row(), DeviceRow::update);
    }

    fn new_row(self: &Rc<Self>) -> DeviceRow {
        let row = ListRow::new();
        let remove = widgets::icon_button("user-trash-symbolic", "Remove this device");
        row.root.append(&remove);
        let button = widgets::button("Connect", &[]);
        button.set_valign(gtk::Align::Center);
        row.root.append(&button);
        let model: Rc<RefCell<Option<DeviceModel>>> = Rc::default();
        remove.connect_clicked(glib::clone!(
            #[weak(rename_to = bt)]
            self,
            #[strong]
            model,
            move |_| {
                if let Some(m) = model.borrow().clone() {
                    bt.remove(&m.device.path);
                }
            }
        ));
        button.connect_clicked(glib::clone!(
            #[weak(rename_to = bt)]
            self,
            #[strong]
            model,
            move |_| {
                let Some(m) = model.borrow().clone() else { return };
                let dev = m.device;
                match (dev.paired, dev.connected) {
                    (false, _) => bt.pair(&dev.path),
                    (true, true) => bt.device_call(&dev.path, "Disconnect", "Disconnecting…", "Couldn't disconnect"),
                    (true, false) => bt.device_call(&dev.path, "Connect", "Connecting…", "Couldn't connect"),
                }
            }
        ));
        DeviceRow { row, remove, button, model }
    }

    fn toggle_discovery(self: &Rc<Self>) {
        let Some(adapter) = self.adapter() else { return };
        let discovering = self.last.borrow().as_ref().is_some_and(|s| s.discovering);
        let method = if discovering { "StopDiscovery" } else { "StartDiscovery" };
        let weak = Rc::downgrade(self);
        dbus::call_async(&self.bus, BLUEZ, &adapter, ADAPTER, method, None, 5000, move |r| {
            if let Some(bt) = weak.upgrade() {
                if let Err(e) = r {
                    bt.toast(&format!("Couldn't search for devices: {}", dbus::error_text(&e)));
                }
                bt.refresh();
            }
        });
        if !discovering {
            // Searching drains batteries and slows Wi-Fi; stop after a minute.
            let weak = Rc::downgrade(self);
            glib::timeout_add_seconds_local_once(60, move || {
                if let Some(bt) = weak.upgrade() {
                    bt.stop_discovery();
                }
            });
        }
    }

    fn stop_discovery(&self) {
        let discovering = self.last.borrow().as_ref().is_some_and(|s| s.discovering);
        if let (true, Some(adapter)) = (discovering, self.adapter()) {
            dbus::call_async(&self.bus, BLUEZ, &adapter, ADAPTER, "StopDiscovery", None, 5000, |_| {});
        }
    }

    fn set_busy(self: &Rc<Self>, path: &str, what: Option<&'static str>) {
        match what {
            Some(w) => self.busy.borrow_mut().insert(path.to_string(), w),
            None => self.busy.borrow_mut().remove(path),
        };
        self.render();
        if what.is_none() {
            // The operation finished: pick up its result.
            self.refresh();
        }
    }

    fn device_call(self: &Rc<Self>, path: &str, method: &str, busy: &'static str, error: &'static str) {
        self.set_busy(path, Some(busy));
        let weak = Rc::downgrade(self);
        let p = path.to_string();
        dbus::call_async(&self.bus, BLUEZ, path, DEVICE, method, None, 30_000, move |r| {
            if let Some(bt) = weak.upgrade() {
                if let Err(e) = r {
                    bt.toast(&format!("{error}: {}", dbus::error_text(&e)));
                }
                bt.set_busy(&p, None);
            }
        });
    }

    fn pair(self: &Rc<Self>, path: &str) {
        // The agent answers PIN and passkey questions; it's only needed while pairing.
        self.ensure_agent();
        self.set_busy(path, Some("Pairing…"));
        self.pairing.borrow_mut().insert(path.to_string());
        let weak = Rc::downgrade(self);
        let p = path.to_string();
        dbus::call_async(&self.bus, BLUEZ, path, DEVICE, "Pair", None, 90_000, move |r| {
            let Some(bt) = weak.upgrade() else { return };
            bt.pairing.borrow_mut().remove(&p);
            bt.close_dialog();
            match r {
                Ok(_) => {
                    // Trust it so it can reconnect by itself, then connect.
                    dbus::set_async(&bt.bus, BLUEZ, &p, DEVICE, "Trusted", true.to_variant(), |_| {});
                    bt.set_busy(&p, None);
                    bt.device_call(&p, "Connect", "Connecting…", "Paired, but couldn't connect");
                }
                Err(e) => {
                    bt.toast(&format!("Pairing failed: {}", dbus::error_text(&e)));
                    bt.set_busy(&p, None);
                }
            }
        });
    }

    fn remove(self: &Rc<Self>, path: &str) {
        let (Some(adapter), Ok(device)) = (self.adapter(), ObjectPath::try_from(path)) else { return };
        let weak = Rc::downgrade(self);
        dbus::call_async(&self.bus, BLUEZ, &adapter, ADAPTER, "RemoveDevice", Some(&(device,).to_variant()), 10_000, move |r| {
            if let Some(bt) = weak.upgrade() {
                if let Err(e) = r {
                    bt.toast(&format!("Couldn't remove the device: {}", dbus::error_text(&e)));
                }
                bt.refresh();
            }
        });
    }

    // ----- pairing agent -----

    fn ensure_agent(self: &Rc<Self>) {
        if self.agent_registered.get() {
            return;
        }
        let Ok(node) = gio::DBusNodeInfo::for_xml(AGENT_XML) else { return };
        let Some(iface) = node.lookup_interface("org.bluez.Agent1") else { return };
        let weak = Rc::downgrade(self);
        let registered = self
            .bus
            .register_object(AGENT_PATH, &iface)
            .method_call(move |_, _, _, _, method, params, invocation| match weak.upgrade() {
                Some(bt) => bt.agent_call(method, &params, invocation),
                None => invocation.return_dbus_error("org.bluez.Error.Rejected", "Settings closed"),
            })
            .build();
        if let Err(e) = registered {
            return eprintln!("suave-settings: couldn't export the Bluetooth agent: {e}");
        }
        let Ok(path) = ObjectPath::try_from(AGENT_PATH) else { return };
        // BlueZ forgets the agent when this program exits.
        let manager = "org.bluez.AgentManager1";
        match dbus::call(&self.bus, BLUEZ, "/org/bluez", manager, "RegisterAgent", Some(&(path, "KeyboardDisplay").to_variant())) {
            Ok(_) => self.agent_registered.set(true),
            Err(e) => eprintln!("suave-settings: Bluetooth agent not registered: {}", dbus::error_text(&e)),
        }
    }

    fn device_name(&self, path: &str) -> String {
        dbus::get(&self.bus, BLUEZ, path, DEVICE, "Alias").and_then(|v| v.get::<String>()).unwrap_or_else(|| "the device".into())
    }

    fn close_dialog(&self) {
        if let Some(d) = self.dialog.take() {
            d.destroy();
        }
    }

    fn agent_call(self: &Rc<Self>, method: &str, params: &Variant, invocation: gio::DBusMethodInvocation) {
        let Some(app) = self.app.upgrade() else {
            return invocation.return_dbus_error("org.bluez.Error.Rejected", "Settings closed");
        };
        let device = (params.n_children() > 0)
            .then(|| params.child_value(0).get::<ObjectPath>())
            .flatten()
            .map(|p| p.as_str().to_string())
            .unwrap_or_default();
        let name = self.device_name(&device);
        // The invocation must be answered exactly once.
        let invocation = Rc::new(RefCell::new(Some(invocation)));
        let reply = {
            let invocation = invocation.clone();
            move |value: Result<Option<Variant>, &str>| {
                if let Some(inv) = invocation.borrow_mut().take() {
                    match value {
                        Ok(v) => inv.return_value(v.as_ref()),
                        Err(msg) => inv.return_dbus_error("org.bluez.Error.Rejected", msg),
                    }
                }
            }
        };
        self.close_dialog();
        let dialog = match method {
            "Release" | "Cancel" => {
                reply(Ok(None));
                None
            }
            "RequestPinCode" | "RequestPasskey" => {
                let numeric = method == "RequestPasskey";
                Some(widgets::ask_text(&app, &format!("Pair with {name}"), "Enter the PIN code for the device (often 0000 or 1234).", false, "Pair", move |text| {
                    match text {
                        Some(t) if numeric => match t.trim().parse::<u32>() {
                            Ok(n) => reply(Ok(Some((n,).to_variant()))),
                            Err(_) => reply(Err("Invalid passkey")),
                        },
                        Some(t) => reply(Ok(Some((t.trim().to_string(),).to_variant()))),
                        None => reply(Err("Cancelled")),
                    }
                }))
            }
            "DisplayPinCode" | "DisplayPasskey" => {
                let code = if method == "DisplayPinCode" {
                    params.child_value(1).get::<String>().unwrap_or_default()
                } else {
                    format!("{:06}", params.child_value(1).get::<u32>().unwrap_or(0))
                };
                reply(Ok(None));
                Some(widgets::ask_yes_no(&app, &format!("Pair with {name}"), &format!("Type {code} on {name}, then press Enter."), "OK", "Close", |_| {}))
            }
            "RequestConfirmation" => {
                let code = format!("{:06}", params.child_value(1).get::<u32>().unwrap_or(0));
                Some(widgets::ask_yes_no(&app, &format!("Pair with {name}"), &format!("Does {name} show the code {code}?"), "Pair", "Cancel", move |yes| {
                    reply(if yes { Ok(None) } else { Err("Rejected by the user") })
                }))
            }
            "RequestAuthorization" | "AuthorizeService" => {
                if self.pairing.borrow().contains(&device)
                    || dbus::get(&self.bus, BLUEZ, &device, DEVICE, "Trusted").and_then(|v| v.get::<bool>()).unwrap_or(false)
                {
                    reply(Ok(None));
                    None
                } else {
                    Some(widgets::ask_yes_no(&app, "Bluetooth", &format!("Allow {name} to connect to this computer?"), "Allow", "Deny", move |yes| {
                        reply(if yes { Ok(None) } else { Err("Rejected by the user") })
                    }))
                }
            }
            _ => {
                reply(Err("Unknown method"));
                None
            }
        };
        self.dialog.replace(dialog);
    }
}

/// Parses ObjectManager's `a{oa{sa{sv}}}`.
/// What the page shows, worked out from BlueZ's objects.
fn snapshot(objects: &Objects) -> Snapshot {
    let mut snap = Snapshot::default();
    let mut adapters: Vec<&String> = objects.iter().filter(|(_, i)| i.contains_key(ADAPTER)).map(|(p, _)| p).collect();
    adapters.sort();
    if let Some(path) = adapters.first() {
        let props = &objects[*path][ADAPTER];
        snap.adapter = Some((*path).clone());
        snap.powered = dbus::prop::<bool>(props, "Powered").unwrap_or(false);
        snap.discovering = dbus::prop::<bool>(props, "Discovering").unwrap_or(false);
    }
    for (path, ifaces) in objects {
        let Some(p) = ifaces.get(DEVICE) else { continue };
        if snap.adapter.as_ref().is_none_or(|a| !path.starts_with(a.as_str())) {
            continue;
        }
        let paired = dbus::prop::<bool>(p, "Paired").unwrap_or(false);
        // Unnamed devices nearby are mostly noise; show them only once paired.
        let Some(name) = dbus::prop::<String>(p, "Name").or_else(|| paired.then(|| dbus::prop::<String>(p, "Alias")).flatten()) else {
            continue;
        };
        snap.devices.push(Device {
            path: path.clone(),
            name: dbus::prop::<String>(p, "Alias").unwrap_or(name),
            icon: dbus::prop::<String>(p, "Icon").unwrap_or_default(),
            paired,
            connected: dbus::prop::<bool>(p, "Connected").unwrap_or(false),
        });
    }
    snap.devices.sort_by(|a, b| {
        (b.connected, b.paired).cmp(&(a.connected, a.paired)).then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    snap
}

fn device_icon(icon: &str) -> String {
    let theme = gtk::gdk::Display::default().map(|d| gtk::IconTheme::for_display(&d));
    let symbolic = format!("{icon}-symbolic");
    if !icon.is_empty() && theme.as_ref().is_some_and(|t| t.has_icon(&symbolic)) {
        return symbolic;
    }
    "bluetooth-active-symbolic".into()
}
