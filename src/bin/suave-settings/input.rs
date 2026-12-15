// SPDX-License-Identifier: GPL-3.0-or-later
//! Input Devices: keyboard layouts and repeat, touchpad and mouse options, and clipboard
//! history.

use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

use suave::config::{Config, NiriSettings};
use suave::niri_config;
use suave::xkb::{self, LayoutChoice};

use crate::widgets::{self, Group};
use crate::{App, Page};

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Input.title());
    let connected = widgets::niri_connection(app, &page);
    let cfg = Config::load().0;
    let current = niri_config::merge(&[&cfg.niri, &niri_config::read_user_settings(), &niri_config::niri_defaults()]);

    let groups = [keyboard(app, &page, &current), touchpad(app, &page, &current), mouse(app, &page, &current)];
    for g in &groups {
        g.card.set_sensitive(connected);
    }
    let gestures = Group::new(&page, "Gestures", Some(
        "Swipe with three fingers to move between windows and workspaces; swipe up with four fingers for the overview.",
    ));
    gestures.card.set_sensitive(connected);
    gestures.switch(
        "Hot corner",
        Some("Push the pointer into the top-left corner to open the overview"),
        current.hot_corners.unwrap_or(true),
        glib::clone!(
            #[weak]
            app,
            move |on| {
                app.save_niri(|c| c.niri.hot_corners = Some(on));
            }
        ),
    );
    clipboard(app, &page, &cfg);
    page.upcast()
}

fn clipboard(app: &Rc<App>, page: &gtk::Box, cfg: &Config) {
    let group = Group::new(page, "Clipboard History", Some(
        "Press Super+Alt+V to paste something you copied earlier. Copies are kept in memory only, and forgotten when you log out or turn this off. Passwords from password managers are skipped.",
    ));
    let clear = widgets::button("Clear History", &[]);
    clear.set_sensitive(cfg.clipboard.enabled);
    group.switch(
        "Remember copied text and images",
        None,
        cfg.clipboard.enabled,
        glib::clone!(
            #[weak]
            app,
            #[weak]
            clear,
            move |on| {
                app.save(|c| c.clipboard.enabled = on);
                clear.set_sensitive(on);
            }
        ),
    );
    let sizes = [20, 50, 100, 200];
    let labels = ["20", "50", "100", "200"];
    group.dropdown(
        "Copies to keep",
        Some("At most 10 of them are kept as images"),
        &labels,
        widgets::index_of(&sizes, &cfg.clipboard.max_items, 1),
        glib::clone!(
            #[weak]
            app,
            move |i| {
                app.save(|c| c.clipboard.max_items = sizes[i]);
            }
        ),
    );
    clear.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| {
            suave::clipboard::clear(&suave::clipboard::history_dir());
            app.toast("Clipboard history cleared");
        }
    ));
    group.row("Forget everything copied so far", None, &clear);
    widgets::missing_program(&group.outer, "wl-paste", "wl-clipboard", "Clipboard history");
}

/// Saves one niri input option.
fn saver<T: 'static>(app: &Rc<App>, set: fn(&mut NiriSettings, T)) -> impl Fn(T) + 'static {
    let weak = Rc::downgrade(app);
    move |value: T| {
        if let Some(app) = weak.upgrade() {
            app.save_niri(|c| set(&mut c.niri, value));
        }
    }
}

// ---------------------------------------------------------------------------------------
// Keyboard
// ---------------------------------------------------------------------------------------

struct Layouts {
    app: std::rc::Weak<App>,
    list: gtk::Box,
    /// (layout, variant) pairs, in order. The first is the default.
    current: RefCell<Vec<(String, String)>>,
    choices: Rc<Vec<LayoutChoice>>,
    switch: gtk::DropDown,
}

impl Layouts {
    fn save(&self) {
        let current = self.current.borrow().clone();
        if let Some(app) = self.app.upgrade() {
            app.save_niri(|c| {
                c.niri.keyboard.layouts = Some(current.iter().map(|(l, _)| l.clone()).collect());
                c.niri.keyboard.variants = Some(current.iter().map(|(_, v)| v.clone()).collect());
            });
        }
    }

