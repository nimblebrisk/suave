// SPDX-License-Identifier: GPL-3.0-or-later
//! Update notices: once a day `checkupdates` (from pacman-contrib) looks for newer
//! packages. It needs no password and changes nothing on the system. Installing is left to
//! pacman in a terminal, where its questions can be answered.

use gtk::gio;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Waits until the login rush is over and the network is likely up.
const FIRST_CHECK_SECONDS: u32 = 180;

type Listener = Box<dyn Fn(usize)>;

#[derive(Default)]
pub struct Updates {
    count: Cell<usize>,
    enabled: Cell<bool>,
    checking: Cell<bool>,
    last: Cell<Option<SystemTime>>,
    listeners: RefCell<Vec<Listener>>,
}

impl Updates {
    pub fn new() -> Rc<Self> {
        let this = Rc::new(Self::default());
        let weak = Rc::downgrade(&this);
        // Test builds can hurry it up.
        let delay = if cfg!(debug_assertions) { std::env::var("SUAVE_UPDATE_DELAY").ok().and_then(|d| d.parse().ok()) } else { None };
        glib::timeout_add_seconds_local_once(delay.unwrap_or(FIRST_CHECK_SECONDS), move || {
            let Some(this) = weak.upgrade() else { return };
            this.check_if_due();
            // An hourly glance at the date, which also catches up after sleep.
            let weak = Rc::downgrade(&this);
            glib::timeout_add_seconds_local(3600, move || match weak.upgrade() {
                Some(this) => {
                    this.check_if_due();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
        });
        this
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.set(on);
        if !on {
            self.publish(0);
        }
    }

    pub fn connect_changed(&self, f: impl Fn(usize) + 'static) {
        f(self.count.get());
        self.listeners.borrow_mut().push(Box::new(f));
    }

    fn publish(&self, count: usize) {
        if self.count.replace(count) != count {
            for f in self.listeners.borrow().iter() {
                f(count);
            }
        }
    }

    fn check_if_due(self: &Rc<Self>) {
        let due = self.last.get().is_none_or(|t| t.elapsed().is_ok_and(|e| e >= DAY));
        if due {
            self.check();
        }
    }

    pub fn check(self: &Rc<Self>) {
        if !self.enabled.get() || self.checking.get() || glib::find_program_in_path("checkupdates").is_none() {
            return;
        }
        let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
        let Ok(process) = gio::Subprocess::newv(&["checkupdates".as_ref()], flags) else { return };
        self.checking.set(true);
        let this = self.clone();
        process.clone().communicate_utf8_async(None, gio::Cancellable::NONE, move |r| {
            this.checking.set(false);
            // Exit 0: updates listed. 2: none. Anything else (no network): try again later.
            let code = process.has_exited().then(|| process.exit_status());
            let count = match (code, r) {
                (Some(0), Ok((out, _))) => out.map_or(0, |o| o.lines().filter(|l| !l.trim().is_empty()).count()),
                (Some(2), _) => 0,
                _ => return,
            };
            this.last.set(Some(SystemTime::now()));
            this.publish(count);
        });
    }

    /// Runs the upgrade in a terminal, then looks again.
    pub fn install(self: &Rc<Self>) -> Result<(), String> {
        let script = "sudo pacman -Syu; printf '\\nPress Enter to close. '; read -r _";
        let process = suave::terminal::open(&glib::home_dir(), &["sh", "-c", script])?;
        let this = self.clone();
        process.wait_async(gio::Cancellable::NONE, move |_| this.check());
        Ok(())
    }
}
