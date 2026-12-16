// SPDX-License-Identifier: GPL-3.0-or-later
//! Answers what system services ask for while Suave Settings is closed: Bluetooth pairing
//! (BlueZ) and Wi-Fi passwords (NetworkManager). Settings has its own agents, which those
//! services prefer for what it starts itself.

use gtk::glib::{Variant, variant::ObjectPath};
use gtk::prelude::*;
use gtk::gio;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use suave::dbus;

use crate::ask::{self, Asked, Field, Question};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const NM_AGENT_IFACE: &str = "org.freedesktop.NetworkManager.SecretAgent";
const NM_AGENT_XML: &str = r#"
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
const ALLOW_INTERACTION: u32 = 0x1;
const REQUEST_NEW: u32 = 0x2;
const NO_SECRETS: &str = "org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
const USER_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.UserCanceled";
const WIFI_SECURITY: &str = "802-11-wireless-security";

const BLUEZ: &str = "org.bluez";
const DEVICE: &str = "org.bluez.Device1";
const BT_AGENT_PATH: &str = "/io/github/nimblebrisk/Suave/ShellBluetoothAgent";
const BT_REJECTED: &str = "org.bluez.Error.Rejected";
const BT_AGENT_XML: &str = r#"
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

type Settings = HashMap<String, HashMap<String, Variant>>;
type Reply = Rc<RefCell<Option<gio::DBusMethodInvocation>>>;

/// The question on screen and what it's about.
struct Open {
    asked: Asked,
    /// NetworkManager connection, or "bluetooth".
    about: String,
    reply: Reply,
    cancel_error: &'static str,
}

pub struct Agents {
    app: gtk::Application,
    bus: gio::DBusConnection,
    open: RefCell<Option<Open>>,
}

pub fn start(app: &gtk::Application) {
    let Some(bus) = dbus::system() else { return };
    let agents = Rc::new(Agents { app: app.clone(), bus: bus.clone(), open: RefCell::default() });
    agents.export(NM_AGENT_PATH, NM_AGENT_XML, NM_AGENT_IFACE, NM, Agents::network_call);
    agents.export(BT_AGENT_PATH, BT_AGENT_XML, "org.bluez.Agent1", BLUEZ, Agents::bluetooth_call);
    // Register now, and again whenever a service restarts.
    let watch = |name: &'static str, register: fn(&gio::DBusConnection)| {
        gio::bus_watch_name_on_connection(&bus, name, gio::BusNameWatcherFlags::NONE, move |bus, _, _| register(&bus), |_, _| {})
    };
    let _ = watch(NM, |bus| {
        let id = ("io.github.nimblebrisk.Suave.Shell",).to_variant();
        register(bus, NM, "/org/freedesktop/NetworkManager/AgentManager", "org.freedesktop.NetworkManager.AgentManager", "Register", id);
    });
    let _ = watch(BLUEZ, |bus| {
        let Ok(path) = ObjectPath::try_from(BT_AGENT_PATH) else { return };
        let again = bus.clone();
        let default = (path.clone(),).to_variant();
        let args = (path, "KeyboardDisplay").to_variant();
        dbus::call_async(bus, BLUEZ, "/org/bluez", "org.bluez.AgentManager1", "RegisterAgent", Some(&args), 5000, move |r| match r {
            // Also answer requests that come from the other device.
            Ok(_) => register(&again, BLUEZ, "/org/bluez", "org.bluez.AgentManager1", "RequestDefaultAgent", default),
            Err(e) => eprintln!("suave: Bluetooth agent not registered: {}", dbus::error_text(&e)),
        });
    });
}

fn register(bus: &gio::DBusConnection, name: &str, path: &str, iface: &str, method: &'static str, args: Variant) {
    dbus::call_async(bus, name, path, iface, method, Some(&args), 5000, move |r| {
        if let Err(e) = r {
            eprintln!("suave: {method} failed: {}", dbus::error_text(&e));
        }
    });
}

