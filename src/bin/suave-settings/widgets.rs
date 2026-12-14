// SPDX-License-Identifier: GPL-3.0-or-later
//! Building blocks for settings pages: titled groups of rows inside cards.

use gtk::glib;
use gtk::prelude::*;
use std::rc::Rc;

use suave::niri_config::{self, Status};

use crate::App;

/// A page's content box with its title.
pub fn page(title: &str) -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(20);
    content.set_margin_bottom(28);
    content.set_margin_start(28);
    content.set_margin_end(28);
    let heading = gtk::Label::new(Some(title));
    heading.add_css_class("suave-page-title");
    heading.set_xalign(0.0);
    heading.set_margin_bottom(4);
    content.append(&heading);
    content
}

/// A group: a bold title, optional description and a card that holds rows.
pub struct Group {
    pub outer: gtk::Box,
    pub card: gtk::Box,
    rows: std::cell::Cell<usize>,
}

impl Group {
    pub fn new(parent: &gtk::Box, title: &str, description: Option<&str>) -> Group {
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 6);
        if !title.is_empty() {
            let label = gtk::Label::new(Some(title));
            label.add_css_class("suave-group-title");
            label.set_xalign(0.0);
            outer.append(&label);
        }
        if let Some(text) = description {
            outer.append(&dim_label(text));
        }
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("suave-card");
        outer.append(&card);
        parent.append(&outer);
        Group { outer, card, rows: std::cell::Cell::new(0) }
    }

    /// Adds a full-width widget as a row.
    pub fn add(&self, widget: &impl IsA<gtk::Widget>) {
        if self.rows.get() > 0 {
            self.card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        self.rows.set(self.rows.get() + 1);
        self.card.append(widget);
    }

    /// A row with a title, optional subtitle and a control on the right.
    pub fn row(&self, title: &str, subtitle: Option<&str>, control: &impl IsA<gtk::Widget>) -> gtk::Box {
        let row = row_box(title, subtitle);
        control.set_valign(gtk::Align::Center);
        row.append(control);
        self.add(&row);
        row
    }

    pub fn switch(&self, title: &str, subtitle: Option<&str>, active: bool, changed: impl Fn(bool) + 'static) -> gtk::Switch {
        let switch = gtk::Switch::new();
        switch.update_property(&[gtk::accessible::Property::Label(title)]);
        switch.set_active(active);
        switch.connect_active_notify(move |s| changed(s.is_active()));
        self.row(title, subtitle, &switch);
        switch
    }

    /// A drop-down of labels; `changed` gets the selected index.
    pub fn dropdown(
        &self,
        title: &str,
        subtitle: Option<&str>,
        options: &[&str],
        selected: usize,
        changed: impl Fn(usize) + 'static,
    ) -> gtk::DropDown {
        let dd = dropdown(options, selected);
        dd.connect_selected_notify(move |d| {
            if d.selected() != gtk::INVALID_LIST_POSITION {
                changed(d.selected() as usize);
            }
        });
        self.row(title, subtitle, &dd);
        dd
    }

    /// A slider with a value label. `changed` is throttled while dragging.
    #[allow(clippy::too_many_arguments)]
    pub fn slider(
        &self,
        title: &str,
        subtitle: Option<&str>,
        range: (f64, f64, f64),
        value: f64,
        format: impl Fn(f64) -> String + 'static,
        changed: impl Fn(f64) + 'static,
    ) -> gtk::Scale {
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, range.0, range.1, range.2);
        scale.set_value(value);
        scale.set_draw_value(false);
        scale.set_width_request(220);
        let label = gtk::Label::new(Some(&format(value)));
        label.add_css_class("suave-dim");
        label.set_width_chars(7);
        label.set_xalign(1.0);
        let throttle = suave::util::Throttle::new(250, changed);
        scale.connect_value_changed(glib::clone!(
            #[weak]
            label,
            move |s| {
                label.set_text(&format(s.value()));
                throttle.push(s.value());
            }
        ));
        let control = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        control.append(&scale);
        control.append(&label);
        self.row(title, subtitle, &control);
        scale
    }

    pub fn set_visible(&self, visible: bool) {
        self.outer.set_visible(visible);
    }
}

pub fn row_box(title: &str, subtitle: Option<&str>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("suave-row");
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let t = gtk::Label::new(Some(title));
    t.set_xalign(0.0);
    t.set_wrap(true);
    text.append(&t);
    if let Some(sub) = subtitle {
        let s = dim_label(sub);
        s.add_css_class("suave-small");
        text.append(&s);
    }
    row.append(&text);
    row
}

pub fn dim_label(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("suave-dim");
    l.set_wrap(true);
    l.set_xalign(0.0);
    l
}

pub fn dropdown(options: &[&str], selected: usize) -> gtk::DropDown {
    let dd = gtk::DropDown::from_strings(options);
    dd.set_selected(selected.min(options.len().saturating_sub(1)) as u32);
    dd
}

