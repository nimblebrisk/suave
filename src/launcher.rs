// SPDX-License-Identifier: GPL-3.0-or-later
//! App launcher: a searchable grid of installed applications.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::KeyboardMode;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::apps;
use crate::file_search::{self, Found};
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
    /// The answer to a sum or conversion, above the apps.
    answer: gtk::Box,
    /// Commands and files matching the search, below the apps.
    extras: gtk::Box,
    /// What Enter does, when it isn't launching the first app.
    enter: RefCell<Option<Rc<dyn Fn()>>>,
    files: RefCell<Option<Rc<Vec<Found>>>>,
    indexing: Cell<bool>,
}

/// Something the launcher can do besides opening apps.
struct Command {
    title: &'static str,
    keywords: &'static str,
    icon: &'static str,
    args: &'static [&'static str],
}

const fn command(title: &'static str, keywords: &'static str, icon: &'static str, args: &'static [&'static str]) -> Command {
    Command { title, keywords, icon, args }
}

const COMMANDS: &[Command] = &[
    command("Lock Screen", "lock", "system-lock-screen-symbolic", &["lock"]),
    command("Suspend", "sleep", "weather-clear-night-symbolic", &["suspend"]),
    command("Restart…", "restart reboot", "system-reboot-symbolic", &["power-menu"]),
    command("Shut Down…", "shutdown power off turn off", "system-shutdown-symbolic", &["power-menu"]),
    command("Log Out…", "logout sign out", "system-log-out-symbolic", &["power-menu"]),
    command("Screenshot of an Area", "capture snip", "camera-photo-symbolic", &["screenshot", "area"]),
    command("Screenshot of the Screen", "capture", "camera-photo-symbolic", &["screenshot", "screen"]),
    command("Record the Screen", "screen recording video capture stop", "media-record-symbolic", &["record"]),
    command("Record an Area", "screen recording video capture", "media-record-symbolic", &["record", "area"]),
    command("Clipboard History", "paste copy", "edit-paste-symbolic", &["clipboard"]),
    command("Emoji", "smiley symbol", "face-smile-symbolic", &["emoji"]),
    command("Display Settings", "monitor resolution wallpaper background night light dock colors", "video-display-symbolic", &["settings", "display"]),
    command("Sound Settings", "audio speakers microphone volume", "audio-volume-high-symbolic", &["settings", "sound"]),
    command("Network Settings", "wifi wi-fi bluetooth internet", "network-wireless-symbolic", &["settings", "network"]),
    command("Printers", "printing print test page", "printer-symbolic", &["settings", "printers"]),
    command("Power Settings", "battery sleep lid", "battery-symbolic", &["settings", "power"]),
    command("Keyboard Shortcuts", "keys bindings", "input-keyboard-symbolic", &["settings", "shortcuts"]),
    command("Suave Settings", "preferences options", "preferences-system-symbolic", &["settings"]),
];

/// Commands whose title or keywords start a word with `query`.
fn matching_commands(query: &str) -> impl Iterator<Item = &'static Command> {
    COMMANDS.iter().filter(move |c| {
        let title = c.title.to_lowercase();
        query.len() >= 2
            && (title.starts_with(query)
                || c.keywords.starts_with(query)
                || title.split_whitespace().chain(c.keywords.split_whitespace()).any(|w| w.starts_with(query)))
    })
}

