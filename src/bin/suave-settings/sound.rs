// SPDX-License-Identifier: GPL-3.0-or-later
//! Sound: which speakers / headphones and microphone to use, and their volumes.
//!
//! Everything goes through `wpctl` (PipeWire). While the page is on screen it re-reads the
//! devices every few seconds, so plugging in headphones shows up without reopening it.

use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use suave::audio::{self, Device, Volume};
use suave::util::Throttle;

use suave::config::{Config, RecordingSound};

use crate::widgets::{self, Group};
use crate::{App, Page};

const REFRESH_SECONDS: u32 = 3;

/// One side: the output (speakers) or the input (microphone).
struct Side {
    output: bool,
    group: Group,
    devices: gtk::DropDown,
    names: gtk::StringList,
    ids: RefCell<Vec<u32>>,
    scale: gtk::Scale,
    level: gtk::Label,
    mute: gtk::Switch,
    none: gtk::Label,
}

struct SoundPage {
    output: Side,
    input: Side,
    /// Set while showing values read from the system, so they aren't written back.
    updating: Cell<bool>,
    /// Until when a slider being moved keeps its own value (monotonic µs).
    touched_until: Cell<i64>,
    timer: RefCell<Option<glib::SourceId>>,
}

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let page = widgets::page(Page::Sound.title());
    if !suave::have_program("wpctl") {
        widgets::missing_program(&page, "wpctl", "wireplumber", "Sound settings");
        return page.upcast();
    }
    let weak = Rc::downgrade(app);
    let cfg = Config::load().0;
    let options = [RecordingSound::None, RecordingSound::System, RecordingSound::Microphone];
    let other = gtk::Box::new(gtk::Orientation::Vertical, 8);
    Group::new(&other, "Screen Recording", None).dropdown(
        "Sound in recordings",
        None,
        &["None", "What the computer plays", "Microphone"],
        widgets::index_of(&options, &cfg.recording_sound, 0),
        move |i| {
            if let Some(app) = weak.upgrade() {
                app.save(|c| c.recording_sound = options[i]);
            }
        },
    );
    let weak = Rc::downgrade(app);
    Group::new(&other, "Notifications", None).switch(
        "Quiet while busy",
        Some("No popups while something is full screen, or the screen is shared or recorded. They're kept in the control center."),
        cfg.notifications.quiet_when_busy,
        move |on| {
            if let Some(app) = weak.upgrade() {
                app.save(|c| c.notifications.quiet_when_busy = on);
            }
        },
    );
    let this = Rc::new(SoundPage {
        output: side(&page, true),
        input: side(&page, false),
        updating: Cell::new(false),
        touched_until: Cell::new(0),
        timer: RefCell::default(),
    });
    for side in [&this.output, &this.input] {
        connect(&this, side);
    }
    this.refresh();
    let weak = Rc::downgrade(&this);
    app.on_visibility(Page::Sound, move |visible| {
        let Some(this) = weak.upgrade() else { return };
        if let Some(id) = this.timer.take() {
            id.remove();
        }
        if !visible {
            return;
        }
        this.refresh();
        let weak = Rc::downgrade(&this);
        let id = glib::timeout_add_seconds_local(REFRESH_SECONDS, move || match weak.upgrade() {
            Some(this) => {
                this.refresh();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        this.timer.replace(Some(id));
    });
    page.append(&other);
    app.keep(this);
    page.upcast()
}

fn side(page: &gtk::Box, output: bool) -> Side {
    // Short row titles (the group says which side it is); full names for screen readers.
    let (title, device_name, volume_name, mute_name) = if output {
        ("Output", "Output device", "Volume", "Mute")
    } else {
        ("Input", "Microphone", "Microphone volume", "Mute microphone")
    };
    let group = Group::new(page, title, None);
    let names = gtk::StringList::new(&[]);
    let devices = gtk::DropDown::new(Some(names.clone()), gtk::Expression::NONE);
    // Long device names are shortened on the button; the open list shows them whole.
    devices.set_factory(Some(&label_factory(true)));
    devices.set_list_factory(Some(&label_factory(false)));
    devices.update_property(&[gtk::accessible::Property::Label(device_name)]);
    group.row("Device", None, &devices);

    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    scale.set_draw_value(false);
    scale.set_width_request(220);
    scale.update_property(&[gtk::accessible::Property::Label(volume_name)]);
    let level = gtk::Label::new(None);
    level.add_css_class("suave-dim");
    level.set_width_chars(5);
    level.set_xalign(1.0);
    let control = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    control.append(&scale);
    control.append(&level);
    group.row("Volume", None, &control);

    let mute = gtk::Switch::new();
    mute.update_property(&[gtk::accessible::Property::Label(mute_name)]);
    group.row("Mute", None, &mute);

    let none = widgets::dim_label(if output { "No speakers or headphones found." } else { "No microphone found." });
    none.set_margin_start(4);
    none.set_visible(false);
    group.outer.append(&none);
    Side { output, group, devices, names, ids: RefCell::default(), scale, level, mute, none }
}

/// Shows each device name as a label; `short` ellipsizes it.
fn label_factory(short: bool) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        if short {
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_max_width_chars(26);
        }
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&label));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let text = item.item().and_downcast::<gtk::StringObject>().map(|s| s.string()).unwrap_or_default();
        if let Some(label) = item.child().and_downcast::<gtk::Label>() {
            label.set_text(&text);
            label.set_tooltip_text(Some(&text));
        }
    });
    factory
}

