// SPDX-License-Identifier: GPL-3.0-or-later
//! Suave's part of niri's config.
//!
//! Suave never rewrites the user's `config.kdl`. It writes its own `suave.kdl` next to it,
//! which `config.kdl` pulls in with `include "suave.kdl"` (added once, with the user's
//! consent, by [`connect`]). niri reloads it live whenever it changes.
//!
//! An included file can override values but can't switch off on/off options such as `tap`
//! (niri's flags have no "off" form). So when connecting, the few flags Suave manages are
//! disabled in `config.kdl` with KDL's `/-` marker and recreated in `suave.kdl` with the same
//! values. Every file is checked with `niri validate` before it's put in place.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::shortcuts;
use std::collections::BTreeMap;
use crate::config::{Config, NiriSettings, OutputSettings, config_home};
use crate::kdl::{self, Node};

pub const INCLUDE_FILE: &str = "suave.kdl";

/// niri's main config file.
pub fn config_path() -> PathBuf {
    std::env::var_os("NIRI_CONFIG")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| config_home().join("niri").join("config.kdl"))
}

/// Suave's file, next to the main config (includes are relative to the including file).
pub fn suave_path() -> PathBuf {
    config_path().parent().map(Path::to_path_buf).unwrap_or_default().join(INCLUDE_FILE)
}