fn result_row(icon: &gio::Icon, title: &str, subtitle: Option<&str>) -> gtk::Button {
    let image = gtk::Image::from_gicon(icon);
    image.set_pixel_size(22);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let name = gtk::Label::new(Some(title));
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    text.append(&name);
    if let Some(subtitle) = subtitle {
        let small = gtk::Label::new(Some(subtitle));
        small.set_xalign(0.0);
        small.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        small.add_css_class("suave-dim");
        small.add_css_class("suave-small");
        text.append(&small);
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.append(&image);
    row.append(&text);
    let button = gtk::Button::new();
    button.add_css_class("suave-flat");
    button.add_css_class("suave-result");
    button.set_child(Some(&row));
    button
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
        search.set_placeholder_text(Some("Search apps and files, or type a sum…"));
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

        let answer = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let extras = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let results = gtk::Box::new(gtk::Orientation::Vertical, 8);
        results.append(&answer);
        results.append(&grid);
        results.append(&extras);

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_vexpand(true);
        scroll.set_child(Some(&results));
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
            answer,
            extras,
            enter: RefCell::default(),
            files: RefCell::default(),
            indexing: Cell::new(false),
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
                this.update_results();
            }
        ));

        // The search box takes Escape for itself once something is typed.
        self.search.connect_stop_search(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.hide()
        ));

        self.search.connect_activate(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                // Show the results for everything typed before acting on them.
                *this.query.borrow_mut() = this.search.text().trim().to_lowercase();
                this.grid.invalidate_filter();
                this.grid.invalidate_sort();
                this.update_results();
                let other = this.enter.borrow().clone();
                if let Some(run) = other {
                    run();
                } else if let Some(child) = this.first_visible() {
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
                    this.files.replace(None);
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

    /// The calculator, commands and files for what's been typed.
    fn update_results(self: &Rc<Self>) {
        crate::util::clear_box(&self.answer);
        crate::util::clear_box(&self.extras);
        let query = self.query.borrow().clone();
        let mut enter: Option<(Rc<dyn Fn()>, gtk::Button)> = None;

        if let Some(value) = suave::calc::answer(&query) {
            let row = result_row(&gio::ThemedIcon::new("accessories-calculator-symbolic").upcast(), &value, Some("Press Enter to copy"));
            row.add_css_class("suave-answer");
            let weak = Rc::downgrade(self);
            let copy: Rc<dyn Fn()> = Rc::new(move || {
                let Some(this) = weak.upgrade() else { return };
                gtk::prelude::WidgetExt::display(&this.window).clipboard().set_text(&value);
                this.window.set_visible(false);
            });
            let run = copy.clone();
            row.connect_clicked(move |_| run());
            self.answer.append(&row);
            enter = Some((copy, row));
        }

        // An app whose name matches wins Enter over commands and files.
        let app_named = {
            let entries = self.entries.borrow();
            !query.is_empty() && entries.iter().any(|e| score(e, &query).is_some_and(|s| s <= 2))
        };
        let any_app = self.first_visible().is_some();

        for command in matching_commands(&query).take(4) {
            let row = result_row(&gio::ThemedIcon::new(command.icon).upcast(), command.title, None);
            let weak = Rc::downgrade(self);
            let run: Rc<dyn Fn()> = Rc::new(move || {
                let Some(this) = weak.upgrade() else { return };
                this.window.set_visible(false);
                if let Some(shell) = this.shell.upgrade()
                    && let Err(e) = shell.handle_command(command.args)
                {
                    eprintln!("suave: {e}");
                }
            });
            let click = run.clone();
            row.connect_clicked(move |_| click());
            self.extras.append(&row);
            if enter.is_none() && !app_named {
                enter = Some((run, row));
            }
        }

        if query.len() >= 2 && enter.as_ref().is_none_or(|(_, row)| !row.has_css_class("suave-answer")) {
            match self.files.borrow().clone() {
                Some(files) => {
                    let home = glib::home_dir();
                    for found in file_search::search(&files, &query, 6) {
                        let name = found.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let folder = found.path.parent().unwrap_or(&home);
                        let folder = folder.strip_prefix(&home).map_or_else(|_| folder.display().to_string(), |p| format!("~/{}", p.display()));
                        let kind = if found.is_dir { "inode/directory".into() } else { gio::content_type_guess(Some(&found.path), None::<&[u8]>).0 };
                        let row = result_row(&gio::content_type_get_symbolic_icon(&kind), &name, Some(folder.trim_end_matches('/')));
                        let (weak, path) = (Rc::downgrade(self), found.path.clone());
                        let open: Rc<dyn Fn()> = Rc::new(move || {
                            if let Some(this) = weak.upgrade() {
                                this.window.set_visible(false);
                            }
                            let uri = gio::File::for_path(&path).uri();
                            let context = gtk::gdk::Display::default().map(|d| d.app_launch_context());
                            if let Err(e) = gio::AppInfo::launch_default_for_uri(&uri, context.as_ref()) {
                                eprintln!("suave: couldn't open {uri}: {e}");
                            }
                        });
                        let click = open.clone();
                        row.connect_clicked(move |_| click());
                        self.extras.append(&row);
                        if enter.is_none() && !any_app {
                            enter = Some((open, row));
                        }
                    }
                }
                None => self.index_files(),
            }
        }

        match enter {
            Some((run, row)) => {
                row.add_css_class("suave-default");
                self.grid.unselect_all();
                self.enter.replace(Some(run));
            }
            None => {
                self.enter.replace(None);
                self.select_first();
            }
        }
    }

    /// Reads the file names in the background, then shows matches for them.
    fn index_files(self: &Rc<Self>) {
        if self.indexing.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(|| file_search::index(&glib::home_dir())).await.unwrap_or_default();
            let Some(this) = weak.upgrade() else { return };
            this.indexing.set(false);
            if this.window.is_visible() {
                this.files.replace(Some(Rc::new(found)));
                this.update_results();
            }
        });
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
        self.update_results();
    }
}
