// SPDX-License-Identifier: GPL-3.0-or-later
//! Display & Appearance: screens (resolution, scale, rotation, layout), desktop background,
//! night light, dock and colors.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use suave::color::Rgb;
use suave::config::{BackgroundFit, BackgroundMode, Config, DockPosition, NightLightSchedule, OutputSettings};
use suave::niri::{self, Mode, Output};
use suave::niri_config;

use crate::appearance::ColorEditor;
use crate::widgets::{self, Group};
use crate::{App, Page};

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Display.title());
    let cfg = Config::load().0;
    displays(app, &page);
    background(app, &page, &cfg);
    night_light(app, &page, &cfg);
    dock(app, &page, &cfg);

    let colors = Group::new(&page, "Colors", Some("Colors of the dock, menus, panels and this window."));
    let editor = ColorEditor::new(app);
    colors.add(&editor.widget);
    app.keep(editor);
    page.upcast()
}

// ---------------------------------------------------------------------------------------
// Displays
// ---------------------------------------------------------------------------------------

const SCALES: [f64; 9] = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 3.0];
const TRANSFORMS: [(&str, &str); 8] = [
    ("normal", "Normal"),
    ("90", "90°"),
    ("180", "180°"),
    ("270", "270°"),
    ("flipped", "Flipped"),
    ("flipped-90", "Flipped, 90°"),
    ("flipped-180", "Flipped, 180°"),
    ("flipped-270", "Flipped, 270°"),
];

struct OutputUi {
    name: String,
    enabled: gtk::Switch,
    resolution: gtk::DropDown,
    resolutions: Vec<(u32, u32)>,
    rate: gtk::DropDown,
    rates: RefCell<Vec<f64>>,
    scale: gtk::DropDown,
    scales: Vec<f64>,
    rotation: gtk::DropDown,
    x: gtk::SpinButton,
    y: gtk::SpinButton,
    vrr: Option<gtk::Switch>,
    modes: Vec<Mode>,
}

impl OutputUi {
    fn settings(&self, with_position: bool) -> OutputSettings {
        let (w, h) = self.resolutions.get(self.resolution.selected() as usize).copied().unwrap_or_default();
        let refresh = self.rates.borrow().get(self.rate.selected() as usize).copied().unwrap_or(60.0);
        OutputSettings {
            enabled: Some(self.enabled.is_active()),
            mode: (w > 0).then_some((w, h, refresh)),
            scale: self.scales.get(self.scale.selected() as usize).copied(),
            transform: TRANSFORMS.get(self.rotation.selected() as usize).map(|(t, _)| t.to_string()),
            position: with_position.then(|| (self.x.value() as i32, self.y.value() as i32)),
            vrr: self.vrr.as_ref().map(|s| s.is_active()),
        }
    }

    fn update_rates(&self, keep: Option<f64>) {
        let Some(&(w, h)) = self.resolutions.get(self.resolution.selected() as usize) else { return };
        let mut rates: Vec<f64> = self.modes.iter().filter(|m| m.width == w && m.height == h).map(|m| m.refresh).collect();
        rates.sort_by(|a, b| b.total_cmp(a));
        rates.dedup_by(|a, b| (*a - *b).abs() < 0.001);
        let labels: Vec<String> = rates.iter().map(|r| format!("{r:.2} Hz")).collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let selected = keep
            .and_then(|k| rates.iter().position(|r| (r - k).abs() < 0.01))
            .unwrap_or(0);
        self.rate.set_model(Some(&gtk::StringList::new(&labels)));
        self.rate.set_selected(selected as u32);
        self.rates.replace(rates);
    }
}

fn displays(app: &Rc<App>, page: &gtk::Box) {
    let title = gtk::Label::new(Some("Displays"));
    title.add_css_class("suave-group-title");
    title.set_xalign(0.0);
    page.append(&title);
    let connected = widgets::niri_connection(app, page);

    let outputs = match niri::outputs() {
        Ok(o) if !o.is_empty() => o,
        Ok(_) => return page.append(&widgets::dim_label("niri reports no displays.")),
        Err(e) => return page.append(&widgets::dim_label(&format!("Couldn't read displays from niri: {e}"))),
    };
    let multi = outputs.len() > 1;
    let mut uis = Vec::new();
    for output in &outputs {
        uis.push(output_group(page, output, multi, connected));
    }
    let uis = Rc::new(uis);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let reset = widgets::button("Use niri's _Defaults", &[]);
    reset.set_tooltip_text(Some("Forget the display settings made here"));
    let apply = widgets::button("_Apply", &["suave-suggested"]);
    buttons.append(&reset);
    buttons.append(&apply);
    buttons.set_sensitive(connected);
    page.append(&buttons);

    apply.connect_clicked(glib::clone!(
        #[weak]
        app,
        #[strong]
        uis,
        move |_| {
            let new: BTreeMap<String, OutputSettings> =
                uis.iter().map(|ui| (ui.name.clone(), ui.settings(multi))).collect();
            if !new.values().any(|o| o.enabled == Some(true)) {
                app.toast("At least one display has to stay on.");
                return;
            }
            apply_outputs(&app, Some(new));
        }
    ));
    reset.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| apply_outputs(&app, None)
    ));
}