fn connect(this: &Rc<SoundPage>, side: &Side) {
    let output = side.output;

    let set_level: fn(f64) = if output { audio::set_level } else { audio::set_mic_level };
    let throttle = Throttle::new(60, set_level);
    side.scale.connect_value_changed(glib::clone!(
        #[weak]
        this,
        move |scale| {
            let side = this.side(output);
            side.level.set_text(&format!("{:.0}%", scale.value()));
            if !this.updating.get() {
                this.touched_until.set(glib::monotonic_time() + 1_500_000);
                throttle.push(scale.value() / 100.0);
            }
        }
    ));
    side.mute.connect_active_notify(glib::clone!(
        #[weak]
        this,
        move |switch| {
            if this.updating.get() {
                return;
            }
            if output {
                audio::set_muted(switch.is_active());
            } else {
                audio::set_mic_muted(switch.is_active());
            }
        }
    ));
    side.devices.connect_selected_notify(glib::clone!(
        #[weak]
        this,
        move |dd| {
            if this.updating.get() {
                return;
            }
            let side = this.side(output);
            let Some(id) = side.ids.borrow().get(dd.selected() as usize).copied() else { return };
            audio::set_default(id);
            // Show the new device's volume.
            glib::timeout_add_local_once(Duration::from_millis(300), glib::clone!(
                #[weak]
                this,
                move || this.refresh()
            ));
        }
    ));
}

impl SoundPage {
    fn side(&self, output: bool) -> &Side {
        if output { &self.output } else { &self.input }
    }

    fn refresh(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        audio::devices_async(move |devices| {
            let Some(this) = weak.upgrade() else { return };
            let devices = devices.unwrap_or_default();
            this.updating.set(true);
            this.show(&this.output, &devices.outputs, audio::get());
            this.show(&this.input, &devices.inputs, audio::mic_get());
            this.updating.set(false);
        });
    }

    fn show(&self, side: &Side, devices: &[Device], volume: Option<Volume>) {
        let empty = devices.is_empty();
        side.none.set_visible(empty);
        side.group.card.set_visible(!empty);
        // Rebuild the list only when it changed, so an open drop-down isn't disturbed.
        let ids: Vec<u32> = devices.iter().map(|d| d.id).collect();
        let names: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
        let same = *side.ids.borrow() == ids
            && (0..side.names.n_items()).map(|i| side.names.string(i).unwrap_or_default()).eq(names.iter().map(|n| glib::GString::from(*n)));
        if !same {
            side.names.splice(0, side.names.n_items(), &names);
            side.ids.replace(ids);
        }
        if let Some(i) = devices.iter().position(|d| d.is_default) {
            side.devices.set_selected(i as u32);
        }
        side.devices.set_sensitive(devices.len() > 1);
        if let Some(v) = volume {
            // Don't move the slider under the pointer while it's being dragged.
            if glib::monotonic_time() > self.touched_until.get() {
                side.scale.set_value((v.level * 100.0).min(100.0));
            }
            side.level.set_text(&format!("{:.0}%", v.level * 100.0));
            side.mute.set_active(v.muted);
        }
        side.scale.set_sensitive(volume.is_some());
        side.mute.set_sensitive(volume.is_some());
    }
}
