// SPDX-License-Identifier: GPL-3.0-or-later
//! Small helpers shared by the UI modules.

use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// Coalesces rapid updates (e.g. slider drags) so the action runs at most once per `delay`.
/// The latest value always wins.
pub struct Throttle<T: 'static> {
    pending: Rc<RefCell<Option<T>>>,
    scheduled: Rc<Cell<bool>>,
    delay: Duration,
    action: Rc<dyn Fn(T)>,
}

impl<T: 'static> Throttle<T> {
    pub fn new(delay_ms: u64, action: impl Fn(T) + 'static) -> Self {
        Self {
            pending: Rc::default(),
            scheduled: Rc::default(),
            delay: Duration::from_millis(delay_ms),
            action: Rc::new(action),
        }
    }

    pub fn push(&self, value: T) {
        *self.pending.borrow_mut() = Some(value);
        if self.scheduled.replace(true) {
            return;
        }
        let pending = self.pending.clone();
        let scheduled = self.scheduled.clone();
        let action = self.action.clone();
        glib::timeout_add_local_once(self.delay, move || {
            scheduled.set(false);
            if let Some(v) = pending.borrow_mut().take() {
                action(v);
            }
        });
    }
}

/// Removes every child of a `gtk::Box`.
pub fn clear_box(b: &gtk::Box) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}

/// An icon-only button with the given CSS classes.
pub fn icon_button(icon: &str, classes: &[&str]) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    for c in classes {
        button.add_css_class(c);
    }
    button
}

/// Builds an image from a notification/app icon string, which may be an icon name,
/// an absolute path or a `file://` URI.
pub fn image_from_icon_str(icon: &str, size: i32) -> Option<gtk::Image> {
    let icon = icon.trim();
    if icon.is_empty() {
        return None;
    }
    let path = icon.strip_prefix("file://").unwrap_or(icon);
    let image = if path.starts_with('/') {
        if !std::path::Path::new(path).exists() {
            return None;
        }
        gtk::Image::from_file(path)
    } else {
        gtk::Image::from_icon_name(icon)
    };
    image.set_pixel_size(size);
    Some(image)
}
