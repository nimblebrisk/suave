// SPDX-License-Identifier: GPL-3.0-or-later
//! niri key bindings: reading the ones in effect, and the changes Suave Settings makes.
//!
//! The user's own files are never edited. Changes are written to `suave.kdl`, which niri
//! reads after `config.kdl`, so they win. Moving a shortcut adds the new key and makes the
//! old one do nothing; resetting removes both.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

use crate::kdl::{self, Value};

/// What a turned-off key is bound to.
pub const DISABLED: &str = "hotkey-overlay-title=null { spawn \"true\"; }";

/// One change, stored in Suave's config under its key ("Mod+Shift+T").
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shortcut {
    /// Everything after the key in niri's syntax: properties and the `{ action; }` block.
    pub action: String,
    /// The key this action was moved from, which is turned off.
    pub from: Option<String>,
}

/// A binding as niri would apply it.
#[derive(Clone, Debug, PartialEq)]
pub struct Bind {
    pub key: String,
    /// Same form as [`Shortcut::action`].
    pub action: String,
    /// The overlay title, else a readable form of the action.
    pub title: String,
}

/// A key in one comparable form: niri ignores case and the order of modifiers.
pub fn normalize(key: &str) -> String {
    let mut parts: Vec<String> = key.split('+').map(|p| p.trim().to_lowercase()).collect();
    let last = parts.pop().unwrap_or_default();
    for p in &mut parts {
        *p = match p.as_str() {
            "super" | "win" => "mod".into(),
            "control" => "ctrl".into(),
            other => other.into(),
        };
    }
    parts.sort();
    parts.push(last);
    parts.join("+")
}

/// Adds the bindings in one file's text to `out`; later ones replace earlier ones.
pub fn collect_text(text: &str, out: &mut BTreeMap<String, Bind>) {
    let Ok(doc) = kdl::parse(text) else { return };
    for block in doc.iter().filter(|n| n.name == "binds") {
        for node in &block.children {
            let Some(action) = node.children.first() else { continue };
            let Some(body) = text.get(node.start + node.name.len()..node.end) else { continue };
            let overlay = node.props.iter().find(|(k, _)| k == "hotkey-overlay-title").and_then(|(_, v)| v.as_str());
            let title = overlay.map_or_else(|| describe(&action.name, &action.args), str::to_string);
            out.insert(normalize(&node.name), Bind { key: node.name.clone(), action: body.trim().to_string(), title });
        }
    }
}

/// Reads `path` and everything it includes, in order, skipping files named `skip`.
pub fn collect(path: &Path, skip: &str, out: &mut BTreeMap<String, Bind>) {
    collect_depth(path, skip, out, 0);
}

fn collect_depth(path: &Path, skip: &str, out: &mut BTreeMap<String, Bind>, depth: u8) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let Ok(doc) = kdl::parse(&text) else { return };
    // Includes are positional: a later bind wins wherever it comes from.
    let mut from = 0;
    for node in doc.iter().filter(|n| n.name == "include") {
        let Some(name) = node.arg(0).and_then(|v| v.as_str()) else { continue };
        collect_text(&text[from..node.start], out);
        from = node.end;
        let target = path.parent().map(|d| d.join(name)).unwrap_or_else(|| name.into());
        if depth < 8 && target.file_name() != Some(skip.as_ref()) {
            collect_depth(&target, skip, out, depth + 1);
        }
    }
    collect_text(&text[from..], out);
}

/// "focus-column-left" → "Focus column left"; spawned commands show what they run.
pub fn describe(action: &str, args: &[Value]) -> String {
    let words: Vec<String> = args
        .iter()
        .filter_map(|v| match v {
            Value::Str(s) | Value::Ident(s) => Some(s.clone()),
            Value::Num(n) => Some(n.to_string()),
            _ => None,
        })
        .collect();
    let mut text = match words.split_first() {
        // Suave's own commands read better without the path: "volume up" → "Volume up".
        Some((program, rest)) if action.starts_with("spawn") && Path::new(program).file_name() == Some("suave".as_ref()) => {
            return capitalize(rest.join(" ").replace('-', " "));
        }
        _ if action.starts_with("spawn") => return format!("Run {}", words.join(" ")),
        _ => capitalize(action.replace('-', " ")),
    };
    if !words.is_empty() {
        text.push(' ');
        text.push_str(&words.join(" "));
    }
    text
}

fn capitalize(mut text: String) -> String {
    if let Some(first) = text.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_compare_loosely() {
        assert_eq!(normalize("Shift+Super+T"), normalize("Mod+Shift+t"));
        assert_ne!(normalize("Mod+T"), normalize("Mod+Y"));
    }

    #[test]
    fn reads_binds() {
        let mut out = BTreeMap::new();
        collect_text("binds {\n  Mod+Q repeat=false { close-window; }\n  Mod+T hotkey-overlay-title=\"Terminal\" { spawn \"foot\"; }\n}\n", &mut out);
        let q = &out[&normalize("mod+q")];
        assert_eq!(q.action, "repeat=false { close-window; }");
        assert_eq!(q.title, "Close window");
        assert_eq!(out[&normalize("Mod+T")].title, "Terminal");
        assert_eq!(describe("spawn", &[Value::Str("/usr/bin/suave".into()), Value::Str("media".into()), Value::Str("play-pause".into())]), "Media play pause");
    }
}
