// SPDX-License-Identifier: GPL-3.0-or-later
//! Date & Language: clock style, time zone, automatic time and the system language. The
//! system ones go through systemd's timedated and localed, which ask for a password
//! themselves (Suave's own dialog) when one is needed.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;

use suave::config::Config;
use suave::dbus;

use crate::widgets::{self, Group};
use crate::{App, Page};

const TIMEDATE: &str = "org.freedesktop.timedate1";
const TIMEDATE_PATH: &str = "/org/freedesktop/timedate1";
const LOCALE: &str = "org.freedesktop.locale1";
const LOCALE_PATH: &str = "/org/freedesktop/locale1";
/// Long enough to type a password.
const WAIT_MS: i32 = 180_000;

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Date.title());
    clock(app, &page);
    time(app, &page);
    language(app, &page);
    calendars(app, &page);
    page.upcast()
}

fn clock(app: &Rc<App>, page: &gtk::Box) {
    let group = Group::new(page, "Clock", None);
    let twelve = Config::load().0.dock.clock_format.contains("%p");
    group.switch(
        "24-hour clock",
        Some("In the dock, control center and lock screen"),
        !twelve,
        glib::clone!(
            #[weak]
            app,
            move |on| {
                app.save(|c| c.dock.clock_format = if on { "%H:%M".into() } else { "%l:%M %p".into() });
            }
        ),
    );
}

/// Online calendars and imported files shown under the dock's clock.
fn calendars(app: &Rc<App>, page: &gtk::Box) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.append(&holder);
    fill_calendars(Rc::downgrade(app), holder);
}

fn fill_calendars(app: std::rc::Weak<App>, holder: gtk::Box) {
    suave::util::clear_box(&holder);
    let config = Config::load().0.calendar;
    let group = Group::new(&holder, "Calendars", Some("Events show under the clock in the dock, where you can also add your own."));
    // Calls `fill_calendars` again once the current click is over.
    let again = {
        let (app, holder) = (app.clone(), holder.clone());
        move || {
            let (app, holder) = (app.clone(), holder.clone());
            glib::idle_add_local_once(move || fill_calendars(app, holder));
        }
    };

    let reminders = [0, 5, 10, 30, 60];
    let weak = app.clone();
    group.dropdown(
        "Remind me before events",
        None,
        &["Never", "5 minutes", "10 minutes", "30 minutes", "1 hour"],
        widgets::index_of(&reminders, &config.remind_minutes, 2),
        move |i| {
            if let Some(app) = weak.upgrade() {
                app.save(|c| c.calendar.remind_minutes = reminders[i]);
            }
        },
    );

    for url in &config.urls {
        let remove = widgets::button("Remove", &[]);
        // The address is a secret; showing where it's from is enough.
        let host = url.split('/').nth(2).unwrap_or(url);
        group.row("Online calendar", Some(host), &remove);
        let (url, app, again) = (url.clone(), app.clone(), again.clone());
        remove.connect_clicked(move |_| {
            if let Some(app) = app.upgrade() {
                app.save(|c| c.calendar.urls.retain(|u| *u != url));
                suave::calendar::forget(&url);
                again();
            }
        });
    }

    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some("https://… or webcal://…"));
    entry.set_width_chars(28);
    let add = widgets::button("Add", &[]);
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    controls.append(&entry);
    controls.append(&add);
    group.row("Add an online calendar", Some("Paste its secret iCal address"), &controls);
    let subscribe = {
        let (app, entry, again) = (app.clone(), entry.clone(), again.clone());
        move || {
            let Some(app) = app.upgrade() else { return };
            let Some(url) = suave::calendar::web_address(&entry.text()) else {
                return app.toast("That isn't a web address.");
            };
            let (weak, again) = (Rc::downgrade(&app), again.clone());
            glib::spawn_future_local(async move {
                let address = url.clone();
                let result = gio::spawn_blocking(move || suave::calendar::fetch(&address)).await;
                let Some(app) = weak.upgrade() else { return };
                match result {
                    Ok(Ok(())) => {
                        app.save(|c| {
                            c.calendar.urls.retain(|u| *u != url);
                            c.calendar.urls.push(url.clone());
                        });
                        app.toast("Calendar added");
                        again();
                    }
                    Ok(Err(e)) => app.toast(&e),
                    Err(_) => app.toast("Couldn't download the calendar."),
                }
            });
        }
    };
    let run = subscribe.clone();
    add.connect_clicked(move |_| run());
    entry.connect_activate(move |_| subscribe());

    let import = widgets::button("Import…", &[]);
    group.row("Import a calendar file", Some("An .ics file, kept on this computer"), &import);
    import.connect_clicked(move |button| {
        let dialog = gtk::FileDialog::builder().title("Import Calendar").build();
        let window = button.root().and_downcast::<gtk::Window>();
        let app = app.clone();
        dialog.open(window.as_ref(), gio::Cancellable::NONE, move |r| {
            let (Ok(file), Some(app)) = (r, app.upgrade()) else { return };
            let folder = suave::calendar::folder();
            let name = file.basename().map(|n| n.with_extension("ics")).unwrap_or_else(|| "imported.ics".into());
            let text = file.load_contents(gio::Cancellable::NONE).ok().filter(|(b, _)| String::from_utf8_lossy(b).contains("BEGIN:VCALENDAR"));
            let saved = text.is_some_and(|(bytes, _)| std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join(name), &bytes)).is_ok());
            app.toast(if saved { "Calendar imported" } else { "That file couldn't be imported as a calendar." });
        });
    });
}

