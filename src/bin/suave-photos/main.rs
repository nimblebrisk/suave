// SPDX-License-Identifier: GPL-3.0-or-later
//! Suave Photos: a small, quick picture viewer. Opening a picture lets you step through the
//! others in its folder. Pictures are decoded on a background thread at screen size; the
//! full size is only read if you zoom in far enough to see the difference.

mod canvas;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use suave::config::{BackgroundMode, Config};
use suave::theme::Theme;

use canvas::Canvas;

const APP_ID: &str = "io.github.nimblebrisk.Suave.Photos";
/// Long side of the first decode: sharp on screens up to 2560 wide, and quick.
const SCREEN: usize = 2560;
/// Long side of the decode used when zooming in.
const FULL: usize = 8192;
const EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "svg", "avif", "heic", "heif", "ico"];

type Decoded = (gdk::Texture, (usize, usize));

/// Decodes on a background thread.
fn decode(path: PathBuf, max: usize) -> async_channel::Receiver<Option<Decoded>> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let decoded = suave::picture::load(&path, max).map(|(p, size)| {
            let stride = p.width * 4;
            let (w, h) = (p.width as i32, p.height as i32);
            let texture = gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::R8g8b8a8Premultiplied, &glib::Bytes::from_owned(p.data), stride);
            (texture.upcast::<gdk::Texture>(), size)
        });
        let _ = tx.send_blocking(decoded);
        // Decoding needed big temporary buffers; give that memory back.
        // SAFETY: malloc_trim only releases free heap memory.
        unsafe { libc::malloc_trim(0) };
    });
    rx
}

fn is_picture(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// The pictures next to `path`, in the order Files shows them.
fn siblings(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else { return vec![path.into()] };
    let hidden = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| is_picture(p) && (hidden || !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))) && p.is_file())
                .collect()
        })
        .unwrap_or_default();
    if !found.iter().any(|p| p == path) {
        found.push(path.into());
    }
    found.sort_by_cached_key(|p| glib::FilenameCollationKey::from(p.file_name().unwrap_or_default().to_string_lossy().to_lowercase()));
    found
}

struct Viewer {
    window: gtk::ApplicationWindow,
    header: gtk::HeaderBar,
    title: gtk::Label,
    canvas: Canvas,
    stack: gtk::Stack,
    message: gtk::Label,
    zoom_label: gtk::Label,
    position: gtk::Label,
    toast: gtk::Revealer,
    toast_label: gtk::Label,
    files: RefCell<Vec<PathBuf>>,
    index: Cell<usize>,
    /// The next picture, decoded ahead so stepping forward is immediate.
    ahead: RefCell<Option<(PathBuf, Decoded)>>,
    serial: Cell<u64>,
    loading_full: Cell<bool>,
    _theme: Theme,
}

fn icon_button(icon: &str, label: &str, action: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("suave-flat");
    b.set_tooltip_text(Some(label));
    b.update_property(&[gtk::accessible::Property::Label(label)]);
    b.set_action_name(Some(action));
    b
}

