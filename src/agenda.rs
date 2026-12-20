// SPDX-License-Identifier: GPL-3.0-or-later
//! The calendar under the dock's clock (marked days, the chosen day's events, adding one),
//! reminders shortly before events, and keeping subscribed calendars up to date.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use suave::calendar::{self, Day, Occurrence};
use suave::config::Config;

use crate::notifications::Post;
use crate::shell::Shell;

/// Subscribed calendars are downloaded again after this long.
const REFRESH: i64 = 60 * 60;

pub struct Agenda {
    shell: std::rc::Weak<Shell>,
    /// When the subscriptions were last downloaded (Unix seconds).
    fetched: Cell<i64>,
    fetching: Cell<bool>,
    /// Today's events, and the day and time they were read.
    today: RefCell<(Day, i64, Vec<Occurrence>)>,
    /// Already reminded of: (uid, day, minute).
    reminded: RefCell<Vec<(String, Day, u32)>>,
}

fn now() -> Option<(Day, u32, i64)> {
    let t = glib::DateTime::now_local().ok()?;
    let day = calendar::day_of(t.year(), t.month() as u32, t.day_of_month() as u32);
    Some((day, (t.hour() * 60 + t.minute()) as u32, t.to_unix()))
}

/// "14:30", or "2:30 PM" for people who use a 12-hour clock.
fn clock_text(minute: u32, twelve: bool) -> String {
    let (h, m) = (minute / 60, minute % 60);
    if twelve {
        format!(
            "{}:{m:02} {}",
            (h + 11) % 12 + 1,
            if h < 12 { "AM" } else { "PM" }
        )
    } else {
        format!("{h:02}:{m:02}")
    }
}

