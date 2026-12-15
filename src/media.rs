// SPDX-License-Identifier: GPL-3.0-or-later
//! Media controls for any music or video player (Spotify, Firefox, mpv, VLC...), through
//! the MPRIS standard on the session bus.
//!
//! Players are followed through D-Bus signals only. The playback position has no signal,
//! so it's read once and then counted forward locally, and only while a progress bar is
//! on screen. Album art is decoded straight to display size.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::util::Throttle;

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const NAMESPACE: &str = "org.mpris.MediaPlayer2";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// Album art is decoded to this many pixels (enough for 2× screens).
const ART_PIXELS: i32 = 128;
/// Bigger cover pictures aren't shown.
const MAX_ART_BYTES: usize = 16 << 20;

/// What a player is playing, and what it allows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    /// The player's bus name, e.g. "org.mpris.MediaPlayer2.spotify".
    pub bus: String,
    /// The player's name for people, e.g. "Spotify".
    pub identity: String,
    pub desktop_entry: String,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub art_url: String,
    pub track_id: Option<String>,
    /// Microseconds; 0 if unknown (e.g. live streams).
    pub length: i64,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_play_pause: bool,
    pub can_seek: bool,
}

impl Track {
    fn visible(&self) -> bool {
        self.playing || !self.title.is_empty()
    }

    pub fn app_name(&self) -> String {
        if !self.identity.is_empty() {
            return self.identity.clone();
        }
        let short = self.bus.strip_prefix(PREFIX).unwrap_or(&self.bus);
        let short = short.split('.').next().unwrap_or(short);
        let mut chars = short.chars();
        chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
    }

    /// The player app's icon, if it has a desktop file.
    pub fn app_icon(&self) -> Option<gio::Icon> {
        if self.desktop_entry.is_empty() {
            return None;
        }
        gio_unix::DesktopAppInfo::new(&format!("{}.desktop", self.desktop_entry)).and_then(|a| a.icon())
    }
}

struct Player {
    owner: String,
    track: RefCell<Track>,
    /// Position in µs, when it was read (monotonic µs) and the playback rate.
    position: Cell<(i64, i64, f64)>,
    /// When it last started playing or appeared; the most recent one is shown.
    last_active: Cell<u64>,
    _signals: RefCell<Vec<gio::SignalSubscription>>,
}

impl Player {
    fn position_now(&self) -> i64 {
        let (pos, at, rate) = self.position.get();
        let track = self.track.borrow();
        let now = if track.playing { pos + ((glib::monotonic_time() - at) as f64 * rate) as i64 } else { pos };
        if track.length > 0 { now.clamp(0, track.length) } else { now.max(0) }
    }
}

/// What the widgets show.
#[derive(Clone, Default)]
pub struct State {
    pub track: Option<Track>,
    /// How many players have something to show, and which one this is (from 0).
    pub players: usize,
    pub index: usize,
    pub art: Option<gdk::Texture>,
}

type Listener = Box<dyn Fn(&State) -> bool>;

pub struct Media {
    conn: Option<gio::DBusConnection>,
    players: RefCell<Vec<Rc<Player>>>,
    /// Bus name the user switched to; cleared when another player starts playing.
    chosen: RefCell<Option<String>>,
    listeners: RefCell<Vec<Listener>>,
    /// Art URL and its picture (or None while loading / if it can't be loaded).
    art: RefCell<(String, Option<gdk::Texture>)>,
    serial: Cell<u64>,
    _subscription: RefCell<Option<gio::SignalSubscription>>,
}

impl Media {
    pub fn new() -> Rc<Self> {
        let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();
        let media = Rc::new(Self {
            conn,
            players: RefCell::default(),
            chosen: RefCell::default(),
            listeners: RefCell::default(),
            art: RefCell::default(),
            serial: Cell::new(0),
            _subscription: RefCell::default(),
        });
        media.start();
        media
    }

