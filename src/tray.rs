// SPDX-License-Identifier: GPL-3.0-or-later
//! System tray: the StatusNotifierItem protocol (what Discord, Steam, Nextcloud, VPN clients
//! and most other apps use on Linux), shown as small icons in the dock.
//!
//! Suave runs the watcher (`org.kde.StatusNotifierWatcher`) that apps register with. If
//! another program already runs one, Suave registers with it as a host instead. App menus
//! come over com.canonical.dbusmenu and are shown in Suave's own popover style. Nothing is
//! polled: icons change when an app says so.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use crate::config::DockPosition;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_IFACES: [&str; 2] = ["org.kde.StatusNotifierItem", "org.freedesktop.StatusNotifierItem"];
const DBUSMENU: &str = "com.canonical.dbusmenu";
const WATCHER_XML: &str = r#"<node><interface name="org.kde.StatusNotifierWatcher">
<method name="RegisterStatusNotifierItem"><arg name="service" type="s" direction="in"/></method>
<method name="RegisterStatusNotifierHost"><arg name="service" type="s" direction="in"/></method>
<property name="RegisteredStatusNotifierItems" type="as" access="read"/>
<property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
<property name="ProtocolVersion" type="i" access="read"/>
<signal name="StatusNotifierItemRegistered"><arg type="s"/></signal>
<signal name="StatusNotifierItemUnregistered"><arg type="s"/></signal>
<signal name="StatusNotifierHostRegistered"/>
<signal name="StatusNotifierHostUnregistered"/>
</interface></node>"#;

#[derive(Default, Clone)]
struct Props {
    iface: String,
    title: String,
    status: String,
    icon_name: String,
    attention_icon_name: String,
    icon_theme_path: String,
    pixmap: Option<gdk::Texture>,
    attention_pixmap: Option<gdk::Texture>,
    tooltip: String,
    menu: Option<String>,
    item_is_menu: bool,
}

struct Item {
    /// "bus name" + "object path", as registered.
    id: String,
    bus: String,
    path: String,
    props: RefCell<Props>,
    _signals: RefCell<Option<gio::SignalSubscription>>,
    refetch_pending: Cell<bool>,
}

/// Where the dock shows the icons.
struct Container {
    tray_box: gtk::Box,
    position: DockPosition,
    icon_size: i32,
    /// Told whether any icons are showing, after every change.
    changed: Box<dyn Fn(bool)>,
}

pub struct Tray {
    conn: RefCell<Option<gio::DBusConnection>>,
    items: RefCell<Vec<Rc<Item>>>,
    /// One per dock.
    containers: RefCell<Vec<Container>>,
    /// We own the watcher name (rather than using someone else's watcher).
    is_watcher: Cell<bool>,
    _subscriptions: RefCell<Vec<gio::SignalSubscription>>,
    menu_open: Cell<bool>,
}

impl Tray {
    pub fn new() -> Rc<Self> {
        let tray = Rc::new(Self {
            conn: RefCell::default(),
            items: RefCell::default(),
            containers: RefCell::default(),
            is_watcher: Cell::new(false),
            _subscriptions: RefCell::default(),
            menu_open: Cell::new(false),
        });
        tray.start();
        tray
    }

    /// Whether an app's menu is open (the dock then stays on screen).
    pub fn menu_open(&self) -> bool {
        self.menu_open.get()
    }

    /// Forgets every dock's tray box; they are about to be rebuilt.
    pub fn detach_all(&self) {
        self.containers.borrow_mut().clear();
    }

    /// Shows the icons in `tray_box` too (each dock calls this when it's built).
    pub fn attach(self: &Rc<Self>, tray_box: &gtk::Box, position: DockPosition, icon_size: i32, changed: impl Fn(bool) + 'static) {
        self.containers.borrow_mut().push(Container { tray_box: tray_box.clone(), position, icon_size, changed: Box::new(changed) });
        self.render();
    }

