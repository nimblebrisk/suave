// SPDX-License-Identifier: GPL-3.0-or-later
//! A question over the whole screen, in the style of the lock screen: a message, optionally a
//! text field, and two buttons.

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::RefCell;
use std::rc::Rc;

use crate::layer::layer_window;

pub enum Field {
    None,
    Text,
    Password,
}

pub struct Question<'a> {
    pub icon: &'a str,
    pub title: &'a str,
    pub message: &'a str,
    pub field: Field,
    pub accept: &'a str,
    pub cancel: &'a str,
}

/// An open question. [`Asked::close`] takes it away without an answer.
pub struct Asked(gtk::Window);

impl Asked {
    pub fn close(&self) {
        self.0.destroy();
    }
}

/// Shows `question`. `done` gets the field's text (empty without one) if accepted, `None`
/// if cancelled. It isn't called when the question is closed by [`Asked::close`].
pub fn ask(app: &gtk::Application, question: Question, done: impl FnOnce(Option<String>) + 'static) -> Asked {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    card.add_css_class("suave-auth");
    card.set_halign(gtk::Align::Center);
    card.set_valign(gtk::Align::Center);
    card.set_vexpand(true);
    card.set_width_request(380);
    let icon = gtk::Image::from_icon_name(question.icon);
    icon.set_pixel_size(40);
    icon.add_css_class("suave-auth-icon");
    icon.set_halign(gtk::Align::Center);
    card.append(&icon);
    let title = gtk::Label::new(Some(question.title));
    title.add_css_class("suave-auth-title");
    title.set_wrap(true);
    title.set_justify(gtk::Justification::Center);
    card.append(&title);
    let message = gtk::Label::new(Some(question.message));
    message.set_wrap(true);
    message.set_justify(gtk::Justification::Center);
    message.set_max_width_chars(42);
    card.append(&message);

    let field: Option<gtk::Widget> = match question.field {
        Field::None => None,
        Field::Text => Some(gtk::Entry::new().upcast()),
        Field::Password => {
            let entry = gtk::PasswordEntry::new();
            entry.set_show_peek_icon(true);
            Some(entry.upcast())
        }
    };
    if let Some(field) = &field {
        field.set_margin_top(6);
        card.append(field);
    }

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    buttons.set_homogeneous(true);
    buttons.set_margin_top(8);
    let cancel = gtk::Button::with_label(question.cancel);
    cancel.add_css_class("suave-auth-button");
    let accept = gtk::Button::with_label(question.accept);
    accept.add_css_class("suave-auth-button");
    accept.add_css_class("suave-auth-ok");
    buttons.append(&cancel);
    buttons.append(&accept);
    card.append(&buttons);

    let window = layer_window(app, "suave-ask", Layer::Overlay, KeyboardMode::Exclusive);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(-1);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("suave-power-scrim");
    root.append(&card);
    window.set_child(Some(&root));

    type Done = Box<dyn FnOnce(Option<String>)>;
    let done: Rc<RefCell<Option<Done>>> = Rc::new(RefCell::new(Some(Box::new(done))));
    let answer = {
        let window = window.downgrade();
        let field = field.clone();
        Rc::new(move |accepted: bool| {
            let Some(done) = done.borrow_mut().take() else { return };
            let text = field
                .as_ref()
                .and_then(|f| f.dynamic_cast_ref::<gtk::Editable>())
                .map(|e| e.text().to_string())
                .unwrap_or_default();
            if let Some(window) = window.upgrade() {
                window.destroy();
            }
            done(accepted.then_some(text));
        })
    };
    let a = answer.clone();
    cancel.connect_clicked(move |_| a(false));
    let a = answer.clone();
    accept.connect_clicked(move |_| a(true));
    if let Some(field) = &field {
        let a = answer.clone();
        if let Some(entry) = field.downcast_ref::<gtk::PasswordEntry>() {
            entry.connect_activate(move |_| a(true));
        } else if let Some(entry) = field.downcast_ref::<gtk::Entry>() {
            entry.connect_activate(move |_| a(true));
        }
    }
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            answer(false);
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(keys);
    window.present();
    match &field {
        Some(field) => field.grab_focus(),
        // A stray Enter must not agree to anything.
        None => cancel.grab_focus(),
    };
    Asked(window)
}
