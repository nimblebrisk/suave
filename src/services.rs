// SPDX-License-Identifier: GPL-3.0-or-later
//! Small helper programs the shell runs on the user's behalf: swaybg (desktop background),
//! wlsunset (night light), swayidle (screen off / suspend when idle) and wl-paste
//! (clipboard history).
//!
//! Each runs only while its feature is in use, is restarted when its settings change, and
//! gets SIGTERM if the shell dies, so no strays are left behind.

use gtk::gio;
use gtk::glib;
use std::cell::RefCell;
use std::ffi::OsStr;

use crate::config::{BackgroundConfig, BackgroundMode, ClipboardConfig, Config, IdleConfig, NightLightConfig, NightLightSchedule};

/// One managed helper process.
struct Helper {
    name: &'static str,
    argv: Vec<String>,
    process: Option<gio::Subprocess>,
}

impl Helper {
    const fn new(name: &'static str) -> Self {
        Self { name, argv: Vec::new(), process: None }
    }

    /// Runs `argv`, or stops the helper when it's empty. No-op if nothing changed.
    fn set(&mut self, argv: Vec<String>) {
        let running = self.process.as_ref().is_some_and(|p| p.identifier().is_some());
        if argv == self.argv && (running || argv.is_empty()) {
            return;
        }
        self.stop();
        self.argv = argv;
        if self.argv.is_empty() {
            return;
        }
        if glib::find_program_in_path(&self.argv[0]).is_none() {
            eprintln!("suave: {} isn't installed; {} is unavailable", self.argv[0], self.name);
            return;
        }
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
        // Runs in the child between fork and exec: ask the kernel to SIGTERM it when the
        // shell exits, even if the shell crashes.
        launcher.set_child_setup(|| unsafe {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
        });
        let argv: Vec<&OsStr> = self.argv.iter().map(OsStr::new).collect();
        match launcher.spawn(&argv) {
            Ok(p) => self.process = Some(p),
            Err(e) => eprintln!("suave: couldn't start {}: {e}", self.argv[0]),
        }
    }

    fn stop(&mut self) {
        if let Some(p) = self.process.take() {
            p.send_signal(libc::SIGTERM);
        }
    }
}

pub struct Services {
    background: RefCell<Helper>,
    night_light: RefCell<Helper>,
    idle: RefCell<Helper>,
    /// "Keep Awake": no screen-off or suspend until switched back.
    awake: std::cell::Cell<bool>,
    /// Two watchers, as wl-paste watches one kind of data at a time.
    clipboard_text: RefCell<Helper>,
    clipboard_images: RefCell<Helper>,
}

impl Services {
    pub fn new() -> Self {
        Self {
            background: RefCell::new(Helper::new("the desktop background")),
            night_light: RefCell::new(Helper::new("night light")),
            idle: RefCell::new(Helper::new("screen timeout")),
            awake: Default::default(),
            clipboard_text: RefCell::new(Helper::new("clipboard history")),
            clipboard_images: RefCell::new(Helper::new("clipboard history")),
        }
    }

    pub fn apply(&self, cfg: &Config) {
        self.background.borrow_mut().set(background_argv(&cfg.background));
        self.night_light.borrow_mut().set(night_light_argv(&cfg.night_light));
        let suave = crate::niri_config::suave_command();
        let idle = if self.awake.get() { IdleConfig { screen_off_minutes: 0, suspend_minutes: 0 } } else { cfg.idle.clone() };
        self.idle.borrow_mut().set(idle_argv(&idle, cfg.lock.on_screen_off, &suave));
        let store = suave::sibling_program("suave-clipboard").to_string_lossy().into_owned();
        self.clipboard_text.borrow_mut().set(clipboard_argv(&cfg.clipboard, "text", &store));
        self.clipboard_images.borrow_mut().set(clipboard_argv(&cfg.clipboard, "image", &store));
        if !cfg.clipboard.enabled {
            // Turned off: forget what was remembered.
            suave::clipboard::clear(&suave::clipboard::history_dir());
        }
    }

    pub fn awake(&self) -> bool {
        self.awake.get()
    }

    /// Takes effect at the next `apply`.
    pub fn set_awake(&self, on: bool) {
        self.awake.set(on);
    }

    pub fn stop_all(&self) {
        self.background.borrow_mut().stop();
        self.night_light.borrow_mut().stop();
        self.idle.borrow_mut().stop();
        self.clipboard_text.borrow_mut().stop();
        self.clipboard_images.borrow_mut().stop();
    }
}

