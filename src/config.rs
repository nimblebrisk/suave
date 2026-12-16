// SPDX-License-Identifier: GPL-3.0-or-later
//! User configuration, stored as TOML in `$XDG_CONFIG_HOME/suave/config.toml`.
//!
//! Both the shell and Suave Settings read and write this file. Writers always go through
//! [`Config::update`], which re-reads the file first, so neither program overwrites the
//! other's changes. The shell watches the file and applies changes live.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::color::Rgb;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// GTK renderer: "cairo" (CPU, lightest on old GPUs), "gl", "vulkan" or "auto".
    pub renderer: Renderer,
    /// Draw Suave Settings with the GPU (GL renderer) instead of `renderer`: smoother
    /// scrolling for its long pages, at the cost of loading the GPU driver.
    pub settings_gpu: bool,
    /// Draw Suave Files with the GPU, like `settings_gpu`: smoother scrolling through big
    /// folders.
    pub files_gpu: bool,
    /// Desktop file ID of the preferred terminal; empty picks an installed one.
    pub terminal: String,
    /// What screen recordings pick up.
    pub recording_sound: RecordingSound,
    /// Don't look for system updates once a day.
    pub skip_update_check: bool,
    /// Don't restart Wi-Fi when it comes back from sleep without a working connection.
    pub skip_wifi_repair: bool,
    /// Desktop file IDs pinned to the dock, in order (e.g. "firefox.desktop").
    pub pinned: Vec<String>,
    pub colors: Colors,
    /// The colors to go back to while high contrast is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colors_before_contrast: Option<Colors>,
    pub dock: DockConfig,
    pub notifications: NotificationConfig,
    pub calendar: CalendarConfig,
    pub background: BackgroundConfig,
    pub night_light: NightLightConfig,
    pub idle: IdleConfig,
    pub lid: LidConfig,
    pub power: PowerConfig,
    pub lock: LockConfig,
    pub osd: OsdConfig,
    pub clipboard: ClipboardConfig,
    /// Settings Suave writes into niri's config (`~/.config/niri/suave.kdl`).
    pub niri: NiriSettings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalendarConfig {
    /// Calendars subscribed to by their iCal address. These are read, never written.
    pub urls: Vec<String>,
    /// How long before an event to say so; 0 = no reminders.
    pub remind_minutes: u32,
}