/// How to run `suave` from niri: a bare name if it's on niri's default PATH, else a full path.
pub fn suave_command() -> String {
    const NIRI_DEFAULT_PATH: [&str; 4] = ["/usr/local/sbin", "/usr/local/bin", "/usr/bin", "/bin"];
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    match dir {
        Some(dir) if !NIRI_DEFAULT_PATH.iter().any(|d| Path::new(d) == dir) => {
            dir.join("suave").to_string_lossy().into_owned()
        }
        _ => "suave".into(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// `config.kdl` includes `suave.kdl`.
    Connected,
    NotConnected,
    /// niri has no config file yet (it's using its built-in defaults).
    NoConfig,
    Error(String),
}

pub fn status() -> Status {
    let text = match std::fs::read_to_string(config_path()) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Status::NoConfig,
        Err(e) => return Status::Error(e.to_string()),
    };
    match kdl::parse(&text) {
        Ok(doc) if has_include(&doc) => Status::Connected,
        Ok(_) => Status::NotConnected,
        Err(e) => Status::Error(format!("couldn't read niri's config: {e}")),
    }
}

fn has_include(doc: &[Node]) -> bool {
    doc.iter().any(|n| {
        n.name == "include"
            && n.arg(0).and_then(|v| v.as_str()).is_some_and(|p| Path::new(p).file_name() == Some(INCLUDE_FILE.as_ref()))
    })
}

/// A flag in the user's config that Suave takes over when connecting.
struct ManagedFlag {
    start: usize,
    end: usize,
    apply: fn(&mut NiriSettings, Option<&str>),
    /// The output name, for output flags.
    output: Option<String>,
}

fn managed_flags(doc: &[Node]) -> Vec<ManagedFlag> {
    let mut found = Vec::new();
    let mut add = |node: Option<&Node>, name: &str, apply: fn(&mut NiriSettings, Option<&str>), output: Option<String>| {
        if let Some(node) = node {
            for child in node.children.iter().filter(|c| c.name == name) {
                found.push(ManagedFlag { start: child.start, end: child.end, apply, output: output.clone() });
            }
        }
    };
    // Every top-level block counts: niri merges repeated sections.
    for top in doc {
        match top.name.as_str() {
            "input" => {
                for tp in top.children.iter().filter(|c| c.name == "touchpad") {
                    add(Some(tp), "tap", |s, _| s.touchpad.tap = Some(true), None);
                    add(Some(tp), "drag-lock", |s, _| s.touchpad.drag_lock = Some(true), None);
                    add(Some(tp), "natural-scroll", |s, _| s.touchpad.natural_scroll = Some(true), None);
                    add(Some(tp), "dwt", |s, _| s.touchpad.dwt = Some(true), None);
                    add(
                        Some(tp),
                        "disabled-on-external-mouse",
                        |s, _| s.touchpad.disabled_on_external_mouse = Some(true),
                        None,
                    );
                }
                for m in top.children.iter().filter(|c| c.name == "mouse") {
                    add(Some(m), "natural-scroll", |s, _| s.mouse.natural_scroll = Some(true), None);
                    add(Some(m), "left-handed", |s, _| s.mouse.left_handed = Some(true), None);
                }
                for k in top.children.iter().filter(|c| c.name == "keyboard") {
                    add(Some(k), "numlock", |s, _| s.keyboard.numlock = Some(true), None);
                }
            }
            "gestures" => {
                for hc in top.children.iter().filter(|c| c.name == "hot-corners") {
                    add(Some(hc), "off", |s, _| s.hot_corners = Some(false), None);
                }
            }
            "output" => {
                let name = top.arg(0).and_then(|v| v.as_str()).map(str::to_string);
                add(
                    Some(top),
                    "off",
                    |s, o| s.outputs.entry(o.unwrap_or_default().into()).or_default().enabled = Some(false),
                    name.clone(),
                );
                add(
                    Some(top),
                    "variable-refresh-rate",
                    |s, o| s.outputs.entry(o.unwrap_or_default().into()).or_default().vrr = Some(true),
                    name,
                );
            }
            _ => {}
        }
    }
    found
}

/// Runs `niri validate` on a file. Returns Ok if niri isn't installed (nothing to check with).
fn validate(path: &Path) -> Result<(), String> {
    match Command::new("niri").arg("validate").arg("-c").arg(path).output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stderr);
            // Strip ANSI colors; keep the useful part.
            let clean: String = strip_ansi(&text).lines().filter(|l| !l.contains("DEBUG")).collect::<Vec<_>>().join("\n");
            Err(format!("niri rejected the new config:\n{}", clean.trim()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("couldn't run niri validate: {e}")),
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension(format!("kdl.{}.tmp", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| format!("couldn't write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("couldn't replace {}: {e}", path.display()))
}

/// Writes a candidate file, validates it, and only then moves it into place.
fn write_validated(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension(format!("kdl.{}.check", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| format!("couldn't write {}: {e}", tmp.display()))?;
    let checked = validate(&tmp);
    if checked.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return checked;
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("couldn't replace {}: {e}", path.display()))
}

/// Adds `include "suave.kdl"` to niri's config, taking over the managed flags (recorded into
/// `cfg.niri` so nothing changes). Returns the backup's path.
pub fn connect(cfg: &mut Config) -> Result<PathBuf, String> {
    connect_at(cfg, &config_path(), &suave_path())
}

fn connect_at(cfg: &mut Config, path: &Path, suave_kdl: &Path) -> Result<PathBuf, String> {
    let original = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // niri runs on built-in defaults without a file; start from the documented ones.
            std::fs::read_to_string("/usr/share/doc/niri/default-config.kdl").unwrap_or_default()
        }
        Err(e) => return Err(format!("couldn't read {}: {e}", path.display())),
    };
    let doc = kdl::parse(&original).map_err(|e| format!("couldn't read niri's config: {e}"))?;

    let mut flags = managed_flags(&doc);
    for flag in &flags {
        (flag.apply)(&mut cfg.niri, flag.output.as_deref());
    }

    let mut text = disable_flags(&original, &mut flags);
    if !has_include(&doc) {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(
            "\n// Suave Settings: display, input and power options live in suave.kdl.\n\
             // Options it took over are switched off above with /- (a KDL comment marker).\n\
             include \"suave.kdl\"\n",
        );
    }

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("couldn't create {}: {e}", dir.display()))?;
    }
    // suave.kdl must exist before config.kdl includes it.
    write_at(cfg, suave_kdl)?;

    let backup = backup_path(path);
    if path.exists() {
        std::fs::copy(path, &backup).map_err(|e| format!("couldn't back up {}: {e}", path.display()))?;
    }
    write_validated(path, &text)?;
    Ok(backup)
}

/// Disables nodes in place with KDL's "/-" marker, working from the end so offsets stay valid.
fn disable_flags(src: &str, flags: &mut [ManagedFlag]) -> String {
    flags.sort_by_key(|f| std::cmp::Reverse(f.start));
    let mut text = src.to_string();
    for flag in flags.iter() {
        // niri's parser needs a terminator between a disabled node and a closing brace.
        if text[flag.end..].trim_start_matches([' ', '\t']).starts_with('}') {
            text.insert(flag.end, ';');
        }
        text.insert_str(flag.start, "/-");
    }
    text
}

