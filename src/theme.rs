// SPDX-License-Identifier: GPL-3.0-or-later
//! Generates the shell's stylesheet from the three user colors.

use gtk::gdk;
use gtk::prelude::*;

use crate::color::Rgb;
use crate::config::Colors;

pub struct Theme {
    provider: gtk::CssProvider,
}

impl Theme {
    pub fn new() -> Self {
        let provider = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_USER,
            );
        }
        Self { provider }
    }

    pub fn apply(&self, colors: &Colors) {
        self.provider.load_from_string(&stylesheet(colors));
    }

    /// Styles a regular application window (Suave Settings) with the user's colors.
    pub fn apply_app(&self, colors: &Colors) {
        self.apply_app_extra(colors, "");
    }

    /// Like [`Theme::apply_app`], plus an app's own styles.
    pub fn apply_app_extra(&self, colors: &Colors, extra: &str) {
        // Base GTK widgets we don't restyle (menus, dialogs) follow the light/dark variant.
        // GTK 4.20 replaced the old dark-theme switch; use whichever this GTK has.
        if let Some(settings) = gtk::Settings::default() {
            let dark = colors.background().luminance() < 0.5;
            let scheme = settings
                .find_property("gtk-interface-color-scheme")
                .and_then(|spec| gtk::glib::EnumClass::with_type(spec.value_type()))
                .and_then(|class| class.to_value_by_nick(if dark { "dark" } else { "light" }));
            if let Some(value) = scheme {
                settings.set_property_from_value("gtk-interface-color-scheme", &value);
            } else {
                settings.set_gtk_application_prefer_dark_theme(dark);
            }
        }
        let mut css = stylesheet(colors);
        css.push_str(&app_stylesheet(colors));
        css.push_str(extra);
        self.provider.load_from_string(&css);
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::new()
    }
}

