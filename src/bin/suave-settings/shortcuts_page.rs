// SPDX-License-Identifier: GPL-3.0-or-later
//! Keyboard Shortcuts: see every niri binding, move or turn off any of them, and add
//! shortcuts that run a program.

use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use suave::config::Config;
use suave::niri_config;
use suave::shortcuts::{self, Bind, DISABLED, Shortcut};

use crate::widgets::{self, Group};
use crate::{App, Page};

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Shortcuts.title());
    let connected = widgets::niri_connection(app, &page);

    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search shortcuts"));
    search.set_hexpand(true);
    let add = widgets::button("_Add Shortcut", &["suave-suggested"]);
    add.set_sensitive(connected);
    bar.append(&search);
    bar.append(&add);
    page.append(&bar);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    page.append(&list);
    let view = Rc::new(View { app: Rc::downgrade(app), list, search: search.clone(), connected });
    view.fill();
    search.connect_search_changed(glib::clone!(
        #[strong]
        view,
        move |_| view.fill()
    ));
    add.connect_clicked(glib::clone!(
        #[strong]
        view,
        move |_| view.add()
    ));
    page.upcast()
}

struct View {
    app: std::rc::Weak<App>,
    list: gtk::Box,
    search: gtk::SearchEntry,
    connected: bool,
}

/// The bindings in effect: the user's, then Suave's own and changes.
fn effective(cfg: &Config) -> BTreeMap<String, Bind> {
    let mut out = BTreeMap::new();
    shortcuts::collect(&niri_config::config_path(), "suave.kdl", &mut out);
    shortcuts::collect_text(&niri_config::render(cfg, &niri_config::suave_command()), &mut out);
    out
}

