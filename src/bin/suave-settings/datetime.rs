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