    fn start(self: &Rc<Self>) {
        let Some(conn) = self.conn.clone() else { return };
        // Players appearing and quitting.
        let weak = Rc::downgrade(self);
        let sub = conn.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(NAMESPACE),
            gio::DBusSignalFlags::MATCH_ARG0_NAMESPACE,
            move |s| {
                let (Some(m), Some((name, _old, new))) = (weak.upgrade(), s.parameters.get::<(String, String, String)>()) else { return };
                m.remove(&name);
                if !new.is_empty() {
                    m.add(&name, &new);
                }
            },
        );
        self._subscription.replace(Some(sub));
        // Players already running.
        let weak = Rc::downgrade(self);
        conn.call(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListNames", None, None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, move |r| {
            let (Some(m), Ok(v)) = (weak.upgrade(), r) else { return };
            for name in v.child_value(0).get::<Vec<String>>().unwrap_or_default() {
                if name.starts_with(PREFIX) {
                    m.lookup_owner(&name);
                }
            }
        });
    }

    fn lookup_owner(self: &Rc<Self>, name: &str) {
        let Some(conn) = &self.conn else { return };
        let weak = Rc::downgrade(self);
        let name = name.to_string();
        let args = (name.as_str(),).to_variant();
        conn.call(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetNameOwner", Some(&args), None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, move |r| {
            if let (Some(m), Some(owner)) = (weak.upgrade(), r.ok().and_then(|v| v.child_value(0).get::<String>())) {
                m.add(&name, &owner);
            }
        });
    }

    fn add(self: &Rc<Self>, name: &str, owner: &str) {
        // playerctld only mirrors other players.
        if name == "org.mpris.MediaPlayer2.playerctld" || self.players.borrow().iter().any(|p| p.track.borrow().bus == name) {
            return;
        }
        let Some(conn) = self.conn.clone() else { return };
        let player = Rc::new(Player {
            owner: owner.to_string(),
            track: RefCell::new(Track { bus: name.to_string(), ..Default::default() }),
            position: Cell::new((0, glib::monotonic_time(), 1.0)),
            last_active: Cell::new(self.next_serial()),
            _signals: RefCell::default(),
        });
        let (weak, wp) = (Rc::downgrade(self), Rc::downgrade(&player));
        let changed = conn.subscribe_to_signal(Some(owner), Some(PROPERTIES), Some("PropertiesChanged"), Some(PATH), None, gio::DBusSignalFlags::NONE, move |s| {
            let (Some(m), Some(p)) = (weak.upgrade(), wp.upgrade()) else { return };
            let Some((iface, props, invalidated)) = s.parameters.get::<(String, HashMap<String, glib::Variant>, Vec<String>)>() else { return };
            if iface == PLAYER {
                m.apply(&p, &props);
                if !invalidated.is_empty() {
                    m.fetch(&p);
                }
            }
        });
        let (weak, wp) = (Rc::downgrade(self), Rc::downgrade(&player));
        let seeked = conn.subscribe_to_signal(Some(owner), Some(PLAYER), Some("Seeked"), Some(PATH), None, gio::DBusSignalFlags::NONE, move |s| {
            let (Some(m), Some(p)) = (weak.upgrade(), wp.upgrade()) else { return };
            if let Some((pos,)) = s.parameters.get::<(i64,)>() {
                let (_, _, rate) = p.position.get();
                p.position.set((pos, glib::monotonic_time(), rate));
                m.notify();
            }
        });
        player._signals.replace(vec![changed, seeked]);
        self.players.borrow_mut().push(player.clone());
        self.fetch(&player);
        // The player's name and desktop file (on the root interface).
        let (weak, wp) = (Rc::downgrade(self), Rc::downgrade(&player));
        let args = (NAMESPACE,).to_variant();
        conn.call(Some(owner), PATH, PROPERTIES, "GetAll", Some(&args), None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, move |r| {
            let (Some(m), Some(p)) = (weak.upgrade(), wp.upgrade()) else { return };
            let Some(props) = r.ok().and_then(|v| v.child_value(0).get::<HashMap<String, glib::Variant>>()) else { return };
            {
                let mut t = p.track.borrow_mut();
                t.identity = string(props.get("Identity")).unwrap_or_default();
                t.desktop_entry = string(props.get("DesktopEntry")).unwrap_or_default();
            }
            m.notify();
        });
    }

    fn remove(self: &Rc<Self>, name: &str) {
        let before = self.players.borrow().len();
        self.players.borrow_mut().retain(|p| p.track.borrow().bus != name);
        if self.players.borrow().len() != before {
            self.notify();
        }
    }

    fn fetch(self: &Rc<Self>, player: &Rc<Player>) {
        let Some(conn) = &self.conn else { return };
        let (weak, wp) = (Rc::downgrade(self), Rc::downgrade(player));
        let args = (PLAYER,).to_variant();
        conn.call(Some(&player.owner), PATH, PROPERTIES, "GetAll", Some(&args), None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, move |r| {
            let (Some(m), Some(p)) = (weak.upgrade(), wp.upgrade()) else { return };
            if let Some(props) = r.ok().and_then(|v| v.child_value(0).get::<HashMap<String, glib::Variant>>()) {
                if let Some(pos) = props.get("Position").and_then(int) {
                    let rate = props.get("Rate").and_then(|v| v.get::<f64>()).unwrap_or(1.0);
                    p.position.set((pos, glib::monotonic_time(), rate));
                }
                m.apply(&p, &props);
            }
        });
    }

    /// Merges changed properties into a player's track.
    fn apply(self: &Rc<Self>, player: &Rc<Player>, props: &HashMap<String, glib::Variant>) {
        let started = {
            let mut t = player.track.borrow_mut();
            let was_playing = t.playing;
            if let Some(status) = string(props.get("PlaybackStatus")) {
                t.playing = status == "Playing";
            }
            if let Some(meta) = props.get("Metadata").and_then(|v| v.get::<HashMap<String, glib::Variant>>()) {
                apply_metadata(&mut t, &meta);
            }
            let flag = |k: &str, old: bool| props.get(k).and_then(|v| v.get::<bool>()).unwrap_or(old);
            t.can_next = flag("CanGoNext", t.can_next);
            t.can_previous = flag("CanGoPrevious", t.can_previous);
            t.can_play_pause = flag("CanPause", t.can_play_pause) || flag("CanPlay", t.can_play_pause);
            t.can_seek = flag("CanSeek", t.can_seek);
            if let Some(rate) = props.get("Rate").and_then(|v| v.get::<f64>()) {
                let (pos, at, _) = player.position.get();
                player.position.set((pos, at, rate));
            }
            t.playing && !was_playing
        };
        if started {
            player.last_active.set(self.next_serial());
            // Something else started playing: show it, even if the user had picked another.
            self.chosen.replace(None);
        }
        if props.contains_key("PlaybackStatus") || props.contains_key("Metadata") {
            // The position isn't signalled; read it again when playback changes.
            self.refresh_position_of(player);
        }
        self.notify();
    }

    fn next_serial(&self) -> u64 {
        self.serial.set(self.serial.get() + 1);
        self.serial.get()
    }

    /// Players with something to show, the most recently active first.
    fn visible(&self) -> Vec<Rc<Player>> {
        let mut list: Vec<Rc<Player>> = self.players.borrow().iter().filter(|p| p.track.borrow().visible()).cloned().collect();
        list.sort_by_key(|p| std::cmp::Reverse((p.track.borrow().playing, p.last_active.get())));
        list
    }

    fn current(&self) -> Option<Rc<Player>> {
        let list = self.visible();
        let chosen = self.chosen.borrow().clone();
        chosen.and_then(|c| list.iter().find(|p| p.track.borrow().bus == c).cloned()).or_else(|| list.first().cloned())
    }

    pub fn state(&self) -> State {
        let list = self.visible();
        let current = self.current();
        let index = current.as_ref().and_then(|c| list.iter().position(|p| Rc::ptr_eq(p, c))).unwrap_or(0);
        let track = current.map(|p| p.track.borrow().clone());
        let art = self.art.borrow();
        let art = track.as_ref().filter(|t| !t.art_url.is_empty() && t.art_url == art.0).and_then(|_| art.1.clone());
        State { track, players: list.len(), index, art }
    }

    /// Calls `f` with every change until it returns false.
    pub fn connect_changed(&self, f: impl Fn(&State) -> bool + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    fn notify(self: &Rc<Self>) {
        self.load_art();
        let state = self.state();
        let mut listeners = self.listeners.take();
        listeners.retain(|f| f(&state));
        let added = self.listeners.replace(Vec::new());
        listeners.extend(added);
        self.listeners.replace(listeners);
    }

    /// Loads the current track's album art if it changed.
    fn load_art(self: &Rc<Self>) {
        let url = self.current().map(|p| p.track.borrow().art_url.clone()).unwrap_or_default();
        if url.is_empty() || self.art.borrow().0 == url {
            return;
        }
        self.art.replace((url.clone(), None));
        // file:// always works; http(s) only where GVfs is installed, otherwise no picture.
        let file = gio::File::for_uri(&url);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let texture = async {
                let (data, _) = file.load_contents_future().await.ok()?;
                if data.len() > MAX_ART_BYTES {
                    return None;
                }
                let data = glib::Bytes::from_owned(data);
                // Decoded and shrunk away from the screen-drawing thread.
                gio::spawn_blocking(move || suave::util::small_texture(&data, ART_PIXELS, ART_PIXELS)).await.ok()?
            }
            .await;
            let Some(m) = weak.upgrade() else { return };
            if m.art.borrow().0 != url {
                return; // the track changed meanwhile
            }
            m.art.replace((url, texture));
            m.notify();
        });
    }

    /// Microseconds into the current track, and its length (0 if unknown).
    pub fn position(&self) -> Option<(i64, i64)> {
        self.current().map(|p| (p.position_now(), p.track.borrow().length))
    }

    /// Reads the current player's position again (players don't signal it).
    pub fn refresh_position(self: &Rc<Self>) {
        if let Some(p) = self.current() {
            self.refresh_position_of(&p);
        }
    }

    fn refresh_position_of(self: &Rc<Self>, player: &Rc<Player>) {
        let Some(conn) = &self.conn else { return };
        let wp = Rc::downgrade(player);
        let args = (PLAYER, "Position").to_variant();
        conn.call(Some(&player.owner), PATH, PROPERTIES, "Get", Some(&args), None, gio::DBusCallFlags::NONE, 2000, gio::Cancellable::NONE, move |r| {
            let (Some(p), Some(pos)) = (wp.upgrade(), r.ok().and_then(|v| int(&v.child_value(0).as_variant()?))) else { return };
            let (_, _, rate) = p.position.get();
            p.position.set((pos, glib::monotonic_time(), rate));
        });
    }

    fn call(&self, method: &str, args: Option<glib::Variant>) {
        let (Some(conn), Some(p)) = (&self.conn, self.current()) else { return };
        let method_name = method.to_string();
        conn.call(Some(&p.owner), PATH, PLAYER, method, args.as_ref(), None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, move |r| {
            if let Err(e) = r {
                eprintln!("suave: media {method_name} failed: {e}");
            }
        });
    }

    pub fn play_pause(&self) {
        self.call("PlayPause", None);
    }

    pub fn next(&self) {
        self.call("Next", None);
    }

    pub fn previous(&self) {
        self.call("Previous", None);
    }

    pub fn stop(&self) {
        self.call("Stop", None);
    }

    /// Jumps to `position` µs into the current track.
    pub fn seek(self: &Rc<Self>, position: i64) {
        let Some(p) = self.current() else { return };
        let Some(track_id) = p.track.borrow().track_id.clone() else { return };
        let Ok(path) = glib::variant::ObjectPath::try_from(track_id) else { return };
        let (_, _, rate) = p.position.get();
        p.position.set((position, glib::monotonic_time(), rate));
        self.call("SetPosition", Some((path, position).to_variant()));
    }

    /// Shows the next (`step` 1) or previous (-1) player.
    pub fn switch_player(self: &Rc<Self>, step: i32) {
        let list = self.visible();
        if list.len() < 2 {
            return;
        }
        let index = self.state().index as i32;
        let next = &list[(index + step).rem_euclid(list.len() as i32) as usize];
        self.chosen.replace(Some(next.track.borrow().bus.clone()));
        self.refresh_position_of(next);
        self.notify();
    }
}

