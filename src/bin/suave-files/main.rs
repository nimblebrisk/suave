// SPDX-License-Identifier: GPL-3.0-or-later
//! Suave Files: a fast, simple file manager in Suave's style.
//!
//! One process serves all windows (opening another window costs little); it quits when the
//! last window closes and no file operation is running. Folders load in the background,
//! only the rows on screen get widgets, picture previews are made on a background thread
//! and shared with other apps through the standard thumbnail cache.

mod archive;
mod clip;
mod dialogs;
mod drives;
mod item;
mod launch;
mod ops;
mod pathbar;
mod places;
mod prefs;
mod props;
mod recent;
mod search;
mod sidebar;
mod thumbs;
mod trash;
mod views;
mod window;

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use suave::config::{Colors, Config};
use suave::theme::Theme;

use prefs::Prefs;
use window::{Location, Window};

pub const APP_ID: &str = "io.github.nimblebrisk.Suave.Files";

/// What all windows share.
pub struct Files {
    pub app: gtk::Application,
    theme: Theme,
    pub prefs: RefCell<Prefs>,
    pub thumbs: Rc<thumbs::Thumbs>,
    pub drives: Rc<drives::Drives>,
    pub bookmarks: Rc<places::Bookmarks>,
    windows: RefCell<Vec<Weak<Window>>>,
    /// Files cut to the clipboard (shown dimmed until pasted).
    cut: RefCell<Vec<gio::File>>,
    /// Files being dragged from one of our windows.
    pub dragging: RefCell<Vec<gio::File>>,
    pub trash_full: Cell<bool>,
    trash_dirs: RefCell<Vec<trash::TrashDir>>,
    trash_monitors: RefCell<Vec<gio::FileMonitor>>,
    config_monitor: RefCell<Option<gio::FileMonitor>>,
    save_pending: Cell<bool>,
}

impl Files {
    fn new(app: &gtk::Application) -> Rc<Self> {
        let theme = Theme::new();
        let colors = Config::load().0.colors;
        theme.apply_app_extra(&colors, &stylesheet(&colors));
        let this = Rc::new(Self {
            app: app.clone(),
            theme,
            prefs: RefCell::new(Prefs::load()),
            thumbs: thumbs::Thumbs::new(),
            drives: drives::Drives::new(),
            bookmarks: places::Bookmarks::new(),
            windows: RefCell::default(),
            cut: RefCell::default(),
            dragging: RefCell::default(),
            trash_full: Cell::new(!trash::is_empty()),
            trash_dirs: RefCell::new(trash::dirs()),
            trash_monitors: RefCell::default(),
            config_monitor: RefCell::default(),
            save_pending: Cell::new(false),
        });
        let weak = Rc::downgrade(&this);
        this.bookmarks.connect_changed(move || {
            if let Some(this) = weak.upgrade() {
                this.each_window(|w| w.rebuild_sidebar());
            }
        });
        let weak = Rc::downgrade(&this);
        this.drives.connect_changed(move || {
            if let Some(this) = weak.upgrade() {
                // Drives with their own trash come and go.
                this.trash_dirs.replace(trash::dirs());
                this.watch_trash();
                this.check_trash();
                this.each_window(|w| w.rebuild_sidebar());
            }
        });
        this.watch_trash();
        this.watch_config();
        if let Some(clipboard) = clip::clipboard() {
            let weak = Rc::downgrade(&this);
            clipboard.connect_changed(move |c| {
                let Some(this) = weak.upgrade() else { return };
                // Someone else copied something: nothing of ours is cut any more.
                if !c.is_local() && !this.cut.borrow().is_empty() {
                    this.set_cut(Vec::new());
                }
                this.each_window(|w| w.update_actions());
            });
        }
        this
    }

    fn each_window(&self, f: impl Fn(&Rc<Window>)) {
        let windows: Vec<Rc<Window>> = self.windows.borrow().iter().filter_map(Weak::upgrade).collect();
        for w in &windows {
            f(w);
        }
    }

    pub fn open_window(self: &Rc<Self>, location: Location, select: Vec<gio::File>) -> Rc<Window> {
        let w = Window::new(self, location, select);
        self.windows.borrow_mut().retain(|w| w.strong_count() > 0);
        self.windows.borrow_mut().push(Rc::downgrade(&w));
        // The window owns its controller; drop it when the window goes.
        let keep = RefCell::new(Some(w.clone()));
        w.window.connect_destroy(move |_| {
            keep.borrow_mut().take();
        });
        w.window.present();
        w
    }

