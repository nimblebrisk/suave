// SPDX-License-Identifier: GPL-3.0-or-later
//! The emoji picker. The list comes from GTK's own emoji data, so it costs nothing on disk.
//! A picked emoji is typed into the window you were in and also copied.

use gtk::prelude::*;
use gtk::{gio, glib};
use gtk4_layer_shell::KeyboardMode;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use crate::layer::popup_panel;
use crate::shell::Shell;

const DATA: &str = "/org/gtk/libgtk/emoji/en.data";
const RECENT_MAX: usize = 36;
/// Category buttons: icon, name, and GTK's group numbers (`None`: recently used).
const CATEGORIES: &[(&str, &str, Option<u32>)] = &[
    ("emoji-recent-symbolic", "Recently used", None),
    ("emoji-people-symbolic", "Smileys", Some(0)),
    ("emoji-body-symbolic", "People", Some(1)),
    ("emoji-nature-symbolic", "Animals and nature", Some(3)),
    ("emoji-food-symbolic", "Food and drink", Some(4)),
    ("emoji-travel-symbolic", "Travel and places", Some(5)),
    ("emoji-activities-symbolic", "Activities", Some(6)),
    ("emoji-objects-symbolic", "Objects", Some(7)),
    ("emoji-symbols-symbolic", "Symbols", Some(8)),
    ("emoji-flags-symbolic", "Flags", Some(9)),
];

struct Emoji {
    text: String,
    name: String,
    /// Name and keywords, for searching.
    words: String,
    group: u32,
}

/// The entries of GTK's emoji data: `(codepoints, name, name, keywords, keywords, group)`.
fn parse(data: &glib::Bytes) -> Vec<Emoji> {
    let Ok(kind) = glib::VariantType::new("a(aussasasu)") else { return Vec::new() };
    let list = glib::Variant::from_bytes_with_type(data, &kind);
    list.iter()
        .filter_map(|e| {
            let codes = e.child_value(0).get::<Vec<u32>>()?;
            // 0x1F3FB marks where a skin tone would go; leaving it out gives the plain one.
            let text: String = codes
                .iter()
                .filter(|&&c| c != 0 && (c != 0x1F3FB || codes.len() == 1))
                .filter_map(|&c| char::from_u32(c))
                .collect();
            let name = e.child_value(1).str()?.to_string();
            let keywords = e.child_value(3).get::<Vec<String>>().unwrap_or_default();
            let words = format!("{name} {}", keywords.join(" ")).to_lowercase();
            let group = e.child_value(5).get::<u32>()?;
            // Group 2 is skin tones and hair styles on their own.
            (group != 2 && !text.is_empty()).then_some(Emoji { text, name, words, group })
        })
        .collect()
}

fn recent_path() -> std::path::PathBuf {
    glib::user_state_dir().join("suave/emoji-recent")
}

pub struct EmojiPanel {
    window: gtk::Window,
    search: gtk::SearchEntry,
    model: gtk::StringList,
    grid: gtk::GridView,
    categories: Vec<gtk::ToggleButton>,
    hint: gtk::Label,
    all: Rc<Vec<Emoji>>,
    recent: RefCell<Vec<String>>,
    category: Cell<usize>,
}

