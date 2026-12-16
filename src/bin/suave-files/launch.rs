// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening files with apps, the Open With chooser, running programs and terminals.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::collections::HashMap;
use std::rc::Rc;

use crate::dialogs;

fn launch_context(widget: &impl IsA<gtk::Widget>) -> gdk::AppLaunchContext {
    widget.as_ref().display().app_launch_context()
}

/// Opens `app` with `files`. Returns an error message on failure.
pub fn open_with(widget: &impl IsA<gtk::Widget>, app: &gio::AppInfo, files: &[gio::File]) -> Result<(), String> {
    let ctx = launch_context(widget);
    let result = if app.supports_uris() || files.iter().all(|f| f.path().is_some()) {
        app.launch(files, Some(&ctx))
    } else {
        let uris: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
        let uris: Vec<&str> = uris.iter().map(String::as_str).collect();
        app.launch_uris(&uris, Some(&ctx))
    };
    result.map_err(|e| format!("Couldn't open with {}: {}", app.display_name(), e.message()))
}

/// Opens files with their default apps, one launch per app (so ten photos open in one
/// viewer window). Files without an app come back, for the Open With chooser.
pub fn open_default(widget: &impl IsA<gtk::Widget>, files: &[(gio::File, String)]) -> (Vec<String>, Vec<(gio::File, String)>) {
    let mut by_app: Vec<(gio::AppInfo, Vec<gio::File>)> = Vec::new();
    let mut without = Vec::new();
    let mut errors = Vec::new();
    for (file, content_type) in files {
        match gio::AppInfo::default_for_type(content_type, file.path().is_none()) {
            Some(app) => match by_app.iter_mut().find(|(a, _)| a.equal(&app)) {
                Some((_, list)) => list.push(file.clone()),
                None => by_app.push((app, vec![file.clone()])),
            },
            None => without.push((file.clone(), content_type.clone())),
        }
    }
    for (app, list) in by_app {
        if let Err(e) = open_with(widget, &app, &list) {
            errors.push(e);
        }
    }
    (errors, without)
}

/// Whether double-clicking should offer to run the file rather than open it.
pub fn runnable(content_type: &str, can_execute: bool) -> bool {
    if !can_execute {
        return false;
    }
    content_type == "application/vnd.appimage"
        || (gio::content_type_can_be_executable(content_type) && !content_type.starts_with("text/") && content_type != "application/x-shellscript")
}

pub fn is_script(content_type: &str, can_execute: bool) -> bool {
    can_execute && (content_type == "application/x-shellscript" || content_type.starts_with("text/") && gio::content_type_can_be_executable(content_type))
}

/// Runs a program in its own folder, detached from this window.
pub fn run(file: &gio::File) -> Result<(), String> {
    let path = file.path().ok_or("Only programs on this computer can be run.")?;
    let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
    if let Some(dir) = path.parent() {
        launcher.set_cwd(dir);
    }
    let process = launcher.spawn(&[path.as_os_str()]).map_err(|e| format!("Couldn't run {}: {}", path.display(), e.message()))?;
    // Reap it when it exits, so it doesn't linger as a zombie.
    process.wait_async(gio::Cancellable::NONE, |_| {});
    Ok(())
}

/// Opens a terminal in `dir`: $TERMINAL if set, else the first one installed.
pub fn terminal(dir: &std::path::Path) -> Result<(), String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(t) = std::env::var("TERMINAL")
        && !t.trim().is_empty()
    {
        candidates.push(t);
    }
    candidates.extend(
        ["xdg-terminal-exec", "foot", "alacritty", "kitty", "ghostty", "wezterm", "ptyxis", "gnome-terminal", "kgx", "konsole", "xfce4-terminal", "tilix", "terminator", "xterm"]
            .iter()
            .map(|s| s.to_string()),
    );
    for name in candidates {
        let mut parts = name.split_whitespace();
        let Some(program) = parts.next().and_then(glib::find_program_in_path) else { continue };
        let mut args: Vec<std::ffi::OsString> = vec![program.into_os_string()];
        args.extend(parts.map(Into::into));
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
        launcher.set_cwd(dir);
        let argv: Vec<&std::ffi::OsStr> = args.iter().map(|a| a.as_os_str()).collect();
        return match launcher.spawn(&argv) {
            Ok(p) => {
                p.wait_async(gio::Cancellable::NONE, |_| {});
                Ok(())
            }
            Err(e) => Err(format!("Couldn't start {name}: {}", e.message())),
        };
    }
    Err("No terminal app is installed (set $TERMINAL to choose one).".into())
}

