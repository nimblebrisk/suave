// SPDX-License-Identifier: GPL-3.0-or-later
//! Thin helpers over GIO's D-Bus client for talking to system services
//! (NetworkManager, BlueZ, UPower, logind, power-profiles-daemon).

use gtk::gio;
use gtk::glib::{self, Variant};
use gtk::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;

const TIMEOUT_MS: i32 = 3000;

thread_local! {
    static SYSTEM: RefCell<Option<gio::DBusConnection>> = const { RefCell::new(None) };
}

/// The system bus (cached).
pub fn system() -> Option<gio::DBusConnection> {
    SYSTEM.with(|cell| {
        if cell.borrow().is_none() {
            match gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
                Ok(c) => *cell.borrow_mut() = Some(c),
                Err(e) => eprintln!("suave: system bus unavailable: {e}"),
            }
        }
        cell.borrow().clone()
    })
}

/// Readable message for a D-Bus error (without the "GDBus.Error:org.x.Error:" prefix).
pub fn error_text(e: &glib::Error) -> String {
    let mut e = e.clone();
    gio::DBusError::strip_remote_error(&mut e);
    e.message().to_string()
}

/// Whether a service currently owns `name` on the bus.
pub fn has_owner(conn: &gio::DBusConnection, name: &str) -> bool {
    call(conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner", Some(&(name,).to_variant()))
        .ok()
        .and_then(|v| v.child_value(0).get::<bool>())
        .unwrap_or(false)
}

pub fn call(
    conn: &gio::DBusConnection,
    dest: &str,
    path: &str,
    iface: &str,
    method: &str,
    args: Option<&Variant>,
) -> Result<Variant, glib::Error> {
    conn.call_sync(Some(dest), path, iface, method, args, None, gio::DBusCallFlags::NONE, TIMEOUT_MS, gio::Cancellable::NONE)
}

#[allow(clippy::too_many_arguments)]
pub fn call_async(
    conn: &gio::DBusConnection,
    dest: &str,
    path: &str,
    iface: &str,
    method: &str,
    args: Option<&Variant>,
    timeout_ms: i32,
    done: impl FnOnce(Result<Variant, glib::Error>) + 'static,
) {
    conn.call(
        Some(dest),
        path,
        iface,
        method,
        args,
        None,
        gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
        timeout_ms,
        gio::Cancellable::NONE,
        done,
    );
}

/// Reads one property.
pub fn get(conn: &gio::DBusConnection, dest: &str, path: &str, iface: &str, prop: &str) -> Option<Variant> {
    call(conn, dest, path, "org.freedesktop.DBus.Properties", "Get", Some(&(iface, prop).to_variant()))
        .ok()
        .and_then(|v| v.child_value(0).as_variant())
}

/// Reads all properties of an interface.
pub fn get_all(conn: &gio::DBusConnection, dest: &str, path: &str, iface: &str) -> HashMap<String, Variant> {
    call(conn, dest, path, "org.freedesktop.DBus.Properties", "GetAll", Some(&(iface,).to_variant()))
        .ok()
        .and_then(|v| v.child_value(0).get::<HashMap<String, Variant>>())
        .unwrap_or_default()
}

/// Sets a property asynchronously.
pub fn set_async(
    conn: &gio::DBusConnection,
    dest: &str,
    path: &str,
    iface: &str,
    prop: &str,
    value: Variant,
    done: impl FnOnce(Result<Variant, glib::Error>) + 'static,
) {
    let args = (iface, prop, value).to_variant();
    call_async(conn, dest, path, "org.freedesktop.DBus.Properties", "Set", Some(&args), TIMEOUT_MS, done);
}

/// Typed lookup in a property map.
pub fn prop<T: glib::variant::FromVariant>(map: &HashMap<String, Variant>, key: &str) -> Option<T> {
    map.get(key).and_then(|v| v.get::<T>())
}

/// Everything a service reports through `org.freedesktop.DBus.ObjectManager`:
/// object path → interface → property → value.
pub type Objects = HashMap<String, HashMap<String, HashMap<String, Variant>>>;

/// Parses a `GetManagedObjects` reply body (`a{oa{sa{sv}}}`).
pub fn parse_objects(v: &Variant) -> Option<Objects> {
    let mut out = HashMap::new();
    for entry in v.iter() {
        let path = entry.child_value(0).get::<glib::variant::ObjectPath>()?.as_str().to_string();
        let ifaces = entry.child_value(1).get::<HashMap<String, HashMap<String, Variant>>>()?;
        out.insert(path, ifaces);
    }
    Some(out)
}

/// Reads all properties of an interface without blocking.
pub fn get_all_async(
    conn: &gio::DBusConnection,
    dest: &str,
    path: &str,
    iface: &str,
    done: impl FnOnce(HashMap<String, Variant>) + 'static,
) {
    call_async(conn, dest, path, "org.freedesktop.DBus.Properties", "GetAll", Some(&(iface,).to_variant()), TIMEOUT_MS, move |r| {
        done(r.ok().and_then(|v| v.child_value(0).get::<HashMap<String, Variant>>()).unwrap_or_default())
    });
}