fn background_argv(bg: &BackgroundConfig) -> Vec<String> {
    let color = suave::color::Rgb::from_hex(&bg.color).map(|c| c.to_hex()).unwrap_or_else(|| "#2b2d3a".into());
    let mut argv = vec!["swaybg".to_string(), "-c".into(), color];
    if bg.mode == BackgroundMode::Image && !bg.image.is_empty() && std::path::Path::new(&bg.image).is_file() {
        argv.extend(["-i".into(), bg.image.clone(), "-m".into(), bg.fit.swaybg_mode().into()]);
    }
    argv
}

fn night_light_argv(nl: &NightLightConfig) -> Vec<String> {
    if !nl.enabled {
        return Vec::new();
    }
    let low = nl.temperature.clamp(1500, 6400);
    let mut argv = vec!["wlsunset".to_string(), "-t".into(), low.to_string()];
    match nl.schedule {
        // wlsunset needs day > night; a 1 K difference is invisible, so it's warm all day.
        NightLightSchedule::Always => argv.extend(["-T".into(), (low + 1).to_string(), "-S".into(), "00:00".into(), "-s".into(), "00:01".into()]),
        NightLightSchedule::Custom => {
            let (start, end) = (valid_time(&nl.start, "20:00"), valid_time(&nl.end, "07:00"));
            // -S: sunrise (night light ends), -s: sunset (it starts). Fade over 30 minutes.
            argv.extend(["-T".into(), "6500".into(), "-S".into(), end, "-s".into(), start, "-d".into(), "1800".into()]);
        }
    }
    argv
}

/// `wl-paste --type text --watch suave-clipboard store 50`: runs the store program on
/// every copy of that kind.
fn clipboard_argv(cfg: &ClipboardConfig, kind: &str, store: &str) -> Vec<String> {
    if !cfg.enabled {
        return Vec::new();
    }
    let max = cfg.max_items.clamp(5, 500).to_string();
    ["wl-paste", "--type", kind, "--watch", store, "store", &max].map(String::from).to_vec()
}

/// Normalizes "7:5" to "07:05"; falls back to `default` if it isn't a time.
pub fn valid_time(text: &str, default: &str) -> String {
    let parsed = text.trim().split_once(':').and_then(|(h, m)| {
        let (h, m) = (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?);
        (h < 24 && m < 60).then(|| format!("{h:02}:{m:02}"))
    });
    parsed.unwrap_or_else(|| default.to_string())
}

/// Quotes `text` for sh (swayidle runs its commands through `sh -c`).
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn idle_argv(idle: &IdleConfig, lock_on_screen_off: bool, suave: &str) -> Vec<String> {
    let mut argv = vec!["swayidle".to_string(), "-w".into()];
    let niri = |action: &str| format!("niri msg action {action}");
    // `suave lock` returns once the screen is locked, so it's locked before it goes dark.
    let lock = format!("{} lock", sh_quote(suave));
    if idle.screen_off_minutes > 0 {
        let off = if lock_on_screen_off { format!("{lock}; {}", niri("power-off-monitors")) } else { niri("power-off-monitors") };
        argv.extend([
            "timeout".into(),
            (idle.screen_off_minutes * 60).to_string(),
            off,
            "resume".into(),
            niri("power-on-monitors"),
        ]);
    }
    if idle.suspend_minutes > 0 {
        argv.extend(["timeout".into(), (idle.suspend_minutes * 60).to_string(), "systemctl suspend".into()]);
    }
    if argv.len() == 2 {
        return Vec::new();
    }
    // Screens back on after waking up; `loginctl lock-session` locks.
    argv.extend(["after-resume".into(), niri("power-on-monitors"), "lock".into(), lock]);
    argv
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(valid_time("7:5", "x"), "07:05");
        assert_eq!(valid_time("24:00", "20:00"), "20:00");
        assert_eq!(valid_time("abc", "20:00"), "20:00");
    }

    #[test]
    fn idle_commands() {
        assert!(idle_argv(&IdleConfig { screen_off_minutes: 0, suspend_minutes: 0 }, true, "suave").is_empty());
        let argv = idle_argv(&IdleConfig { screen_off_minutes: 5, suspend_minutes: 30 }, true, "/opt/my apps/suave");
        assert_eq!(argv[2..4], ["timeout".to_string(), "300".into()]);
        assert_eq!(argv[4], "'/opt/my apps/suave' lock; niri msg action power-off-monitors");
        assert!(argv.contains(&"1800".to_string()));
        let argv = idle_argv(&IdleConfig { screen_off_minutes: 5, suspend_minutes: 0 }, false, "suave");
        assert_eq!(argv[4], "niri msg action power-off-monitors");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn night_light_always_on() {
        let argv = night_light_argv(&NightLightConfig { enabled: true, schedule: NightLightSchedule::Always, temperature: 4000, ..Default::default() });
        assert_eq!(argv[..5], ["wlsunset", "-t", "4000", "-T", "4001"].map(String::from));
        assert!(night_light_argv(&NightLightConfig::default()).is_empty());
    }
}
