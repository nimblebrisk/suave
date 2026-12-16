// SPDX-License-Identifier: GPL-3.0-or-later
//! Power & Hardware: power profiles, battery, screen timeout, lid and the on-screen display.

use gtk::{gio, glib};
use gtk::prelude::*;
use std::rc::Rc;

use suave::config::{Config, LidAction, OsdPosition};
use suave::power;

use crate::widgets::{self, Group};
use crate::{App, Page};

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Power.title());
    let cfg = Config::load().0;
    profiles_and_battery(app, &page);
    screen(app, &page, &cfg);
    lock_screen(app, &page, &cfg);
    lid(app, &page, &cfg);
    osd(app, &page, &cfg);
    page.upcast()
}

fn profiles_and_battery(app: &Rc<App>, page: &gtk::Box) {
    let group = Group::new(page, "Power", None);
    let battery = gtk::Label::new(None);
    let battery_bar = gtk::LevelBar::for_interval(0.0, 100.0);
    battery_bar.set_width_request(160);
    battery_bar.set_valign(gtk::Align::Center);
    let battery_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    battery_box.append(&battery);
    battery_box.append(&battery_bar);
    let battery_row = group.row("Battery", None, &battery_box);
    // Read in the background, so a slow UPower never holds up the window.
    let show_battery = {
        let (battery, bar, row) = (battery.clone(), battery_bar.clone(), battery_row.clone());
        move |b: Option<power::Battery>| match b {
            Some(b) => {
                row.set_visible(true);
                bar.set_value(b.percent);
                let state = if b.full {
                    "fully charged".to_string()
                } else if b.charging {
                    match b.seconds_left {
                        s if s > 0 => format!("charging, full in {}", duration(s)),
                        _ => "charging".into(),
                    }
                } else {
                    match b.seconds_left {
                        s if s > 0 => format!("{} left", duration(s)),
                        _ => "on battery".into(),
                    }
                };
                battery.set_text(&format!("{:.0}% — {state}", b.percent));
            }
            None => row.set_visible(false),
        }
    };
    if let Some(limit) = power::charge_limit() {
        let switch = gtk::Switch::new();
        switch.update_property(&[gtk::accessible::Property::Label("Limit charging to 80%")]);
        switch.set_active(limit <= 80);
        group.row("Limit charging to 80%", Some("Helps the battery last longer if the computer is usually plugged in."), &switch);
        let weak = Rc::downgrade(app);
        let reverting = Rc::new(std::cell::Cell::new(false));
        switch.connect_active_notify(move |s| {
            if reverting.get() {
                return;
            }
            let limit = if s.is_active() { 80 } else { 100 };
            let (weak, switch, reverting) = (weak.clone(), s.clone(), reverting.clone());
            power::set_charge_limit(limit, move |r| {
                let Some(app) = weak.upgrade() else { return };
                match r {
                    Ok(()) => {
                        app.save(|c| c.power.charge_limit = (limit < 100).then_some(limit));
                    }
                    Err(e) => {
                        app.toast(&format!("Couldn't change the charge limit: {e}"));
                        reverting.set(true);
                        switch.set_active(!switch.is_active());
                        reverting.set(false);
                    }
                }
            });
        });
    }
    // Hidden until the first reading says there's a battery.
    battery_row.set_visible(false);
    let update_battery = Rc::new(move || {
        let show = show_battery.clone();
        power::battery_async(show);
    });
    update_battery();
    // Refresh while the page is on screen.
    let timer: Rc<std::cell::RefCell<Option<glib::SourceId>>> = Rc::default();
    app.on_visibility(Page::Power, move |visible| {
        if let Some(id) = timer.take() {
            id.remove();
        }
        if visible {
            let update = update_battery.clone();
            update();
            timer.replace(Some(glib::timeout_add_seconds_local(30, move || {
                update();
                glib::ControlFlow::Continue
            })));
        }
    });

    power_modes(app, &group);
}

