// SPDX-License-Identifier: GPL-3.0-or-later
//! USB sticks, memory cards and other drives, through UDisks2 on the system bus: listing
//! them, mounting (opening), unlocking encrypted ones, unmounting and ejecting. Without
//! UDisks the list is simply empty.

use gtk::glib::{self, Variant};
use gtk::prelude::*;
use gtk::{gio, glib::variant::ObjectPath};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use suave::dbus;

const DEST: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";

#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    /// The block device's object path.
    pub object: String,
    pub name: String,
    pub icon: &'static str,
    pub mount: Option<PathBuf>,
    /// The drive's object path ("/" if none).
    pub drive: String,
    pub can_eject: bool,
    /// A locked encrypted volume: opening it asks for the passphrase.
    pub locked: bool,
}

pub struct Drives {
    conn: Option<gio::DBusConnection>,
    volumes: RefCell<Vec<Volume>>,
    listeners: RefCell<Vec<Box<dyn Fn()>>>,
    refresh_pending: Cell<bool>,
}

impl Drives {
    pub fn new() -> Rc<Self> {
        let conn = dbus::system().filter(has_udisks);
        let this = Rc::new(Self { conn, volumes: RefCell::default(), listeners: RefCell::default(), refresh_pending: Cell::new(false) });
        if let Some(conn) = &this.conn {
            for (iface, member) in [
                ("org.freedesktop.DBus.ObjectManager", "InterfacesAdded"),
                ("org.freedesktop.DBus.ObjectManager", "InterfacesRemoved"),
                ("org.freedesktop.DBus.Properties", "PropertiesChanged"),
            ] {
                let weak = Rc::downgrade(&this);
                // Kept for the life of the process.
                #[allow(deprecated)]
                let _ = conn.signal_subscribe(Some(DEST), Some(iface), Some(member), None, None, gio::DBusSignalFlags::NONE, move |_, _, _, _, _, _| {
                    if let Some(this) = weak.upgrade() {
                        this.schedule_refresh();
                    }
                });
            }
            this.refresh();
        }
        this
    }

    pub fn volumes(&self) -> Vec<Volume> {
        self.volumes.borrow().clone()
    }

