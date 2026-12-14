// SPDX-License-Identifier: GPL-3.0-or-later
//! Keyboard layouts known to xkeyboard-config (read from its `evdev.lst`).

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutChoice {
    pub layout: String,
    /// Empty for the layout's default variant.
    pub variant: String,
    pub description: String,
}

const LIST: &str = "/usr/share/X11/xkb/rules/evdev.lst";

/// All layouts and variants, sorted by description.
pub fn all() -> Vec<LayoutChoice> {
    std::fs::read_to_string(LIST).map(|t| parse(&t)).unwrap_or_default()
}

fn parse(text: &str) -> Vec<LayoutChoice> {
    let mut out = Vec::new();
    let mut section = "";
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("! ") {
            section = name.trim();
            continue;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((code, rest)) = line.split_once(char::is_whitespace) else { continue };
        let rest = rest.trim();
        match section {
            "layout" => out.push(LayoutChoice {
                layout: code.into(),
                variant: String::new(),
                description: rest.into(),
            }),
            // Variant lines look like "nodeadkeys      de: German (no dead keys)".
            "variant" => {
                if let Some((layout, desc)) = rest.split_once(": ") {
                    out.push(LayoutChoice {
                        layout: layout.into(),
                        variant: code.into(),
                        description: desc.trim().into(),
                    });
                }
            }
            _ => {}
        }
    }
    out.sort_by_key(|c| c.description.to_lowercase());
    out
}

/// A human-readable name, e.g. "German (no dead keys)".
pub fn describe(choices: &[LayoutChoice], layout: &str, variant: &str) -> String {
    choices
        .iter()
        .find(|c| c.layout == layout && c.variant == variant)
        .map(|c| c.description.clone())
        .unwrap_or_else(|| if variant.is_empty() { layout.to_string() } else { format!("{layout} ({variant})") })
}

/// Shortcuts for switching between layouts: (label, xkb option).
pub const SWITCH_OPTIONS: &[(&str, &str)] = &[
    ("None", ""),
    ("Alt + Shift", "grp:alt_shift_toggle"),
    ("Ctrl + Shift", "grp:ctrl_shift_toggle"),
    ("Super + Space", "grp:win_space_toggle"),
    ("Caps Lock", "grp:caps_toggle"),
    ("Right Alt", "grp:toggle"),
];

/// The `grp:` part of an options string ("" if none).
pub fn switch_option(options: &str) -> &str {
    options.split(',').map(str::trim).find(|o| o.starts_with("grp:")).unwrap_or("")
}

/// Replaces the `grp:` option, keeping the others (e.g. "caps:escape").
pub fn with_switch_option(options: &str, grp: &str) -> String {
    let mut parts: Vec<&str> = options
        .split(',')
        .map(str::trim)
        .filter(|o| !o.is_empty() && !o.starts_with("grp:"))
        .collect();
    if !grp.is_empty() {
        parts.push(grp);
    }
    parts.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_layouts_and_variants() {
        let text = "! model\n  pc105  Generic 105-key PC\n\n! layout\n  us              English (US)\n  de              German\n\n! variant\n  nodeadkeys      de: German (no dead keys)\n\n! option\n  grp  Switching\n";
        let list = parse(text);
        assert_eq!(list.len(), 3);
        assert_eq!(describe(&list, "de", "nodeadkeys"), "German (no dead keys)");
        assert_eq!(describe(&list, "xx", ""), "xx");
    }

    #[test]
    fn switch_options() {
        assert_eq!(switch_option("caps:escape,grp:alt_shift_toggle"), "grp:alt_shift_toggle");
        assert_eq!(with_switch_option("caps:escape,grp:alt_shift_toggle", "grp:caps_toggle"), "caps:escape,grp:caps_toggle");
        assert_eq!(with_switch_option("grp:alt_shift_toggle", ""), "");
    }

    #[test]
    fn system_list_loads() {
        if std::path::Path::new(LIST).exists() {
            let all = all();
            assert!(all.iter().any(|c| c.layout == "us" && c.variant.is_empty()));
        }
    }
}