fn power_modes(app: &Rc<App>, group: &Group) {
    let state = power::power_modes();
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    buttons.set_homogeneous(true);
    let mut list: Vec<(power::PowerMode, gtk::ToggleButton)> = Vec::new();
    for mode in &state.modes {
        let button = gtk::ToggleButton::with_label(power::profile_label(&mode.id));
        if let Some((_, first)) = list.first() {
            button.set_group(Some(first));
        }
        button.set_active(mode.id == state.active);
        if let Some(why) = &mode.unavailable {
            button.set_sensitive(false);
            button.set_tooltip_text(Some(why));
        }
        buttons.append(&button);
        list.push((mode.clone(), button));
    }
    let unavailable = state.modes.iter().find_map(|m| m.unavailable.clone());
    let has_ppd = state.has_ppd;
    let list = Rc::new(list);
    let state = Rc::new(std::cell::RefCell::new(state));
    let reverting = Rc::new(std::cell::Cell::new(false));
    for (mode, button) in list.iter() {
        let mode = mode.clone();
        let (list, state, reverting) = (list.clone(), state.clone(), reverting.clone());
        button.connect_toggled(glib::clone!(
            #[weak]
            app,
            move |b| {
                if !b.is_active() || reverting.get() {
                    return;
                }
                let previous = state.borrow().active.clone();
                let (list, state2, reverting) = (list.clone(), state.clone(), reverting.clone());
                let id = mode.id.clone();
                power::set_power_mode(&mode, &state.borrow(), move |r| match r {
                    Ok(()) => state2.borrow_mut().active = id,
                    Err(e) => {
                        app.toast(&format!("Couldn't change the power mode: {e}"));
                        // Put the previous button back.
                        reverting.set(true);
                        if let Some((_, b)) = list.iter().find(|(m, _)| m.id == previous) {
                            b.set_active(true);
                        }
                        reverting.set(false);
                    }
                });
            }
        ));
    }
    // Buttons on their own line: three of them leave no room for the title beside them.
    let row = widgets::row_box("Power mode", Some("Power Saver makes the battery last longer; Performance is the fastest"));
    row.set_orientation(gtk::Orientation::Vertical);
    row.set_spacing(10);
    row.append(&buttons);
    if let Some(why) = &unavailable {
        let note = widgets::dim_label(&format!("Performance: {why}"));
        note.add_css_class("suave-small");
        row.append(&note);
    }
    group.add(&row);
    if !has_ppd {
        let note = widgets::dim_label("Install and enable power-profiles-daemon for Power Saver mode.");
        note.add_css_class("suave-small");
        note.add_css_class("suave-row");
        group.add(&note);
    }
}

fn duration(seconds: i64) -> String {
    let minutes = seconds / 60;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

const SCREEN_OFF: [u32; 9] = [1, 2, 3, 5, 10, 15, 20, 30, 0];
const SUSPEND: [u32; 9] = [5, 10, 15, 20, 30, 45, 60, 120, 0];

fn minutes_label(m: u32) -> String {
    match m {
        0 => "Never".into(),
        60 => "1 hour".into(),
        m if m % 60 == 0 => format!("{} hours", m / 60),
        1 => "1 minute".into(),
        m => format!("{m} minutes"),
    }
}

fn minutes_dropdown(options: &[u32], current: u32) -> (Vec<u32>, Vec<String>, usize) {
    let mut options = options.to_vec();
    if !options.contains(&current) {
        options.insert(options.len() - 1, current);
    }
    let labels = options.iter().map(|m| minutes_label(*m)).collect();
    let index = options.iter().position(|m| *m == current).unwrap_or(0);
    (options, labels, index)
}

fn screen(app: &Rc<App>, page: &gtk::Box, cfg: &Config) {
    let group = Group::new(page, "Screen & Sleep", Some("Counted from the last time you used the keyboard, mouse or touchpad."));
    widgets::missing_program(&group.outer, "swayidle", "swayidle", "Turning off the screen and sleeping when idle");

    let (values, labels, index) = minutes_dropdown(&SCREEN_OFF, cfg.idle.screen_off_minutes);
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    group.dropdown("Turn off the screen after", None, &labels, index, glib::clone!(
        #[weak]
        app,
        move |i| {
            let m = values[i];
            app.save(|c| c.idle.screen_off_minutes = m);
        }
    ));
    let (values, labels, index) = minutes_dropdown(&SUSPEND, cfg.idle.suspend_minutes);
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    group.dropdown("Sleep after", None, &labels, index, glib::clone!(
        #[weak]
        app,
        move |i| {
            let m = values[i];
            app.save(|c| c.idle.suspend_minutes = m);
        }
    ));
}

fn lock_screen(app: &Rc<App>, page: &gtk::Box, cfg: &Config) {
    let group = Group::new(page, "Lock Screen", Some("Super+Alt+L locks the screen at any time."));
    group.switch(
        "Lock when the screen turns off",
        Some("After the time set above, or when closing the lid turns the screen off"),
        cfg.lock.on_screen_off,
        glib::clone!(
            #[weak]
            app,
            move |on| {
                app.save(|c| c.lock.on_screen_off = on);
            }
        ),
    );
    group.switch(
        "Lock before sleeping",
        Some("Whenever the computer suspends or hibernates"),
        cfg.lock.on_sleep,
        glib::clone!(
            #[weak]
            app,
            move |on| {
                app.save(|c| c.lock.on_sleep = on);
            }
        ),
    );
    group.switch(
        "Show media controls",
        Some("Pause or skip the music that's playing without unlocking"),
        cfg.lock.show_media,
        glib::clone!(
            #[weak]
            app,
            move |on| {
                app.save(|c| c.lock.show_media = on);
            }
        ),
    );
    let button = widgets::button("Lock Now", &[]);
    button.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| {
            let suave = suave::sibling_program("suave");
            let argv = [suave.as_os_str(), std::ffi::OsStr::new("lock")];
            if let Err(e) = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDERR_SILENCE) {
                app.toast(&format!("Couldn't lock the screen: {e}"));
            }
        }
    ));
    group.row("Lock the screen now", None, &button);
}

