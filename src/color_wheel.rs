// SPDX-License-Identifier: GPL-3.0-or-later
//! An HSV color wheel: hue around the circle, saturation from the center outwards.
//! Value (lightness) is set separately with `set_value`, usually from a slider.

use gtk::cairo;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use crate::color::Rgb;

const PAD: f64 = 8.0;

type ChangeHandler = Box<dyn Fn(Rgb)>;

pub struct ColorWheel {
    pub area: gtk::DrawingArea,
    hue: Cell<f64>,
    sat: Cell<f64>,
    val: Cell<f64>,
    /// Rendered disc, keyed by (size, value) so it's only redrawn when those change.
    cache: RefCell<Option<(i32, f64, cairo::ImageSurface)>>,
    on_change: RefCell<Option<ChangeHandler>>,
}

impl ColorWheel {
    pub fn new(size: i32) -> Rc<Self> {
        let area = gtk::DrawingArea::new();
        area.set_content_width(size);
        area.set_content_height(size);

        let wheel = Rc::new(Self {
            area,
            hue: Cell::new(0.0),
            sat: Cell::new(0.0),
            val: Cell::new(1.0),
            cache: RefCell::default(),
            on_change: RefCell::default(),
        });

        let weak = Rc::downgrade(&wheel);
        wheel.area.set_draw_func(move |_, cr, w, h| {
            if let Some(wheel) = weak.upgrade() {
                wheel.draw(cr, w, h);
            }
        });

        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(glib::clone!(
            #[weak]
            wheel,
            move |_, x, y| wheel.pick(x, y)
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak]
            wheel,
            move |gesture, dx, dy| {
                if let Some((x, y)) = gesture.start_point() {
                    wheel.pick(x + dx, y + dy);
                }
            }
        ));
        wheel.area.add_controller(drag);
        wheel
    }

    pub fn connect_changed(&self, f: impl Fn(Rgb) + 'static) {
        self.on_change.replace(Some(Box::new(f)));
    }

    pub fn rgb(&self) -> Rgb {
        Rgb::from_hsv(self.hue.get(), self.sat.get(), self.val.get())
    }

    pub fn value(&self) -> f64 {
        self.val.get()
    }

    /// Sets the color without firing the change callback.
    pub fn set_rgb(&self, rgb: Rgb) {
        let (h, s, v) = rgb.to_hsv();
        // Keep the old hue for greys, so the marker doesn't jump to red.
        if s > 0.0 && v > 0.0 {
            self.hue.set(h);
        }
        if v > 0.0 {
            self.sat.set(s);
        }
        self.val.set(v);
        self.area.queue_draw();
    }

    /// Changes the value (lightness) and fires the change callback.
    pub fn set_value(&self, v: f64) {
        self.val.set(v.clamp(0.0, 1.0));
        self.area.queue_draw();
        self.fire();
    }

    fn fire(&self) {
        if let Some(f) = self.on_change.borrow().as_ref() {
            f(self.rgb());
        }
    }

    fn geometry(&self) -> (f64, f64, f64) {
        let w = self.area.width() as f64;
        let h = self.area.height() as f64;
        (w / 2.0, h / 2.0, (w.min(h) / 2.0 - PAD).max(1.0))
    }

    fn pick(&self, x: f64, y: f64) {
        let (cx, cy, radius) = self.geometry();
        let (dx, dy) = (x - cx, y - cy);
        self.hue.set((dy.atan2(dx).to_degrees()).rem_euclid(360.0));
        self.sat.set(((dx * dx + dy * dy).sqrt() / radius).min(1.0));
        self.area.queue_draw();
        self.fire();
    }

    fn render_disc(size: i32, value: f64) -> Option<cairo::ImageSurface> {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, size, size).ok()?;
        let stride = surface.stride() as usize;
        let c = size as f64 / 2.0;
        let radius = c - PAD;
        {
            let mut data = surface.data().ok()?;
            for y in 0..size as usize {
                for x in 0..size as usize {
                    let dx = x as f64 + 0.5 - c;
                    let dy = y as f64 + 0.5 - c;
                    let dist = (dx * dx + dy * dy).sqrt();
                    // Anti-aliased edge.
                    let alpha = (radius + 0.5 - dist).clamp(0.0, 1.0);
                    if alpha <= 0.0 {
                        continue;
                    }
                    let hue = dy.atan2(dx).to_degrees();
                    let rgb = Rgb::from_hsv(hue, (dist / radius).min(1.0), value);
                    // Cairo ARGB32 is premultiplied, native-endian (BGRA in memory on LE).
                    let px = |v: f64| (v * alpha * 255.0).round() as u8;
                    let i = y * stride + x * 4;
                    let argb: u32 = ((alpha * 255.0).round() as u32) << 24
                        | (px(rgb.r) as u32) << 16
                        | (px(rgb.g) as u32) << 8
                        | px(rgb.b) as u32;
                    data[i..i + 4].copy_from_slice(&argb.to_ne_bytes());
                }
            }
        }
        surface.mark_dirty();
        Some(surface)
    }

    fn draw(&self, cr: &cairo::Context, width: i32, height: i32) {
        let size = width.min(height);
        let value = self.val.get();
        let stale = !matches!(&*self.cache.borrow(), Some((s, v, _)) if *s == size && *v == value);
        if stale {
            let disc = Self::render_disc(size, value);
            self.cache.replace(disc.map(|d| (size, value, d)));
        }
        let ox = (width - size) as f64 / 2.0;
        let oy = (height - size) as f64 / 2.0;
        if let Some((_, _, disc)) = &*self.cache.borrow() {
            let _ = cr.set_source_surface(disc, ox, oy);
            let _ = cr.paint();
        }

        // Marker.
        let (cx, cy, radius) = self.geometry();
        let angle = self.hue.get() * PI / 180.0;
        let r = self.sat.get() * radius;
        let (mx, my) = (cx + angle.cos() * r, cy + angle.sin() * r);
        let color = self.rgb();
        cr.arc(mx, my, 8.0, 0.0, 2.0 * PI);
        cr.set_source_rgb(color.r, color.g, color.b);
        let _ = cr.fill_preserve();
        cr.set_line_width(3.0);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.5);
        let _ = cr.stroke_preserve();
        cr.set_line_width(2.0);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cr.stroke();
    }
}

/// A small round color swatch (drawn with cairo, so no per-widget CSS needed).
pub struct Swatch {
    pub widget: gtk::DrawingArea,
    color: Rc<Cell<Rgb>>,
}

impl Swatch {
    pub fn new(color: Rgb, size: i32) -> Self {
        let color = Rc::new(Cell::new(color));
        let widget = gtk::DrawingArea::new();
        widget.set_content_width(size);
        widget.set_content_height(size);
        widget.set_valign(gtk::Align::Center);
        let c = color.clone();
        widget.set_draw_func(move |_, cr, w, h| {
            let rgb = c.get();
            let r = w.min(h) as f64 / 2.0 - 1.0;
            cr.arc(w as f64 / 2.0, h as f64 / 2.0, r, 0.0, 2.0 * PI);
            cr.set_source_rgb(rgb.r, rgb.g, rgb.b);
            let _ = cr.fill_preserve();
            cr.set_line_width(1.0);
            cr.set_source_rgba(0.5, 0.5, 0.5, 0.5);
            let _ = cr.stroke();
        });
        Self { widget, color }
    }

    pub fn set(&self, rgb: Rgb) {
        self.color.set(rgb);
        self.widget.queue_draw();
    }
}
