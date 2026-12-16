// SPDX-License-Identifier: GPL-3.0-or-later
//! A freedesktop notification daemon (org.freedesktop.Notifications) with popups and
//! a history shown in the control center.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::layer::layer_window;
use crate::shell::Shell;
use crate::util::{icon_button, image_from_icon_str};

const BUS_NAME: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";
const MAX_POPUPS: usize = 4;

const INTROSPECTION: &str = r#"
<node>
  <interface name="org.freedesktop.Notifications">
    <method name="GetCapabilities"><arg direction="out" type="as"/></method>
    <method name="Notify">
      <arg direction="in" type="s" name="app_name"/>
      <arg direction="in" type="u" name="replaces_id"/>
      <arg direction="in" type="s" name="app_icon"/>
      <arg direction="in" type="s" name="summary"/>
      <arg direction="in" type="s" name="body"/>
      <arg direction="in" type="as" name="actions"/>
      <arg direction="in" type="a{sv}" name="hints"/>
      <arg direction="in" type="i" name="expire_timeout"/>
      <arg direction="out" type="u" name="id"/>
    </method>
    <method name="CloseNotification"><arg direction="in" type="u" name="id"/></method>
    <method name="GetServerInformation">
      <arg direction="out" type="s" name="name"/>
      <arg direction="out" type="s" name="vendor"/>
      <arg direction="out" type="s" name="version"/>
      <arg direction="out" type="s" name="spec_version"/>
    </method>
    <signal name="NotificationClosed"><arg type="u" name="id"/><arg type="u" name="reason"/></signal>
    <signal name="ActionInvoked"><arg type="u" name="id"/><arg type="s" name="action_key"/></signal>
  </interface>
</node>"#;

/// Reasons from the spec, for the NotificationClosed signal.
#[derive(Clone, Copy)]
enum CloseReason {
    Dismissed = 2,
    ClosedByApp = 3,
}

pub struct Notification {
    pub id: u32,
    pub app_name: String,
    pub icon: String,
    pub summary: String,
    pub body: String,
    /// (key, label) pairs.
    pub actions: Vec<(String, String)>,
    pub critical: bool,
    pub resident: bool,
    pub time: glib::DateTime,
    /// A picture shown beside the text (Suave's own notifications, e.g. a screenshot).
    pub image: Option<gdk::Texture>,
}

/// Runs when an action of one of Suave's own notifications is chosen.
type LocalAction = Rc<dyn Fn(&str)>;

/// Notify's arguments: app name, replaces id, icon, summary, body, actions, hints, timeout.
type NotifyArgs = (String, u32, String, String, String, Vec<String>, HashMap<String, glib::Variant>, i32);

/// Extras for Suave's own notifications.
#[derive(Default)]
pub struct Post {
    pub summary: String,
    pub body: String,
    pub icon: String,
    pub critical: bool,
    /// (key, label) pairs; "default" runs when the notification is clicked.
    pub actions: Vec<(String, String)>,
    pub image: Option<gdk::Texture>,
    pub on_action: Option<LocalAction>,
    /// Replaces this earlier notification (0: a new one).
    pub replaces: u32,
}

pub struct Notifications {
    shell: Weak<Shell>,
    items: RefCell<Vec<Rc<Notification>>>, // newest first
    next_id: Cell<u32>,
    unread: Cell<usize>,
    connection: RefCell<Option<gio::DBusConnection>>,
    /// Set when we couldn't become the notification daemon.
    pub error: RefCell<Option<String>>,
    popup_window: gtk::Window,
    popup_box: gtk::Box,
    popups: RefCell<Vec<(u32, gtk::Widget, Option<glib::SourceId>)>>,
    local_actions: RefCell<HashMap<u32, LocalAction>>,
}

impl Notifications {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let popup_window = layer_window(&shell.app, "suave-notifications", Layer::Overlay, KeyboardMode::None);
        popup_window.set_anchor(Edge::Top, true);
        popup_window.set_anchor(Edge::Right, true);
        popup_window.set_margin(Edge::Top, 12);
        popup_window.set_margin(Edge::Right, 12);
        let popup_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        popup_box.set_width_request(360);
        popup_window.set_child(Some(&popup_box));

