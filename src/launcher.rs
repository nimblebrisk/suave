// SPDX-License-Identifier: GPL-3.0-or-later
//! App launcher: a searchable grid of installed applications.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::KeyboardMode;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::apps;
use crate::layer::popup_panel;
use crate::shell::Shell;

struct Entry {
    app: gio::AppInfo,
    name: String,
    /// Lowercased name, description, keywords, executable — for searching.
    haystack: String,
}

pub struct Launcher {
    shell: Weak<Shell>,
    window: gtk::Window,
    search: gtk::SearchEntry,
    grid: gtk::FlowBox,
    entries: Rc<RefCell<Vec<Entry>>>,
    query: Rc<RefCell<String>>,
    dirty: Cell<bool>,
}

/// Lower is a better match; `None` hides the app.
fn score(entry: &Entry, query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let name = entry.name.to_lowercase();
    if name.starts_with(query) {
        Some(0)
    } else if name.split_whitespace().any(|w| w.starts_with(query)) {
        Some(1)
    } else if name.contains(query) {
        Some(2)
    } else if entry.haystack.contains(query) {
        Some(3)
    } else {
        None
    }
}

impl Launcher {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
        panel.add_css_class("suave-panel");
        panel.add_css_class("suave-launcher");
        panel.set_size_request(640, 500);
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Center);
        panel.set_vexpand(true);

        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search applications…"));
        search.set_search_delay(40);
        panel.append(&search);

        let grid = gtk::FlowBox::new();
        grid.set_selection_mode(gtk::SelectionMode::Single);
        grid.set_activate_on_single_click(true);
        grid.set_homogeneous(true);
        grid.set_min_children_per_line(5);
        grid.set_max_children_per_line(5);
        grid.set_row_spacing(4);
        grid.set_column_spacing(4);
        grid.set_valign(gtk::Align::Start);

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_vexpand(true);
        scroll.set_child(Some(&grid));
        panel.append(&scroll);

        let (window, root) = popup_panel(&shell.app, "suave-launcher", KeyboardMode::Exclusive, &panel);
        root.add_css_class("suave-scrim");
        search.set_key_capture_widget(Some(&window));

        let launcher = Rc::new(Self {
            shell: Rc::downgrade(shell),
            window,
            search,
            grid,
            entries: Rc::default(),
            query: Rc::default(),
            dirty: Cell::new(true),
        });
        launcher.connect_signals();
        launcher
    }

    fn connect_signals(self: &Rc<Self>) {
        let (entries, query) = (self.entries.clone(), self.query.clone());
        self.grid.set_filter_func(move |child| {
            let entries = entries.borrow();
            let Some(entry) = entries.get(child.widget_name().parse::<usize>().unwrap_or(usize::MAX)) else {
                return false;
            };
            score(entry, &query.borrow()).is_some()
        });

        let (entries, query) = (self.entries.clone(), self.query.clone());
        self.grid.set_sort_func(move |a, b| {
            let entries = entries.borrow();
            let query = query.borrow();
            let key = |c: &gtk::FlowBoxChild| {
                let i = c.widget_name().parse::<usize>().unwrap_or(usize::MAX);
                let s = entries.get(i).and_then(|e| score(e, &query)).unwrap_or(u8::MAX);
                (s, i) // entries are already sorted by name
            };
            key(a).cmp(&key(b)).into()
        });

        self.search.connect_search_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |search| {
                *this.query.borrow_mut() = search.text().trim().to_lowercase();
                this.grid.invalidate_filter();
                this.grid.invalidate_sort();
                this.select_first();
            }
        ));

        self.search.connect_activate(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(child) = this.first_visible() {
                    this.launch_child(&child);
                }
            }
        ));

        // Down arrow moves from the search box into the grid.
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key == gdk::Key::Down
                    && let Some(child) = this.first_visible()
                {
                    child.grab_focus();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        self.search.add_controller(keys);

        self.grid.connect_child_activated(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_, child| this.launch_child(child)
        ));

        self.window.connect_visible_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |w| {
                if !w.is_visible() {
                    this.search.set_text("");
                }
            }
        ));
    }

    pub fn mark_dirty(&self) {
        self.dirty.set(true);
    }

    fn populate(self: &Rc<Self>) {
        let Some(shell) = self.shell.upgrade() else { return };
        self.grid.remove_all();

        // Build the search index first: the grid's filter/sort callbacks read it while
        // children are being appended, so it must not be borrowed mutably then.
        let entries: Vec<Entry> = shell
            .apps
            .borrow()
            .list
            .iter()
            .map(|app| {
                let name = app.display_name().to_string();
                let mut haystack = name.to_lowercase();
                let extras = [
                    app.description().map(|d| d.to_string()),
                    app.executable().map(|e| e.to_string_lossy().into_owned()),
                    app.id().map(|d| d.to_string()),
                ];
                for extra in extras.into_iter().flatten() {
                    haystack.push(' ');
                    haystack.push_str(&extra.to_lowercase());
                }
                if let Some(d) = app.downcast_ref::<gio_unix::DesktopAppInfo>() {
                    for k in d.keywords() {
                        haystack.push(' ');
                        haystack.push_str(&k.to_lowercase());
                    }
                }
                Entry { app: app.clone(), name, haystack }
            })
            .collect();
        let cells: Vec<(gio::AppInfo, String)> = entries.iter().map(|e| (e.app.clone(), e.name.clone())).collect();
        *self.entries.borrow_mut() = entries;

        for (i, (app, name)) in cells.iter().enumerate() {
            let image = apps::app_image(Some(app), "", 48);
            let label = gtk::Label::new(Some(name));
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_max_width_chars(12);
            label.set_justify(gtk::Justification::Center);
            label.add_css_class("suave-small");
            let cell = gtk::Box::new(gtk::Orientation::Vertical, 6);
            cell.append(&image);
            cell.append(&label);

            let child = gtk::FlowBoxChild::new();
            child.set_child(Some(&cell));
            child.set_widget_name(&i.to_string());
            child.set_tooltip_text(app.description().as_deref().or(Some(name)));
            self.attach_pin_menu(&child, app);
            self.grid.append(&child);
        }
        self.dirty.set(false);
    }

    /// Right-click an app to pin/unpin it.
    fn attach_pin_menu(self: &Rc<Self>, child: &gtk::FlowBoxChild, app: &gio::AppInfo) {
        let Some(id) = app.id().map(|s| s.to_string()) else { return };
        let click = gtk::GestureClick::new();
        click.set_button(3);
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            child,
            move |_, _, _, _| {
                let Some(shell) = this.shell.upgrade() else { return };
                let pinned = shell.is_pinned(&id);
                let popover = gtk::Popover::new();
                popover.add_css_class("suave-popover");
                popover.set_has_arrow(false);
                let button = gtk::Button::with_label(if pinned { "Unpin from Dock" } else { "Pin to Dock" });
                button.add_css_class("suave-flat");
                let id = id.clone();
                button.connect_clicked(glib::clone!(
                    #[weak]
                    popover,
                    move |_| {
                        popover.popdown();
                        if let Some(shell) = this.shell.upgrade() {
                            shell.set_pinned(&id, !pinned);
                        }
                    }
                ));
                popover.set_child(Some(&button));
                popover.set_parent(&child);
                popover.connect_closed(|p| {
                    let p = p.clone();
                    glib::idle_add_local_once(move || p.unparent());
                });
                popover.popup();
            }
        ));
        child.add_controller(click);
    }

    fn first_visible(&self) -> Option<gtk::FlowBoxChild> {
        (0..)
            .map_while(|i| self.grid.child_at_index(i))
            .find(|c| c.is_child_visible())
    }

    fn select_first(&self) {
        match self.first_visible() {
            Some(child) => self.grid.select_child(&child),
            None => self.grid.unselect_all(),
        }
    }

    fn launch_child(&self, child: &gtk::FlowBoxChild) {
        let index = child.widget_name().parse::<usize>().ok();
        let app = index.and_then(|i| self.entries.borrow().get(i).map(|e| e.app.clone()));
        if let Some(app) = app {
            self.window.set_visible(false);
            apps::launch(&app);
        }
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    pub fn hide(&self) {
        self.window.set_visible(false);
    }

    pub fn show(self: &Rc<Self>) {
        if self.dirty.get() {
            self.populate();
        }
        self.search.set_text("");
        self.window.present();
        self.search.grab_focus();
        self.select_first();
    }
}