    fn start(self: &Rc<Self>) {
        let (w1, w2, w3) = (Rc::downgrade(self), Rc::downgrade(self), Rc::downgrade(self));
        let id = gio::bus_own_name(
            gio::BusType::Session,
            WATCHER,
            gio::BusNameOwnerFlags::NONE,
            move |conn, _| {
                if let Some(t) = w1.upgrade() {
                    t.conn.replace(Some(conn.clone()));
                    t.register_watcher(&conn);
                    t.follow_name_owners(&conn);
                }
            },
            move |_, _| {
                if let Some(t) = w2.upgrade() {
                    t.is_watcher.set(true);
                }
            },
            move |conn, _| {
                // Someone else runs the watcher: be a host of theirs instead.
                if let (Some(t), Some(conn)) = (w3.upgrade(), conn)
                    && !t.is_watcher.get()
                {
                    t.use_other_watcher(&conn);
                }
            },
        );
        let _ = id; // kept for the life of the process
    }

    fn register_watcher(self: &Rc<Self>, conn: &gio::DBusConnection) {
        let node = gio::DBusNodeInfo::for_xml(WATCHER_XML).expect("valid XML");
        let iface = node.lookup_interface(WATCHER).expect("interface");
        let (w1, w2) = (Rc::downgrade(self), Rc::downgrade(self));
        let result = conn
            .register_object(WATCHER_PATH, &iface)
            .method_call(move |conn, sender, _, _, method, params, inv| {
                let Some(t) = w1.upgrade() else { return };
                match method {
                    "RegisterStatusNotifierItem" => {
                        let service = params.get::<(String,)>().map(|(s,)| s).unwrap_or_default();
                        // libappindicator passes only an object path; the sender is the bus name.
                        let (bus, path) = split_service(&service, sender.unwrap_or_default());
                        inv.return_value(None);
                        t.add_item(&conn, &bus, &path);
                    }
                    "RegisterStatusNotifierHost" => {
                        inv.return_value(None);
                        let _ = conn.emit_signal(None, WATCHER_PATH, WATCHER, "StatusNotifierHostRegistered", None);
                    }
                    _ => inv.return_error(gio::IOErrorEnum::NotSupported, "unknown method"),
                }
            })
            .property(move |_, _, _, _, name| match name {
                "RegisteredStatusNotifierItems" => {
                    let ids: Vec<String> = w2.upgrade().map(|t| t.items.borrow().iter().map(|i| i.id.clone()).collect()).unwrap_or_default();
                    ids.to_variant()
                }
                "IsStatusNotifierHostRegistered" => true.to_variant(),
                "ProtocolVersion" => 0i32.to_variant(),
                _ => glib::Variant::from_none(glib::VariantTy::VARIANT),
            })
            .build();
        if let Err(e) = result {
            eprintln!("suave: couldn't start the system tray: {e}");
        }
    }

