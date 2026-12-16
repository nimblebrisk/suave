// SPDX-License-Identifier: GPL-3.0-or-later
//! Advanced Performance: options that make Suave faster on some computers but not on
//! others, so they're off by default and gathered here to try one at a time.

use gtk::glib;
use gtk::prelude::*;
use std::rc::Rc;

use suave::config::Config;

use crate::widgets::{self, Group};
use crate::{App, Page};

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Advanced.title());
    let intro = widgets::dim_label(
        "These options help on some computers and can cause problems on others. If something looks wrong after changing one, turn it back off.",
    );
    page.append(&intro);
    let cfg = Config::load().0;
    drawing(app, &page, &cfg);
    page.upcast()
}

fn drawing(app: &Rc<App>, page: &gtk::Box, cfg: &Config) {
    let group = Group::new(page, "Drawing", None);
    group.switch(
        "Draw Suave Settings with the graphics card",
        Some("Smoother scrolling on most computers. Turn it off if this window shows glitches. Suave Settings restarts to apply it."),
        cfg.settings_gpu,
        glib::clone!(
            #[weak]
            app,
            move |on| {
                Config::update(|c| c.settings_gpu = on);
                // Let the switch finish moving before the window goes away.
                glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || app.restart(Page::Advanced));
            }
        ),
    );
    group.switch(
        "Draw Suave Files and Photos with the graphics card",
        Some("Smoother scrolling and zooming on most computers. Applies the next time they open."),
        cfg.files_gpu,
        |on| {
            Config::update(|c| c.files_gpu = on);
        },
    );
}
