// SPDX-License-Identifier: GPL-3.0-or-later
//! "Show in folder" for other apps (browsers' downloads, for one): the freedesktop
//! `org.freedesktop.FileManager1` service, answered by Suave Files. Only when no other file
//! manager provides it, so an installed Nautilus, Thunar or Dolphin keeps doing so.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::path::{Path, PathBuf};

const NAME: &str = "org.freedesktop.FileManager1";
const OBJECT_PATH: &str = "/org/freedesktop/FileManager1";
const DESKTOP_ID: &str = "io.github.nimblebrisk.Suave.Files.desktop";

const INTROSPECTION: &str = r#"<node>
  <interface name="org.freedesktop.FileManager1">
    <method name="ShowFolders"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
    <method name="ShowItems"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
    <method name="ShowItemProperties"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
  </interface>
</node>"#;

/// Suave Files, next to the shell or on PATH.
fn program() -> Option<PathBuf> {
    let sibling = suave::sibling_program("suave-files");
    if sibling.is_absolute() { Some(sibling) } else { glib::find_program_in_path("suave-files") }
}

fn run(select: bool, uris: &[String]) -> bool {
    let Some(program) = program() else { return false };
    let mut argv: Vec<std::ffi::OsString> = vec![program.into_os_string()];
    if select {
        argv.push("--select".into());
    }
    argv.extend(uris.iter().map(Into::into));
    let argv: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
    match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
        Ok(_) => true,
        Err(e) => {
            eprintln!("suave: couldn't start suave-files: {e}");
            false
        }
    }
}

/// Shows files in their folder, selected: in Suave Files if it opens folders here (it's
/// the default, or nothing is), else the folder in the default app.
pub fn show_items(paths: &[&Path]) {
    let default = gio::AppInfo::default_for_type("inode/directory", false);
    let ours = default.as_ref().is_none_or(|a| a.id().is_some_and(|id| id == DESKTOP_ID));
    if ours {
        let uris: Vec<String> = paths.iter().map(|p| gio::File::for_path(p).uri().to_string()).collect();
        if run(true, &uris) {
            return;
        }
    }
    for path in paths {
        let folder = gio::File::for_path(path.parent().unwrap_or(path));
        if let Err(e) = gio::AppInfo::launch_default_for_uri(&folder.uri(), gio::AppLaunchContext::NONE) {
            eprintln!("suave: couldn't open {}: {e}", folder.uri());
        }
    }
}

/// Offers the service if Suave Files is installed and no other file manager provides it.
pub fn start() {
    if program().is_none() {
        return;
    }
    // After startup, so the bus questions don't hold up the first frame.
    glib::idle_add_local_once(|| {
        let Some(conn) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok() else { return };
        let activatable = suave::dbus::call(&conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListActivatableNames", None)
            .ok()
            .and_then(|v| v.child_value(0).get::<Vec<String>>())
            .is_some_and(|names| names.iter().any(|n| n == NAME));
        if activatable || suave::dbus::has_owner(&conn, NAME) {
            return;
        }
        let id = gio::bus_own_name(gio::BusType::Session, NAME, gio::BusNameOwnerFlags::DO_NOT_QUEUE, register, |_, _| {}, |_, _| {});
        // Kept for the life of the shell.
        let _ = id;
    });
}

fn register(conn: gio::DBusConnection, _: &str) {
    let node = gio::DBusNodeInfo::for_xml(INTROSPECTION).expect("valid introspection XML");
    let iface = node.lookup_interface(NAME).expect("interface present");
    let result = conn
        .register_object(OBJECT_PATH, &iface)
        .method_call(|_, _, _, _, method, params, invocation| {
            let uris = params.child_value(0).get::<Vec<String>>().unwrap_or_default();
            let ok = match method {
                "ShowFolders" => run(false, &uris),
                // Suave Files has no properties-only mode: show the items, selected.
                "ShowItems" | "ShowItemProperties" => run(true, &uris),
                _ => {
                    invocation.return_error(gio::IOErrorEnum::NotSupported, "unknown method");
                    return;
                }
            };
            if ok {
                invocation.return_value(None);
            } else {
                invocation.return_error(gio::IOErrorEnum::Failed, "couldn't start Suave Files");
            }
        })
        .build();
    if let Err(e) = result {
        eprintln!("suave: couldn't offer {NAME}: {e}");
    }
}
