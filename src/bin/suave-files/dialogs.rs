// SPDX-License-Identifier: GPL-3.0-or-later
//! Small dialogs in Suave's style: asking for a name, confirming, settling name clashes.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::Cell;
use std::rc::Rc;

use crate::ops::{Answer, Choice, Conflict};

/// A small modal window without a title bar; Escape closes it.
pub fn window(parent: &impl IsA<gtk::Window>, title: &str) -> gtk::Window {
    let dialog = gtk::Window::builder().transient_for(parent).modal(true).title(title).resizable(false).decorated(false).build();
    dialog.set_application(parent.as_ref().application().as_ref());
    dialog.add_css_class("suave-app");
    dialog.add_css_class("suave-dialog");
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        dialog,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            if key == gdk::Key::Escape {
                dialog.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    ));
    dialog.add_controller(keys);
    dialog
}

fn content(width: i32) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
    b.set_margin_top(20);
    b.set_margin_bottom(20);
    b.set_margin_start(24);
    b.set_margin_end(24);
    b.set_width_request(width);
    b
}

fn heading(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("suave-title");
    l.set_xalign(0.0);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l.set_max_width_chars(40);
    l
}

fn message(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l.set_max_width_chars(48);
    l.set_xalign(0.0);
    l
}

pub fn button(label: &str, classes: &[&str]) -> gtk::Button {
    let b = gtk::Button::with_mnemonic(label);
    for c in classes {
        b.add_css_class(c);
    }
    b
}

fn button_row() -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    b.set_halign(gtk::Align::End);
    b.set_margin_top(4);
    b
}

/// Why a name can't be used in `folder`, if it can't.
pub fn name_problem(name: &str, folder: &gio::File, original: Option<&str>) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Some(String::new());
    }
    if name.contains('/') {
        return Some("Names can't contain “/”.".into());
    }
    if name == "." || name == ".." {
        return Some("“.” and “..” are reserved names.".into());
    }
    if name.len() > 255 {
        return Some("That name is too long.".into());
    }
    if Some(name) != original && folder.child(name).query_exists(gio::Cancellable::NONE) {
        return Some(format!("“{name}” already exists here."));
    }
    None
}

/// Asks for a file or folder name. For files, the part before the extension starts selected
/// (so typing replaces "photo" but keeps ".jpg"); for folders, all of it.
#[allow(clippy::too_many_arguments)]
pub fn ask_name(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    initial: &str,
    ok_label: &str,
    folder: gio::File,
    original: Option<String>,
    is_dir: bool,
    done: impl Fn(String) + 'static,
) {
    let dialog = window(parent, title);
    let body = content(380);
    body.append(&heading(title));
    let entry = gtk::Entry::new();
    entry.set_text(initial);
    entry.set_activates_default(false);
    body.append(&entry);
    let hint = gtk::Label::new(None);
    hint.add_css_class("suave-dim");
    hint.add_css_class("suave-small");
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.set_visible(false);
    body.append(&hint);
    let buttons = button_row();
    let cancel = button("_Cancel", &[]);
    let ok = button(ok_label, &["suave-suggested"]);
    buttons.append(&cancel);
    buttons.append(&ok);
    body.append(&buttons);
    dialog.set_child(Some(&body));

    let check = {
        let (entry, hint, ok, folder, original) = (entry.clone(), hint.clone(), ok.clone(), folder.clone(), original.clone());
        move || {
            let text = entry.text();
            let problem = name_problem(&text, &folder, original.as_deref());
            let unchanged = original.as_deref() == Some(text.as_str());
            ok.set_sensitive(problem.is_none() && !unchanged);
            let message = problem.unwrap_or_default();
            hint.set_text(&message);
            hint.set_visible(!message.is_empty());
        }
    };
    check();
    let c = check.clone();
    entry.connect_changed(move |_| c());
    let done = Rc::new(done);
    let submit = {
        let (dialog, entry, ok) = (dialog.clone(), entry.clone(), ok.clone());
        move || {
            if ok.is_sensitive() {
                let name = entry.text().to_string();
                dialog.destroy();
                done(name);
            }
        }
    };
    let s = submit.clone();
    entry.connect_activate(move |_| s());
    ok.connect_clicked(move |_| submit());
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| dialog.destroy()
    ));
    dialog.present();
    entry.grab_focus();
    let end = if is_dir { -1 } else { crate::ops::split_extension(initial).0.chars().count() as i32 };
    entry.select_region(0, end);
}