fn string(v: Option<&glib::Variant>) -> Option<String> {
    let v = v?;
    v.str().map(str::to_string).or_else(|| v.as_variant().and_then(|inner| inner.str().map(str::to_string)))
}

/// Players send lengths and positions as any integer type.
fn int(v: &glib::Variant) -> Option<i64> {
    v.get::<i64>()
        .or_else(|| v.get::<u64>().map(|n| n as i64))
        .or_else(|| v.get::<i32>().map(i64::from))
        .or_else(|| v.get::<u32>().map(i64::from))
        .or_else(|| v.get::<f64>().map(|n| n as i64))
}

fn apply_metadata(t: &mut Track, meta: &HashMap<String, glib::Variant>) {
    t.title = string(meta.get("xesam:title")).unwrap_or_default();
    t.artist = meta
        .get("xesam:artist")
        .and_then(|v| v.get::<Vec<String>>().map(|a| a.join(", ")).or_else(|| v.str().map(str::to_string)))
        .unwrap_or_default();
    t.art_url = string(meta.get("mpris:artUrl")).unwrap_or_default();
    t.track_id = string(meta.get("mpris:trackid"));
    t.length = meta.get("mpris:length").and_then(int).unwrap_or(0);
    // Video sites put the whole title in xesam:title and nothing else; files may have no title.
    if t.title.is_empty()
        && let Some(url) = string(meta.get("xesam:url"))
    {
        t.title = url.rsplit('/').next().map(|f| glib::uri_unescape_string(f, None::<&str>).map(|s| s.to_string()).unwrap_or_else(|| f.to_string())).unwrap_or_default();
    }
}