    /// Removes an app's icons when it quits (or crashes) without unregistering.
    fn follow_name_owners(self: &Rc<Self>, conn: &gio::DBusConnection) {
        let weak = Rc::downgrade(self);
        let sub = conn.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            None,
            gio::DBusSignalFlags::NONE,
            move |s| {
                let (Some(t), Some((name, _old, new))) = (weak.upgrade(), s.parameters.get::<(String, String, String)>()) else { return };
                if new.is_empty() {
                    t.remove_where(|i| i.bus == name);
                }
            },
        );
        self._subscriptions.borrow_mut().push(sub);
    }

    fn use_other_watcher(self: &Rc<Self>, conn: &gio::DBusConnection) {
        self.conn.replace(Some(conn.clone()));
        let host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
        let _ = gio::bus_own_name_on_connection(conn, &host, gio::BusNameOwnerFlags::NONE, |_, _| {}, |_, _| {});
        let c = conn.clone();
        conn.call(Some(WATCHER), WATCHER_PATH, WATCHER, "RegisterStatusNotifierHost", Some(&(host,).to_variant()), None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, |_| ());
        let weak = Rc::downgrade(self);
        suave::dbus::get_all_async(conn, WATCHER, WATCHER_PATH, WATCHER, move |props| {
            let Some(t) = weak.upgrade() else { return };
            for id in props.get("RegisteredStatusNotifierItems").and_then(|v| v.get::<Vec<String>>()).unwrap_or_default() {
                let (bus, path) = split_service(&id, "");
                t.add_item(&c, &bus, &path);
            }
        });
        let weak = Rc::downgrade(self);
        let c = conn.clone();
        let sub = conn.subscribe_to_signal(Some(WATCHER), Some(WATCHER), None, Some(WATCHER_PATH), None, gio::DBusSignalFlags::NONE, move |s| {
            let (Some(t), Some((id,))) = (weak.upgrade(), s.parameters.get::<(String,)>()) else { return };
            let (bus, path) = split_service(&id, "");
            match s.signal_name {
                "StatusNotifierItemRegistered" => t.add_item(&c, &bus, &path),
                "StatusNotifierItemUnregistered" => t.remove_where(|i| i.bus == bus && i.path == path),
                _ => {}
            }
        });
        self._subscriptions.borrow_mut().push(sub);
        self.follow_name_owners(conn);
    }

    fn add_item(self: &Rc<Self>, conn: &gio::DBusConnection, bus: &str, path: &str) {
        if bus.is_empty() || !path.starts_with('/') {
            return;
        }
        let id = format!("{bus}{path}");
        if self.items.borrow().iter().any(|i| i.id == id) {
            return;
        }
        let item = Rc::new(Item {
            id: id.clone(),
            bus: bus.into(),
            path: path.into(),
            props: RefCell::default(),
            _signals: RefCell::default(),
            refetch_pending: Cell::new(false),
        });
        // NewIcon, NewStatus, NewTitle, NewToolTip, ...: read the properties again.
        let (weak, wi) = (Rc::downgrade(self), Rc::downgrade(&item));
        let sub = conn.subscribe_to_signal(Some(bus), None, None, Some(path), None, gio::DBusSignalFlags::NONE, move |s| {
            if s.signal_name.starts_with("New")
                && let (Some(t), Some(i)) = (weak.upgrade(), wi.upgrade())
            {
                t.refetch(&i);
            }
        });
        item._signals.replace(Some(sub));
        self.items.borrow_mut().push(item.clone());
        if self.is_watcher.get() {
            let _ = conn.emit_signal(None, WATCHER_PATH, WATCHER, "StatusNotifierItemRegistered", Some(&(id,).to_variant()));
        }
        self.fetch(&item, 0);
    }

    fn remove_where(self: &Rc<Self>, pred: impl Fn(&Item) -> bool) {
        let removed: Vec<String> = self.items.borrow().iter().filter(|i| pred(i)).map(|i| i.id.clone()).collect();
        if removed.is_empty() {
            return;
        }
        self.items.borrow_mut().retain(|i| !pred(i));
        if self.is_watcher.get()
            && let Some(conn) = self.conn.borrow().as_ref()
        {
            for id in removed {
                let _ = conn.emit_signal(None, WATCHER_PATH, WATCHER, "StatusNotifierItemUnregistered", Some(&(id,).to_variant()));
            }
        }
        self.render();
    }

    /// Apps often send several "New..." signals at once: read once for all of them.
    fn refetch(self: &Rc<Self>, item: &Rc<Item>) {
        if item.refetch_pending.replace(true) {
            return;
        }
        let (weak, wi) = (Rc::downgrade(self), Rc::downgrade(item));
        glib::timeout_add_local_once(Duration::from_millis(100), move || {
            if let (Some(t), Some(i)) = (weak.upgrade(), wi.upgrade()) {
                i.refetch_pending.set(false);
                let iface = i.props.borrow().iface.clone();
                let n = ITEM_IFACES.iter().position(|f| *f == iface).unwrap_or(0);
                t.fetch(&i, n);
            }
        });
    }

    /// Reads an item's properties, trying the KDE interface name first.
    fn fetch(self: &Rc<Self>, item: &Rc<Item>, iface_index: usize) {
        let Some(conn) = self.conn.borrow().clone() else { return };
        let Some(iface) = ITEM_IFACES.get(iface_index) else { return };
        let (weak, wi) = (Rc::downgrade(self), Rc::downgrade(item));
        let args = (*iface,).to_variant();
        conn.call(Some(&item.bus), &item.path, "org.freedesktop.DBus.Properties", "GetAll", Some(&args), None, gio::DBusCallFlags::NONE, 5000, gio::Cancellable::NONE, move |r| {
            let (Some(t), Some(i)) = (weak.upgrade(), wi.upgrade()) else { return };
            match r.ok().and_then(|v| v.child_value(0).get::<HashMap<String, glib::Variant>>()) {
                Some(p) if !p.is_empty() => {
                    i.props.replace(parse_props(iface, &p));
                    t.render();
                }
                _ if iface_index + 1 < ITEM_IFACES.len() => t.fetch(&i, iface_index + 1),
                _ => {}
            }
        });
    }

    fn render(self: &Rc<Self>) {
        if self.menu_open.get() {
            return; // redone when the menu closes
        }
        for c in self.containers.borrow().iter() {
            self.render_into(c);
        }
    }

    fn render_into(self: &Rc<Self>, c: &Container) {
        crate::util::clear_box(&c.tray_box);
        let size = c.icon_size * 11 / 20;
        let mut shown = 0;
        for item in self.items.borrow().iter() {
            let p = item.props.borrow();
            // Passive: the app says there's nothing to see right now.
            if p.iface.is_empty() || p.status == "Passive" {
                continue;
            }
            let image = icon_image(&p, size);
            let button = gtk::Button::new();
            button.add_css_class("suave-dock-item");
            button.add_css_class("suave-tray-item");
            button.set_valign(gtk::Align::Center);
            button.set_child(Some(&image));
            let tip = if p.tooltip.is_empty() { p.title.clone() } else { p.tooltip.clone() };
            if !tip.is_empty() {
                button.set_tooltip_text(Some(&tip));
            }
            let name = if p.title.is_empty() { tip.lines().next().unwrap_or_default().to_string() } else { p.title.clone() };
            button.update_property(&[gtk::accessible::Property::Label(&name)]);
            // Left click (and Enter/Space): the button's own signal.
            let (weak, wi) = (Rc::downgrade(self), Rc::downgrade(item));
            button.connect_clicked(move |b| {
                if let (Some(t), Some(i)) = (weak.upgrade(), wi.upgrade()) {
                    t.clicked(&i, b, 1);
                }
            });
            // Middle and right click.
            let click = gtk::GestureClick::new();
            click.set_button(0);
            let (weak, wi) = (Rc::downgrade(self), Rc::downgrade(item));
            let b = button.downgrade();
            click.connect_released(move |gesture, _, _, _| {
                let which = gesture.current_button();
                if which == 1 {
                    return;
                }
                let (Some(t), Some(i), Some(b)) = (weak.upgrade(), wi.upgrade(), b.upgrade()) else { return };
                t.clicked(&i, &b, which);
            });
            button.add_controller(click);
            let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::DISCRETE);
            let (weak, wi) = (Rc::downgrade(self), Rc::downgrade(item));
            scroll.connect_scroll(move |_, dx, dy| {
                if let (Some(t), Some(i)) = (weak.upgrade(), wi.upgrade()) {
                    let (delta, orientation) = if dy != 0.0 { (dy, "vertical") } else { (dx, "horizontal") };
                    t.call_item(&i, "Scroll", Some(&((delta * 120.0) as i32, orientation).to_variant()), |_| {});
                }
                glib::Propagation::Stop
            });
            button.add_controller(scroll);
            c.tray_box.append(&button);
            shown += 1;
        }
        (c.changed)(shown > 0);
    }

    fn call_item(&self, item: &Item, method: &str, args: Option<&glib::Variant>, done: impl FnOnce(bool) + 'static) {
        let Some(conn) = self.conn.borrow().clone() else { return };
        let iface = item.props.borrow().iface.clone();
        conn.call(Some(&item.bus), &item.path, &iface, method, args, None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, move |r| done(r.is_ok()));
    }

    fn clicked(self: &Rc<Self>, item: &Rc<Item>, button: &gtk::Button, which: u32) {
        let (menu, item_is_menu) = {
            let p = item.props.borrow();
            (p.menu.clone(), p.item_is_menu)
        };
        match which {
            1 if item_is_menu && menu.is_some() => self.show_menu(item, button),
            1 => {
                // Apps without an Activate method want their menu instead.
                let (weak, wi, b) = (Rc::downgrade(self), Rc::downgrade(item), button.downgrade());
                self.call_item(item, "Activate", Some(&(0i32, 0i32).to_variant()), move |ok| {
                    if !ok && let (Some(t), Some(i), Some(b)) = (weak.upgrade(), wi.upgrade(), b.upgrade()) {
                        t.show_menu(&i, &b);
                    }
                });
            }
            2 => self.call_item(item, "SecondaryActivate", Some(&(0i32, 0i32).to_variant()), |_| {}),
            _ if menu.is_some() => self.show_menu(item, button),
            _ => self.call_item(item, "ContextMenu", Some(&(0i32, 0i32).to_variant()), |_| {}),
        }
    }

    fn show_menu(self: &Rc<Self>, item: &Rc<Item>, button: &gtk::Button) {
        let Some(conn) = self.conn.borrow().clone() else { return };
        let Some(menu_path) = item.props.borrow().menu.clone() else { return };
        let bus = item.bus.clone();
        // Some apps fill their menu only when told it's about to open.
        conn.call(Some(&bus), &menu_path, DBUSMENU, "AboutToShow", Some(&(0i32,).to_variant()), None, gio::DBusCallFlags::NONE, 1000, gio::Cancellable::NONE, |_| ());
        let (weak, b) = (Rc::downgrade(self), button.downgrade());
        let args = (0i32, -1i32, Vec::<String>::new()).to_variant();
        let c = conn.clone();
        conn.call(Some(&bus.clone()), &menu_path.clone(), DBUSMENU, "GetLayout", Some(&args), None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, move |r| {
            let (Some(t), Some(b)) = (weak.upgrade(), b.upgrade()) else { return };
            let Some(root) = r.ok().and_then(|v| parse_menu(&v.child_value(1))) else { return };
            let menu = MenuTarget { conn: c, bus, path: menu_path };
            t.popup(&b, root, Rc::new(menu));
        });
    }

    fn popup(self: &Rc<Self>, button: &gtk::Button, root: MenuNode, target: Rc<MenuTarget>) {
        let position = self.containers.borrow().first().map_or(DockPosition::Bottom, |c| c.position);
        let popover = gtk::Popover::new();
        popover.add_css_class("suave-popover");
        popover.set_has_arrow(false);
        popover.set_position(match position {
            DockPosition::Bottom => gtk::PositionType::Top,
            DockPosition::Top => gtk::PositionType::Bottom,
            DockPosition::Left => gtk::PositionType::Right,
            DockPosition::Right => gtk::PositionType::Left,
        });
        let stack: Rc<RefCell<Vec<Rc<MenuNode>>>> = Rc::new(RefCell::new(vec![Rc::new(root)]));
        show_level(&popover, &stack, &target);
        popover.set_parent(button);
        self.menu_open.set(true);
        let weak = Rc::downgrade(self);
        popover.connect_closed(move |popover| {
            let popover = popover.clone();
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                popover.unparent();
                if let Some(t) = weak.upgrade() {
                    t.menu_open.set(false);
                    t.render();
                }
            });
        });
        popover.popup();
    }
}