    /// Changes view preferences: every window follows, and they're saved shortly after.
    pub fn update_prefs(self: &Rc<Self>, change: impl FnOnce(&mut Prefs)) {
        let before = self.prefs.borrow().clone();
        change(&mut self.prefs.borrow_mut());
        let after = self.prefs.borrow().clone();
        let view_changed = before.view != after.view
            || before.sort != after.sort
            || before.reversed != after.reversed
            || before.show_hidden != after.show_hidden
            || before.thumbnails != after.thumbnails
            || before.sidebar != after.sidebar
            || before.grid_zoom != after.grid_zoom
            || before.list_zoom != after.list_zoom;
        if view_changed {
            self.each_window(|w| w.apply_prefs());
        }
        if !self.save_pending.replace(true) {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(Duration::from_millis(500), move || {
                if let Some(this) = weak.upgrade() {
                    this.save_pending.set(false);
                    this.prefs.borrow().save();
                }
            });
        }
    }

    pub fn set_cut(&self, files: Vec<gio::File>) {
        self.cut.replace(files);
        self.each_window(|w| w.refresh_cut());
    }

    pub fn is_cut(&self, file: &gio::File) -> bool {
        self.cut.borrow().iter().any(|f| f.equal(file))
    }

    pub fn trash_dirs(&self) -> Vec<trash::TrashDir> {
        self.trash_dirs.borrow().clone()
    }

    /// Updates the full/empty Trash icon.
    pub fn check_trash(&self) {
        let full = !trash::is_empty();
        if self.trash_full.replace(full) != full {
            self.each_window(|w| {
                w.rebuild_sidebar();
                w.update_actions();
            });
        }
    }

    fn watch_trash(self: &Rc<Self>) {
        let mut monitors = Vec::new();
        for dir in self.trash_dirs() {
            let Ok(m) = gio::File::for_path(dir.files()).monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) else { continue };
            m.set_rate_limit(1000);
            let weak = Rc::downgrade(self);
            m.connect_changed(move |_, _, _, _| {
                if let Some(this) = weak.upgrade() {
                    this.check_trash();
                }
            });
            monitors.push(m);
        }
        for old in self.trash_monitors.replace(monitors) {
            old.cancel();
        }
    }

    /// Follows color changes made in Suave Settings.
    fn watch_config(self: &Rc<Self>) {
        let Ok(m) = gio::File::for_path(Config::path()).monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) else { return };
        let weak = Rc::downgrade(self);
        let last: RefCell<Option<Colors>> = RefCell::new(Some(Config::load().0.colors));
        m.connect_changed(move |_, _, _, event| {
            if !matches!(event, gio::FileMonitorEvent::ChangesDoneHint | gio::FileMonitorEvent::Created | gio::FileMonitorEvent::Renamed) {
                return;
            }
            let Some(this) = weak.upgrade() else { return };
            let colors = Config::load().0.colors;
            if last.borrow().as_ref() != Some(&colors) {
                this.theme.apply_app_extra(&colors, &stylesheet(&colors));
                last.replace(Some(colors));
            }
        });
        self.config_monitor.replace(Some(m));
    }
}

