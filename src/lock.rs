// SPDX-License-Identifier: GPL-3.0-or-later
//! The lock screen.
//!
//! It uses Wayland's session-lock protocol (ext-session-lock-v1): while locked, niri shows
//! only these windows, one per screen, and keeps everything hidden even if Suave crashes.
//! The password is checked with PAM in a worker thread. Nothing runs while unlocked except
//! a logind "delay sleep" lock, so the screen can lock before the computer sleeps.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_session_lock::Instance;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::config::{BackgroundMode, Config, LockConfig};
use crate::media::{Media, MediaCard};
use crate::{niri, pam, power};
use suave::color::Rgb;

/// Exists while the screen is locked. If Suave crashes, niri keeps the screen covered
/// (with no way to unlock); the restarted shell finds this file and locks again.
fn marker() -> std::path::PathBuf {
    glib::user_runtime_dir().join("suave-locked")
}

/// True if the last shell quit or crashed while the screen was locked.
pub fn was_locked() -> bool {
    marker().exists()
}

/// Never keep `suave lock` (and swayidle, or a sleep) waiting longer than this.
const WAIT_LIMIT: Duration = Duration::from_secs(4);

/// One screen's widgets.
struct Screen {
    entry: gtk::PasswordEntry,
    status: gtk::Label,
    caps: gtk::Label,
    layout: gtk::Label,
    time: gtk::Label,
    date: gtk::Label,
    picture: gtk::Picture,
    /// Music controls (kept alive with the screen).
    _media: Option<Rc<MediaCard>>,
}

/// Everything that exists only while locked.
struct Session {
    instance: Instance,
    screens: RefCell<Vec<Screen>>,
    background: RefCell<Option<gdk::Texture>>,
    checking: Cell<bool>,
    clock: RefCell<Option<glib::SourceId>>,
    /// Set once the compositor confirmed the lock.
    locked: Cell<bool>,
}

pub struct Lock {
    app: gtk::Application,
    session: RefCell<Option<Rc<Session>>>,
    /// Callers waiting for the screen to be locked: `suave lock` command lines (their
    /// process exits when the object is released) and the pending sleep.
    waiting: RefCell<Vec<gio::ApplicationCommandLine>>,
    sleep_delay: RefCell<Option<gio::UnixFDList>>,
    sleep_watch: RefCell<Option<gio::SignalSubscription>>,
    config: RefCell<(LockConfig, Config)>,
    /// The desktop background color, behind the picture.
    css: gtk::CssProvider,
    media: RefCell<Option<Rc<Media>>>,
}

