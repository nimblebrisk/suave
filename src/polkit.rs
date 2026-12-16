// SPDX-License-Identifier: GPL-3.0-or-later
//! The polkit authentication agent: when a program needs an administrator password
//! (GParted, system settings, changing the time zone), Suave shows the password dialog.
//!
//! Suave never checks passwords itself. polkit's own helper does, with PAM, as root: over
//! its socket on polkit 126 and later, or as a setuid program on older versions. The dialog
//! only passes what you type to it. Nothing is stored, and it costs nothing while idle.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::mpsc;

use crate::layer::layer_window;

const AUTHORITY: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY_IFACE: &str = "org.freedesktop.PolicyKit1.Authority";
const AGENT_PATH: &str = "/io/github/nimblebrisk/Suave/PolkitAgent";
const SOCKET: &str = "/run/polkit/agent-helper.socket";
const HELPER: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";
const CANCELLED: &str = "org.freedesktop.PolicyKit1.Error.Cancelled";
const FAILED: &str = "org.freedesktop.PolicyKit1.Error.Failed";

const INTROSPECTION: &str = r#"<node>
  <interface name="org.freedesktop.PolicyKit1.AuthenticationAgent">
    <method name="BeginAuthentication">
      <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="a{ss}" direction="in"/><arg type="s" direction="in"/><arg type="a(sa{sv})" direction="in"/>
    </method>
    <method name="CancelAuthentication"><arg type="s" direction="in"/></method>
  </interface>
</node>"#;

/// One program asking for authorization.
struct Request {
    message: String,
    icon: String,
    cookie: String,
    user: String,
    invocation: gio::DBusMethodInvocation,
}

/// What the helper says.
#[derive(Debug, PartialEq)]
enum Line {
    Prompt { text: String, visible: bool },
    Info(String),
    Error(String),
    Done(bool),
}

/// A running conversation with the helper. Dropping it ends the helper.
struct Helper {
    answers: mpsc::Sender<String>,
    stop: Box<dyn Fn()>,
}

impl Drop for Helper {
    fn drop(&mut self) {
        (self.stop)();
    }
}

struct Dialog {
    window: gtk::Window,
    message: gtk::Label,
    user: gtk::Label,
    icon: gtk::Image,
    prompt: gtk::Label,
    entry: gtk::PasswordEntry,
    plain: gtk::Entry,
    input: gtk::Stack,
    status: gtk::Label,
    ok: gtk::Button,
}

struct State {
    queue: VecDeque<Request>,
    current: Option<Request>,
    helper: Option<Helper>,
    dialog: Option<Dialog>,
    /// Tells replies from an abandoned helper apart from the current one.
    serial: u64,
    /// Whether this helper has asked for anything (if not, retrying would loop).
    prompted: bool,
}

pub struct Agent {
    app: gtk::Application,
    state: RefCell<State>,
}

/// Starts the agent if polkit is there and no other agent is running.
pub fn start(app: &gtk::Application) {
    let app = app.clone();
    // After startup: polkit may need to be started first, which takes a moment.
    glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || register(app));
}

fn register(app: gtk::Application) {
    let Some(bus) = suave::dbus::system() else { return };
    let Some(session) = session_id(&bus) else {
        eprintln!("suave: no login session, so no password dialog for system changes");
        return;
    };
    let agent = Rc::new(Agent {
        app,
        state: RefCell::new(State { queue: VecDeque::new(), current: None, helper: None, dialog: None, serial: 0, prompted: false }),
    });
    let node = gio::DBusNodeInfo::for_xml(INTROSPECTION).expect("valid introspection XML");
    let iface = node.lookup_interface("org.freedesktop.PolicyKit1.AuthenticationAgent").expect("interface present");
    let this = agent.clone();
    let registered = bus
        .register_object(AGENT_PATH, &iface)
        .method_call(move |conn, sender, _, _, method, params, invocation| this.method(&conn, sender, method, &params, invocation))
        .build();
    if let Err(e) = registered {
        eprintln!("suave: couldn't offer the password dialog: {e}");
        return;
    }
    let details = HashMap::from([("session-id".to_string(), session.to_variant())]);
    let locale = std::env::var("LANG").unwrap_or_else(|_| "C".into());
    let args = (("unix-session", details), locale, AGENT_PATH).to_variant();
    suave::dbus::call_async(&bus, AUTHORITY, AUTHORITY_PATH, AUTHORITY_IFACE, "RegisterAuthenticationAgent", Some(&args), 30_000, |r| {
        if let Err(e) = r {
            // Most often: another desktop's agent is already registered, which is fine.
            eprintln!("suave: not the password dialog for this session: {}", suave::dbus::error_text(&e));
        }
    });
}