/// The file manager's own styles, in the user's colors.
fn stylesheet(colors: &Colors) -> String {
    let text = colors.text();
    let accent = colors.accent();
    let bg = colors.background();
    let fg = text.css(1.0);
    let fg_dim = text.css(0.62);
    let hover = text.css(0.07);
    let border = text.css(0.10);
    let surface = bg.mix(text, 0.07).css(1.0);
    let accent_c = accent.css(1.0);
    let accent_soft = accent.css(0.24);
    let accent_softer = accent.css(0.12);
    let red = suave::color::Rgb::new(0.97, 0.46, 0.56);
    let red_c = red.css(1.0);
    let red_fg = red.contrast_fg().css(1.0);
    format!(
        r#"
.suave-files .suave-places {{ padding: 6px 0; }}
.suave-files .suave-places > row {{ padding: 6px 10px; margin: 1px 8px; }}
.suave-files .suave-places-heading {{ font-size: 0.85em; font-weight: bold; color: {fg_dim}; margin: 12px 10px 2px 10px; }}
.suave-files .suave-places > row:focus-visible {{ outline: 2px solid {accent_c}; outline-offset: -2px; }}
.suave-files .suave-places > row.suave-places-heading-row {{ background: none; padding: 0; }}
.suave-files button.suave-eject {{ padding: 2px; min-height: 0; min-width: 0; border-radius: 8px; }}
.suave-files .suave-pathbar-frame {{ background: {surface}; border-radius: 10px; min-height: 32px; }}
.suave-files .suave-pathbar {{ padding: 0 2px; }}
.suave-files button.suave-crumb {{ padding: 3px 8px; min-height: 24px; border-radius: 8px; font-weight: normal; }}
.suave-files button.suave-crumb-current {{ font-weight: bold; }}
.suave-files .suave-crumb-sep {{ color: {fg_dim}; }}
.suave-files entry.suave-location {{ min-height: 32px; border-radius: 10px; }}
.suave-files gridview, .suave-files listview {{ background: transparent; }}
.suave-files gridview {{ padding: 8px; }}
.suave-files gridview > child {{ padding: 8px 4px 6px 4px; margin: 2px; border-radius: 12px; }}
.suave-files gridview > child:hover {{ background: {hover}; }}
.suave-files gridview > child:selected {{ background: {accent_soft}; }}
.suave-files listview {{ padding: 4px 8px; }}
.suave-files listview > row {{ padding: 4px 8px; border-radius: 8px; }}
.suave-files listview > row:hover {{ background: {hover}; }}
.suave-files listview > row:selected {{ background: {accent_soft}; }}
.suave-files gridview > rubberband, .suave-files listview > rubberband {{
  border: 1px solid {accent_c}; background: {accent_softer}; border-radius: 4px;
}}
.suave-files .suave-item:drop(active) {{ box-shadow: inset 0 0 0 2px {accent_c}; border-radius: 10px; }}
.suave-files scrolledwindow:drop(active) {{ box-shadow: inset 0 0 0 2px {accent_softer}; }}
.suave-files .suave-hidden-item {{ opacity: 0.65; }}
.suave-files .suave-cut {{ opacity: 0.45; }}
.suave-files .suave-list-header {{ padding: 4px 16px 4px 16px; border-bottom: 1px solid {border}; }}
.suave-files button.suave-column {{ padding: 2px 6px; min-height: 22px; font-weight: normal; color: {fg_dim}; border-radius: 6px; }}
.suave-files button.suave-column .suave-sorted, .suave-files button.suave-column box.suave-sorted label {{ color: inherit; font-weight: bold; }}
.suave-files .suave-tabs {{ padding: 4px 8px 0 8px; }}
.suave-files .suave-tabs button {{
  background: none; background-image: none; border: none; box-shadow: none; color: {fg_dim};
  border-radius: 9px; padding: 4px 8px; min-height: 0;
}}
.suave-files .suave-tabs button:hover {{ background: {hover}; }}
.suave-files .suave-tabs .suave-tab {{ border-radius: 9px; }}
.suave-files .suave-tabs .suave-tab.suave-tab-current {{ background: {surface}; }}
.suave-files .suave-tabs .suave-tab.suave-tab-current button {{ color: {fg}; }}
.suave-files .suave-statusbar {{ padding: 5px 14px; border-top: 1px solid {border}; font-size: 0.92em; }}
.suave-files .suave-op {{ padding: 6px 14px; border-top: 1px solid {border}; }}
.suave-files .suave-op progressbar trough {{ min-height: 6px; border-radius: 3px; }}
.suave-files .suave-op progressbar progress {{ min-height: 6px; border-radius: 3px; background: {accent_c}; }}
.suave-files .suave-files-banner {{ background: {accent_softer}; padding: 8px 14px; border-bottom: 1px solid {border}; }}
.suave-files .suave-files-message .suave-dim-icon {{ opacity: 0.45; margin-bottom: 6px; }}
.suave-files .suave-toast {{ background: {surface}; border-radius: 14px; padding: 8px 10px 8px 16px; }}
.suave-files button.suave-accent-text {{ color: {accent_c}; font-weight: bold; }}
.suave-app button.suave-destructive-fill {{ background: {red_c}; color: {red_fg}; }}
.suave-files headerbar button.suave-flat:disabled {{ opacity: 0.35; }}
.suave-app .suave-title {{ font-size: 1.15em; font-weight: bold; }}
"#
    )
}

