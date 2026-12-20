// SPDX-License-Identifier: GPL-3.0-or-later
//! Suave Text: a plain, quick editor for notes and configuration files, with line numbers,
//! find and replace, syntax modes, and undo. One window per file.

mod gutter;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use suave::config::Config;
use suave::theme::Theme;

use gutter::Gutter;

const APP_ID: &str = "io.github.nimblebrisk.Suave.Text";
/// Bigger files would make the view sluggish.
const MAX_BYTES: i64 = 20 << 20;
const MODES: [Mode; 12] = [
    Mode::Plain,
    Mode::Rust,
    Mode::Cpp,
    Mode::Python,
    Mode::JavaScript,
    Mode::TypeScript,
    Mode::Html,
    Mode::Css,
    Mode::Json,
    Mode::Toml,
    Mode::Markdown,
    Mode::Shell,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Plain,
    Rust,
    Cpp,
    Python,
    JavaScript,
    TypeScript,
    Html,
    Css,
    Json,
    Toml,
    Markdown,
    Shell,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Plain => "Plain text",
            Self::Rust => "Rust",
            Self::Cpp => "C/C++",
            Self::Python => "Python",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Html => "HTML",
            Self::Css => "CSS",
            Self::Json => "JSON",
            Self::Toml => "TOML",
            Self::Markdown => "Markdown",
            Self::Shell => "Shell",
        }
    }

    fn extension(name: &str) -> Self {
        match name
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .as_deref()
        {
            Some("rs") => Self::Rust,
            Some("c" | "h" | "cc" | "hh" | "cpp" | "hpp" | "cxx" | "hxx") => Self::Cpp,
            Some("py" | "pyi") => Self::Python,
            Some("js" | "jsx" | "mjs" | "cjs") => Self::JavaScript,
            Some("ts" | "tsx") => Self::TypeScript,
            Some("html" | "htm" | "xml" | "svg") => Self::Html,
            Some("css" | "scss") => Self::Css,
            Some("json" | "jsonc") => Self::Json,
            Some("toml") => Self::Toml,
            Some("md" | "markdown") => Self::Markdown,
            Some("sh" | "bash" | "zsh") => Self::Shell,
            _ => Self::Plain,
        }
    }

    fn keywords(self) -> &'static str {
        match self {
            Self::Rust => {
                "as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while"
            }
            Self::Cpp => {
                "alignas auto bool break case char class const constexpr continue default delete do double else enum explicit extern false float for friend if inline int long namespace new nullptr private protected public return short signed sizeof static struct switch template this throw true try typedef typename union unsigned using virtual void volatile while"
            }
            Self::Python => {
                "and as assert async await break class continue def del elif else except False finally for from global if import in is lambda None nonlocal not or pass raise return True try while with yield"
            }
            Self::JavaScript | Self::TypeScript => {
                "async await break case catch class const continue debugger default delete do else export extends false finally for from function if import in instanceof let new null return static super switch this throw true try typeof undefined var void while yield"
            }
            Self::Html => {
                "DOCTYPE html head body title meta link script style div span main section article header footer nav button input form label"
            }
            Self::Css => "important media supports keyframes from to",
            Self::Json => "true false null",
            Self::Toml => "true false",
            Self::Markdown => "",
            Self::Shell => {
                "alias bg bind break builtin case cd command compgen complete continue declare dirs disown do done echo elif else enable esac eval exec exit export false fc fg fi for function getopts hash help history if in jobs kill let local logout mapfile popd printf pushd pwd read readonly return select set shift shopt source suspend test then time times trap true type typeset ulimit umask unalias unset until wait while"
            }
            Self::Plain => "",
        }
    }

    fn line_comment(self) -> Option<&'static str> {
        match self {
            Self::Rust | Self::Cpp | Self::JavaScript | Self::TypeScript | Self::Css => Some("//"),
            Self::Python | Self::Toml | Self::Shell => Some("#"),
            _ => None,
        }
    }
}

