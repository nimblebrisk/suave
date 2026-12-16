// SPDX-License-Identifier: GPL-3.0-or-later
//! The dock: launcher button, workspaces, pinned + running apps, system tray, status
//! icons (control center) and clock (calendar). Can hide itself while windows are open.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::apps;
use crate::{audio, status};
use crate::config::DockPosition;
use crate::layer::layer_window;
use crate::niri;
use crate::shell::Shell;

struct Item {
    app: Option<gio::AppInfo>,
    desktop_id: Option<String>,
    app_id: String,
    pinned: bool,
    windows: Vec<niri::Window>,
}

impl Item {
    fn name(&self) -> String {
        self.app.as_ref().map_or_else(|| self.app_id.clone(), |a| a.display_name().to_string())
    }
}

/// What the dock currently shows; used to skip rebuilds when nothing visible changed
/// (e.g. when only a window title changed).
type Signature = Vec<(String, bool, Vec<(u64, bool)>)>;

/// What a workspace dot shows: id, active, has windows, urgent, name.
type WorkspaceDot = (u64, bool, bool, bool, Option<String>);

pub struct Dock {
    shell: Weak<Shell>,
    apps_box: gtk::Box,
    clock: gtk::Label,
    clock_btn: gtk::Button,
    badge: gtk::Label,
    /// Network, Bluetooth, volume and battery icons in the status button.
    status_icons: [gtk::Image; 4],
    status_btn: gtk::Button,
    show_status: bool,
    workspaces_box: gtk::Box,
    workspaces_sep: gtk::Box,
    workspaces_shown: RefCell<Vec<WorkspaceDot>>,
    signature: RefCell<Option<Signature>>,
    menu_open: Cell<bool>,
    /// The open menu or calendar, closed when a panel opens.
    popover: RefCell<Option<gtk::Popover>>,
    refresh_pending: Cell<bool>,
    position: DockPosition,
    window: gtk::Window,
    bar: gtk::Box,
    /// Auto-hide: the thin strip at the screen edge that brings the dock back.
    strip: gtk::Box,
    auto_hide: bool,
    pointer_inside: Cell<bool>,
    hide_timer: RefCell<Option<glib::SourceId>>,
}

impl Dock {
    /// A dock on `monitor`, or wherever niri puts it if `None`.
    pub fn new(shell: &Rc<Shell>, monitor: Option<&gdk::Monitor>) -> Rc<Self> {
        let window = layer_window(&shell.app, "suave-dock", Layer::Top, KeyboardMode::None);
        let (icon_size, show_clock, position, show_status, show_tray, show_workspaces, auto_hide) = {
            let cfg = shell.config.borrow();
            let d = &cfg.dock;
            (d.icon_size.clamp(16, 96), d.show_clock, d.position, d.show_status, d.show_tray, d.show_workspaces, d.auto_hide)
        };
        let edge = match position {
            DockPosition::Bottom => Edge::Bottom,
            DockPosition::Top => Edge::Top,
            DockPosition::Left => Edge::Left,
            DockPosition::Right => Edge::Right,
        };
        window.set_monitor(monitor);
        window.set_anchor(edge, true);
        window.set_margin(edge, 8);
        if auto_hide {
            // Windows use the whole screen; the dock comes over them when shown.
            window.set_exclusive_zone(0);
        } else {
            window.auto_exclusive_zone_enable();
        }
        let orientation =
            if position.is_vertical() { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };

        let bar = gtk::Box::new(orientation, 2);
        bar.add_css_class("suave-dock");
        if position.is_vertical() {
            bar.add_css_class("vertical");
        }

        // Launcher button.
        let launcher_btn = dock_button(&symbolic_content("view-app-grid-symbolic", icon_size));
        launcher_btn.set_tooltip_text(Some("Applications"));
        launcher_btn.update_property(&[gtk::accessible::Property::Label("Applications")]);
        launcher_btn.connect_clicked(glib::clone!(
            #[weak]
            shell,
            move |_| shell.toggle_launcher()
        ));
        bar.append(&launcher_btn);
        bar.append(&separator());

        // Workspace dots (filled in as niri reports workspaces).
        let workspaces_box = gtk::Box::new(orientation, 0);
        workspaces_box.add_css_class("suave-workspaces");
        workspaces_box.set_valign(gtk::Align::Center);
        workspaces_box.set_halign(gtk::Align::Center);
        workspaces_box.set_visible(false);
        let workspaces_sep = separator();
        workspaces_sep.set_visible(false);
        if show_workspaces {
            let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::DISCRETE);
            scroll.connect_scroll(|_, dx, dy| {
                let delta = if dy != 0.0 { dy } else { dx };
                if delta != 0.0 {
                    niri::focus_workspace_step(delta > 0.0);
                }
                glib::Propagation::Stop
            });
            workspaces_box.add_controller(scroll);
            bar.append(&workspaces_box);
            bar.append(&workspaces_sep);
        }

