// SPDX-License-Identifier: GPL-3.0-or-later
//! Line numbers beside a text view. Only the lines on screen are drawn.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene};
use std::cell::OnceCell;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Gutter {
        pub view: OnceCell<glib::WeakRef<gtk::TextView>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Gutter {
        const NAME: &'static str = "SuaveLineNumbers";
        type Type = super::Gutter;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Gutter {}

    impl WidgetImpl for Gutter {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let width = match (orientation, self.view.get().and_then(glib::WeakRef::upgrade)) {
                (gtk::Orientation::Horizontal, Some(view)) => {
                    let lines = view.buffer().line_count().max(100);
                    self.obj().create_pango_layout(Some(&lines.to_string())).pixel_size().0 + 20
                }
                _ => 0,
            };
            (width, width, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(view) = self.view.get().and_then(glib::WeakRef::upgrade) else { return };
            let widget = self.obj();
            let (width, height) = (widget.width(), widget.height());
            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, width as f32, height as f32));
            let visible = view.visible_rect();
            let mut color = widget.color();
            color.set_alpha(color.alpha() * 0.45);
            let (mut line, _) = view.line_at_y(visible.y());
            loop {
                let (y, line_height) = view.line_yrange(&line);
                if y > visible.y() + visible.height() {
                    break;
                }
                let (_, at) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, 0, y);
                let layout = widget.create_pango_layout(Some(&(line.line() + 1).to_string()));
                let (w, _) = layout.pixel_size();
                snapshot.save();
                snapshot.translate(&graphene::Point::new((width - w - 8) as f32, at as f32));
                snapshot.append_layout(&layout, &color);
                snapshot.restore();
                if line_height <= 0 || !line.forward_line() {
                    break;
                }
            }
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Gutter(ObjectSubclass<imp::Gutter>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Gutter {
    pub fn new(view: &gtk::TextView) -> Self {
        let gutter: Self = glib::Object::new();
        let _ = gutter.imp().view.set(view.downgrade());
        gutter.add_css_class("suave-gutter");
        gutter
    }
}