/// Lightweight lexer used for readable colors without a parser/runtime dependency.
/// Offsets are Unicode character offsets, matching GtkTextBuffer.
fn syntax_spans(text: &str, mode: Mode) -> Vec<(usize, usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let mut spans = Vec::new();
    let mut i = 0;
    let starts = |at: usize, token: &str| {
        let token: Vec<char> = token.chars().collect();
        chars
            .get(at..at + token.len())
            .is_some_and(|part| part == token.as_slice())
    };
    while i < chars.len() {
        if mode == Mode::Markdown && chars[i] == '#' && (i == 0 || chars[i - 1] == '\n') {
            let end = chars[i..]
                .iter()
                .position(|c| *c == '\n')
                .map_or(chars.len(), |n| i + n);
            spans.push((i, end, 0));
            i = end;
            continue;
        }
        let html_comment = mode == Mode::Html && starts(i, "<!--");
        let block_comment = matches!(
            mode,
            Mode::Rust | Mode::Cpp | Mode::JavaScript | Mode::TypeScript | Mode::Css
        ) && starts(i, "/*");
        if html_comment || block_comment {
            let (open, close) = if html_comment {
                ("<!--", "-->")
            } else {
                ("/*", "*/")
            };
            let end = (i + open.chars().count()..chars.len())
                .find(|at| starts(*at, close))
                .map_or(chars.len(), |at| at + close.chars().count());
            spans.push((i, end, 2));
            i = end;
            continue;
        }
        if let Some(comment) = mode.line_comment()
            && starts(i, comment)
        {
            let end = chars[i..]
                .iter()
                .position(|c| *c == '\n')
                .map_or(chars.len(), |n| i + n);
            spans.push((i, end, 2));
            i = end;
            continue;
        }
        if matches!(chars[i], '\'' | '"' | '`') {
            let quote = chars[i];
            let mut end = i + 1;
            while end < chars.len() {
                if chars[end] == '\\' {
                    end = (end + 2).min(chars.len());
                } else if chars[end] == quote {
                    end += 1;
                    break;
                } else {
                    end += 1;
                }
            }
            spans.push((i, end, 1));
            i = end;
            continue;
        }
        if chars[i].is_ascii_digit()
            && (i == 0 || !chars[i - 1].is_ascii_alphanumeric() && chars[i - 1] != '_')
        {
            let mut end = i + 1;
            while end < chars.len()
                && (chars[end].is_ascii_alphanumeric()
                    || matches!(chars[end], '.' | '_' | 'x' | 'X'))
            {
                end += 1;
            }
            spans.push((i, end, 3));
            i = end;
            continue;
        }
        if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let mut end = i + 1;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            let word: String = chars[i..end].iter().collect();
            if mode
                .keywords()
                .split_whitespace()
                .any(|keyword| keyword == word)
            {
                spans.push((i, end, 0));
            }
            i = end;
            continue;
        }
        i += 1;
    }
    spans
}

struct Editor {
    window: gtk::ApplicationWindow,
    view: gtk::TextView,
    buffer: gtk::TextBuffer,
    gutter: Gutter,
    title: gtk::Label,
    subtitle: gtk::Label,
    position: gtk::Label,
    mode_picker: gtk::DropDown,
    mode: Cell<Mode>,
    highlight_timer: RefCell<Option<glib::SourceId>>,
    search_bar: gtk::Box,
    find: gtk::Entry,
    replace: gtk::Entry,
    matches: gtk::Label,
    file: RefCell<Option<gio::File>>,
    /// What the file looked like when read or written, to notice changes by other programs.
    etag: RefCell<Option<glib::GString>>,
    font_css: gtk::CssProvider,
    font_size: Cell<i32>,
    _theme: Theme,
}

fn style(colors: &suave::config::Colors) -> String {
    let text = colors.text().css(1.0);
    let accent = colors.accent().css(0.32);
    format!(
        ".suave-text textview, .suave-text textview text {{ background: transparent; color: {text}; }}
         .suave-text textview {{ caret-color: {text}; }}
         .suave-text textview text selection {{ background: {accent}; }}
         .suave-text .suave-gutter {{ color: {text}; }}
         .suave-text .suave-findbar {{ padding: 8px 10px; }}
         .suave-text .suave-statusbar {{ padding: 4px 14px; font-size: 0.92em; }}"
    )
}