        let apps_box = gtk::Box::new(orientation, 2);
        bar.append(&apps_box);
        bar.append(&separator());

        // System tray icons, with their own separator while there are any. (The box itself
        // stays shown: GTK doesn't tell screen readers about buttons added to a hidden box.)
        let tray_box = gtk::Box::new(orientation, 2);
        let tray_sep = separator();
        tray_sep.set_visible(false);
        bar.append(&tray_box);
        bar.append(&tray_sep);

        // Recording, microphone, camera and screen sharing, while any of them is going on.
        let activity = gtk::Box::new(orientation, 4);
        let activity_sep = separator();
        bar.append(&activity);
        bar.append(&activity_sep);

        // Status button: status icons + unread badge; opens the control center.
        let badge = gtk::Label::new(None);
        badge.add_css_class("suave-badge");
        badge.set_valign(gtk::Align::Center);
        badge.set_visible(false);
        let status = gtk::Box::new(orientation, 6);
        if position.is_vertical() {
            status.set_width_request(icon_size);
            badge.set_halign(gtk::Align::Center);
        } else {
            status.set_height_request(icon_size + 7);
        }
        status.set_valign(gtk::Align::Center);
        status.set_halign(gtk::Align::Center);
        let status_icons: [gtk::Image; 4] = std::array::from_fn(|_| {
            let image = gtk::Image::new();
            image.set_pixel_size(icon_size * 2 / 5);
            image.set_visible(false);
            image.add_css_class("suave-dock-status-icon");
            image
        });
        if show_status {
            let icons = gtk::Box::new(orientation, 4);
            icons.set_halign(gtk::Align::Center);
            icons.set_valign(gtk::Align::Center);
            for image in &status_icons {
                icons.append(image);
            }
            status.append(&icons);
        } else {
            let icon = gtk::Image::from_icon_name("preferences-system-symbolic");
            icon.set_pixel_size(icon_size * 11 / 20);
            status.append(&icon);
        }
        status.append(&badge);
        let status_btn = dock_button(&status);
        status_btn.set_tooltip_text(Some("Control Center"));
        status_btn.update_property(&[gtk::accessible::Property::Label("Control Center")]);
        status_btn.connect_clicked(glib::clone!(
            #[weak]
            shell,
            move |_| shell.toggle_control_center()
        ));
        bar.append(&status_btn);

        // Clock: opens the calendar.
        let clock = gtk::Label::new(None);
        clock.add_css_class("suave-dock-clock");
        let clock_box = gtk::Box::new(orientation, 0);
        clock_box.append(&clock);
        clock_box.set_valign(gtk::Align::Center);
        if position.is_vertical() {
            clock.set_justify(gtk::Justification::Center);
            clock_box.set_width_request(icon_size);
        } else {
            clock_box.set_height_request(icon_size + 7);
        }
        let clock_btn = dock_button(&clock_box);
        clock_btn.update_property(&[gtk::accessible::Property::Label("Calendar")]);
        clock_btn.set_visible(show_clock);
        bar.append(&clock_btn);

        // Auto-hide: a thin strip at the screen edge stands in for the dock while it's hidden.
        let strip = gtk::Box::new(orientation, 0);
        strip.add_css_class("suave-dock-strip");
        strip.set_visible(false);
        let root = gtk::Box::new(if position.is_vertical() { gtk::Orientation::Horizontal } else { gtk::Orientation::Vertical }, 0);
        root.append(&bar);
        root.append(&strip);
        window.set_child(Some(&root));