fn usage() -> &'static str {
    "Usage: suave-files [FOLDER|FILE...]\n       suave-files --select FILE...   open the folder with these selected\n\n\
     Opens a window for each folder (the home folder if none). A file opens its folder with\n\
     the file selected."
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if matches!(args.get(1).map(String::as_str), Some("-h" | "--help")) {
        println!("{}", usage());
        return glib::ExitCode::SUCCESS;
    }
    if matches!(args.get(1).map(String::as_str), Some("-V" | "--version")) {
        println!("suave-files {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    // Long folders scroll more smoothly on the GPU on most machines; the Advanced
    // Performance page in Suave Settings turns that on.
    let config = Config::load().0;
    let renderer = if config.files_gpu { "gl" } else { config.renderer.0.as_str() };
    if renderer != "auto" {
        // SAFETY: no other threads exist yet.
        unsafe { std::env::set_var("GSK_RENDERER", renderer) };
    }

    let app = gtk::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE).build();
    let state: Rc<RefCell<Option<Rc<Files>>>> = Rc::default();
    app.connect_startup(|app| {
        for (action, keys) in [
            ("win.back", &["<Alt>Left", "<Alt>KP_Left"][..]),
            ("win.forward", &["<Alt>Right", "<Alt>KP_Right"]),
            ("win.up", &["<Alt>Up"]),
            ("win.home", &["<Alt>Home"]),
            ("win.reload", &["F5", "<Control>r"]),
            ("win.location", &["<Control>l"]),
            ("win.search", &["<Control>f"]),
            ("win.new-window", &["<Control>n"]),
            ("win.close", &["<Control>w"]),
            ("win.new-tab", &["<Control>t"]),
            ("win.next-tab", &["<Control>Page_Down", "<Control>Tab"]),
            ("win.previous-tab", &["<Control>Page_Up", "<Control><Shift>ISO_Left_Tab"]),
            ("win.new-folder", &["<Control><Shift>n"]),
            ("win.cut", &["<Control>x"]),
            ("win.copy", &["<Control>c"]),
            ("win.paste", &["<Control>v"]),
            ("win.copy-path", &["<Control><Shift>c"]),
            ("win.select-all", &["<Control>a"]),
            ("win.rename", &["F2"]),
            ("win.trash", &["Delete", "KP_Delete"]),
            ("win.delete", &["<Shift>Delete", "<Shift>KP_Delete"]),
            ("win.properties", &["<Alt>Return", "<Control>i"]),
            ("win.bookmark", &["<Control>d"]),
            ("win.undo", &["<Control>z"]),
            ("win.zoom-in", &["<Control>plus", "<Control>equal", "<Control>KP_Add"]),
            ("win.zoom-out", &["<Control>minus", "<Control>KP_Subtract"]),
            ("win.zoom-reset", &["<Control>0", "<Control>KP_0"]),
            ("win.show-hidden", &["<Control>h"]),
            ("win.sidebar", &["F9"]),
            ("win.view('grid')", &["<Control>1"]),
            ("win.view('list')", &["<Control>2"]),
            ("win.terminal", &["<Control><Alt>t"]),
            ("win.escape", &["Escape"]),
        ] {
            app.set_accels_for_action(action, keys);
        }
    });
    app.connect_command_line(move |app, cmdline| {
        let files = state.borrow_mut().get_or_insert_with(|| Files::new(app)).clone();
        let args: Vec<String> = cmdline.arguments().iter().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
        let mut select_mode = false;
        let mut opened = false;
        let mut to_select: Vec<gio::File> = Vec::new();
        for arg in &args {
            if arg == "--select" {
                select_mode = true;
                continue;
            }
            if arg == "recent:" || arg == "recent:///" {
                files.open_window(Location::Recent, Vec::new());
                opened = true;
                continue;
            }
            let file = cmdline.create_file_for_arg(arg);
            let is_dir = file.query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) == gio::FileType::Directory;
            if select_mode || !is_dir {
                to_select.push(file);
            } else {
                files.open_window(Location::Folder(file), Vec::new());
                opened = true;
            }
        }
        // Files to show: one window per folder they're in, with them selected.
        let mut groups: Vec<(gio::File, Vec<gio::File>)> = Vec::new();
        for f in to_select {
            let Some(parent) = f.parent() else { continue };
            match groups.iter_mut().find(|(p, _)| p.equal(&parent)) {
                Some((_, list)) => list.push(f),
                None => groups.push((parent, vec![f])),
            }
        }
        for (parent, list) in groups {
            files.open_window(Location::Folder(parent), list);
            opened = true;
        }
        if !opened {
            files.open_window(Location::Folder(gio::File::for_path(glib::home_dir())), Vec::new());
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}