fn icon_button(icon: &str, label: &str, action: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("suave-flat");
    b.set_tooltip_text(Some(label));
    b.update_property(&[gtk::accessible::Property::Label(label)]);
    b.set_action_name(Some(action));
    b
}

impl Editor {
    fn new(app: &gtk::Application) -> Rc<Self> {
        let config = Config::load().0;
        let theme = Theme::new();
        theme.apply_app_extra(&config.colors, &style(&config.colors));
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Text")
            .default_width(820)
            .default_height(640)
            .icon_name(APP_ID)
            .build();
        window.add_css_class("suave-app");
        window.add_css_class("suave-text");

        let header = gtk::HeaderBar::new();
        let title = gtk::Label::new(None);
        title.add_css_class("suave-title");
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let subtitle = gtk::Label::new(None);
        subtitle.add_css_class("suave-dim");
        subtitle.add_css_class("suave-small");
        subtitle.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
        titles.set_valign(gtk::Align::Center);
        titles.append(&title);
        titles.append(&subtitle);
        header.set_title_widget(Some(&titles));
        header.pack_start(&icon_button(
            "document-open-symbolic",
            "Open (Ctrl+O)",
            "win.open",
        ));
        header.pack_start(&icon_button(
            "document-new-symbolic",
            "New (Ctrl+N)",
            "win.new",
        ));
        let menu = gio::Menu::new();
        let a = gio::Menu::new();
        a.append(Some("Save As…"), Some("win.save-as"));
        a.append(Some("Find and Replace"), Some("win.find"));
        menu.append_section(None, &a);
        let b = gio::Menu::new();
        b.append(Some("Wrap Long Lines"), Some("win.wrap"));
        b.append(Some("Larger Text"), Some("win.larger"));
        b.append(Some("Smaller Text"), Some("win.smaller"));
        menu.append_section(None, &b);
        let menu_button = gtk::MenuButton::new();
        menu_button.set_icon_name("open-menu-symbolic");
        menu_button.set_tooltip_text(Some("Menu"));
        menu_button.add_css_class("suave-flat");
        menu_button.set_menu_model(Some(&menu));
        header.pack_end(&menu_button);
        header.pack_end(&icon_button(
            "document-save-symbolic",
            "Save (Ctrl+S)",
            "win.save",
        ));
        window.set_titlebar(Some(&header));

        let buffer = gtk::TextBuffer::new(None);
        let view = gtk::TextView::with_buffer(&buffer);
        view.set_monospace(true);
        view.set_top_margin(6);
        view.set_bottom_margin(6);
        view.set_left_margin(6);
        view.set_right_margin(12);
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_child(Some(&view));
        scroll.set_hexpand(true);
        scroll.set_vexpand(true);
        let gutter = Gutter::new(&view);
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.append(&gutter);
        body.append(&scroll);

        let find = gtk::Entry::new();
        find.set_placeholder_text(Some("Find"));
        find.set_hexpand(true);
        let replace = gtk::Entry::new();
        replace.set_placeholder_text(Some("Replace with"));
        replace.set_hexpand(true);
        let matches = gtk::Label::new(None);
        matches.add_css_class("suave-dim");
        matches.set_width_chars(10);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.add_css_class("suave-findbar");
        row.append(&find);
        row.append(&matches);
        row.append(&icon_button(
            "go-up-symbolic",
            "Previous match",
            "win.find-previous",
        ));
        row.append(&icon_button(
            "go-down-symbolic",
            "Next match",
            "win.find-next",
        ));
        row.append(&replace);
        for (label, action) in [("Replace", "win.replace"), ("All", "win.replace-all")] {
            let button = gtk::Button::with_label(label);
            button.add_css_class("suave-btn");
            button.set_action_name(Some(action));
            row.append(&button);
        }
        row.append(&icon_button(
            "window-close-symbolic",
            "Close",
            "win.close-find",
        ));
        let search_bar = row;
        search_bar.set_visible(false);

        let position = gtk::Label::new(None);
        position.add_css_class("suave-dim");
        position.add_css_class("suave-statusbar");
        position.set_hexpand(true);
        position.set_xalign(1.0);
        let mode_names: Vec<&str> = MODES.iter().map(|m| m.name()).collect();
        let mode_picker = gtk::DropDown::from_strings(&mode_names);
        mode_picker.add_css_class("suave-statusbar");
        mode_picker.set_tooltip_text(Some("Language mode"));
        mode_picker.update_property(&[gtk::accessible::Property::Label("Language mode")]);
        let status = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        status.set_margin_start(12);
        status.set_margin_end(12);
        status.append(&mode_picker);
        status.append(&position);

        let main = gtk::Box::new(gtk::Orientation::Vertical, 0);
        main.append(&search_bar);
        main.append(&body);
        main.append(&status);
        window.set_child(Some(&main));

        let font_css = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &font_css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }

