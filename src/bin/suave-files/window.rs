// SPDX-License-Identifier: GPL-3.0-or-later
//! A Files window: header with back/forward, path bar and search; the sidebar; the folder
//! as a grid or a list; the status bar with free space and running operations.
//!
//! The folder comes from a `GtkDirectoryList` (loaded in the background in batches and kept
//! up to date by the kernel's change notifications), through the hidden-file filter and the
//! sorter, into a `GtkGridView` or `GtkListView`, which only make widgets for the rows on
//! screen: a folder of 20 000 files costs about as much to show as one of 50.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use crate::{archive, recent};
use crate::drives::Volume;
use crate::ops::{self, Kind};
use crate::pathbar::PathBar;
use crate::prefs::{SortBy, ViewMode};
use crate::sidebar::{Place, Sidebar};
use crate::thumbs::Ticket;
use crate::{Files, clip, dialogs, item, launch, props, search, trash};

/// Calls `$body` with `$this` (an upgraded `Rc`) if the window still exists.
macro_rules! cb {
    ($rc:expr, $this:ident => move || $body:expr) => {{
        let weak = std::rc::Rc::downgrade($rc);
        move || {
            if let Some($this) = weak.upgrade() {
                $body;
            }
        }
    }};
    ($rc:expr, $this:ident => move |$($arg:ident : $ty:ty),*| $body:expr) => {{
        let weak = std::rc::Rc::downgrade($rc);
        move |$($arg: $ty),*| {
            if let Some($this) = weak.upgrade() {
                $body;
            }
        }
    }};
    ($rc:expr, $this:ident => move |$($arg:pat_param),*| $body:expr) => {{
        let weak = std::rc::Rc::downgrade($rc);
        move |$($arg),*| {
            if let Some($this) = weak.upgrade() {
                $body;
            }
        }
    }};
}
pub(crate) use cb;

#[derive(Clone)]
pub enum Location {
    Folder(gio::File),
    Recent,
    Trash,
}

impl Location {
    pub fn folder(&self) -> Option<&gio::File> {
        match self {
            Location::Folder(f) => Some(f),
            Location::Recent | Location::Trash => None,
        }
    }

    fn same(&self, other: &Location) -> bool {
        match (self, other) {
            (Location::Folder(a), Location::Folder(b)) => a.equal(b),
            (Location::Trash, Location::Trash) | (Location::Recent, Location::Recent) => true,
            _ => false,
        }
    }
}

/// A tab that isn't on screen keeps only where it was; the one set of views shows the other.
struct Tab {
    location: Location,
    back: Vec<HistoryEntry>,
    forward: Vec<HistoryEntry>,
    select: Vec<gio::File>,
}

struct HistoryEntry {
    location: Location,
    /// What was selected when leaving, to select again when coming back.
    select: Vec<gio::File>,
}

/// Something the toast or menu can do.
pub type ToastAction<'a> = Option<(&'a str, Rc<dyn Fn()>)>;
type WinFn = Rc<dyn Fn(&Rc<Window>)>;

pub enum Undo {
    Trashed(Vec<trash::Item>),
    Moved(Vec<(gio::File, gio::File)>),
    Renamed { from: gio::File, to: gio::File },
    Created(Vec<gio::File>),
}

/// A bound item widget: which list item it shows.
pub(crate) struct Bound {
    pub item: gtk::ListItem,
    pub info: gio::FileInfo,
}

pub struct Window {
    pub(crate) files: Rc<Files>,
    pub window: gtk::ApplicationWindow,
    pub(crate) location: RefCell<Location>,
    tabs: RefCell<Vec<Tab>>,
    tab: Cell<usize>,
    tab_bar: gtk::Box,
    recent_store: gio::ListStore,
    back: RefCell<Vec<HistoryEntry>>,
    forward: RefCell<Vec<HistoryEntry>>,
    pub(crate) dir_list: gtk::DirectoryList,
    trash_lists: gio::ListStore,
    trash_model: gtk::FlattenListModel,
    search_store: gio::ListStore,
    pub(crate) filter: gtk::FilterListModel,
    hidden_filter: gtk::CustomFilter,
    pub(crate) sorted: gtk::SortListModel,
    pub(crate) selection: gtk::MultiSelection,
    pub(crate) grid: gtk::GridView,
    pub(crate) list: gtk::ListView,
    grid_scroll: gtk::ScrolledWindow,
    list_scroll: gtk::ScrolledWindow,
    list_header: gtk::Box,
    content: gtk::Stack,
    message_icon: gtk::Image,
    message_title: gtk::Label,
    message_text: gtk::Label,
    pathbar: Rc<PathBar>,
    header_stack: gtk::Stack,
    pub(crate) search_entry: gtk::SearchEntry,
    search_button: gtk::ToggleButton,
    view_button: gtk::Button,
    sidebar: Rc<Sidebar>,
    status: gtk::Label,
    free: gtk::Label,
    ops_box: gtk::Box,
    toast: gtk::Revealer,
    toast_label: gtk::Label,
    toast_button: gtk::Button,
    toast_action: RefCell<Option<Rc<dyn Fn()>>>,
    toast_serial: Cell<u32>,
    trash_bar: gtk::Box,
    pub(crate) overlay: gtk::Overlay,
    pub(crate) menu: gtk::PopoverMenu,
    pending_select: RefCell<Vec<gio::File>>,
    /// What's selected, so a row replaced because its file changed on disk stays selected.
    selected_record: RefCell<Vec<gio::File>>,
    /// Until when to wait for new items to show up (the folder monitor is a little late).
    pending_until: Cell<Option<std::time::Instant>>,
    pub(crate) tickets: RefCell<HashMap<usize, Ticket>>,
    pub(crate) bound: RefCell<HashMap<usize, Bound>>,
    search_job: RefCell<Option<search::Search>>,
    search_running: Cell<bool>,
    search_truncated: Cell<bool>,
    search_timer: RefCell<Option<glib::SourceId>>,
    attach_timer: RefCell<Option<glib::SourceId>>,
    /// The preferences the window shows now.
    applied: RefCell<Option<crate::prefs::Prefs>>,
    undo: RefCell<Option<Undo>>,
    can_write: Cell<bool>,
    pub(crate) trash_origins: RefCell<HashMap<PathBuf, String>>,
    pub(crate) drop_action: Cell<gdk::DragAction>,
    serial: Cell<u64>,
}

fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.set_tooltip_text(Some(tooltip));
    b.add_css_class("suave-flat");
    b.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    b
}