/// "bus/path", "bus" or "/path" (from `sender`) → (bus, path).
fn split_service(service: &str, sender: &str) -> (String, String) {
    if service.starts_with('/') {
        (sender.to_string(), service.to_string())
    } else if let Some(i) = service.find('/') {
        (service[..i].to_string(), service[i..].to_string())
    } else {
        (service.to_string(), "/StatusNotifierItem".to_string())
    }
}

fn parse_props(iface: &str, p: &HashMap<String, glib::Variant>) -> Props {
    let s = |k: &str| p.get(k).and_then(|v| v.str().map(str::to_string)).unwrap_or_default();
    // ToolTip: (icon name, icon pixmaps, title, description).
    let tooltip = p
        .get("ToolTip")
        .filter(|v| v.n_children() >= 4)
        .map(|v| {
            let title = v.child_value(2).str().unwrap_or_default().to_string();
            let body = v.child_value(3).str().unwrap_or_default().to_string();
            if body.is_empty() { title } else if title.is_empty() { body } else { format!("{title}\n{body}") }
        })
        .unwrap_or_default();
    let menu = p.get("Menu").and_then(|v| v.str().map(str::to_string)).filter(|m| m != "/" && !m.is_empty());
    Props {
        iface: iface.to_string(),
        title: s("Title"),
        status: s("Status"),
        icon_name: s("IconName"),
        attention_icon_name: s("AttentionIconName"),
        icon_theme_path: s("IconThemePath"),
        pixmap: p.get("IconPixmap").and_then(pixmap_texture),
        attention_pixmap: p.get("AttentionIconPixmap").and_then(pixmap_texture),
        tooltip: strip_markup(&tooltip),
        menu,
        item_is_menu: p.get("ItemIsMenu").and_then(|v| v.get::<bool>()).unwrap_or(false),
    }
}

