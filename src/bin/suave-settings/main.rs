// SPDX-License-Identifier: GPL-3.0-or-later
//! Suave Settings: display, appearance, input, sound, power and network settings for Suave
//! on niri.
//!
//! Shell options are saved to Suave's config.toml (the running shell picks them up live);
//! niri options go to niri's config through `suave.kdl`; Wi-Fi, Bluetooth and power
//! profiles are talked to directly over D-Bus.

mod about;
mod accessibility;
mod advanced;
mod appearance;
mod bluetooth;
mod color_wheel;
mod datetime;
mod default_apps;
mod display;
mod input;
mod live;
mod network;
mod power_page;
mod printers;
mod setup;
mod shortcuts_page;
mod sound;
mod system_check;
mod welcome;
mod widgets;

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::rc::Rc;

use suave::config::Config;
use suave::niri_config::{self, Status};
use suave::theme::Theme;

const APP_ID: &str = "io.github.nimblebrisk.Suave.Settings";

thread_local! {
    /// Set by [`App::restart`]: the page to reopen once the app has quit.
    static RESTART: std::cell::Cell<Option<Page>> = const { std::cell::Cell::new(None) };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Display,
    Input,
    Sound,
    Power,
    Network,
    Printers,
    Defaults,
    Date,
    Shortcuts,
    Accessibility,
    Advanced,
    About,
}

impl Page {
    const ALL: [Page; 12] = [
        Page::Display,
        Page::Input,
        Page::Sound,
        Page::Power,
        Page::Network,
        Page::Printers,
        Page::Defaults,
        Page::Date,
        Page::Shortcuts,
        Page::Accessibility,
        Page::Advanced,
        Page::About,
    ];

    fn id(self) -> &'static str {
        match self {
            Page::Display => "display",
            Page::Input => "input",
            Page::Sound => "sound",
            Page::Power => "power",
            Page::Network => "network",
            Page::Printers => "printers",
            Page::Defaults => "apps",
            Page::Date => "date",
            Page::Shortcuts => "shortcuts",
            Page::Accessibility => "accessibility",
            Page::Advanced => "advanced",
            Page::About => "about",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::Display => "Display & Appearance",
            Page::Input => "Input Devices",
            Page::Sound => "Sound",
            Page::Power => "Power & Hardware",
            Page::Network => "Network & Connectivity",
            Page::Printers => "Printers",
            Page::Defaults => "Default Apps",
            Page::Date => "Date & Language",
            Page::Shortcuts => "Keyboard Shortcuts",
            Page::Accessibility => "Accessibility",
            Page::Advanced => "Advanced Performance",
            Page::About => "About",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Page::Display => "video-display-symbolic",
            Page::Input => "input-keyboard-symbolic",
            Page::Sound => "audio-speakers-symbolic",
            Page::Power => "battery-good-symbolic",
            Page::Network => "network-wireless-symbolic",
            Page::Printers => "printer-symbolic",
            Page::Defaults => "view-app-grid-symbolic",
            Page::Date => "preferences-system-time-symbolic",
            Page::Shortcuts => "preferences-desktop-keyboard-shortcuts-symbolic",
            Page::Accessibility => "preferences-desktop-accessibility-symbolic",
            Page::Advanced => "power-profile-performance-symbolic",
            Page::About => "help-about-symbolic",
        }
    }

    fn from_arg(arg: &str) -> Option<Page> {
        let arg = arg.to_lowercase();
        Page::ALL.into_iter().find(|p| {
            p.id() == arg
                || match p {
                    Page::Display => matches!(arg.as_str(), "appearance" | "background" | "dock" | "displays"),
                    Page::Input => matches!(arg.as_str(), "keyboard" | "mouse" | "touchpad" | "clipboard"),
                    Page::Sound => matches!(arg.as_str(), "audio" | "volume" | "microphone" | "mic" | "speakers"),
                    Page::Power => matches!(arg.as_str(), "battery" | "osd"),
                    Page::Network => matches!(arg.as_str(), "wifi" | "wi-fi" | "bluetooth" | "ethernet"),
                    Page::Printers => matches!(arg.as_str(), "printer" | "printing"),
                    Page::Defaults => matches!(arg.as_str(), "defaults" | "default-apps"),
                    Page::Date => matches!(arg.as_str(), "time" | "language" | "clock" | "timezone"),
                    Page::Shortcuts => matches!(arg.as_str(), "keys" | "keybindings" | "binds"),
                    Page::Accessibility => matches!(arg.as_str(), "a11y" | "contrast"),
                    Page::Advanced => matches!(arg.as_str(), "performance" | "gpu"),
                    Page::About => matches!(arg.as_str(), "system" | "info"),
                }
        })
    }
}