fn lid(app: &Rc<App>, page: &gtk::Box, cfg: &Config) {
    if power::lid_present() == Some(false) {
        return;
    }
    let group = Group::new(page, "Laptop Lid", Some("What happens when you close the lid. With an external screen connected, closing the lid does nothing."));
    let actions: Vec<LidAction> = LidAction::ALL
        .into_iter()
        .filter(|a| *a != LidAction::Hibernate || power::can_hibernate() || [cfg.lid.on_battery, cfg.lid.on_ac].contains(a))
        .collect();
    let labels: Vec<&str> = actions.iter().map(|a| a.label()).collect();
    let a = actions.clone();
    group.dropdown("On battery", None, &labels, widgets::index_of(&actions, &cfg.lid.on_battery, 0), glib::clone!(
        #[weak]
        app,
        move |i| {
            let action = a[i];
            app.save(|c| c.lid.on_battery = action);
        }
    ));
    let a = actions.clone();
    group.dropdown("Plugged in", None, &labels, widgets::index_of(&actions, &cfg.lid.on_ac, 0), glib::clone!(
        #[weak]
        app,
        move |i| {
            let action = a[i];
            app.save(|c| c.lid.on_ac = action);
        }
    ));
    if cfg.lid.is_custom() && suave::niri_config::status() != suave::niri_config::Status::Connected {
        group.outer.append(&widgets::dim_label(
            "Connect Suave Settings to niri's config (on the Display page) so niri tells Suave when the lid closes.",
        ));
    }
}

fn osd(app: &Rc<App>, page: &gtk::Box, cfg: &Config) {
    let group = Group::new(page, "Volume & Brightness Keys", Some("A small on-screen indicator shows the new level when you press these keys."));
    let o = cfg.osd.clone();
    group.switch("Show on-screen indicator", None, o.enabled, glib::clone!(
        #[weak]
        app,
        move |on| {
            app.save(|c| c.osd.enabled = on);
        }
    ));
    let labels: Vec<&str> = OsdPosition::ALL.iter().map(|p| p.label()).collect();
    group.dropdown("Position", None, &labels, widgets::index_of(&OsdPosition::ALL, &o.position, 0), glib::clone!(
        #[weak]
        app,
        move |i| {
            let p = OsdPosition::ALL[i];
            app.save(|c| c.osd.position = p);
        }
    ));
    const DURATIONS: [u32; 4] = [1000, 1500, 2500, 4000];
    let labels = ["1 second", "1.5 seconds", "2.5 seconds", "4 seconds"];
    group.dropdown("Show for", None, &labels, widgets::index_of(&DURATIONS, &o.timeout_ms, 1), glib::clone!(
        #[weak]
        app,
        move |i| {
            let ms = DURATIONS[i];
            app.save(|c| c.osd.timeout_ms = ms);
        }
    ));
    const STEPS: [u32; 4] = [2, 5, 10, 20];
    let labels = ["2%", "5%", "10%", "20%"];
    group.dropdown("Volume step", Some("Change per key press"), &labels, widgets::index_of(&STEPS, &o.volume_step, 1), glib::clone!(
        #[weak]
        app,
        move |i| {
            let s = STEPS[i];
            app.save(|c| c.osd.volume_step = s);
        }
    ));
    let brightness = group.dropdown("Brightness step", None, &labels, widgets::index_of(&STEPS, &o.brightness_step, 1), glib::clone!(
        #[weak]
        app,
        move |i| {
            let s = STEPS[i];
            app.save(|c| c.osd.brightness_step = s);
        }
    ));
    if suave::brightness::Backlight::find().is_none()
        && let Some(row) = brightness.parent()
    {
        row.set_visible(false);
    }
    if suave::niri_config::status() != suave::niri_config::Status::Connected {
        group.outer.append(&widgets::dim_label(
            "The keys are routed through Suave once Suave Settings is connected to niri's config (on the Display page).",
        ));
    }
}