    fn render(self: &Rc<Self>) {
        suave::util::clear_box(&self.list);
        let current = self.current.borrow().clone();
        for (i, (layout, variant)) in current.iter().enumerate() {
            let name = xkb::describe(&self.choices, layout, variant);
            let row = widgets::row_box(&name, (i == 0 && current.len() > 1).then_some("Default"));
            if i > 0 {
                let up = widgets::icon_button("go-up-symbolic", "Move up");
                up.connect_clicked(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_| {
                        this.current.borrow_mut().swap(i, i - 1);
                        this.save();
                        this.render();
                    }
                ));
                row.append(&up);
            }
            if current.len() > 1 {
                let remove = widgets::icon_button("list-remove-symbolic", "Remove");
                remove.connect_clicked(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_| {
                        this.current.borrow_mut().remove(i);
                        this.save();
                        this.render();
                    }
                ));
                row.append(&remove);
            }
            self.list.append(&row);
        }
        if let Some(row) = self.switch.parent() {
            row.set_visible(current.len() > 1);
        }
    }

    fn add_dialog(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else { return };
        let dialog = gtk::Window::builder()
            .transient_for(&app.window)
            .modal(true)
            .title("Add Keyboard Layout")
            .default_width(460)
            .default_height(520)
            .build();
        dialog.set_application(app.window.application().as_ref());
        dialog.add_css_class("suave-app");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
        content.set_margin_top(16);
        content.set_margin_bottom(16);
        content.set_margin_start(16);
        content.set_margin_end(16);
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search languages and layouts"));
        content.append(&search);
        let list = gtk::ListBox::new();
        list.add_css_class("suave-plain");
        list.set_activate_on_single_click(true);
        for choice in self.choices.iter() {
            let label = gtk::Label::new(Some(&choice.description));
            label.set_xalign(0.0);
            list.append(&label);
        }
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_child(Some(&list));
        content.append(&scroll);
        dialog.set_child(Some(&content));

        let choices = self.choices.clone();
        let query = Rc::new(RefCell::new(String::new()));
        let q = query.clone();
        // Every word must appear somewhere ("german no dead" finds "German (no dead keys)").
        list.set_filter_func(move |row| {
            let choice = &choices[row.index() as usize];
            let haystack = format!("{} {} {}", choice.description, choice.layout, choice.variant).to_lowercase();
            q.borrow().split_whitespace().all(|word| haystack.contains(word))
        });
        search.connect_search_changed(glib::clone!(
            #[weak]
            list,
            move |s| {
                query.replace(s.text().to_lowercase());
                list.invalidate_filter();
            }
        ));
        // Enter picks the first match; Escape closes.
        search.connect_activate(glib::clone!(
            #[weak]
            list,
            move |_| {
                let mut i = 0;
                while let Some(row) = list.row_at_index(i) {
                    if row.is_child_visible() {
                        WidgetExt::activate(&row);
                        break;
                    }
                    i += 1;
                }
            }
        ));
        search.connect_stop_search(glib::clone!(
            #[weak]
            dialog,
            move |_| dialog.close()
        ));
        list.connect_row_activated(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            dialog,
            move |_, row| {
                let choice = &this.choices[row.index() as usize];
                let pair = (choice.layout.clone(), choice.variant.clone());
                if !this.current.borrow().contains(&pair) {
                    this.current.borrow_mut().push(pair);
                    this.save();
                    this.render();
                    // Two layouts need a way to switch between them.
                    if this.current.borrow().len() == 2 && this.switch.selected() == 0 {
                        this.switch.set_selected(1);
                    }
                }
                dialog.close();
            }
        ));
        dialog.present();
        search.grab_focus();
    }
}

fn keyboard(app: &Rc<App>, page: &gtk::Box, s: &NiriSettings) -> Group {
    let group = Group::new(page, "Keyboard", None);
    let layouts = s.keyboard.layouts.clone().unwrap_or_else(|| vec!["us".into()]);
    let variants = s.keyboard.variants.clone().unwrap_or_default();
    let current: Vec<(String, String)> = layouts
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.is_empty())
        .map(|(i, l)| (l.clone(), variants.get(i).cloned().unwrap_or_default()))
        .collect();

    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let header = widgets::row_box("Layouts", Some("The first one is used by default"));
    let add = widgets::button("Add…", &[]);
    add.set_valign(gtk::Align::Center);
    header.append(&add);
    group.add(&header);
    group.add(&list);

    let options = s.keyboard.options.clone().unwrap_or_default();
    let switch_labels: Vec<&str> = xkb::SWITCH_OPTIONS.iter().map(|(l, _)| *l).collect();
    let switch_index = xkb::SWITCH_OPTIONS.iter().position(|(_, o)| *o == xkb::switch_option(&options)).unwrap_or(0);
    let save_options = saver(app, |n, v: String| n.keyboard.options = Some(v));
    let switch = group.dropdown("Switch layouts with", None, &switch_labels, switch_index, move |i| {
        let current = Config::load().0.niri.keyboard.options.unwrap_or_else(|| options.clone());
        save_options(xkb::with_switch_option(&current, xkb::SWITCH_OPTIONS[i].1));
    });

    let layouts = Rc::new(Layouts {
        app: Rc::downgrade(app),
        list,
        current: RefCell::new(current),
        choices: Rc::new(xkb::all()),
        switch,
    });
    layouts.render();
    add.connect_clicked(glib::clone!(
        #[weak]
        layouts,
        move |_| layouts.add_dialog()
    ));
    app.keep(layouts);

    group.slider(
        "Repeat delay",
        Some("How long to hold a key before it repeats"),
        (150.0, 1000.0, 10.0),
        s.keyboard.repeat_delay.unwrap_or(600) as f64,
        |v| format!("{v:.0} ms"),
        { let f = saver(app, |n, v: u32| n.keyboard.repeat_delay = Some(v)); move |v: f64| f(v.round() as u32) },
    );
    group.slider(
        "Repeat rate",
        None,
        (5.0, 80.0, 1.0),
        s.keyboard.repeat_rate.unwrap_or(25) as f64,
        |v| format!("{v:.0}/s"),
        { let f = saver(app, |n, v: u32| n.keyboard.repeat_rate = Some(v)); move |v: f64| f(v.round() as u32) },
    );
    group.switch("Num Lock on at login", None, s.keyboard.numlock.unwrap_or(false), saver(app, |n, v| n.keyboard.numlock = Some(v)));
    group
}