/// Asks to confirm something. `destructive` colors the confirm button red.
pub fn confirm(parent: &impl IsA<gtk::Window>, title: &str, text: &str, ok_label: &str, destructive: bool, done: impl Fn() + 'static) {
    let dialog = window(parent, title);
    let body = content(360);
    body.append(&heading(title));
    if !text.is_empty() {
        body.append(&message(text));
    }
    let buttons = button_row();
    let cancel = button("_Cancel", &[]);
    let ok = button(ok_label, &[if destructive { "suave-destructive-fill" } else { "suave-suggested" }]);
    buttons.append(&cancel);
    buttons.append(&ok);
    body.append(&buttons);
    dialog.set_child(Some(&body));
    ok.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.destroy();
            done();
        }
    ));
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| dialog.destroy()
    ));
    dialog.present();
    // The safe choice has the focus, so a stray Enter doesn't delete anything.
    cancel.grab_focus();
}

/// Asks for a drive's passphrase.
pub fn ask_secret(parent: &impl IsA<gtk::Window>, title: &str, text: &str, done: impl Fn(String) + 'static) {
    let dialog = window(parent, title);
    let body = content(360);
    body.append(&heading(title));
    body.append(&message(text));
    let entry = gtk::PasswordEntry::new();
    entry.set_show_peek_icon(true);
    body.append(&entry);
    let buttons = button_row();
    let cancel = button("_Cancel", &[]);
    let ok = button("_Unlock", &["suave-suggested"]);
    buttons.append(&cancel);
    buttons.append(&ok);
    body.append(&buttons);
    dialog.set_child(Some(&body));
    let done = Rc::new(done);
    let submit = {
        let (dialog, entry) = (dialog.clone(), entry.clone());
        move || {
            let text = entry.text().to_string();
            if !text.is_empty() {
                dialog.destroy();
                done(text);
            }
        }
    };
    let s = submit.clone();
    entry.connect_activate(move |_| s());
    ok.connect_clicked(move |_| submit());
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| dialog.destroy()
    ));
    dialog.present();
    entry.grab_focus();
}

fn describe(size: u64, mtime: i64, is_dir: bool) -> String {
    let date = crate::item::date_text(mtime.max(0) as u64);
    if is_dir { format!("Folder, changed {date}") } else { format!("{}, changed {date}", glib::format_size(size)) }
}

/// What to do when a name is taken. Closing the dialog cancels the whole operation.
pub fn conflict(parent: &impl IsA<gtk::Window>, c: &Conflict, done: impl Fn(Answer) + 'static) {
    let merge = c.source_is_dir && c.dest_is_dir;
    let title = if merge { format!("Merge “{}”?", c.name) } else { format!("Replace “{}”?", c.name) };
    let dialog = window(parent, &title);
    let body = content(400);
    body.append(&heading(&title));
    let what = if c.dest_is_dir { "A folder" } else { "A file" };
    let mut text = format!("{what} with this name is already in “{}”.", c.folder);
    if merge {
        text.push_str(" Merging puts the contents of both together; you're asked about any files with the same names.");
    }
    body.append(&message(&text));
    let compare = gtk::Grid::new();
    compare.set_column_spacing(12);
    compare.set_row_spacing(4);
    for (row, (label, (size, mtime), is_dir)) in [("Already there", c.dest, c.dest_is_dir), ("New", c.source, c.source_is_dir)].into_iter().enumerate() {
        let l = gtk::Label::new(Some(label));
        l.add_css_class("suave-dim");
        l.set_xalign(0.0);
        let v = gtk::Label::new(Some(&describe(size, mtime, is_dir)));
        v.set_xalign(0.0);
        compare.attach(&l, 0, row as i32, 1, 1);
        compare.attach(&v, 1, row as i32, 1, 1);
    }
    body.append(&compare);
    let all = gtk::CheckButton::with_label("Do this for every clash");
    body.append(&all);
    let buttons = button_row();
    let cancel = button("_Cancel", &[]);
    let skip = button("_Skip", &[]);
    let both = button("_Keep Both", &[]);
    let replace = button(if merge { "_Merge" } else { "_Replace" }, &["suave-suggested"]);
    for b in [&cancel, &skip, &both, &replace] {
        buttons.append(b);
    }
    body.append(&buttons);
    dialog.set_child(Some(&body));

    let done = Rc::new(done);
    let answered = Rc::new(Cell::new(false));
    let answer = {
        let (dialog, all, done, answered) = (dialog.clone(), all.clone(), done.clone(), answered.clone());
        Rc::new(move |choice: Choice| {
            if !answered.replace(true) {
                done(Answer { choice, for_all: all.is_active() });
            }
            dialog.destroy();
        })
    };
    for (b, choice) in [(&cancel, Choice::Cancel), (&skip, Choice::Skip), (&both, Choice::KeepBoth), (&replace, if merge { Choice::Merge } else { Choice::Replace })] {
        let a = answer.clone();
        b.connect_clicked(move |_| a(choice));
    }
    let a = answer.clone();
    dialog.connect_close_request(move |_| {
        a(Choice::Cancel);
        glib::Propagation::Proceed
    });
    dialog.present();
    replace.grab_focus();
}