/// Calls a system service and reports a refusal.
fn system_call(app: &Rc<App>, service: (&str, &str), method: &str, args: glib::Variant, done: impl Fn(bool) + 'static) {
    let Some(bus) = dbus::system() else {
        app.toast("The system bus isn't available");
        done(false);
        return;
    };
    let weak = Rc::downgrade(app);
    dbus::call_async(&bus, service.0, service.1, service.0, method, Some(&args), WAIT_MS, move |r| match r {
        Ok(_) => done(true),
        Err(e) => {
            if let Some(app) = weak.upgrade() {
                app.toast(&format!("Couldn't change it: {}", dbus::error_text(&e)));
            }
            done(false);
        }
    });
}

fn time(app: &Rc<App>, page: &gtk::Box) {
    let group = Group::new(page, "Time", None);
    let Some(bus) = dbus::system() else {
        group.add(&widgets::dim_label("The system bus isn't available."));
        return;
    };
    let props = dbus::get_all(&bus, TIMEDATE, TIMEDATE_PATH, TIMEDATE);
    if props.is_empty() {
        group.add(&widgets::row_box("Time settings need systemd's time service, which didn't answer.", None));
        return;
    }
    let zone: String = dbus::prop(&props, "Timezone").unwrap_or_default();
    let zones: Vec<String> = dbus::call(&bus, TIMEDATE, TIMEDATE_PATH, TIMEDATE, "ListTimezones", None)
        .ok()
        .and_then(|v| v.child_value(0).get::<Vec<String>>())
        .unwrap_or_else(|| vec![zone.clone()]);
    let names: Vec<String> = zones.iter().map(|z| z.replace('_', " ")).collect();
    let dd = searchable(&names, zones.iter().position(|z| *z == zone));
    let weak = Rc::downgrade(app);
    // The zone in effect, to go back to if the change is refused.
    let current = Rc::new(std::cell::Cell::new(dd.selected()));
    dd.connect_selected_notify(move |d| {
        let (chosen, before) = (d.selected(), current.get());
        if chosen == before {
            return;
        }
        let (Some(app), Some(z)) = (weak.upgrade(), zones.get(chosen as usize)) else { return };
        current.set(chosen);
        let (d, current) = (d.clone(), current.clone());
        system_call(&app, (TIMEDATE, TIMEDATE_PATH), "SetTimezone", (z, true).to_variant(), move |ok| {
            if !ok {
                current.set(before);
                d.set_selected(before);
            }
        });
    });
    group.row("Time zone", None, &dd);

    let ntp: bool = dbus::prop(&props, "NTP").unwrap_or(false);
    let switch = gtk::Switch::new();
    switch.set_active(ntp);
    switch.update_property(&[gtk::accessible::Property::Label("Set the time automatically")]);
    let weak = Rc::downgrade(app);
    switch.connect_state_set(move |s, on| {
        let Some(app) = weak.upgrade() else { return glib::Propagation::Proceed };
        if on == s.state() {
            return glib::Propagation::Proceed;
        }
        let s = s.clone();
        system_call(&app, (TIMEDATE, TIMEDATE_PATH), "SetNTP", (on, true).to_variant(), move |ok| {
            if ok {
                s.set_state(on);
            } else {
                s.set_active(!on);
            }
        });
        glib::Propagation::Stop
    });
    group.row("Set the time automatically", Some("From the internet"), &switch);
}

