// SPDX-License-Identifier: GPL-3.0-or-later
//! About: what this computer is, and how full its disk is. Everything is read straight from
//! /proc, /sys and /etc when the page opens.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::rc::Rc;

use suave::config::Config;
use suave::own_updates;

use crate::widgets::{self, Group};
use crate::{App, Page};

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::About.title());

    let system = read_os_name();
    let facts: Vec<(&str, String)> = [
        ("Computer", computer()),
        ("Operating system", system),
        ("Kernel", read("/proc/sys/kernel/osrelease")),
        ("Processor", processor()),
        ("Memory", memory()),
        ("Graphics", graphics()),
        ("Suave", env!("CARGO_PKG_VERSION").to_string()),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .collect();

    let group = Group::new(&page, "This Computer", None);
    for (name, value) in &facts {
        let label = gtk::Label::new(Some(value));
        label.add_css_class("suave-dim");
        label.set_xalign(1.0);
        label.set_wrap(true);
        label.set_max_width_chars(42);
        label.set_selectable(true);
        label.set_focusable(false);
        group.row(name, None, &label);
    }

    crate::system_check::add(app, &page, false);
    storage(&Group::new(&page, "Storage", None));

    let updates = Group::new(&page, "Updates", None);
    let weak = Rc::downgrade(app);
    updates.switch(
        "Tell me about updates",
        Some("Looks once a day. Nothing is installed by itself."),
        !Config::load().0.skip_update_check,
        move |on| {
            if let Some(app) = weak.upgrade() {
                app.save(|c| c.skip_update_check = !on);
            }
        },
    );
    widgets::missing_program(&updates.outer, "checkupdates", "pacman-contrib", "Update notices");
    own_updates_row(app, &updates);

    crate::setup::add(app, &page);

    let copy = widgets::button("_Copy Details", &[]);
    copy.set_halign(gtk::Align::Start);
    copy.set_margin_top(8);
    let text: String = facts.iter().map(|(n, v)| format!("{n}: {v}\n")).collect();
    let weak = Rc::downgrade(app);
    copy.connect_clicked(move |_| {
        if let (Some(display), Some(app)) = (gdk::Display::default(), weak.upgrade()) {
            display.clipboard().set_text(&text);
            app.toast("Copied");
        }
    });
    page.append(&copy);
    page.upcast()
}

/// Offers to have pacman bring new versions of Suave along with system updates.
pub fn own_updates_row(app: &Rc<App>, group: &Group) {
    if !own_updates::possible() {
        return;
    }
    if own_updates::enabled() {
        group.add(&widgets::row_box("New versions of Suave", Some("They arrive with your system updates.")));
        return;
    }
    let button = widgets::button("Turn On", &[]);
    group.row("New versions of Suave", Some("Get them with your system updates. Asks for your password in a terminal."), &button);
    let weak = Rc::downgrade(app);
    button.connect_clicked(move |button| {
        let script = own_updates::enable_script();
        match suave::terminal::open(&glib::home_dir(), &["sh", "-c", &script]) {
            Ok(terminal) => {
                button.set_sensitive(false);
                let button = button.clone();
                terminal.wait_async(gio::Cancellable::NONE, move |_| button.set_sensitive(true));
            }
            Err(e) => {
                if let Some(app) = weak.upgrade() {
                    app.toast(&e);
                }
            }
        }
    });
}

fn storage(group: &Group) {
    let mut seen = Vec::new();
    let home = glib::home_dir();
    for (name, path) in [("System disk", std::path::PathBuf::from("/")), ("Home folder", home)] {
        let file = gio::File::for_path(&path);
        let Ok(info) = file.query_filesystem_info("filesystem::size,filesystem::free", gio::Cancellable::NONE) else { continue };
        let size = info.attribute_uint64("filesystem::size");
        let free = info.attribute_uint64("filesystem::free");
        // A home folder on the same disk would just repeat the first bar.
        if size == 0 || seen.contains(&size) {
            continue;
        }
        seen.push(size);
        let used = size.saturating_sub(free);
        let bar = gtk::LevelBar::for_interval(0.0, 1.0);
        // The default offsets colour a nearly empty disk as a warning.
        for offset in ["low", "high", "full"] {
            bar.remove_offset_value(Some(offset));
        }
        bar.set_value(used as f64 / size as f64);
        bar.set_width_request(200);
        bar.set_valign(gtk::Align::Center);
        let text = format!("{} free of {}", glib::format_size(free), glib::format_size(size));
        group.row(name, Some(&text), &bar);
    }
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default().trim().to_string()
}