        let this = Rc::new(Self {
            shell: Rc::downgrade(shell),
            items: RefCell::default(),
            next_id: Cell::new(1),
            unread: Cell::new(0),
            connection: RefCell::default(),
            error: RefCell::default(),
            popup_window,
            popup_box,
            popups: RefCell::default(),
            local_actions: RefCell::default(),
        });
        this.own_bus_name();
        this
    }

    fn own_bus_name(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let weak2 = weak.clone();
        let weak3 = weak.clone();
        let id = gio::bus_own_name(
            gio::BusType::Session,
            BUS_NAME,
            gio::BusNameOwnerFlags::NONE,
            move |conn, _| {
                let Some(this) = weak.upgrade() else { return };
                this.register(&conn);
            },
            move |_, _| {
                if let Some(this) = weak2.upgrade() {
                    this.error.replace(None);
                    this.changed();
                }
            },
            move |_, _| {
                let Some(this) = weak3.upgrade() else { return };
                eprintln!("suave: another notification daemon owns {BUS_NAME}");
                this.error.replace(Some(
                    "Another notification daemon is running (mako, dunst, or another shell). \
                     Stop it and restart Suave to see notifications here."
                        .into(),
                ));
                this.changed();
            },
        );
        // Dropping the id doesn't release the name; we keep it for the life of the process.
        let _ = id;
    }

    fn register(self: &Rc<Self>, conn: &gio::DBusConnection) {
        let node = gio::DBusNodeInfo::for_xml(INTROSPECTION).expect("valid introspection XML");
        let iface = node.lookup_interface(BUS_NAME).expect("interface present");
        let weak = Rc::downgrade(self);
        let result = conn
            .register_object(OBJECT_PATH, &iface)
            .method_call(move |_, _, _, _, method, params, invocation| {
                let Some(this) = weak.upgrade() else { return };
                this.handle_call(method, &params, invocation);
            })
            .build();
        match result {
            Ok(_) => {}
            Err(e) => eprintln!("suave: failed to register notification object: {e}"),
        }
        self.connection.replace(Some(conn.clone()));
    }

    fn handle_call(self: &Rc<Self>, method: &str, params: &glib::Variant, inv: gio::DBusMethodInvocation) {
        match method {
            "GetCapabilities" => {
                let caps = vec!["body", "body-markup", "actions", "icon-static", "persistence"];
                inv.return_value(Some(&(caps,).to_variant()));
            }
            "GetServerInformation" => {
                inv.return_value(Some(&("Suave", "suave", env!("CARGO_PKG_VERSION"), "1.2").to_variant()));
            }
            "CloseNotification" => {
                if let Some((id,)) = params.get::<(u32,)>() {
                    self.remove(id, CloseReason::ClosedByApp);
                }
                inv.return_value(None);
            }
            "Notify" => {
                let Some(args) = params.get::<NotifyArgs>() else {
                    inv.return_error(gio::IOErrorEnum::InvalidArgument, "malformed Notify call");
                    return;
                };
                // niri's own "Screenshot captured" note: Suave shows a better one (with a
                // preview and where it was saved), so this one is skipped.
                let id = if args.0 == "niri" && args.3 == "Screenshot captured" { self.skipped_id() } else { self.notify(args) };
                inv.return_value(Some(&(id,).to_variant()));
            }
            _ => inv.return_error(gio::IOErrorEnum::NotSupported, "unknown method"),
        }
    }

    /// An id for a notification that isn't shown (the sender still needs one).
    fn skipped_id(&self) -> u32 {
        let id = self.next_id.get();
        self.next_id.set(id.wrapping_add(1).max(1));
        id
    }

    fn notify(self: &Rc<Self>, args: NotifyArgs) -> u32 {
        self.notify_with(args, None)
    }

    fn notify_with(
        self: &Rc<Self>,
        (app_name, replaces_id, app_icon, summary, body, actions, hints, expire_timeout): NotifyArgs,
        image: Option<gdk::Texture>,
    ) -> u32 {
        let replacing = replaces_id != 0 && self.items.borrow().iter().any(|n| n.id == replaces_id);
        let id = if replacing {
            replaces_id
        } else {
            let id = self.next_id.get();
            self.next_id.set(id.wrapping_add(1).max(1));
            id
        };

        let hint_str = |k: &str| hints.get(k).and_then(|v| v.get::<String>());
        let icon = [Some(app_icon), hint_str("image-path"), hint_str("desktop-entry").and_then(|d| {
            let app = crate::apps::app_info(&format!("{d}.desktop"))?;
            app.icon()?.to_string().map(|s| s.to_string())
        })]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
        let critical = hints.get("urgency").and_then(|v| v.get::<u8>()) == Some(2);
        let resident = hints.get("resident").and_then(|v| v.get::<bool>()).unwrap_or(false);

        let notification = Rc::new(Notification {
            id,
            app_name,
            icon,
            summary,
            body,
            actions: actions.as_chunks::<2>().0.iter().map(|[k, l]| (k.clone(), l.clone())).collect(),
            critical,
            resident,
            time: glib::DateTime::now_local().unwrap_or_else(|_| glib::DateTime::now_utc().unwrap()),
            image,
        });

        let (max_history, timeout_ms, dnd) = self.settings();
        {
            let mut items = self.items.borrow_mut();
            items.retain(|n| n.id != id);
            items.insert(0, notification.clone());
            items.truncate(max_history.max(1));
            // Forget actions of notifications that fell off the end of the history.
            self.local_actions.borrow_mut().retain(|k, _| *k == id || items.iter().any(|n| n.id == *k));
        }
        self.dismiss_popup(id);

        let cc_open = self.shell.upgrade().is_some_and(|s| s.control_center().is_visible());
        if !cc_open && !replacing {
            self.unread.set(self.unread.get() + 1);
        }
        let quiet = dnd || self.shell.upgrade().is_some_and(|s| s.config.borrow().notifications.quiet_when_busy && s.busy());
        if !quiet || critical {
            let timeout = match expire_timeout {
                _ if critical => None,
                0 => None,
                t if t > 0 => Some(t as u64),
                _ => Some(timeout_ms as u64),
            };
            self.show_popup(&notification, timeout);
        }
        self.changed();
        id
    }

    /// Shows a notification from Suave itself (e.g. "battery low"). A non-zero `id` (an
    /// earlier return value) replaces that notification in place.
    pub fn post_replacing(self: &Rc<Self>, id: u32, summary: &str, body: &str, icon: &str, critical: bool) -> u32 {
        self.post(Post { summary: summary.into(), body: body.into(), icon: icon.into(), critical, replaces: id, ..Default::default() })
    }

    /// Shows a notification from Suave itself, with an optional picture and actions.
    pub fn post(self: &Rc<Self>, p: Post) -> u32 {
        let mut hints = HashMap::new();
        if p.critical {
            hints.insert("urgency".to_string(), 2u8.to_variant());
        }
        let actions: Vec<String> = p.actions.into_iter().flat_map(|(k, l)| [k, l]).collect();
        let id = self.notify_with(("Suave".into(), p.replaces, p.icon, p.summary, p.body, actions, hints, -1), p.image);
        match p.on_action {
            Some(f) => self.local_actions.borrow_mut().insert(id, f),
            None => self.local_actions.borrow_mut().remove(&id),
        };
        id
    }

    fn settings(&self) -> (usize, u32, bool) {
        self.shell.upgrade().map_or((50, 5000, false), |s| {
            let c = &s.config.borrow().notifications;
            (c.max_history, c.timeout_ms, c.do_not_disturb)
        })
    }

    pub fn items(&self) -> Vec<Rc<Notification>> {
        self.items.borrow().clone()
    }

    pub fn mark_read(&self) {
        self.unread.set(0);
        self.changed();
    }

    /// Removes a notification entirely (popup and history) and tells the app.
    fn remove(&self, id: u32, reason: CloseReason) {
        let position = {
            let mut items = self.items.borrow_mut();
            let position = items.iter().position(|n| n.id == id);
            if let Some(i) = position {
                items.remove(i);
            }
            position
        };
        self.dismiss_popup(id);
        if let Some(i) = position {
            self.local_actions.borrow_mut().remove(&id);
            // The newest notifications come first, so the unread ones are the first few.
            let unread = self.unread.get();
            if i < unread {
                self.unread.set(unread - 1);
            }
            self.emit("NotificationClosed", &(id, reason as u32).to_variant());
            self.changed();
        }
    }

    pub fn dismiss(&self, id: u32) {
        self.remove(id, CloseReason::Dismissed);
    }

    pub fn clear_all(&self) {
        let ids: Vec<u32> = self.items.borrow().iter().map(|n| n.id).collect();
        for id in ids {
            self.remove(id, CloseReason::Dismissed);
        }
        self.unread.set(0);
        self.changed();
    }

    pub fn invoke_action(&self, n: &Notification, key: &str) {
        let local = self.local_actions.borrow().get(&n.id).cloned();
        match local {
            Some(f) => f(key),
            None => self.emit("ActionInvoked", &(n.id, key).to_variant()),
        }
        if n.resident {
            self.dismiss_popup(n.id);
        } else {
            self.remove(n.id, CloseReason::Dismissed);
        }
    }

    fn emit(&self, signal: &str, args: &glib::Variant) {
        if let Some(conn) = self.connection.borrow().as_ref()
            && let Err(e) = conn.emit_signal(None, OBJECT_PATH, BUS_NAME, signal, Some(args))
        {
            eprintln!("suave: failed to emit {signal}: {e}");
        }
    }

    /// Shows the unread count on the docks.
    pub fn sync_badge(&self) {
        if let Some(shell) = self.shell.upgrade() {
            shell.each_dock(|d| d.set_unread(self.unread.get()));
        }
    }

    /// Tells the dock and control center to update.
    fn changed(&self) {
        let Some(shell) = self.shell.upgrade() else { return };
        self.sync_badge();
        if let Some(cc) = shell.control_center_opt() {
            cc.refresh_notifications();
        }
    }

    // ----- popups -----

    fn show_popup(self: &Rc<Self>, n: &Rc<Notification>, timeout_ms: Option<u64>) {
        let card = build_card(self, n, true);
        card.add_css_class("suave-toast");
        self.popup_box.prepend(&card);

        let timer = timeout_ms.map(|ms| {
            let weak = Rc::downgrade(self);
            let id = n.id;
            glib::timeout_add_local_once(Duration::from_millis(ms), move || {
                if let Some(this) = weak.upgrade() {
                    // Clear the source id first: it has already fired.
                    if let Some(p) = this.popups.borrow_mut().iter_mut().find(|p| p.0 == id) {
                        p.2 = None;
                    }
                    this.dismiss_popup(id);
                }
            })
        });
        self.popups.borrow_mut().insert(0, (n.id, card.upcast(), timer));

        // Too many on screen: drop the oldest (they stay in the history).
        let overflow: Vec<u32> = self.popups.borrow().iter().skip(MAX_POPUPS).map(|p| p.0).collect();
        overflow.into_iter().for_each(|id| self.dismiss_popup(id));

        // The stack's set width (long text wraps instead of widening it).
        self.popup_window.set_default_size(1, 1);
        self.popup_window.present();
    }

    /// Hides a popup without removing the notification from the history.
    pub fn dismiss_popup(&self, id: u32) {
        let removed = {
            let mut popups = self.popups.borrow_mut();
            popups.iter().position(|p| p.0 == id).map(|i| popups.remove(i))
        };
        if let Some((_, widget, timer)) = removed {
            if let Some(timer) = timer {
                timer.remove();
            }
            self.popup_box.remove(&widget);
        }
        if self.popups.borrow().is_empty() {
            self.popup_window.set_visible(false);
        }
        // GTK windows grow to fit but never shrink back on their own: without this the
        // stack would keep the height of the popups that left, an invisible area that
        // swallows clicks.
        self.popup_window.set_default_size(1, 1);
    }

    pub fn hide_all_popups(&self) {
        let ids: Vec<u32> = self.popups.borrow().iter().map(|p| p.0).collect();
        ids.into_iter().for_each(|id| self.dismiss_popup(id));
    }
}