fn page_names() -> String {
    Page::ALL.map(Page::id).join("|")
}

type VisibilityHook = Box<dyn Fn(bool)>;

/// Things every page needs.
pub struct App {
    pub window: gtk::ApplicationWindow,
    theme: Theme,
    stack: gtk::Stack,
    sidebar: gtk::ListBox,
    sidebar_box: gtk::ScrolledWindow,
    /// Where the welcome puts its buttons.
    below: gtk::Box,
    toast: gtk::Revealer,
    toast_label: gtk::Label,
    /// Page helpers that must live as long as the window.
    kept: RefCell<Vec<Rc<dyn std::any::Any>>>,
    /// Builders, so pages can be rebuilt (e.g. after connecting to niri's config).
    pages: RefCell<Vec<(Page, gtk::ScrolledWindow)>>,
    built: RefCell<Vec<Page>>,
    /// Called when a page is shown or hidden, to start/stop polling.
    visibility_hooks: RefCell<Vec<(Page, VisibilityHook)>>,
}

impl App {
    fn new(app: &gtk::Application) -> Rc<Self> {
        let (cfg, _) = Config::load();
        let theme = Theme::new();
        theme.apply_app(&cfg.colors);

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Suave Settings")
            .default_width(920)
            .default_height(660)
            .icon_name("preferences-system")
            .build();
        window.add_css_class("suave-app");
        let header = gtk::HeaderBar::new();
        window.set_titlebar(Some(&header));

        let sidebar = gtk::ListBox::new();
        sidebar.set_selection_mode(gtk::SelectionMode::Single);
        for page in Page::ALL {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let icon = gtk::Image::from_icon_name(page.icon());
            let label = gtk::Label::new(Some(page.title()));
            label.set_xalign(0.0);
            row.append(&icon);
            row.append(&label);
            sidebar.append(&row);
        }
        let side_scroll = gtk::ScrolledWindow::new();
        side_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        side_scroll.set_child(Some(&sidebar));
        side_scroll.set_width_request(230);
        side_scroll.add_css_class("suave-sidebar");
        sidebar.set_margin_top(8);

        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::None);
        stack.set_hexpand(true);

        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.append(&side_scroll);
        body.append(&stack);

        // Toast for errors and confirmations.
        let toast_label = gtk::Label::new(None);
        toast_label.set_wrap(true);
        toast_label.set_max_width_chars(70);
        toast_label.set_xalign(0.0);
        let toast_close = widgets::icon_button("window-close-symbolic", "Dismiss");
        toast_close.set_valign(gtk::Align::Start);
        let toast_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        toast_box.add_css_class("suave-toast");
        toast_box.append(&toast_label);
        toast_box.append(&toast_close);
        let toast = gtk::Revealer::new();
        toast.set_child(Some(&toast_box));
        toast.set_halign(gtk::Align::Center);
        toast.set_valign(gtk::Align::End);
        toast.set_transition_type(gtk::RevealerTransitionType::SlideUp);
        let overlay = gtk::Overlay::new();
        body.set_vexpand(true);
        let below = gtk::Box::new(gtk::Orientation::Vertical, 0);
        below.append(&body);
        overlay.set_child(Some(&below));
        overlay.add_overlay(&toast);
        window.set_child(Some(&overlay));