impl Agenda {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let this = Rc::new(Self {
            shell: Rc::downgrade(shell),
            fetched: Cell::new(0),
            fetching: Cell::new(false),
            today: RefCell::default(),
            reminded: RefCell::default(),
        });
        // Once a minute, like the clock. Reminders are up to the minute, even after sleep.
        let weak = Rc::downgrade(&this);
        glib::timeout_add_seconds_local(60, move || match weak.upgrade() {
            Some(this) => {
                this.tick();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        this
    }

    fn urls(&self) -> Vec<String> {
        self.shell
            .upgrade()
            .map_or_else(Vec::new, |s| s.config.borrow().calendar.urls.clone())
    }

    fn tick(self: &Rc<Self>) {
        let Some((day, minute, unix)) = now() else {
            return;
        };
        let weak = Rc::downgrade(self);
        self.fetch_if_old(move || {
            if let Some(this) = weak.upgrade() {
                this.tick();
            }
        });
        let stale = {
            let today = self.today.borrow();
            today.0 != day || unix - today.1 > 300
        };
        if stale {
            let events = calendar::load(&self.urls(), day, day);
            self.today.replace((day, unix, events));
        }
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let (before, twelve) = {
            let c = shell.config.borrow();
            (
                c.calendar.remind_minutes,
                c.dock.clock_format.contains("%p"),
            )
        };
        if before == 0 {
            return;
        }
        self.reminded.borrow_mut().retain(|r| r.1 == day);
        for e in &self.today.borrow().2 {
            let Some(at) = e.minute else { continue };
            if at < minute || at - minute > before {
                continue;
            }
            let key = (e.uid.clone(), day, at);
            if self.reminded.borrow().contains(&key) {
                continue;
            }
            self.reminded.borrow_mut().push(key);
            let mut body = clock_text(at, twelve);
            if !e.location.is_empty() {
                body = format!("{body} · {}", e.location);
            }
            shell.notifications().post(Post {
                summary: e.summary.clone(),
                body,
                icon: "x-office-calendar-symbolic".into(),
                ..Default::default()
            });
        }
    }

    /// Downloads subscribed calendars in the background if it's been a while.
    fn fetch_if_old(self: &Rc<Self>, done: impl FnOnce() + 'static) {
        let urls = self.urls();
        let Some((_, _, unix)) = now() else { return };
        if urls.is_empty() || unix - self.fetched.get() < REFRESH || self.fetching.replace(true) {
            return;
        }
        self.fetched.set(unix);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let failures = gio::spawn_blocking(move || {
                urls.iter()
                    .filter_map(|u| calendar::fetch(u).err())
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            for failure in failures {
                eprintln!("suave: calendar: {failure}");
            }
            let Some(this) = weak.upgrade() else { return };
            this.fetching.set(false);
            this.today
                .replace_with(|(day, _, events)| (*day, 0, std::mem::take(events)));
            done();
        });
    }

    /// The events part of the calendar popup, following `picker`'s selected day.
    pub fn attach(self: &Rc<Self>, picker: &gtk::Calendar, column: &gtk::Box) {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(180);
        scroll.set_child(Some(&list));
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("Add event, e.g. 14:30 Dentist"));
        entry.set_margin_top(4);
        let repeat = gtk::DropDown::from_strings(&[
            "Does not repeat",
            "Every day",
            "Every week",
            "Every month",
            "Every year",
        ]);
        repeat.set_tooltip_text(Some("Repeat this event"));
        let add_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        add_row.set_margin_top(4);
        add_row.append(&entry);
        add_row.append(&repeat);
        column.append(&scroll);
        column.append(&add_row);

        let selected = |picker: &gtk::Calendar| {
            calendar::day_of(
                picker.year(),
                picker.month() as u32 + 1,
                picker.day() as u32,
            )
        };
        let weak = Rc::downgrade(self);
        let show: Rc<dyn Fn()> = {
            let (picker, list) = (picker.downgrade(), list.downgrade());
            // Weak, so the popup can be rebuilt from its own delete buttons.
            let again: Rc<RefCell<std::rc::Weak<dyn Fn()>>> =
                Rc::new(RefCell::new(std::rc::Weak::<Box<dyn Fn()>>::new() as _));
            let slot = again.clone();
            let show: Rc<dyn Fn()> = Rc::new(move || {
                let (Some(this), Some(picker), Some(list)) =
                    (weak.upgrade(), picker.upgrade(), list.upgrade())
                else {
                    return;
                };
                this.fill(&picker, &list, selected(&picker), slot.borrow().clone());
            });
            again.replace(Rc::downgrade(&show));
            show
        };
        show();
        let s = show.clone();
        picker.connect_day_selected(move |_| s());
        let s = show.clone();
        picker.connect_month_notify(move |_| s());
        let s = show.clone();
        picker.connect_year_notify(move |_| s());
        let s = show.clone();
        self.fetch_if_old(move || s());
        let weak = Rc::downgrade(self);
        let picker = picker.downgrade();
        entry.connect_activate(move |entry| {
            let (Some(this), Some(picker)) = (weak.upgrade(), picker.upgrade()) else {
                return;
            };
            let Some((minute, title)) = calendar::parse_new(&entry.text()) else {
                return;
            };
            let repeat = match repeat.selected() {
                1 => Some("daily"),
                2 => Some("weekly"),
                3 => Some("monthly"),
                4 => Some("yearly"),
                _ => None,
            };
            if let Err(e) = calendar::add_with_repeat(selected(&picker), minute, &title, repeat) {
                return eprintln!("suave: couldn't save the event: {e}");
            }
            entry.set_text("");
            this.today
                .replace_with(|(day, _, events)| (*day, 0, std::mem::take(events)));
            show();
        });
    }

    /// Marks the shown month's busy days and lists the chosen day's events.
    fn fill(
        self: &Rc<Self>,
        picker: &gtk::Calendar,
        list: &gtk::Box,
        day: Day,
        again: std::rc::Weak<dyn Fn()>,
    ) {
        let (year, month) = (picker.year(), picker.month() as u32 + 1);
        let first = calendar::day_of(year, month, 1);
        let events = calendar::load(&self.urls(), first, first + 30);
        picker.clear_marks();
        for e in &events {
            let (_, m, d) = calendar::civil(e.day);
            if m == month {
                picker.mark_day(d);
            }
        }
        crate::util::clear_box(list);
        let twelve = self
            .shell
            .upgrade()
            .is_some_and(|s| s.config.borrow().dock.clock_format.contains("%p"));
        let chosen: Vec<&Occurrence> = events.iter().filter(|e| e.day == day).collect();
        if chosen.is_empty() {
            let none = gtk::Label::new(Some("No events"));
            none.add_css_class("suave-dim");
            none.add_css_class("suave-small");
            none.set_xalign(0.0);
            list.append(&none);
        }
        let own = calendar::own_file();
        for e in chosen {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let time = gtk::Label::new(Some(
                &e.minute
                    .map_or_else(|| "All day".into(), |m| clock_text(m, twelve)),
            ));
            time.add_css_class("suave-dim");
            time.add_css_class("suave-small");
            time.set_xalign(0.0);
            time.set_width_chars(if twelve { 8 } else { 6 });
            let title = gtk::Label::new(Some(&e.summary));
            title.set_xalign(0.0);
            title.set_hexpand(true);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.set_max_width_chars(20);
            title.set_tooltip_text(Some(&if e.location.is_empty() {
                e.summary.clone()
            } else {
                format!("{}\n{}", e.summary, e.location)
            }));
            row.append(&time);
            row.append(&title);
            // Only events added here can be removed here.
            if e.source == own {
                let edit = gtk::Button::from_icon_name("document-edit-symbolic");
                edit.add_css_class("suave-flat");
                edit.set_tooltip_text(Some("Edit event"));
                edit.update_property(&[gtk::accessible::Property::Label("Edit event")]);
                let (uid, title_text, repeat_value) =
                    (e.uid.clone(), e.summary.clone(), e.repeat.clone());
                let weak = Rc::downgrade(self);
                let again_for_edit = again.clone();
                let list = list.downgrade();
                edit.connect_clicked(move |_| {
                    let (Some(this), Some(list)) = (weak.upgrade(), list.upgrade()) else {
                        return;
                    };
                    let Some(window) = list.root().and_downcast::<gtk::Window>() else {
                        return;
                    };
                    let dialog = gtk::Dialog::builder()
                        .title("Edit event")
                        .transient_for(&window)
                        .modal(true)
                        .build();
                    let entry = gtk::Entry::new();
                    entry.set_text(&title_text);
                    entry.set_activates_default(true);
                    let repeat = gtk::DropDown::from_strings(&[
                        "Does not repeat",
                        "Every day",
                        "Every week",
                        "Every month",
                        "Every year",
                    ]);
                    repeat.set_selected(match repeat_value.as_deref() {
                        Some("daily") => 1,
                        Some("weekly") => 2,
                        Some("monthly") => 3,
                        Some("yearly") => 4,
                        _ => 0,
                    });
                    let content = dialog.content_area();
                    content.set_spacing(8);
                    content.set_margin_top(16);
                    content.set_margin_bottom(8);
                    content.set_margin_start(16);
                    content.set_margin_end(16);
                    content.append(&gtk::Label::new(Some("Event title")));
                    content.append(&entry);
                    content.append(&gtk::Label::new(Some("Repeat")));
                    content.append(&repeat);
                    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
                    dialog.add_button("Save", gtk::ResponseType::Accept);
                    dialog.set_default_response(gtk::ResponseType::Accept);
                    let uid = uid.clone();
                    let refresh = again_for_edit.clone();
                    dialog.connect_response(move |dialog, response| {
                        if response == gtk::ResponseType::Accept {
                            if entry.text().trim().is_empty() {
                                entry.add_css_class("error");
                                entry.grab_focus();
                                return;
                            }
                            let freq = match repeat.selected() {
                                1 => Some("daily"),
                                2 => Some("weekly"),
                                3 => Some("monthly"),
                                4 => Some("yearly"),
                                _ => None,
                            };
                            if let Err(err) = calendar::edit(&uid, &entry.text(), freq) {
                                eprintln!("suave: couldn't edit the event: {err}");
                            } else {
                                this.today.replace_with(|(day, _, events)| {
                                    (*day, 0, std::mem::take(events))
                                });
                                if let Some(show) = refresh.upgrade() {
                                    let show = show.clone();
                                    glib::idle_add_local_once(move || show());
                                }
                            }
                        }
                        dialog.close();
                    });
                    dialog.present();
                });
                row.append(&edit);
                let delete = gtk::Button::from_icon_name("window-close-symbolic");
                delete.add_css_class("suave-flat");
                delete.add_css_class("suave-event-delete");
                let remove_label = if e.repeat.is_some() {
                    "Remove event series"
                } else {
                    "Remove event"
                };
                delete.set_tooltip_text(Some(remove_label));
                delete.update_property(&[gtk::accessible::Property::Label(remove_label)]);
                let (uid, again, weak) = (e.uid.clone(), again.clone(), Rc::downgrade(self));
                delete.connect_clicked(move |_| {
                    if let Err(e) = calendar::remove(&uid) {
                        return eprintln!("suave: couldn't remove the event: {e}");
                    }
                    if let Some(this) = weak.upgrade() {
                        this.today
                            .replace_with(|(day, _, events)| (*day, 0, std::mem::take(events)));
                    }
                    // After this click is over, as the button is about to go.
                    let again = again.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(show) = again.upgrade() {
                            show();
                        }
                    });
                });
                row.append(&delete);
            }
            list.append(&row);
        }
    }

    /// Settings changed: subscriptions may have.
    pub fn reload(self: &Rc<Self>) {
        self.fetched.set(0);
        self.today
            .replace_with(|(day, _, events)| (*day, 0, std::mem::take(events)));
        self.fetch_if_old(|| {});
    }

    /// The first look, shortly after starting.
    pub fn start(self: &Rc<Self>, config: &Config) {
        let delay = if config.calendar.urls.is_empty() {
            5
        } else {
            20
        };
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local_once(delay, move || {
            if let Some(this) = weak.upgrade() {
                this.tick();
            }
        });
    }
}
