// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared state and the glue between the dock, launcher, control center and helpers.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use crate::apps::Apps;
use crate::brightness::Backlight;
use crate::clipboard_panel::ClipboardPanel;
use crate::config::Config;
use crate::control_center::ControlCenter;
use crate::dock::Dock;
use crate::emoji_panel::EmojiPanel;
use crate::launcher::Launcher;
use crate::lid::Lid;
use crate::lock::Lock;
use crate::media::Media;
use crate::notifications::{Notifications, Post};
use crate::osd::Osd;
use crate::power_menu::PowerMenu;
use crate::services::Services;
use crate::status::Status;
use crate::tray::Tray;
use crate::theme::Theme;
use crate::{audio, niri, niri_config};

pub struct Shell {
    pub app: gtk::Application,
    pub config: RefCell<Config>,
    pub apps: RefCell<Apps>,
    pub windows: RefCell<Vec<niri::Window>>,
    /// All of niri's workspaces, sorted by screen and position.
    pub workspaces: RefCell<Vec<niri::Workspace>>,
    theme: Theme,
    /// One per screen the dock is shown on.
    docks: RefCell<Vec<Rc<Dock>>>,
    monitors_changed: std::cell::Cell<bool>,
    launcher: OnceCell<Rc<Launcher>>,
    control_center: OnceCell<Rc<ControlCenter>>,
    notifications: OnceCell<Rc<Notifications>>,
    services: Services,
    lid: Lid,
    lock: Rc<Lock>,
    osd: Rc<Osd>,
    status: Rc<Status>,
    tray: Rc<Tray>,
    power_menu: OnceCell<Rc<PowerMenu>>,
    clipboard: OnceCell<Rc<ClipboardPanel>>,
    emoji: OnceCell<Rc<EmojiPanel>>,
    media: Rc<Media>,
    updates: Rc<crate::updates::Updates>,
    _wifi_repair: Option<gio::SignalSubscription>,
    drives: OnceCell<Vec<gio::SignalSubscription>>,
    activity: Rc<crate::activity::Activity>,
    agenda: OnceCell<Rc<crate::agenda::Agenda>>,
    /// The "battery low" notification and how bad it was (1 low, 2 critical).
    battery_warning: std::cell::Cell<(u32, u8)>,
    app_monitor: gio::AppInfoMonitor,
    config_monitor: RefCell<Option<gio::FileMonitor>>,
}

pub const USAGE: &str = "\
Usage: suave [COMMAND]