/// Saves new output settings (`None` = forget ours) and asks whether to keep them.
fn apply_outputs(app: &Rc<App>, new: Option<BTreeMap<String, OutputSettings>>) {
    let previous_kdl = niri_config::read_raw();
    let previous = Config::load().0.niri.outputs;
    if !app.save_niri(|c| c.niri.outputs = new.unwrap_or_default()) {
        return;
    }
    widgets::confirm_with_timeout(app, "Keep these display settings?", 15, glib::clone!(
        #[weak]
        app,
        move |keep| {
            if !keep {
                Config::update(|c| c.niri.outputs = previous.clone());
                if let Some(text) = &previous_kdl
                    && let Err(e) = niri_config::write_raw(text)
                {
                    app.toast(&e);
                }
            }
            // Give niri a moment to apply, then show what it actually did.
            glib::timeout_add_local_once(std::time::Duration::from_millis(800), glib::clone!(
                #[weak]
                app,
                move || app.rebuild()
            ));
        }
    ));
}

fn output_group(page: &gtk::Box, o: &Output, multi: bool, connected: bool) -> Rc<OutputUi> {
    let group = Group::new(page, "", None);
    group.card.set_sensitive(connected);
    let header = widgets::row_box(&o.description, Some(&o.name));
    let enabled = gtk::Switch::new();
    enabled.set_active(o.logical.is_some());
    enabled.set_valign(gtk::Align::Center);
    enabled.set_tooltip_text(Some("Display on"));
    header.append(&enabled);
    group.add(&header);

    let current = o.current_mode.and_then(|i| o.modes.get(i)).or_else(|| o.modes.iter().find(|m| m.preferred)).or(o.modes.first());
    let mut resolutions: Vec<(u32, u32)> = Vec::new();
    for m in &o.modes {
        if !resolutions.contains(&(m.width, m.height)) {
            resolutions.push((m.width, m.height));
        }
    }
    resolutions.sort_by_key(|(w, h)| std::cmp::Reverse(w * h));
    let preferred = o.modes.iter().find(|m| m.preferred);
    let res_labels: Vec<String> = resolutions
        .iter()
        .map(|&(w, h)| {
            let star = preferred.is_some_and(|p| (p.width, p.height) == (w, h));
            format!("{w} × {h}{}", if star { " (recommended)" } else { "" })
        })
        .collect();
    let res_labels: Vec<&str> = res_labels.iter().map(String::as_str).collect();
    let res_index = current.map_or(0, |c| widgets::index_of(&resolutions, &(c.width, c.height), 0));
    let resolution = widgets::dropdown(&res_labels, res_index);
    group.row("Resolution", None, &resolution);

    let rate = gtk::DropDown::from_strings(&[]);
    group.row("Refresh rate", None, &rate);

    let current_scale = o.logical.as_ref().map_or(1.0, |l| l.scale);
    let mut scales = SCALES.to_vec();
    if !scales.iter().any(|s| (s - current_scale).abs() < 0.001) {
        scales.push(current_scale);
        scales.sort_by(f64::total_cmp);
    }
    let scale_labels: Vec<String> = scales.iter().map(|s| format!("{:.0}%", s * 100.0)).collect();
    let scale_labels: Vec<&str> = scale_labels.iter().map(String::as_str).collect();
    let scale_index = scales.iter().position(|s| (s - current_scale).abs() < 0.001).unwrap_or(1);
    let scale = widgets::dropdown(&scale_labels, scale_index);
    group.row("Scale", Some("Makes everything on this screen bigger or smaller"), &scale);

    let transform = o.logical.as_ref().map_or_else(|| "normal".to_string(), |l| niri_config::transform_from_ipc(&l.transform));
    let rot_labels: Vec<&str> = TRANSFORMS.iter().map(|(_, l)| *l).collect();
    let rot_index = TRANSFORMS.iter().position(|(t, _)| *t == transform).unwrap_or(0);
    let rotation = widgets::dropdown(&rot_labels, rot_index);
    group.row("Rotation", None, &rotation);

    let (lx, ly) = o.logical.as_ref().map_or((0, 0), |l| (l.x, l.y));
    let x = gtk::SpinButton::with_range(-32768.0, 32767.0, 1.0);
    x.set_value(lx as f64);
    let y = gtk::SpinButton::with_range(-32768.0, 32767.0, 1.0);
    y.set_value(ly as f64);
    if multi {
        let pos = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        pos.append(&gtk::Label::new(Some("x")));
        pos.append(&x);
        pos.append(&gtk::Label::new(Some("y")));
        pos.append(&y);
        group.row("Position", Some("Top-left corner in the combined desktop, in scaled pixels"), &pos);
    }

    let vrr = o.vrr_supported.then(|| {
        group.switch("Variable refresh rate", Some("Smoother games and video on supported screens"), o.vrr_enabled, |_| {})
    });

    let ui = Rc::new(OutputUi {
        name: o.name.clone(),
        enabled: enabled.clone(),
        resolution,
        resolutions,
        rate,
        rates: RefCell::default(),
        scale,
        scales,
        rotation,
        x,
        y,
        vrr,
        modes: o.modes.clone(),
    });
    ui.update_rates(current.map(|c| c.refresh));
    let weak = Rc::downgrade(&ui);
    ui.resolution.connect_selected_notify(move |_| {
        if let Some(ui) = weak.upgrade() {
            let keep = ui.rates.borrow().get(ui.rate.selected() as usize).copied();
            ui.update_rates(keep);
        }
    });
    // Rows other than the on/off switch only matter while the display is on.
    let rows: Vec<gtk::Widget> = {
        let mut v = Vec::new();
        let mut child = group.card.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            if c != header.clone().upcast::<gtk::Widget>() {
                v.push(c);
            }
        }
        v
    };
    let set_rows = move |on: bool| rows.iter().for_each(|r| r.set_sensitive(on));
    set_rows(enabled.is_active());
    enabled.connect_active_notify(move |s| set_rows(s.is_active()));
    ui
}

