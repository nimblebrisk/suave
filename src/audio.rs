// SPDX-License-Identifier: GPL-3.0-or-later
//! Volume, microphone and sound devices via WirePlumber's `wpctl` (PipeWire). No audio
//! libraries linked: each read is one short `wpctl` run, made only when something needs it.

use gtk::gio;
use std::ffi::OsStr;

const SINK: &str = "@DEFAULT_AUDIO_SINK@";
const SOURCE: &str = "@DEFAULT_AUDIO_SOURCE@";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volume {
    /// 0.0 – 1.0 (may exceed 1.0 if boosted elsewhere).
    pub level: f64,
    pub muted: bool,
}

/// Reads the default output's volume. Fast (a few ms), so it's fine on the UI thread.
pub fn get() -> Option<Volume> {
    get_node(SINK)
}

/// Reads the default microphone's volume, if there is a microphone.
pub fn mic_get() -> Option<Volume> {
    get_node(SOURCE)
}

fn get_node(node: &str) -> Option<Volume> {
    let out = std::process::Command::new("wpctl").args(["get-volume", node]).output().ok()?;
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

pub fn set_mic_level(level: f64) {
    let level = format!("{:.2}", level.clamp(0.0, 1.0));
    run(&["set-volume", SOURCE, &level]);
}

pub fn set_mic_muted(muted: bool) {
    run(&["set-mute", SOURCE, if muted { "1" } else { "0" }]);
}

/// PipeWire's name for the current output, e.g. for recording what it plays.
pub fn default_sink_name() -> Option<String> {
    let out = std::process::Command::new("wpctl").args(["inspect", "@DEFAULT_AUDIO_SINK@"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| {
        let value = l.trim_start_matches([' ', '*']).strip_prefix("node.name = ")?;
        Some(value.trim_matches('"').to_string())
    })
}

pub fn mic_icon_name(v: Option<Volume>) -> &'static str {
    match v {
        Some(v) if !v.muted && v.level > 0.0 => "audio-input-microphone-symbolic",
        _ => "microphone-disabled-symbolic",
    }
}

/// A sound output (speakers, headphones, HDMI...) or input (microphone).
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: u32,
    pub name: String,
    pub is_default: bool,
    pub volume: Option<Volume>,
}