type Call = fn(&Rc<Agents>, &str, &Variant, gio::DBusMethodInvocation);

impl Agents {
    fn export(self: &Rc<Self>, path: &str, xml: &str, iface: &str, owner: &'static str, call: Call) {
        let Some(info) = gio::DBusNodeInfo::for_xml(xml).ok().and_then(|n| n.lookup_interface(iface)) else { return };
        let this = self.clone();
        let registered = self
            .bus
            .register_object(path, &info)
            .method_call(move |_, sender, _, _, method, params, invocation| {
                // Only the service itself may ask: a reply can hold a password.
                let real = dbus::call(&this.bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetNameOwner", Some(&(owner,).to_variant()))
                    .ok()
                    .and_then(|v| v.child_value(0).get::<String>());
                if sender.is_none() || sender.map(str::to_string) != real {
                    return invocation.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "Not allowed");
                }
                call(&this, method, &params, invocation);
            })
            .build();
        if let Err(e) = registered {
            eprintln!("suave: couldn't export {iface}: {e}");
        }
    }

    /// Takes the question away, telling whoever asked that it was cancelled.
    fn close(&self) {
        let Some(open) = self.open.take() else { return };
        if let Some(inv) = open.reply.take() {
            inv.return_dbus_error(open.cancel_error, "Cancelled");
        }
        open.asked.close();
    }

    /// Asks `question`; `answer` turns the answer into the reply.
    fn put(
        self: &Rc<Self>,
        about: String,
        question: Question,
        invocation: Option<gio::DBusMethodInvocation>,
        cancel_error: &'static str,
        answer: impl FnOnce(&Rc<Self>, Option<String>, gio::DBusMethodInvocation) + 'static,
    ) {
        self.close();
        let reply: Reply = Rc::new(RefCell::new(invocation));
        let (this, r) = (self.clone(), reply.clone());
        let asked = ask::ask(&self.app, question, move |text| {
            this.open.replace(None);
            if let Some(inv) = r.take() {
                answer(&this, text, inv);
            }
        });
        self.open.replace(Some(Open { asked, about, reply, cancel_error }));
    }

    // ----- Wi-Fi -----

    fn network_call(self: &Rc<Self>, method: &str, params: &Variant, invocation: gio::DBusMethodInvocation) {
        match method {
            "GetSecrets" => {
                let connection = params.child_value(0).get::<Settings>().unwrap_or_default();
                let path = params.child_value(1).str().unwrap_or_default().to_string();
                let setting = params.child_value(2).str().unwrap_or_default().to_string();
                let flags = params.child_value(4).get::<u32>().unwrap_or(0);
                let key_mgmt = connection.get(WIFI_SECURITY).and_then(|s| dbus::prop::<String>(s, "key-mgmt"));
                if setting != WIFI_SECURITY || !matches!(key_mgmt.as_deref(), Some("wpa-psk" | "sae")) || flags & ALLOW_INTERACTION == 0 {
                    return invocation.return_dbus_error(NO_SECRETS, "Not something Suave can ask for");
                }
                let ssid = connection
                    .get("802-11-wireless")
                    .and_then(|w| dbus::prop::<Vec<u8>>(w, "ssid"))
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                self.ask_wifi(path, ssid, flags & REQUEST_NEW != 0, invocation);
            }
            "CancelGetSecrets" => {
                let path = params.child_value(0).str().unwrap_or_default().to_string();
                if self.open.borrow().as_ref().is_some_and(|o| o.about == path) {
                    self.close();
                }
                invocation.return_value(None);
            }
            // NetworkManager keeps passwords itself.
            _ => invocation.return_value(None),
        }
    }