/// "1:05" or "1:02:05".
pub fn time_text(micros: i64) -> String {
    let s = micros.max(0) / 1_000_000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

// ----- widgets -----

fn control_button(icon: &str, label: &str, classes: &[&str]) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    for c in classes {
        button.add_css_class(c);
    }
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
}

/// Media controls for the control center (`compact` false) or the lock screen.
pub struct MediaCard {
    pub root: gtk::Box,
    media: Weak<Media>,
    title: gtk::Label,
    artist: gtk::Label,
    art: gtk::Image,
    app: Option<(gtk::Button, gtk::Image, gtk::Label, gtk::Image)>,
    play: gtk::Button,
    prev: gtk::Button,
    next: gtk::Button,
    progress: Option<(gtk::Box, gtk::Scale, gtk::Label, gtk::Label)>,
    ticker: RefCell<Option<glib::SourceId>>,
    /// Until when the user's dragging wins over the ticking position (monotonic µs).
    seeking_until: Cell<i64>,
    updating: Cell<bool>,
}

impl MediaCard {
    pub fn new(media: &Rc<Media>, compact: bool) -> Rc<Self> {
        let art_size = if compact { 40 } else { 56 };
        let art = gtk::Image::new();
        art.set_pixel_size(art_size);
        art.set_size_request(art_size, art_size);
        art.add_css_class("suave-media-art");
        art.set_overflow(gtk::Overflow::Hidden);
        art.set_valign(gtk::Align::Center);

        let title = gtk::Label::new(None);
        title.add_css_class("suave-media-title");
        let artist = gtk::Label::new(None);
        artist.add_css_class("suave-media-artist");
        for l in [&title, &artist] {
            l.set_xalign(0.0);
            l.set_ellipsize(gtk::pango::EllipsizeMode::End);
            l.set_max_width_chars(if compact { 26 } else { 18 });
        }
        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text.set_valign(gtk::Align::Center);
        text.set_hexpand(true);
        text.append(&title);
        text.append(&artist);

        // The player's name; a button that switches players when there are several.
        let app = (!compact).then(|| {
            let icon = gtk::Image::new();
            icon.set_pixel_size(14);
            let label = gtk::Label::new(None);
            label.add_css_class("suave-small");
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_max_width_chars(16);
            let more = gtk::Image::from_icon_name("pan-end-symbolic");
            more.set_pixel_size(12);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 5);
            row.append(&icon);
            row.append(&label);
            row.append(&more);
            let button = gtk::Button::new();
            button.add_css_class("suave-media-app");
            button.set_child(Some(&row));
            button.set_halign(gtk::Align::Start);
            text.prepend(&button);
            (button, icon, label, more)
        });

