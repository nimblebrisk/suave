// SPDX-License-Identifier: GPL-3.0-or-later
//! Generates the shell's stylesheet from the three user colors.

use gtk::gdk;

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
.suave-dock-clock {{ font-weight: bold; padding: 0 4px; }}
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
.suave-panel entry {{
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

/* ---------- settings ---------- */
.suave-swatch {{ border-radius: 999px; min-width: 22px; min-height: 22px; padding: 0; border: 2px solid {border}; }}
.suave-swatch:hover {{ border-color: {fg}; }}
"#
    )
}