    fn ask_wifi(self: &Rc<Self>, path: String, ssid: String, wrong: bool, invocation: gio::DBusMethodInvocation) {
        let message = if wrong {
            format!("“{ssid}” didn't accept the password. Enter it again.")
        } else {
            format!("Enter the password for “{ssid}”.")
        };
        let question = Question {
            icon: "network-wireless-symbolic",
            title: "Wi-Fi Password",
            message: &message,
            field: Field::Password,
            accept: "Connect",
            cancel: "Cancel",
        };
        let (again_path, again_ssid) = (path.clone(), ssid.clone());
        self.put(path, question, Some(invocation), USER_CANCELED, move |this, text, inv| match text {
            // Too short to be right: ask again.
            Some(password) if password.len() < 8 => this.ask_wifi(again_path, again_ssid, true, inv),
            Some(password) => {
                let secrets: Settings = HashMap::from([(WIFI_SECURITY.to_string(), HashMap::from([("psk".to_string(), password.to_variant())]))]);
                inv.return_value(Some(&(secrets,).to_variant()));
            }
            None => inv.return_dbus_error(USER_CANCELED, "Cancelled"),
        });
    }

    // ----- Bluetooth -----

    fn bluetooth_call(self: &Rc<Self>, method: &str, params: &Variant, invocation: gio::DBusMethodInvocation) {
        if matches!(method, "Release" | "Cancel") {
            if self.open.borrow().as_ref().is_some_and(|o| o.about == "bluetooth") {
                self.close();
            }
            return invocation.return_value(None);
        }
        let device = (params.n_children() > 0)
            .then(|| params.child_value(0).get::<ObjectPath>())
            .flatten()
            .map(|p| p.as_str().to_string())
            .unwrap_or_default();
        let name = dbus::get(&self.bus, BLUEZ, &device, DEVICE, "Alias").and_then(|v| v.get::<String>()).unwrap_or_else(|| "A device".into());
        let number = |i| format!("{:06}", params.child_value(i).get::<u32>().unwrap_or(0));
        let title = format!("Pair with {name}");
        let question = |message, field, accept, cancel| Question { icon: "bluetooth-active-symbolic", title: &title, message, field, accept, cancel };
        let about = "bluetooth".to_string();
        match method {
            "RequestPinCode" | "RequestPasskey" => {
                let numeric = method == "RequestPasskey";
                let q = question("Enter the PIN code for the device (often 0000 or 1234).", Field::Text, "Pair", "Cancel");
                self.put(about, q, Some(invocation), BT_REJECTED, move |_, text, inv| match text.map(|t| t.trim().to_string()) {
                    Some(t) if numeric => match t.parse::<u32>() {
                        Ok(n) => inv.return_value(Some(&(n,).to_variant())),
                        Err(_) => inv.return_dbus_error(BT_REJECTED, "Invalid passkey"),
                    },
                    Some(t) => inv.return_value(Some(&(t,).to_variant())),
                    None => inv.return_dbus_error(BT_REJECTED, "Cancelled"),
                });
            }
            "DisplayPinCode" | "DisplayPasskey" => {
                let code = if method == "DisplayPinCode" { params.child_value(1).get::<String>().unwrap_or_default() } else { number(1) };
                invocation.return_value(None);
                let message = format!("Type {code} on {name}, then press Enter.");
                self.put(about, question(&message, Field::None, "OK", "Close"), None, BT_REJECTED, |_, _, _| {});
            }
            "RequestConfirmation" | "RequestAuthorization" | "AuthorizeService" => {
                let message = if method == "RequestConfirmation" {
                    format!("Does {name} show the code {}?", number(1))
                } else {
                    format!("Allow {name} to connect to this computer?")
                };
                let q = question(&message, Field::None, "Allow", "Deny");
                self.put(about, q, Some(invocation), BT_REJECTED, |_, text, inv| match text {
                    Some(_) => inv.return_value(None),
                    None => inv.return_dbus_error(BT_REJECTED, "Rejected by the user"),
                });
            }
            _ => invocation.return_dbus_error(BT_REJECTED, "Unknown method"),
        }
    }
}
