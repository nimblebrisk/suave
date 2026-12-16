// SPDX-License-Identifier: GPL-3.0-or-later
//! Printers, through CUPS's own tools: what's set up, the default, a test page, and adding
//! network printers that need no driver (IPP Everywhere, AirPrint).

use gtk::prelude::*;
use gtk::{gio, glib};
use std::ffi::OsStr;
use std::rc::{Rc, Weak};

use crate::widgets::{self, Group};
use crate::{App, Page};

const TEST_PAGE: &str = "/usr/share/cups/data/testprint";

#[derive(Debug, PartialEq)]
struct Printer {
    name: String,
    address: String,
    default: bool,
    jobs: usize,
}

/// Runs a tool with English output, without a terminal to ask for passwords on.
async fn run(argv: &[&str]) -> (bool, String) {
    let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_MERGE);
    launcher.setenv("LC_ALL", "C.UTF-8", true);
    let argv: Vec<&OsStr> = argv.iter().map(OsStr::new).collect();
    let Ok(process) = launcher.spawn(&argv) else { return (false, String::new()) };
    let out = process.communicate_utf8_future(None).await.ok().and_then(|(out, _)| out).map(String::from).unwrap_or_default();
    (process.is_successful(), out)
}

/// `lpstat -v`, `-d` and `-o` put together.
fn parse(devices: &str, default: &str, jobs: &str) -> Vec<Printer> {
    let default = default.strip_prefix("system default destination:").map(str::trim);
    devices
        .lines()
        .filter_map(|l| l.strip_prefix("device for ")?.split_once(": "))
        .map(|(name, address)| Printer {
            name: name.into(),
            address: address.trim().into(),
            default: default == Some(name),
            jobs: jobs.lines().filter(|j| j.strip_prefix(name).is_some_and(|r| r.starts_with('-'))).count(),
        })
        .collect()
}

/// A queue name CUPS accepts, from a printer's address: "Office-LaserJet".
fn queue_name(address: &str) -> String {
    let rest = address.split("://").nth(1).unwrap_or(address);
    let host = rest.split(['/', ':', '?']).next().unwrap_or(rest);
    let name: String = host
        .split("._")
        .next()
        .unwrap_or(host)
        .trim_end_matches(".local")
        .replace("%20", "-")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let name = name.trim_matches('-').to_string();
    if name.is_empty() { "Printer".into() } else { name.chars().take(100).collect() }
}

/// What to pass to CUPS for something typed in: a full address, or a host name or number.
fn full_address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('-') || text.contains(char::is_whitespace) {
        return None;
    }
    if text.contains("://") {
        ["ipp://", "ipps://", "http://", "https://", "socket://", "lpd://", "dnssd://"].iter().any(|s| text.starts_with(s)).then(|| text.to_string())
    } else {
        Some(format!("ipp://{text}/ipp/print"))
    }
}

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Printers.title());
    if !suave::have_program("lpadmin") {
        widgets::missing_program(&page, "lpadmin", "cups", "Printer settings");
        return page.upcast();
    }
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 8);
    page.append(&holder);
    let this = Rc::new(Printers { app: Rc::downgrade(app), holder, found: Default::default() });
    let weak = Rc::downgrade(&this);
    app.on_visibility(Page::Printers, move |visible| {
        if let Some(this) = weak.upgrade()
            && visible
        {
            this.refresh();
        }
    });
    this.refresh();
    app.keep(this);
    page.upcast()
}

struct Printers {
    app: Weak<App>,
    holder: gtk::Box,
    /// Network printers seen by the last search.
    found: std::cell::RefCell<Vec<String>>,
}

impl Printers {
    fn toast(&self, text: &str) {
        if let Some(app) = self.app.upgrade() {
            app.toast(text);
        }
    }