// ---------------------------------------------------------------------------------------
// Touchpad and mouse
// ---------------------------------------------------------------------------------------

fn has_device(word: &str) -> Option<bool> {
    let text = std::fs::read_to_string("/proc/bus/input/devices").ok()?;
    Some(text.lines().any(|l| l.starts_with("N: Name=") && l.to_lowercase().contains(word)))
}

fn touchpad(app: &Rc<App>, page: &gtk::Box, s: &NiriSettings) -> Group {
    let note = (has_device("touchpad") == Some(false)).then_some("No touchpad detected right now.");
    let group = Group::new(page, "Touchpad", note);
    let t = &s.touchpad;
    group.switch("Tap to click", Some("Tap with one finger to click, two to right-click"), t.tap.unwrap_or(false), saver(app, |n, v| n.touchpad.tap = Some(v)));
    group.switch("Tap and drag", Some("Tap, then touch again and move to drag"), t.drag.unwrap_or(true), saver(app, |n, v| n.touchpad.drag = Some(v)));
    group.switch("Drag lock", Some("Keep dragging briefly after lifting your finger"), t.drag_lock.unwrap_or(false), saver(app, |n, v| n.touchpad.drag_lock = Some(v)));
    group.switch("Natural scrolling", Some("Content follows your fingers"), t.natural_scroll.unwrap_or(false), saver(app, |n, v| n.touchpad.natural_scroll = Some(v)));
    group.switch("Disable while typing", None, t.dwt.unwrap_or(false), saver(app, |n, v| n.touchpad.dwt = Some(v)));
    group.switch("Disable when a mouse is plugged in", None, t.disabled_on_external_mouse.unwrap_or(false), saver(app, |n, v| n.touchpad.disabled_on_external_mouse = Some(v)));

    const SCROLL: [(&str, &str); 2] = [("two-finger", "Two fingers"), ("edge", "Right edge")];
    let current = t.scroll_method.clone().unwrap_or_else(|| "two-finger".into());
    let save = saver(app, |n, v: String| n.touchpad.scroll_method = Some(v));
    group.dropdown("Scroll with", None, &SCROLL.map(|(_, l)| l), SCROLL.iter().position(|(v, _)| *v == current).unwrap_or(0), move |i| save(SCROLL[i].0.into()));

    const CLICK: [(&str, &str); 2] = [("button-areas", "Bottom corners"), ("clickfinger", "Two-finger press")];
    let current = t.click_method.clone().unwrap_or_else(|| "button-areas".into());
    let save = saver(app, |n, v: String| n.touchpad.click_method = Some(v));
    group.dropdown(
        "Right-click with",
        Some("When pressing the touchpad down"),
        &CLICK.map(|(_, l)| l),
        CLICK.iter().position(|(v, _)| *v == current).unwrap_or(0),
        move |i| save(CLICK[i].0.into()),
    );
    group.slider(
        "Pointer speed",
        None,
        (-1.0, 1.0, 0.05),
        t.accel_speed.unwrap_or(0.0),
        speed_label,
        saver(app, |n, v: f64| n.touchpad.accel_speed = Some((v * 100.0).round() / 100.0)),
    );
    group
}

fn mouse(app: &Rc<App>, page: &gtk::Box, s: &NiriSettings) -> Group {
    let group = Group::new(page, "Mouse", None);
    let m = &s.mouse;
    group.switch("Natural scrolling", Some("Content moves the way the wheel turns"), m.natural_scroll.unwrap_or(false), saver(app, |n, v| n.mouse.natural_scroll = Some(v)));
    group.switch("Left-handed", Some("Swap the left and right buttons"), m.left_handed.unwrap_or(false), saver(app, |n, v| n.mouse.left_handed = Some(v)));
    group.slider(
        "Pointer speed",
        None,
        (-1.0, 1.0, 0.05),
        m.accel_speed.unwrap_or(0.0),
        speed_label,
        saver(app, |n, v: f64| n.mouse.accel_speed = Some((v * 100.0).round() / 100.0)),
    );
    const PROFILES: [(&str, &str); 2] = [("adaptive", "On"), ("flat", "Off")];
    let current = m.accel_profile.clone().unwrap_or_else(|| "adaptive".into());
    let save = saver(app, |n, v: String| n.mouse.accel_profile = Some(v));
    group.dropdown(
        "Acceleration",
        Some("Fast movements move the pointer further"),
        &PROFILES.map(|(_, l)| l),
        PROFILES.iter().position(|(v, _)| *v == current).unwrap_or(0),
        move |i| save(PROFILES[i].0.into()),
    );
    group
}

fn speed_label(v: f64) -> String {
    match v {
        v if v.abs() < 0.025 => "Default".into(),
        v => format!("{:+.0}%", v * 100.0),
    }
}