        let this = Rc::new(Self {
            window,
            view,
            buffer,
            gutter,
            title,
            subtitle,
            position,
            mode_picker,
            mode: Cell::new(Mode::Plain),
            highlight_timer: RefCell::default(),
            search_bar,
            find,
            replace,
            matches,
            file: RefCell::default(),
            etag: RefCell::default(),
            font_css,
            font_size: Cell::new(11),
            _theme: theme,
        });
        this.connect(&scroll);
        this.connect_mode_picker();
        this.add_actions();
        this.set_font(11);
        this.update_title();
        this.update_position();
        this.view.grab_focus();
        this
    }

    fn connect(self: &Rc<Self>, scroll: &gtk::ScrolledWindow) {
        // The line numbers follow scrolling, typing and resizing.
        let redraw = |g: &Gutter| {
            g.queue_resize();
            g.queue_draw();
        };
        let g = self.gutter.clone();
        scroll
            .vadjustment()
            .connect_value_changed(move |_| g.queue_draw());
        let g = self.gutter.clone();
        scroll
            .vadjustment()
            .connect_changed(move |_| g.queue_draw());
        let g = self.gutter.clone();
        self.buffer.connect_changed(move |_| redraw(&g));
        let weak = Rc::downgrade(self);
        self.buffer.connect_changed(move |_| {
            if let Some(e) = weak.upgrade() {
                e.schedule_highlight();
            }
        });
        let weak = Rc::downgrade(self);
        self.buffer.connect_modified_changed(move |_| {
            if let Some(e) = weak.upgrade() {
                e.update_title();
            }
        });
        let weak = Rc::downgrade(self);
        self.buffer.connect_cursor_position_notify(move |_| {
            if let Some(e) = weak.upgrade() {
                e.update_position();
            }
        });
        let weak = Rc::downgrade(self);
        self.find.connect_changed(move |_| {
            if let Some(e) = weak.upgrade() {
                e.count_matches();
                // Jump to the first match from where the cursor is.
                let start = e
                    .buffer
                    .selection_bounds()
                    .map_or_else(|| e.cursor(), |(a, _)| a);
                e.select_match(start, true);
            }
        });
        let weak = Rc::downgrade(self);
        self.find.connect_activate(move |_| {
            if let Some(e) = weak.upgrade() {
                e.find_next(true);
            }
        });
        let weak = Rc::downgrade(self);
        self.replace.connect_activate(move |_| {
            if let Some(e) = weak.upgrade() {
                e.replace_one();
            }
        });
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            let Some(e) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if !e.buffer.is_modified() {
                return glib::Propagation::Proceed;
            }
            e.ask_before_closing();
            glib::Propagation::Stop
        });
    }

    fn connect_mode_picker(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.mode_picker.connect_selected_notify(move |picker| {
            if let Some(editor) = weak.upgrade() {
                let selected = picker.selected() as usize;
                if let Some(mode) = MODES.get(selected) {
                    editor.mode.set(*mode);
                    editor.schedule_highlight();
                }
            }
        });
    }

    fn set_mode(self: &Rc<Self>, mode: Mode) {
        self.mode.set(mode);
        let selected = MODES.iter().position(|m| *m == mode).unwrap_or(0);
        self.mode_picker.set_selected(selected as u32);
        self.schedule_highlight();
    }

    fn schedule_highlight(self: &Rc<Self>) {
        if let Some(timer) = self.highlight_timer.borrow_mut().take() {
            timer.remove();
        }
        if self.mode.get() == Mode::Plain {
            self.clear_highlights();
            return;
        }
        let weak = Rc::downgrade(self);
        let timer =
            glib::timeout_add_local_once(std::time::Duration::from_millis(140), move || {
                if let Some(editor) = weak.upgrade() {
                    editor.highlight();
                }
            });
        self.highlight_timer.replace(Some(timer));
    }

    fn clear_highlights(&self) {
        let start = self.buffer.start_iter();
        let end = self.buffer.end_iter();
        self.buffer.remove_all_tags(&start, &end);
    }

    fn highlight(&self) {
        self.highlight_timer.borrow_mut().take();
        let text = self
            .buffer
            .text(&self.buffer.start_iter(), &self.buffer.end_iter(), true);
        // Keep typing responsive in unusually large files; mode selection still works.
        if text.len() > 1_000_000 {
            self.clear_highlights();
            return;
        }
        self.clear_highlights();
        let colors = [
            ("keyword", "#c792ea"),
            ("string", "#c3e88d"),
            ("comment", "#7f8c98"),
            ("number", "#f78c6c"),
        ];
        let mut tags = Vec::new();
        for (name, color) in colors {
            let tag_name = format!("suave-syntax-{name}");
            let tag = self
                .buffer
                .tag_table()
                .lookup(&tag_name)
                .unwrap_or_else(|| {
                    let tag = gtk::TextTag::builder()
                        .name(&tag_name)
                        .foreground(color)
                        .build();
                    self.buffer.tag_table().add(&tag);
                    tag
                });
            tags.push(tag);
        }
        for (start, end, kind) in syntax_spans(&text, self.mode.get()) {
            let a = self.buffer.iter_at_offset(start as i32);
            let b = self.buffer.iter_at_offset(end as i32);
            self.buffer.apply_tag(&tags[kind], &a, &b);
        }
    }

    fn add_actions(self: &Rc<Self>) {
        type Action = fn(&Rc<Editor>);
        let actions: [(&str, Action); 13] = [
            ("open", |e| e.choose_open()),
            ("new", |e| {
                if let Some(app) = e.window.application() {
                    Editor::new(&app).keep();
                }
            }),
            ("save", |e| e.save(false, false)),
            ("save-as", |e| e.choose_save(false)),
            ("close", |e| e.window.close()),
            ("find", |e| e.show_find()),
            ("close-find", |e| e.hide_find()),
            ("find-next", |e| e.find_next(true)),
            ("find-previous", |e| e.find_next(false)),
            ("replace", |e| e.replace_one()),
            ("replace-all", |e| e.replace_all()),
            ("larger", |e| e.set_font(e.font_size.get() + 1)),
            ("smaller", |e| e.set_font(e.font_size.get() - 1)),
        ];
        for (name, run) in actions {
            let a = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            a.connect_activate(move |_, _| {
                if let Some(e) = weak.upgrade() {
                    run(&e);
                }
            });
            self.window.add_action(&a);
        }
        let wrap = gio::SimpleAction::new_stateful("wrap", None, &true.to_variant());
        let weak = Rc::downgrade(self);
        wrap.connect_activate(move |a, _| {
            if let Some(e) = weak.upgrade() {
                let on = !a.state().and_then(|s| s.get::<bool>()).unwrap_or(true);
                a.set_state(&on.to_variant());
                e.view.set_wrap_mode(if on {
                    gtk::WrapMode::WordChar
                } else {
                    gtk::WrapMode::None
                });
                e.gutter.queue_draw();
            }
        });
        self.window.add_action(&wrap);
    }

    fn set_font(&self, size: i32) {
        let size = size.clamp(7, 32);
        self.font_size.set(size);
        self.font_css.load_from_string(&format!(".suave-text textview, .suave-text .suave-gutter {{ font-family: monospace; font-size: {size}pt; }}"));
        self.gutter.queue_resize();
    }

    fn name(&self) -> String {
        self.file
            .borrow()
            .as_ref()
            .and_then(gio::File::basename)
            .map_or_else(|| "New file".into(), |n| n.to_string_lossy().into_owned())
    }

    fn update_title(&self) {
        let mark = if self.buffer.is_modified() {
            "• "
        } else {
            ""
        };
        let name = self.name();
        self.title.set_text(&format!("{mark}{name}"));
        self.window.set_title(Some(&format!("{mark}{name}")));
        let folder = self
            .file
            .borrow()
            .as_ref()
            .and_then(gio::File::parent)
            .map(|p| p.parse_name().to_string());
        self.subtitle.set_text(folder.as_deref().unwrap_or(""));
        self.subtitle.set_visible(folder.is_some());
    }

    fn cursor(&self) -> gtk::TextIter {
        self.buffer.iter_at_offset(self.buffer.cursor_position())
    }

    fn update_position(&self) {
        let at = self.cursor();
        self.position.set_text(&format!(
            "Line {}, column {}",
            at.line() + 1,
            at.line_offset() + 1
        ));
    }

    fn message(&self, title: &str, detail: &str) {
        let dialog = gtk::AlertDialog::builder()
            .message(title)
            .detail(detail)
            .modal(true)
            .build();
        dialog.show(Some(&self.window));
    }

    /// Reads `file` into this window. A path that doesn't exist yet becomes a new file.
    fn load(self: &Rc<Self>, file: gio::File) {
        match file.query_info(
            "standard::size",
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        ) {
            Ok(info) if info.size() > MAX_BYTES => {
                return self.message("This file is too big to edit here", "The limit is 20 MB.");
            }
            Ok(_) => {}
            Err(e) if e.matches(gio::IOErrorEnum::NotFound) => {
                self.file.replace(Some(file));
                return self.update_title();
            }
            Err(e) => return self.message("Couldn't open the file", e.message()),
        }
        let (bytes, etag) = match file.load_contents(gio::Cancellable::NONE) {
            Ok(r) => r,
            Err(e) => return self.message("Couldn't open the file", e.message()),
        };
        let text = match std::str::from_utf8(&bytes) {
            Ok(t) if !t.contains('\0') => t,
            _ => {
                return self.message(
                    "This isn't a text file",
                    "Only plain UTF-8 text can be edited.",
                );
            }
        };
        // Loading isn't something to undo.
        self.buffer.begin_irreversible_action();
        self.buffer.set_text(text);
        self.buffer.end_irreversible_action();
        self.buffer.place_cursor(&self.buffer.start_iter());
        self.buffer.set_modified(false);
        gtk::RecentManager::default().add_item(&file.uri());
        self.etag.replace(etag);
        self.file.replace(Some(file));
        let mode = self
            .file
            .borrow()
            .as_ref()
            .and_then(gio::File::basename)
            .map_or(Mode::Plain, |n| Mode::extension(&n.to_string_lossy()));
        self.set_mode(mode);
        self.update_title();
    }

    /// `close`: close the window once saved. `force`: overwrite changes made elsewhere.
    fn save(self: &Rc<Self>, close: bool, force: bool) {
        let Some(file) = self.file.borrow().clone() else {
            return self.choose_save(close);
        };
        let text = self
            .buffer
            .text(&self.buffer.start_iter(), &self.buffer.end_iter(), true);
        let etag = if force {
            None
        } else {
            self.etag.borrow().clone()
        };
        // Replaces the file in one step, keeping its permissions.
        match file.replace_contents(
            text.as_bytes(),
            etag.as_deref(),
            false,
            gio::FileCreateFlags::NONE,
            gio::Cancellable::NONE,
        ) {
            Ok(new_etag) => {
                self.etag.replace(new_etag);
                self.buffer.set_modified(false);
                gtk::RecentManager::default().add_item(&file.uri());
                self.update_title();
                if close {
                    self.window.close();
                }
            }
            Err(e) if e.matches(gio::IOErrorEnum::WrongEtag) => {
                let dialog = gtk::AlertDialog::builder()
                    .message("Another program changed this file")
                    .detail("Saving now replaces those changes with what's in this window.")
                    .buttons(["Cancel", "Replace"])
                    .cancel_button(0)
                    .modal(true)
                    .build();
                let this = self.clone();
                dialog.choose(Some(&self.window), gio::Cancellable::NONE, move |r| {
                    if r == Ok(1) {
                        this.save(close, true);
                    }
                });
            }
            Err(e) if e.matches(gio::IOErrorEnum::PermissionDenied) => {
                self.message(
                    "You don't have permission to save here",
                    "Use Save As to keep a copy somewhere else.",
                );
            }
            Err(e) => self.message("Couldn't save", e.message()),
        }
    }

    fn choose_save(self: &Rc<Self>, close: bool) {
        let dialog = gtk::FileDialog::builder()
            .title("Save As")
            .initial_name(self.name())
            .build();
        let this = self.clone();
        dialog.save(Some(&self.window), gio::Cancellable::NONE, move |r| {
            if let Ok(file) = r {
                this.file.replace(Some(file));
                // The dialog has already asked about replacing an existing file.
                this.save(close, true);
            }
        });
    }

    fn choose_open(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Open").build();
        let this = self.clone();
        dialog.open(Some(&self.window), gio::Cancellable::NONE, move |r| {
            let Ok(file) = r else { return };
            // Reuse an untouched empty window.
            if this.file.borrow().is_none() && this.buffer.char_count() == 0 {
                this.load(file);
            } else if let Some(app) = this.window.application() {
                Editor::new(&app).keep().load(file);
            }
        });
    }

    fn ask_before_closing(self: &Rc<Self>) {
        let dialog = gtk::AlertDialog::builder()
            .message(format!("Save changes to “{}”?", self.name()))
            .detail("Unsaved changes are lost otherwise.")
            .buttons(["Don't Save", "Cancel", "Save"])
            .cancel_button(1)
            .default_button(2)
            .modal(true)
            .build();
        let this = self.clone();
        dialog.choose(
            Some(&self.window),
            gio::Cancellable::NONE,
            move |r| match r {
                Ok(0) => {
                    this.buffer.set_modified(false);
                    this.window.close();
                }
                Ok(2) => this.save(true, false),
                _ => {}
            },
        );
    }

    fn show_find(&self) {
        // Start with what's selected.
        if let Some((a, b)) = self.buffer.selection_bounds()
            && a.line() == b.line()
        {
            self.find.set_text(&self.buffer.text(&a, &b, false));
        }
        self.search_bar.set_visible(true);
        self.find.grab_focus();
        self.find.select_region(0, -1);
        self.count_matches();
    }

    fn hide_find(&self) {
        self.search_bar.set_visible(false);
        self.view.grab_focus();
    }

    fn search(
        from: &gtk::TextIter,
        needle: &str,
        forward: bool,
    ) -> Option<(gtk::TextIter, gtk::TextIter)> {
        let flags = gtk::TextSearchFlags::CASE_INSENSITIVE | gtk::TextSearchFlags::TEXT_ONLY;
        if forward {
            from.forward_search(needle, flags, None)
        } else {
            from.backward_search(needle, flags, None)
        }
    }

    fn count_matches(&self) {
        let needle = self.find.text();
        if needle.is_empty() {
            return self.matches.set_text("");
        }
        let mut n = 0;
        let mut at = self.buffer.start_iter();
        while let Some((_, end)) = Self::search(&at, &needle, true) {
            n += 1;
            at = end;
        }
        self.matches.set_text(&match n {
            0 => "No matches".into(),
            1 => "1 match".into(),
            n => format!("{n} matches"),
        });
    }

    /// Selects the next match from `from`, going round at the end.
    fn select_match(&self, from: gtk::TextIter, forward: bool) {
        let needle = self.find.text();
        if needle.is_empty() {
            return;
        }
        let around = if forward {
            self.buffer.start_iter()
        } else {
            self.buffer.end_iter()
        };
        if let Some((a, b)) = Self::search(&from, &needle, forward)
            .or_else(|| Self::search(&around, &needle, forward))
        {
            self.buffer.select_range(&a, &b);
            self.view
                .scroll_to_mark(&self.buffer.get_insert(), 0.15, false, 0.0, 0.0);
        }
    }

    fn find_next(&self, forward: bool) {
        let from = match self.buffer.selection_bounds() {
            Some((a, b)) => {
                if forward {
                    b
                } else {
                    a
                }
            }
            None => self.cursor(),
        };
        self.select_match(from, forward);
    }

    fn replace_one(&self) {
        let needle = self.find.text().to_lowercase();
        // Only replace a selection that is a match; otherwise find one first.
        if let Some((mut a, mut b)) = self.buffer.selection_bounds()
            && self.buffer.text(&a, &b, false).to_lowercase() == needle
        {
            self.buffer.begin_user_action();
            self.buffer.delete(&mut a, &mut b);
            self.buffer.insert(&mut a, &self.replace.text());
            self.buffer.end_user_action();
        }
        self.find_next(true);
        self.count_matches();
    }

    fn replace_all(&self) {
        let needle = self.find.text();
        if needle.is_empty() {
            return;
        }
        let with = self.replace.text();
        // One undo takes all of it back.
        self.buffer.begin_user_action();
        let mut at = self.buffer.start_iter();
        while let Some((mut a, mut b)) = Self::search(&at, &needle, true) {
            self.buffer.delete(&mut a, &mut b);
            self.buffer.insert(&mut a, &with);
            at = a;
        }
        self.buffer.end_user_action();
        self.count_matches();
    }

    /// Shows the window and keeps the editor alive until it closes.
    fn keep(self: Rc<Self>) -> Rc<Self> {
        let holder = RefCell::new(Some(self.clone()));
        self.window.connect_destroy(move |_| {
            holder.take();
        });
        self.window.present();
        self
    }
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if matches!(args.get(1).map(String::as_str), Some("-h" | "--help")) {
        println!("Usage: suave-text [FILE...]");
        return glib::ExitCode::SUCCESS;
    }
    if matches!(args.get(1).map(String::as_str), Some("-V" | "--version")) {
        println!("suave-text {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    let renderer = Config::load().0.renderer.0;
    if renderer != "auto" {
        // SAFETY: no other threads exist yet.
        unsafe { std::env::set_var("GSK_RENDERER", &renderer) };
    }
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    app.connect_startup(|app| {
        for (action, keys) in [
            ("win.open", &["<Control>o"][..]),
            ("win.new", &["<Control>n"]),
            ("win.save", &["<Control>s"]),
            ("win.save-as", &["<Control><Shift>s"]),
            ("win.close", &["<Control>w"]),
            ("win.find", &["<Control>f", "<Control>h"]),
            ("win.close-find", &["Escape"]),
            ("win.find-next", &["<Control>g", "F3"]),
            ("win.find-previous", &["<Control><Shift>g", "<Shift>F3"]),
            ("win.larger", &["<Control>plus", "<Control>equal"]),
            ("win.smaller", &["<Control>minus"]),
        ] {
            app.set_accels_for_action(action, keys);
        }
    });
    app.connect_activate(|app| {
        Editor::new(app).keep();
    });
    app.connect_open(|app, files, _| {
        for file in files {
            Editor::new(app).keep().load(file.clone());
        }
    });
    app.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_modes() {
        assert_eq!(Mode::extension("main.rs"), Mode::Rust);
        assert_eq!(Mode::extension("site.tsx"), Mode::TypeScript);
        assert_eq!(Mode::extension("unknown.txt"), Mode::Plain);
        assert_eq!(Mode::extension("run.sh"), Mode::Shell);
    }

    #[test]
    fn highlights_tokens_and_comments() {
        let spans = syntax_spans("let answer = 42; // note\n", Mode::Rust);
        assert!(spans.contains(&(0, 3, 0))); // keyword
        assert!(spans.contains(&(13, 15, 3))); // number
        assert!(spans.contains(&(17, 24, 2))); // comment
        let spans = syntax_spans("print('hi') # note", Mode::Python);
        assert!(spans.iter().any(|(_, _, kind)| *kind == 1));
        assert!(spans.iter().any(|(_, _, kind)| *kind == 2));
    }
}