    /// Calls `f` whenever the list changes.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    fn schedule_refresh(self: &Rc<Self>) {
        // Plugging in a stick sends a burst of signals: answer them once.
        if self.refresh_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(250), move || {
            if let Some(this) = weak.upgrade() {
                this.refresh_pending.set(false);
                this.refresh();
            }
        });
    }

    fn refresh(self: &Rc<Self>) {
        let Some(conn) = &self.conn else { return };
        let weak = Rc::downgrade(self);
        dbus::call_async(conn, DEST, ROOT, "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", None, 5000, move |r| {
            let Some(this) = weak.upgrade() else { return };
            let objects = r.ok().and_then(|v| dbus::parse_objects(&v.child_value(0))).unwrap_or_default();
            let volumes = volumes_from(&objects);
            if *this.volumes.borrow() != volumes {
                this.volumes.replace(volumes);
                for f in this.listeners.borrow().iter() {
                    f();
                }
            }
        });
    }

    fn call(&self, object: &str, iface: &str, method: &str, args: Variant, done: impl FnOnce(Result<Variant, String>) + 'static) {
        let Some(conn) = &self.conn else {
            done(Err("Drives can't be opened: UDisks isn't running.".into()));
            return;
        };
        // Mounting can wait on a password prompt; give it time.
        dbus::call_async(conn, DEST, object, iface, method, Some(&args), 120_000, move |r| done(r.map_err(|e| dbus::error_text(&e))));
    }

    /// Mounts a volume and passes back where it went.
    pub fn mount(&self, object: &str, done: impl FnOnce(Result<PathBuf, String>) + 'static) {
        self.call(object, FILESYSTEM, "Mount", (no_options(),).to_variant(), move |r| {
            done(r.and_then(|v| v.child_value(0).get::<String>().map(PathBuf::from).ok_or_else(|| "unexpected reply".into())))
        });
    }

    pub fn unmount(&self, object: &str, done: impl FnOnce(Result<(), String>) + 'static) {
        self.call(object, FILESYSTEM, "Unmount", (no_options(),).to_variant(), move |r| done(r.map(|_| ()).map_err(friendly)));
    }

    /// Unlocks an encrypted volume and passes back the unlocked volume's object path.
    pub fn unlock(&self, object: &str, passphrase: &str, done: impl FnOnce(Result<String, String>) + 'static) {
        self.call(object, ENCRYPTED, "Unlock", (passphrase, no_options()).to_variant(), move |r| {
            done(r.and_then(|v| v.child_value(0).get::<ObjectPath>().map(|p| p.as_str().to_string()).ok_or_else(|| "unexpected reply".into())))
        });
    }

    /// Makes a drive safe to unplug: unmounts its volumes, locks encrypted ones, then ejects
    /// or powers it off.
    pub fn eject(self: &Rc<Self>, volume: &Volume, done: impl Fn(Result<(), String>) + 'static) {
        let drive = volume.drive.clone();
        let on_drive: Vec<Volume> = self.volumes.borrow().iter().filter(|v| v.drive == drive).cloned().collect();
        let mounted: Vec<String> = on_drive.iter().filter(|v| v.mount.is_some()).map(|v| v.object.clone()).collect();
        let this = self.clone();
        let done = Rc::new(done);
        self.unmount_each(mounted, Rc::new(move |r: Result<(), String>| {
            if let Err(e) = r {
                done(Err(e));
                return;
            }
            let this2 = this.clone();
            let done = done.clone();
            let drive = drive.clone();
            let drive2 = drive.clone();
            this.lock_unlocked(&drive2, move || {
                let (ejectable, can_power_off) = this2.drive_caps(&drive);
                let finish = {
                    let done = done.clone();
                    move |r: Result<Variant, String>| done(r.map(|_| ()))
                };
                if ejectable {
                    this2.call(&drive, DRIVE, "Eject", (no_options(),).to_variant(), finish);
                } else if can_power_off {
                    this2.call(&drive, DRIVE, "PowerOff", (no_options(),).to_variant(), finish);
                } else {
                    done(Ok(()));
                }
            });
        }));
    }

    fn unmount_each(self: &Rc<Self>, mut objects: Vec<String>, done: Rc<dyn Fn(Result<(), String>)>) {
        let Some(object) = objects.pop() else {
            done(Ok(()));
            return;
        };
        let this = self.clone();
        self.unmount(&object, move |r| match r {
            Ok(()) => this.unmount_each(objects, done),
            Err(e) => done(Err(e)),
        });
    }

    /// Locks the unlocked encrypted volumes of a drive (their contents are unmounted by now).
    fn lock_unlocked(&self, drive: &str, then: impl FnOnce() + 'static) {
        let Some(conn) = &self.conn else { return then() };
        let drive = drive.to_string();
        let conn2 = conn.clone();
        dbus::call_async(conn, DEST, ROOT, "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", None, 5000, move |r| {
            let objects = r.ok().and_then(|v| dbus::parse_objects(&v.child_value(0))).unwrap_or_default();
            let unlocked: Vec<String> = objects
                .iter()
                .filter(|(_, ifaces)| {
                    let (Some(block), Some(enc)) = (ifaces.get(BLOCK), ifaces.get(ENCRYPTED)) else { return false };
                    object_path(block, "Drive").as_deref() == Some(drive.as_str()) && object_path(enc, "CleartextDevice").is_some_and(|c| c != "/")
                })
                .map(|(path, _)| path.clone())
                .collect();
            let mut then = Some(then);
            if unlocked.is_empty() {
                if let Some(t) = then.take() {
                    t();
                }
                return;
            }
            let remaining = Rc::new(Cell::new(unlocked.len()));
            let then = Rc::new(RefCell::new(then));
            for object in unlocked {
                let remaining = remaining.clone();
                let then = then.clone();
                dbus::call_async(&conn2, DEST, &object, ENCRYPTED, "Lock", Some(&(no_options(),).to_variant()), 30_000, move |_| {
                    remaining.set(remaining.get() - 1);
                    if remaining.get() == 0
                        && let Some(t) = then.borrow_mut().take()
                    {
                        t();
                    }
                });
            }
        });
    }

    fn drive_caps(&self, drive: &str) -> (bool, bool) {
        let Some(conn) = &self.conn else { return (false, false) };
        let props = dbus::get_all(conn, DEST, drive, DRIVE);
        (dbus::prop::<bool>(&props, "Ejectable").unwrap_or(false), dbus::prop::<bool>(&props, "CanPowerOff").unwrap_or(false))
    }
}