fn backup_path(path: &Path) -> PathBuf {
    let base = path.with_extension("kdl.suave-backup");
    if !base.exists() {
        return base;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    path.with_extension(format!("kdl.suave-backup-{stamp}"))
}

/// Writes `suave.kdl` if its contents changed. Returns whether it was written.
pub fn write(cfg: &Config) -> Result<bool, String> {
    write_at(cfg, &suave_path())
}

fn write_at(cfg: &Config, path: &Path) -> Result<bool, String> {
    let text = render(cfg, &suave_command());
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("couldn't create {}: {e}", dir.display()))?;
    }
    write_validated(path, &text).map(|()| true)
}

/// Restores `suave.kdl` exactly (used to undo a display change).
pub fn write_raw(text: &str) -> Result<(), String> {
    write_atomic(&suave_path(), text)
}

pub fn read_raw() -> Option<String> {
    std::fs::read_to_string(suave_path()).ok()
}

/// The user's own settings from `config.kdl`, in Suave's terms (for showing current values).
pub fn read_user_settings() -> NiriSettings {
    let mut s = NiriSettings::default();
    let Ok(text) = std::fs::read_to_string(config_path()) else { return s };
    let Ok(doc) = kdl::parse(&text) else { return s };

    for flag in managed_flags(&doc) {
        (flag.apply)(&mut s, flag.output.as_deref());
    }
    let str_of = |n: Option<&Node>| n.and_then(|n| n.arg(0)).and_then(|v| v.as_str()).map(str::to_string);
    let num_of = |n: Option<&Node>| n.and_then(|n| n.arg(0)).and_then(|v| v.as_f64());

    if let Some(xkb) = kdl::find(&doc, &["input", "keyboard", "xkb"]) {
        let split = |v: String| v.split(',').map(|p| p.trim().to_string()).collect::<Vec<_>>();
        s.keyboard.layouts = str_of(xkb.child("layout")).map(split);
        s.keyboard.variants = str_of(xkb.child("variant")).map(split);
        s.keyboard.options = str_of(xkb.child("options"));
    }
    if let Some(k) = kdl::find(&doc, &["input", "keyboard"]) {
        s.keyboard.repeat_delay = num_of(k.child("repeat-delay")).map(|v| v as u32);
        s.keyboard.repeat_rate = num_of(k.child("repeat-rate")).map(|v| v as u32);
    }
    if let Some(tp) = kdl::find(&doc, &["input", "touchpad"]) {
        s.touchpad.drag = tp.child("drag").and_then(|n| n.arg(0)).and_then(|v| v.as_bool());
        s.touchpad.scroll_method = str_of(tp.child("scroll-method"));
        s.touchpad.click_method = str_of(tp.child("click-method"));
        s.touchpad.accel_speed = num_of(tp.child("accel-speed"));
    }
    if let Some(m) = kdl::find(&doc, &["input", "mouse"]) {
        s.mouse.accel_speed = num_of(m.child("accel-speed"));
        s.mouse.accel_profile = str_of(m.child("accel-profile"));
    }
    s
}

/// niri's behaviour when nothing is configured.
pub fn niri_defaults() -> NiriSettings {
    let mut s = NiriSettings::default();
    s.keyboard.layouts = Some(vec!["us".into()]);
    s.keyboard.variants = Some(vec![String::new()]);
    s.keyboard.options = Some(String::new());
    s.keyboard.repeat_delay = Some(600);
    s.keyboard.repeat_rate = Some(25);
    s.keyboard.numlock = Some(false);
    s.touchpad.tap = Some(false);
    s.touchpad.drag = Some(true);
    s.touchpad.drag_lock = Some(false);
    s.touchpad.natural_scroll = Some(false);
    s.touchpad.dwt = Some(false);
    s.touchpad.disabled_on_external_mouse = Some(false);
    s.touchpad.scroll_method = Some("two-finger".into());
    s.touchpad.click_method = Some("button-areas".into());
    s.touchpad.accel_speed = Some(0.0);
    s.mouse.natural_scroll = Some(false);
    s.mouse.left_handed = Some(false);
    s.mouse.accel_speed = Some(0.0);
    s.mouse.accel_profile = Some("adaptive".into());
    s.hot_corners = Some(true);
    s
}