        let prev = control_button("media-skip-backward-symbolic", "Previous", &["suave-media-btn"]);
        let play = control_button("media-playback-start-symbolic", "Play", &["suave-media-btn", "suave-media-play"]);
        let next = control_button("media-skip-forward-symbolic", "Next", &["suave-media-btn"]);
        if compact {
            // On the lock screen, clicking these mustn't take the focus from the password.
            for b in [&prev, &play, &next] {
                b.set_focus_on_click(false);
            }
        }
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        controls.set_valign(gtk::Align::Center);
        controls.append(&prev);
        controls.append(&play);
        controls.append(&next);

        let main = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        main.append(&art);
        main.append(&text);
        main.append(&controls);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.add_css_class(if compact { "suave-lock-media" } else { "suave-media" });
        if !compact {
            root.add_css_class("suave-card");
        }
        root.append(&main);

        let progress = (!compact).then(|| {
            let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.001);
            scale.set_draw_value(false);
            scale.set_hexpand(true);
            scale.add_css_class("suave-media-progress");
            scale.update_property(&[gtk::accessible::Property::Label("Position")]);
            let pos = gtk::Label::new(None);
            let len = gtk::Label::new(None);
            for l in [&pos, &len] {
                l.add_css_class("suave-dim");
                l.add_css_class("suave-small");
                l.add_css_class("suave-tabular");
            }
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.append(&pos);
            row.append(&scale);
            row.append(&len);
            root.append(&row);
            (row, scale, pos, len)
        });

        let card = Rc::new(Self {
            root,
            media: Rc::downgrade(media),
            title,
            artist,
            art,
            app,
            play,
            prev,
            next,
            progress,
            ticker: RefCell::default(),
            seeking_until: Cell::new(0),
            updating: Cell::new(false),
        });
        card.connect();
        let weak = Rc::downgrade(&card);
        media.connect_changed(move |state| match weak.upgrade() {
            Some(card) => {
                card.show(state);
                true
            }
            None => false,
        });
        card.show(&media.state());
        card
    }

    fn connect(self: &Rc<Self>) {
        let media = self.media.clone();
        self.play.connect_clicked(move |_| {
            if let Some(m) = media.upgrade() {
                m.play_pause();
            }
        });
        let media = self.media.clone();
        self.prev.connect_clicked(move |_| {
            if let Some(m) = media.upgrade() {
                m.previous();
            }
        });
        let media = self.media.clone();
        self.next.connect_clicked(move |_| {
            if let Some(m) = media.upgrade() {
                m.next();
            }
        });
        if let Some((button, ..)) = &self.app {
            let media = self.media.clone();
            button.connect_clicked(move |_| {
                if let Some(m) = media.upgrade() {
                    m.switch_player(1);
                }
            });
        }
        if let Some((_, scale, pos, _)) = &self.progress {
            let media = self.media.clone();
            let seek = Throttle::new(150, move |fraction: f64| {
                if let Some(m) = media.upgrade()
                    && let Some((_, len)) = m.position()
                {
                    m.seek((fraction * len as f64) as i64);
                }
            });
            let (weak, pos) = (Rc::downgrade(self), pos.clone());
            scale.connect_change_value(move |_, _, value| {
                let Some(card) = weak.upgrade() else { return glib::Propagation::Proceed };
                if card.updating.get() {
                    return glib::Propagation::Proceed;
                }
                let value = value.clamp(0.0, 1.0);
                card.seeking_until.set(glib::monotonic_time() + 1_500_000);
                if let Some((_, len)) = card.media.upgrade().and_then(|m| m.position()) {
                    pos.set_text(&time_text((value * len as f64) as i64));
                }
                seek.push(value);
                glib::Propagation::Proceed
            });
        }
    }

    fn show(&self, state: &State) {
        let Some(track) = &state.track else {
            self.root.set_visible(false);
            return;
        };
        self.root.set_visible(true);
        let title = if track.title.is_empty() { track.app_name() } else { track.title.clone() };
        self.title.set_text(&title);
        self.artist.set_text(&track.artist);
        self.artist.set_visible(!track.artist.is_empty());
        self.root.set_tooltip_text(Some(&if track.artist.is_empty() { title } else { format!("{title}\n{}", track.artist) }));
        match &state.art {
            Some(texture) => {
                self.art.set_paintable(Some(texture));
                self.art.remove_css_class("suave-media-noart");
            }
            None => {
                match track.app_icon() {
                    Some(icon) => self.art.set_from_gicon(&icon),
                    None => self.art.set_icon_name(Some("audio-x-generic-symbolic")),
                }
                self.art.add_css_class("suave-media-noart");
            }
        }
        if let Some((button, icon, label, more)) = &self.app {
            label.set_text(&track.app_name());
            match track.app_icon() {
                Some(i) => icon.set_from_gicon(&i),
                None => icon.set_icon_name(Some("multimedia-player-symbolic")),
            }
            let several = state.players > 1;
            more.set_visible(several);
            button.set_sensitive(several);
            button.set_tooltip_text(several.then(|| format!("Player {} of {} — click for the next one", state.index + 1, state.players)).as_deref());
        }
        let (icon, label) = if track.playing { ("media-playback-pause-symbolic", "Pause") } else { ("media-playback-start-symbolic", "Play") };
        self.play.set_icon_name(icon);
        self.play.set_tooltip_text(Some(label));
        self.play.update_property(&[gtk::accessible::Property::Label(label)]);
        self.play.set_sensitive(track.can_play_pause);
        self.prev.set_sensitive(track.can_previous);
        self.next.set_sensitive(track.can_next);
        if let Some((row, scale, ..)) = &self.progress {
            row.set_visible(track.length > 0);
            scale.set_sensitive(track.can_seek && track.track_id.is_some());
        }
        self.tick();
    }

    /// Updates the progress bar from the counted-forward position.
    fn tick(&self) {
        let Some((_, scale, pos, len)) = &self.progress else { return };
        if glib::monotonic_time() < self.seeking_until.get() {
            return;
        }
        let Some((position, length)) = self.media.upgrade().and_then(|m| m.position()) else { return };
        if length <= 0 {
            return;
        }
        self.updating.set(true);
        scale.set_value(position as f64 / length as f64);
        self.updating.set(false);
        pos.set_text(&time_text(position));
        len.set_text(&time_text(length));
    }

    /// Moves the progress bar once a second while it's on screen.
    pub fn set_ticking(self: &Rc<Self>, on: bool) {
        if let Some(id) = self.ticker.take() {
            id.remove();
        }
        if !on || self.progress.is_none() {
            return;
        }
        if let Some(m) = self.media.upgrade() {
            m.refresh_position();
        }
        self.tick();
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local(Duration::from_secs(1), move || match weak.upgrade() {
            Some(card) => {
                card.tick();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        self.ticker.replace(Some(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata() {
        let mut t = Track::default();
        let meta: HashMap<String, glib::Variant> = HashMap::from([
            ("xesam:title".to_string(), "Song".to_variant()),
            ("xesam:artist".to_string(), vec!["A".to_string(), "B".to_string()].to_variant()),
            ("mpris:length".to_string(), 215_000_000u64.to_variant()),
            ("mpris:trackid".to_string(), glib::variant::ObjectPath::try_from("/track/1").unwrap().to_variant()),
        ]);
        apply_metadata(&mut t, &meta);
        assert_eq!(t.title, "Song");
        assert_eq!(t.artist, "A, B");
        assert_eq!(t.length, 215_000_000);
        assert_eq!(t.track_id.as_deref(), Some("/track/1"));
        // No title: the file name.
        let meta = HashMap::from([("xesam:url".to_string(), "file:///music/My%20Song.mp3".to_variant())]);
        apply_metadata(&mut t, &meta);
        assert_eq!(t.title, "My Song.mp3");
        assert_eq!(t.artist, "");
    }

    #[test]
    fn names_and_times() {
        let t = Track { bus: "org.mpris.MediaPlayer2.spotify".into(), ..Default::default() };
        assert_eq!(t.app_name(), "Spotify");
        let t = Track { bus: "org.mpris.MediaPlayer2.firefox.instance_1_42".into(), ..Default::default() };
        assert_eq!(t.app_name(), "Firefox");
        assert_eq!(time_text(65_000_000), "1:05");
        assert_eq!(time_text(3_725_000_000), "1:02:05");
    }
}
