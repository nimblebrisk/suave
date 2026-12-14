// SPDX-License-Identifier: GPL-3.0-or-later
//! Output volume via WirePlumber's `wpctl` (PipeWire). No audio libraries linked.

use gtk::gio;
use std::ffi::OsStr;

const SINK: &str = "@DEFAULT_AUDIO_SINK@";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volume {
    /// 0.0 – 1.0 (may exceed 1.0 if boosted elsewhere).
    pub level: f64,
    pub muted: bool,
}

/// Reads the default sink's volume. Fast (a few ms), so it's fine on the UI thread.
pub fn get() -> Option<Volume> {
    let out = std::process::Command::new("wpctl")
        .args(["get-volume", SINK])
        .output()
        .ok()?;
    parse(&String::from_utf8_lossy(&out.stdout))
}

/// Parses output like `Volume: 0.40 [MUTED]`.
pub fn parse(text: &str) -> Option<Volume> {
    let rest = text.trim().strip_prefix("Volume:")?;
    let level = rest.split_whitespace().next()?.parse().ok()?;
    Some(Volume { level, muted: rest.contains("[MUTED]") })
}

fn run(args: &[&str]) {
    let argv: Vec<&OsStr> = std::iter::once("wpctl").chain(args.iter().copied()).map(OsStr::new).collect();
    // GSubprocess reaps the child for us; we don't need to wait.
    if let Err(e) = gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
        eprintln!("suave: wpctl failed: {e}");
    }
}

pub fn set_level(level: f64) {
    let level = format!("{:.2}", level.clamp(0.0, 1.0));
    run(&["set-volume", SINK, &level]);
}

pub fn set_muted(muted: bool) {
    run(&["set-mute", SINK, if muted { "1" } else { "0" }]);
}

pub fn icon_name(v: Option<Volume>) -> &'static str {
    match v {
        None => "audio-volume-muted-symbolic",
        Some(v) if v.muted || v.level <= 0.0 => "audio-volume-muted-symbolic",
        Some(v) if v.level < 0.34 => "audio-volume-low-symbolic",
        Some(v) if v.level < 0.67 => "audio-volume-medium-symbolic",
        Some(_) => "audio-volume-high-symbolic",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_output() {
        let v = super::parse("Volume: 0.40\n").unwrap();
        assert_eq!(v.level, 0.40);
        assert!(!v.muted);
        let v = super::parse("Volume: 1.00 [MUTED]\n").unwrap();
        assert!(v.muted);
        assert!(super::parse("garbage").is_none());
    }
}