impl Window {
    pub fn new(files: &Rc<Files>, location: Location, select: Vec<gio::File>) -> Rc<Self> {
        let prefs = files.prefs.borrow().clone();
        let window = gtk::ApplicationWindow::builder()
            .application(&files.app)
            .title("Files")
            .default_width(prefs.width)
            .default_height(prefs.height)
            .icon_name(crate::APP_ID)
            .build();
        window.add_css_class("suave-app");
        window.add_css_class("suave-files");

        // Header: back, forward | path bar or search | search, view, menu.
        let header = gtk::HeaderBar::new();
        let nav = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let back_button = icon_button("go-previous-symbolic", "Back");
        back_button.set_action_name(Some("win.back"));
        let forward_button = icon_button("go-next-symbolic", "Forward");
        forward_button.set_action_name(Some("win.forward"));
        nav.append(&back_button);
        nav.append(&forward_button);
        header.pack_start(&nav);
        let pathbar = PathBar::new();
        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Search this folder and the ones in it"));
        search_entry.set_hexpand(true);
        let header_stack = gtk::Stack::new();
        header_stack.set_hexpand(true);
        header_stack.set_transition_type(gtk::StackTransitionType::None);
        header_stack.add_named(&pathbar.widget, Some("path"));
        header_stack.add_named(&search_entry, Some("search"));
        header_stack.set_margin_start(6);
        header_stack.set_margin_end(6);
        header.set_title_widget(Some(&header_stack));
        let menu_button = gtk::MenuButton::new();
        menu_button.set_icon_name("open-menu-symbolic");
        menu_button.set_tooltip_text(Some("Menu"));
        menu_button.add_css_class("suave-flat");
        menu_button.set_menu_model(Some(&main_menu()));
        let view_button = icon_button("view-list-symbolic", "Show as List (Ctrl+2)");
        view_button.set_action_name(Some("win.toggle-view"));
        let search_button = gtk::ToggleButton::new();
        search_button.set_icon_name("system-search-symbolic");
        search_button.set_tooltip_text(Some("Search (Ctrl+F)"));
        search_button.add_css_class("suave-flat");
        header.pack_end(&menu_button);
        header.pack_end(&view_button);
        header.pack_end(&search_button);
        window.set_titlebar(Some(&header));

        // Models.
        let dir_list = gtk::DirectoryList::new(Some(item::ATTRIBUTES), gio::File::NONE);
        dir_list.set_monitored(true);
        let trash_lists = gio::ListStore::new::<gio::ListModel>();
        let trash_model = gtk::FlattenListModel::new(Some(trash_lists.clone()));
        let search_store = gio::ListStore::new::<gio::FileInfo>();
        let hidden_filter = {
            let files = Rc::downgrade(files);
            gtk::CustomFilter::new(move |obj| {
                let show = files.upgrade().is_some_and(|f| f.prefs.borrow().show_hidden);
                show || obj.downcast_ref::<gio::FileInfo>().is_some_and(|i| !item::hidden(i))
            })
        };
        let filter = gtk::FilterListModel::new(Some(dir_list.clone()), Some(hidden_filter.clone()));
        let sorted = gtk::SortListModel::new(Some(filter.clone()), Some(item::sorter(prefs.sort, prefs.reversed)));
        let selection = gtk::MultiSelection::new(Some(sorted.clone()));

        // Only the view on screen gets the model (see `apply_prefs`): the other would make
        // its own bookkeeping for every item for nothing.
        let grid = gtk::GridView::new(None::<gtk::MultiSelection>, None::<gtk::ListItemFactory>);
        grid.set_enable_rubberband(true);
        // Tab leaves the folder (to the sidebar, header) instead of walking every item:
        // arrow keys already do that.
        grid.set_tab_behavior(gtk::ListTabBehavior::Item);
        // GTK's grid does work per item for each possible column: 16 fills wide screens.
        grid.set_max_columns(16);
        grid.set_min_columns(1);
        grid.add_css_class("suave-grid");
        let list = gtk::ListView::new(None::<gtk::MultiSelection>, None::<gtk::ListItemFactory>);
        list.set_enable_rubberband(true);
        list.set_tab_behavior(gtk::ListTabBehavior::Item);
        list.add_css_class("suave-list");
        let grid_scroll = gtk::ScrolledWindow::new();
        grid_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        grid_scroll.set_child(Some(&grid));
        grid_scroll.set_vexpand(true);
        let list_scroll = gtk::ScrolledWindow::new();
        list_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        list_scroll.set_child(Some(&list));
        list_scroll.set_vexpand(true);
        let list_header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        list_header.add_css_class("suave-list-header");
        let list_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list_page.append(&list_header);
        list_page.append(&list_scroll);

        let message = gtk::Box::new(gtk::Orientation::Vertical, 8);
        message.set_valign(gtk::Align::Center);
        message.set_halign(gtk::Align::Center);
        message.add_css_class("suave-files-message");
        let message_icon = gtk::Image::new();
        message_icon.set_pixel_size(64);
        message_icon.add_css_class("suave-dim-icon");
        let message_title = gtk::Label::new(None);
        message_title.add_css_class("suave-title");
        let message_text = gtk::Label::new(None);
        message_text.add_css_class("suave-dim");
        message_text.set_wrap(true);
        message_text.set_justify(gtk::Justification::Center);
        message_text.set_max_width_chars(48);
        message.append(&message_icon);
        message.append(&message_title);
        message.append(&message_text);
        let content = gtk::Stack::new();
        content.set_transition_type(gtk::StackTransitionType::None);
        content.add_named(&grid_scroll, Some("grid"));
        content.add_named(&list_page, Some("list"));
        content.add_named(&message, Some("message"));
        content.set_vexpand(true);

        // Trash bar.
        let trash_bar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        trash_bar.add_css_class("suave-files-banner");
        let trash_text = gtk::Label::new(Some("Items here are kept until you empty the Trash."));
        trash_text.set_hexpand(true);
        trash_text.set_xalign(0.0);
        trash_text.set_wrap(true);
        let empty_button = dialogs::button("_Empty Trash…", &["suave-destructive"]);
        empty_button.set_action_name(Some("win.empty-trash"));
        trash_bar.append(&trash_text);
        trash_bar.append(&empty_button);
        trash_bar.set_visible(false);

        // Status bar.
        let ops_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let status = gtk::Label::new(None);
        status.set_xalign(0.0);
        status.set_hexpand(true);
        status.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        status.add_css_class("suave-dim");
        let free = gtk::Label::new(None);
        free.add_css_class("suave-dim");
        let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        status_bar.add_css_class("suave-statusbar");
        status_bar.append(&status);
        status_bar.append(&free);

        let tab_bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        tab_bar.add_css_class("suave-tabs");
        tab_bar.set_visible(false);

        let main = gtk::Box::new(gtk::Orientation::Vertical, 0);
        main.append(&tab_bar);
        main.append(&trash_bar);
        main.append(&content);
        main.append(&ops_box);
        main.append(&status_bar);
        main.add_css_class("suave-files-main");

        let sidebar = Sidebar::new();
        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_start_child(Some(&sidebar.widget));
        paned.set_end_child(Some(&main));
        paned.set_resize_start_child(false);
        paned.set_shrink_start_child(false);
        paned.set_shrink_end_child(false);
        paned.set_position(200);
        sidebar.widget.set_visible(prefs.sidebar);

        // Toast.
        let toast_label = gtk::Label::new(None);
        toast_label.set_wrap(true);
        toast_label.set_max_width_chars(60);
        toast_label.set_xalign(0.0);
        let toast_button = dialogs::button("_Undo", &["suave-flat", "suave-accent-text"]);
        let toast_close = icon_button("window-close-symbolic", "Dismiss");
        let toast_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        toast_box.add_css_class("suave-toast");
        toast_box.append(&toast_label);
        toast_box.append(&toast_button);
        toast_box.append(&toast_close);
        let toast = gtk::Revealer::new();
        toast.set_child(Some(&toast_box));
        toast.set_halign(gtk::Align::Center);
        toast.set_valign(gtk::Align::End);
        toast.set_margin_bottom(36);
        toast.set_transition_type(gtk::RevealerTransitionType::None);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&paned));
        overlay.add_overlay(&toast);
        window.set_child(Some(&overlay));

        let menu = gtk::PopoverMenu::from_model(None::<&gio::MenuModel>);
        menu.set_parent(&overlay);
        menu.set_has_arrow(false);
        menu.set_halign(gtk::Align::Start);

        let this = Rc::new(Self {
            files: files.clone(),
            window,
            location: RefCell::new(location.clone()),
            tabs: RefCell::new(vec![Tab { location: location.clone(), back: Vec::new(), forward: Vec::new(), select: Vec::new() }]),
            tab: Cell::new(0),
            tab_bar,
            recent_store: gio::ListStore::new::<gio::FileInfo>(),
            back: RefCell::default(),
            forward: RefCell::default(),
            dir_list,
            trash_lists,
            trash_model,
            search_store,
            filter,
            hidden_filter,
            sorted,
            selection,
            grid,
            list,
            grid_scroll,
            list_scroll,
            list_header,
            content,
            message_icon,
            message_title,
            message_text,
            pathbar,
            header_stack,
            search_entry,
            search_button,
            view_button,
            sidebar,
            status,
            free,
            ops_box,
            toast,
            toast_label,
            toast_button,
            toast_action: RefCell::default(),
            toast_serial: Cell::new(0),
            trash_bar,
            overlay,
            menu,
            pending_select: RefCell::default(),
            selected_record: RefCell::default(),
            pending_until: Cell::new(None),
            tickets: RefCell::default(),
            bound: RefCell::default(),
            search_job: RefCell::default(),
            search_running: Cell::new(false),
            search_truncated: Cell::new(false),
            search_timer: RefCell::default(),
            attach_timer: RefCell::default(),
            applied: RefCell::default(),
            undo: RefCell::default(),
            can_write: Cell::new(false),
            trash_origins: RefCell::default(),
            drop_action: Cell::new(gdk::DragAction::COPY),
            serial: Cell::new(0),
        });

        this.connect_views();
        this.connect_signals(&toast_close);
        this.add_actions();
        this.rebuild_sidebar();
        this.apply_prefs();
        this.load(location, select);
        this
    }

    // ----- signals -----

    fn connect_signals(self: &Rc<Self>, toast_close: &gtk::Button) {
        self.dir_list.connect_loading_notify(cb!(self, this => move |l| {
            if !l.is_loading() {
                this.attach_listing();
            }
            this.update_content();
        }));
        self.dir_list.connect_error_notify(cb!(self, this => move |_| this.update_content()));
        self.sorted.connect_items_changed(cb!(self, this => move |_, pos, removed, added| {
            this.keep_selected(pos, removed, added);
            this.select_pending();
            this.update_content();
        }));
        self.selection.connect_selection_changed(cb!(self, this => move |_, _, _| {
            this.record_selection();
            this.update_status();
            this.update_actions();
        }));
        self.grid.connect_activate(cb!(self, this => move |_, pos| this.activate(pos)));
        self.list.connect_activate(cb!(self, this => move |_, pos| this.activate(pos)));

        self.pathbar.connect_navigate(cb!(self, this => move |file| this.navigate(Location::Folder(file), Vec::new())));
        self.pathbar.connect_submit(cb!(self, this => move |text| this.go_to_typed(&text)));

        self.search_button.connect_toggled(cb!(self, this => move |b| {
            if b.is_active() {
                this.start_search_mode("");
            } else {
                this.stop_search_mode();
            }
        }));
        self.search_entry.connect_search_changed(cb!(self, this => move |_| this.search_changed()));
        self.search_entry.connect_stop_search(cb!(self, this => move |_| this.stop_search_mode()));
        // Down from the search field goes to the results.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            if matches!(key, gdk::Key::Down | gdk::Key::KP_Down) && this.sorted.n_items() > 0 {
                this.focus_view(true);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.search_entry.add_controller(keys);
        self.search_entry.connect_activate(cb!(self, this => move |_| {
            if this.sorted.n_items() > 0 {
                this.focus_view(true);
            }
        }));

        self.sidebar.connect_open(cb!(self, this => move |place| this.open_place(place)));
        self.sidebar.connect_menu(cb!(self, this => move |(place, widget, x, y)| this.place_menu(&place, &widget, x, y)));
        self.sidebar.connect_eject(cb!(self, this => move |volume| this.eject(&volume)));
        self.sidebar.connect_drop(cb!(self, this => move |(place, files, action)| match place {
            Place::Trash => this.start_op(Kind::Trash, files, None),
            other => {
                if let Some(folder) = other.folder() {
                    this.drop_files(files, &folder, action);
                }
            }
        }));

        toast_close.connect_clicked(cb!(self, this => move |_| this.toast.set_reveal_child(false)));
        self.toast_button.connect_clicked(cb!(self, this => move |_| {
            this.toast.set_reveal_child(false);
            let action = this.toast_action.borrow().clone();
            if let Some(f) = action {
                f();
            }
        }));

        // Mouse back/forward buttons.
        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed(cb!(self, this => move |g, _, _, _| match g.current_button() {
            8 => this.go_back(),
            9 => this.go_forward(),
            _ => {}
        }));
        self.window.add_controller(click);

        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |w| {
            if let Some(this) = weak.upgrade() {
                let (width, height) = (w.default_width(), w.default_height());
                this.files.update_prefs(|p| {
                    p.width = width;
                    p.height = height;
                });
                this.search_job.replace(None);
                this.tickets.borrow_mut().clear();
                this.menu.unparent();
            }
            glib::Propagation::Proceed
        });
    }

    // ----- navigation -----

    pub fn location(&self) -> Location {
        self.location.borrow().clone()
    }

    pub fn folder(&self) -> Option<gio::File> {
        self.location.borrow().folder().cloned()
    }

    pub fn navigate(self: &Rc<Self>, location: Location, select: Vec<gio::File>) {
        if self.location.borrow().same(&location) && !self.searching() {
            // Already here: just point out the items.
            if !select.is_empty() {
                self.pending_until.set(None);
                self.pending_select.replace(select);
                self.select_pending();
                self.focus_view(false);
            }
            return;
        }
        let entry = HistoryEntry { location: self.location(), select: self.selected_files() };
        self.back.borrow_mut().push(entry);
        self.forward.borrow_mut().clear();
        self.load(location, select);
    }

    pub fn go_back(self: &Rc<Self>) {
        let Some(entry) = self.back.borrow_mut().pop() else { return };
        self.forward.borrow_mut().push(HistoryEntry { location: self.location(), select: self.selected_files() });
        self.load(entry.location, entry.select);
    }

    pub fn go_forward(self: &Rc<Self>) {
        let Some(entry) = self.forward.borrow_mut().pop() else { return };
        self.back.borrow_mut().push(HistoryEntry { location: self.location(), select: self.selected_files() });
        self.load(entry.location, entry.select);
    }

    pub fn go_up(self: &Rc<Self>) {
        let Some(folder) = self.folder() else { return };
        if let Some(parent) = folder.parent() {
            // Coming up from a folder selects it.
            self.navigate(Location::Folder(parent), vec![folder]);
        }
    }

    fn load(self: &Rc<Self>, location: Location, select: Vec<gio::File>) {
        self.stop_search_quietly();
        self.serial.set(self.serial.get() + 1);
        self.location.replace(location.clone());
        // Emptying the old folder below would use up the selection meant for the new one.
        self.pending_select.borrow_mut().clear();
        self.trash_origins.borrow_mut().clear();
        match &location {
            Location::Folder(folder) => {
                self.trash_lists.remove_all();
                // Sorting once at the end is much cheaper than after every batch the
                // folder arrives in: show the listing when it's done, or after a moment for
                // slow folders.
                self.filter.set_model(None::<&gio::ListModel>);
                self.dir_list.set_file(Some(folder));
                if let Some(t) = self.attach_timer.borrow_mut().take() {
                    t.remove();
                }
                let weak = Rc::downgrade(self);
                let id = glib::timeout_add_local_once(Duration::from_millis(250), move || {
                    if let Some(this) = weak.upgrade() {
                        this.attach_timer.borrow_mut().take();
                        this.attach_listing();
                    }
                });
                self.attach_timer.replace(Some(id));
                self.pathbar.set_location(folder);
                self.sidebar.select(Some(folder), false);
                self.trash_bar.set_visible(false);
                let title = self.pathbar_title(folder);
                self.window.set_title(Some(&title));
                self.query_folder(folder);
            }
            Location::Recent => {
                self.dir_list.set_file(gio::File::NONE);
                self.trash_lists.remove_all();
                self.fill_recent();
                self.filter.set_model(Some(&self.recent_store));
                self.pathbar.set_title("document-open-recent-symbolic", "Recent");
                self.sidebar.select_recent();
                self.trash_bar.set_visible(false);
                self.window.set_title(Some("Recent"));
                self.can_write.set(false);
                self.free.set_text("");
            }
            Location::Trash => {
                self.dir_list.set_file(gio::File::NONE);
                self.trash_lists.remove_all();
                for dir in self.files.trash_dirs() {
                    let l = gtk::DirectoryList::new(Some(item::ATTRIBUTES), Some(&gio::File::for_path(dir.files())));
                    l.set_monitored(true);
                    l.connect_loading_notify(cb!(self, this => move |_| this.update_content()));
                    self.trash_lists.append(&l);
                }
                self.filter.set_model(Some(&self.trash_model));
                self.pathbar.set_title("user-trash-symbolic", "Trash");
                self.sidebar.select(None, true);
                self.trash_bar.set_visible(true);
                self.window.set_title(Some("Trash"));
                self.can_write.set(false);
                self.free.set_text("");
            }
        }
        // Recent keeps its newest-first order.
        let prefs = self.files.prefs.borrow().clone();
        match location {
            Location::Recent => self.sorted.set_sorter(None::<&gtk::Sorter>),
            _ if self.sorted.sorter().is_none() => self.sorted.set_sorter(Some(&item::sorter(prefs.sort, prefs.reversed))),
            _ => {}
        }
        self.tabs.borrow_mut()[self.tab.get()].location = location.clone();
        self.rebuild_tabs();
        self.grid_scroll.vadjustment().set_value(0.0);
        self.list_scroll.vadjustment().set_value(0.0);
        self.pending_until.set(None);
        self.selected_record.borrow_mut().clear();
        self.pending_select.replace(select);
        self.select_pending();
        self.update_content();
        self.update_actions();
        self.focus_view(false);
    }

    /// Shows the folder being listed (see `load`).
    fn attach_listing(&self) {
        if let Some(t) = self.attach_timer.borrow_mut().take() {
            t.remove();
        }
        let is_folder = matches!(*self.location.borrow(), Location::Folder(_));
        let attached = self.filter.model().is_some_and(|m| m == self.dir_list.clone().upcast::<gio::ListModel>());
        if is_folder && !self.searching() && !attached {
            self.filter.set_model(Some(&self.dir_list));
            self.select_pending();
        }
    }

    fn pathbar_title(&self, folder: &gio::File) -> String {
        if folder.path().is_some_and(|p| p == glib::home_dir()) {
            return "Home".into();
        }
        if folder.path().as_deref() == Some(std::path::Path::new("/")) {
            return "Computer".into();
        }
        crate::ops::display_name(folder)
    }

    /// Whether we may add files here, and the free space on its drive.
    fn query_folder(self: &Rc<Self>, folder: &gio::File) {
        let serial = self.serial.get();
        self.can_write.set(false);
        self.free.set_text("");
        let weak = Rc::downgrade(self);
        let f = folder.clone();
        glib::spawn_future_local(async move {
            let writable = f.query_info_future("access::can-write", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await.map(|i| i.boolean("access::can-write")).unwrap_or(false);
            let free = f.query_filesystem_info_future("filesystem::free", glib::Priority::LOW).await.ok().map(|i| i.attribute_uint64("filesystem::free"));
            let Some(this) = weak.upgrade() else { return };
            if this.serial.get() != serial {
                return;
            }
            this.can_write.set(writable);
            if let Some(free) = free.filter(|f| *f > 0) {
                this.free.set_text(&format!("{} free", glib::format_size(free)));
            }
            this.update_actions();
        });
    }

    fn go_to_typed(self: &Rc<Self>, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let file = if text.contains("://") {
            gio::File::for_uri(text)
        } else {
            let base = self.folder().and_then(|f| f.path());
            gio::File::for_path(crate::pathbar::expand(text, base.as_deref()))
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let info = file.query_info_future("standard::type", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await;
            let Some(this) = weak.upgrade() else { return };
            match info {
                Ok(i) if i.file_type() == gio::FileType::Directory => this.navigate(Location::Folder(file), Vec::new()),
                // A file: open its folder with it selected.
                Ok(_) => {
                    if let Some(parent) = file.parent() {
                        this.navigate(Location::Folder(parent), vec![file]);
                    }
                }
                Err(e) => this.show_toast(&format!("Can't open “{}”: {}", file.parse_name(), e.message()), None),
            }
        });
    }

    pub fn open_place(self: &Rc<Self>, place: Place) {
        match place {
            Place::Folder { file, .. } => self.navigate(Location::Folder(file), Vec::new()),
            Place::Trash => self.navigate(Location::Trash, Vec::new()),
            Place::Recent => self.navigate(Location::Recent, Vec::new()),
            Place::Volume(v) => self.open_volume(&v),
        }
    }

    fn open_volume(self: &Rc<Self>, v: &Volume) {
        if let Some(m) = &v.mount {
            self.navigate(Location::Folder(gio::File::for_path(m)), Vec::new());
            return;
        }
        if v.locked {
            self.ask_unlock(v, "This drive is encrypted. Enter its passphrase to open it.");
            return;
        }
        self.mount_and_open(&v.object);
    }

    fn ask_unlock(self: &Rc<Self>, v: &Volume, text: &str) {
        let title = format!("Unlock “{}”", v.name);
        let volume = v.clone();
        dialogs::ask_secret(&self.window, &title, text, cb!(self, this => move |pass: String| {
            let weak = Rc::downgrade(&this);
            let volume = volume.clone();
            this.files.drives.unlock(&volume.object.clone(), &pass, move |r| {
                let Some(this) = weak.upgrade() else { return };
                match r {
                    Ok(clear) => this.mount_and_open(&clear),
                    // UDisks says "Incorrect passphrase" (cryptsetup's wording varies).
                    Err(e) if e.to_lowercase().contains("passphrase") || e.to_lowercase().contains("key") => {
                        this.ask_unlock(&volume, "That passphrase didn't work. Try again.");
                    }
                    Err(e) => this.show_toast(&format!("Couldn't unlock it: {e}"), None),
                }
            });
        }));
    }

    fn mount_and_open(self: &Rc<Self>, object: &str) {
        let weak = Rc::downgrade(self);
        self.status.set_text("Opening drive…");
        self.files.drives.mount(object, move |r| {
            let Some(this) = weak.upgrade() else { return };
            match r {
                Ok(path) => this.navigate(Location::Folder(gio::File::for_path(path)), Vec::new()),
                Err(e) => {
                    this.update_status();
                    this.show_toast(&format!("Couldn't open the drive: {e}"), None);
                }
            }
        });
    }

    pub fn eject(self: &Rc<Self>, v: &Volume) {
        // Step out of the drive first, so this window doesn't keep it busy.
        if let (Some(m), Some(folder)) = (&v.mount, self.folder())
            && folder.path().is_some_and(|p| p.starts_with(m))
        {
            self.navigate(Location::Folder(gio::File::for_path(glib::home_dir())), Vec::new());
        }
        let name = v.name.clone();
        let weak = Rc::downgrade(self);
        // Our own folder listing would keep the drive busy for a moment.
        self.files.drives.eject(v, move |r| {
            let Some(this) = weak.upgrade() else { return };
            match r {
                Ok(()) => this.show_toast(&format!("You can unplug “{name}” now."), None),
                Err(e) => this.show_toast(&format!("Couldn't remove “{name}”: {e}"), None),
            }
        });
    }

    pub fn rebuild_sidebar(self: &Rc<Self>) {
        let volumes = self.files.drives.volumes();
        self.sidebar.rebuild(&self.files.bookmarks.list(), &volumes, self.files.trash_full.get());
        self.pathbar.set_roots(crate::sidebar::volume_roots(&volumes));
        match self.location() {
            Location::Recent => self.sidebar.select_recent(),
            loc => self.sidebar.select(loc.folder(), matches!(loc, Location::Trash)),
        }
    }

    // ----- items -----

    pub(crate) fn info_at(&self, pos: u32) -> Option<gio::FileInfo> {
        self.sorted.item(pos).and_downcast::<gio::FileInfo>()
    }

    pub fn selected_infos(&self) -> Vec<gio::FileInfo> {
        let set = self.selection.selection();
        let mut out = Vec::with_capacity(set.size() as usize);
        if let Some((iter, first)) = gtk::BitsetIter::init_first(&set) {
            out.extend(self.info_at(first));
            for pos in iter {
                out.extend(self.info_at(pos));
            }
        }
        out
    }

    pub fn selected_files(&self) -> Vec<gio::File> {
        self.selected_infos().iter().filter_map(item::file_of).collect()
    }

    /// Selects the items waiting to be selected (after a paste, rename or going back), once
    /// they show up in the folder.
    fn select_pending(&self) {
        if self.pending_select.borrow().is_empty() {
            return;
        }
        let pending = self.pending_select.borrow().clone();
        let n = self.sorted.n_items();
        let mut first = None;
        let mut found = Vec::new();
        for pos in 0..n {
            let Some(info) = self.info_at(pos) else { continue };
            let Some(file) = item::file_of(&info) else { continue };
            if let Some(i) = pending.iter().position(|p| p.equal(&file)) {
                if found.is_empty() {
                    self.selection.unselect_all();
                }
                self.selection.select_item(pos, false);
                first.get_or_insert(pos);
                found.push(i);
                if found.len() == pending.len() {
                    break;
                }
            }
        }
        if let Some(pos) = first {
            self.scroll_to(pos);
        }
        // Keep waiting for the rest while the folder is still loading, or for a moment
        // after creating them.
        let waiting = self.is_loading() || self.pending_until.get().is_some_and(|t| std::time::Instant::now() < t);
        if found.len() == pending.len() || !waiting {
            self.pending_select.borrow_mut().clear();
        }
    }

    fn record_selection(&self) {
        // Big selections (Select All) aren't worth remembering file by file.
        let record = if self.selection.selection().size() <= 500 { self.selected_files() } else { Vec::new() };
        self.selected_record.replace(record);
    }

    /// GTK replaces a row when its file changes on disk (being written, touched), which
    /// drops it from the selection: select it again.
    fn keep_selected(&self, pos: u32, removed: u32, added: u32) {
        if removed == 0 || added == 0 || self.selected_record.borrow().is_empty() {
            return;
        }
        let record = self.selected_record.borrow().clone();
        for p in pos..pos + added {
            if self.selection.is_selected(p) {
                continue;
            }
            if let Some(file) = self.info_at(p).as_ref().and_then(item::file_of)
                && record.iter().any(|f| f.equal(&file))
            {
                self.selection.select_item(p, false);
            }
        }
    }

    /// Selects files that were just made here, as soon as the folder shows them.
    fn select_soon(&self, files: Vec<gio::File>) {
        self.pending_until.set(Some(std::time::Instant::now() + Duration::from_secs(3)));
        self.pending_select.replace(files);
        self.select_pending();
    }

    fn scroll_to(&self, pos: u32) {
        let (grid, list, view) = (self.grid.clone(), self.list.clone(), self.files.prefs.borrow().view);
        // After the items are laid out.
        glib::idle_add_local_once(move || match view {
            ViewMode::Grid => grid.scroll_to(pos, gtk::ListScrollFlags::FOCUS, None),
            ViewMode::List => list.scroll_to(pos, gtk::ListScrollFlags::FOCUS, None),
        });
    }

    pub(crate) fn focus_view(&self, select_first: bool) {
        if select_first && self.selection.selection().size() == 0 && self.sorted.n_items() > 0 {
            self.selection.select_item(0, true);
        }
        let pos = gtk::BitsetIter::init_first(&self.selection.selection()).map(|(_, p)| p);
        let view = self.files.prefs.borrow().view;
        match (view, pos) {
            (ViewMode::Grid, Some(p)) => self.grid.scroll_to(p, gtk::ListScrollFlags::FOCUS, None),
            (ViewMode::List, Some(p)) => self.list.scroll_to(p, gtk::ListScrollFlags::FOCUS, None),
            _ => {}
        }
        // Scrolling only moves the focus if the view already had it (say, after typing in the
        // location field, which hands it to the header when it closes).
        let widget: gtk::Widget = match view {
            ViewMode::Grid => self.grid.clone().upcast(),
            ViewMode::List => self.list.clone().upcast(),
        };
        let inside = gtk::prelude::GtkWindowExt::focus(&self.window).is_some_and(|f| f == widget || f.is_ancestor(&widget));
        if !inside {
            widget.grab_focus();
        }
    }

    fn is_loading(&self) -> bool {
        match &*self.location.borrow() {
            _ if self.searching() => self.search_running.get(),
            Location::Recent => false,
            Location::Folder(_) => self.dir_list.is_loading(),
            Location::Trash => (0..self.trash_lists.n_items()).any(|i| self.trash_lists.item(i).and_downcast::<gtk::DirectoryList>().is_some_and(|l| l.is_loading())),
        }
    }

    /// Shows the grid, the list, or a message (empty folder, no results, error).
    fn update_content(&self) {
        let n = self.sorted.n_items();
        let loading = self.is_loading();
        let searching = self.searching();
        let error = match &*self.location.borrow() {
            Location::Folder(_) if !searching => self.dir_list.error(),
            _ => None,
        };
        let message = if let Some(e) = error {
            let text = if e.matches(gio::IOErrorEnum::PermissionDenied) {
                "You don't have permission to see what's in this folder.".to_string()
            } else if e.matches(gio::IOErrorEnum::NotFound) {
                "This folder doesn't exist (any more).".to_string()
            } else {
                e.message().to_string()
            };
            Some(("dialog-warning-symbolic", "Can't open this folder", text))
        } else if n == 0 && !loading {
            if searching {
                if self.search_entry.text().trim().is_empty() {
                    Some(("system-search-symbolic", "Search", "Type part of a name to find it in this folder and the folders inside it.".to_string()))
                } else {
                    Some(("system-search-symbolic", "Nothing found", "No names here or in the folders inside match.".to_string()))
                }
            } else if matches!(*self.location.borrow(), Location::Recent) {
                Some(("document-open-recent-symbolic", "No recent files", "Files you open show up here.".to_string()))
            } else if matches!(*self.location.borrow(), Location::Trash) {
                Some(("user-trash-symbolic", "The Trash is empty", String::new()))
            } else {
                let hidden = self.filter.model().map(|m| m.n_items()).unwrap_or(0);
                let text = if hidden > 0 && !self.files.prefs.borrow().show_hidden {
                    format!("Only hidden items are here ({hidden}). Press Ctrl+H to show them.")
                } else {
                    String::new()
                };
                Some(("folder-symbolic", "This folder is empty", text))
            }
        } else {
            None
        };
        match message {
            Some((icon, title, text)) => {
                self.message_icon.set_icon_name(Some(icon));
                self.message_title.set_text(title);
                self.message_text.set_text(&text);
                self.message_text.set_visible(!text.is_empty());
                self.content.set_visible_child_name("message");
            }
            None => self.content.set_visible_child_name(match self.files.prefs.borrow().view {
                ViewMode::Grid => "grid",
                ViewMode::List => "list",
            }),
        }
        if matches!(*self.location.borrow(), Location::Trash) {
            self.update_actions();
        }
        self.update_status();
    }

    fn update_status(&self) {
        let selected = self.selected_infos();
        let n = self.sorted.n_items();
        let text = if !selected.is_empty() {
            let files: Vec<&gio::FileInfo> = selected.iter().filter(|i| !item::is_dir(i)).collect();
            let size: i64 = files.iter().map(|i| i.size().max(0)).sum();
            if selected.len() == 1 {
                let i = &selected[0];
                if item::is_dir(i) { format!("“{}” selected", i.display_name()) } else { format!("“{}” selected ({})", i.display_name(), glib::format_size(size as u64)) }
            } else if files.is_empty() {
                format!("{} items selected", selected.len())
            } else {
                format!("{} items selected ({})", selected.len(), glib::format_size(size as u64))
            }
        } else if self.searching() {
            let base = if n == 1 { "1 result".to_string() } else { format!("{n} results") };
            if self.search_running.get() {
                format!("Searching… {base}")
            } else if self.search_truncated.get() {
                format!("{base} (showing the first {})", search::MAX_RESULTS)
            } else {
                base
            }
        } else if self.is_loading() && n == 0 {
            "Loading…".into()
        } else {
            let mut t = if n == 1 { "1 item".to_string() } else { format!("{n} items") };
            if !self.files.prefs.borrow().show_hidden && !matches!(*self.location.borrow(), Location::Trash) {
                let all = self.filter.model().map(|m| m.n_items()).unwrap_or(n);
                if all > n {
                    t.push_str(&format!(", {} hidden", all - n));
                }
            }
            t
        };
        self.status.set_text(&text);
    }

    // ----- opening -----

    fn activate(self: &Rc<Self>, pos: u32) {
        let infos = if self.selection.is_selected(pos) { self.selected_infos() } else { self.info_at(pos).into_iter().collect() };
        self.open_infos(&infos, false);
    }

    /// Opens items: one folder opens here, several in new windows; files open in apps.
    pub fn open_infos(self: &Rc<Self>, infos: &[gio::FileInfo], new_windows: bool) {
        let folders: Vec<gio::File> = infos.iter().filter(|i| item::is_dir(i)).filter_map(item::file_of).collect();
        let files: Vec<gio::File> = infos.iter().filter(|i| !item::is_dir(i)).filter_map(item::file_of).collect();
        if folders.len() == 1 && files.is_empty() && !new_windows {
            self.navigate(Location::Folder(folders[0].clone()), Vec::new());
        } else {
            for f in folders {
                self.files.open_window(Location::Folder(f), Vec::new());
            }
        }
        if !files.is_empty() {
            self.open_files(files);
        }
    }

    /// Opens files in their apps. Their real type is read first (the listing only guessed
    /// from names), and programs and scripts ask before running.
    fn open_files(self: &Rc<Self>, files: Vec<gio::File>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut plain = Vec::new();
            let mut to_ask = Vec::new();
            for f in files {
                let info = f.query_info_future("standard::content-type,access::can-execute", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await;
                let (ct, exec) = match &info {
                    Ok(i) => (i.content_type().map(|c| c.to_string()).unwrap_or_default(), i.boolean("access::can-execute")),
                    Err(_) => ("application/octet-stream".into(), false),
                };
                if launch::runnable(&ct, exec) || launch::is_script(&ct, exec) {
                    to_ask.push((f, ct));
                } else {
                    plain.push((f, ct));
                }
            }
            let Some(this) = weak.upgrade() else { return };
            for (file, _) in &plain {
                recent::add(file);
            }
            let (errors, without) = launch::open_default(&this.window, &plain);
            if let Some(e) = errors.first() {
                this.show_toast(e, None);
            }
            if let Some((_, ct)) = without.first() {
                let w = Rc::downgrade(&this);
                let all: Vec<gio::File> = without.iter().filter(|(_, c)| c == ct).map(|(f, _)| f.clone()).collect();
                launch::choose_app(this.window.upcast_ref(), all, ct.clone(), move |m| {
                    if let Some(t) = w.upgrade() {
                        t.show_toast(&m, None);
                    }
                });
            }
            for (file, ct) in to_ask {
                this.ask_run(file, ct);
            }
        });
    }

    fn ask_run(self: &Rc<Self>, file: gio::File, ct: String) {
        let name = ops::display_name(&file);
        let script = launch::is_script(&ct, true);
        let dialog = dialogs::window(&self.window, "Run");
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.set_margin_top(20);
        body.set_margin_bottom(20);
        body.set_margin_start(24);
        body.set_margin_end(24);
        let title = gtk::Label::new(Some(&format!("Run “{name}”?")));
        title.add_css_class("suave-title");
        title.set_xalign(0.0);
        let text = gtk::Label::new(Some(if script {
            "This is a script that can run as a program. Only run it if you trust where it came from."
        } else {
            "This is a program. Only run it if you trust where it came from."
        }));
        text.set_wrap(true);
        text.set_max_width_chars(46);
        text.set_xalign(0.0);
        body.append(&title);
        body.append(&text);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        let cancel = dialogs::button("_Cancel", &[]);
        buttons.append(&cancel);
        let open = dialogs::button("_Open as Text", &[]);
        if script {
            buttons.append(&open);
        }
        let run = dialogs::button("_Run", &["suave-suggested"]);
        buttons.append(&run);
        body.append(&buttons);
        dialog.set_child(Some(&body));
        let d = dialog.clone();
        cancel.connect_clicked(move |_| d.destroy());
        let (d, f, w) = (dialog.clone(), file.clone(), Rc::downgrade(self));
        run.connect_clicked(move |_| {
            d.destroy();
            if let (Err(e), Some(this)) = (launch::run(&f), w.upgrade()) {
                this.show_toast(&e, None);
            }
        });
        let (d, w) = (dialog.clone(), Rc::downgrade(self));
        open.connect_clicked(move |_| {
            d.destroy();
            if let Some(this) = w.upgrade() {
                let (errors, without) = launch::open_default(&this.window, &[(file.clone(), "text/plain".into())]);
                if let Some(e) = errors.first().cloned().or_else(|| without.first().map(|_| "No app opens text files.".to_string())) {
                    this.show_toast(&e, None);
                }
            }
        });
        dialog.present();
        cancel.grab_focus();
    }

    // ----- search -----

    pub fn searching(&self) -> bool {
        self.header_stack.visible_child_name().as_deref() == Some("search")
    }

    pub fn start_search_mode(self: &Rc<Self>, text: &str) {
        if self.folder().is_none() {
            // The Trash can't be searched; search Home instead.
            self.load(Location::Folder(gio::File::for_path(glib::home_dir())), Vec::new());
        }
        if !self.searching() {
            self.header_stack.set_visible_child_name("search");
            self.search_store.remove_all();
            self.filter.set_model(Some(&self.search_store));
        }
        if !self.search_button.is_active() {
            self.search_button.set_active(true);
        }
        self.search_entry.set_text(text);
        self.search_entry.grab_focus();
        self.search_entry.set_position(-1);
        self.update_content();
        self.update_actions();
    }

    /// Leaves search, back to the folder.
    pub fn stop_search_mode(self: &Rc<Self>) {
        if !self.searching() {
            return;
        }
        self.stop_search_quietly();
        let loc = self.location();
        if let Location::Folder(_) = loc {
            self.filter.set_model(Some(&self.dir_list));
        }
        self.update_content();
        self.update_actions();
        self.focus_view(false);
    }

    fn stop_search_quietly(&self) {
        self.search_job.replace(None);
        self.search_running.set(false);
        if let Some(t) = self.search_timer.borrow_mut().take() {
            t.remove();
        }
        if self.searching() {
            self.header_stack.set_visible_child_name("path");
            self.pathbar.show_crumbs();
        }
        if self.search_button.is_active() {
            self.search_button.set_active(false);
        }
        self.search_store.remove_all();
    }

    fn search_changed(self: &Rc<Self>) {
        if !self.searching() {
            return;
        }
        if let Some(t) = self.search_timer.borrow_mut().take() {
            t.remove();
        }
        // Wait for a pause in typing before walking the disk.
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(220), move || {
            if let Some(this) = weak.upgrade() {
                this.search_timer.borrow_mut().take();
                this.run_search();
            }
        });
        self.search_timer.replace(Some(id));
    }

    fn run_search(self: &Rc<Self>) {
        let query = self.search_entry.text().to_string();
        self.search_job.replace(None);
        self.search_store.remove_all();
        self.search_truncated.set(false);
        let Some(root) = self.folder().and_then(|f| f.path()) else { return };
        if query.trim().is_empty() {
            self.search_running.set(false);
            self.update_content();
            return;
        }
        let job = search::start(root, &query, self.files.prefs.borrow().show_hidden);
        let events = job.events.clone();
        self.search_job.replace(Some(job));
        self.search_running.set(true);
        self.update_content();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(event) = events.recv().await {
                let Some(this) = weak.upgrade() else { return };
                match event {
                    search::Event::Hits(hits) => {
                        let infos: Vec<gio::FileInfo> = hits.iter().map(item::info_for_hit).collect();
                        this.search_store.extend_from_slice(&infos);
                    }
                    search::Event::Done { truncated } => {
                        this.search_running.set(false);
                        this.search_truncated.set(truncated);
                        this.update_content();
                        return;
                    }
                }
            }
        });
    }

    // ----- preferences -----

    /// Applies view preferences (after any window changed them).
    pub fn apply_prefs(self: &Rc<Self>) {
        let prefs = self.files.prefs.borrow().clone();
        // Only redo what changed: refiltering or resorting a big folder takes a moment.
        let old = self.applied.replace(Some(prefs.clone()));
        fn differs<T: PartialEq>(old: &Option<crate::prefs::Prefs>, new: &crate::prefs::Prefs, f: impl Fn(&crate::prefs::Prefs) -> T) -> bool {
            old.as_ref().is_none_or(|o| f(o) != f(new))
        }
        let hidden_changed = differs(&old, &prefs, |p| p.show_hidden);
        if hidden_changed && old.is_some() {
            self.hidden_filter.changed(if prefs.show_hidden { gtk::FilterChange::LessStrict } else { gtk::FilterChange::MoreStrict });
        }
        if differs(&old, &prefs, |p| (p.sort, p.reversed)) && !matches!(*self.location.borrow(), Location::Recent) {
            self.sorted.set_sorter(Some(&item::sorter(prefs.sort, prefs.reversed)));
        }
        if differs(&old, &prefs, |p| p.view) {
            match prefs.view {
                ViewMode::Grid => {
                    self.list.set_model(None::<&gtk::MultiSelection>);
                    self.grid.set_model(Some(&self.selection));
                }
                ViewMode::List => {
                    self.grid.set_model(None::<&gtk::MultiSelection>);
                    self.list.set_model(Some(&self.selection));
                }
            }
        }
        let (icon, tip) = match prefs.view {
            ViewMode::Grid => ("view-list-symbolic", "Show as List (Ctrl+2)"),
            ViewMode::List => ("view-grid-symbolic", "Show as Grid (Ctrl+1)"),
        };
        self.view_button.set_icon_name(icon);
        self.view_button.set_tooltip_text(Some(tip));
        self.sidebar.widget.set_visible(prefs.sidebar);
        // Item widgets depend on the icon size: rebuild them.
        if differs(&old, &prefs, |p| (p.grid_zoom, p.thumbnails)) {
            self.grid.set_factory(Some(&self.grid_factory()));
        }
        if differs(&old, &prefs, |p| p.list_zoom) {
            self.list.set_factory(Some(&self.list_factory()));
        }
        if differs(&old, &prefs, |p| (p.list_zoom, p.sort, p.reversed)) {
            self.build_list_header();
        }
        for (name, value) in [
            ("show-hidden", prefs.show_hidden.to_variant()),
            ("thumbnails", prefs.thumbnails.to_variant()),
            ("sidebar", prefs.sidebar.to_variant()),
            ("sort", prefs.sort.id().to_variant()),
            ("reversed", prefs.reversed.to_variant()),
            ("view", match prefs.view {
                ViewMode::Grid => "grid",
                ViewMode::List => "list",
            }
            .to_variant()),
        ] {
            if let Some(a) = self.window.lookup_action(name).and_downcast::<gio::SimpleAction>() {
                a.set_state(&value);
            }
        }
        self.update_content();
        if hidden_changed && old.is_some() && self.searching() && !self.search_entry.text().is_empty() {
            self.run_search();
        }
    }

    fn build_list_header(self: &Rc<Self>) {
        suave::util::clear_box(&self.list_header);
        let prefs = self.files.prefs.borrow().clone();
        let icon_pad = crate::prefs::LIST_SIZES[prefs.list_zoom] + 10;
        for (sort, label, width, expand) in [(SortBy::Name, "Name", 0, true), (SortBy::Size, "Size", crate::views::SIZE_CHARS, false), (SortBy::Modified, "Modified", crate::views::DATE_CHARS, false)] {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            let l = gtk::Label::new(Some(label));
            l.set_xalign(if sort == SortBy::Size { 1.0 } else { 0.0 });
            l.set_hexpand(true);
            if width > 0 {
                l.set_width_chars(width);
            }
            content.append(&l);
            if prefs.sort == sort {
                content.append(&gtk::Image::from_icon_name(if prefs.reversed { "pan-up-symbolic" } else { "pan-down-symbolic" }));
                content.add_css_class("suave-sorted");
            }
            let b = gtk::Button::new();
            b.set_child(Some(&content));
            b.add_css_class("suave-flat");
            b.add_css_class("suave-column");
            // Mouse only: a stray Return from the location bar shouldn't re-sort.
            b.set_can_focus(false);
            b.set_focus_on_click(false);
            b.set_hexpand(expand);
            if sort == SortBy::Name {
                b.set_margin_start(icon_pad);
            }
            b.connect_clicked(cb!(self, this => move |_| this.files.update_prefs(|p| {
                if p.sort == sort {
                    p.reversed = !p.reversed;
                } else {
                    p.sort = sort;
                    // Sizes and dates are more useful biggest/newest first.
                    p.reversed = sort != SortBy::Name;
                }
            })));
            self.list_header.append(&b);
        }
    }

    // ----- toasts -----

    pub fn show_toast(self: &Rc<Self>, text: &str, action: ToastAction) {
        self.toast_label.set_text(text);
        match action {
            Some((label, f)) => {
                self.toast_button.set_label(label);
                self.toast_button.set_visible(true);
                self.toast_action.replace(Some(f));
            }
            None => {
                self.toast_button.set_visible(false);
                self.toast_action.replace(None);
            }
        }
        self.toast.set_reveal_child(true);
        let serial = self.toast_serial.get() + 1;
        self.toast_serial.set(serial);
        let seconds = if text.len() > 100 { 10 } else { 6 };
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local_once(seconds, move || {
            if let Some(this) = weak.upgrade()
                && this.toast_serial.get() == serial
            {
                this.toast.set_reveal_child(false);
            }
        });
    }

    // ----- operations -----

    /// Runs a file operation, with a progress line if it takes a moment.
    pub fn start_op(self: &Rc<Self>, kind: Kind, sources: Vec<gio::File>, dest: Option<gio::File>) {
        if sources.is_empty() && kind != Kind::EmptyTrash {
            return;
        }
        let handle = ops::start(kind, sources.clone(), dest.clone());
        // Keep running (and the app alive) even if this window closes.
        let hold = self.files.app.hold();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("suave-op");
        let text = gtk::Label::new(Some(kind.verb()));
        text.set_xalign(0.0);
        text.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        text.set_width_chars(20);
        let bar = gtk::ProgressBar::new();
        bar.set_hexpand(true);
        bar.set_valign(gtk::Align::Center);
        let cancel = icon_button("process-stop-symbolic", "Stop");
        let c = handle.cancel.clone();
        cancel.connect_clicked(move |_| c.cancel());
        row.append(&text);
        row.append(&bar);
        row.append(&cancel);
        row.set_visible(false);
        self.ops_box.append(&row);
        // Quick operations never flash a progress line.
        let r = row.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(400), move || {
            if let Some(r) = r.upgrade() {
                r.set_visible(true);
            }
        });
        let weak = Rc::downgrade(self);
        let target = dest.map(|d| d.parse_name().to_string());
        glib::spawn_future_local(async move {
            let _hold = hold;
            while let Ok(event) = handle.events.recv().await {
                match event {
                    ops::Event::Progress(p) => {
                        let to = target.as_deref().map(|t| format!(" to {}", t.rsplit('/').next().unwrap_or(t))).unwrap_or_default();
                        let line = match p.total_items {
                            // Still counting what to do.
                            0 => format!("{}…", kind.verb()),
                            1 => format!("{} “{}”{to}", kind.verb(), p.current),
                            n => format!("{} {n} items{to}", kind.verb()),
                        };
                        text.set_text(&line);
                        bar.set_fraction(p.fraction());
                        bar.set_tooltip_text(Some(&p.current));
                    }
                    ops::Event::Conflict(c) => {
                        let answers = handle.answers.clone();
                        match weak.upgrade().filter(|w| w.window.is_visible()) {
                            Some(this) => dialogs::conflict(&this.window, &c, move |a| {
                                let _ = answers.try_send(a);
                            }),
                            None => {
                                let _ = answers.try_send(ops::Answer { choice: ops::Choice::Cancel, for_all: true });
                            }
                        }
                    }
                    ops::Event::Done(report) => {
                        if let Some(p) = row.parent().and_downcast::<gtk::Box>() {
                            p.remove(&row);
                        }
                        if let Some(this) = weak.upgrade() {
                            this.op_done(kind, &sources, report);
                        }
                        return;
                    }
                }
            }
        });
    }

    fn op_done(self: &Rc<Self>, kind: Kind, sources: &[gio::File], report: ops::Report) {
        for f in sources {
            if let Some(p) = f.path() {
                self.files.thumbs.forget(&p);
            }
        }
        if matches!(kind, Kind::Trash | Kind::Delete | Kind::Restore | Kind::EmptyTrash) {
            self.files.check_trash();
        }
        // Select what was pasted or restored, if it's here.
        let here: Vec<gio::File> = report.created.iter().filter(|f| self.folder().is_some_and(|d| f.parent().is_some_and(|p| p.equal(&d)))).cloned().collect();
        if !here.is_empty() {
            self.select_soon(here);
        }
        let n = |v: usize| if v == 1 { "1 item".to_string() } else { format!("{v} items") };
        if let Some(first) = report.errors.first() {
            let more = report.errors.len() - 1;
            let text = if more > 0 { format!("{first} (and {more} more problems)") } else { first.clone() };
            self.show_toast(&text, None);
        } else if !report.cancelled {
            match kind {
                Kind::Trash if !report.trashed.is_empty() => {
                    let text = if report.trashed.len() == 1 {
                        format!("“{}” moved to the Trash", report.trashed[0].original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
                    } else {
                        format!("{} moved to the Trash", n(report.trashed.len()))
                    };
                    self.set_undo(Undo::Trashed(report.trashed.clone()));
                    self.show_toast(&text, Some(("_Undo", self.undo_action())));
                }
                Kind::Move if !report.moved.is_empty() => {
                    self.set_undo(Undo::Moved(report.moved.clone()));
                }
                Kind::Copy if !report.created.is_empty() => {
                    self.set_undo(Undo::Created(report.created.clone()));
                }
                Kind::Restore if !report.created.is_empty() => {
                    self.show_toast(&format!("{} restored", n(report.created.len())), None);
                }
                _ => {}
            }
        }
        if !report.untrashable.is_empty() {
            let files = report.untrashable.clone();
            let title = if files.len() == 1 { format!("Delete “{}” for good?", ops::display_name(&files[0])) } else { format!("Delete {} items for good?", files.len()) };
            dialogs::confirm(&self.window, &title, "This drive has no Trash, so they can only be deleted right away. This can't be undone.", "_Delete", true, cb!(self, this => move || this.start_op(Kind::Delete, files.clone(), None)));
        }
    }

    fn set_undo(&self, undo: Undo) {
        self.undo.replace(Some(undo));
        self.update_actions();
    }

    fn undo_action(self: &Rc<Self>) -> Rc<dyn Fn()> {
        let weak = Rc::downgrade(self);
        Rc::new(move || {
            if let Some(this) = weak.upgrade() {
                this.undo();
            }
        })
    }

    pub fn undo(self: &Rc<Self>) {
        let Some(undo) = self.undo.borrow_mut().take() else { return };
        self.update_actions();
        match undo {
            Undo::Trashed(items) => {
                let (tx, rx) = async_channel::bounded(1);
                let _ = std::thread::Builder::new().name("undo".into()).spawn(move || {
                    let mut restored = Vec::new();
                    let mut errors = Vec::new();
                    for it in &items {
                        match trash::restore(it) {
                            Ok(p) => restored.push(p),
                            Err(e) => errors.push(e),
                        }
                    }
                    let _ = tx.send_blocking((restored, errors));
                });
                let weak = Rc::downgrade(self);
                glib::spawn_future_local(async move {
                    let Ok((restored, errors)) = rx.recv().await else { return };
                    let Some(this) = weak.upgrade() else { return };
                    this.files.check_trash();
                    if let Some(e) = errors.first() {
                        this.show_toast(e, None);
                    }
                    this.select_soon(restored.into_iter().map(gio::File::for_path).collect());
                });
            }
            Undo::Moved(pairs) => {
                let mut errors = Vec::new();
                for (from, to) in pairs.iter().rev() {
                    let flags = gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE | gio::FileCopyFlags::ALL_METADATA;
                    if let Err(e) = to.move_(from, flags, gio::Cancellable::NONE, None) {
                        // Across drives: copy back with progress.
                        if e.matches(gio::IOErrorEnum::NotSupported) || e.matches(gio::IOErrorEnum::WouldRecurse) {
                            if let Some(parent) = from.parent() {
                                self.start_op(Kind::Move, vec![to.clone()], Some(parent));
                            }
                        } else {
                            errors.push(format!("{}: {}", ops::display_name(to), e.message()));
                        }
                    }
                }
                if let Some(e) = errors.first() {
                    self.show_toast(e, None);
                }
                self.select_soon(pairs.into_iter().map(|(from, _)| from).collect());
            }
            Undo::Renamed { from, to } => {
                let name = from.basename().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match to.set_display_name(&name, gio::Cancellable::NONE) {
                    Ok(f) => {
                        self.select_soon(vec![f]);
                    }
                    Err(e) => self.show_toast(&format!("Couldn't rename it back: {}", e.message()), None),
                }
            }
            Undo::Created(files) => self.start_op(Kind::Trash, files, None),
        }
    }

    /// Pastes files dropped or pasted into `folder`. Same drive: move unless copying was
    /// asked for; other drives: copy.
    pub fn drop_files(self: &Rc<Self>, files: Vec<gio::File>, folder: &gio::File, action: gdk::DragAction) {
        let files: Vec<gio::File> = files.into_iter().filter(|f| !f.equal(folder)).collect();
        if files.is_empty() {
            return;
        }
        let kind = if action.contains(gdk::DragAction::MOVE) && !action.contains(gdk::DragAction::COPY) {
            Kind::Move
        } else if action.contains(gdk::DragAction::COPY) && !action.contains(gdk::DragAction::MOVE) {
            Kind::Copy
        } else if same_drive(&files[0], folder) {
            Kind::Move
        } else {
            Kind::Copy
        };
        self.start_op(kind, files, Some(folder.clone()));
    }

    pub fn paste(self: &Rc<Self>) {
        let Some(folder) = self.folder().filter(|_| !self.searching()) else { return };
        let Some(clipboard) = clip::clipboard() else { return };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let paste = clip::read(&clipboard).await;
            let Some(this) = weak.upgrade() else { return };
            match paste {
                Some(clip::Paste::Files { files, cut }) => {
                    if cut {
                        this.start_op(Kind::Move, files, Some(folder));
                        // Cut-and-paste happens once.
                        clipboard.set_content(None::<&gdk::ContentProvider>).ok();
                        this.files.set_cut(Vec::new());
                    } else {
                        this.start_op(Kind::Copy, files, Some(folder));
                    }
                }
                Some(clip::Paste::Image(bytes)) => {
                    let Some(dir) = folder.path() else { return };
                    let path = {
                        let p = dir.join("Pasted Image.png");
                        if p.symlink_metadata().is_ok() { ops::unique_path(&dir, "Pasted Image.png") } else { p }
                    };
                    match std::fs::write(&path, &bytes) {
                        Ok(()) => {
                            let f = gio::File::for_path(&path);
                            this.set_undo(Undo::Created(vec![f.clone()]));
                            this.select_soon(vec![f]);
                        }
                        Err(e) => this.show_toast(&format!("Couldn't save the picture: {e}"), None),
                    }
                }
                None => this.show_toast("There's nothing to paste.", None),
            }
        });
    }

    // ----- actions -----

    fn add_actions(self: &Rc<Self>) {
        let simple = |name: &str, f: WinFn| {
            let a = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            a.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    f(&this);
                }
            });
            self.window.add_action(&a);
        };
        simple("back", Rc::new(|w| w.go_back()));
        simple("forward", Rc::new(|w| w.go_forward()));
        simple("up", Rc::new(|w| w.go_up()));
        simple("home", Rc::new(|w| w.navigate(Location::Folder(gio::File::for_path(glib::home_dir())), Vec::new())));
        simple("reload", Rc::new(|w| {
            let loc = w.location();
            let sel = w.selected_files();
            w.load(loc, sel);
        }));
        simple("location", Rc::new(|w| {
            w.stop_search_mode();
            if w.folder().is_some() {
                w.pathbar.edit();
            }
        }));
        simple("search", Rc::new(|w| {
            if w.searching() {
                w.search_entry.grab_focus();
            } else {
                w.start_search_mode("");
            }
        }));
        simple("new-window", Rc::new(|w| {
            w.files.open_window(w.location(), Vec::new());
        }));
        simple("close", Rc::new(|w| {
            if w.tabs.borrow().len() > 1 {
                w.close_tab(w.tab.get());
            } else {
                w.window.close();
            }
        }));
        simple("new-tab", Rc::new(|w| w.new_tab(w.location(), true)));
        simple("open-new-tab", Rc::new(|w| {
            for f in w.selected_infos().iter().filter(|i| item::is_dir(i)).filter_map(item::file_of) {
                w.new_tab(Location::Folder(f), false);
            }
        }));
        simple("next-tab", Rc::new(|w| w.cycle_tab(1)));
        simple("previous-tab", Rc::new(|w| w.cycle_tab(-1)));
        simple("compress", Rc::new(|w| w.compress()));
        simple("extract", Rc::new(|w| w.extract()));
        simple("new-folder", Rc::new(|w| w.new_folder()));
        simple("open", Rc::new(|w| {
            let infos = w.selected_infos();
            w.open_infos(&infos, false);
        }));
        simple("open-new-window", Rc::new(|w| {
            let infos: Vec<gio::FileInfo> = w.selected_infos().into_iter().filter(item::is_dir).collect();
            w.open_infos(&infos, true);
        }));
        simple("open-with", Rc::new(|w| w.open_with()));
        simple("open-location", Rc::new(|w| {
            if let Some(f) = w.selected_files().into_iter().next()
                && let Some(parent) = f.parent()
            {
                w.navigate(Location::Folder(parent), vec![f]);
            }
        }));
        simple("terminal", Rc::new(|w| {
            let dir = w.selected_infos().into_iter().find(item::is_dir).and_then(|i| item::file_of(&i)).or_else(|| w.folder()).and_then(|f| f.path());
            if let Some(dir) = dir
                && let Err(e) = launch::terminal(&dir)
            {
                w.show_toast(&e, None);
            }
        }));
        simple("cut", Rc::new(|w| w.copy_selection(true)));
        simple("copy", Rc::new(|w| w.copy_selection(false)));
        simple("paste", Rc::new(|w| w.paste()));
        simple("copy-path", Rc::new(|w| {
            let files = w.selected_files();
            let files = if files.is_empty() { w.folder().into_iter().collect() } else { files };
            let text: Vec<String> = files.iter().map(|f| f.parse_name().to_string()).collect();
            if let Some(c) = clip::clipboard() {
                c.set_text(&text.join("\n"));
            }
        }));
        simple("select-all", Rc::new(|w| {
            w.selection.select_all();
        }));
        simple("rename", Rc::new(|w| w.rename()));
        simple("trash", Rc::new(|w| {
            if matches!(w.location(), Location::Trash) {
                w.delete_selection();
            } else {
                let files = w.selected_files();
                w.start_op(Kind::Trash, files, None);
            }
        }));
        simple("delete", Rc::new(|w| w.delete_selection()));
        simple("restore", Rc::new(|w| {
            let files = w.selected_files();
            w.start_op(Kind::Restore, files, None);
        }));
        simple("empty-trash", Rc::new(|w| {
            dialogs::confirm(&w.window, "Empty the Trash?", "Everything in the Trash is deleted for good. This can't be undone.", "_Empty Trash", true, cb!(w, this => move || this.start_op(Kind::EmptyTrash, Vec::new(), None)));
        }));
        simple("properties", Rc::new(|w| {
            let files = w.selected_files();
            let files = if files.is_empty() { w.folder().into_iter().collect() } else { files };
            if !files.is_empty() {
                let weak = Rc::downgrade(w);
                props::show(w.window.upcast_ref(), files, move |m| {
                    if let Some(t) = weak.upgrade() {
                        t.show_toast(&m, None);
                    }
                });
            }
        }));
        simple("bookmark", Rc::new(|w| {
            let folders: Vec<gio::File> = w.selected_infos().iter().filter(|i| item::is_dir(i)).filter_map(item::file_of).collect();
            let folders = if folders.is_empty() { w.folder().into_iter().collect() } else { folders };
            for f in &folders {
                if w.files.bookmarks.contains(f) {
                    w.files.bookmarks.remove(f);
                } else {
                    w.files.bookmarks.add(f);
                }
            }
        }));
        simple("undo", Rc::new(|w| w.undo()));
        simple("zoom-in", Rc::new(|w| w.zoom(1)));
        simple("zoom-out", Rc::new(|w| w.zoom(-1)));
        simple("zoom-reset", Rc::new(|w| w.zoom(0)));
        simple("toggle-view", Rc::new(|w| {
            w.files.update_prefs(|p| {
                p.view = match p.view {
                    ViewMode::Grid => ViewMode::List,
                    ViewMode::List => ViewMode::Grid,
                };
            });
        }));
        simple("escape", Rc::new(|w| {
            if w.searching() {
                w.stop_search_mode();
            } else if w.pathbar.is_editing() {
                w.pathbar.show_crumbs();
            } else {
                w.selection.unselect_all();
            }
        }));

        let toggle = |name: &str, value: bool, set: fn(&mut crate::prefs::Prefs, bool)| {
            let a = gio::SimpleAction::new_stateful(name, None, &value.to_variant());
            let files = Rc::downgrade(&self.files);
            a.connect_activate(move |a, _| {
                let now = !a.state().and_then(|s| s.get::<bool>()).unwrap_or(false);
                if let Some(files) = files.upgrade() {
                    files.update_prefs(|p| set(p, now));
                }
            });
            self.window.add_action(&a);
        };
        let prefs = self.files.prefs.borrow().clone();
        toggle("show-hidden", prefs.show_hidden, |p, v| p.show_hidden = v);
        toggle("thumbnails", prefs.thumbnails, |p, v| p.thumbnails = v);
        toggle("sidebar", prefs.sidebar, |p, v| p.sidebar = v);
        toggle("reversed", prefs.reversed, |p, v| p.reversed = v);

        let sort = gio::SimpleAction::new_stateful("sort", Some(glib::VariantTy::STRING), &prefs.sort.id().to_variant());
        let files = Rc::downgrade(&self.files);
        sort.connect_activate(move |_, v| {
            if let (Some(files), Some(by)) = (files.upgrade(), v.and_then(|v| v.get::<String>()).and_then(|s| SortBy::from_id(&s))) {
                files.update_prefs(|p| p.sort = by);
            }
        });
        self.window.add_action(&sort);
        let view = gio::SimpleAction::new_stateful("view", Some(glib::VariantTy::STRING), &"grid".to_variant());
        let files = Rc::downgrade(&self.files);
        view.connect_activate(move |_, v| {
            let mode = match v.and_then(|v| v.get::<String>()).as_deref() {
                Some("list") => ViewMode::List,
                _ => ViewMode::Grid,
            };
            if let Some(files) = files.upgrade() {
                files.update_prefs(|p| p.view = mode);
            }
        });
        self.window.add_action(&view);
    }

    /// Turns actions on and off for what's selected and where we are.
    pub fn update_actions(&self) {
        let selected = self.selected_infos();
        let n = selected.len();
        let loc = self.location();
        let in_trash = matches!(loc, Location::Trash) || self.folder().and_then(|f| f.path()).is_some_and(|p| self.files.trash_dirs().iter().any(|d| p.starts_with(d.files())));
        let folder_view = matches!(loc, Location::Folder(_)) && !self.searching();
        let writable = folder_view && self.can_write.get() && !in_trash;
        let clipboard_ok = clip::clipboard().is_some_and(|c| clip::can_paste(&c));
        let has_dirs = selected.iter().any(item::is_dir);
        let set = |name: &str, on: bool| {
            if let Some(a) = self.window.lookup_action(name).and_downcast::<gio::SimpleAction>() {
                a.set_enabled(on);
            }
        };
        set("back", !self.back.borrow().is_empty());
        set("forward", !self.forward.borrow().is_empty());
        set("up", self.folder().is_some_and(|f| f.parent().is_some()));
        set("open", n > 0);
        set("open-with", n > 0 && !has_dirs);
        set("open-new-window", has_dirs);
        set("open-location", n == 1 && (self.searching() || matches!(loc, Location::Recent)));
        set("open-new-tab", has_dirs);
        set("compress", n > 0 && writable);
        set("extract", writable && !has_dirs && n > 0 && selected.iter().all(|i| archive::stem(&i.display_name()).is_some()));
        set("cut", n > 0 && !in_trash);
        set("copy", n > 0);
        set("paste", writable && clipboard_ok);
        set("new-folder", writable);
        set("rename", n == 1 && !in_trash);
        set("trash", n > 0);
        set("delete", n > 0);
        set("restore", n > 0 && matches!(loc, Location::Trash));
        set("empty-trash", self.files.trash_full.get() || (matches!(loc, Location::Trash) && self.sorted.n_items() > 0));
        set("undo", self.undo.borrow().is_some());
        set("terminal", folder_view || has_dirs);
        set("location", true);
    }

    fn zoom(self: &Rc<Self>, step: i32) {
        self.files.update_prefs(|p| {
            let (zoom, max) = match p.view {
                ViewMode::Grid => (&mut p.grid_zoom, crate::prefs::GRID_SIZES.len() - 1),
                ViewMode::List => (&mut p.list_zoom, crate::prefs::LIST_SIZES.len() - 1),
            };
            *zoom = match step {
                0 => 1,
                s if s > 0 => (*zoom + 1).min(max),
                _ => zoom.saturating_sub(1),
            };
        });
    }

    fn copy_selection(&self, cut: bool) {
        let files = self.selected_files();
        if files.is_empty() {
            return;
        }
        clip::set(&files, cut);
        self.files.set_cut(if cut { files } else { Vec::new() });
    }

    fn delete_selection(self: &Rc<Self>) {
        let files = self.selected_files();
        if files.is_empty() {
            return;
        }
        let title = if files.len() == 1 { format!("Delete “{}” for good?", ops::display_name(&files[0])) } else { format!("Delete {} items for good?", files.len()) };
        dialogs::confirm(&self.window, &title, "They won't go to the Trash. This can't be undone.", "_Delete", true, cb!(self, this => move || this.start_op(Kind::Delete, files.clone(), None)));
    }

    fn new_folder(self: &Rc<Self>) {
        let Some(folder) = self.folder() else { return };
        let name = match folder.path() {
            Some(dir) if dir.join("New Folder").symlink_metadata().is_ok() => ops::unique_path(&dir, "New Folder").file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            _ => "New Folder".into(),
        };
        let f = folder.clone();
        dialogs::ask_name(&self.window, "New Folder", &name, "C_reate", folder, None, true, cb!(self, this => move |name: String| {
            let dir = f.child(&name);
            match dir.make_directory(gio::Cancellable::NONE) {
                Ok(()) => {
                    this.set_undo(Undo::Created(vec![dir.clone()]));
                    this.select_soon(vec![dir]);
                }
                Err(e) => this.show_toast(&format!("Couldn't create “{name}”: {}", e.message()), None),
            }
        }));
    }

    fn rename(self: &Rc<Self>) {
        let Some(info) = self.selected_infos().into_iter().next() else { return };
        let Some(file) = item::file_of(&info) else { return };
        let Some(parent) = file.parent() else { return };
        let name = info.display_name().to_string();
        let is_dir = item::is_dir(&info);
        let title = if is_dir { "Rename Folder" } else { "Rename File" };
        let old = file.clone();
        let shown = name.clone();
        dialogs::ask_name(&self.window, title, &shown, "_Rename", parent, Some(shown.clone()), is_dir, cb!(self, this => move |new_name: String| {
            match old.set_display_name(&new_name, gio::Cancellable::NONE) {
                Ok(renamed) => {
                    if let Some(p) = old.path() {
                        this.files.thumbs.forget(&p);
                    }
                    this.set_undo(Undo::Renamed { from: old.clone(), to: renamed.clone() });
                    this.select_soon(vec![renamed]);
                }
                Err(e) => this.show_toast(&format!("Couldn't rename “{name}”: {}", e.message()), None),
            }
        }));
    }

    fn open_with(self: &Rc<Self>) {
        let infos: Vec<gio::FileInfo> = self.selected_infos().into_iter().filter(|i| !item::is_dir(i)).collect();
        let Some(first) = infos.first() else { return };
        let files: Vec<gio::File> = infos.iter().filter_map(item::file_of).collect();
        // The real type, not the guess from the name.
        let ct = files
            .first()
            .and_then(|f| f.query_info("standard::content-type", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok())
            .and_then(|i| i.content_type())
            .map(|c| c.to_string())
            .unwrap_or_else(|| item::content_type(first));
        let weak = Rc::downgrade(self);
        launch::choose_app(self.window.upcast_ref(), files, ct, move |m| {
            if let Some(t) = weak.upgrade() {
                t.show_toast(&m, None);
            }
        });
    }

    // ----- recent -----

    fn fill_recent(&self) {
        self.recent_store.remove_all();
        self.recent_store.extend_from_slice(&recent::list());
    }

    // ----- tabs -----

    /// Opens another tab, at once or in the background.
    pub fn new_tab(self: &Rc<Self>, location: Location, switch: bool) {
        let at = self.tab.get() + 1;
        self.tabs.borrow_mut().insert(at, Tab { location, back: Vec::new(), forward: Vec::new(), select: Vec::new() });
        if switch {
            self.switch_tab(at);
        } else {
            self.rebuild_tabs();
        }
    }

    fn switch_tab(self: &Rc<Self>, to: usize) {
        let from = self.tab.get();
        if to == from || to >= self.tabs.borrow().len() {
            return;
        }
        let selected = self.selected_files();
        let next = {
            let mut tabs = self.tabs.borrow_mut();
            let current = &mut tabs[from];
            current.back = self.back.take();
            current.forward = self.forward.take();
            current.select = selected;
            let next = &mut tabs[to];
            self.back.replace(std::mem::take(&mut next.back));
            self.forward.replace(std::mem::take(&mut next.forward));
            (next.location.clone(), std::mem::take(&mut next.select))
        };
        self.tab.set(to);
        self.load(next.0, next.1);
    }

    fn cycle_tab(self: &Rc<Self>, step: isize) {
        let n = self.tabs.borrow().len() as isize;
        self.switch_tab((self.tab.get() as isize + step).rem_euclid(n) as usize);
    }

    fn close_tab(self: &Rc<Self>, index: usize) {
        let n = self.tabs.borrow().len();
        if n < 2 || index >= n {
            return;
        }
        if index == self.tab.get() {
            // Leave it first, then drop it.
            self.switch_tab(if index + 1 < n { index + 1 } else { index - 1 });
        }
        self.tabs.borrow_mut().remove(index);
        if self.tab.get() > index {
            self.tab.set(self.tab.get() - 1);
        }
        self.rebuild_tabs();
    }

    fn rebuild_tabs(self: &Rc<Self>) {
        suave::util::clear_box(&self.tab_bar);
        let titles: Vec<String> = self
            .tabs
            .borrow()
            .iter()
            .map(|t| match &t.location {
                Location::Folder(f) => self.pathbar_title(f),
                Location::Recent => "Recent".into(),
                Location::Trash => "Trash".into(),
            })
            .collect();
        self.tab_bar.set_visible(titles.len() > 1);
        if titles.len() < 2 {
            return;
        }
        for (i, title) in titles.iter().enumerate() {
            let tab = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            tab.add_css_class("suave-tab");
            tab.set_hexpand(true);
            if i == self.tab.get() {
                tab.add_css_class("suave-tab-current");
            }
            let label = gtk::Label::new(Some(title));
            label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            let open = gtk::Button::new();
            open.set_child(Some(&label));
            open.set_hexpand(true);
            open.connect_clicked(cb!(self, this => move |_| this.switch_tab(i)));
            let close = icon_button("window-close-symbolic", "Close tab");
            close.connect_clicked(cb!(self, this => move |_| this.close_tab(i)));
            tab.append(&open);
            tab.append(&close);
            self.tab_bar.append(&tab);
        }
    }

    // ----- archives -----

    fn compress(self: &Rc<Self>) {
        let files = self.selected_files();
        let Some(folder) = self.folder() else { return };
        let Some(dir) = folder.path() else { return };
        let names: Vec<std::ffi::OsString> = files.iter().filter_map(|f| f.path()?.file_name().map(Into::into)).collect();
        if names.is_empty() {
            return;
        }
        let base = match files.as_slice() {
            [one] => {
                let name = ops::display_name(one);
                if one.query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) == gio::FileType::Directory {
                    name
                } else {
                    ops::split_extension(&name).0.to_string()
                }
            }
            _ => "Archive".into(),
        };
        let initial = archive::free_path(&dir, &format!("{base}.zip")).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        dialogs::ask_name(&self.window, "Compress", &initial, "_Compress", folder, None, false, cb!(self, this => move |name: String| {
            let mut name = name.clone();
            if archive::stem(&name).is_none() {
                name.push_str(".zip");
            }
            let dest = dir.join(&name);
            let args = archive::compress_args(&dir, &names, &dest);
            let (this2, partial) = (this.clone(), dest.clone());
            this.run_archive(format!("Compressing to “{name}”"), args, move |ok| {
                if ok {
                    let made = gio::File::for_path(&dest);
                    this2.set_undo(Undo::Created(vec![made.clone()]));
                    this2.select_soon(vec![made]);
                } else {
                    let _ = std::fs::remove_file(&partial);
                }
            });
        }));
    }

    fn extract(self: &Rc<Self>) {
        for file in self.selected_files() {
            let Some(path) = file.path() else { continue };
            let Some(dir) = path.parent().map(std::path::Path::to_path_buf) else { continue };
            let name = ops::display_name(&file);
            let Some(stem) = archive::stem(&name).map(str::to_string) else { continue };
            let scratch = match archive::scratch(&dir) {
                Ok(s) => s,
                Err(e) => return self.show_toast(&format!("Couldn't extract “{name}”: {e}"), None),
            };
            let args = archive::extract_args(&path, &scratch);
            let this = self.clone();
            self.run_archive(format!("Extracting “{name}”"), args, move |ok| {
                if !ok {
                    let _ = std::fs::remove_dir_all(&scratch);
                    return;
                }
                match archive::settle(&scratch, &dir, &stem) {
                    Ok(out) => {
                        let made = gio::File::for_path(out);
                        this.set_undo(Undo::Created(vec![made.clone()]));
                        this.select_soon(vec![made]);
                    }
                    Err(e) => this.show_toast(&format!("Couldn't finish extracting: {e}"), None),
                }
            });
        }
    }

    /// Runs `bsdtar` with a progress line and a Stop button.
    fn run_archive(self: &Rc<Self>, what: String, args: Vec<std::ffi::OsString>, done: impl FnOnce(bool) + 'static) {
        let argv: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsString::as_os_str).collect();
        let process = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDERR_PIPE) {
            Ok(p) => p,
            Err(e) => {
                done(false);
                return self.show_toast(&format!("Couldn't run bsdtar: {}", e.message()), None);
            }
        };
        let hold = self.files.app.hold();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("suave-op");
        let text = gtk::Label::new(Some(&what));
        text.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let bar = gtk::ProgressBar::new();
        bar.set_hexpand(true);
        bar.set_valign(gtk::Align::Center);
        let stop = icon_button("process-stop-symbolic", "Stop");
        let p = process.clone();
        stop.connect_clicked(move |_| p.force_exit());
        row.append(&text);
        row.append(&bar);
        row.append(&stop);
        self.ops_box.append(&row);
        // bsdtar doesn't say how far it is, so the bar just moves.
        let pulse = glib::timeout_add_local(Duration::from_millis(120), move || {
            bar.pulse();
            glib::ControlFlow::Continue
        });
        let weak = Rc::downgrade(self);
        let ops_box = self.ops_box.clone();
        process.clone().communicate_utf8_async(None, gio::Cancellable::NONE, move |r| {
            let _hold = hold;
            pulse.remove();
            ops_box.remove(&row);
            let ok = process.has_exited() && process.exit_status() == 0;
            if !ok
                && process.has_exited()
                && let Ok((_, Some(err))) = r
                && let Some(line) = err.lines().next()
                && let Some(this) = weak.upgrade()
            {
                this.show_toast(line, None);
            }
            done(ok);
        });
    }

    // ----- menus -----

    /// Shows a menu at a point of `widget`.
    pub(crate) fn popup_menu(&self, model: &gio::Menu, widget: &gtk::Widget, x: f64, y: f64) {
        let point = widget.compute_point(&self.overlay, &gtk::graphene::Point::new(x as f32, y as f32)).unwrap_or_else(|| gtk::graphene::Point::new(x as f32, y as f32));
        self.menu.set_menu_model(Some(model));
        self.menu.set_pointing_to(Some(&gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1)));
        self.menu.popup();
    }

    /// The menu for the selected items.
    pub(crate) fn item_menu(&self) -> gio::Menu {
        let selected = self.selected_infos();
        let has_dirs = selected.iter().any(item::is_dir);
        let in_trash = matches!(self.location(), Location::Trash);
        let menu = gio::Menu::new();
        let open = gio::Menu::new();
        if in_trash {
            let s = gio::Menu::new();
            s.append(Some("Restore"), Some("win.restore"));
            s.append(Some("Delete for Good…"), Some("win.delete"));
            menu.append_section(None, &s);
            let p = gio::Menu::new();
            p.append(Some("Properties"), Some("win.properties"));
            menu.append_section(None, &p);
            return menu;
        }
        open.append(Some("Open"), Some("win.open"));
        if has_dirs {
            open.append(Some("Open in New Tab"), Some("win.open-new-tab"));
            open.append(Some("Open in New Window"), Some("win.open-new-window"));
            if selected.len() == 1 {
                open.append(Some("Open in Terminal"), Some("win.terminal"));
            }
        } else {
            open.append(Some("Open With…"), Some("win.open-with"));
        }
        if (self.searching() || matches!(self.location(), Location::Recent)) && selected.len() == 1 {
            open.append(Some("Open Item Location"), Some("win.open-location"));
        }
        menu.append_section(None, &open);
        let edit = gio::Menu::new();
        edit.append(Some("Cut"), Some("win.cut"));
        edit.append(Some("Copy"), Some("win.copy"));
        edit.append(Some("Copy Location"), Some("win.copy-path"));
        menu.append_section(None, &edit);
        let change = gio::Menu::new();
        if selected.len() == 1 {
            change.append(Some("Rename…"), Some("win.rename"));
        }
        change.append(Some("Move to Trash"), Some("win.trash"));
        menu.append_section(None, &change);
        if matches!(self.location(), Location::Folder(_)) && !self.searching() {
            let pack = gio::Menu::new();
            if !has_dirs && selected.iter().all(|i| archive::stem(&i.display_name()).is_some()) {
                pack.append(Some("Extract Here"), Some("win.extract"));
            }
            pack.append(Some("Compress…"), Some("win.compress"));
            menu.append_section(None, &pack);
        }
        let more = gio::Menu::new();
        if has_dirs && selected.len() == 1 {
            let bookmarked = selected.first().and_then(item::file_of).is_some_and(|f| self.files.bookmarks.contains(&f));
            more.append(Some(if bookmarked { "Remove from Bookmarks" } else { "Add to Bookmarks" }), Some("win.bookmark"));
        }
        more.append(Some("Properties"), Some("win.properties"));
        menu.append_section(None, &more);
        menu
    }

    /// The menu for the folder itself (right-click on empty space).
    pub(crate) fn background_menu(&self) -> gio::Menu {
        let menu = gio::Menu::new();
        if matches!(self.location(), Location::Trash) {
            let s = gio::Menu::new();
            s.append(Some("Empty Trash…"), Some("win.empty-trash"));
            menu.append_section(None, &s);
            return menu;
        }
        let a = gio::Menu::new();
        a.append(Some("New Folder…"), Some("win.new-folder"));
        a.append(Some("Paste"), Some("win.paste"));
        menu.append_section(None, &a);
        let b = gio::Menu::new();
        b.append(Some("Select All"), Some("win.select-all"));
        b.append(Some("Open in Terminal"), Some("win.terminal"));
        let bookmarked = self.folder().is_some_and(|f| self.files.bookmarks.contains(&f));
        b.append(Some(if bookmarked { "Remove from Bookmarks" } else { "Add to Bookmarks" }), Some("win.bookmark"));
        menu.append_section(None, &b);
        menu.append_section(None, &view_menu());
        let c = gio::Menu::new();
        c.append(Some("Properties"), Some("win.properties"));
        menu.append_section(None, &c);
        menu
    }

    fn place_menu(self: &Rc<Self>, place: &Place, widget: &gtk::Widget, x: f64, y: f64) {
        let menu = gio::Menu::new();
        // Menu items act on the place through a one-off action group.
        let group = gio::SimpleActionGroup::new();
        let add = |name: &str, label: &str, f: Box<dyn Fn()>| {
            let a = gio::SimpleAction::new(name, None);
            a.connect_activate(move |_, _| f());
            group.add_action(&a);
            menu.append(Some(label), Some(&format!("place.{name}")));
        };
        match place {
            Place::Folder { file, bookmark } => {
                let (f, w) = (file.clone(), Rc::downgrade(self));
                add("open-tab", "Open in New Tab", Box::new(move || {
                    if let Some(t) = w.upgrade() {
                        t.new_tab(Location::Folder(f.clone()), true);
                    }
                }));
                let (f, w) = (file.clone(), Rc::downgrade(self));
                add("open-new", "Open in New Window", Box::new(move || {
                    if let Some(t) = w.upgrade() {
                        t.files.open_window(Location::Folder(f.clone()), Vec::new());
                    }
                }));
                if *bookmark {
                    let (f, w) = (file.clone(), Rc::downgrade(self));
                    add("unbookmark", "Remove from Bookmarks", Box::new(move || {
                        if let Some(t) = w.upgrade() {
                            t.files.bookmarks.remove(&f);
                        }
                    }));
                }
            }
            Place::Recent => return,
            Place::Trash => {
                let w = Rc::downgrade(self);
                add("empty", "Empty Trash…", Box::new(move || {
                    if let Some(t) = w.upgrade() {
                        WidgetExt::activate_action(&t.window, "win.empty-trash", None).ok();
                    }
                }));
            }
            Place::Volume(v) => {
                if v.mount.is_some() {
                    let (v2, w) = (v.clone(), Rc::downgrade(self));
                    add("open-new", "Open in New Window", Box::new(move || {
                        if let (Some(t), Some(m)) = (w.upgrade(), v2.mount.clone()) {
                            t.files.open_window(Location::Folder(gio::File::for_path(m)), Vec::new());
                        }
                    }));
                    let (v2, w) = (v.clone(), Rc::downgrade(self));
                    add("eject", if v.can_eject { "Safely Remove" } else { "Unmount" }, Box::new(move || {
                        if let Some(t) = w.upgrade() {
                            if v2.can_eject {
                                t.eject(&v2);
                            } else {
                                let name = v2.name.clone();
                                let w2 = Rc::downgrade(&t);
                                t.files.drives.unmount(&v2.object, move |r| {
                                    if let (Err(e), Some(t)) = (r, w2.upgrade()) {
                                        t.show_toast(&format!("Couldn't unmount “{name}”: {e}"), None);
                                    }
                                });
                            }
                        }
                    }));
                } else {
                    let (v2, w) = (v.clone(), Rc::downgrade(self));
                    add("mount", "Open", Box::new(move || {
                        if let Some(t) = w.upgrade() {
                            t.open_volume(&v2);
                        }
                    }));
                }
            }
        }
        self.window.insert_action_group("place", Some(&group));
        self.popup_menu(&menu, widget, x, y);
    }
}