impl Device {
    /// A guess from the name; PipeWire's names are made for people, so this works well.
    pub fn icon_name(&self, output: bool) -> &'static str {
        let name = self.name.to_lowercase();
        if name.contains("headphone") || name.contains("headset") || name.contains("earbud") || name.contains("buds") {
            "audio-headphones-symbolic"
        } else if name.contains("hdmi") || name.contains("displayport") {
            "video-display-symbolic"
        } else if output {
            "audio-speakers-symbolic"
        } else {
            "audio-input-microphone-symbolic"
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Devices {
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
}

/// Lists outputs and inputs without blocking (one `wpctl status` run). `None` if wpctl
/// isn't installed or PipeWire isn't running.
pub fn devices_async(done: impl FnOnce(Option<Devices>) + 'static) {
    let argv = ["wpctl", "status"].map(OsStr::new);
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
    let Ok(process) = gio::Subprocess::newv(&argv, flags) else { return done(None) };
    process.communicate_utf8_async(None, gio::Cancellable::NONE, move |r| {
        let text = r.ok().and_then(|(out, _)| out);
        done(text.map(|t| parse_status(&t)).filter(|d| !d.outputs.is_empty() || !d.inputs.is_empty()));
    });
}

/// Makes `id` the default output or input. Apps that follow the default move along.
pub fn set_default(id: u32) {
    run(&["set-default", &id.to_string()]);
}

/// Reads the "Audio" part of `wpctl status`:
///
/// ```text
/// Audio
///  ├─ Sinks:
///  │  *   68. Scarlett 2i2 Headphones        [vol: 1.00]
///  │      71. Built-in Audio Analog Stereo   [vol: 0.40 MUTED]
///  ├─ Sources:
/// ```
pub fn parse_status(text: &str) -> Devices {
    #[derive(PartialEq)]
    enum Section {
        Other,
        Sinks,
        Sources,
    }
    let mut devices = Devices::default();
    let mut in_audio = false;
    let mut section = Section::Other;
    for line in text.lines() {
        // Top-level headings ("Audio", "Video", "Settings") start at the first column.
        if !line.starts_with(char::is_whitespace) && !line.is_empty() {
            in_audio = line.trim() == "Audio";
            section = Section::Other;
            continue;
        }
        if !in_audio {
            continue;
        }
        let item = line.trim_start_matches(|c: char| c.is_whitespace() || "│├└─".contains(c));
        if let Some(heading) = item.strip_suffix(':') {
            section = match heading {
                "Sinks" => Section::Sinks,
                "Sources" => Section::Sources,
                _ => Section::Other,
            };
            continue;
        }
        if section == Section::Other {
            continue;
        }
        let (is_default, item) = match item.strip_prefix('*') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, item),
        };
        let Some((id, rest)) = item.split_once(". ") else { continue };
        let Ok(id) = id.trim().parse::<u32>() else { continue };
        let (name, volume) = match rest.rfind("[vol:") {
            Some(i) => {
                let inside = rest[i + 5..].trim_end().trim_end_matches(']');
                let level = inside.split_whitespace().next().and_then(|v| v.parse::<f64>().ok());
                (rest[..i].trim(), level.map(|level| Volume { level, muted: inside.contains("MUTED") }))
            }
            None => (rest.trim(), None),
        };
        let device = Device { id, name: name.to_string(), is_default, volume };
        match section {
            Section::Sinks => devices.outputs.push(device),
            Section::Sources => devices.inputs.push(device),
            Section::Other => {}
        }
    }
    devices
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

    #[test]
    fn parse_devices() {
        let text = "PipeWire 'pipewire-0' [1.4.2, me@box, cookie:1]
 └─ Clients:
        33. pipewire                            [1.4.2, me@box, pid:1]

Audio
 ├─ Devices:
 │      52. GA107 High Definition Audio Controller [alsa]
 │  
 ├─ Sinks:
 │      64. GA107 Digital Stereo (HDMI)         [vol: 0.00]
 │  *   68. Scarlett 2i2 4th Gen Headphones / Line 1-2 [vol: 1.00]
 │      71. Built-in Audio Analog Stereo        [vol: 0.40 MUTED]
 │  
 ├─ Sources:
 │      69. Scarlett 2i2 4th Gen 0              [vol: 1.00]
 │  
 ├─ Filters:
 │    - loopback-2467-20
 │  *   66. alsa_input.usb-Focusrite.HiFi__Mic1__source [Audio/Source]
 │  
 └─ Streams:
        109. Firefox

Video
 ├─ Devices:
 │      60. Webcam                              [v4l2]
 ├─ Sinks:
 │  *   99. Not audio                           [vol: 1.00]
";
        let d = super::parse_status(text);
        assert_eq!(d.outputs.len(), 3);
        assert_eq!(d.outputs[1].id, 68);
        assert!(d.outputs[1].is_default);
        assert_eq!(d.outputs[1].name, "Scarlett 2i2 4th Gen Headphones / Line 1-2");
        assert_eq!(d.outputs[1].icon_name(true), "audio-headphones-symbolic");
        assert_eq!(d.outputs[0].icon_name(true), "video-display-symbolic");
        assert_eq!(d.outputs[2].volume, Some(super::Volume { level: 0.40, muted: true }));
        // The default microphone here is a filter, which isn't listed as a source.
        assert_eq!(d.inputs.len(), 1);
        assert!(!d.inputs[0].is_default);
        assert!(super::parse_status("").outputs.is_empty());
    }
}
