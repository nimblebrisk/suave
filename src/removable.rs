// SPDX-License-Identifier: GPL-3.0-or-later
//! Says when a USB stick, memory card or other removable drive is plugged in, with buttons
//! to open it or eject it, whether or not Files is running.

use gtk::glib::{Variant, variant::ObjectPath};
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use suave::dbus;

use crate::notifications::Post;
use crate::shell::Shell;

const UDISKS: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const TIMEOUT_MS: i32 = 30_000;

type Ifaces = HashMap<String, HashMap<String, Variant>>;

/// A volume someone just plugged in.
#[derive(Clone)]
struct Volume {
    block: String,
    drive: String,
    label: String,
    encrypted: bool,
}

pub struct Removable {
    bus: gio::DBusConnection,
    shell: std::rc::Weak<Shell>,
    /// Block device → its notification.
    shown: RefCell<HashMap<String, u32>>,
}

/// Keeps watching for as long as the returned subscriptions live.
pub fn start(shell: &Rc<Shell>) -> Vec<gio::SignalSubscription> {
    let Some(bus) = dbus::system() else { return Vec::new() };
    let this = Rc::new(Removable { bus: bus.clone(), shell: Rc::downgrade(shell), shown: RefCell::default() });
    ["InterfacesAdded", "InterfacesRemoved"]
        .into_iter()
        .map(|member| {
            let this = this.clone();
            // Only signals: nothing is started or read until a drive appears.
            bus.subscribe_to_signal(Some(UDISKS), Some("org.freedesktop.DBus.ObjectManager"), Some(member), Some(ROOT), None, gio::DBusSignalFlags::NONE, move |s| {
                let Some(path) = s.parameters.child_value(0).get::<ObjectPath>() else { return };
                let path = path.as_str().to_string();
                if member == "InterfacesAdded" {
                    if let Some(ifaces) = s.parameters.child_value(1).get::<Ifaces>() {
                        this.added(path, ifaces);
                    }
                } else {
                    this.removed(&path);
                }
            })
        })
        .collect()
}

fn object_path(props: &HashMap<String, Variant>, key: &str) -> String {
    props.get(key).and_then(|v| v.str()).unwrap_or("/").to_string()
}

impl Removable {
    fn added(self: &Rc<Self>, block: String, ifaces: Ifaces) {
        let Some(props) = ifaces.get(BLOCK) else { return };
        let encrypted = ifaces.contains_key(ENCRYPTED);
        if !(ifaces.contains_key(FILESYSTEM) || encrypted) || dbus::prop::<bool>(props, "HintIgnore") == Some(true) {
            return;
        }
        let drive = object_path(props, "Drive");
        // The unlocked inside of an encrypted drive has no drive of its own.
        if drive == "/" {
            return;
        }
        let label = dbus::prop::<String>(props, "IdLabel").filter(|l| !l.is_empty()).unwrap_or_else(|| {
            let size = dbus::prop::<u64>(props, "Size").unwrap_or(0);
            format!("{} drive", glib::format_size(size))
        });
        let volume = Volume { block, drive: drive.clone(), label, encrypted };
        let this = self.clone();
        dbus::get_all_async(&self.bus, UDISKS, &drive, DRIVE, move |props| {
            let bus = dbus::prop::<String>(&props, "ConnectionBus").unwrap_or_default();
            if dbus::prop::<bool>(&props, "Removable") == Some(true) || bus == "usb" || bus == "sdio" {
                this.announce(volume);
            }
        });
    }

    fn removed(&self, block: &str) {
        let id = self.shown.borrow_mut().remove(block);
        if let (Some(id), Some(shell)) = (id, self.shell.upgrade()) {
            shell.notifications().dismiss(id);
        }
    }