        let dock = Rc::new(Self {
            shell: Rc::downgrade(shell),
            apps_box,
            clock,
            clock_btn,
            badge,
            status_icons,
            status_btn,
            show_status,
            workspaces_box,
            workspaces_sep,
            workspaces_shown: RefCell::default(),
            signature: RefCell::new(None),
            menu_open: Cell::new(false),
            popover: RefCell::default(),
            refresh_pending: Cell::new(false),
            position,
            window: window.clone(),
            bar,
            strip,
            auto_hide,
            pointer_inside: Cell::new(false),
            hide_timer: RefCell::default(),
        });
        dock.clock_btn.connect_clicked(glib::clone!(
            #[weak]
            dock,
            move |_| dock.show_calendar()
        ));
        if auto_hide {
            let motion = gtk::EventControllerMotion::new();
            motion.connect_enter(glib::clone!(
                #[weak]
                dock,
                move |_, _, _| {
                    dock.pointer_inside.set(true);
                    dock.update_hidden();
                }
            ));
            motion.connect_leave(glib::clone!(
                #[weak]
                dock,
                move |_| {
                    dock.pointer_inside.set(false);
                    dock.update_hidden();
                }
            ));
            root.add_controller(motion);
        }
        dock.tick_clock();
        dock.refresh();
        if show_tray {
            let weak = Rc::downgrade(&dock);
            shell.tray().attach(&tray_box, position, icon_size, move |any| {
                tray_sep.set_visible(any);
                if let Some(d) = weak.upgrade() {
                    d.shrink_to_fit();
                    d.update_hidden();
                }
            });
        }
        let weak = Rc::downgrade(&dock);
        shell.status().connect_changed(move |snap| match weak.upgrade() {
            Some(d) => {
                d.show_status(snap);
                true
            }
            None => false,
        });
        dock.show_status(&shell.status().get());
        dock.watch_activity(shell, activity, activity_sep, icon_size);
        window.present();
        dock.set_workspaces(&shell.workspaces.borrow());
        dock.update_hidden();
        dock
    }

    /// The connector name of the screen the dock is on, e.g. "eDP-1".
    fn output_name(&self) -> Option<String> {
        if let Some(monitor) = self.window.monitor() {
            return monitor.connector().map(|c| c.to_string());
        }
        let surface = self.window.surface()?;
        let monitor = surface.display().monitor_at_surface(&surface)?;
        monitor.connector().map(|c| c.to_string())
    }

    /// Workspaces of the dock's screen (or of the focused one, if that isn't known).
    fn own_workspaces(&self, all: &[niri::Workspace]) -> Vec<niri::Workspace> {
        let output = self.output_name().filter(|o| all.iter().any(|w| w.output.as_deref() == Some(o)));
        let output = output.or_else(|| all.iter().find(|w| w.is_focused).and_then(|w| w.output.clone()));
        all.iter().filter(|w| w.output == output).cloned().collect()
    }

    /// Shows niri's workspaces as dots: a long one for the current workspace, solid for
    /// ones with windows, faint for empty ones.
    pub fn set_workspaces(self: &Rc<Self>, all: &[niri::Workspace]) {
        let mut list = self.own_workspaces(all);
        // niri always keeps an empty workspace at the end; it's only worth a dot when it's open.
        if list.last().is_some_and(|w| !w.has_windows && !w.is_active && w.name.is_none()) {
            list.pop();
        }
        let shown: Vec<_> = list.iter().map(|w| (w.id, w.is_active, w.has_windows, w.is_urgent, w.name.clone())).collect();
        let visible = self.workspaces_box.parent().is_some() && list.len() > 1;
        if *self.workspaces_shown.borrow() != shown {
            self.workspaces_shown.replace(shown);
            crate::util::clear_box(&self.workspaces_box);
            for w in &list {
                let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                dot.add_css_class("suave-ws-dot");
                for (on, class) in [(w.is_active, "active"), (w.has_windows, "occupied"), (w.is_urgent, "urgent")] {
                    if on {
                        dot.add_css_class(class);
                    }
                }
                dot.set_halign(gtk::Align::Center);
                dot.set_valign(gtk::Align::Center);
                let button = gtk::Button::new();
                button.add_css_class("suave-ws");
                if self.position.is_vertical() {
                    button.add_css_class("vertical");
                }
                button.set_child(Some(&dot));
                let label = match &w.name {
                    Some(name) => format!("Workspace {}: {name}", w.idx),
                    None => format!("Workspace {}", w.idx),
                };
                button.set_tooltip_text(Some(&label));
                button.update_property(&[gtk::accessible::Property::Label(&label)]);
                let id = w.id;
                button.connect_clicked(move |_| niri::focus_workspace(id));
                self.workspaces_box.append(&button);
            }
        }
        self.workspaces_box.set_visible(visible);
        self.workspaces_sep.set_visible(visible);
        self.shrink_to_fit();
        self.update_hidden();
    }

    /// Auto-hide: whether the dock should be out of the way right now.
    fn should_hide(&self) -> bool {
        if !self.auto_hide || self.pointer_inside.get() || self.menu_open.get() {
            return false;
        }
        let Some(shell) = self.shell.upgrade() else { return false };
        // An app's menu, or the control center (opened from the dock), is open.
        if shell.tray().menu_open() || shell.control_center_opt().is_some_and(|c| c.is_visible()) {
            return false;
        }
        // Stay on screen over an empty workspace: nothing to cover.
        let workspaces = self.own_workspaces(&shell.workspaces.borrow());
        workspaces.iter().find(|w| w.is_active).is_some_and(|w| w.has_windows)
    }

    /// Shows or hides the dock (auto-hide). Hiding waits a moment, so passing the pointer
    /// over the edge doesn't make it flicker.
    pub fn update_hidden(self: &Rc<Self>) {
        if !self.auto_hide {
            return;
        }
        if let Some(id) = self.hide_timer.take() {
            id.remove();
        }
        if !self.should_hide() {
            self.set_hidden(false);
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
            if let Some(dock) = weak.upgrade() {
                dock.hide_timer.take();
                if dock.should_hide() {
                    dock.set_hidden(true);
                }
            }
        });
        self.hide_timer.replace(Some(id));
    }

    fn set_hidden(&self, hidden: bool) {
        if self.strip.is_visible() == hidden {
            return;
        }
        if hidden {
            // The strip keeps the dock's length, so it's found where the dock was.
            let (w, h) = (self.bar.width(), self.bar.height());
            if self.position.is_vertical() {
                self.strip.set_size_request(3, h.max(120));
            } else {
                self.strip.set_size_request(w.max(120), 3);
            }
        }
        self.bar.set_visible(!hidden);
        self.strip.set_visible(hidden);
        let edge = match self.position {
            DockPosition::Bottom => Edge::Bottom,
            DockPosition::Top => Edge::Top,
            DockPosition::Left => Edge::Left,
            DockPosition::Right => Edge::Right,
        };
        self.window.set_margin(edge, if hidden { 0 } else { 8 });
        self.shrink_to_fit();
    }

    /// The indicators for a recording (click to stop), microphone, camera and sharing.
    fn watch_activity(self: &Rc<Self>, shell: &Rc<Shell>, holder: gtk::Box, sep: gtk::Box, icon_size: i32) {
        holder.set_halign(gtk::Align::Center);
        holder.set_valign(gtk::Align::Center);
        let icon = |name: &str, tip: &str| {
            let image = gtk::Image::from_icon_name(name);
            image.set_pixel_size(icon_size * 2 / 5);
            image.add_css_class("suave-activity");
            image.set_tooltip_text(Some(tip));
            image.update_property(&[gtk::accessible::Property::Label(tip)]);
            holder.append(&image);
            image
        };
        let stop = gtk::Button::new();
        stop.add_css_class("suave-recording");
        stop.set_valign(gtk::Align::Center);
        stop.set_halign(gtk::Align::Center);
        stop.update_property(&[gtk::accessible::Property::Label("Stop recording")]);
        let square = gtk::Image::from_icon_name("media-playback-stop-symbolic");
        square.set_pixel_size(icon_size / 3);
        let time = gtk::Label::new(None);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        content.append(&square);
        // A side dock has no room for the time.
        if !self.position.is_vertical() {
            content.append(&time);
        }
        stop.set_child(Some(&content));
        let activity = shell.activity().clone();
        stop.connect_clicked(move |_| {
            activity.stop_recording();
        });
        holder.append(&stop);
        let microphone = icon("audio-input-microphone-symbolic", "The microphone is in use");
        let camera = icon("camera-web-symbolic", "The camera is in use");
        let sharing = icon("screen-shared-symbolic", "Your screen is being shared");

        let ticking: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
        let weak = Rc::downgrade(self);
        let show = move |state: crate::activity::State| {
            let Some(dock) = weak.upgrade() else { return false };
            stop.set_visible(state.recording.is_some());
            microphone.set_visible(state.microphone);
            camera.set_visible(state.camera);
            sharing.set_visible(state.sharing);
            let any = state.recording.is_some() || state.microphone || state.camera || state.sharing;
            holder.set_visible(any);
            sep.set_visible(any);
            // A clock while recording, and only then.
            if let Some(id) = ticking.take() {
                id.remove();
            }
            if let Some(since) = state.recording {
                time.set_text(&crate::activity::elapsed(since));
                let time = time.clone();
                let id = glib::timeout_add_local(std::time::Duration::from_secs(1), move || {
                    time.set_text(&crate::activity::elapsed(since));
                    glib::ControlFlow::Continue
                });
                ticking.replace(Some(id));
            }
            dock.shrink_to_fit();
            true
        };
        show(shell.activity().get());
        shell.activity().connect_changed(show);
    }

    fn show_status(&self, snap: &status::Snapshot) {
        let volume_icon = snap.volume.map(|v| audio::icon_name(Some(v)));
        let battery_icon = snap.battery_icon();
        let icons = [snap.network_icon(), snap.bluetooth_icon(), volume_icon, battery_icon.as_deref()];
        if self.show_status {
            for (image, icon) in self.status_icons.iter().zip(icons) {
                image.set_visible(icon.is_some());
                if let Some(icon) = icon {
                    image.set_icon_name(Some(icon));
                }
            }
        }
        // Tooltip: a short summary of everything.
        let mut lines = vec!["Control Center".to_string()];
        if snap.network_icon().is_some() {
            lines.push(snap.network_text());
        }
        let bt = &snap.bluetooth;
        if bt.available {
            lines.push(match (bt.powered, bt.connected.as_slice()) {
                (false, _) => "Bluetooth off".into(),
                (true, []) => "Bluetooth on".into(),
                (true, names) => format!("Bluetooth: {}", names.join(", ")),
            });
        }
        if let Some(v) = snap.volume {
            lines.push(if v.muted { "Volume muted".into() } else { format!("Volume {}%", (v.level * 100.0).round()) });
        }
        if let Some(b) = &snap.battery {
            let mut text = format!("Battery {}%", b.percent.round());
            if b.full {
                text.push_str(", full");
            } else if b.seconds_left > 0 {
                let left = status::duration_text(b.seconds_left);
                text.push_str(&if b.charging { format!(", full in {left}") } else { format!(", {left} left") });
            } else if b.charging {
                text.push_str(", charging");
            }
            lines.push(text);
        }
        self.status_btn.set_tooltip_text(Some(&lines.join("\n")));
        self.status_btn.update_property(&[gtk::accessible::Property::Description(&lines[1..].join(", "))]);
        self.shrink_to_fit();
    }

    fn tick_clock(self: &Rc<Self>) {
        let Some(shell) = self.shell.upgrade() else { return };
        let Ok(now) = glib::DateTime::now_local() else { return };
        let format = shell.config.borrow().dock.clock_format.clone();
        let text = now.format(&format).unwrap_or_default();
        if self.position.is_vertical() {
            // Stack "14:05" as "14" over "05" so the dock stays narrow.
            let stacked: Vec<&str> = text.split([':', ' ']).filter(|p| !p.is_empty()).collect();
            self.clock.set_text(&stacked.join("\n"));
        } else {
            self.clock.set_text(text.trim());
        }
        self.clock_btn.set_tooltip_text(Some(&now.format("%A, %B %e, %Y").unwrap_or_default().replace("  ", " ")));
        self.shrink_to_fit();
        let weak = Rc::downgrade(self);
        let wait = 60u32.saturating_sub(now.second() as u32).max(1);
        glib::timeout_add_seconds_local_once(wait, move || {
            if let Some(dock) = weak.upgrade() {
                dock.tick_clock();
            }
        });
    }

    /// A month calendar above the clock.
    fn show_calendar(self: &Rc<Self>) {
        let Ok(now) = glib::DateTime::now_local() else { return };
        let popover = self.popover();
        popover.add_css_class("suave-calendar-popover");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let weekday = gtk::Label::new(Some(&now.format("%A").unwrap_or_default()));
        weekday.add_css_class("suave-dim");
        weekday.set_halign(gtk::Align::Start);
        let date = gtk::Label::new(Some(now.format("%B %e, %Y").unwrap_or_default().replace("  ", " ").as_str()));
        date.add_css_class("suave-calendar-date");
        date.set_halign(gtk::Align::Start);
        column.append(&weekday);
        column.append(&date);
        let calendar = gtk::Calendar::new();
        calendar.add_css_class("suave-calendar");
        calendar.set_margin_top(6);
        column.append(&calendar);
        // Back to today, shown once you've moved to another month.
        let today = gtk::Button::with_label("Today");
        today.add_css_class("suave-btn");
        today.set_halign(gtk::Align::End);
        today.set_visible(false);
        today.connect_clicked(glib::clone!(
            #[weak]
            calendar,
            move |_| {
                if let Ok(now) = glib::DateTime::now_local() {
                    calendar.select_day(&now);
                }
            }
        ));
        let away = glib::clone!(
            #[weak]
            today,
            move |c: &gtk::Calendar| {
                let now = glib::DateTime::now_local().ok();
                let same = now.is_some_and(|n| n.year() == c.year() && n.month() == c.month() + 1);
                today.set_visible(!same);
            }
        );
        calendar.connect_month_notify(away.clone());
        calendar.connect_year_notify(away);
        column.append(&today);
        if let Some(shell) = self.shell.upgrade() {
            shell.agenda().attach(&calendar, &column);
        }
        popover.set_child(Some(&column));
        // The dock doesn't take the keyboard, except to type a new event.
        self.window.set_keyboard_mode(KeyboardMode::OnDemand);
        popover.set_parent(&self.clock_btn);
        popover.popup();
    }

    /// Closes the app menu or calendar, if one is open.
    pub fn close_popover(&self) {
        let open = self.popover.borrow().clone();
        if let Some(p) = open {
            p.popdown();
        }
    }

    /// A popover menu above (or beside) a dock button, in Suave's style.
    fn popover(self: &Rc<Self>) -> gtk::Popover {
        let popover = gtk::Popover::new();
        popover.add_css_class("suave-popover");
        popover.set_position(match self.position {
            DockPosition::Bottom => gtk::PositionType::Top,
            DockPosition::Top => gtk::PositionType::Bottom,
            DockPosition::Left => gtk::PositionType::Right,
            DockPosition::Right => gtk::PositionType::Left,
        });
        popover.set_has_arrow(false);
        self.close_popover();
        self.popover.replace(Some(popover.clone()));
        self.menu_open.set(true);
        self.update_hidden();
        popover.connect_closed(glib::clone!(
            #[weak(rename_to = dock)]
            self,
            move |popover| {
                // Unparent after the current event finishes; GTK dislikes it mid-signal.
                let popover = popover.clone();
                glib::idle_add_local_once(move || {
                    popover.unparent();
                    if dock.popover.borrow().as_ref() == Some(&popover) {
                        dock.window.set_keyboard_mode(KeyboardMode::None);
                        dock.popover.replace(None);
                        dock.menu_open.set(false);
                    }
                    if dock.refresh_pending.replace(false) {
                        dock.refresh();
                    }
                    dock.update_hidden();
                });
            }
        ));
        popover
    }

    /// Removes the dock from the screen (it's rebuilt when its settings change).
    pub fn destroy(&self) {
        self.window.destroy();
    }

    pub fn set_unread(&self, count: usize) {
        self.badge.set_visible(count > 0);
        self.badge.set_text(&count.min(99).to_string());
        self.shrink_to_fit();
    }

    /// Forces a rebuild even if nothing appears to have changed (e.g. icon theme change).
    pub fn invalidate(&self) {
        self.signature.replace(None);
    }

    fn collect_items(shell: &Shell) -> Vec<Item> {
        let cfg = shell.config.borrow();
        let apps = shell.apps.borrow();
        let mut items: Vec<Item> = cfg
            .pinned
            .iter()
            .filter_map(|id| {
                let app = apps::app_info(id)?; // skip uninstalled pins
                Some(Item {
                    app: Some(app),
                    desktop_id: Some(id.clone()),
                    app_id: id.trim_end_matches(".desktop").to_string(),
                    pinned: true,
                    windows: Vec::new(),
                })
            })
            .collect();

        for w in shell.windows.borrow().iter() {
            let desktop_id = apps.desktop_id_for(&w.app_id);
            let existing = items.iter_mut().find(|i| match (&desktop_id, &i.desktop_id) {
                (Some(a), Some(b)) => a == b,
                (None, None) => i.app_id == w.app_id,
                _ => false,
            });
            match existing {
                Some(item) => item.windows.push(w.clone()),
                None => items.push(Item {
                    app: desktop_id.as_deref().and_then(apps::app_info),
                    desktop_id,
                    app_id: w.app_id.clone(),
                    pinned: false,
                    windows: vec![w.clone()],
                }),
            }
        }
        items
    }

    pub fn refresh(self: &Rc<Self>) {
        if self.menu_open.get() {
            self.refresh_pending.set(true);
            return;
        }
        let Some(shell) = self.shell.upgrade() else { return };
        let items = Self::collect_items(&shell);

        let signature: Signature = items
            .iter()
            .map(|i| {
                let key = i.desktop_id.clone().unwrap_or_else(|| i.app_id.clone());
                (key, i.pinned, i.windows.iter().map(|w| (w.id, w.is_focused)).collect())
            })
            .collect();
        if self.signature.borrow().as_ref() == Some(&signature) {
            return;
        }
        self.signature.replace(Some(signature));

        crate::util::clear_box(&self.apps_box);
        let icon_size = shell.config.borrow().dock.icon_size;
        for item in items {
            self.apps_box.append(&self.item_button(item, icon_size));
        }
        self.apps_box.set_visible(self.apps_box.first_child().is_some());
        self.shrink_to_fit();
    }

    /// A GTK window grows to fit new content but never shrinks back on its own, so with
    /// fewer apps the dock would keep empty space. Asking for a tiny size makes GTK fall
    /// back to the smallest size the content needs.
    fn shrink_to_fit(&self) {
        self.window.set_default_size(1, 1);
    }

    fn item_button(self: &Rc<Self>, item: Item, icon_size: i32) -> gtk::Button {
        let image = apps::app_image(item.app.as_ref(), &item.app_id, icon_size);
        let dots = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        dots.set_halign(gtk::Align::Center);
        dots.set_height_request(4);
        for w in item.windows.iter().take(3) {
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dot.add_css_class("suave-dot");
            if w.is_focused {
                dot.add_css_class("focused");
            }
            dots.append(&dot);
        }
        let content = gtk::Box::new(gtk::Orientation::Vertical, 3);
        content.append(&image);
        content.append(&dots);

        let button = dock_button(&content);
        button.set_tooltip_text(Some(&item.name()));
        let item = Rc::new(item);

        button.connect_clicked(glib::clone!(
            #[strong]
            item,
            move |_| activate(&item)
        ));

        let middle = gtk::GestureClick::new();
        middle.set_button(2);
        middle.connect_pressed(glib::clone!(
            #[strong]
            item,
            move |_, _, _, _| {
                if let Some(app) = &item.app {
                    apps::launch(app);
                }
            }
        ));
        button.add_controller(middle);

        let right = gtk::GestureClick::new();
        right.set_button(3);
        right.connect_pressed(glib::clone!(
            #[weak(rename_to = dock)]
            self,
            #[weak]
            button,
            #[strong]
            item,
            move |_, _, _, _| dock.show_menu(&button, item.clone())
        ));
        button.add_controller(right);

        button
    }

    fn show_menu(self: &Rc<Self>, button: &gtk::Button, item: Rc<Item>) {
        let Some(shell) = self.shell.upgrade() else { return };
        let popover = self.popover();

        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let header = gtk::Label::new(Some(&item.name()));
        header.add_css_class("suave-heading");
        header.set_halign(gtk::Align::Start);
        header.set_margin_start(12);
        header.set_margin_end(12);
        header.set_margin_top(4);
        header.set_margin_bottom(4);
        list.append(&header);

        if item.windows.len() > 1 {
            for w in &item.windows {
                let title = if w.title.is_empty() { item.name() } else { w.title.clone() };
                let id = w.id;
                add_menu_entry(&list, &popover, &title, w.is_focused, move || niri::focus_window(id));
            }
            list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }

        if let Some(app) = item.app.clone() {
            add_menu_entry(&list, &popover, "New Window", false, move || apps::launch(&app));
        }
        if let Some(id) = item.desktop_id.clone() {
            let label = if item.pinned { "Unpin from Dock" } else { "Pin to Dock" };
            let pinned = item.pinned;
            let shell = Rc::downgrade(&shell);
            add_menu_entry(&list, &popover, label, false, move || {
                if let Some(shell) = shell.upgrade() {
                    shell.set_pinned(&id, !pinned);
                }
            });
        }
        if !item.windows.is_empty() {
            let ids: Vec<u64> = item.windows.iter().map(|w| w.id).collect();
            let label = if ids.len() > 1 { "Close All Windows" } else { "Close" };
            add_menu_entry(&list, &popover, label, false, move || {
                ids.iter().for_each(|id| niri::close_window(*id))
            });
        }

        popover.set_child(Some(&list));
        popover.set_parent(button);
        popover.popup();
    }
}