/// Field-by-field: the first `Some` wins.
pub fn merge(layers: &[&NiriSettings]) -> NiriSettings {
    macro_rules! pick {
        ($($f:tt)+) => { layers.iter().find_map(|l| l.$($f)+.clone()) };
    }
    let mut out = NiriSettings {
        cursor_size: pick!(cursor_size),
        animations: pick!(animations),
        shortcuts: BTreeMap::new(),
        keyboard: crate::config::KeyboardSettings {
            layouts: pick!(keyboard.layouts),
            variants: pick!(keyboard.variants),
            options: pick!(keyboard.options),
            repeat_delay: pick!(keyboard.repeat_delay),
            repeat_rate: pick!(keyboard.repeat_rate),
            numlock: pick!(keyboard.numlock),
        },
        touchpad: crate::config::TouchpadSettings {
            tap: pick!(touchpad.tap),
            drag: pick!(touchpad.drag),
            drag_lock: pick!(touchpad.drag_lock),
            natural_scroll: pick!(touchpad.natural_scroll),
            dwt: pick!(touchpad.dwt),
            disabled_on_external_mouse: pick!(touchpad.disabled_on_external_mouse),
            scroll_method: pick!(touchpad.scroll_method),
            click_method: pick!(touchpad.click_method),
            accel_speed: pick!(touchpad.accel_speed),
        },
        mouse: crate::config::MouseSettings {
            natural_scroll: pick!(mouse.natural_scroll),
            left_handed: pick!(mouse.left_handed),
            accel_speed: pick!(mouse.accel_speed),
            accel_profile: pick!(mouse.accel_profile),
        },
        hot_corners: pick!(hot_corners),
        outputs: Default::default(),
    };
    for layer in layers.iter().rev() {
        for (name, o) in &layer.outputs {
            let e = out.outputs.entry(name.clone()).or_default();
            *e = OutputSettings {
                enabled: o.enabled.or(e.enabled),
                mode: o.mode.or(e.mode),
                scale: o.scale.or(e.scale),
                transform: o.transform.clone().or(e.transform.clone()),
                position: o.position.or(e.position),
                vrr: o.vrr.or(e.vrr),
            };
        }
    }
    out
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Builds `suave.kdl`.
pub fn render(cfg: &Config, suave_cmd: &str) -> String {
    let n = &cfg.niri;
    let mut out = String::from(
        "// Generated by Suave Settings. Edits here are overwritten: change these options in\n\
         // Suave Settings, or set your own in config.kdl (before its include line).\n",
    );
    let flag = |lines: &mut Vec<String>, name: &str, on: Option<bool>| {
        if on == Some(true) {
            lines.push(name.to_string());
        }
    };

    // ----- input -----
    let mut input = Vec::new();
    let mut keyboard = Vec::new();
    let mut xkb = Vec::new();
    if let Some(l) = &n.keyboard.layouts {
        xkb.push(format!("layout {}", quote(&l.join(","))));
    }
    if let Some(v) = &n.keyboard.variants {
        xkb.push(format!("variant {}", quote(&v.join(","))));
    }
    if let Some(o) = &n.keyboard.options {
        xkb.push(format!("options {}", quote(o)));
    }
    if !xkb.is_empty() {
        keyboard.push(block("xkb", &xkb));
    }
    if let Some(d) = n.keyboard.repeat_delay {
        keyboard.push(format!("repeat-delay {d}"));
    }
    if let Some(r) = n.keyboard.repeat_rate {
        keyboard.push(format!("repeat-rate {r}"));
    }
    flag(&mut keyboard, "numlock", n.keyboard.numlock);
    if !keyboard.is_empty() {
        input.push(block("keyboard", &keyboard));
    }

    let t = &n.touchpad;
    let mut tp = Vec::new();
    flag(&mut tp, "tap", t.tap);
    if let Some(d) = t.drag {
        tp.push(format!("drag {d}"));
    }
    flag(&mut tp, "drag-lock", t.drag_lock);
    flag(&mut tp, "natural-scroll", t.natural_scroll);
    flag(&mut tp, "dwt", t.dwt);
    flag(&mut tp, "disabled-on-external-mouse", t.disabled_on_external_mouse);
    if let Some(m) = &t.scroll_method {
        tp.push(format!("scroll-method {}", quote(m)));
    }
    if let Some(m) = &t.click_method {
        tp.push(format!("click-method {}", quote(m)));
    }
    if let Some(a) = t.accel_speed {
        tp.push(format!("accel-speed {:.2}", a.clamp(-1.0, 1.0)));
    }
    if !tp.is_empty() {
        input.push(block("touchpad", &tp));
    }

    let m = &n.mouse;
    let mut mouse = Vec::new();
    flag(&mut mouse, "natural-scroll", m.natural_scroll);
    flag(&mut mouse, "left-handed", m.left_handed);
    if let Some(a) = m.accel_speed {
        mouse.push(format!("accel-speed {:.2}", a.clamp(-1.0, 1.0)));
    }
    if let Some(p) = &m.accel_profile {
        mouse.push(format!("accel-profile {}", quote(p)));
    }
    if !mouse.is_empty() {
        input.push(block("mouse", &mouse));
    }
    if !input.is_empty() {
        out.push('\n');
        out.push_str(&block("input", &input));
        out.push('\n');
    }

    // ----- outputs -----
    for (name, o) in &n.outputs {
        let mut lines = Vec::new();
        if o.enabled == Some(false) {
            lines.push("off".to_string());
        }
        if let Some((w, h, r)) = o.mode {
            lines.push(format!("mode \"{w}x{h}@{r:.3}\""));
        }
        if let Some(s) = o.scale {
            lines.push(format!("scale {}", trim_float(s)));
        }
        if let Some(t) = &o.transform {
            lines.push(format!("transform {}", quote(t)));
        }
        if let Some((x, y)) = o.position {
            lines.push(format!("position x={x} y={y}"));
        }
        flag(&mut lines, "variable-refresh-rate", o.vrr);
        if !lines.is_empty() {
            out.push('\n');
            out.push_str(&block(&format!("output {}", quote(name)), &lines));
            out.push('\n');
        }
    }

    if n.hot_corners == Some(false) {
        out.push_str("\ngestures {\n    hot-corners {\n        off\n    }\n}\n");
    }

    if let Some(size) = n.cursor_size {
        out.push_str(&format!("\ncursor {{\n    xcursor-size {}\n}}\n", size.clamp(16, 96)));
    }
    if n.animations == Some(false) {
        out.push_str("\nanimations {\n    off\n}\n");
    }

    // ----- events handled by the shell -----
    let cmd = quote(suave_cmd);
    out.push_str(&format!(
        "\nswitch-events {{\n    lid-close {{ spawn {cmd} \"lid\" \"close\"; }}\n    lid-open {{ spawn {cmd} \"lid\" \"open\"; }}\n}}\n"
    ));
    // Keys changed in Suave Settings replace Suave's own here; niri rejects a key twice in one file.
    let changed: Vec<String> = n
        .shortcuts
        .iter()
        .flat_map(|(key, s)| std::iter::once(key.as_str()).chain(s.from.as_deref()))
        .map(shortcuts::normalize)
        .collect();
    let mut binds = Vec::new();
    for (key, args) in [
        ("XF86AudioRaiseVolume", "\"volume\" \"up\""),
        ("XF86AudioLowerVolume", "\"volume\" \"down\""),
        ("XF86AudioMute", "\"volume\" \"mute\""),
        ("XF86MonBrightnessUp", "\"brightness\" \"up\""),
        ("XF86MonBrightnessDown", "\"brightness\" \"down\""),
        ("XF86AudioMicMute", "\"mic\" \"mute\""),
        // Media keys, handled by the shell (no playerctl needed).
        ("XF86AudioPlay", "\"media\" \"play-pause\""),
        ("XF86AudioPause", "\"media\" \"play-pause\""),
        ("XF86AudioStop", "\"media\" \"stop\""),
        ("XF86AudioNext", "\"media\" \"next\""),
        ("XF86AudioPrev", "\"media\" \"previous\""),
    ] {
        binds.push((key.to_string(), format!("allow-when-locked=true {{ spawn {cmd} {args}; }}")));
    }
    for (key, title, what) in [
        // Replaces niri's default Super+Alt+L, which starts swaylock.
        ("Super+Alt+L", "Lock the Screen", "lock"),
        ("Super+Alt+V", "Clipboard History", "clipboard"),
        ("Super+Alt+E", "Emoji", "emoji"),
        ("Super+Alt+R", "Start or Stop Screen Recording", "record"),
        // Replaces niri's default Ctrl+Alt+Delete, which quits niri straight away.
        ("Ctrl+Alt+Delete", "Power Off, Restart or Log Out", "power-menu"),
    ] {
        binds.push((key.to_string(), format!("hotkey-overlay-title=\"{title}\" {{ spawn {cmd} \"{what}\"; }}")));
    }
    binds.retain(|(key, _)| !changed.contains(&shortcuts::normalize(key)));
    let mut used: Vec<String> = Vec::new();
    for (key, shortcut) in &n.shortcuts {
        if !used.contains(&shortcuts::normalize(key)) {
            used.push(shortcuts::normalize(key));
            binds.push((key.clone(), shortcut.action.clone()));
        }
    }
    for from in n.shortcuts.values().filter_map(|s| s.from.as_ref()) {
        if !used.contains(&shortcuts::normalize(from)) {
            used.push(shortcuts::normalize(from));
            binds.push((from.clone(), shortcuts::DISABLED.to_string()));
        }
    }
    out.push_str("\nbinds {\n");
    for (key, action) in binds {
        out.push_str(&format!("    {key} {action}\n"));
    }
    out.push_str("}\n");

    out
}

fn trim_float(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn block(head: &str, lines: &[String]) -> String {
    let mut s = format!("{head} {{\n");
    for line in lines {
        for l in line.lines() {
            s.push_str("    ");
            s.push_str(l);
            s.push('\n');
        }
    }
    s.push('}');
    s
}

/// Converts niri IPC transform names ("_90", "Flipped180") to config names ("90", "flipped-180").
pub fn transform_from_ipc(name: &str) -> String {
    match name {
        "Normal" => "normal".into(),
        "_90" => "90".into(),
        "_180" => "180".into(),
        "_270" => "270".into(),
        "Flipped" => "flipped".into(),
        "Flipped90" => "flipped-90".into(),
        "Flipped180" => "flipped-180".into(),
        "Flipped270" => "flipped-270".into(),
        other => other.to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{KeyboardSettings, LidAction};

    fn full_config() -> Config {
        let mut cfg = Config::default();
        cfg.niri.keyboard = KeyboardSettings {
            layouts: Some(vec!["us".into(), "de".into()]),
            variants: Some(vec!["".into(), "nodeadkeys".into()]),
            options: Some("grp:alt_shift_toggle".into()),
            repeat_delay: Some(400),
            repeat_rate: Some(30),
            numlock: Some(true),
        };
        cfg.niri.touchpad.tap = Some(true);
        cfg.niri.touchpad.drag = Some(false);
        cfg.niri.touchpad.drag_lock = Some(true);
        cfg.niri.touchpad.natural_scroll = Some(true);
        cfg.niri.touchpad.dwt = Some(true);
        cfg.niri.touchpad.disabled_on_external_mouse = Some(true);
        cfg.niri.touchpad.scroll_method = Some("edge".into());
        cfg.niri.touchpad.click_method = Some("clickfinger".into());
        cfg.niri.touchpad.accel_speed = Some(0.3);
        cfg.niri.mouse.natural_scroll = Some(true);
        cfg.niri.mouse.left_handed = Some(true);
        cfg.niri.mouse.accel_speed = Some(-0.5);
        cfg.niri.mouse.accel_profile = Some("flat".into());
        cfg.niri.hot_corners = Some(false);
        cfg.niri.outputs.insert(
            "eDP-1".into(),
            OutputSettings {
                enabled: Some(true),
                mode: Some((1366, 768, 60.004)),
                scale: Some(1.25),
                transform: Some("90".into()),
                position: Some((0, 0)),
                vrr: Some(true),
            },
        );
        cfg.niri.outputs.insert("HDMI-A-1".into(), OutputSettings { enabled: Some(false), ..Default::default() });
        cfg.lid.on_ac = LidAction::Nothing;
        cfg
    }

    fn niri_accepts(text: &str) -> Result<(), String> {
        if Command::new("niri").arg("--version").output().is_err() {
            return Ok(()); // niri not installed here
        }
        let dir = std::env::temp_dir().join(format!("suave-test-{}-{}", std::process::id(), text.len()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("test.kdl");
        std::fs::write(&file, text).unwrap();
        let result = validate(&file);
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    #[test]
    fn rendered_config_is_valid_for_niri() {
        let text = render(&full_config(), "/home/me/.local/bin/suave");
        niri_accepts(&text).unwrap_or_else(|e| panic!("{e}\n---\n{text}"));
        let minimal = render(&Config::default(), "suave");
        niri_accepts(&minimal).unwrap_or_else(|e| panic!("{e}\n---\n{minimal}"));
        assert!(text.contains("layout \"us,de\""));
        assert!(text.contains("mode \"1366x768@60.004\""));
        assert!(text.contains("scale 1.25"));
        assert!(!minimal.contains("input {"));
    }

    #[test]
    fn connecting_takes_over_flags() {
        let src = "input {\n    touchpad { tap; natural-scroll }\n    mouse {\n        left-handed\n    }\n}\noutput \"HDMI-A-1\" {\n    off\n}\n";
        let doc = kdl::parse(src).unwrap();
        let mut settings = NiriSettings::default();
        let mut flags = managed_flags(&doc);
        for f in &flags {
            (f.apply)(&mut settings, f.output.as_deref());
        }
        assert_eq!(settings.touchpad.tap, Some(true));
        assert_eq!(settings.touchpad.natural_scroll, Some(true));
        assert_eq!(settings.mouse.left_handed, Some(true));
        assert_eq!(settings.outputs["HDMI-A-1"].enabled, Some(false));

        let text = disable_flags(src, &mut flags);
        assert!(text.contains("touchpad { /-tap; /-natural-scroll; }"), "{text}");
        let doc = kdl::parse(&text).unwrap();
        assert!(managed_flags(&doc).is_empty());
        niri_accepts(&text).unwrap();
    }

    #[test]
    fn connect_to_niris_default_config() {
        let Ok(default) = std::fs::read_to_string("/usr/share/doc/niri/default-config.kdl") else { return };
        let dir = std::env::temp_dir().join(format!("suave-connect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.kdl");
        std::fs::write(&config, &default).unwrap();
        let mut cfg = Config::default();
        let backup = connect_at(&mut cfg, &config, &dir.join(INCLUDE_FILE)).unwrap();
        // The default config enables tap and natural-scroll; they now live in suave.kdl.
        assert_eq!(cfg.niri.touchpad.tap, Some(true));
        assert_eq!(cfg.niri.touchpad.natural_scroll, Some(true));
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), default);
        let connected = std::fs::read_to_string(&config).unwrap();
        let doc = kdl::parse(&connected).unwrap();
        assert!(has_include(&doc));
        assert!(managed_flags(&doc).is_empty());
        let ours = std::fs::read_to_string(dir.join(INCLUDE_FILE)).unwrap();
        assert!(ours.contains("    tap\n"), "{ours}");
        // Connecting twice changes nothing more.
        let again = connect_at(&mut cfg, &config, &dir.join(INCLUDE_FILE)).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), connected);
        assert_ne!(again, backup);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_prefers_earlier_layers() {
        let mut ours = NiriSettings::default();
        ours.touchpad.tap = Some(false);
        let mut user = NiriSettings::default();
        user.touchpad.tap = Some(true);
        user.touchpad.accel_speed = Some(0.5);
        let merged = merge(&[&ours, &user, &niri_defaults()]);
        assert_eq!(merged.touchpad.tap, Some(false));
        assert_eq!(merged.touchpad.accel_speed, Some(0.5));
        assert_eq!(merged.touchpad.scroll_method.as_deref(), Some("two-finger"));
    }
}