// ---------------------------------------------------------------------------------------
// Background
// ---------------------------------------------------------------------------------------

fn background(app: &Rc<App>, page: &gtk::Box, cfg: &Config) {
    let group = Group::new(page, "Background", None);
    widgets::missing_program(&group.outer, "swaybg", "swaybg", "The desktop background");
    let bg = cfg.background.clone();

    let image_rows: Rc<RefCell<Vec<gtk::Widget>>> = Rc::default();
    let mode = group.dropdown(
        "Show",
        None,
        &["A solid color", "A picture"],
        if bg.mode == BackgroundMode::Image { 1 } else { 0 },
        glib::clone!(
            #[weak]
            app,
            #[strong]
            image_rows,
            move |i| {
                let mode = if i == 1 { BackgroundMode::Image } else { BackgroundMode::Color };
                image_rows.borrow().iter().for_each(|r| r.set_visible(i == 1));
                app.save(|c| c.background.mode = mode);
            }
        ),
    );
    let _ = mode;

    let color = gtk::ColorDialogButton::new(Some(gtk::ColorDialog::builder().with_alpha(false).build()));
    if let Ok(rgba) = gdk::RGBA::parse(&bg.color) {
        color.set_rgba(&rgba);
    }
    color.connect_rgba_notify(glib::clone!(
        #[weak]
        app,
        move |b| {
            let c = b.rgba();
            let hex = Rgb::new(c.red() as f64, c.green() as f64, c.blue() as f64).to_hex();
            app.save(|cfg| cfg.background.color = hex);
        }
    ));
    group.row("Color", Some("Also fills the space around pictures that don't cover the screen"), &color);

    let file_label = gtk::Label::new(Some(&file_name(&bg.image)));
    file_label.add_css_class("suave-dim");
    file_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    file_label.set_max_width_chars(28);
    let choose = widgets::button("Choose…", &[]);
    let picker = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    picker.append(&file_label);
    picker.append(&choose);
    let picture_row = group.row("Picture", None, &picker);
    choose.connect_clicked(glib::clone!(
        #[weak]
        app,
        #[weak]
        file_label,
        move |_| {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("Pictures"));
            filter.add_pixbuf_formats();
            for ext in ["png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff"] {
                filter.add_suffix(ext);
            }
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dialog = gtk::FileDialog::builder().title("Choose a Background Picture").filters(&filters).modal(true).build();
            let current = Config::load().0.background.image;
            if let Some(dir) = std::path::Path::new(&current).parent().filter(|d| d.is_dir()) {
                dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
            } else if let Some(pictures) = glib::user_special_dir(glib::UserDirectory::Pictures) {
                dialog.set_initial_folder(Some(&gio::File::for_path(pictures)));
            }
            dialog.open(Some(&app.window), gio::Cancellable::NONE, glib::clone!(
                #[weak]
                app,
                #[weak]
                file_label,
                move |result| {
                    let Ok(file) = result else { return };
                    let Some(path) = file.path() else { return };
                    let path = path.to_string_lossy().into_owned();
                    file_label.set_text(&file_name(&path));
                    app.save(|c| {
                        c.background.image = path;
                        c.background.mode = BackgroundMode::Image;
                    });
                }
            ));
        }
    ));

    let fit_labels: Vec<&str> = BackgroundFit::ALL.iter().map(|f| f.label()).collect();
    let fit_row = {
        let dd = widgets::dropdown(&fit_labels, widgets::index_of(&BackgroundFit::ALL, &bg.fit, 0));
        dd.connect_selected_notify(glib::clone!(
            #[weak]
            app,
            move |d| {
                let fit = BackgroundFit::ALL.get(d.selected() as usize).copied().unwrap_or_default();
                app.save(|c| c.background.fit = fit);
            }
        ));
        group.row("Fit", None, &dd)
    };
    for row in [&picture_row, &fit_row] {
        row.set_visible(bg.mode == BackgroundMode::Image);
        image_rows.borrow_mut().push(row.clone().upcast());
    }
}