/// A notification card, used both for popups and in the control center.
pub fn build_card(this: &Rc<Notifications>, n: &Rc<Notification>, popup: bool) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    if n.critical {
        card.add_css_class("critical");
    }

    // Header: icon, app name, time, close button.
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let icon = image_from_icon_str(&n.icon, 18)
        .unwrap_or_else(|| {
            let i = gtk::Image::from_icon_name("dialog-information-symbolic");
            i.set_pixel_size(18);
            i
        });
    header.append(&icon);
    let app = gtk::Label::new(Some(if n.app_name.is_empty() { "Notification" } else { &n.app_name }));
    app.add_css_class("suave-dim");
    app.add_css_class("suave-small");
    app.set_hexpand(true);
    app.set_halign(gtk::Align::Start);
    app.set_ellipsize(gtk::pango::EllipsizeMode::End);
    header.append(&app);
    let time = gtk::Label::new(Some(&n.time.format("%H:%M").unwrap_or_default()));
    time.add_css_class("suave-dim");
    time.add_css_class("suave-small");
    header.append(&time);
    let close = icon_button("window-close-symbolic", &["suave-flat", "suave-round"]);
    close.set_valign(gtk::Align::Center);
    let id = n.id;
    close.connect_clicked(glib::clone!(
        #[weak]
        this,
        move |_| this.dismiss(id)
    ));
    header.append(&close);
    card.append(&header);

    // With a picture: text beside it.
    let text_parent = match &n.image {
        Some(texture) => {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let picture = gtk::Picture::for_paintable(texture);
            picture.set_content_fit(gtk::ContentFit::Cover);
            picture.set_size_request(72, 48);
            picture.set_valign(gtk::Align::Start);
            picture.set_overflow(gtk::Overflow::Hidden);
            picture.add_css_class("suave-notification-image");
            row.append(&picture);
            let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
            column.set_hexpand(true);
            row.append(&column);
            card.append(&row);
            column
        }
        None => card.clone(),
    };
    if !n.summary.is_empty() {
        let summary = gtk::Label::new(Some(&n.summary));
        summary.add_css_class("suave-heading");
        summary.set_halign(gtk::Align::Start);
        summary.set_xalign(0.0);
        summary.set_wrap(true);
        summary.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        text_parent.append(&summary);
    }
    if !n.body.is_empty() {
        let body = gtk::Label::new(None);
        // Bodies may contain simple markup; fall back to plain text if it doesn't parse.
        if gtk::pango::parse_markup(&n.body, '\0').is_ok() {
            body.set_markup(&n.body);
        } else {
            body.set_text(&n.body);
        }
        body.set_halign(gtk::Align::Start);
        body.set_xalign(0.0);
        body.set_wrap(true);
        body.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        if popup {
            body.set_lines(4);
            body.set_ellipsize(gtk::pango::EllipsizeMode::End);
        }
        text_parent.append(&body);
    }

    let buttons: Vec<_> = n.actions.iter().filter(|(k, _)| k != "default").collect();
    if !buttons.is_empty() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.set_homogeneous(true);
        for (key, label) in buttons {
            let b = gtk::Button::with_label(label);
            b.add_css_class("suave-btn");
            let (key, n) = (key.clone(), n.clone());
            b.connect_clicked(glib::clone!(
                #[weak]
                this,
                move |_| this.invoke_action(&n, &key)
            ));
            row.append(&b);
        }
        card.append(&row);
    }

    // Clicking the card runs the "default" action, if any.
    if n.actions.iter().any(|(k, _)| k == "default") {
        let click = gtk::GestureClick::new();
        let n = n.clone();
        click.connect_released(glib::clone!(
            #[weak]
            this,
            move |gesture, _, _, _| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                this.invoke_action(&n, "default");
            }
        ));
        card.add_controller(click);
    }
    card
}