fn same_drive(a: &gio::File, b: &gio::File) -> bool {
    let id = |f: &gio::File| f.query_info("id::filesystem", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok().and_then(|i| i.attribute_string("id::filesystem")).map(|s| s.to_string());
    match (id(a), id(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

fn view_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let sort = gio::Menu::new();
    for (label, id) in [("Name", "name"), ("Size", "size"), ("Modified", "modified"), ("Type", "type")] {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("win.sort"), Some(&id.to_variant()));
        sort.append_item(&item);
    }
    sort.append(Some("Reversed Order"), Some("win.reversed"));
    menu.append_submenu(Some("Sort By"), &sort);
    menu.append(Some("Show Hidden Files"), Some("win.show-hidden"));
    menu
}

fn main_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let a = gio::Menu::new();
    a.append(Some("New Tab"), Some("win.new-tab"));
    a.append(Some("New Window"), Some("win.new-window"));
    a.append(Some("New Folder…"), Some("win.new-folder"));
    menu.append_section(None, &a);
    let view = gio::Menu::new();
    for (label, id) in [("Grid", "grid"), ("List", "list")] {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("win.view"), Some(&id.to_variant()));
        view.append_item(&item);
    }
    view.append(Some("Larger Icons"), Some("win.zoom-in"));
    view.append(Some("Smaller Icons"), Some("win.zoom-out"));
    menu.append_section(None, &view);
    let b = gio::Menu::new();
    for (label, id) in [("Sort by Name", "name"), ("Sort by Size", "size"), ("Sort by Modified", "modified"), ("Sort by Type", "type")] {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("win.sort"), Some(&id.to_variant()));
        b.append_item(&item);
    }
    b.append(Some("Reversed Order"), Some("win.reversed"));
    menu.append_section(None, &b);
    let c = gio::Menu::new();
    c.append(Some("Show Hidden Files"), Some("win.show-hidden"));
    c.append(Some("Show Picture Previews"), Some("win.thumbnails"));
    c.append(Some("Show Sidebar"), Some("win.sidebar"));
    menu.append_section(None, &c);
    let d = gio::Menu::new();
    d.append(Some("Undo"), Some("win.undo"));
    d.append(Some("Empty Trash…"), Some("win.empty-trash"));
    menu.append_section(None, &d);
    menu
}