    fn announce(self: &Rc<Self>, volume: Volume) {
        let Some(shell) = self.shell.upgrade() else { return };
        let block = volume.block.clone();
        let this = self.clone();
        let body = if volume.encrypted { "Encrypted. Open it in Files to enter its passphrase." } else { "Open it, or eject it before unplugging." };
        let mut actions = vec![("default".to_string(), "Open".to_string()), ("open".to_string(), "Open".to_string())];
        if !volume.encrypted {
            actions.push(("eject".to_string(), "Eject".to_string()));
        }
        let id = shell.notifications().post(Post {
            summary: format!("{} connected", volume.label),
            body: body.into(),
            icon: "drive-removable-media-symbolic".into(),
            actions,
            on_action: Some(Rc::new(move |key: &str| match key {
                "eject" => this.eject(volume.clone()),
                _ => this.open(volume.clone()),
            })),
            ..Default::default()
        });
        self.shown.borrow_mut().insert(block, id);
    }

    fn call(&self, path: &str, iface: &str, method: &str, args: Variant, done: impl FnOnce(Result<Variant, glib::Error>) + 'static) {
        dbus::call_async(&self.bus, UDISKS, path, iface, method, Some(&args), TIMEOUT_MS, done);
    }

    fn failed(&self, summary: String, e: &glib::Error) {
        if let Some(shell) = self.shell.upgrade() {
            shell.notifications().post(Post { summary, body: dbus::error_text(e), icon: "dialog-warning-symbolic".into(), ..Default::default() });
        }
    }

    fn open(self: &Rc<Self>, volume: Volume) {
        let show = |folder: Option<String>| {
            let mut argv = vec![suave::sibling_program("suave-files").into_os_string()];
            argv.extend(folder.map(Into::into));
            let argv: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
            if let Err(e) = gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
                eprintln!("suave: couldn't start suave-files: {e}");
            }
        };
        if volume.encrypted {
            return show(None);
        }
        let this = self.clone();
        let block = volume.block.clone();
        dbus::get_all_async(&self.bus, UDISKS, &block, FILESYSTEM, move |props| {
            // Already mounted, by Files or another program.
            let mounted = props
                .get("MountPoints")
                .and_then(|v| v.iter().next())
                .and_then(|m| m.fixed_array::<u8>().ok().map(|b| String::from_utf8_lossy(b).trim_end_matches('\0').to_string()));
            if let Some(folder) = mounted {
                return show(Some(folder));
            }
            let options: HashMap<String, Variant> = HashMap::new();
            let again = this.clone();
            this.call(&volume.block, FILESYSTEM, "Mount", (options,).to_variant(), move |r| match r {
                Ok(reply) => show(reply.child_value(0).get::<String>()),
                Err(e) => again.failed(format!("Couldn't open {}", volume.label), &e),
            });
        });
    }

    /// Unmounts and powers off, so it's safe to unplug.
    fn eject(self: &Rc<Self>, volume: Volume) {
        let options = || (HashMap::<String, Variant>::new(),).to_variant();
        let this = self.clone();
        self.call(&volume.block, FILESYSTEM, "Unmount", options(), move |r| {
            // "Not mounted" is as good as unmounted; anything else (files in use) isn't.
            if let Err(e) = r
                && !dbus::error_text(&e).contains("not mounted")
            {
                return this.failed(format!("Couldn't eject {}", volume.label), &e);
            }
            let again = this.clone();
            let path = volume.drive.clone();
            dbus::get_all_async(&this.bus, UDISKS, &path, DRIVE, move |drive| {
                let method = if dbus::prop::<bool>(&drive, "CanPowerOff") == Some(true) { "PowerOff" } else { "Eject" };
                let report = again.clone();
                again.call(&volume.drive, DRIVE, method, options(), move |r| match r {
                    Ok(_) => {
                        if let Some(shell) = report.shell.upgrade() {
                            shell.notifications().post(Post {
                                summary: format!("{} can be unplugged", volume.label),
                                icon: "drive-removable-media-symbolic".into(),
                                ..Default::default()
                            });
                        }
                    }
                    Err(e) => report.failed(format!("Couldn't eject {}", volume.label), &e),
                });
            });
        });
    }
}