/// The login session this shell belongs to (a systemd user service has no XDG_SESSION_ID).
fn session_id(bus: &gio::DBusConnection) -> Option<String> {
    if let Ok(id) = std::env::var("XDG_SESSION_ID")
        && !id.is_empty()
    {
        return Some(id);
    }
    let display = suave::dbus::get(bus, "org.freedesktop.login1", "/org/freedesktop/login1/user/self", "org.freedesktop.login1.User", "Display")?;
    let id = display.child_value(0).get::<String>()?;
    (!id.is_empty()).then_some(id)
}

impl Agent {
    fn method(
        self: &Rc<Self>,
        conn: &gio::DBusConnection,
        sender: Option<&str>,
        method: &str,
        params: &glib::Variant,
        invocation: gio::DBusMethodInvocation,
    ) {
        // Only polkit itself may ask for passwords.
        let owner = suave::dbus::call(conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetNameOwner", Some(&(AUTHORITY,).to_variant()))
            .ok()
            .and_then(|v| v.child_value(0).get::<String>());
        if sender.is_none() || sender != owner.as_deref() {
            invocation.return_dbus_error(FAILED, "only polkit may call this");
            return;
        }
        match method {
            "BeginAuthentication" => {
                let text = |i| params.child_value(i).get::<String>().unwrap_or_default();
                let identities = params.child_value(5);
                let Some(user) = choose_user(&identities) else {
                    invocation.return_dbus_error(FAILED, "no user to authenticate as");
                    return;
                };
                let request = Request { message: text(1), icon: text(2), cookie: text(4), user, invocation };
                self.state.borrow_mut().queue.push_back(request);
                self.next();
            }
            "CancelAuthentication" => {
                let cookie = params.child_value(0).get::<String>().unwrap_or_default();
                let waiting = {
                    let mut state = self.state.borrow_mut();
                    let at = state.queue.iter().position(|r| r.cookie == cookie);
                    at.and_then(|i| state.queue.remove(i))
                };
                if let Some(r) = waiting {
                    r.invocation.return_dbus_error(CANCELLED, "cancelled");
                }
                if self.state.borrow().current.as_ref().is_some_and(|r| r.cookie == cookie) {
                    self.finish(Err("cancelled"));
                }
                invocation.return_value(None);
            }
            _ => invocation.return_dbus_error(FAILED, "unknown method"),
        }
    }

    /// Shows the next waiting request, if nothing is on screen.
    fn next(self: &Rc<Self>) {
        {
            let mut state = self.state.borrow_mut();
            if state.current.is_some() {
                return;
            }
            let Some(request) = state.queue.pop_front() else { return };
            state.current = Some(request);
        }
        let dialog = self.build_dialog();
        {
            let state = self.state.borrow();
            let Some(r) = &state.current else { return };
            dialog.message.set_text(&r.message);
            dialog.user.set_text(&format!("Password for {}", r.user));
            let display = gdk::Display::default();
            let themed = !r.icon.is_empty() && display.is_some_and(|d| gtk::IconTheme::for_display(&d).has_icon(&r.icon));
            dialog.icon.set_icon_name(Some(if themed { &r.icon } else { "dialog-password-symbolic" }));
        }
        dialog.window.present();
        self.state.borrow_mut().dialog = Some(dialog);
        self.converse();
    }

    /// Starts the helper for the current request (again, after a wrong password).
    fn converse(self: &Rc<Self>) {
        let (user, cookie, serial) = {
            let mut state = self.state.borrow_mut();
            state.helper = None;
            state.serial += 1;
            state.prompted = false;
            let Some(r) = &state.current else { return };
            (r.user.clone(), r.cookie.clone(), state.serial)
        };
        let (tx, rx) = async_channel::unbounded();
        let helper = match spawn_helper(&user, &cookie, tx) {
            Ok(h) => h,
            Err(e) => {
                self.status(&format!("Can't check passwords: {e}"), true);
                return;
            }
        };
        self.state.borrow_mut().helper = Some(helper);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(line) = rx.recv().await {
                let Some(this) = weak.upgrade() else { return };
                if this.state.borrow().serial != serial {
                    return;
                }
                this.line(line);
            }
        });
    }

    fn line(self: &Rc<Self>, line: Line) {
        match line {
            Line::Prompt { text, visible } => {
                self.state.borrow_mut().prompted = true;
                let state = self.state.borrow();
                let Some(d) = &state.dialog else { return };
                let text = text.trim().trim_end_matches(':');
                // PAM's plain "Password" adds nothing to "Password for NAME".
                d.prompt.set_text(if text.eq_ignore_ascii_case("password") { "" } else { text });
                d.prompt.set_visible(!d.prompt.text().is_empty());
                d.input.set_visible_child_name(if visible { "plain" } else { "password" });
                d.input.set_sensitive(true);
                d.ok.set_sensitive(true);
                if visible {
                    d.plain.grab_focus();
                } else {
                    d.entry.grab_focus();
                }
            }
            Line::Info(text) => self.status(&text, false),
            Line::Error(text) => self.status(&text, true),
            Line::Done(true) => self.finish(Ok(())),
            Line::Done(false) => {
                if self.state.borrow().prompted {
                    self.status("That didn't work. Try again.", true);
                    self.converse();
                } else {
                    self.status("The password check couldn't start.", true);
                }
            }
        }
    }

    fn status(&self, text: &str, error: bool) {
        let state = self.state.borrow();
        let Some(d) = &state.dialog else { return };
        d.status.set_text(text);
        if error {
            d.status.add_css_class("suave-auth-error");
        } else {
            d.status.remove_css_class("suave-auth-error");
        }
    }

    /// Sends what was typed to the helper.
    fn submit(&self) {
        let state = self.state.borrow();
        let (Some(d), Some(h)) = (&state.dialog, &state.helper) else { return };
        if !d.ok.is_sensitive() {
            return;
        }
        let answer = if d.input.visible_child_name().as_deref() == Some("plain") { d.plain.text() } else { d.entry.text() };
        let _ = h.answers.send(answer.to_string());
        d.entry.set_text("");
        d.plain.set_text("");
        d.input.set_sensitive(false);
        d.ok.set_sensitive(false);
        d.status.remove_css_class("suave-auth-error");
        d.status.set_text("Checking…");
    }

    /// Ends the current request and moves on.
    fn finish(self: &Rc<Self>, result: Result<(), &str>) {
        let (request, dialog, helper) = {
            let mut state = self.state.borrow_mut();
            state.serial += 1;
            (state.current.take(), state.dialog.take(), state.helper.take())
        };
        drop(helper);
        if let Some(d) = dialog {
            d.entry.set_text("");
            d.window.destroy();
        }
        if let Some(r) = request {
            match result {
                Ok(()) => r.invocation.return_value(None),
                Err(why) => r.invocation.return_dbus_error(CANCELLED, why),
            }
        }
        self.next();
    }

    fn build_dialog(self: &Rc<Self>) -> Dialog {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
        card.add_css_class("suave-auth");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_vexpand(true);
        card.set_width_request(380);

        let icon = gtk::Image::new();
        icon.set_pixel_size(40);
        icon.add_css_class("suave-auth-icon");
        icon.set_halign(gtk::Align::Center);
        card.append(&icon);
        let title = gtk::Label::new(Some("Authentication Required"));
        title.add_css_class("suave-auth-title");
        card.append(&title);
        let message = gtk::Label::new(None);
        message.set_wrap(true);
        message.set_justify(gtk::Justification::Center);
        message.set_max_width_chars(42);
        card.append(&message);
        let user = gtk::Label::new(None);
        user.add_css_class("suave-dim");
        user.set_margin_top(6);
        card.append(&user);
        let prompt = gtk::Label::new(None);
        prompt.set_wrap(true);
        prompt.set_visible(false);
        card.append(&prompt);

        let entry = gtk::PasswordEntry::new();
        entry.set_show_peek_icon(true);
        entry.update_property(&[gtk::accessible::Property::Label("Password")]);
        let plain = gtk::Entry::new();
        let input = gtk::Stack::new();
        input.add_named(&entry, Some("password"));
        input.add_named(&plain, Some("plain"));
        input.set_sensitive(false);
        card.append(&input);

        let status = gtk::Label::new(None);
        status.add_css_class("suave-auth-status");
        status.set_wrap(true);
        status.set_max_width_chars(42);
        status.set_justify(gtk::Justification::Center);
        card.append(&status);

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        buttons.set_homogeneous(true);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("suave-auth-button");
        let ok = gtk::Button::with_label("Allow");
        ok.add_css_class("suave-auth-button");
        ok.add_css_class("suave-auth-ok");
        ok.set_sensitive(false);
        buttons.append(&cancel);
        buttons.append(&ok);
        card.append(&buttons);

        let window = layer_window(&self.app, "suave-polkit", Layer::Overlay, KeyboardMode::Exclusive);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("suave-power-scrim");
        root.append(&card);
        window.set_child(Some(&root));

        let weak = Rc::downgrade(self);
        cancel.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.finish(Err("dismissed"));
            }
        });
        let weak = Rc::downgrade(self);
        ok.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.submit();
            }
        });
        let weak = Rc::downgrade(self);
        entry.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                this.submit();
            }
        });
        let weak = Rc::downgrade(self);
        plain.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                this.submit();
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| match (key, weak.upgrade()) {
            (gdk::Key::Escape, Some(this)) => {
                this.finish(Err("dismissed"));
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        window.add_controller(keys);

        Dialog { window, message, user, icon, prompt, entry, plain, input, status, ok }
    }
}