/// Tooltips may contain simple HTML-like markup.
fn strip_markup(text: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").trim().to_string()
}

/// IconPixmap: a(iiay), ARGB32 in network byte order. Picks the size closest to 32 px.
fn pixmap_texture(v: &glib::Variant) -> Option<gdk::Texture> {
    let list = v.get::<Vec<(i32, i32, Vec<u8>)>>()?;
    let (w, h, data) = list
        .into_iter()
        .filter(|(w, h, d)| *w > 0 && *h > 0 && d.len() >= (*w * *h * 4) as usize)
        .min_by_key(|(w, _, _)| (w - 32).abs())?;
    let mut rgba = Vec::with_capacity(data.len());
    let (pixels, _) = data.as_chunks::<4>();
    for px in pixels.iter().take((w * h) as usize) {
        rgba.extend_from_slice(&[px[1], px[2], px[3], px[0]]);
    }
    let bytes = glib::Bytes::from_owned(rgba);
    Some(gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::R8g8b8a8, &bytes, (w * 4) as usize).upcast())
}

fn icon_image(p: &Props, size: i32) -> gtk::Image {
    let attention = p.status == "NeedsAttention";
    let (name, pixmap) = if attention && (!p.attention_icon_name.is_empty() || p.attention_pixmap.is_some()) {
        (&p.attention_icon_name, &p.attention_pixmap)
    } else {
        (&p.icon_name, &p.pixmap)
    };
    let image = gtk::Image::new();
    image.set_pixel_size(size);
    let from_file = |path: &std::path::Path| path.is_file().then(|| gtk::Image::from_file(path));
    let found = if name.starts_with('/') {
        from_file(std::path::Path::new(name))
    } else if !name.is_empty() && !p.icon_theme_path.is_empty() {
        // Apps like Electron ones ship their icon files in IconThemePath.
        ["png", "svg"].iter().find_map(|ext| from_file(&std::path::Path::new(&p.icon_theme_path).join(format!("{name}.{ext}"))))
    } else {
        None
    };
    if let Some(img) = found {
        img.set_pixel_size(size);
        return img;
    }
    let theme = gdk::Display::default().map(|d| gtk::IconTheme::for_display(&d));
    if !name.is_empty() && theme.is_some_and(|t| t.has_icon(name)) {
        image.set_icon_name(Some(name));
    } else if let Some(t) = pixmap {
        image.set_paintable(Some(t));
    } else {
        image.set_icon_name(Some("application-x-executable-symbolic"));
    }
    image
}

