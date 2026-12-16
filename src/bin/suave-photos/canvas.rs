// SPDX-License-Identifier: GPL-3.0-or-later
//! The picture area: fits the picture to the window, zooms around the pointer, pans by
//! dragging and turns in quarter steps. It draws one texture and nothing else.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use std::cell::{Cell, RefCell};

const MAX_ZOOM: f64 = 16.0;
const STEP: f64 = 1.25;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Canvas {
        pub texture: RefCell<Option<gdk::Texture>>,
        /// The picture's true size, which may be bigger than the texture.
        pub size: Cell<(f64, f64)>,
        /// Screen pixels per picture pixel; `None` fits the window.
        pub zoom: Cell<Option<f64>>,
        /// Where the picture's centre is, relative to the window's centre.
        pub offset: Cell<(f64, f64)>,
        pub turns: Cell<u8>,
        pub changed: RefCell<Option<Box<dyn Fn()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "SuavePhotoCanvas";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Canvas {}

    impl WidgetImpl for Canvas {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(texture) = self.texture.borrow().clone() else { return };
            let widget = self.obj();
            let (ww, wh) = (f64::from(widget.width()), f64::from(widget.height()));
            let zoom = widget.scale();
            let (w, h) = self.size.get();
            let (dw, dh) = ((w * zoom) as f32, (h * zoom) as f32);
            let (ox, oy) = self.offset.get();
            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, ww as f32, wh as f32));
            snapshot.save();
            snapshot.translate(&graphene::Point::new((ww / 2.0 + ox) as f32, (wh / 2.0 + oy) as f32));
            snapshot.rotate(90.0 * f32::from(self.turns.get()));
            // Big pixels stay crisp when zoomed far in; otherwise smooth.
            let filter = if zoom > 4.0 { gsk::ScalingFilter::Nearest } else { gsk::ScalingFilter::Trilinear };
            snapshot.append_scaled_texture(&texture, filter, &graphene::Rect::new(-dw / 2.0, -dh / 2.0, dw, dh));
            snapshot.restore();
            snapshot.pop();
        }

        fn size_allocate(&self, _width: i32, _height: i32, _baseline: i32) {
            self.obj().keep_in_view();
            self.obj().notify();
        }
    }
}

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Canvas {
    pub fn new() -> Self {
        let canvas: Self = glib::Object::new();
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);
        canvas.set_accessible_role(gtk::AccessibleRole::Img);
        canvas.add_gestures();
        canvas
    }

    /// Called whenever the zoom changes.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.imp().changed.replace(Some(Box::new(f)));
    }

    fn notify(&self) {
        if let Some(f) = self.imp().changed.borrow().as_ref() {
            f();
        }
    }

    /// Shows a new picture, fitted and upright.
    pub fn show(&self, texture: Option<gdk::Texture>, size: (usize, usize)) {
        let imp = self.imp();
        imp.texture.replace(texture);
        imp.size.set((size.0 as f64, size.1 as f64));
        imp.zoom.set(None);
        imp.offset.set((0.0, 0.0));
        imp.turns.set(0);
        self.queue_draw();
        self.notify();
    }

    /// Swaps in a sharper texture of the same picture.
    pub fn replace_texture(&self, texture: gdk::Texture) {
        self.imp().texture.replace(Some(texture));
        self.queue_draw();
    }

    pub fn has_picture(&self) -> bool {
        self.imp().texture.borrow().is_some()
    }

    /// Whether the texture has fewer pixels than are being drawn.
    pub fn wants_detail(&self) -> bool {
        let imp = self.imp();
        let (w, h) = imp.size.get();
        imp.texture.borrow().as_ref().is_some_and(|t| {
            let have = f64::from(t.width().max(t.height()));
            have + 1.0 < w.max(h) && w.max(h) * self.scale() > have * 1.05
        })
    }

    /// The picture's size as shown: swapped when turned on its side.
    fn turned_size(&self) -> (f64, f64) {
        let (w, h) = self.imp().size.get();
        if self.imp().turns.get() % 2 == 1 { (h, w) } else { (w, h) }
    }

    /// The zoom that shows everything; small pictures aren't blown up.
    fn fit_scale(&self) -> f64 {
        let (w, h) = self.turned_size();
        if w <= 0.0 || h <= 0.0 {
            return 1.0;
        }
        (f64::from(self.width()) / w).min(f64::from(self.height()) / h).clamp(0.001, 1.0)
    }

    pub fn scale(&self) -> f64 {
        self.imp().zoom.get().unwrap_or_else(|| self.fit_scale())
    }

    /// Keeps the picture from being dragged out of view.
    fn keep_in_view(&self) {
        let (w, h) = self.turned_size();
        let zoom = self.scale();
        let limit = |picture: f64, window: f64| ((picture * zoom - window) / 2.0).max(0.0);
        let (mx, my) = (limit(w, f64::from(self.width())), limit(h, f64::from(self.height())));
        let (x, y) = self.imp().offset.get();
        self.imp().offset.set((x.clamp(-mx, mx), y.clamp(-my, my)));
    }

    /// Zooms keeping the point `(px, py)` (from the window's centre) still.
    fn zoom_at(&self, zoom: f64, px: f64, py: f64) {
        let old = self.scale();
        let zoom = zoom.clamp(self.fit_scale().min(1.0), MAX_ZOOM);
        let (ox, oy) = self.imp().offset.get();
        let k = zoom / old;
        self.imp().offset.set((px - (px - ox) * k, py - (py - oy) * k));
        // Back at the fitted size, follow the window again.
        let fitted = (zoom - self.fit_scale()).abs() < 1e-6;
        self.imp().zoom.set((!fitted).then_some(zoom));
        self.keep_in_view();
        self.queue_draw();
        self.notify();
    }

    pub fn zoom_in(&self) {
        self.zoom_at(self.scale() * STEP, 0.0, 0.0);
    }

    pub fn zoom_out(&self) {
        self.zoom_at(self.scale() / STEP, 0.0, 0.0);
    }

    pub fn zoom_fit(&self) {
        self.imp().zoom.set(None);
        self.imp().offset.set((0.0, 0.0));
        self.queue_draw();
        self.notify();
    }

    pub fn zoom_actual(&self) {
        self.zoom_at(1.0, 0.0, 0.0);
    }

    pub fn rotate(&self) {
        let imp = self.imp();
        imp.turns.set((imp.turns.get() + 1) % 4);
        self.zoom_fit();
    }

    fn add_gestures(&self) {
        let pointer: std::rc::Rc<Cell<(f64, f64)>> = Default::default();
        let motion = gtk::EventControllerMotion::new();
        let p = pointer.clone();
        motion.connect_motion(move |_, x, y| p.set((x, y)));
        self.add_controller(motion);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let weak = self.downgrade();
        scroll.connect_scroll(move |_, _, dy| {
            if let Some(c) = weak.upgrade() {
                let (x, y) = pointer.get();
                let (cx, cy) = (x - f64::from(c.width()) / 2.0, y - f64::from(c.height()) / 2.0);
                c.zoom_at(c.scale() * STEP.powf(-dy), cx, cy);
            }
            glib::Propagation::Stop
        });
        self.add_controller(scroll);

        let drag = gtk::GestureDrag::new();
        let start: std::rc::Rc<Cell<(f64, f64)>> = Default::default();
        let (weak, s) = (self.downgrade(), start.clone());
        drag.connect_drag_begin(move |_, _, _| {
            if let Some(c) = weak.upgrade() {
                s.set(c.imp().offset.get());
            }
        });
        let weak = self.downgrade();
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(c) = weak.upgrade() {
                let (x, y) = start.get();
                c.imp().offset.set((x + dx, y + dy));
                c.keep_in_view();
                c.queue_draw();
            }
        });
        self.add_controller(drag);

        // Double-click: between fitted and real size.
        let click = gtk::GestureClick::new();
        let weak = self.downgrade();
        click.connect_released(move |_, n, x, y| {
            let Some(c) = weak.upgrade() else { return };
            if n != 2 {
                return;
            }
            if c.imp().zoom.get().is_some() {
                c.zoom_fit();
            } else {
                c.zoom_at(1.0, x - f64::from(c.width()) / 2.0, y - f64::from(c.height()) / 2.0);
            }
        });
        self.add_controller(click);
    }
}