/// Which of the allowed users to ask for: yourself if you may, else root, else the first.
fn choose_user(identities: &glib::Variant) -> Option<String> {
    let mut uids = Vec::new();
    for identity in identities.iter() {
        let kind = identity.child_value(0).get::<String>().unwrap_or_default();
        let details = identity.child_value(1).get::<HashMap<String, glib::Variant>>().unwrap_or_default();
        if kind == "unix-user"
            && let Some(uid) = details.get("uid").and_then(|v| v.get::<u32>())
        {
            uids.push(uid);
        }
    }
    // SAFETY: getuid cannot fail.
    let me = unsafe { libc::getuid() };
    let uid = uids.iter().copied().find(|u| *u == me).or_else(|| uids.iter().copied().find(|u| *u == 0)).or_else(|| uids.first().copied())?;
    user_name(uid)
}

fn user_name(uid: u32) -> Option<String> {
    let mut buffer = vec![0u8; 4096];
    // SAFETY: passwd is plain data, filled in by getpwuid_r.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: the buffer outlives the call and its length is passed.
    let rc = unsafe { libc::getpwuid_r(uid, &mut entry, buffer.as_mut_ptr().cast(), buffer.len(), &mut found) };
    if rc != 0 || found.is_null() {
        return None;
    }
    // SAFETY: pw_name points into `buffer`, NUL-terminated.
    Some(unsafe { std::ffi::CStr::from_ptr(entry.pw_name) }.to_string_lossy().into_owned())
}