impl Default for CalendarConfig {
    fn default() -> Self {
        Self { urls: Vec::new(), remind_minutes: 10 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordingSound {
    #[default]
    None,
    /// What the speakers play.
    System,
    Microphone,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Renderer(pub String);

impl Default for Renderer {
    fn default() -> Self {
        Self("cairo".into())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Colors {
    pub text: String,
    pub accent: String,
    /// Background of the dock, menus and panels.
    pub background: String,
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            text: "#e6e7ee".into(),
            accent: "#7aa2f7".into(),
            background: "#1c1d24".into(),
        }
    }
}

impl Colors {
    pub fn text(&self) -> Rgb {
        Rgb::from_hex(&self.text).unwrap_or(Rgb::new(0.9, 0.9, 0.93))
    }
    pub fn accent(&self) -> Rgb {
        Rgb::from_hex(&self.accent).unwrap_or(Rgb::new(0.48, 0.64, 0.97))
    }
    pub fn background(&self) -> Rgb {
        Rgb::from_hex(&self.background).unwrap_or(Rgb::new(0.11, 0.11, 0.14))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DockPosition {
    #[default]
    Bottom,
    Left,
    Right,
    Top,
}

impl DockPosition {
    pub const ALL: [DockPosition; 4] = [Self::Bottom, Self::Left, Self::Right, Self::Top];

    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bottom => "Bottom",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Top => "Top",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockConfig {
    pub position: DockPosition,
    pub icon_size: i32,
    pub show_clock: bool,
    /// strftime-style format, e.g. "%H:%M" (24h) or "%l:%M %p" (12h).
    pub clock_format: String,
    /// Network, Bluetooth, volume and battery icons next to the clock.
    pub show_status: bool,
    /// Icons apps put in the system tray (Discord, Steam, ...).
    pub show_tray: bool,
    /// Dots for niri's workspaces; click one to go there.
    pub show_workspaces: bool,
    /// Slide out of the way while a window is open; comes back at the screen edge.
    pub auto_hide: bool,
    /// The connector name of the only screen to show the dock on, e.g. "HDMI-A-1"; empty
    /// puts a dock on every screen.
    pub screen: String,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            position: DockPosition::Bottom,
            icon_size: 40,
            show_clock: true,
            clock_format: "%H:%M".into(),
            show_status: true,
            show_tray: true,
            show_workspaces: true,
            auto_hide: false,
            screen: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationConfig {
    /// How long popups stay on screen, in milliseconds.
    pub timeout_ms: u32,
    /// How many notifications the control center remembers.
    pub max_history: usize,
    pub do_not_disturb: bool,
    /// Hold back popups while something is full screen, or the screen is being shared or
    /// recorded.
    pub quiet_when_busy: bool,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            timeout_ms: 5000,
            max_history: 50,
            do_not_disturb: false, quiet_when_busy: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackgroundMode {
    #[default]
    Color,
    Image,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackgroundFit {
    #[default]
    Fill,
    Fit,
    Center,
    Stretch,
    Tile,
}

impl BackgroundFit {
    pub const ALL: [BackgroundFit; 5] = [Self::Fill, Self::Fit, Self::Center, Self::Stretch, Self::Tile];

    pub fn label(self) -> &'static str {
        match self {
            Self::Fill => "Fill screen",
            Self::Fit => "Fit to screen",
            Self::Center => "Center",
            Self::Stretch => "Stretch",
            Self::Tile => "Tile",
        }
    }

    /// The value swaybg's `-m` option expects.
    pub fn swaybg_mode(self) -> &'static str {
        match self {
            Self::Fill => "fill",
            Self::Fit => "fit",
            Self::Center => "center",
            Self::Stretch => "stretch",
            Self::Tile => "tile",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundConfig {
    pub mode: BackgroundMode,
    pub color: String,
    /// Absolute path to an image file.
    pub image: String,
    pub fit: BackgroundFit,
}

impl Default for BackgroundConfig {
    fn default() -> Self {
        Self {
            mode: BackgroundMode::Color,
            color: "#2b2d3a".into(),
            image: String::new(),
            fit: BackgroundFit::Fill,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NightLightSchedule {
    /// Warm all the time while enabled.
    Always,
    /// Warm between `start` and `end`.
    #[default]
    Custom,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NightLightConfig {
    pub enabled: bool,
    /// Color temperature at night, in Kelvin (lower is warmer).
    pub temperature: u32,
    pub schedule: NightLightSchedule,
    /// "HH:MM" when night light turns on.
    pub start: String,
    /// "HH:MM" when it turns off.
    pub end: String,
}

impl Default for NightLightConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            temperature: 4000,
            schedule: NightLightSchedule::Custom,
            start: "20:00".into(),
            end: "07:00".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IdleConfig {
    /// Turn screens off after this many idle minutes; 0 = never.
    pub screen_off_minutes: u32,
    /// Suspend after this many idle minutes; 0 = never.
    pub suspend_minutes: u32,
}

impl Default for IdleConfig {
    fn default() -> Self {
        Self {
            screen_off_minutes: 5,
            suspend_minutes: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LockConfig {
    /// Lock when the screen turns off after being idle (or when the lid action turns it off).
    pub on_screen_off: bool,
    /// Lock before the computer suspends or hibernates, whatever started it.
    pub on_sleep: bool,
    /// Play/pause and skip buttons for music on the lock screen.
    pub show_media: bool,
}

impl Default for LockConfig {
    fn default() -> Self {
        Self { on_screen_off: true, on_sleep: true, show_media: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipboardConfig {
    /// Remember copied text and images (needs wl-clipboard). Kept in memory only.
    pub enabled: bool,
    /// How many copies to remember.
    pub max_items: usize,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self { enabled: false, max_items: 50 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PowerConfig {
    /// Keep the CPU at full speed (Performance mode on computers where
    /// power-profiles-daemon has none). The shell applies it again at login.
    pub cpu_performance: bool,
    /// Stop charging the battery at this percentage. Some laptops forget it at every boot,
    /// so the shell sets it again at login.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charge_limit: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LidAction {
    #[default]
    Suspend,
    Hibernate,
    ScreenOff,
    Nothing,
}

impl LidAction {
    pub const ALL: [LidAction; 4] = [Self::Suspend, Self::Hibernate, Self::ScreenOff, Self::Nothing];

    pub fn label(self) -> &'static str {
        match self {
            Self::Suspend => "Suspend",
            Self::Hibernate => "Hibernate",
            Self::ScreenOff => "Turn off screen",
            Self::Nothing => "Do nothing",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LidConfig {
    pub on_battery: LidAction,
    pub on_ac: LidAction,
}

impl LidConfig {
    /// Whether Suave must take over lid handling from logind (which always suspends).
    pub fn is_custom(&self) -> bool {
        self.on_battery != LidAction::Suspend || self.on_ac != LidAction::Suspend
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OsdPosition {
    #[default]
    Bottom,
    Center,
    Top,
}

impl OsdPosition {
    pub const ALL: [OsdPosition; 3] = [Self::Bottom, Self::Center, Self::Top];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bottom => "Bottom",
            Self::Center => "Center",
            Self::Top => "Top",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OsdConfig {
    /// Show a popup when volume or brightness keys are pressed.
    pub enabled: bool,
    pub position: OsdPosition,
    pub timeout_ms: u32,
    /// Percent per key press.
    pub volume_step: u32,
    pub brightness_step: u32,
}

impl Default for OsdConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            position: OsdPosition::Bottom,
            timeout_ms: 1500,
            volume_step: 5,
            brightness_step: 5,
        }
    }
}

/// Settings rendered into niri's config. `None` means "leave niri's own config alone".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NiriSettings {
    /// Per output, keyed by connector name (e.g. "eDP-1").
    pub outputs: BTreeMap<String, OutputSettings>,
    pub keyboard: KeyboardSettings,
    pub touchpad: TouchpadSettings,
    pub mouse: MouseSettings,
    /// Top-left hot corner opens the overview (niri's default is on).
    pub hot_corners: Option<bool>,
    pub cursor_size: Option<u32>,
    /// `Some(false)` turns niri's animations off.
    pub animations: Option<bool>,
    /// Keyboard shortcuts changed or added in Suave Settings, by key.
    pub shortcuts: BTreeMap<String, crate::shortcuts::Shortcut>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputSettings {
    pub enabled: Option<bool>,
    /// (width, height, refresh in Hz).
    pub mode: Option<(u32, u32, f64)>,
    pub scale: Option<f64>,
    /// niri transform name: "normal", "90", "180", "270", "flipped", ...
    pub transform: Option<String>,
    pub position: Option<(i32, i32)>,
    pub vrr: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyboardSettings {
    /// xkb layouts in order, e.g. ["us", "de"].
    pub layouts: Option<Vec<String>>,
    /// One variant per layout ("" for the default variant).
    pub variants: Option<Vec<String>>,
    /// Full xkb options string, e.g. "grp:alt_shift_toggle,caps:escape".
    pub options: Option<String>,
    pub repeat_delay: Option<u32>,
    pub repeat_rate: Option<u32>,
    pub numlock: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TouchpadSettings {
    pub tap: Option<bool>,
    pub drag: Option<bool>,
    pub drag_lock: Option<bool>,
    pub natural_scroll: Option<bool>,
    pub dwt: Option<bool>,
    pub disabled_on_external_mouse: Option<bool>,
    /// "two-finger" or "edge".
    pub scroll_method: Option<String>,
    /// "button-areas" or "clickfinger".
    pub click_method: Option<String>,
    /// -1.0 – 1.0.
    pub accel_speed: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MouseSettings {
    pub natural_scroll: Option<bool>,
    pub left_handed: Option<bool>,
    pub accel_speed: Option<f64>,
    /// "adaptive" or "flat".
    pub accel_profile: Option<String>,
}

/// Apps offered as initial pins, if installed.
const DEFAULT_PIN_CANDIDATES: &[&str] = &[
    "io.github.nimblebrisk.Suave.Files.desktop",
    "thunar.desktop",
    "pcmanfm.desktop",
    "firefox.desktop",
    "chromium.desktop",
    "foot.desktop",
    "Alacritty.desktop",
    "kitty.desktop",
    "org.wezfurlong.wezterm.desktop",
];

pub fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
}

impl Config {
    pub fn path() -> PathBuf {
        config_home().join("suave").join("config.toml")
    }

    /// Loads the config. Returns `(config, existed)`; a missing or broken file yields defaults.
    pub fn load() -> (Self, bool) {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str(&text) {
                Ok(cfg) => (cfg, true),
                Err(e) => {
                    eprintln!("suave: {} is invalid, using defaults: {e}", path.display());
                    (Self::default(), true)
                }
            },
            Err(_) => {
                let pinned = DEFAULT_PIN_CANDIDATES
                    .iter()
                    .filter(|id| gio_unix::DesktopAppInfo::new(id).is_some())
                    .map(|id| id.to_string())
                    .collect();
                (Self { pinned, ..Self::default() }, false)
            }
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let text = toml::to_string_pretty(self)?;
            if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
                return Ok(()); // unchanged: don't wake up file watchers
            }
            // Write atomically so a crash never leaves a half-written config.
            let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
            std::fs::write(&tmp, text)?;
            std::fs::rename(&tmp, &path)?;
            Ok(())
        })();
        if let Err(e) = result {
            eprintln!("suave: could not save {}: {e}", path.display());
        }
    }

    /// Re-reads the file, applies `change`, saves it and returns the result. Use this for
    /// every write so changes made by the other Suave program aren't lost.
    pub fn update(change: impl FnOnce(&mut Config)) -> Config {
        let (mut cfg, _) = Self::load();
        change(&mut cfg);
        cfg.save();
        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_config_files_still_load() {
        // A 0.1.0 config: everything new must fall back to defaults.
        let old = r##"
renderer = "cairo"
pinned = ["firefox.desktop"]
[colors]
text = "#ffffff"
accent = "#7aa2f7"
background = "#000000"
[dock]
icon_size = 48
show_clock = true
clock_format = "%H:%M"
[notifications]
timeout_ms = 5000
max_history = 50
do_not_disturb = false
"##;
        let cfg: Config = toml::from_str(old).unwrap();
        assert_eq!(cfg.dock.icon_size, 48);
        assert_eq!(cfg.dock.position, DockPosition::Bottom);
        assert_eq!(cfg.idle, IdleConfig::default());
        assert_eq!(cfg.niri, NiriSettings::default());
        assert!(!cfg.settings_gpu && !cfg.files_gpu && !cfg.power.cpu_performance);
        assert!(cfg.lock.on_screen_off && cfg.lock.on_sleep && cfg.lock.show_media);
        assert!(cfg.dock.show_workspaces && !cfg.dock.auto_hide);
        assert_eq!(cfg.clipboard, ClipboardConfig::default());
        assert!(!cfg.clipboard.enabled);
    }

    #[test]
    fn roundtrip() {
        let mut cfg = Config::default();
        cfg.niri.outputs.insert(
            "eDP-1".into(),
            OutputSettings { mode: Some((1920, 1080, 60.0)), scale: Some(1.25), ..Default::default() },
        );
        cfg.niri.touchpad.tap = Some(true);
        cfg.lid.on_ac = LidAction::Nothing;
        let text = toml::to_string_pretty(&cfg).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(cfg, back);
    }
}