fn app_stylesheet(colors: &Colors) -> String {
    let text = colors.text();
    let accent = colors.accent();
    let bg = colors.background();

    let fg = text.css(1.0);
    let fg_dim = text.css(0.62);
    let window = bg.css(1.0);
    let sidebar = bg.mix(text, 0.04).css(1.0);
    let surface = bg.mix(text, 0.07).css(1.0);
    let surface_hover = bg.mix(text, 0.13).css(1.0);
    let hover = text.css(0.09);
    let border = text.css(0.10);
    let accent_c = accent.css(1.0);
    let accent_soft = accent.css(0.22);
    let accent_fg = accent.contrast_fg().css(1.0);
    let warn = Rgb::new(0.95, 0.65, 0.25).css(1.0);

    let mut css = String::new();
    // The panel input rules, reused for the app window.
    let mut copying = false;
    for line in stylesheet(colors).lines() {
        // Rules for widgets inside panels (".suave-panel entry ..."), not the panel itself.
        if line.starts_with(".suave-panel ") && !line.starts_with(".suave-panel {") {
            copying = true;
            css.push_str(&line.replacen(".suave-panel ", ".suave-app ", 1));
        } else if copying {
            css.push_str(line);
        }
        if copying {
            css.push('\n');
            copying = !line.trim_end().ends_with('}');
        }
    }
    css.push_str(&format!(
        r#"
window.suave-app, window.suave-app.background {{ background: {window}; color: {fg}; }}
.suave-app headerbar {{
  background: {sidebar}; color: {fg}; box-shadow: none; border-bottom: 1px solid {border};
  min-height: 42px;
}}
.suave-app headerbar button {{ color: {fg}; }}
.suave-app .suave-sidebar {{ background: {sidebar}; border-right: 1px solid {border}; }}
.suave-app .suave-sidebar list {{ background: transparent; }}
.suave-app .suave-sidebar row {{ border-radius: 10px; margin: 2px 8px; padding: 8px 10px; color: {fg}; }}
.suave-app .suave-sidebar row:hover {{ background: {hover}; }}
.suave-app .suave-sidebar row:selected {{ background: {accent_soft}; color: {fg}; }}
.suave-app .suave-page-title {{ font-size: 1.5em; font-weight: bold; }}
.suave-app .suave-group-title {{ font-weight: bold; margin-top: 10px; }}
.suave-app .suave-card {{ padding: 0; }}
.suave-app .suave-row {{ padding: 10px 14px; min-height: 30px; }}
.suave-app .suave-card > separator {{ background: {border}; min-height: 1px; }}
.suave-app .suave-banner {{
  background: {accent_soft}; border-radius: 14px; padding: 12px 14px;
}}
.suave-app .suave-warning {{ color: {warn}; }}
.suave-app label.suave-dim {{ color: {fg_dim}; }}
.suave-app button {{
  background: {surface_hover}; background-image: none; color: {fg};
  border: none; box-shadow: none; border-radius: 10px; padding: 5px 12px; min-height: 22px;
  outline-color: {accent_c};
}}
.suave-app button:hover {{ background: {hover}; }}
.suave-app button.suave-flat {{ background: transparent; }}
.suave-app button.suave-flat:hover {{ background: {hover}; }}
.suave-app button.suave-suggested, .suave-app togglebutton:checked, .suave-app button:checked {{
  background: {accent_c}; color: {accent_fg};
}}
.suave-app button.suave-destructive {{ color: #f7768e; }}
.suave-app button:disabled {{ opacity: 0.5; }}
.suave-app dropdown > button, .suave-app spinbutton, .suave-app colorbutton > button {{
  background: {surface_hover};
}}
.suave-app spinbutton {{
  color: {fg}; border: none; box-shadow: none; border-radius: 10px; padding: 0;
}}
.suave-app spinbutton > text {{ color: {fg}; padding: 0 8px; }}
.suave-app spinbutton > button {{ background: transparent; border-radius: 10px; padding: 4px; }}
.suave-app popover > contents {{ background: {surface}; color: {fg}; border-radius: 12px; }}
.suave-app popover listview > row, .suave-app popover list > row {{ border-radius: 8px; color: {fg}; }}
.suave-app popover listview > row:hover {{ background: {hover}; }}
.suave-app popover listview > row:selected {{ background: {accent_soft}; }}
.suave-app checkbutton check, .suave-app checkbutton radio {{
  background: {surface_hover}; border: 1px solid {border}; color: {accent_fg};
}}
.suave-app checkbutton check:checked, .suave-app checkbutton radio:checked {{ background: {accent_c}; }}
.suave-app list.suave-plain {{ background: transparent; }}
.suave-app list.suave-plain > row {{ border-radius: 10px; padding: 6px 10px; color: {fg}; }}
.suave-app list.suave-plain > row:hover {{ background: {hover}; }}
.suave-app list.suave-plain > row:selected {{ background: {accent_soft}; }}
.suave-app .suave-toast {{ margin: 16px; }}
.suave-app scrolledwindow, .suave-app viewport {{ background: transparent; }}
.suave-app levelbar block.filled {{ background: {accent_c}; }}
.suave-app levelbar block.empty {{ background: {surface_hover}; }}
window.suave-dialog {{ border: 1px solid {border}; border-radius: 14px; }}
.suave-app .suave-display-map {{ background: {surface}; border-radius: 12px; }}

/* Cheap to draw on the CPU (the cairo renderer): blurred shadows and animated transitions
   are the slowest things to paint, and hover transitions repaint rows while scrolling. Thin
   borders mark the edges instead. */
.suave-app .suave-toast, .suave-app popover > contents, tooltip, tooltip.background {{
  box-shadow: none; border: 1px solid {border};
}}
.suave-app popover > arrow {{ box-shadow: none; }}
.suave-app scale slider {{ box-shadow: none; border: 1px solid {border}; }}
.suave-app switch slider, .suave-app checkbutton check, .suave-app checkbutton radio {{ box-shadow: none; }}
.suave-app button, .suave-app switch, .suave-app switch slider, .suave-app scale slider,
.suave-app check, .suave-app radio, .suave-app entry, .suave-app spinbutton, .suave-app row,
.suave-app dropdown > button, .suave-app scrollbar slider, .suave-app levelbar block {{
  transition: none;
}}
.suave-app scrolledwindow > undershoot, .suave-app scrolledwindow > overshoot {{
  background: none; box-shadow: none;
}}
"#
    ));
    css
}

fn stylesheet(colors: &Colors) -> String {
    let text = colors.text();
    let accent = colors.accent();
    let bg = colors.background();

    let fg = text.css(1.0);
    let fg_dim = text.css(0.62);
    let panel = bg.css(0.96);
    let surface = bg.mix(text, 0.07).css(1.0);
    let surface_hover = bg.mix(text, 0.13).css(1.0);
    let hover = text.css(0.09);
    let border = text.css(0.09);
    let accent_c = accent.css(1.0);
    let accent_soft = accent.css(0.22);
    let accent_fg = accent.contrast_fg().css(1.0);

    format!(
        r#"
window.suave-layer {{ background: transparent; color: {fg}; }}
.suave-scrim {{ background: rgba(0,0,0,0.28); }}

/* ---------- shared surfaces ---------- */
.suave-panel {{
  background: {panel}; color: {fg};
  border: 1px solid {border}; border-radius: 18px; padding: 16px;
  box-shadow: 0 6px 18px rgba(0,0,0,0.35);
}}
.suave-card {{ background: {surface}; border-radius: 14px; padding: 12px; }}
.suave-title {{ font-weight: bold; font-size: 1.1em; }}
.suave-heading {{ font-weight: bold; }}
.suave-dim {{ color: {fg_dim}; }}
.suave-small {{ font-size: 0.88em; }}
.suave-clock-big {{ font-size: 2.2em; font-weight: 300; }}

/* ---------- buttons ---------- */
button.suave-btn, button.suave-flat {{
  background: {surface}; background-image: none; color: {fg};
  border: none; box-shadow: none; outline-color: {accent_c};
  border-radius: 10px; padding: 6px 12px; min-height: 0; min-width: 0;
}}
button.suave-flat {{ background: transparent; padding: 6px; }}
button.suave-btn:hover {{ background: {surface_hover}; }}
button.suave-flat:hover {{ background: {hover}; }}
button.suave-btn.suave-suggested, button.suave-btn:checked,
togglebutton.suave-btn:checked {{ background: {accent_c}; color: {accent_fg}; }}
button.suave-btn.suave-suggested:hover {{ background: {accent_c}; }}
button.suave-round {{ border-radius: 999px; padding: 4px; }}

/* ---------- lock screen ---------- */
window.suave-lock {{ background: #000; }}
.suave-lock-dim {{ background: rgba(0,0,0,0.42); }}
.suave-lock label {{ color: #f5f5f8; }}
.suave-lock-time {{ font-size: 5.6em; font-weight: 300; }}
.suave-lock-date {{ font-size: 1.25em; margin-top: 2px; }}
.suave-lock-avatar {{
  background: {accent_c}; color: {accent_fg}; border-radius: 999px;
  min-width: 76px; min-height: 76px; font-size: 2.1em; font-weight: bold;
}}
.suave-lock label.suave-lock-avatar {{ color: {accent_fg}; }}
.suave-lock-name {{ font-size: 1.15em; font-weight: bold; margin: 10px 0 14px 0; }}
.suave-lock entry.suave-lock-entry {{
  background: {panel}; background-image: none; color: {fg}; caret-color: {fg};
  border: 1px solid {border}; border-radius: 999px; box-shadow: none; outline: none;
  min-width: 290px; min-height: 40px; padding: 0 16px;
}}
.suave-lock entry.suave-lock-entry:focus-within {{ border-color: {accent_c}; }}
.suave-lock entry.suave-lock-entry text {{ color: {fg}; }}
.suave-lock entry.suave-lock-entry image {{ color: {fg_dim}; }}
.suave-lock-status {{ margin-top: 12px; min-height: 1.3em; }}
.suave-lock label.suave-lock-error {{ color: #ff9b8f; }}
.suave-lock label.suave-lock-hint {{ color: rgba(245,245,248,0.75); font-size: 0.92em; margin-top: 4px; }}

/* ---------- power menu (looks like the lock screen) ---------- */
.suave-power-scrim {{ background: rgba(0,0,0,0.62); }}
.suave-power-menu label {{ color: #f5f5f8; }}
button.suave-power-choice {{
  background: none; border: none; box-shadow: none; padding: 6px; border-radius: 22px;
}}
.suave-power-circle {{
  background: {panel}; color: {fg}; border: 1px solid {border}; border-radius: 999px;
  min-width: 78px; min-height: 78px;
}}
button.suave-power-choice:hover .suave-power-circle,
button.suave-power-choice:focus-visible .suave-power-circle {{ background: {accent_c}; color: {accent_fg}; border-color: {accent_c}; }}
button.suave-power-choice.suave-armed .suave-power-circle {{ background: #d9483b; color: #fff; border-color: #d9483b; }}
.suave-power-label {{ font-size: 1.05em; font-weight: bold; }}
.suave-power-status {{ min-height: 1.3em; }}
.suave-power-menu label.suave-power-error {{ color: #ff9b8f; }}

/* ---------- password dialog for system changes ---------- */
.suave-auth {{
  background: {panel}; color: {fg}; border: 1px solid {border};
  border-radius: 24px; padding: 24px;
}}
.suave-auth label {{ color: {fg}; }}
.suave-auth label.suave-dim {{ color: {fg_dim}; }}
.suave-auth-icon {{ color: {accent_c}; }}
.suave-auth-title {{ font-size: 1.2em; font-weight: bold; }}
.suave-auth entry {{
  background: {surface}; background-image: none; color: {fg}; caret-color: {fg};
  border: 1px solid {border}; border-radius: 12px; box-shadow: none; outline: none;
  min-height: 38px; padding: 0 12px;
}}
.suave-auth entry:focus-within {{ border-color: {accent_c}; }}
.suave-auth entry text, .suave-auth entry image {{ color: {fg}; }}
.suave-auth-status {{ min-height: 1.3em; }}
.suave-auth label.suave-auth-error {{ color: #ff8a7a; }}
button.suave-auth-button {{
  background: {surface}; background-image: none; color: {fg}; border: none; box-shadow: none;
  border-radius: 12px; min-height: 36px;
}}
button.suave-auth-button:hover {{ background: {surface_hover}; }}
button.suave-auth-button:focus-visible {{ outline: 2px solid {accent_c}; }}
button.suave-auth-ok, button.suave-auth-ok:hover {{ background: {accent_c}; }}
button.suave-auth-ok label {{ color: {accent_fg}; }}
button.suave-auth-ok:disabled {{ opacity: 0.55; }}

/* ---------- control center quick toggles ---------- */
button.suave-tile {{
  background: {surface}; color: {fg}; border: none; box-shadow: none;
  border-radius: 14px; padding: 10px 12px;
}}
button.suave-tile:hover {{ background: {surface_hover}; }}
button.suave-tile.suave-on {{ background: {accent_c}; color: {accent_fg}; }}
button.suave-tile.suave-on label {{ color: {accent_fg}; }}
button.suave-result {{ padding: 8px 12px; border-radius: 10px; }}
button.suave-result.suave-default {{ background: {surface_hover}; }}
button.suave-answer label:not(.suave-dim) {{ font-size: 1.5em; font-weight: 600; }}
.suave-emoji-cell {{ font-size: 1.6em; padding: 4px 0; min-width: 40px; }}
.suave-emoji gridview {{ background: transparent; }}
.suave-emoji gridview > child {{ border-radius: 8px; padding: 0; }}
.suave-emoji gridview > child:hover {{ background: {surface_hover}; }}
button.suave-recording {{ background: #e5484d; color: #ffffff; padding: 4px 8px; min-height: 0; border-radius: 9px; }}
button.suave-recording label, button.suave-recording image {{ color: #ffffff; }}
.suave-activity {{ color: #f5a524; margin: 0 3px; }}
.suave-tile-icon {{ -gtk-icon-size: 18px; }}
.suave-tile-title {{ font-weight: bold; }}
.suave-tile-subtitle {{ font-size: 0.88em; opacity: 0.78; }}

/* ---------- dock ---------- */
.suave-dock {{
  background: {panel}; border: 1px solid {border};
  border-radius: 18px; padding: 5px 6px;
  box-shadow: 0 4px 14px rgba(0,0,0,0.3);
}}
button.suave-dock-item {{
  background: transparent; background-image: none; border: none; box-shadow: none; color: {fg};
  border-radius: 12px; padding: 5px 5px 2px 5px; min-width: 0; min-height: 0;
}}
button.suave-dock-item:hover {{ background: {hover}; }}
button.suave-dock-item:active {{ background: {surface_hover}; }}
.suave-dot {{ background: {fg_dim}; min-width: 4px; min-height: 4px; border-radius: 2px; }}
.suave-dot.focused {{ background: {accent_c}; min-width: 12px; }}
.suave-dock-sep {{ background: {border}; min-width: 1px; margin: 8px 4px; }}
.suave-dock.vertical {{ padding: 6px 5px; }}
.suave-dock.vertical .suave-dock-sep {{ min-width: 0; min-height: 1px; margin: 4px 8px; }}
.suave-dock-clock {{ font-weight: bold; padding: 0 4px; }}

/* ---------- on-screen display ---------- */
.suave-osd {{
  background: {panel}; color: {fg}; border: 1px solid {border};
  border-radius: 999px; padding: 10px 18px; box-shadow: 0 4px 14px rgba(0,0,0,0.3);
}}
.suave-osd progressbar trough {{ background: {surface_hover}; min-height: 6px; border-radius: 3px; border: none; }}
.suave-osd progressbar progress {{ background: {accent_c}; min-height: 6px; min-width: 0; margin: 0; border-radius: 3px; border: none; }}
.suave-osd progressbar:disabled progress {{ background: {fg_dim}; }}
.suave-osd-value {{ font-weight: bold; font-feature-settings: "tnum"; }}
.suave-badge {{
  background: {accent_c}; color: {accent_fg}; border-radius: 999px;
  font-size: 0.75em; font-weight: bold; padding: 0 5px; min-width: 8px;
}}

/* ---------- launcher ---------- */
.suave-launcher flowbox {{ background: transparent; }}
.suave-launcher flowboxchild {{
  border-radius: 14px; padding: 10px 4px; background: transparent; color: {fg};
  outline: none;
}}
.suave-launcher flowboxchild:hover {{ background: {hover}; }}
.suave-launcher flowboxchild:selected,
.suave-launcher flowboxchild:focus-visible {{ background: {accent_soft}; color: {fg}; }}
.suave-launcher scrolledwindow {{ background: transparent; }}

/* ---------- inputs ---------- */
.suave-panel entry, .suave-popover entry {{
  background: {surface}; background-image: none; color: {fg}; caret-color: {accent_c};
  border: 1px solid {border}; border-radius: 12px; box-shadow: none; outline: none;
  padding: 4px 10px; min-height: 30px;
}}
.suave-panel entry:focus-within {{ border-color: {accent_c}; }}
.suave-panel entry selection {{ background: {accent_soft}; color: {fg}; }}
.suave-panel scale trough {{ background: {surface_hover}; min-height: 6px; border-radius: 3px; border: none; }}
.suave-panel scale highlight {{ background: {accent_c}; border-radius: 3px; border: none; margin: 0; min-height: 6px; }}
.suave-panel scale slider {{
  background: {fg}; min-width: 16px; min-height: 16px; margin: -6px;
  border-radius: 999px; border: none; box-shadow: 0 1px 3px rgba(0,0,0,0.4);
}}
.suave-panel switch {{ background: {surface_hover}; border: none; box-shadow: none; }}
.suave-panel switch:checked {{ background: {accent_c}; }}
.suave-panel switch slider {{ background: {fg}; border: none; box-shadow: none; }}
.suave-panel switch:checked slider {{ background: {accent_fg}; }}
.suave-panel scrollbar {{ background: transparent; border: none; }}
.suave-panel scrollbar slider {{ background: {hover}; }}

/* ---------- menus ---------- */
popover.suave-popover > contents, popover.suave-popover > arrow {{
  background: {panel}; color: {fg}; border: 1px solid {border};
}}
popover.suave-popover > contents {{ border-radius: 14px; padding: 6px; }}
popover.suave-popover button.suave-flat {{ padding: 6px 12px; }}
popover.suave-popover label {{ color: {fg}; }}

/* ---------- notifications ---------- */
.suave-toast {{
  background: {panel}; color: {fg}; border: 1px solid {border};
  border-radius: 16px; padding: 12px; box-shadow: 0 4px 14px rgba(0,0,0,0.3);
}}
.suave-toast.critical, .suave-card.critical {{ border: 1px solid {accent_c}; }}

/* ---------- media ---------- */
.suave-media {{ background: {surface}; border-radius: 14px; padding: 12px; }}
.suave-media-art {{ border-radius: 10px; background: {surface_hover}; }}
.suave-media-noart {{ color: {fg_dim}; -gtk-icon-size: 24px; }}
.suave-media-title {{ font-weight: bold; }}
.suave-media-artist {{ color: {fg_dim}; font-size: 0.92em; }}
button.suave-media-app {{
  background: none; border: none; box-shadow: none; color: {fg_dim};
  padding: 0 4px 0 0; margin-bottom: 2px; min-height: 0; border-radius: 6px;
}}
button.suave-media-app:hover {{ color: {fg}; }}
button.suave-media-app:disabled {{ color: {fg_dim}; }}
button.suave-media-btn {{
  background: transparent; background-image: none; border: none; box-shadow: none; color: {fg};
  border-radius: 999px; padding: 6px; min-width: 0; min-height: 0;
}}
button.suave-media-btn:hover {{ background: {hover}; }}
button.suave-media-btn:disabled {{ color: {fg_dim}; opacity: 0.5; }}
button.suave-media-btn.suave-media-play {{ background: {accent_c}; color: {accent_fg}; padding: 8px; }}
button.suave-media-btn.suave-media-play:hover {{ background: {accent_c}; opacity: 0.9; }}
scale.suave-media-progress trough {{ min-height: 4px; }}
scale.suave-media-progress highlight {{ min-height: 4px; }}
scale.suave-media-progress slider {{ min-width: 12px; min-height: 12px; margin: -5px; }}
.suave-tabular {{ font-feature-settings: "tnum"; }}
/* the lock screen's music pill */
.suave-lock-media {{
  background: {panel}; color: {fg}; border: 1px solid {border};
  border-radius: 999px; padding: 6px 8px 6px 6px; box-shadow: 0 4px 14px rgba(0,0,0,0.3);
}}
.suave-lock .suave-lock-media label {{ color: {fg}; }}
.suave-lock .suave-lock-media label.suave-media-artist {{ color: {fg_dim}; }}
.suave-lock-media .suave-media-art {{ border-radius: 999px; }}

/* ---------- control center: sound devices and screenshots ---------- */
.suave-devices {{ margin-top: 2px; }}
button.suave-device {{ padding: 6px 8px; border-radius: 10px; }}
button.suave-device.suave-on {{ background: {accent_soft}; }}
button.suave-shot {{ padding: 7px 8px; }}

/* ---------- dock: workspaces and calendar ---------- */
.suave-workspaces {{ padding: 0 2px; }}
button.suave-ws {{
  background: transparent; background-image: none; border: none; box-shadow: none;
  border-radius: 8px; padding: 8px 3px; min-width: 0; min-height: 0;
}}
button.suave-ws.vertical {{ padding: 3px 8px; }}
button.suave-ws:hover {{ background: {hover}; }}
.suave-ws-dot {{ background: {border}; min-width: 7px; min-height: 7px; border-radius: 999px; }}
.suave-ws-dot.occupied {{ background: {fg_dim}; }}
.suave-ws-dot.active {{ background: {accent_c}; min-width: 18px; }}
.suave-ws.vertical .suave-ws-dot.active {{ min-width: 7px; min-height: 18px; }}
.suave-ws-dot.urgent {{ background: #e5584a; }}
.suave-dock-strip {{ background: rgba(0,0,0,0.01); }}
button.suave-event-delete {{ padding: 0 4px; min-height: 0; min-width: 0; }}
calendar.suave-calendar > grid > label:checked {{ text-decoration: underline; }}
popover.suave-calendar-popover > contents {{ padding: 14px; }}
.suave-calendar-date {{ font-size: 1.3em; font-weight: bold; }}
calendar.suave-calendar {{
  background: transparent; color: {fg}; border: none; padding: 0;
}}
calendar.suave-calendar > header {{ background: transparent; border: none; }}
calendar.suave-calendar > header button {{
  background: transparent; background-image: none; border: none; box-shadow: none; color: {fg};
  border-radius: 8px; min-height: 0; padding: 4px;
}}
calendar.suave-calendar > header button:hover {{ background: {hover}; }}
calendar.suave-calendar > header label {{ font-weight: bold; }}
calendar.suave-calendar > grid > label {{ border-radius: 999px; min-width: 30px; min-height: 30px; margin: 1px; }}
calendar.suave-calendar > grid > label.day-name {{ color: {fg_dim}; font-size: 0.85em; }}
calendar.suave-calendar > grid > label.other-month {{ color: {fg_dim}; opacity: 0.45; }}
calendar.suave-calendar > grid > label.today {{ background: {accent_c}; color: {accent_fg}; font-weight: bold; box-shadow: none; }}
calendar.suave-calendar > grid > label:selected:not(.today) {{ background: {accent_soft}; color: {fg}; }}
calendar.suave-calendar > grid > label:focus {{ outline: none; }}

/* ---------- clipboard history ---------- */
.suave-clipboard scrolledwindow, list.suave-clipboard-list {{ background: transparent; }}
list.suave-clipboard-list > row {{ border-radius: 12px; padding: 0; margin-bottom: 4px; outline: none; background: {surface}; color: {fg}; }}
list.suave-clipboard-list > row:hover {{ background: {surface_hover}; }}
list.suave-clipboard-list > row:selected {{ background: {accent_soft}; color: {fg}; }}
.suave-clipboard-item {{ padding: 10px 8px 10px 12px; }}
.suave-clipboard-image {{ border-radius: 8px; }}

/* ---------- notification picture ---------- */
.suave-notification-image {{ border-radius: 8px; }}

/* ---------- settings ---------- */
.suave-swatch {{ border-radius: 999px; min-width: 22px; min-height: 22px; padding: 0; border: 2px solid {border}; }}
.suave-swatch:hover {{ border-color: {fg}; }}
"#
    )
}