/// Starts polkit's helper for `user` and feeds its lines to `events`.
fn spawn_helper(user: &str, cookie: &str, events: async_channel::Sender<Line>) -> Result<Helper, String> {
    // Test builds can point at a stand-in; release builds only ever use polkit's own.
    let program = if cfg!(debug_assertions) { std::env::var("SUAVE_POLKIT_HELPER").ok() } else { None };
    if program.is_none() && std::path::Path::new(SOCKET).exists() {
        let stream = UnixStream::connect(SOCKET).map_err(|e| e.to_string())?;
        let reader = stream.try_clone().map_err(|e| e.to_string())?;
        let stopper = stream.try_clone().map_err(|e| e.to_string())?;
        let greeting = format!("{user}\n{cookie}\n");
        return Ok(Helper {
            answers: talk(reader, stream, greeting, events),
            stop: Box::new(move || {
                let _ = stopper.shutdown(std::net::Shutdown::Both);
            }),
        });
    }
    let program = program.unwrap_or_else(|| HELPER.into());
    let mut child = std::process::Command::new(&program)
        .arg(user)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return Err("no pipes".into()) };
    let answers = talk(stdout, stdin, format!("{cookie}\n"), events);
    // Reap it when it ends. The helper runs as root so we can't kill it, but closing its
    // input (dropping `answers`) makes it give up.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(Helper { answers, stop: Box::new(|| {}) })
}