// ----- dbusmenu -----

struct MenuTarget {
    conn: gio::DBusConnection,
    bus: String,
    path: String,
}

struct MenuNode {
    id: i32,
    label: String,
    separator: bool,
    enabled: bool,
    /// Some(checked) for check and radio items.
    toggle: Option<bool>,
    children: Vec<Rc<MenuNode>>,
}

/// (ia{sv}av): id, properties, children (each a variant holding the same).
fn parse_menu(v: &glib::Variant) -> Option<MenuNode> {
    if v.n_children() < 3 {
        return None;
    }
    let id = v.child_value(0).get::<i32>()?;
    let props = v.child_value(1).get::<HashMap<String, glib::Variant>>().unwrap_or_default();
    let children_v = v.child_value(2);
    let mut children = Vec::new();
    for i in 0..children_v.n_children() {
        let mut inner = children_v.child_value(i);
        while let Some(unwrapped) = inner.as_variant() {
            inner = unwrapped;
        }
        if let Some(node) = parse_menu(&inner) {
            let visible = node_visible(&inner);
            if visible {
                children.push(Rc::new(node));
            }
        }
    }
    let s = |k: &str| props.get(k).and_then(|v| v.str().map(str::to_string)).unwrap_or_default();
    let toggle_type = s("toggle-type");
    Some(MenuNode {
        id,
        label: mnemonic_free(&s("label")),
        separator: s("type") == "separator",
        enabled: props.get("enabled").and_then(|v| v.get::<bool>()).unwrap_or(true),
        toggle: (toggle_type == "checkmark" || toggle_type == "radio")
            .then(|| props.get("toggle-state").and_then(|v| v.get::<i32>()).unwrap_or(0) == 1),
        children,
    })
}

fn node_visible(v: &glib::Variant) -> bool {
    v.child_value(1)
        .get::<HashMap<String, glib::Variant>>()
        .and_then(|p| p.get("visible").and_then(|v| v.get::<bool>()))
        .unwrap_or(true)
}