impl Viewer {
    fn new(app: &gtk::Application) -> Rc<Self> {
        let config = Config::load().0;
        let theme = Theme::new();
        theme.apply_app_extra(
            &config.colors,
            ".suave-photos .suave-canvas { background: #0c0c0f; } .suave-photos .suave-toolbar { padding: 6px 10px; }",
        );
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Photos")
            .default_width(1000)
            .default_height(720)
            .icon_name(APP_ID)
            .build();
        window.add_css_class("suave-app");
        window.add_css_class("suave-photos");

        let header = gtk::HeaderBar::new();
        let title = gtk::Label::new(Some("Photos"));
        title.add_css_class("suave-title");
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        header.set_title_widget(Some(&title));
        header.pack_start(&icon_button("document-open-symbolic", "Open (Ctrl+O)", "win.open"));
        let menu = gio::Menu::new();
        menu.append(Some("Set as Background"), Some("win.background"));
        menu.append(Some("Show in Files"), Some("win.reveal"));
        menu.append(Some("Copy"), Some("win.copy"));
        menu.append(Some("Move to Trash"), Some("win.trash"));
        let menu_button = gtk::MenuButton::new();
        menu_button.set_icon_name("open-menu-symbolic");
        menu_button.set_tooltip_text(Some("Menu"));
        menu_button.add_css_class("suave-flat");
        menu_button.set_menu_model(Some(&menu));
        header.pack_end(&menu_button);
        header.pack_end(&icon_button("view-fullscreen-symbolic", "Full screen (F11)", "win.fullscreen"));
        window.set_titlebar(Some(&header));

        let canvas = Canvas::new();
        canvas.add_css_class("suave-canvas");
        let message = gtk::Label::new(None);
        message.add_css_class("suave-dim");
        message.set_wrap(true);
        message.set_justify(gtk::Justification::Center);
        let stack = gtk::Stack::new();
        stack.add_named(&canvas, Some("picture"));
        stack.add_named(&message, Some("message"));
        stack.set_vexpand(true);

        let bar = gtk::CenterBox::new();
        bar.add_css_class("suave-toolbar");
        let position = gtk::Label::new(None);
        position.add_css_class("suave-dim");
        bar.set_start_widget(Some(&position));
        let step = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        step.append(&icon_button("go-previous-symbolic", "Previous (Left)", "win.previous"));
        step.append(&icon_button("object-rotate-right-symbolic", "Turn (R)", "win.rotate"));
        step.append(&icon_button("user-trash-symbolic", "Move to Trash (Delete)", "win.trash"));
        step.append(&icon_button("go-next-symbolic", "Next (Right)", "win.next"));
        bar.set_center_widget(Some(&step));
        let zoom = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        zoom.append(&icon_button("zoom-out-symbolic", "Zoom out", "win.zoom-out"));
        let zoom_label = gtk::Label::new(None);
        zoom_label.set_width_chars(5);
        let fit = gtk::Button::new();
        fit.set_child(Some(&zoom_label));
        fit.add_css_class("suave-flat");
        fit.set_tooltip_text(Some("Fit to window (0)"));
        fit.set_action_name(Some("win.fit"));
        zoom.append(&fit);
        zoom.append(&icon_button("zoom-in-symbolic", "Zoom in", "win.zoom-in"));
        bar.set_end_widget(Some(&zoom));

        let main = gtk::Box::new(gtk::Orientation::Vertical, 0);
        main.append(&stack);
        main.append(&bar);

        let toast_label = gtk::Label::new(None);
        toast_label.set_wrap(true);
        toast_label.add_css_class("suave-toast");
        let toast = gtk::Revealer::new();
        toast.set_child(Some(&toast_label));
        toast.set_halign(gtk::Align::Center);
        toast.set_valign(gtk::Align::End);
        toast.set_margin_bottom(56);
        toast.set_can_target(false);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&main));
        overlay.add_overlay(&toast);
        window.set_child(Some(&overlay));

        let this = Rc::new(Self {
            window,
            header,
            title,
            canvas,
            stack,
            message,
            zoom_label,
            position,
            toast,
            toast_label,
            files: RefCell::default(),
            index: Cell::new(0),
            ahead: RefCell::default(),
            serial: Cell::new(0),
            loading_full: Cell::new(false),
            _theme: theme,
        });
        let weak = Rc::downgrade(&this);
        this.canvas.connect_changed(move || {
            if let Some(v) = weak.upgrade() {
                v.zoomed();
            }
        });
        let weak = Rc::downgrade(&this);
        this.window.connect_fullscreened_notify(move |w| {
            if let Some(v) = weak.upgrade() {
                v.header.set_visible(!w.is_fullscreen());
            }
        });
        this.add_actions();
        this.empty("Open a picture with Ctrl+O, or from Files.");
        this
    }

    fn add_actions(self: &Rc<Self>) {
        type Action = fn(&Rc<Viewer>);
        let actions: [(&str, Action); 14] = [
            ("open", |v| v.choose()),
            ("previous", |v| v.step(-1)),
            ("next", |v| v.step(1)),
            ("zoom-in", |v| v.canvas.zoom_in()),
            ("zoom-out", |v| v.canvas.zoom_out()),
            ("fit", |v| v.canvas.zoom_fit()),
            ("actual", |v| v.canvas.zoom_actual()),
            ("rotate", |v| v.canvas.rotate()),
            ("trash", |v| v.trash()),
            ("background", |v| v.set_background()),
            ("reveal", |v| v.reveal()),
            ("copy", |v| v.copy()),
            ("fullscreen", |v| v.window.set_fullscreened(!v.window.is_fullscreen())),
            ("escape", |v| {
                if v.window.is_fullscreen() {
                    v.window.unfullscreen();
                } else {
                    v.window.close();
                }
            }),
        ];
        for (name, run) in actions {
            let a = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            a.connect_activate(move |_, _| {
                if let Some(v) = weak.upgrade() {
                    run(&v);
                }
            });
            self.window.add_action(&a);
        }
    }

    fn current(&self) -> Option<PathBuf> {
        self.files.borrow().get(self.index.get()).cloned()
    }

    pub fn open(self: &Rc<Self>, path: PathBuf) {
        let files = siblings(&path);
        self.index.set(files.iter().position(|p| *p == path).unwrap_or(0));
        self.files.replace(files);
        self.load();
    }

    fn step(self: &Rc<Self>, by: isize) {
        let n = self.files.borrow().len() as isize;
        if n < 2 {
            return;
        }
        self.index.set((self.index.get() as isize + by).rem_euclid(n) as usize);
        self.load();
    }

    fn empty(&self, text: &str) {
        self.canvas.show(None, (0, 0));
        self.message.set_text(text);
        self.stack.set_visible_child_name("message");
        self.title.set_text("Photos");
        self.window.set_title(Some("Photos"));
        self.position.set_text("");
        self.enable(false);
    }

    fn enable(&self, on: bool) {
        for name in ["previous", "next", "zoom-in", "zoom-out", "fit", "actual", "rotate", "trash", "background", "reveal", "copy"] {
            if let Some(a) = self.window.lookup_action(name).and_downcast::<gio::SimpleAction>() {
                a.set_enabled(on);
            }
        }
    }

    fn load(self: &Rc<Self>) {
        let Some(path) = self.current() else { return self.empty("No pictures here.") };
        self.serial.set(self.serial.get() + 1);
        self.loading_full.set(false);
        let serial = self.serial.get();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.title.set_text(&name);
        self.window.set_title(Some(&name));
        self.position.set_text(&format!("{} of {}", self.index.get() + 1, self.files.borrow().len()));
        self.enable(true);
        let ready = self.ahead.take().filter(|(p, _)| *p == path).map(|(_, d)| d);
        if let Some(decoded) = ready {
            self.display(decoded);
            return;
        }
        let rx = decode(path, SCREEN);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let result = rx.recv().await.ok().flatten();
            if this.serial.get() != serial {
                return;
            }
            match result {
                Some(decoded) => this.display(decoded),
                None => {
                    this.canvas.show(None, (0, 0));
                    this.message.set_text("This picture can't be shown.");
                    this.stack.set_visible_child_name("message");
                }
            }
        });
    }

    fn display(self: &Rc<Self>, (texture, size): Decoded) {
        self.canvas.show(Some(texture), size);
        self.stack.set_visible_child_name("picture");
        self.decode_next();
    }

    fn decode_next(self: &Rc<Self>) {
        let next = {
            let files = self.files.borrow();
            (files.len() > 1).then(|| files[(self.index.get() + 1) % files.len()].clone())
        };
        let Some(path) = next else { return };
        let serial = self.serial.get();
        let rx = decode(path.clone(), SCREEN);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let Some(decoded) = rx.recv().await.ok().flatten()
                && let Some(this) = weak.upgrade()
                && this.serial.get() == serial
            {
                this.ahead.replace(Some((path, decoded)));
            }
        });
    }

    /// Updates the zoom figure, and reads the full picture once it would look sharper.
    fn zoomed(self: &Rc<Self>) {
        let zoom = if self.canvas.has_picture() { format!("{:.0}%", self.canvas.scale() * 100.0) } else { String::new() };
        self.zoom_label.set_text(&zoom);
        if self.loading_full.get() || !self.canvas.wants_detail() {
            return;
        }
        let Some(path) = self.current() else { return };
        self.loading_full.set(true);
        let serial = self.serial.get();
        let rx = decode(path, FULL);
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Some((texture, _)) = rx.recv().await.ok().flatten()
                && this.serial.get() == serial
            {
                this.canvas.replace_texture(texture);
            }
        });
    }

    fn say(&self, text: &str) {
        self.toast_label.set_text(text);
        self.toast.set_reveal_child(true);
        let toast = self.toast.downgrade();
        glib::timeout_add_seconds_local_once(3, move || {
            if let Some(t) = toast.upgrade() {
                t.set_reveal_child(false);
            }
        });
    }

    fn choose(self: &Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Pictures"));
        filter.add_mime_type("image/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder().title("Open a Picture").filters(&filters).build();
        let this = self.clone();
        dialog.open(Some(&self.window), gio::Cancellable::NONE, move |r| {
            if let Some(path) = r.ok().and_then(|f| f.path()) {
                this.open(path);
            }
        });
    }

    fn trash(self: &Rc<Self>) {
        let Some(path) = self.current() else { return };
        if let Err(e) = gio::File::for_path(&path).trash(gio::Cancellable::NONE) {
            return self.say(&format!("Couldn't move it to the Trash: {}", e.message()));
        }
        let left = {
            let mut files = self.files.borrow_mut();
            files.retain(|p| *p != path);
            files.len()
        };
        self.ahead.replace(None);
        self.say("Moved to the Trash");
        if left == 0 {
            self.empty("No more pictures in this folder.");
        } else {
            self.index.set(self.index.get().min(left - 1));
            self.load();
        }
    }

    fn set_background(&self) {
        let Some(path) = self.current() else { return };
        Config::update(|c| {
            c.background.mode = BackgroundMode::Image;
            c.background.image = path.to_string_lossy().into_owned();
        });
        self.say("Set as background");
    }

    fn reveal(&self) {
        let Some(path) = self.current() else { return };
        let program = suave::sibling_program("suave-files");
        let argv = [program.as_os_str(), "--select".as_ref(), path.as_os_str()];
        match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
            Ok(p) => p.wait_async(gio::Cancellable::NONE, |_| {}),
            Err(e) => self.say(&format!("Couldn't open Files: {}", e.message())),
        }
    }

    fn copy(self: &Rc<Self>) {
        let Some(path) = self.current() else { return };
        let rx = decode(path, FULL);
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Some((texture, _)) = rx.recv().await.ok().flatten() {
                this.window.clipboard().set_texture(&texture);
                this.say("Copied");
            }
        });
    }
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if matches!(args.get(1).map(String::as_str), Some("-h" | "--help")) {
        println!("Usage: suave-photos [PICTURE...]");
        return glib::ExitCode::SUCCESS;
    }
    if matches!(args.get(1).map(String::as_str), Some("-V" | "--version")) {
        println!("suave-photos {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    let config = Config::load().0;
    // The same drawing choice as Files (Settings → Advanced Performance).
    let renderer = if config.files_gpu { "gl" } else { config.renderer.0.as_str() };
    if renderer != "auto" {
        // SAFETY: no other threads exist yet.
        unsafe { std::env::set_var("GSK_RENDERER", renderer) };
    }
    let app = gtk::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::HANDLES_OPEN).build();
    app.connect_startup(|app| {
        for (action, keys) in [
            ("win.open", &["<Control>o"][..]),
            ("win.previous", &["Left", "Page_Up", "BackSpace"]),
            ("win.next", &["Right", "Page_Down", "space"]),
            ("win.zoom-in", &["plus", "equal", "KP_Add", "<Control>plus", "<Control>equal"]),
            ("win.zoom-out", &["minus", "KP_Subtract", "<Control>minus"]),
            ("win.fit", &["0", "KP_0", "<Control>0"]),
            ("win.actual", &["1", "KP_1"]),
            ("win.rotate", &["r"]),
            ("win.trash", &["Delete", "KP_Delete"]),
            ("win.copy", &["<Control>c"]),
            ("win.fullscreen", &["F11", "f"]),
            ("win.escape", &["Escape"]),
        ] {
            app.set_accels_for_action(action, keys);
        }
    });
    app.connect_activate(|app| {
        Viewer::new(app).keep();
    });
    app.connect_open(|app, files, _| {
        for path in files.iter().filter_map(|f| f.path()) {
            Viewer::new(app).keep().open(path);
        }
    });
    app.run()
}

impl Viewer {
    /// Shows the window and keeps the viewer alive until it closes.
    fn keep(self: Rc<Self>) -> Rc<Self> {
        let holder = RefCell::new(Some(self.clone()));
        self.window.connect_close_request(move |_| {
            holder.take();
            glib::Propagation::Proceed
        });
        self.window.present();
        self
    }
}