fn read_os_name() -> String {
    read("/etc/os-release")
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string()))
        .unwrap_or_default()
}

fn computer() -> String {
    let vendor = read("/sys/class/dmi/id/sys_vendor");
    let product = read("/sys/class/dmi/id/product_name");
    // Home-built PCs have placeholder text here.
    let real = |s: &str| !s.is_empty() && !s.to_lowercase().contains("to be filled") && !s.starts_with("System ");
    match (real(&vendor), real(&product)) {
        (true, true) if product.starts_with(&vendor) => product,
        (true, true) => format!("{vendor} {product}"),
        (false, true) => product,
        (true, false) => vendor,
        _ => String::new(),
    }
}

fn processor() -> String {
    let info = read("/proc/cpuinfo");
    let name = info.lines().find_map(|l| l.strip_prefix("model name").and_then(|r| r.split_once(':'))).map(|(_, v)| v.trim().to_string());
    let threads = info.lines().filter(|l| l.starts_with("processor")).count();
    match name {
        Some(n) => format!("{n} ({threads} threads)"),
        None => String::new(),
    }
}

fn memory() -> String {
    let info = read("/proc/meminfo");
    let kb = |key: &str| {
        info.lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
    };
    let gib = |kb: u64| kb as f64 / 1048576.0;
    let (total, free) = (kb("MemTotal:"), kb("MemAvailable:"));
    if total == 0 {
        return String::new();
    }
    format!("{:.1} GB ({:.1} GB in use)", gib(total), gib(total.saturating_sub(free)))
}

fn graphics() -> String {
    let ids = std::fs::read_to_string("/usr/share/hwdata/pci.ids").unwrap_or_default();
    let mut names = Vec::new();
    for n in 0..8 {
        let dir = format!("/sys/class/drm/card{n}/device");
        let vendor = read(&format!("{dir}/vendor"));
        let device = read(&format!("{dir}/device"));
        if vendor.is_empty() {
            continue;
        }
        let name = pci_name(&ids, vendor.trim_start_matches("0x"), device.trim_start_matches("0x"));
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

/// Looks a PCI device up in the hwdata list; vendors are flush left, their devices indented.
fn pci_name(ids: &str, vendor: &str, device: &str) -> String {
    let mut vendor_name = None;
    for line in ids.lines() {
        if let Some(rest) = line.strip_prefix('\t') {
            if vendor_name.is_some()
                && let Some(name) = rest.strip_prefix(device)
                && name.starts_with(' ')
            {
                return format!("{} {}", short_vendor(vendor_name.unwrap_or_default()), name.trim());
            }
        } else if vendor_name.is_some() && !line.starts_with('#') {
            break;
        } else if let Some(name) = line.strip_prefix(vendor)
            && name.starts_with(' ')
        {
            vendor_name = Some(name.trim());
        }
    }
    match vendor_name {
        Some(v) => format!("{} graphics", short_vendor(v)),
        None => format!("Device {vendor}:{device}"),
    }
}

fn short_vendor(name: &str) -> &str {
    if name.starts_with("Advanced Micro Devices") {
        "AMD"
    } else if name.starts_with("Intel") {
        "Intel"
    } else if name.starts_with("NVIDIA") {
        "NVIDIA"
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pci_lookup() {
        let ids = "1111 Other\n\t0001 Nope\n8086 Intel Corporation\n# note\n\t46a6 Alder Lake [Iris Xe]\n9999 X\n\t46a6 Wrong\n";
        assert_eq!(pci_name(ids, "8086", "46a6"), "Intel Alder Lake [Iris Xe]");
        assert_eq!(pci_name(ids, "8086", "ffff"), "Intel graphics");
        assert_eq!(pci_name(ids, "abcd", "1"), "Device abcd:1");
    }
}
