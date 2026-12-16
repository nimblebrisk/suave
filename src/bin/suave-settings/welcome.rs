// SPDX-License-Identifier: GPL-3.0-or-later
//! The first-run welcome: a few steps through the settings most people want to check, using
//! the real settings pages.

use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

use crate::widgets::{self, Group};
use crate::{App, Page};

#[derive(Clone, Copy)]
enum Step {
    Hello,
    Settings(Page),
    Done,
}

const STEPS: [Step; 6] = [
    Step::Hello,
    Step::Settings(Page::Network),
    Step::Settings(Page::Display),
    Step::Settings(Page::Defaults),
    Step::Settings(Page::Date),
    Step::Done,
];

fn sheet(icon: &str, title: &str, text: &str) -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    content.set_margin_top(36);
    content.set_margin_bottom(28);
    content.set_margin_start(28);
    content.set_margin_end(28);
    content.set_halign(gtk::Align::Center);
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(64);
    content.append(&image);
    let heading = gtk::Label::new(Some(title));
    heading.add_css_class("suave-page-title");
    content.append(&heading);
    let body = gtk::Label::new(Some(text));
    body.add_css_class("suave-dim");
    body.set_wrap(true);
    body.set_max_width_chars(56);
    body.set_justify(gtk::Justification::Center);
    content.append(&body);
    content
}

fn hello(app: &Rc<App>) -> gtk::Box {
    let content = sheet("starred-symbolic", "Welcome to Suave", "A minute to get things the way you like them. Everything here can be changed later in Suave Settings.");
    let group = Group::new(&content, "Good to Know", None);
    group.outer.set_width_request(460);
    for (title, text) in [
        ("Your apps", "The grid button in the dock"),
        ("Quick settings", "Click the status icons or the clock in the dock"),
        ("Lock the screen", "Super + Alt + L"),
    ] {
        group.add(&widgets::row_box(title, Some(text)));
    }
    widgets::niri_connection(app, &content);
    let restore = gtk::Box::new(gtk::Orientation::Vertical, 0);
    restore.set_width_request(460);
    content.append(&restore);
    crate::setup::add(app, &restore);
    let checks = gtk::Box::new(gtk::Orientation::Vertical, 0);
    checks.set_width_request(460);
    content.append(&checks);
    crate::system_check::add(app, &checks, true);
    if suave::own_updates::possible() && !suave::own_updates::enabled() {
        crate::about::own_updates_row(app, &widgets::Group::new(&checks, "Updates", None));
    }
    content
}

/// Turns the settings window into the welcome.
pub fn start(app: &Rc<App>) {
    app.sidebar_box.set_visible(false);
    app.window.set_title(Some("Welcome to Suave"));
    for (name, widget) in [
        ("welcome-hello", hello(app)),
        ("welcome-done", sheet("object-select-symbolic", "You're All Set", "Enjoy. Suave Settings is in the app launcher whenever you want to change something.")),
    ] {
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_child(Some(&widget));
        app.stack.add_named(&scroll, Some(name));
    }

    let bar = gtk::CenterBox::new();
    bar.add_css_class("suave-welcome-bar");
    bar.set_margin_top(10);
    bar.set_margin_bottom(14);
    bar.set_margin_start(20);
    bar.set_margin_end(20);
    let back = widgets::button("_Back", &[]);
    let next = widgets::button("_Next", &["suave-suggested"]);
    let dots = gtk::Label::new(None);
    dots.add_css_class("suave-dim");
    bar.set_start_widget(Some(&back));
    bar.set_center_widget(Some(&dots));
    bar.set_end_widget(Some(&next));
    app.below.append(&bar);

    let at = Rc::new(Cell::new(0usize));
    let show = {
        let (back, next, dots, at) = (back.clone(), next.clone(), dots.clone(), at.clone());
        let weak = Rc::downgrade(app);
        Rc::new(move || {
            let Some(app) = weak.upgrade() else { return };
            let i = at.get();
            match STEPS[i] {
                Step::Hello => app.stack.set_visible_child_name("welcome-hello"),
                Step::Settings(page) => app.show_page(page),
                Step::Done => app.stack.set_visible_child_name("welcome-done"),
            }
            back.set_visible(i > 0);
            next.set_label(if i + 1 == STEPS.len() { "_Finish" } else { "_Next" });
            dots.set_text(&(0..STEPS.len()).map(|d| if d == i { "●" } else { "○" }).collect::<Vec<_>>().join(" "));
        })
    };
    show();
    let (s, a) = (show.clone(), at.clone());
    back.connect_clicked(move |_| {
        a.set(a.get().saturating_sub(1));
        s();
    });
    next.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| {
            if at.get() + 1 == STEPS.len() {
                app.window.close();
            } else {
                at.set(at.get() + 1);
                show();
            }
        }
    ));
}