/// The "Open With" chooser: suggested apps first, all apps one click away.
pub fn choose_app(parent: &gtk::Window, files: Vec<gio::File>, content_type: String, on_error: impl Fn(String) + 'static) {
    let name = files.first().map(crate::ops::display_name).unwrap_or_default();
    let title = if files.len() == 1 { format!("Open “{name}” With") } else { format!("Open {} Items With", files.len()) };
    let dialog = dialogs::window(parent, &title);
    dialog.set_resizable(true);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.set_margin_top(18);
    body.set_margin_bottom(18);
    body.set_margin_start(20);
    body.set_margin_end(20);
    body.set_size_request(420, -1);
    let heading = gtk::Label::new(Some(&title));
    heading.add_css_class("suave-title");
    heading.set_xalign(0.0);
    heading.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    body.append(&heading);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search apps"));
    body.append(&search);

    // The default app first: GIO leaves it out of the type's list when it was made the default
    // without saying it handles the type.
    let suggested: Vec<gio::AppInfo> = gio::AppInfo::default_for_type(&content_type, false)
        .into_iter()
        .chain(gio::AppInfo::all_for_type(&content_type))
        .filter(|a| a.should_show())
        .collect();
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut apps: Vec<(gio::AppInfo, bool)> = Vec::new();
    for app in suggested {
        if seen.insert(app.id().map(|s| s.to_string()).unwrap_or_else(|| app.name().to_string()), ()).is_none() {
            apps.push((app, true));
        }
    }
    let mut others: Vec<gio::AppInfo> = gio::AppInfo::all()
        .into_iter()
        .filter(|a| a.should_show() && !seen.contains_key(&a.id().map(|s| s.to_string()).unwrap_or_else(|| a.name().to_string())))
        .collect();
    others.sort_by_cached_key(|a| a.display_name().to_lowercase());
    let has_suggested = !apps.is_empty();
    apps.extend(others.into_iter().map(|a| (a, false)));

    let list = gtk::ListBox::new();
    list.add_css_class("suave-plain");
    list.set_selection_mode(gtk::SelectionMode::Single);
    for (app, _) in &apps {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let icon = match app.icon() {
            Some(i) => gtk::Image::from_gicon(&i),
            None => gtk::Image::from_icon_name("application-x-executable"),
        };
        icon.set_pixel_size(24);
        let label = gtk::Label::new(Some(&app.display_name()));
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        row.append(&icon);
        row.append(&label);
        list.append(&row);
    }
    let show_all = gtk::Button::with_label("Show All Apps");
    show_all.add_css_class("suave-flat");
    let showing_all = Rc::new(std::cell::Cell::new(!has_suggested));
    let apps = Rc::new(apps);
    let refilter = {
        let (list, search, apps, showing_all, show_all) = (list.clone(), search.clone(), apps.clone(), showing_all.clone(), show_all.clone());
        move || {
            let q = search.text().to_lowercase();
            let all = showing_all.get() || !q.is_empty();
            show_all.set_visible(!all);
            let mut i = 0;
            while let Some(row) = list.row_at_index(i) {
                let (app, is_suggested) = &apps[i as usize];
                let matches = q.is_empty() || app.display_name().to_lowercase().contains(&q) || app.id().is_some_and(|id| id.to_lowercase().contains(&q));
                row.set_visible(matches && (all || *is_suggested));
                i += 1;
            }
        }
    };
    refilter();
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_min_content_height(260);
    scroll.set_max_content_height(360);
    scroll.set_propagate_natural_height(true);
    scroll.set_child(Some(&list));
    body.append(&scroll);
    body.append(&show_all);
    let description = gio::content_type_get_description(&content_type);
    let always = gtk::CheckButton::with_label(&format!("Always use for {}", description.to_lowercase()));
    always.set_visible(content_type != "application/octet-stream");
    body.append(&always);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = dialogs::button("_Cancel", &[]);
    let open = dialogs::button("_Open", &["suave-suggested"]);
    open.set_sensitive(false);
    buttons.append(&cancel);
    buttons.append(&open);
    body.append(&buttons);
    dialog.set_child(Some(&body));

    let r = refilter.clone();
    search.connect_search_changed(move |_| r());
    let r = refilter.clone();
    show_all.connect_clicked(move |_| {
        showing_all.set(true);
        r();
    });
    list.connect_row_selected(glib::clone!(
        #[weak]
        open,
        move |_, row| open.set_sensitive(row.is_some())
    ));
    let on_error = Rc::new(on_error);
    let go = {
        let (dialog, list, apps, always) = (dialog.clone(), list.clone(), apps.clone(), always.clone());
        move || {
            let Some(row) = list.selected_row() else { return };
            let (app, _) = &apps[row.index() as usize];
            if always.is_active()
                && let Err(e) = app.set_as_default_for_type(&content_type)
            {
                on_error(format!("Couldn't make {} the default: {}", app.display_name(), e.message()));
            }
            if let Err(e) = open_with(&dialog, app, &files) {
                on_error(e);
            }
            dialog.destroy();
        }
    };
    let g = go.clone();
    list.connect_row_activated(move |_, _| g());
    open.connect_clicked(move |_| go());
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| dialog.destroy()
    ));
    if let Some(first) = list.row_at_index(0).filter(|r| r.is_visible()) {
        list.select_row(Some(&first));
    }
    dialog.present();
    search.grab_focus();
}