/// Writes the greeting and answers on one thread and reads lines on another.
fn talk(
    reader: impl Read + Send + 'static,
    mut writer: impl Write + Send + 'static,
    greeting: String,
    events: async_channel::Sender<Line>,
) -> mpsc::Sender<String> {
    let (answers, incoming) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        if writer.write_all(greeting.as_bytes()).is_err() {
            return;
        }
        // Ends when the sender is dropped, which closes the helper's input.
        while let Ok(answer) = incoming.recv() {
            let mut bytes = answer.into_bytes();
            bytes.push(b'\n');
            let sent = writer.write_all(&bytes).and_then(|()| writer.flush());
            bytes.fill(0);
            if sent.is_err() {
                return;
            }
        }
    });
    std::thread::spawn(move || {
        let mut finished = false;
        for line in BufReader::new(reader).split(b'\n') {
            let Ok(line) = line else { break };
            let Some(line) = parse(&line) else { continue };
            finished = matches!(line, Line::Done(_));
            if events.send_blocking(line).is_err() || finished {
                break;
            }
        }
        if !finished {
            let _ = events.send_blocking(Line::Done(false));
        }
    });
    answers
}

/// One line from the helper: `KIND escaped-message`, or `SUCCESS` / `FAILURE`.
fn parse(line: &[u8]) -> Option<Line> {
    let line = unescape(line);
    if let Some(text) = line.strip_prefix("PAM_PROMPT_ECHO_OFF ") {
        Some(Line::Prompt { text: text.into(), visible: false })
    } else if let Some(text) = line.strip_prefix("PAM_PROMPT_ECHO_ON ") {
        Some(Line::Prompt { text: text.into(), visible: true })
    } else if let Some(text) = line.strip_prefix("PAM_ERROR_MSG ") {
        Some(Line::Error(text.into()))
    } else if let Some(text) = line.strip_prefix("PAM_TEXT_INFO ") {
        Some(Line::Info(text.into()))
    } else if line.starts_with("SUCCESS") {
        Some(Line::Done(true))
    } else if line.starts_with("FAILURE") {
        Some(Line::Done(false))
    } else {
        None
    }
}

/// Undoes C-style escaping (`g_strescape`): translated messages arrive as octal bytes.
fn unescape(input: &[u8]) -> String {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let c = input[i];
        i += 1;
        if c != b'\\' || i >= input.len() {
            out.push(c);
            continue;
        }
        let e = input[i];
        i += 1;
        match e {
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'b' => out.push(8),
            b'f' => out.push(12),
            b'v' => out.push(11),
            b'0'..=b'7' => {
                let mut value = u32::from(e - b'0');
                for _ in 0..2 {
                    match input.get(i) {
                        Some(d @ b'0'..=b'7') => {
                            value = value * 8 + u32::from(d - b'0');
                            i += 1;
                        }
                        _ => break,
                    }
                }
                out.push(value as u8);
            }
            other => out.push(other),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_helper_lines() {
        assert_eq!(parse(b"PAM_PROMPT_ECHO_OFF Password: "), Some(Line::Prompt { text: "Password: ".into(), visible: false }));
        assert_eq!(parse(b"PAM_TEXT_INFO Contrase\\303\\261a\\n\\\"x\\\""), Some(Line::Info("Contraseña\n\"x\"".into())));
        assert_eq!(parse(b"SUCCESS"), Some(Line::Done(true)));
        assert_eq!(parse(b"FAILURE"), Some(Line::Done(false)));
        assert_eq!(parse(b"something else"), None);
    }
}