fn activate(item: &Item) {
    if item.windows.is_empty() {
        if let Some(app) = &item.app {
            apps::launch(app);
        }
        return;
    }
    // Focused already? Cycle to the app's next window. Otherwise focus its most recent one.
    let target = match item.windows.iter().position(|w| w.is_focused) {
        Some(i) => &item.windows[(i + 1) % item.windows.len()],
        None => item.windows.iter().max_by_key(|w| w.focus_serial).unwrap(),
    };
    niri::focus_window(target.id);
}

fn add_menu_entry(
    list: &gtk::Box,
    popover: &gtk::Popover,
    label: &str,
    bold: bool,
    action: impl Fn() + 'static,
) {
    let text = gtk::Label::new(Some(label));
    text.set_halign(gtk::Align::Start);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_max_width_chars(36);
    if bold {
        text.add_css_class("suave-heading");
    }
    let button = gtk::Button::new();
    button.add_css_class("suave-flat");
    button.set_child(Some(&text));
    button.connect_clicked(glib::clone!(
        #[weak]
        popover,
        move |_| {
            popover.popdown();
            action();
        }
    ));
    list.append(&button);
}

fn dock_button(child: &impl IsA<gtk::Widget>) -> gtk::Button {
    let button = gtk::Button::new();
    button.add_css_class("suave-dock-item");
    button.set_child(Some(child));
    button.set_valign(gtk::Align::Center);
    button
}

/// A symbolic icon sized to sit in line with full-color app icons.
fn symbolic_content(icon: &str, icon_size: i32) -> gtk::Box {
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(icon_size * 11 / 20);
    image.set_size_request(icon_size, icon_size);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 3);
    content.append(&image);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_height_request(4);
    content.append(&spacer);
    content
}

fn separator() -> gtk::Box {
    let sep = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep.add_css_class("suave-dock-sep");
    sep
}