fn language(app: &Rc<App>, page: &gtk::Box) {
    let group = Group::new(page, "Language", Some("Applies the next time you log in."));
    let current = dbus::system()
        .and_then(|bus| dbus::get(&bus, LOCALE, LOCALE_PATH, LOCALE, "Locale"))
        .and_then(|v| v.get::<Vec<String>>())
        .and_then(|vars| vars.iter().find_map(|v| v.strip_prefix("LANG=").map(str::to_string)))
        .unwrap_or_else(|| std::env::var("LANG").unwrap_or_default());
    let dd_row = widgets::row_box("System language", None);
    group.add(&dd_row);
    let weak = Rc::downgrade(app);
    // Listing the installed languages runs a program, so do it in the background.
    let proc = gio::Subprocess::newv(&["localectl".as_ref(), "list-locales".as_ref()], gio::SubprocessFlags::STDOUT_PIPE);
    let Ok(proc) = proc else {
        let label = widgets::dim_label(&current);
        dd_row.append(&label);
        return;
    };
    proc.communicate_utf8_async(None, gio::Cancellable::NONE, move |r| {
        let out = r.ok().and_then(|(o, _)| o).unwrap_or_default();
        let mut locales: Vec<String> = out.lines().map(str::trim).filter(|l| l.contains('_')).map(str::to_string).collect();
        if !current.is_empty() && !locales.iter().any(|l| same_locale(l, &current)) {
            locales.push(current.clone());
        }
        let names: Vec<String> = locales.iter().map(|l| locale_name(l)).collect();
        let dd = searchable(&names, locales.iter().position(|l| same_locale(l, &current)));
        dd.set_valign(gtk::Align::Center);
        dd.connect_selected_notify(move |d| {
            let (Some(app), Some(l)) = (weak.upgrade(), locales.get(d.selected() as usize)) else { return };
            let args = (vec![format!("LANG={l}")], true).to_variant();
            let weak = Rc::downgrade(&app);
            system_call(&app, (LOCALE, LOCALE_PATH), "SetLocale", args, move |ok| {
                if ok && let Some(app) = weak.upgrade() {
                    app.toast("Log out and back in to use the new language");
                }
            });
        });
        dd_row.append(&dd);
    });
    group.add(&widgets::row_box(
        "Missing a language?",
        Some("Uncomment it in /etc/locale.gen and run “sudo locale-gen”."),
    ));
}

/// A drop-down with a search field, for long lists.
pub fn searchable(names: &[String], selected: Option<usize>) -> gtk::DropDown {
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let dd = gtk::DropDown::from_strings(&refs);
    dd.set_expression(Some(gtk::PropertyExpression::new(gtk::StringObject::static_type(), gtk::Expression::NONE, "string")));
    dd.set_enable_search(true);
    dd.set_search_match_mode(gtk::StringFilterMatchMode::Substring);
    dd.set_selected(selected.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
    dd
}

/// "en_US.UTF-8" and "en_US.utf8" are the same locale.
fn same_locale(a: &str, b: &str) -> bool {
    let n = |s: &str| s.to_lowercase().replace('-', "");
    n(a) == n(b)
}

/// "de_AT.UTF-8" → "Deutsch (AT)"; unknown languages keep their code.
fn locale_name(locale: &str) -> String {
    let base = locale.split(['.', '@']).next().unwrap_or(locale);
    let Some((lang, country)) = base.split_once('_') else { return locale.to_string() };
    let name = match lang {
        "ar" => "العربية",
        "bg" => "Български",
        "ca" => "Català",
        "cs" => "Čeština",
        "da" => "Dansk",
        "de" => "Deutsch",
        "el" => "Ελληνικά",
        "en" => "English",
        "es" => "Español",
        "et" => "Eesti",
        "fi" => "Suomi",
        "fr" => "Français",
        "he" => "עברית",
        "hi" => "हिन्दी",
        "hr" => "Hrvatski",
        "hu" => "Magyar",
        "id" => "Bahasa Indonesia",
        "it" => "Italiano",
        "ja" => "日本語",
        "ko" => "한국어",
        "lt" => "Lietuvių",
        "lv" => "Latviešu",
        "nb" => "Norsk bokmål",
        "nl" => "Nederlands",
        "pl" => "Polski",
        "pt" => "Português",
        "ro" => "Română",
        "ru" => "Русский",
        "sk" => "Slovenčina",
        "sl" => "Slovenščina",
        "sr" => "Српски",
        "sv" => "Svenska",
        "th" => "ไทย",
        "tr" => "Türkçe",
        "uk" => "Українська",
        "vi" => "Tiếng Việt",
        "zh" => "中文",
        _ => return locale.to_string(),
    };
    let variant = locale.split_once('@').map(|(_, v)| format!(", {v}")).unwrap_or_default();
    format!("{name} ({country}{variant})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_names() {
        assert_eq!(locale_name("de_AT.UTF-8"), "Deutsch (AT)");
        assert_eq!(locale_name("xx_YY.UTF-8"), "xx_YY.UTF-8");
        assert!(same_locale("en_US.UTF-8", "en_US.utf8"));
    }
}