        let this = Rc::new(Self {
            window,
            theme,
            stack,
            sidebar,
            sidebar_box: side_scroll,
            below,
            toast,
            toast_label,
            kept: RefCell::default(),
            pages: RefCell::default(),
            built: RefCell::default(),
            visibility_hooks: RefCell::default(),
        });
        toast_close.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| this.toast.set_reveal_child(false)
        ));

        for page in Page::ALL {
            let scroll = gtk::ScrolledWindow::new();
            scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
            this.stack.add_named(&scroll, Some(page.id()));
            this.pages.borrow_mut().push((page, scroll));
        }
        this.sidebar.connect_row_selected(glib::clone!(
            #[weak]
            this,
            move |_, row| {
                if let Some(row) = row {
                    this.show_page(Page::ALL[row.index() as usize]);
                }
            }
        ));
        this.window.connect_close_request(glib::clone!(
            #[weak]
            this,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                this.notify_visibility(None);
                glib::Propagation::Proceed
            }
        ));
        this
    }

    /// Quits and starts Suave Settings again on `page`, e.g. to switch renderers.
    pub fn restart(&self, page: Page) {
        self.notify_visibility(None);
        RESTART.with(|r| r.set(Some(page)));
        if let Some(app) = self.window.application() {
            app.quit();
        }
    }

    fn select(&self, page: Page) {
        let index = Page::ALL.iter().position(|p| *p == page).unwrap_or(0);
        if let Some(row) = self.sidebar.row_at_index(index as i32) {
            self.sidebar.select_row(Some(&row));
        }
    }

    fn show_page(self: &Rc<Self>, page: Page) {
        if !self.built.borrow().contains(&page) {
            self.build_page(page);
        }
        self.stack.set_visible_child_name(page.id());
        self.notify_visibility(Some(page));
    }

    fn notify_visibility(&self, visible: Option<Page>) {
        for (page, hook) in self.visibility_hooks.borrow().iter() {
            hook(Some(*page) == visible);
        }
    }

    /// Runs `hook(true)` while `page` is on screen and `hook(false)` when it leaves.
    pub fn on_visibility(&self, page: Page, hook: impl Fn(bool) + 'static) {
        self.visibility_hooks.borrow_mut().push((page, Box::new(hook)));
    }

    fn build_page(self: &Rc<Self>, page: Page) {
        self.built.borrow_mut().push(page);
        self.visibility_hooks.borrow_mut().retain(|(p, _)| *p != page);
        let content = match page {
            Page::Display => display::build(self),
            Page::Input => input::build(self),
            Page::Sound => sound::build(self),
            Page::Power => power_page::build(self),
            Page::Printers => printers::build(self),
            Page::Network => network::build(self),
            Page::Defaults => default_apps::build(self),
            Page::Date => datetime::build(self),
            Page::Shortcuts => shortcuts_page::build(self),
            Page::Accessibility => accessibility::build(self),
            Page::Advanced => advanced::build(self),
            Page::About => about::build(self),
        };
        if let Some((_, scroll)) = self.pages.borrow().iter().find(|(p, _)| *p == page) {
            scroll.set_child(Some(&content));
        }
    }

    /// Rebuilds pages after something global changed (like connecting to niri's config).
    pub fn rebuild(self: &Rc<Self>) {
        let current = Page::ALL.into_iter().find(|p| self.stack.visible_child_name().as_deref() == Some(p.id()));
        self.built.borrow_mut().clear();
        if let Some(page) = current {
            self.show_page(page);
        }
    }

    /// Shows a message at the bottom of the window.
    pub fn toast(&self, text: &str) {
        self.toast_label.set_text(text);
        self.toast.set_reveal_child(true);
        let toast = self.toast.downgrade();
        let seconds = if text.len() > 120 { 12 } else { 5 };
        let weak_label = self.toast_label.downgrade();
        let text = text.to_string();
        glib::timeout_add_seconds_local_once(seconds, move || {
            // Only hide if no newer message replaced this one.
            if let (Some(toast), Some(label)) = (toast.upgrade(), weak_label.upgrade())
                && label.text() == text
            {
                toast.set_reveal_child(false);
            }
        });
    }

    /// Keeps a page helper alive while the window exists.
    pub fn keep(&self, thing: Rc<dyn std::any::Any>) {
        self.kept.borrow_mut().push(thing);
    }

    pub fn set_colors_live(&self, colors: &suave::config::Colors) {
        self.theme.apply_app(colors);
    }

    /// Saves a change to Suave's config (the shell applies it live).
    pub fn save(&self, change: impl FnOnce(&mut Config)) -> Config {
        Config::update(change)
    }

    /// Saves a change to niri settings and rewrites suave.kdl. Shows errors as a toast.
    pub fn save_niri(&self, change: impl FnOnce(&mut Config)) -> bool {
        let cfg = Config::update(change);
        if niri_config::status() != Status::Connected {
            return true;
        }
        match niri_config::write(&cfg) {
            Ok(_) => true,
            Err(e) => {
                self.toast(&e);
                false
            }
        }
    }
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if matches!(args.get(1).map(String::as_str), Some("-h" | "--help" | "help")) {
        println!("Usage: suave-settings [{}]", page_names());
        return glib::ExitCode::SUCCESS;
    }
    if matches!(args.get(1).map(String::as_str), Some("-V" | "--version" | "version")) {
        println!("suave-settings {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    let (config, _) = Config::load();
    let session_renderer = std::env::var_os("GSK_RENDERER");
    // This window has long pages to scroll, which the GPU draws far more smoothly than
    // the CPU (cairo); `settings_gpu` turns that on. GTK falls back to cairo by itself
    // when the GPU can't do GL.
    let renderer = if config.settings_gpu { "gl" } else { config.renderer.0.as_str() };
    if renderer != "auto" {
        // SAFETY: no other threads exist yet.
        unsafe { std::env::set_var("GSK_RENDERER", renderer) };
    }

    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let state: Rc<RefCell<Option<Rc<App>>>> = Rc::default();
    app.connect_command_line(move |app, cmdline| {
        let args = cmdline.arguments();
        if args.get(1).is_some_and(|a| a == "welcome") {
            let mut state = state.borrow_mut();
            let ui = state.get_or_insert_with(|| App::new(app)).clone();
            welcome::start(&ui);
            ui.window.present();
            return glib::ExitCode::SUCCESS;
        }
        let page = match args.get(1).map(|a| a.to_string_lossy().into_owned()) {
            None => None,
            Some(arg) => match Page::from_arg(&arg) {
                Some(p) => Some(p),
                None => {
                    cmdline.printerr_literal(&format!("unknown page '{arg}'; pages: {}\n", page_names()));
                    return glib::ExitCode::FAILURE;
                }
            },
        };
        let mut state = state.borrow_mut();
        let ui = state.get_or_insert_with(|| App::new(app)).clone();
        if page.is_some() || ui.sidebar.selected_row().is_none() {
            ui.select(page.unwrap_or(Page::Display));
        }
        ui.window.present();
        glib::ExitCode::SUCCESS
    });
    let code = app.run();
    if let Some(page) = RESTART.with(|r| r.take()) {
        drop(app);
        use std::os::unix::process::CommandExt;
        let exe = std::env::current_exe().unwrap_or_else(|_| "suave-settings".into());
        // exec only returns on failure. Our D-Bus connection closes with the old program,
        // so the new one can take the app's name.
        let mut cmd = std::process::Command::new(exe);
        cmd.arg(page.id());
        match session_renderer {
            Some(r) => cmd.env("GSK_RENDERER", r),
            None => cmd.env_remove("GSK_RENDERER"),
        };
        let err = cmd.exec();
        eprintln!("suave-settings: couldn't restart: {err}");
    }
    code
}