/// "Mod+Shift+T" → "Super + Shift + T".
fn pretty(key: &str) -> String {
    key.split('+')
        .map(|p| match p {
            "Mod" => "Super".to_string(),
            "Return" => "Enter".into(),
            "Slash" => "/".into(),
            "Comma" => ",".into(),
            "Period" => ".".into(),
            "Minus" => "−".into(),
            "Equal" => "=".into(),
            "BracketLeft" => "[".into(),
            "BracketRight" => "]".into(),
            "Page_Up" => "Page Up".into(),
            "Page_Down" => "Page Down".into(),
            other => other.strip_prefix("XF86").unwrap_or(other).to_string(),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

impl View {
    fn fill(self: &Rc<Self>) {
        suave::util::clear_box(&self.list);
        let cfg = Config::load().0;
        let binds = effective(&cfg);
        let query = self.search.text().to_lowercase();
        let matches = |b: &&Bind| {
            query.is_empty() || b.title.to_lowercase().contains(&query) || pretty(&b.key).to_lowercase().contains(&query)
        };
        let is_changed = |b: &Bind| cfg.niri.shortcuts.keys().any(|k| shortcuts::normalize(k) == shortcuts::normalize(&b.key));
        let mut shown: Vec<&Bind> = binds.values().filter(|b| b.action != DISABLED).filter(matches).collect();
        shown.sort_by_cached_key(|b| (b.title.to_lowercase(), b.key.to_lowercase()));
        let (changed, rest): (Vec<&Bind>, Vec<&Bind>) = shown.into_iter().partition(|b| is_changed(b));
        // Keys turned off without being moved somewhere else.
        let off: Vec<(&String, &Shortcut)> = cfg.niri.shortcuts.iter().filter(|(_, s)| s.action == DISABLED).collect();

        if !changed.is_empty() {
            let group = Group::new(&self.list, "Changed by You", None);
            for b in changed {
                self.row(&group, b, true);
            }
        }
        if !off.is_empty() && query.is_empty() {
            let group = Group::new(&self.list, "Turned Off", None);
            for (key, _) in off {
                let reset = widgets::button("Turn On", &[]);
                let (view, key_owned) = (self.clone(), key.clone());
                reset.connect_clicked(move |_| view.reset(&key_owned));
                group.row(&pretty(key), None, &reset);
            }
        }
        if rest.is_empty() && cfg.niri.shortcuts.is_empty() {
            self.list.append(&widgets::dim_label("No shortcuts found."));
        } else if !rest.is_empty() {
            let group = Group::new(&self.list, "All Shortcuts", None);
            for b in rest {
                self.row(&group, b, false);
            }
        }
    }

    fn row(self: &Rc<Self>, group: &Group, bind: &Bind, changed: bool) {
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let key = gtk::Label::new(Some(&pretty(&bind.key)));
        key.add_css_class("suave-dim");
        key.set_margin_end(6);
        controls.append(&key);
        if self.connected {
            let change = widgets::icon_button("document-edit-symbolic", "Change the keys");
            let (view, b) = (self.clone(), bind.clone());
            change.connect_clicked(move |_| view.change(&b));
            controls.append(&change);
            let (view, b) = (self.clone(), bind.clone());
            let second = if changed {
                let reset = widgets::icon_button("edit-undo-symbolic", "Reset");
                reset.connect_clicked(move |_| view.reset(&b.key));
                reset
            } else {
                let off = widgets::icon_button("window-close-symbolic", "Turn off");
                off.connect_clicked(move |_| view.save(|s| {
                    s.insert(b.key.clone(), Shortcut { action: DISABLED.into(), from: None });
                }));
                off
            };
            controls.append(&second);
        }
        group.row(&bind.title, None, &controls);
    }

    fn save(self: &Rc<Self>, change: impl FnOnce(&mut BTreeMap<String, Shortcut>)) {
        let Some(app) = self.app.upgrade() else { return };
        let before = Config::load().0.niri.shortcuts;
        if !app.save_niri(|c| change(&mut c.niri.shortcuts)) {
            // niri refused the result: put the old set back.
            app.save(|c| c.niri.shortcuts = before);
        }
        self.fill();
    }

    fn reset(self: &Rc<Self>, key: &str) {
        let wanted = shortcuts::normalize(key);
        self.save(|s| s.retain(|k, _| shortcuts::normalize(k) != wanted));
    }

    fn change(self: &Rc<Self>, bind: &Bind) {
        let view = self.clone();
        let bind = bind.clone();
        self.capture(&bind.title.clone(), move |new_key| {
            let old = shortcuts::normalize(&bind.key);
            if shortcuts::normalize(&new_key) == old {
                return;
            }
            view.save(|s| {
                // Moving an already moved one keeps its original key turned off; a shortcut
                // the user added has no other key to turn off.
                let earlier = s.iter().find(|(k, _)| shortcuts::normalize(k) == old).map(|(k, v)| (k.clone(), v.clone()));
                let from = match earlier {
                    Some((k, v)) => {
                        s.remove(&k);
                        v.from
                    }
                    None => Some(bind.key.clone()),
                };
                let from = from.filter(|f| shortcuts::normalize(f) != shortcuts::normalize(&new_key));
                s.insert(new_key.clone(), Shortcut { action: bind.action.clone(), from });
            });
        });
    }

    fn add(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else { return };
        let view = self.clone();
        widgets::ask_text(&app, "Add Shortcut", "The command to run, for example “firefox”.", false, "_Next", move |command| {
            let Some(command) = command.map(|c| c.trim().to_string()).filter(|c| !c.is_empty()) else { return };
            let view = view.clone();
            // After the first dialog has closed, so the second gets the keyboard.
            glib::idle_add_local_once(move || {
                let save = view.clone();
                view.capture(&command.clone(), move |key| {
                    let quoted = command.replace('\\', "\\\\").replace('"', "\\\"");
                    let action = format!("{{ spawn-sh \"{quoted}\"; }}");
                    save.save(|s| {
                        s.insert(key, Shortcut { action, from: None });
                    });
                });
            });
        });
    }

    /// Waits for a key combination; asks before taking one that's already in use.
    fn capture(self: &Rc<Self>, what: &str, done: impl Fn(String) + 'static) {
        let Some(app) = self.app.upgrade() else { return };
        let dialog = widgets::dialog_window(&app, "Set Shortcut");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(20);
        content.set_margin_bottom(20);
        content.set_margin_start(24);
        content.set_margin_end(24);
        content.set_width_request(360);
        let heading = gtk::Label::new(Some("Press the new keys"));
        heading.add_css_class("suave-title");
        content.append(&heading);
        let sub = widgets::dim_label(what);
        sub.set_xalign(0.5);
        content.append(&sub);
        let shown = gtk::Label::new(Some("…"));
        shown.add_css_class("suave-page-title");
        shown.set_wrap(true);
        content.append(&shown);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        let cancel = widgets::button("Cancel", &[]);
        let set = widgets::button("Set", &["suave-suggested"]);
        set.set_sensitive(false);
        // Enter and Space are keys to capture, not presses of these buttons.
        cancel.set_focusable(false);
        set.set_focusable(false);
        buttons.append(&cancel);
        buttons.append(&set);
        content.append(&buttons);
        dialog.set_child(Some(&content));

        let chosen: Rc<RefCell<Option<String>>> = Rc::default();
        let taken = effective(&Config::load().0);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            shown,
            #[weak]
            sub,
            #[weak]
            set,
            #[strong]
            chosen,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, code, state| {
                if key == gdk::Key::Escape && state.is_empty() {
                    return glib::Propagation::Proceed;
                }
                let Some(name) = combination(key, code, state) else { return glib::Propagation::Stop };
                shown.set_text(&pretty(&name));
                match taken.get(&shortcuts::normalize(&name)).filter(|b| b.action != DISABLED) {
                    Some(b) => sub.set_text(&format!("Already used for “{}”. Setting it replaces that.", b.title)),
                    None => sub.set_text("Press Set to use these keys."),
                }
                chosen.replace(Some(name));
                set.set_sensitive(true);
                glib::Propagation::Stop
            }
        ));
        dialog.add_controller(keys);
        // Without this niri would act on the keys itself.
        dialog.connect_map(|d| {
            if let Some(top) = d.surface().and_downcast::<gdk::Toplevel>() {
                top.inhibit_system_shortcuts(None::<gdk::Event>);
            }
        });
        cancel.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            move |_| dialog.destroy()
        ));
        set.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.destroy();
                if let Some(name) = chosen.take() {
                    done(name);
                }
            }
        ));
        dialog.present();
    }
}