    fn refresh(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let (running, status) = run(&["lpstat", "-r"]).await;
            let devices = run(&["lpstat", "-v"]).await.1;
            let default = run(&["lpstat", "-d"]).await.1;
            let jobs = run(&["lpstat", "-o"]).await.1;
            let running = running && !status.contains("not running");
            this.show(running, &parse(&devices, &default, &jobs));
        });
    }

    fn show(self: &Rc<Self>, running: bool, printers: &[Printer]) {
        suave::util::clear_box(&self.holder);
        if !running {
            let group = Group::new(&self.holder, "Printing is switched off", None);
            group.add(&widgets::row_box("The print service isn't running", Some("Turn it on under About → System Check.")));
            return;
        }
        let group = Group::new(&self.holder, "Your Printers", None);
        if printers.is_empty() {
            group.add(&widgets::row_box("No printers yet", Some("Add one below.")));
        }
        for p in printers {
            let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let subtitle = match p.jobs {
                0 => p.address.clone(),
                1 => format!("1 document waiting · {}", p.address),
                n => format!("{n} documents waiting · {}", p.address),
            };
            let mut actions: Vec<(&str, Vec<String>, &str)> = Vec::new();
            if p.jobs > 0 {
                actions.push(("Cancel Jobs", vec!["cancel".into(), "-a".into(), p.name.clone()], "Cancelled"));
            }
            if !p.default {
                actions.push(("Make Default", vec!["lpoptions".into(), "-d".into(), p.name.clone()], ""));
            }
            actions.push(("Test Page", vec!["lp".into(), "-d".into(), p.name.clone(), TEST_PAGE.into()], "Test page sent"));
            actions.push(("Remove", vec!["lpadmin".into(), "-x".into(), p.name.clone()], "Removed"));
            for (label, argv, done) in actions {
                let button = widgets::button(label, &[]);
                let this = self.clone();
                button.connect_clicked(move |b| {
                    b.set_sensitive(false);
                    this.perform(argv.clone(), done);
                });
                controls.append(&button);
            }
            let title = if p.default { format!("{} (default)", p.name) } else { p.name.clone() };
            let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let top = widgets::row_box(&title, Some(&subtitle));
            row.append(&top);
            controls.set_halign(gtk::Align::End);
            controls.set_margin_end(14);
            controls.set_margin_bottom(8);
            row.append(&controls);
            group.add(&row);
        }

        let add = Group::new(&self.holder, "Add a Printer", Some("For printers that need no driver, which includes nearly all recent ones."));
        for address in self.found.borrow().iter().filter(|a| printers.iter().all(|p| p.address != **a)) {
            let button = widgets::button("Add", &["suave-suggested"]);
            add.row(&queue_name(address), Some(address), &button);
            let (this, address) = (self.clone(), address.clone());
            button.connect_clicked(move |b| {
                b.set_sensitive(false);
                this.add(&address);
            });
        }
        let search = widgets::button("Search", &[]);
        add.row("Find printers on the network", None, &search);
        let this = self.clone();
        search.connect_clicked(move |b| {
            b.set_sensitive(false);
            b.set_label("Searching…");
            this.search();
        });
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("192.168.1.20 or ipp://…"));
        entry.set_width_chars(24);
        let button = widgets::button("Add", &[]);
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        controls.append(&entry);
        controls.append(&button);
        add.row("Add by address", None, &controls);
        let by_hand = {
            let (this, entry) = (self.clone(), entry.clone());
            Rc::new(move || match full_address(&entry.text()) {
                Some(address) => this.add(&address),
                None => this.toast("That isn't a printer address."),
            })
        };
        let add_by_hand = by_hand.clone();
        button.connect_clicked(move |_| add_by_hand());
        entry.connect_activate(move |_| by_hand());
    }

    fn search(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let out = run(&["ippfind", "-T", "4"]).await.1;
            let mut found: Vec<String> = out.lines().map(str::trim).filter(|l| l.starts_with("ipp")).map(str::to_string).collect();
            found.sort();
            found.dedup();
            if found.is_empty() {
                this.toast("No network printers found");
            }
            this.found.replace(found);
            this.refresh();
        });
    }

    fn add(self: &Rc<Self>, address: &str) {
        let argv = ["lpadmin", "-p", &queue_name(address), "-E", "-v", address, "-m", "everywhere"].map(String::from).to_vec();
        self.perform(argv, "Printer added");
    }

    /// Runs a command, asking for an administrator password only if CUPS wants one.
    fn perform(self: &Rc<Self>, argv: Vec<String>, done: &'static str) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let words: Vec<&str> = argv.iter().map(String::as_str).collect();
            let (mut ok, mut out) = run(&words).await;
            if !ok && words[0] == "lpadmin" && (out.contains("Forbidden") || out.contains("Unauthorized") || out.contains("Password")) {
                let asked: Vec<&str> = std::iter::once("pkexec").chain(words.iter().copied()).collect();
                (ok, out) = run(&asked).await;
            }
            if !ok {
                let reason = out.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("it didn't work").to_string();
                this.toast(&format!("Couldn't do that: {reason}"));
            } else if !done.is_empty() {
                this.toast(done);
            }
            this.refresh();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lpstat() {
        let list = parse(
            "device for Office: ipp://10.0.0.5/ipp/print\ndevice for Office2: usb://HP\n",
            "system default destination: Office\n",
            "Office-12 me 1024 Wed\nOffice2-3 me 1 Wed\n",
        );
        assert_eq!(list[0], Printer { name: "Office".into(), address: "ipp://10.0.0.5/ipp/print".into(), default: true, jobs: 1 });
        assert_eq!(list[1].jobs, 1);
        assert!(parse("lpstat: No destinations added.\n", "no system default destination\n", "").is_empty());
    }

    #[test]
    fn addresses() {
        assert_eq!(full_address(" 10.0.0.5 ").as_deref(), Some("ipp://10.0.0.5/ipp/print"));
        assert_eq!(full_address("-x"), None);
        assert_eq!(full_address("file:///etc/passwd"), None);
        assert_eq!(queue_name("ipp://HP%20Office._ipp._tcp.local/"), "HP-Office");
        assert_eq!(queue_name("ipp://printer.local:631/ipp/print"), "printer");
    }
}