impl Lock {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        Rc::new(Self {
            app: app.clone(),
            session: RefCell::default(),
            waiting: RefCell::default(),
            sleep_delay: RefCell::default(),
            sleep_watch: RefCell::default(),
            config: RefCell::new((LockConfig::default(), Config::default())),
            css: {
                let css = gtk::CssProvider::new();
                if let Some(display) = gdk::Display::default() {
                    gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
                }
                css
            },
            media: RefCell::default(),
        })
    }

    /// Music controls to show while locked (if turned on in the settings).
    pub fn set_media(&self, media: &Rc<Media>) {
        self.media.replace(Some(media.clone()));
    }

    /// Applies settings: locking before sleep needs logind's delay lock while unlocked.
    pub fn apply(self: &Rc<Self>, cfg: &Config) {
        self.config.replace((cfg.lock.clone(), cfg.clone()));
        let color = Rgb::from_hex(&cfg.background.color).unwrap_or(Rgb::new(0.1, 0.1, 0.13));
        self.css.load_from_string(&format!(".suave-lock-base {{ background: {}; }}", color.css(1.0)));
        if cfg.lock.on_sleep {
            if self.sleep_watch.borrow().is_none() {
                let weak = Rc::downgrade(self);
                let watch = power::on_prepare_for_sleep(move |sleeping| {
                    if let Some(lock) = weak.upgrade() {
                        lock.prepare_for_sleep(sleeping);
                    }
                });
                self.sleep_watch.replace(watch);
            }
            if self.sleep_delay.borrow().is_none() && !self.is_locked() {
                self.sleep_delay.replace(power::delay_sleep());
            }
        } else {
            self.sleep_watch.replace(None);
            self.sleep_delay.replace(None);
        }
    }

    pub fn is_locked(&self) -> bool {
        self.session.borrow().is_some()
    }

    pub fn locks_on_screen_off(&self) -> bool {
        self.config.borrow().0.on_screen_off
    }

    fn prepare_for_sleep(self: &Rc<Self>, sleeping: bool) {
        if sleeping {
            if self.session.borrow().as_ref().is_some_and(|s| s.locked.get()) {
                self.sleep_delay.replace(None);
            } else {
                // Sleep waits until the lock is confirmed (or WAIT_LIMIT passes).
                self.lock(None);
            }
        } else if self.config.borrow().0.on_sleep && self.sleep_delay.borrow().is_none() {
            self.sleep_delay.replace(power::delay_sleep());
        }
    }

    /// Releases everyone waiting for the lock: `suave lock` returns, sleep goes ahead.
    fn release_waiting(&self) {
        self.waiting.borrow_mut().clear();
        self.sleep_delay.replace(None);
    }

    /// Locks the screen. `waiter` (a `suave lock` command line) is released once locked.
    pub fn lock(self: &Rc<Self>, waiter: Option<gio::ApplicationCommandLine>) {
        if let Some(w) = waiter {
            self.waiting.borrow_mut().push(w);
        }
        if let Some(session) = self.session.borrow().as_ref() {
            if session.locked.get() {
                self.release_waiting();
            }
            return;
        }
        if !gtk4_session_lock::is_supported() {
            eprintln!("suave: this compositor can't lock the screen (no ext-session-lock-v1)");
            self.release_waiting();
            return;
        }
        let instance = Instance::new();
        let session = Rc::new(Session {
            instance: instance.clone(),
            screens: RefCell::default(),
            background: RefCell::default(),
            checking: Cell::new(false),
            clock: RefCell::default(),
            locked: Cell::new(false),
        });
        let weak = Rc::downgrade(self);
        let ws = Rc::downgrade(&session);
        instance.connect_monitor(move |instance, monitor| {
            if let (Some(lock), Some(session)) = (weak.upgrade(), ws.upgrade()) {
                lock.add_screen(&session, instance, monitor);
            }
        });
        let (weak, ws) = (Rc::downgrade(self), Rc::downgrade(&session));
        instance.connect_locked(move |_| {
            if let Some(s) = ws.upgrade() {
                s.locked.set(true);
            }
            if let Some(lock) = weak.upgrade() {
                lock.release_waiting();
            }
        });
        let weak = Rc::downgrade(self);
        instance.connect_failed(move |_| {
            eprintln!("suave: couldn't lock the screen (is another lock screen running?)");
            if let Some(lock) = weak.upgrade() {
                lock.finish();
            }
        });
        let weak = Rc::downgrade(self);
        instance.connect_unlocked(move |_| {
            if let Some(lock) = weak.upgrade() {
                lock.finish();
            }
        });
        self.session.replace(Some(session.clone()));
        if let Err(e) = std::fs::write(marker(), b"") {
            eprintln!("suave: couldn't write {}: {e}", marker().display());
        }
        // The picture loads in the background so locking is never held up by it.
        self.load_background(&session);
        if !instance.lock() {
            // `failed` already ran.
            return;
        }
        start_clock(&session);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(WAIT_LIMIT, move || {
            if let Some(lock) = weak.upgrade() {
                lock.release_waiting();
            }
        });
    }

    /// Ends the lock (unlocked or failed): drops every lock-only resource.
    fn finish(&self) {
        let _ = std::fs::remove_file(marker());
        if let Some(session) = self.session.take()
            && let Some(id) = session.clock.take()
        {
            id.remove();
        }
        self.release_waiting();
        // Ready for the next sleep.
        if self.config.borrow().0.on_sleep && self.sleep_delay.borrow().is_none() {
            self.sleep_delay.replace(power::delay_sleep());
        }
    }

    fn load_background(&self, session: &Rc<Session>) {
        let bg = self.config.borrow().1.background.clone();
        if bg.mode != BackgroundMode::Image || bg.image.is_empty() {
            return;
        }
        let ws = Rc::downgrade(session);
        let path = bg.image.clone();
        glib::spawn_future_local(async move {
            // GdkTexture loading is thread-safe; decoding a big photo can take a moment.
            let Ok(Ok(texture)) = gio::spawn_blocking(move || gdk::Texture::from_filename(&path)).await else { return };
            if let Some(session) = ws.upgrade() {
                for s in session.screens.borrow().iter() {
                    s.picture.set_paintable(Some(&texture));
                }
                session.background.replace(Some(texture));
            }
        });
    }

    fn add_screen(self: &Rc<Self>, session: &Rc<Session>, instance: &Instance, monitor: &gdk::Monitor) {
        let cfg = self.config.borrow().1.clone();
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.add_css_class("suave-lock");
        window.set_title(Some("Suave lock screen"));

        // Background: the desktop color, the picture over it, and a dimming layer.
        let overlay = gtk::Overlay::new();
        let base = gtk::Box::new(gtk::Orientation::Vertical, 0);
        base.add_css_class("suave-lock-base");
        overlay.set_child(Some(&base));
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Cover);
        picture.set_can_shrink(true);
        if let Some(t) = session.background.borrow().as_ref() {
            picture.set_paintable(Some(t));
        }
        overlay.add_overlay(&picture);
        let dim = gtk::Box::new(gtk::Orientation::Vertical, 0);
        dim.add_css_class("suave-lock-dim");
        overlay.add_overlay(&dim);

        // Clock, user and password.
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.set_halign(gtk::Align::Center);
        column.set_valign(gtk::Align::Center);
        let time = gtk::Label::new(None);
        time.add_css_class("suave-lock-time");
        let date = gtk::Label::new(None);
        date.add_css_class("suave-lock-date");
        column.append(&time);
        column.append(&date);

        let user = glib::real_name().to_string_lossy().into_owned();
        let user = if user.is_empty() || user == "Unknown" { glib::user_name().to_string_lossy().into_owned() } else { user };
        let initial = user.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        let avatar = gtk::Label::new(Some(&initial));
        avatar.add_css_class("suave-lock-avatar");
        avatar.set_halign(gtk::Align::Center);
        avatar.set_margin_top(48);
        column.append(&avatar);
        let name = gtk::Label::new(Some(&user));
        name.add_css_class("suave-lock-name");
        column.append(&name);

        let entry = gtk::PasswordEntry::new();
        entry.set_show_peek_icon(true);
        entry.set_property("placeholder-text", "Password");
        entry.add_css_class("suave-lock-entry");
        entry.set_halign(gtk::Align::Center);
        entry.update_property(&[gtk::accessible::Property::Label("Password")]);
        column.append(&entry);
        let status = gtk::Label::new(None);
        status.add_css_class("suave-lock-status");
        status.set_wrap(true);
        status.set_max_width_chars(40);
        status.set_justify(gtk::Justification::Center);
        column.append(&status);
        let caps = gtk::Label::new(Some("Caps Lock is on"));
        caps.add_css_class("suave-lock-hint");
        column.append(&caps);
        let layout = gtk::Label::new(None);
        layout.add_css_class("suave-lock-hint");
        column.append(&layout);
        overlay.add_overlay(&column);

        // Music controls at the bottom; they hide themselves while nothing plays.
        let media = cfg.lock.show_media.then(|| self.media.borrow().clone()).flatten().map(|m| {
            let card = MediaCard::new(&m, true);
            card.root.set_halign(gtk::Align::Center);
            card.root.set_valign(gtk::Align::End);
            card.root.set_margin_bottom(40);
            overlay.add_overlay(&card.root);
            card
        });
        window.set_child(Some(&overlay));

        let screen = Screen { entry: entry.clone(), status, caps, layout, time, date, picture, _media: media };
        update_clock(&screen, &cfg.dock.clock_format);
        update_caps(&screen);
        update_layout(&screen);

        // Enter checks the password; Esc clears it.
        let (weak, ws) = (Rc::downgrade(self), Rc::downgrade(session));
        entry.connect_activate(move |entry| {
            if let (Some(lock), Some(session)) = (weak.upgrade(), ws.upgrade()) {
                lock.check(&session, entry);
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (e, ws) = (entry.clone(), Rc::downgrade(session));
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                e.set_text("");
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        keys.connect_key_released(move |_, key, _, _| {
            // Modifier keys may have switched the layout or Caps Lock.
            if is_modifier(key)
                && let Some(session) = ws.upgrade()
            {
                for s in session.screens.borrow().iter() {
                    update_caps(s);
                    update_layout(s);
                }
            }
        });
        window.add_controller(keys);
        if let Some(keyboard) = gdk::Display::default().and_then(|d| d.default_seat()).and_then(|s| s.keyboard()) {
            let ws = Rc::downgrade(session);
            keyboard.connect_caps_lock_state_notify(move |_| {
                if let Some(session) = ws.upgrade() {
                    session.screens.borrow().iter().for_each(update_caps);
                }
            });
        }

        instance.assign_window_to_monitor(&window, monitor);
        window.present();
        entry.grab_focus();
        if session.checking.get() {
            entry.set_sensitive(false);
        }
        session.screens.borrow_mut().push(screen);
        // Forget the screen's widgets when its monitor goes away.
        let ws = Rc::downgrade(session);
        window.connect_destroy(move |_| {
            if let Some(session) = ws.upgrade() {
                session.screens.borrow_mut().retain(|s| s.entry != entry);
            }
        });
    }

    fn check(self: &Rc<Self>, session: &Rc<Session>, entry: &gtk::PasswordEntry) {
        if session.checking.get() {
            return;
        }
        let mut password = entry.text().to_string();
        if password.is_empty() {
            pam::wipe_string(&mut password);
            return;
        }
        session.checking.set(true);
        for s in session.screens.borrow().iter() {
            s.entry.set_sensitive(false);
            s.status.remove_css_class("suave-lock-error");
            s.status.set_text("Checking…");
        }
        let user = glib::user_name().to_string_lossy().into_owned();
        let ws: Weak<Session> = Rc::downgrade(session);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || pam::authenticate(&user, password))
                .await
                .unwrap_or_else(|_| Err("Couldn't check the password".into()));
            let Some(session) = ws.upgrade() else { return };
            session.checking.set(false);
            match result {
                Ok(()) => session.instance.unlock(),
                Err(msg) => {
                    for s in session.screens.borrow().iter() {
                        s.entry.set_text("");
                        s.entry.set_sensitive(true);
                        s.status.add_css_class("suave-lock-error");
                        s.status.set_text(&msg);
                    }
                    if let Some(s) = session.screens.borrow().iter().find(|s| s.entry.root().and_downcast::<gtk::Window>().is_some_and(|w| w.is_active())) {
                        s.entry.grab_focus();
                    } else if let Some(s) = session.screens.borrow().first() {
                        s.entry.grab_focus();
                    }
                }
            }
        });
    }
}