Commands:
  (none)                start the shell (dock, notifications, background, ...)
  launcher              toggle the app launcher
  control-center        toggle the control center
  settings [PAGE]       open Suave Settings (display, input, sound, power, network,
                        advanced)
  volume up|down|mute   change the volume and show it on screen
  mic mute              mute or unmute the microphone
  media play-pause|next|previous|stop
                        control the music or video that's playing
  screenshot area|screen|window
                        take a screenshot (saved and copied to the clipboard)
  clipboard             show the clipboard history
  record [area|screen]  start recording the screen, or stop
  record stop           stop recording
  emoji                 pick an emoji
  brightness up|down    change the screen brightness and show it on screen
  lid close|open        run the configured lid action (niri runs these)
  lock                  lock the screen (returns once it's locked)
  power-menu            show the power menu (lock, suspend, log out, restart, shut down)
  suspend               put the computer to sleep
  quit                  stop the running shell
  --version             print the version
";

/// Changes the volume by `step_percent` ("up"/"down") or toggles mute. Returns the new state.
pub fn change_volume(how: &str, step_percent: u32) -> Option<audio::Volume> {
    let mut v = audio::get()?;
    let step = step_percent.clamp(1, 25) as f64 / 100.0;
    if how == "mute" {
        v.muted = !v.muted;
        audio::set_muted(v.muted);
        return Some(v);
    }
    let delta = if how == "up" { step } else { -step };
    // Snap to the step grid so repeated presses land on round numbers.
    v.level = (((v.level + delta) / step).round() * step).clamp(0.0, 1.0);
    if v.muted && how == "up" {
        v.muted = false;
        audio::set_muted(false);
    }
    audio::set_level(v.level);
    Some(v)
}

/// Changes the screen brightness by `step_percent`. Returns the new level (0.0 – 1.0).
/// `wait`: finish the change before returning (when the program exits right after).
pub fn change_brightness(up: bool, step_percent: u32, wait: bool) -> Option<f64> {
    let backlight = Backlight::find()?;
    let step = step_percent.clamp(1, 25) as f64 / 100.0;
    let delta = if up { step } else { -step };
    let level = (((backlight.get() + delta) / step).round() * step).clamp(crate::brightness::MIN_FRACTION, 1.0);
    if wait {
        backlight.set_blocking(level);
    } else {
        backlight.set(level);
    }
    Some(level)
}

/// "/home/me/Pictures" as "~/Pictures".
fn home_relative(path: &std::path::Path) -> String {
    match path.strip_prefix(glib::home_dir()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

impl Shell {
    pub fn new(app: &gtk::Application, config: Config, config_existed: bool) -> Rc<Self> {
        if !config_existed {
            config.save();
        }
        let theme = Theme::new();
        theme.apply(&config.colors);

        let shell = Rc::new(Self {
            app: app.clone(),
            _wifi_repair: crate::wifi_repair::WifiRepair::start(|| !Config::load().0.skip_wifi_repair),
            config: RefCell::new(config.clone()),
            apps: RefCell::new(Apps::load()),
            windows: RefCell::default(),
            workspaces: RefCell::default(),
            theme,
            docks: RefCell::default(),
            monitors_changed: std::cell::Cell::new(false),
            launcher: OnceCell::new(),
            control_center: OnceCell::new(),
            notifications: OnceCell::new(),
            services: Services::new(),
            lid: Lid::default(),
            lock: Lock::new(app),
            osd: Osd::new(app),
            status: Status::new(),
            tray: Tray::new(),
            power_menu: OnceCell::new(),
            clipboard: OnceCell::new(),
            emoji: OnceCell::new(),
            drives: OnceCell::new(),
            activity: crate::activity::Activity::new(),
            agenda: OnceCell::new(),
            media: Media::new(),
            updates: crate::updates::Updates::new(),
            battery_warning: std::cell::Cell::new((0, 0)),
            app_monitor: gio::AppInfoMonitor::get(),
            config_monitor: RefCell::default(),
        });
        // Stay alive even while no window is mapped.
        std::mem::forget(app.hold());

        let _ = shell.notifications.set(Notifications::new(&shell));
        crate::file_manager::start();
        crate::polkit::start(app);
        crate::agents::start(app);
        let _ = shell.drives.set(crate::removable::start(&shell));
        let _ = shell.control_center.set(ControlCenter::new(&shell));
        shell.build_docks();
        shell.watch_monitors();
        let _ = shell.launcher.set(Launcher::new(&shell));

        shell.services.apply(&config);
        shell.updates.set_enabled(!config.skip_update_check);
        let weak = Rc::downgrade(&shell);
        let announced = std::cell::Cell::new(false);
        shell.updates.connect_changed(move |count| {
            // Say it once per batch of updates, not after every check.
            if count == 0 {
                announced.set(false);
            } else if !announced.replace(true)
                && let Some(shell) = weak.upgrade()
            {
                let summary = if count == 1 { "1 update available".into() } else { format!("{count} updates available") };
                shell.notifications().post(Post {
                    summary,
                    body: "Open the control center to install.".into(),
                    icon: "software-update-available-symbolic".into(),
                    ..Default::default()
                });
            }
        });
        shell.lid.apply(&config.lid);
        shell.lock.set_media(&shell.media);
        shell.lock.apply(&config);
        if crate::lock::was_locked() {
            // The previous shell stopped while locked: put the lock screen back.
            shell.lock_screen(None);
        }
        // Full CPU speed chosen in Suave Settings: the kernel forgets it at every boot.
        if config.power.cpu_performance && !crate::power::cpu_performance_active() && crate::power::cpu_performance_available().is_ok() {
            crate::power::set_cpu_performance(true, |r| {
                if let Err(e) = r {
                    eprintln!("suave: couldn't switch to Performance mode: {e}");
                }
            });
        }
        if let Some(limit) = config.power.charge_limit
            && crate::power::charge_limit().is_some_and(|now| now != limit)
        {
            crate::power::set_charge_limit(limit, |r| {
                if let Err(e) = r {
                    eprintln!("suave: couldn't limit battery charging: {e}");
                }
            });
        }
        // Keep suave.kdl current (e.g. the path to `suave` after moving the install).
        if niri_config::status() == niri_config::Status::Connected
            && let Err(e) = niri_config::write(&config)
        {
            eprintln!("suave: {e}");
        }
        shell.watch_config();
        shell.watch_activity();
        shell.agenda().start(&config);
        if !config_existed {
            // First run: offer the welcome once the desktop is up.
            let weak = Rc::downgrade(&shell);
            glib::timeout_add_seconds_local_once(2, move || {
                if let Some(shell) = weak.upgrade() {
                    shell.open_settings(Some("welcome"));
                }
            });
        }

        let weak = Rc::downgrade(&shell);
        shell.status.connect_changed(move |snap| match weak.upgrade() {
            Some(shell) => {
                shell.warn_about_battery(snap.battery.as_ref());
                true
            }
            None => false,
        });

        // Windows, workspaces and screenshots, from niri.
        let rx = niri::spawn_event_stream();
        let weak = Rc::downgrade(&shell);
        glib::spawn_future_local(async move {
            while let Ok(event) = rx.recv().await {
                let Some(shell) = weak.upgrade() else { break };
                match event {
                    niri::Event::Windows(windows) => {
                        *shell.windows.borrow_mut() = windows;
                        shell.each_dock(|d| d.refresh());
                    }
                    niri::Event::Workspaces(workspaces) => {
                        *shell.workspaces.borrow_mut() = workspaces;
                        shell.each_dock(|d| d.set_workspaces(&shell.workspaces.borrow()));
                    }
                    niri::Event::Screenshot(path) => shell.screenshot_taken(path),
                    niri::Event::Sharing(on) => shell.activity.set_sharing(on),
                }
            }
        });

        // Apps installed or removed.
        let weak = Rc::downgrade(&shell);
        shell.app_monitor.connect_changed(move |_| {
            let Some(shell) = weak.upgrade() else { return };
            *shell.apps.borrow_mut() = Apps::load();
            shell.launcher().mark_dirty();
            shell.each_dock(|d| {
                d.invalidate();
                d.refresh();
            });
        });

        let weak = Rc::downgrade(&shell);
        app.connect_shutdown(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.activity.stop_recording();
                shell.services.stop_all();
            }
        });

        shell
    }

    /// Reloads config.toml whenever it changes (Suave Settings writes it).
    fn watch_config(self: &Rc<Self>) {
        let path = Config::path();
        let Some(dir) = path.parent() else { return };
        let _ = std::fs::create_dir_all(dir);
        let monitor = match gio::File::for_path(dir).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            Ok(m) => m,
            Err(e) => return eprintln!("suave: can't watch {}: {e}", dir.display()),
        };
        let weak = Rc::downgrade(self);
        let pending = Rc::new(std::cell::Cell::new(false));
        monitor.connect_changed(move |_, file, other, _| {
            let is_config = |f: Option<&gio::File>| f.and_then(|f| f.basename()).is_some_and(|n| n.as_os_str() == "config.toml");
            if !is_config(Some(file)) && !is_config(other) {
                return;
            }
            // Coalesce the burst of events a single save produces.
            if pending.replace(true) {
                return;
            }
            let weak = weak.clone();
            let pending = pending.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                pending.set(false);
                if let Some(shell) = weak.upgrade() {
                    let (cfg, existed) = Config::load();
                    if existed {
                        shell.apply_config(cfg);
                    }
                }
            });
        });
        self.config_monitor.replace(Some(monitor));
    }

    /// Applies a new configuration live, touching only what changed.
    fn apply_config(self: &Rc<Self>, new: Config) {
        let old = self.config.replace(new.clone());
        if old == new {
            return;
        }
        if old.colors != new.colors {
            self.theme.apply(&new.colors);
        }
        if old.dock != new.dock {
            self.build_docks();
        } else if old.pinned != new.pinned {
            self.each_dock(|d| d.refresh());
        }
        if old.notifications.do_not_disturb != new.notifications.do_not_disturb {
            self.control_center().sync_dnd();
        }
        self.services.apply(&new);
        if old.calendar != new.calendar {
            self.agenda().reload();
        }
        self.updates.set_enabled(!new.skip_update_check);
        self.lid.apply(&new.lid);
        self.lock.apply(&new);
    }

    pub fn agenda(self: &Rc<Self>) -> &Rc<crate::agenda::Agenda> {
        self.agenda.get_or_init(|| crate::agenda::Agenda::new(self))
    }

    pub fn activity(&self) -> &Rc<crate::activity::Activity> {
        &self.activity
    }

    /// Says where recordings end up.
    fn watch_activity(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.activity.connect_recorded(move |result| {
            let Some(shell) = weak.upgrade() else { return };
            let post = match result {
                crate::activity::Recorded::Saved(file) => Post {
                    summary: "Recording saved".into(),
                    body: format!("In {}", file.parent().map(home_relative).unwrap_or_default()),
                    icon: "media-record-symbolic".into(),
                    actions: vec![("default".into(), "Open".into()), ("open".into(), "Open".into()), ("folder".into(), "Show in Folder".into())],
                    on_action: Some(Rc::new(move |key: &str| {
                        if key == "folder" {
                            crate::file_manager::show_items(&[&file]);
                        } else {
                            let uri = gio::File::for_path(&file).uri();
                            if let Err(e) = gio::AppInfo::launch_default_for_uri(&uri, gio::AppLaunchContext::NONE) {
                                eprintln!("suave: couldn't open {uri}: {e}");
                            }
                        }
                    })),
                    ..Default::default()
                },
                crate::activity::Recorded::Failed(message) => {
                    Post { summary: "Screen recording".into(), body: message, icon: "dialog-warning-symbolic".into(), ..Default::default() }
                }
            };
            shell.notifications().post(post);
        });
    }

    /// Whether popups should hold back: something is full screen, shared or recorded.
    pub fn busy(&self) -> bool {
        let activity = self.activity.get();
        if activity.sharing || activity.recording.is_some() {
            return true;
        }
        let windows = self.windows.borrow();
        let Some(window) = windows.iter().find(|w| w.is_focused) else { return false };
        let Some(display) = gtk::gdk::Display::default() else { return false };
        let monitors = display.monitors();
        (0..monitors.n_items()).filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>()).any(|m| {
            let size = m.geometry();
            window.size.0 >= size.width() && window.size.1 >= size.height()
        })
    }

    pub fn updates(&self) -> &Rc<crate::updates::Updates> {
        &self.updates
    }

    pub fn awake(&self) -> bool {
        self.services.awake()
    }

    /// Keeps the screen on and the computer awake until switched back or logged out.
    pub fn set_awake(&self, on: bool) {
        self.services.set_awake(on);
        self.services.apply(&self.config.borrow());
    }

    /// Locks the screen; `waiter` (a `suave lock` command line) is released once locked.
    pub fn lock_screen(&self, waiter: Option<gio::ApplicationCommandLine>) {
        self.hide_panels();
        self.lock.lock(waiter);
    }

    /// Changes the config file and applies the result.
    pub fn update_config(self: &Rc<Self>, change: impl FnOnce(&mut Config)) {
        let cfg = Config::update(change);
        self.apply_config(cfg);
    }

    /// Runs `f` on every dock.
    pub fn each_dock(&self, f: impl Fn(&Rc<Dock>)) {
        // A copy, so `f` may look at the docks itself.
        let docks = self.docks.borrow().clone();
        docks.iter().for_each(f);
    }

    /// (Re)creates a dock for every screen, or one for the chosen screen.
    fn build_docks(self: &Rc<Self>) {
        for dock in self.docks.take() {
            dock.destroy();
        }
        self.tray.detach_all();
        let Some(display) = gtk::gdk::Display::default() else { return };
        let list = display.monitors();
        let monitors: Vec<gtk::gdk::Monitor> = (0..list.n_items()).filter_map(|i| list.item(i).and_downcast()).collect();
        let wanted = self.config.borrow().dock.screen.clone();
        let chosen: Vec<&gtk::gdk::Monitor> = if wanted.is_empty() {
            monitors.iter().collect()
        } else {
            // The chosen screen may be unplugged: fall back to the first one.
            let chosen = monitors.iter().find(|m| m.connector().is_some_and(|c| c == wanted));
            chosen.or_else(|| monitors.first()).into_iter().collect()
        };
        let docks: Vec<Rc<Dock>> = chosen.into_iter().map(|m| Dock::new(self, Some(m))).collect();
        self.docks.replace(docks);
        if let Some(notifications) = self.notifications.get() {
            notifications.sync_badge();
        }
    }

    /// Screens plugged in or unplugged get or lose their dock.
    fn watch_monitors(self: &Rc<Self>) {
        let Some(display) = gtk::gdk::Display::default() else { return };
        let weak = Rc::downgrade(self);
        display.monitors().connect_items_changed(move |_, _, _, _| {
            let Some(shell) = weak.upgrade() else { return };
            // Several changes arrive together; rebuild once.
            if shell.monitors_changed.replace(true) {
                return;
            }
            let weak = weak.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
                if let Some(shell) = weak.upgrade() {
                    shell.monitors_changed.set(false);
                    shell.build_docks();
                }
            });
        });
    }
    pub fn launcher(&self) -> &Rc<Launcher> {
        self.launcher.get().expect("launcher initialized")
    }
    pub fn control_center(&self) -> &Rc<ControlCenter> {
        self.control_center.get().expect("control center initialized")
    }
    pub fn control_center_opt(&self) -> Option<&Rc<ControlCenter>> {
        self.control_center.get()
    }
    pub fn notifications(&self) -> &Rc<Notifications> {
        self.notifications.get().expect("notifications initialized")
    }

    /// Runs a command-line command. Returns an error message for unknown commands.
    pub fn handle_command(self: &Rc<Self>, args: &[&str]) -> Result<(), String> {
        let usage = || format!("unknown command '{}'\n\n{USAGE}", args.join(" "));
        match args {
            [] | ["start"] => {}
            ["launcher"] => self.toggle_launcher(),
            ["control-center"] => self.toggle_control_center(),
            ["settings"] => self.open_settings(None),
            ["settings", page] => self.open_settings(Some(page)),
            ["volume", dir @ ("up" | "down" | "mute")] => self.change_volume(dir),
            ["mic", "mute"] => self.toggle_mic(),
            ["media", "play-pause"] => self.media.play_pause(),
            ["media", "next"] => self.media.next(),
            ["media", "previous"] => self.media.previous(),
            ["media", "stop"] => self.media.stop(),
            ["screenshot", kind] => {
                let kind = match *kind {
                    "area" => niri::Screenshot::Area,
                    "screen" => niri::Screenshot::Screen,
                    "window" => niri::Screenshot::Window,
                    _ => return Err(usage()),
                };
                self.hide_panels();
                niri::screenshot(kind);
            }
            ["clipboard"] => self.toggle_clipboard(),
            ["record"] | ["record", "screen"] => {
                self.hide_panels();
                self.activity.record(false);
            }
            ["record", "area"] => {
                self.hide_panels();
                self.activity.record(true);
            }
            ["record", "stop"] => {
                self.activity.stop_recording();
            }
            ["emoji"] => self.toggle_emoji(),
            ["brightness", dir @ ("up" | "down")] => self.change_brightness(*dir == "up"),
            ["lock"] => self.lock_screen(None),
            ["power-menu"] => self.show_power_menu(),
            ["suspend"] => crate::power::suspend(),
            ["lid", "close"] => {
                // Lock first, so the screen shows the lock screen when it comes back on.
                if self.lid.closing_turns_screen_off() && self.lock.locks_on_screen_off() {
                    self.lock_screen(None);
                }
                self.lid.closed();
            }
            ["lid", "open"] => self.lid.opened(),
            ["quit"] => self.app.quit(),
            _ => return Err(usage()),
        }
        Ok(())
    }

    pub fn hide_panels(&self) {
        self.launcher().hide();
        self.control_center().hide();
        if let Some(menu) = self.power_menu.get() {
            menu.hide();
        }
        if let Some(panel) = self.clipboard.get() {
            panel.hide();
        }
        if let Some(panel) = self.emoji.get() {
            panel.hide();
        }
        self.each_dock(|d| d.close_popover());
    }

    pub fn media(&self) -> &Rc<Media> {
        &self.media
    }

    /// Shows the clipboard history, or hides it if it's open.
    pub fn toggle_clipboard(self: &Rc<Self>) {
        if self.lock.is_locked() {
            return;
        }
        let open = self.clipboard.get().is_some_and(|p| p.is_visible());
        self.hide_panels();
        if !open {
            self.clipboard.get_or_init(|| ClipboardPanel::new(self)).show();
        }
    }

    /// Shows the emoji picker, or hides it if it's open.
    pub fn toggle_emoji(self: &Rc<Self>) {
        if self.lock.is_locked() {
            return;
        }
        let open = self.emoji.get().is_some_and(|p| p.is_visible());
        self.hide_panels();
        if !open {
            self.emoji.get_or_init(|| EmojiPanel::new(self)).show();
        }
    }

    /// niri took a screenshot: say where it went, with a preview. Clicking opens it.
    fn screenshot_taken(self: &Rc<Self>, path: Option<String>) {
        let path = path.filter(|p| !p.is_empty());
        let body = match &path {
            Some(p) => {
                let p = std::path::Path::new(p);
                let folder = p.parent().map(home_relative).unwrap_or_default();
                format!("Copied to the clipboard and saved in {folder}")
            }
            None => "Copied to the clipboard.".into(),
        };
        let Some(path) = path else {
            self.notifications().post(Post { summary: "Screenshot taken".into(), body, icon: "camera-photo-symbolic".into(), ..Default::default() });
            return;
        };
        // A small preview, made away from the screen-drawing thread (screenshots are big).
        let weak = Rc::downgrade(self);
        let source = path.clone();
        glib::spawn_future_local(async move {
            let image = gio::spawn_blocking(move || {
                let data = std::fs::read(&source).ok()?;
                suave::util::small_texture(&glib::Bytes::from_owned(data), 288, 162)
            })
            .await
            .ok()
            .flatten();
            let Some(shell) = weak.upgrade() else { return };
            let file = path.clone();
            shell.notifications().post(Post {
                summary: "Screenshot saved".into(),
                body,
                icon: "camera-photo-symbolic".into(),
                actions: vec![("default".into(), "Open".into()), ("folder".into(), "Show in Folder".into())],
                image,
                on_action: Some(Rc::new(move |key: &str| {
                    if key == "folder" {
                        crate::file_manager::show_items(&[std::path::Path::new(&file)]);
                        return;
                    }
                    let target = gio::File::for_path(&file);
                    if let Err(e) = gio::AppInfo::launch_default_for_uri(&target.uri(), gio::AppLaunchContext::NONE) {
                        eprintln!("suave: couldn't open {}: {e}", target.uri());
                    }
                })),
                ..Default::default()
            });
        });
    }

    pub fn status(&self) -> &Rc<Status> {
        &self.status
    }

    pub fn tray(&self) -> &Rc<Tray> {
        &self.tray
    }

    /// Shows the power menu, or hides it if it's open.
    pub fn show_power_menu(self: &Rc<Self>) {
        if self.lock.is_locked() {
            return;
        }
        let open = self.power_menu.get().is_some_and(|m| m.is_visible());
        self.hide_panels();
        if !open {
            self.power_menu.get_or_init(|| PowerMenu::new(self)).show();
        }
    }

    /// "Battery low" at 10%, "critically low" at 5%, while running on battery. Each shows
    /// once per discharge; plugging in removes the warning.
    fn warn_about_battery(self: &Rc<Self>, battery: Option<&crate::power::Battery>) {
        let (id, shown) = self.battery_warning.get();
        let Some(b) = battery.filter(|b| !b.charging && !b.full) else {
            if id != 0 {
                self.notifications().dismiss(id);
            }
            self.battery_warning.set((0, 0));
            return;
        };
        let level = match b.percent {
            p if p <= 5.0 => 2,
            p if p <= 10.0 => 1,
            _ => 0,
        };
        if level <= shown {
            return;
        }
        let left = if b.seconds_left > 0 { format!(" About {} left.", crate::status::duration_text(b.seconds_left)) } else { String::new() };
        let (summary, body) = if level == 2 {
            ("Battery critically low", format!("{}% remaining. Plug in now to keep working.{left}", b.percent.round()))
        } else {
            ("Battery low", format!("{}% remaining. Plug in soon.{left}", b.percent.round()))
        };
        let icon = if level == 2 { "battery-level-0-symbolic" } else { "battery-level-10-symbolic" };
        let id = self.notifications().post_replacing(id, summary, &body, icon, level == 2);
        self.battery_warning.set((id, level));
    }

    pub fn toggle_launcher(&self) {
        let open = self.launcher().is_visible();
        self.hide_panels();
        if !open {
            self.launcher().show();
        }
    }

    pub fn toggle_control_center(&self) {
        let open = self.control_center().is_visible();
        self.hide_panels();
        if !open {
            self.control_center().show();
        }
    }

    /// Starts Suave Settings (or brings it forward), optionally on a page.
    pub fn open_settings(&self, page: Option<&str>) {
        self.hide_panels();
        let program = suave::sibling_program("suave-settings");
        let mut argv = vec![program.into_os_string()];
        if let Some(page) = page {
            argv.push(page.into());
        }
        let argv: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
        if let Err(e) = gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
            eprintln!("suave: couldn't start suave-settings: {e}");
        }
    }

    fn change_volume(&self, how: &str) {
        let osd = self.config.borrow().osd.clone();
        let Some(v) = change_volume(how, osd.volume_step) else { return };
        self.osd.show(&osd, audio::icon_name(Some(v)), v.level, v.muted);
        self.status.set_volume(Some(v));
        if let Some(cc) = self.control_center_opt() {
            cc.sync_volume(v);
        }
    }

    fn toggle_mic(&self) {
        let Some(mut v) = audio::mic_get() else { return };
        v.muted = !v.muted;
        audio::set_mic_muted(v.muted);
        let osd = self.config.borrow().osd.clone();
        self.osd.show(&osd, audio::mic_icon_name(Some(v)), v.level, v.muted);
        if let Some(cc) = self.control_center_opt() {
            cc.sync_mic(v);
        }
    }

    fn change_brightness(&self, up: bool) {
        let osd = self.config.borrow().osd.clone();
        if let Some(level) = change_brightness(up, osd.brightness_step, false) {
            self.osd.show(&osd, "display-brightness-symbolic", level, false);
        }
    }

    pub fn is_pinned(&self, desktop_id: &str) -> bool {
        self.config.borrow().pinned.iter().any(|p| p == desktop_id)
    }

    pub fn set_pinned(self: &Rc<Self>, desktop_id: &str, pinned: bool) {
        self.update_config(|cfg| {
            cfg.pinned.retain(|p| p != desktop_id);
            if pinned {
                cfg.pinned.push(desktop_id.to_string());
            }
        });
    }
}