/// niri's name for the keys being pressed; `None` until a usable combination is down.
fn combination(key: gdk::Key, code: u32, state: gdk::ModifierType) -> Option<String> {
    // niri matches the key without Shift applied ("Shift+1", not "exclam").
    let plain = gdk::Display::default()
        .and_then(|d| d.map_keycode(code))
        .and_then(|keys| keys.into_iter().find(|(k, _)| k.group() == 0 && k.level() == 0).map(|(_, v)| v))
        .unwrap_or(key);
    let name = plain.name()?.to_string();
    if ["Shift_", "Control_", "Alt_", "Super_", "Meta_", "ISO_Level", "Hyper_"].iter().any(|m| name.starts_with(m)) {
        return None;
    }
    let mut parts = Vec::new();
    for (flag, word) in [
        (gdk::ModifierType::SUPER_MASK, "Mod"),
        (gdk::ModifierType::CONTROL_MASK, "Ctrl"),
        (gdk::ModifierType::ALT_MASK, "Alt"),
        (gdk::ModifierType::SHIFT_MASK, "Shift"),
    ] {
        if state.contains(flag) {
            parts.push(word.to_string());
        }
    }
    // A plain letter as a global shortcut would make it impossible to type.
    let standalone = name.starts_with("XF86") || name == "Print" || (name.starts_with('F') && name.len() > 1 && name[1..].parse::<u8>().is_ok());
    if !standalone && parts.iter().all(|p| p == "Shift") {
        return None;
    }
    let mut name = name;
    if name.len() == 1 {
        name.make_ascii_uppercase();
    }
    parts.push(name);
    Some(parts.join("+"))
}