/// A text button; an underscore marks its Alt+letter shortcut ("_Apply").
pub fn button(label: &str, classes: &[&str]) -> gtk::Button {
    let b = gtk::Button::with_mnemonic(label);
    for c in classes {
        b.add_css_class(c);
    }
    b
}

/// A flat icon-only button; `label` is its tooltip and its name for screen readers.
pub fn icon_button(icon: &str, label: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("suave-flat");
    b.set_tooltip_text(Some(label));
    b.update_property(&[gtk::accessible::Property::Label(label)]);
    b.set_valign(gtk::Align::Center);
    b
}

/// A highlighted note with an optional button.
/// A button label and what it does.
pub type BannerAction<'a> = (&'a str, Box<dyn Fn()>);

pub fn banner(text: &str, action: Option<BannerAction>) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    b.add_css_class("suave-banner");
    let label = gtk::Label::new(Some(text));
    label.set_wrap(true);
    label.set_xalign(0.0);
    label.set_hexpand(true);
    b.append(&label);
    if let Some((title, f)) = action {
        let btn = button(title, &["suave-suggested"]);
        btn.set_valign(gtk::Align::Center);
        btn.connect_clicked(move |_| f());
        b.append(&btn);
    }
    b
}

/// A warning line shown when a helper program is missing.
pub fn missing_program(parent: &gtk::Box, program: &str, package: &str, feature: &str) {
    if suave::have_program(program) {
        return;
    }
    let l = gtk::Label::new(Some(&format!(
        "⚠ {feature} needs {program}, which isn't installed (package \"{package}\")."
    )));
    l.add_css_class("suave-warning");
    l.set_wrap(true);
    l.set_xalign(0.0);
    parent.append(&l);
}

/// Shows why niri options can't be changed yet, with a Connect button. Returns whether
/// Suave Settings can write niri settings.
pub fn niri_connection(app: &Rc<App>, parent: &gtk::Box) -> bool {
    match niri_config::status() {
        Status::Connected => true,
        Status::Error(e) => {
            parent.append(&banner(&format!("Can't use niri's config: {e}"), None));
            false
        }
        status => {
            let path = niri_config::config_path();
            let what = if status == Status::NoConfig {
                format!("niri has no config file yet. Suave Settings will create {} from niri's default config", path.display())
            } else {
                format!("Suave Settings will add one line to {} (a backup is saved first)", path.display())
            };
            let text = format!(
                "To change display, input and keyboard-shortcut options, {what}. Options it manages are moved into suave.kdl, keeping their current values."
            );
            let weak = Rc::downgrade(app);
            parent.append(&banner(
                &text,
                Some((
                    "_Connect",
                    Box::new(move || {
                        let Some(app) = weak.upgrade() else { return };
                        let mut result = None;
                        app.save(|cfg| result = Some(niri_config::connect(cfg)));
                        match result {
                            Some(Ok(backup)) => {
                                app.toast(&format!("Connected to niri's config. Backup saved as {}.", backup.display()));
                                app.rebuild();
                            }
                            Some(Err(e)) => app.toast(&e),
                            None => {}
                        }
                    }),
                )),
            ));
            false
        }
    }
}

/// A small modal window for questions. It has no title bar: the content says it all.
pub fn dialog_window(app: &Rc<App>, title: &str) -> gtk::Window {
    let dialog = gtk::Window::builder()
        .transient_for(&app.window)
        .modal(true)
        .title(title)
        .resizable(false)
        .decorated(false)
        .build();
    // Belong to the app, so the dock groups it with the main window.
    dialog.set_application(app.window.application().as_ref());
    dialog.add_css_class("suave-app");
    dialog.add_css_class("suave-dialog");
    let escape = gtk::EventControllerKey::new();
    escape.connect_key_pressed(glib::clone!(
        #[weak]
        dialog,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                dialog.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    ));
    dialog.add_controller(escape);
    dialog
}

/// Asks a yes/no question with a countdown; calls `done(true)` to keep.
pub fn confirm_with_timeout(app: &Rc<App>, title: &str, seconds: u32, done: impl Fn(bool) + 'static) {
    let dialog = dialog_window(app, title);
    dialog.set_deletable(false);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    content.set_margin_top(20);
    content.set_margin_bottom(20);
    content.set_margin_start(24);
    content.set_margin_end(24);
    let heading = gtk::Label::new(Some(title));
    heading.add_css_class("suave-title");
    let countdown = dim_label("");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let revert = button("_Revert", &[]);
    let keep = button("_Keep Changes", &["suave-suggested"]);
    buttons.append(&revert);
    buttons.append(&keep);
    content.append(&heading);
    content.append(&countdown);
    content.append(&buttons);
    dialog.set_child(Some(&content));

    let done = Rc::new(done);
    let finished = Rc::new(std::cell::Cell::new(false));
    let finish = {
        let dialog = dialog.clone();
        let finished = finished.clone();
        let done = done.clone();
        Rc::new(move |keep: bool| {
            if !finished.replace(true) {
                dialog.destroy();
                done(keep);
            }
        })
    };
    let f = finish.clone();
    keep.connect_clicked(move |_| f(true));
    let f = finish.clone();
    revert.connect_clicked(move |_| f(false));

    let left = Rc::new(std::cell::Cell::new(seconds));
    let set_text = {
        let countdown = countdown.clone();
        move |n: u32| countdown.set_text(&format!("The previous settings come back in {n} seconds."))
    };
    set_text(seconds);
    glib::timeout_add_seconds_local(1, move || {
        if finished.get() {
            return glib::ControlFlow::Break;
        }
        let n = left.get().saturating_sub(1);
        left.set(n);
        if n == 0 {
            finish(false);
            return glib::ControlFlow::Break;
        }
        set_text(n);
        glib::ControlFlow::Continue
    });
    dialog.present();
    keep.grab_focus();
}

