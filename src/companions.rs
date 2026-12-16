// SPDX-License-Identifier: GPL-3.0-or-later
//! The programs and services Suave relies on. The packages depend on all of them; this is
//! how a running system is checked, e.g. after installing from the tarball.

use std::path::Path;

pub enum Found {
    Program(&'static str),
    File(&'static str),
    /// Any of the terminals [`crate::terminal`] knows.
    Terminal,
}

pub struct Companion {
    pub package: &'static str,
    pub found: Found,
    /// What doesn't work without it.
    pub needed_for: &'static str,
    /// A systemd unit that has to be running.
    pub service: Option<&'static str>,
}

const fn program(package: &'static str, name: &'static str, needed_for: &'static str) -> Companion {
    Companion { package, found: Found::Program(name), needed_for, service: None }
}

const fn file(package: &'static str, path: &'static str, needed_for: &'static str) -> Companion {
    Companion { package, found: Found::File(path), needed_for, service: None }
}

const fn service(package: &'static str, path: &'static str, unit: &'static str, needed_for: &'static str) -> Companion {
    Companion { package, found: Found::File(path), needed_for, service: Some(unit) }
}

pub const COMPANIONS: &[Companion] = &[
    program("niri", "niri", "the desktop itself"),
    program("xwayland-satellite", "xwayland-satellite", "X11 apps such as Steam and many games"),
    file("xdg-desktop-portal", "/usr/lib/xdg-desktop-portal", "file dialogs and sharing in sandboxed apps"),
    file("xdg-desktop-portal-gtk", "/usr/lib/xdg-desktop-portal-gtk", "file dialogs in other apps"),
    file("xdg-desktop-portal-gnome", "/usr/lib/xdg-desktop-portal-gnome", "screen sharing"),
    program("gnome-keyring", "gnome-keyring-daemon", "apps remembering logins"),
    file("noto-fonts", "/usr/share/fonts/noto/NotoSans-Regular.ttf", "text in many languages"),
    file("noto-fonts-emoji", "/usr/share/fonts/noto/NotoColorEmoji.ttf", "emoji"),
    file("noto-fonts-cjk", "/usr/share/fonts/noto-cjk", "Chinese, Japanese and Korean text"),
    program("pipewire-pulse", "pipewire-pulse", "sound in many apps"),
    program("wireplumber", "wpctl", "volume controls"),
    Companion { package: "foot", found: Found::Terminal, needed_for: "a terminal", service: None },
    program("swaybg", "swaybg", "the desktop background"),
    program("wlsunset", "wlsunset", "Night Light"),
    program("swayidle", "swayidle", "turning the screen off when idle"),
    program("wl-clipboard", "wl-copy", "clipboard history"),
    program("wtype", "wtype", "typing picked emoji"),
    program("wf-recorder", "wf-recorder", "screen recording"),
    program("slurp", "slurp", "recording part of the screen"),
    program("curl", "curl", "online calendars"),
    program("firefox", "firefox", "browsing the web"),
    program("papers", "papers", "reading PDFs"),
    program("mpv", "mpv", "playing videos"),
    file("mpv-mpris", "/etc/mpv/scripts/mpris.so", "media controls for mpv"),
    program("amberol", "amberol", "playing music"),
    file("gst-libav", "/usr/lib/gstreamer-1.0/libgstlibav.so", "playing M4A and AAC music"),
    program("pacman-contrib", "checkupdates", "update notices"),
    service("networkmanager", "/usr/bin/NetworkManager", "NetworkManager.service", "Wi-Fi and Ethernet settings"),
    service("bluez", "/usr/lib/bluetooth/bluetoothd", "bluetooth.service", "Bluetooth"),
    program("bluez-utils", "bluetoothctl", "Bluetooth command-line tools"),
    file("upower", "/usr/lib/upowerd", "battery status"),
    service("power-profiles-daemon", "/usr/lib/power-profiles-daemon", "power-profiles-daemon.service", "power modes"),
    file("udisks2", "/usr/lib/udisks2/udisksd", "USB sticks and other drives"),
    file("polkit", "/usr/lib/polkit-1/polkitd", "administrator tasks"),
    service("cups", "/usr/bin/lpadmin", "cups.socket", "printing"),
    service("avahi", "/usr/bin/avahi-daemon", "avahi-daemon.service", "finding network printers"),
    file("cups-filters", "/usr/lib/cups/filter/pdftopdf", "printing to most printers"),
];

fn present(found: &Found) -> bool {
    match found {
        Found::Program(name) => crate::have_program(name),
        Found::File(path) => Path::new(path).exists(),
        Found::Terminal => crate::terminal::installed(),
    }
}

/// TLP manages power itself and can't be installed beside power-profiles-daemon.
fn replaced(c: &Companion) -> bool {
    c.package == "power-profiles-daemon" && crate::have_program("tlp")
}

/// Companions that aren't installed.
pub fn missing() -> Vec<&'static Companion> {
    COMPANIONS.iter().filter(|c| !present(&c.found) && !replaced(c)).collect()
}

/// Services that are installed but not running. NetworkManager is left out while another
/// network manager is doing its job, since turning on a second one breaks both.
pub fn stopped(active: impl Fn(&str) -> bool) -> Vec<&'static Companion> {
    let other_network = active("iwd.service") || active("systemd-networkd.service");
    COMPANIONS
        .iter()
        .filter(|c| present(&c.found))
        .filter(|c| c.service.is_some_and(|unit| !active(unit) && !(unit == "NetworkManager.service" && other_network)))
        .collect()
}

pub fn unit_active(unit: &str) -> bool {
    std::process::Command::new("systemctl")
        .args(["is-active", "--quiet", unit])
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_depends_on_every_companion() {
        let pkgbuild = include_str!("../packaging/arch/PKGBUILD");
        let start = pkgbuild.find("\ndepends=(").expect("depends") + 1;
        let depends = &pkgbuild[start..start + pkgbuild[start..].find(')').unwrap()];
        for c in COMPANIONS {
            assert!(depends.contains(&format!("'{}'", c.package)), "{} isn't in depends", c.package);
        }
        let script = include_str!("../packaging/install.sh");
        let start = script.find("companions=\"").expect("list") + "companions=\"".len();
        let list: Vec<&str> = script[start..start + script[start..].find('"').unwrap()].split_whitespace().collect();
        for c in COMPANIONS {
            assert!(list.contains(&c.package), "{} isn't in install.sh", c.package);
        }
    }
}