fn file_name(path: &str) -> String {
    if path.is_empty() {
        return "None".into();
    }
    std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------------------------------
// Night light
// ---------------------------------------------------------------------------------------

fn night_light(app: &Rc<App>, page: &gtk::Box, cfg: &Config) {
    let group = Group::new(page, "Night Light", Some("Warmer colors that are easier on the eyes at night."));
    widgets::missing_program(&group.outer, "wlsunset", "wlsunset", "Night light");
    let nl = cfg.night_light.clone();

    let dependent: Rc<RefCell<Vec<gtk::Widget>>> = Rc::default();
    let schedule_rows: Rc<RefCell<Vec<gtk::Widget>>> = Rc::default();
    let enabled = group.switch("Night light", None, nl.enabled, glib::clone!(
        #[weak]
        app,
        #[strong]
        dependent,
        move |on| {
            dependent.borrow().iter().for_each(|w| w.set_sensitive(on));
            app.save(|c| c.night_light.enabled = on);
        }
    ));

    group.slider(
        "Color temperature",
        Some("Lower is warmer"),
        (2500.0, 6000.0, 100.0),
        nl.temperature as f64,
        |v| format!("{:.0} K", v),
        glib::clone!(
            #[weak]
            app,
            move |v| {
                app.save(|c| c.night_light.temperature = v.round() as u32);
            }
        ),
    );
    let schedule = group.dropdown(
        "Schedule",
        None,
        &["Always on", "Between set times"],
        if nl.schedule == NightLightSchedule::Always { 0 } else { 1 },
        glib::clone!(
            #[weak]
            app,
            #[strong]
            schedule_rows,
            move |i| {
                schedule_rows.borrow().iter().for_each(|w| w.set_visible(i == 1));
                let s = if i == 0 { NightLightSchedule::Always } else { NightLightSchedule::Custom };
                app.save(|c| c.night_light.schedule = s);
            }
        ),
    );
    let _ = schedule;
    let from = time_picker(&nl.start, glib::clone!(
        #[weak]
        app,
        move |t| {
            app.save(|c| c.night_light.start = t);
        }
    ));
    let to = time_picker(&nl.end, glib::clone!(
        #[weak]
        app,
        move |t| {
            app.save(|c| c.night_light.end = t);
        }
    ));
    let from_row = group.row("Turns on at", None, &from);
    let to_row = group.row("Turns off at", None, &to);
    for row in [&from_row, &to_row] {
        row.set_visible(nl.schedule == NightLightSchedule::Custom);
        schedule_rows.borrow_mut().push(row.clone().upcast());
    }
    // Everything after the switch row depends on it.
    let mut child = group.card.first_child();
    let mut first = true;
    while let Some(c) = child {
        child = c.next_sibling();
        if first {
            first = false;
            continue;
        }
        dependent.borrow_mut().push(c);
    }
    dependent.borrow().iter().for_each(|w| w.set_sensitive(enabled.is_active()));
}

/// Hour and minute spin buttons. `changed` gets "HH:MM".
fn time_picker(value: &str, changed: impl Fn(String) + 'static) -> gtk::Box {
    let (h, m) = value.split_once(':').map_or((20, 0), |(h, m)| (h.parse().unwrap_or(20), m.parse().unwrap_or(0)));
    let hour = gtk::SpinButton::with_range(0.0, 23.0, 1.0);
    hour.set_value(h as f64);
    hour.set_wrap(true);
    let minute = gtk::SpinButton::with_range(0.0, 59.0, 5.0);
    minute.set_value(m as f64);
    minute.set_wrap(true);
    for spin in [&hour, &minute] {
        spin.connect_output(|s| {
            s.set_text(&format!("{:02}", s.value() as u32));
            glib::Propagation::Stop
        });
    }
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    b.append(&hour);
    b.append(&gtk::Label::new(Some(":")));
    b.append(&minute);
    let changed = Rc::new(changed);
    for spin in [&hour, &minute] {
        let (hour, minute, changed) = (hour.clone(), minute.clone(), changed.clone());
        spin.connect_value_changed(move |_| {
            changed(format!("{:02}:{:02}", hour.value() as u32, minute.value() as u32));
        });
    }
    b
}

// ---------------------------------------------------------------------------------------
// Dock
// ---------------------------------------------------------------------------------------

fn dock(app: &Rc<App>, page: &gtk::Box, cfg: &Config) {
    let group = Group::new(page, "Dock", None);
    let d = cfg.dock.clone();
    let labels: Vec<&str> = DockPosition::ALL.iter().map(|p| p.label()).collect();
    group.dropdown(
        "Position",
        None,
        &labels,
        widgets::index_of(&DockPosition::ALL, &d.position, 0),
        glib::clone!(
            #[weak]
            app,
            move |i| {
                let p = DockPosition::ALL[i];
                app.save(|c| c.dock.position = p);
            }
        ),
    );
    let screens: Vec<String> = gtk::gdk::Display::default().map_or_else(Vec::new, |d| {
        let list = d.monitors();
        (0..list.n_items()).filter_map(|i| list.item(i).and_downcast::<gtk::gdk::Monitor>()?.connector().map(Into::into)).collect()
    });
    if screens.len() > 1 || !d.screen.is_empty() {
        let mut values = vec![String::new()];
        values.extend(screens);
        if !values.contains(&d.screen) {
            values.push(d.screen.clone());
        }
        let labels: Vec<&str> = values.iter().map(|v| if v.is_empty() { "All screens" } else { v.as_str() }).collect();
        let selected = widgets::index_of(&values, &d.screen, 0);
        let chosen = values.clone();
        group.dropdown(
            "Show on",
            None,
            &labels,
            selected,
            glib::clone!(
                #[weak]
                app,
                move |i| {
                    let screen = chosen.get(i).cloned().unwrap_or_default();
                    app.save(|c| c.dock.screen = screen);
                }
            ),
        );
    }
    group.slider(
        "Icon size",
        None,
        (24.0, 64.0, 2.0),
        d.icon_size as f64,
        |v| format!("{v:.0} px"),
        glib::clone!(
            #[weak]
            app,
            move |v| {
                app.save(|c| c.dock.icon_size = v.round() as i32);
            }
        ),
    );
    group.switch("Show clock", None, d.show_clock, glib::clone!(
        #[weak]
        app,
        move |on| {
            app.save(|c| c.dock.show_clock = on);
        }
    ));
    group.switch("Show status icons", Some("Network, Bluetooth, volume and battery; click them for the control center"), d.show_status, glib::clone!(
        #[weak]
        app,
        move |on| {
            app.save(|c| c.dock.show_status = on);
        }
    ));
    group.switch("Show system tray", Some("Icons that apps like Discord or Steam add while they run"), d.show_tray, glib::clone!(
        #[weak]
        app,
        move |on| {
            app.save(|c| c.dock.show_tray = on);
        }
    ));
    group.switch("Show workspaces", Some("A dot for each workspace; click one to go there, or scroll over them"), d.show_workspaces, glib::clone!(
        #[weak]
        app,
        move |on| {
            app.save(|c| c.dock.show_workspaces = on);
        }
    ));
    group.switch(
        "Hide automatically",
        Some("Windows get the whole screen; move the pointer to the screen edge to bring the dock back"),
        d.auto_hide,
        glib::clone!(
            #[weak]
            app,
            move |on| {
                app.save(|c| c.dock.auto_hide = on);
            }
        ),
    );
}