/// "_Open" → "Open"; "__" stays one underscore.
fn mnemonic_free(label: &str) -> String {
    let mut out = String::new();
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if chars.peek() == Some(&'_') {
                out.push('_');
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Fills the popover with the menu level on top of `stack` (submenus open in place).
fn show_level(popover: &gtk::Popover, stack: &Rc<RefCell<Vec<Rc<MenuNode>>>>, target: &Rc<MenuTarget>) {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let node = stack.borrow().last().cloned();
    let Some(node) = node else { return };
    if stack.borrow().len() > 1 {
        let back = menu_button("Back", Some("go-previous-symbolic"), None, false);
        let (p, s, t) = (popover.downgrade(), stack.clone(), target.clone());
        back.connect_clicked(move |_| {
            if let Some(p) = p.upgrade() {
                s.borrow_mut().pop();
                show_level(&p, &s, &t);
            }
        });
        list.append(&back);
        let title = gtk::Label::new(Some(&node.label));
        title.add_css_class("suave-heading");
        title.set_halign(gtk::Align::Start);
        title.set_margin_start(12);
        title.set_margin_bottom(2);
        list.append(&title);
    }
    for child in &node.children {
        if child.separator {
            list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            continue;
        }
        let submenu = !child.children.is_empty();
        let button = menu_button(&child.label, None, child.toggle, submenu);
        button.set_sensitive(child.enabled);
        let (p, s, t, c) = (popover.downgrade(), stack.clone(), target.clone(), child.clone());
        button.connect_clicked(move |_| {
            let Some(p) = p.upgrade() else { return };
            if !c.children.is_empty() {
                t.conn.call(Some(&t.bus), &t.path, DBUSMENU, "AboutToShow", Some(&(c.id,).to_variant()), None, gio::DBusCallFlags::NONE, 1000, gio::Cancellable::NONE, |_| ());
                s.borrow_mut().push(c.clone());
                show_level(&p, &s, &t);
                return;
            }
            p.popdown();
            let time = (glib::monotonic_time() / 1000) as u32;
            let args = (c.id, "clicked", glib::Variant::from_variant(&0i32.to_variant()), time).to_variant();
            t.conn.call(Some(&t.bus), &t.path, DBUSMENU, "Event", Some(&args), None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, |_| ());
        });
        list.append(&button);
    }
    if node.children.is_empty() {
        let empty = gtk::Label::new(Some("No options"));
        empty.add_css_class("suave-dim");
        empty.set_margin_top(6);
        empty.set_margin_bottom(6);
        list.append(&empty);
    }
    popover.set_child(Some(&list));
}

fn menu_button(label: &str, icon: Option<&str>, toggle: Option<bool>, submenu: bool) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    if let Some(icon) = icon {
        row.append(&gtk::Image::from_icon_name(icon));
    }
    if let Some(on) = toggle {
        let check = gtk::Image::from_icon_name("object-select-symbolic");
        check.set_opacity(if on { 1.0 } else { 0.0 });
        row.append(&check);
    }
    let text = gtk::Label::new(Some(label));
    text.set_halign(gtk::Align::Start);
    text.set_hexpand(true);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_max_width_chars(36);
    row.append(&text);
    if submenu {
        row.append(&gtk::Image::from_icon_name("go-next-symbolic"));
    }
    let button = gtk::Button::new();
    button.add_css_class("suave-flat");
    button.set_child(Some(&row));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services() {
        assert_eq!(split_service(":1.5", ""), (":1.5".into(), "/StatusNotifierItem".into()));
        assert_eq!(split_service("/org/ayatana/NotificationItem/x", ":1.9"), (":1.9".into(), "/org/ayatana/NotificationItem/x".into()));
        assert_eq!(split_service(":1.5/a/b", ""), (":1.5".into(), "/a/b".into()));
    }

    #[test]
    fn labels() {
        assert_eq!(mnemonic_free("_Open"), "Open");
        assert_eq!(mnemonic_free("snake__case"), "snake_case");
        assert_eq!(strip_markup("<b>Hi</b> &amp; bye"), "Hi & bye");
    }

    #[test]
    fn pixmaps() {
        // One red 1×1 pixel, ARGB: alpha 255, red 255.
        let v = vec![(1i32, 1i32, vec![255u8, 255, 0, 0])].to_variant();
        assert!(pixmap_texture(&v).is_some());
        let bad = vec![(2i32, 2i32, vec![0u8; 3])].to_variant();
        assert!(pixmap_texture(&bad).is_none());
    }
}