/// Asks for a single line of text (e.g. a password).
pub fn ask_text(
    app: &Rc<App>,
    title: &str,
    message: &str,
    secret: bool,
    ok_label: &str,
    done: impl Fn(Option<String>) + 'static,
) -> gtk::Window {
    let dialog = dialog_window(app, title);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(20);
    content.set_margin_bottom(20);
    content.set_margin_start(24);
    content.set_margin_end(24);
    content.set_width_request(360);
    let heading = gtk::Label::new(Some(title));
    heading.add_css_class("suave-title");
    heading.set_xalign(0.0);
    content.append(&heading);
    if !message.is_empty() {
        content.append(&dim_label(message));
    }
    let entry = if secret {
        let e = gtk::PasswordEntry::new();
        e.set_show_peek_icon(true);
        e.upcast::<gtk::Widget>()
    } else {
        gtk::Entry::new().upcast::<gtk::Widget>()
    };
    content.append(&entry);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = button("Cancel", &[]);
    let ok = button(ok_label, &["suave-suggested"]);
    buttons.append(&cancel);
    buttons.append(&ok);
    content.append(&buttons);
    dialog.set_child(Some(&content));

    let done = Rc::new(done);
    let answered = Rc::new(std::cell::Cell::new(false));
    let text_of = {
        let entry = entry.clone();
        move || entry.dynamic_cast_ref::<gtk::Editable>().map(|e| e.text().to_string()).unwrap_or_default()
    };
    let submit = {
        let dialog = dialog.clone();
        let done = done.clone();
        let answered = answered.clone();
        Rc::new(move |value: Option<String>| {
            if !answered.replace(true) {
                done(value);
            }
            dialog.destroy();
        })
    };
    let s = submit.clone();
    let t = text_of.clone();
    ok.connect_clicked(move |_| s(Some(t())));
    let s = submit.clone();
    cancel.connect_clicked(move |_| s(None));
    if let Some(e) = entry.dynamic_cast_ref::<gtk::PasswordEntry>() {
        let s = submit.clone();
        let t = text_of.clone();
        e.connect_activate(move |_| s(Some(t())));
    } else if let Some(e) = entry.dynamic_cast_ref::<gtk::Entry>() {
        let s = submit.clone();
        let t = text_of.clone();
        e.connect_activate(move |_| s(Some(t())));
    }
    let s = submit.clone();
    dialog.connect_close_request(move |_| {
        s(None);
        glib::Propagation::Proceed
    });
    dialog.present();
    entry.grab_focus();
    dialog
}

/// A message with two buttons; `done(true)` when the first (affirmative) one is pressed.
pub fn ask_yes_no(app: &Rc<App>, title: &str, message: &str, yes: &str, no: &str, done: impl Fn(bool) + 'static) -> gtk::Window {
    let dialog = dialog_window(app, title);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(20);
    content.set_margin_bottom(20);
    content.set_margin_start(24);
    content.set_margin_end(24);
    content.set_width_request(340);
    let heading = gtk::Label::new(Some(title));
    heading.add_css_class("suave-title");
    heading.set_xalign(0.0);
    content.append(&heading);
    let msg = gtk::Label::new(Some(message));
    msg.set_wrap(true);
    msg.set_xalign(0.0);
    content.append(&msg);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let no_btn = button(no, &[]);
    let yes_btn = button(yes, &["suave-suggested"]);
    buttons.append(&no_btn);
    buttons.append(&yes_btn);
    content.append(&buttons);
    dialog.set_child(Some(&content));

    let answered = Rc::new(std::cell::Cell::new(false));
    let done = Rc::new(done);
    let answer = {
        let dialog = dialog.clone();
        let answered = answered.clone();
        Rc::new(move |v: bool| {
            if !answered.replace(true) {
                done(v);
            }
            dialog.destroy();
        })
    };
    let a = answer.clone();
    yes_btn.connect_clicked(move |_| a(true));
    let a = answer.clone();
    no_btn.connect_clicked(move |_| a(false));
    let a = answer.clone();
    dialog.connect_close_request(move |_| {
        a(false);
        glib::Propagation::Proceed
    });
    dialog.present();
    dialog
}

/// Finds the index of `value` in `options`, or `default`.
pub fn index_of<T: PartialEq>(options: &[T], value: &T, default: usize) -> usize {
    options.iter().position(|o| o == value).unwrap_or(default)
}