fn is_modifier(key: gdk::Key) -> bool {
    matches!(
        key,
        gdk::Key::Shift_L
            | gdk::Key::Shift_R
            | gdk::Key::Control_L
            | gdk::Key::Control_R
            | gdk::Key::Alt_L
            | gdk::Key::Alt_R
            | gdk::Key::Super_L
            | gdk::Key::Super_R
            | gdk::Key::Caps_Lock
            | gdk::Key::ISO_Next_Group
            | gdk::Key::ISO_Prev_Group
    )
}

/// Updates the clock every minute, on the minute.
fn start_clock(session: &Rc<Session>) {
    let ws = Rc::downgrade(session);
    let secs = glib::DateTime::now_local().map(|n| 60 - n.second().clamp(0, 59)).unwrap_or(60);
    let id = glib::timeout_add_local_once(Duration::from_secs(secs as u64), move || {
        if let Some(session) = ws.upgrade() {
            session.clock.take();
            let fmt = Config::load().0.dock.clock_format;
            session.screens.borrow().iter().for_each(|s| update_clock(s, &fmt));
            start_clock(&session);
        }
    });
    session.clock.replace(Some(id));
}

fn update_clock(s: &Screen, fmt: &str) {
    let Ok(now) = glib::DateTime::now_local() else { return };
    let fmt = if fmt.trim().is_empty() { "%H:%M" } else { fmt };
    if let Ok(t) = now.format(fmt) {
        s.time.set_text(t.trim());
    }
    if let Ok(d) = now.format("%A, %B %e") {
        s.date.set_text(&d.replace("  ", " "));
    }
}

fn update_caps(s: &Screen) {
    let on = gdk::Display::default()
        .and_then(|d| d.default_seat())
        .and_then(|seat| seat.keyboard())
        .is_some_and(|k| k.is_caps_locked());
    s.caps.set_visible(on);
}

/// Shows the keyboard layout when there's more than one, since it changes what a password types.
fn update_layout(s: &Screen) {
    let layouts = niri::request_ok(&json!("KeyboardLayouts")).ok();
    let layouts = layouts.as_ref().and_then(|v| v.get("KeyboardLayouts"));
    let names: Vec<&str> = layouts
        .and_then(|l| l.get("names"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let current = layouts.and_then(|l| l.get("current_idx")).and_then(Value::as_u64).unwrap_or(0) as usize;
    match names.get(current) {
        Some(name) if names.len() > 1 => {
            s.layout.set_text(&format!("Keyboard: {name}"));
            s.layout.set_visible(true);
        }
        _ => s.layout.set_visible(false),
    }
}
