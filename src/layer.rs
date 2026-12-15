// SPDX-License-Identifier: GPL-3.0-or-later
//! Helpers for creating wlr-layer-shell surfaces.

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

pub fn layer_window(
    app: &gtk::Application,
    namespace: &str,
    layer: Layer,
    keyboard: KeyboardMode,
) -> gtk::Window {
    let window = gtk::Window::builder().application(app).decorated(false).build();
    window.init_layer_shell();
    window.set_namespace(Some(namespace));
    window.set_layer(layer);
    window.set_keyboard_mode(keyboard);
    window.add_css_class("suave-layer");
    window
}

/// A popup panel: a full-screen transparent overlay holding `panel`. Clicking outside the
/// panel or pressing Escape hides it. Returns the window and the full-screen root box.
pub fn popup_panel(
    app: &gtk::Application,
    namespace: &str,
    keyboard: KeyboardMode,
    panel: &impl IsA<gtk::Widget>,
) -> (gtk::Window, gtk::Box) {
    let window = layer_window(app, namespace, Layer::Overlay, keyboard);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_hexpand(true);
    root.set_vexpand(true);
    root.append(panel);
    window.set_child(Some(&root));

    let click = gtk::GestureClick::new();
    click.set_button(0);
    let panel_widget = panel.clone().upcast::<gtk::Widget>();
    click.connect_pressed(glib::clone!(
        #[weak]
        window,
        #[weak]
        root,
        move |_, _, x, y| {
            let inside = root
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .is_some_and(|w| w == panel_widget || w.is_ancestor(&panel_widget));
            if !inside {
                window.set_visible(false);
            }
        }
    ));
    root.add_controller(click);

    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        window,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            if key == gdk::Key::Escape {
                window.set_visible(false);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    ));
    window.add_controller(keys);

    // A hidden GTK window keeps its full-screen render buffers. Unrealizing it on hide frees
    // them (tens of MB at 1080p with the cairo renderer); showing it again re-creates them.
    window.connect_hide(|window| {
        // GTK remembers the largest size the window ever needed (say, while a list was
        // unfolded) and would reopen at it; asking for a tiny size makes it fit the content.
        window.set_default_size(1, 1);
        let window = window.clone();
        glib::idle_add_local_once(move || {
            if !window.is_visible() && window.is_realized() {
                WidgetExt::unrealize(&window);
                // Hand the freed buffers back to the OS once GTK has released them.
                glib::timeout_add_local_once(std::time::Duration::from_millis(500), || {
                    // SAFETY: malloc_trim only releases free heap memory.
                    unsafe { libc::malloc_trim(0) };
                });
            }
        });
    });

    (window, root)
}