fn has_udisks(conn: &gio::DBusConnection) -> bool {
    if dbus::has_owner(conn, DEST) {
        return true;
    }
    // Not running yet: it starts on first use if it's installed.
    dbus::call(conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListActivatableNames", None)
        .ok()
        .and_then(|v| v.child_value(0).get::<Vec<String>>())
        .is_some_and(|names| names.iter().any(|n| n == DEST))
}

fn no_options() -> HashMap<String, Variant> {
    HashMap::new()
}

/// Plain words for the usual unmount failure.
fn friendly(e: String) -> String {
    if e.to_lowercase().contains("busy") {
        "It's still in use. Close the files and windows using it, then try again.".into()
    } else {
        e
    }
}

fn object_path(props: &HashMap<String, Variant>, key: &str) -> Option<String> {
    props.get(key).and_then(|v| v.get::<ObjectPath>()).map(|p| p.as_str().to_string())
}

fn bytes_path(v: &Variant) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut bytes = v.get::<Vec<u8>>()?;
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    (!bytes.is_empty()).then(|| PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

/// Picks the volumes worth showing: removable ones, and extra disks mounted for the user,
/// but not the system's own partitions.
pub fn volumes_from(objects: &dbus::Objects) -> Vec<Volume> {
    let mut out = Vec::new();
    for (path, ifaces) in objects {
        let Some(block) = ifaces.get(BLOCK) else { continue };
        if dbus::prop::<bool>(block, "HintIgnore").unwrap_or(false) {
            continue;
        }
        let filesystem = ifaces.get(FILESYSTEM);
        let encrypted = ifaces.get(ENCRYPTED);
        let locked = match encrypted {
            // Unlocked: its unlocked twin is listed instead.
            Some(enc) => object_path(enc, "CleartextDevice").is_none_or(|c| c == "/"),
            None => false,
        };
        if filesystem.is_none() && !locked {
            continue;
        }
        let mut drive = object_path(block, "Drive").unwrap_or_else(|| "/".into());
        if drive == "/"
            && let Some(backing) = object_path(block, "CryptoBackingDevice").filter(|b| b != "/")
            && let Some(b) = objects.get(&backing).and_then(|i| i.get(BLOCK))
        {
            drive = object_path(b, "Drive").unwrap_or_else(|| "/".into());
        }
        let drive_props = objects.get(&drive).and_then(|i| i.get(DRIVE));
        let dprop = |k: &str| drive_props.and_then(|d| dbus::prop::<bool>(d, k)).unwrap_or(false);
        let bus = drive_props.and_then(|d| dbus::prop::<String>(d, "ConnectionBus")).unwrap_or_default();
        let removable = dprop("Removable") || dprop("MediaRemovable") || bus == "usb" || bus == "sdio";
        let mount = filesystem.and_then(|fs| fs.get("MountPoints")).and_then(|v| v.iter().find_map(|m| bytes_path(&m)));
        if let Some(m) = &mount
            && matches!(m.to_str(), Some("/" | "/boot" | "/boot/efi" | "/efi" | "/home" | "/var" | "/usr"))
        {
            continue;
        }
        let user_mount = mount.as_ref().is_some_and(|m| m.starts_with("/run/media") || m.starts_with("/media") || m.starts_with("/mnt"));
        let system = dbus::prop::<bool>(block, "HintSystem").unwrap_or(true);
        if system && !removable && !user_mount {
            continue;
        }
        let label = dbus::prop::<String>(block, "IdLabel").filter(|s| !s.is_empty()).or_else(|| dbus::prop::<String>(block, "HintName").filter(|s| !s.is_empty()));
        let size = dbus::prop::<u64>(block, "Size").unwrap_or(0);
        let name = label.unwrap_or_else(|| if size > 0 { format!("{} Volume", glib::format_size(size)) } else { "Volume".into() });
        let media = drive_props.and_then(|d| dbus::prop::<String>(d, "Media")).unwrap_or_default();
        let icon = if bus == "sdio" || media.starts_with("flash_sd") || media.starts_with("flash_mmc") {
            "media-flash-symbolic"
        } else if media.starts_with("optical") {
            "media-optical-symbolic"
        } else if removable {
            "drive-removable-media-symbolic"
        } else {
            "drive-harddisk-symbolic"
        };
        out.push(Volume {
            object: path.clone(),
            name,
            icon,
            mount,
            drive: drive.clone(),
            can_eject: removable && (dprop("Ejectable") || dprop("CanPowerOff")),
            locked,
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.object.cmp(&b.object)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(items: &[(&str, Variant)]) -> HashMap<String, Variant> {
        items.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn shows_usb_sticks_but_not_system_partitions() {
        let path = |p: &str| ObjectPath::try_from(p.to_string()).unwrap().to_variant();
        let mut objects: dbus::Objects = HashMap::new();
        objects.insert(
            "/org/freedesktop/UDisks2/drives/Stick".into(),
            HashMap::from([(DRIVE.to_string(), props(&[("Removable", true.to_variant()), ("CanPowerOff", true.to_variant()), ("ConnectionBus", "usb".to_variant())]))]),
        );
        objects.insert(
            "/org/freedesktop/UDisks2/drives/Disk".into(),
            HashMap::from([(DRIVE.to_string(), props(&[("Removable", false.to_variant())]))]),
        );
        let mounts = |m: &str| {
            let mut b = m.as_bytes().to_vec();
            b.push(0);
            vec![b].to_variant()
        };
        objects.insert(
            "/org/freedesktop/UDisks2/block_devices/sdb1".into(),
            HashMap::from([
                (BLOCK.to_string(), props(&[("Drive", path("/org/freedesktop/UDisks2/drives/Stick")), ("IdLabel", "KINGSTON".to_variant()), ("HintSystem", false.to_variant())])),
                (FILESYSTEM.to_string(), props(&[("MountPoints", Vec::<Vec<u8>>::new().to_variant())])),
            ]),
        );
        objects.insert(
            "/org/freedesktop/UDisks2/block_devices/sda2".into(),
            HashMap::from([
                (BLOCK.to_string(), props(&[("Drive", path("/org/freedesktop/UDisks2/drives/Disk")), ("HintSystem", true.to_variant())])),
                (FILESYSTEM.to_string(), props(&[("MountPoints", mounts("/"))])),
            ]),
        );
        objects.insert(
            "/org/freedesktop/UDisks2/block_devices/sda3".into(),
            HashMap::from([
                (BLOCK.to_string(), props(&[("Drive", path("/org/freedesktop/UDisks2/drives/Disk")), ("HintSystem", true.to_variant()), ("IdLabel", "Data".to_variant())])),
                (FILESYSTEM.to_string(), props(&[("MountPoints", mounts("/mnt/data"))])),
            ]),
        );
        let v = volumes_from(&objects);
        let names: Vec<_> = v.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["Data", "KINGSTON"]);
        assert!(v[1].can_eject && v[1].mount.is_none() && v[1].icon == "drive-removable-media-symbolic");
        assert_eq!(v[0].mount.as_deref(), Some(std::path::Path::new("/mnt/data")));
        assert!(!v[0].can_eject);
    }
}