impl EmojiPanel {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let all = Rc::new(gio::resources_lookup_data(DATA, gio::ResourceLookupFlags::NONE).map(|d| parse(&d)).unwrap_or_default());

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 10);
        panel.add_css_class("suave-panel");
        panel.add_css_class("suave-emoji");
        panel.set_size_request(480, 440);
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Center);
        panel.set_vexpand(true);

        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search emoji…"));
        search.set_search_delay(60);
        panel.append(&search);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        bar.set_homogeneous(true);
        let categories: Vec<gtk::ToggleButton> = CATEGORIES
            .iter()
            .map(|(icon, name, _)| {
                let b = gtk::ToggleButton::new();
                b.set_icon_name(icon);
                b.add_css_class("suave-flat");
                b.set_tooltip_text(Some(name));
                b.update_property(&[gtk::accessible::Property::Label(name)]);
                bar.append(&b);
                b
            })
            .collect();
        panel.append(&bar);

        // Only the cells on screen exist.
        let model = gtk::StringList::new(&[]);
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let label = gtk::Label::new(None);
            label.add_css_class("suave-emoji-cell");
            item.set_child(Some(&label));
        });
        let names = all.clone();
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let (Some(text), Some(label)) = (item.item().and_downcast::<gtk::StringObject>(), item.child().and_downcast::<gtk::Label>()) else { return };
            let text = text.string();
            label.set_text(&text);
            let name = names.iter().find(|e| e.text == text).map(|e| e.name.as_str());
            label.set_tooltip_text(name);
        });
        let grid = gtk::GridView::new(Some(gtk::SingleSelection::new(Some(model.clone()))), Some(factory));
        grid.set_single_click_activate(true);
        grid.set_min_columns(9);
        grid.set_max_columns(9);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_vexpand(true);
        scroll.set_child(Some(&grid));
        panel.append(&scroll);

        let hint = gtk::Label::new(None);
        hint.add_css_class("suave-dim");
        hint.add_css_class("suave-small");
        panel.append(&hint);

        let (window, root) = popup_panel(&shell.app, "suave-emoji", KeyboardMode::Exclusive, &panel);
        root.add_css_class("suave-scrim");
        search.set_key_capture_widget(Some(&window));

        let recent = std::fs::read_to_string(recent_path()).unwrap_or_default().lines().map(str::to_string).collect();
        let this = Rc::new(Self {
            window,
            search,
            model,
            grid,
            categories,
            hint,
            all,
            recent: RefCell::new(recent),
            category: Cell::new(0),
        });
        for (i, button) in this.categories.iter().enumerate() {
            let weak = Rc::downgrade(&this);
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.category.set(i);
                    this.search.set_text("");
                    this.fill();
                }
            });
        }
        let weak = Rc::downgrade(&this);
        this.search.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.fill();
            }
        });
        let weak = Rc::downgrade(&this);
        this.search.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                // Show the results for everything typed before picking the first.
                this.fill();
                this.pick(0);
            }
        });
        let weak = Rc::downgrade(&this);
        this.search.connect_stop_search(move |_| {
            if let Some(this) = weak.upgrade() {
                this.hide();
            }
        });
        let weak = Rc::downgrade(&this);
        this.grid.connect_activate(move |_, position| {
            if let Some(this) = weak.upgrade() {
                this.pick(position);
            }
        });
        this
    }

    fn fill(&self) {
        let query = self.search.text().trim().to_lowercase();
        let group = CATEGORIES[self.category.get()].2;
        let list: Vec<String> = if !query.is_empty() {
            let words: Vec<&str> = query.split_whitespace().collect();
            let mut hits: Vec<&Emoji> = self.all.iter().filter(|e| words.iter().all(|w| e.words.contains(w))).collect();
            // Matches in the name before matches in keywords.
            hits.sort_by_key(|e| (!e.name.starts_with(&query), !e.name.contains(&query)));
            hits.iter().map(|e| e.text.clone()).collect()
        } else {
            match group {
                Some(g) => self.all.iter().filter(|e| e.group == g).map(|e| e.text.clone()).collect(),
                None => self.recent.borrow().clone(),
            }
        };
        for (i, button) in self.categories.iter().enumerate() {
            button.set_active(query.is_empty() && i == self.category.get());
        }
        self.hint.set_text(match (list.is_empty(), query.is_empty()) {
            (true, true) => "Emoji you pick show up here",
            (true, false) => "No emoji match",
            _ => "Enter picks the first · Esc closes",
        });
        let texts: Vec<&str> = list.iter().map(String::as_str).collect();
        self.model.splice(0, self.model.n_items(), &texts);
    }

    fn pick(&self, position: u32) {
        let Some(text) = self.model.string(position) else { return };
        let text = text.to_string();
        self.window.set_visible(false);
        gtk::prelude::WidgetExt::display(&self.window).clipboard().set_text(&text);
        {
            let mut recent = self.recent.borrow_mut();
            recent.retain(|r| *r != text);
            recent.insert(0, text.clone());
            recent.truncate(RECENT_MAX);
            let path = recent_path();
            let _ = path.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(path, recent.join("\n"));
        }
        // Once the picker is gone the previous window has the keyboard again: type it there.
        glib::timeout_add_local_once(Duration::from_millis(200), move || {
            let argv = ["wtype", "--", text.as_str()].map(std::ffi::OsStr::new);
            match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
                Ok(run) => run.wait_async(gio::Cancellable::NONE, |_| {}),
                Err(e) => eprintln!("suave: couldn't type the emoji (it was copied): {e}"),
            }
        });
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    pub fn hide(&self) {
        self.window.set_visible(false);
    }

    pub fn show(&self) {
        self.category.set(if self.recent.borrow().is_empty() { 1 } else { 0 });
        self.search.set_text("");
        self.fill();
        self.window.present();
        self.search.grab_focus();
        self.grid.scroll_to(0, gtk::ListScrollFlags::NONE, None);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_gtk_data() {
        let entry = (vec![0x1F469u32, 0x1F3FB, 0x200D], "test", "test", vec!["one"], vec!["one"], 1u32);
        let data = gtk::glib::prelude::ToVariant::to_variant(&vec![entry]);
        let parsed = super::parse(&data.data_as_bytes());
        assert_eq!(parsed[0].text, "\u{1F469}\u{200D}");
        assert_eq!(parsed[0].words, "test one");
    }
}
