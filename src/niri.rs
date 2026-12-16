// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal niri IPC client: talks JSON over `$NIRI_SOCKET`.
//!
//! The event stream runs on a background thread and sends full window and workspace
//! snapshots to the GTK main loop. We parse loosely with `serde_json::Value` so the shell keeps working
//! across niri versions that add new fields or events.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: u64,
    pub title: String,
    pub app_id: String,
    pub is_focused: bool,
    /// Higher = focused more recently. Maintained by us, not niri.
    pub focus_serial: u64,
    /// Logical size, rounded; (0, 0) if unknown.
    pub size: (i32, i32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    pub id: u64,
    /// Position on its output, from 1.
    pub idx: u64,
    pub name: Option<String>,
    /// Connector name, e.g. "eDP-1".
    pub output: Option<String>,
    /// Shown on its output.
    pub is_active: bool,
    /// The one with keyboard focus (on the focused output).
    pub is_focused: bool,
    pub is_urgent: bool,
    pub has_windows: bool,
}

/// What the event stream sends to the UI.
#[derive(Clone, Debug)]
pub enum Event {
    Windows(Vec<Window>),
    /// Sorted by output, then position.
    Workspaces(Vec<Workspace>),
    /// A screenshot was taken; the file it was saved to, if any.
    Screenshot(Option<String>),
    /// Whether any program is showing a screen or window to others.
    Sharing(bool),
}

fn socket_path() -> Option<String> {
    std::env::var("NIRI_SOCKET").ok().filter(|s| !s.is_empty())
}

fn parse_window(v: &Value) -> Option<Window> {
    Some(Window {
        id: v.get("id")?.as_u64()?,
        title: v.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
        app_id: v.get("app_id").and_then(Value::as_str).unwrap_or("").to_string(),
        is_focused: v.get("is_focused").and_then(Value::as_bool).unwrap_or(false),
        focus_serial: 0,
        size: v.get("layout").and_then(|l| l.get("window_size")).and_then(parse_size).unwrap_or_default(),
    })
}

fn parse_size(v: &Value) -> Option<(i32, i32)> {
    Some((v.get(0)?.as_f64()?.round() as i32, v.get(1)?.as_f64()?.round() as i32))
}

fn parse_workspace(v: &Value) -> Option<Workspace> {
    let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    Some(Workspace {
        id: v.get("id")?.as_u64()?,
        idx: v.get("idx").and_then(Value::as_u64).unwrap_or(0),
        name: v.get("name").and_then(Value::as_str).map(str::to_string),
        output: v.get("output").and_then(Value::as_str).map(str::to_string),
        is_active: flag("is_active"),
        is_focused: flag("is_focused"),
        is_urgent: flag("is_urgent"),
        has_windows: v.get("active_window_id").is_some_and(|w| !w.is_null()),
    })
}

/// Applies one screencast event. Returns true if it was one.
fn apply_cast_event(event: &Value, casts: &mut BTreeMap<u64, bool>) -> bool {
    let entry = |c: &Value| Some((c.get("stream_id")?.as_u64()?, c.get("is_active").and_then(Value::as_bool).unwrap_or(true)));
    if let Some(e) = event.get("CastsChanged") {
        *casts = e.get("casts").and_then(Value::as_array).into_iter().flatten().filter_map(entry).collect();
    } else if let Some(e) = event.get("CastStartedOrChanged") {
        casts.extend(e.get("cast").and_then(entry));
    } else if let Some(id) = event.get("CastStopped").and_then(|e| e.get("stream_id")).and_then(Value::as_u64) {
        casts.remove(&id);
    } else {
        return false;
    }
    true
}

/// The connector name of the screen with keyboard focus.
pub fn focused_output() -> Option<String> {
    let reply = request_ok(&json!("FocusedOutput")).ok()?;
    reply.get("FocusedOutput")?.get("name")?.as_str().map(str::to_string)
}

/// Applies one workspace event. Returns true if it was one.
fn apply_workspace_event(event: &Value, workspaces: &mut BTreeMap<u64, Workspace>) -> bool {
    if let Some(e) = event.get("WorkspacesChanged") {
        workspaces.clear();
        for w in e.get("workspaces").and_then(Value::as_array).into_iter().flatten() {
            if let Some(w) = parse_workspace(w) {
                workspaces.insert(w.id, w);
            }
        }
    } else if let Some(e) = event.get("WorkspaceActivated") {
        let Some(id) = e.get("id").and_then(Value::as_u64) else { return false };
        let focused = e.get("focused").and_then(Value::as_bool).unwrap_or(false);
        let output = workspaces.get(&id).and_then(|w| w.output.clone());
        for w in workspaces.values_mut() {
            if w.output == output {
                w.is_active = w.id == id;
            }
            if focused {
                w.is_focused = w.id == id;
            }
        }
    } else if let Some(e) = event.get("WorkspaceActiveWindowChanged") {
        let Some(id) = e.get("workspace_id").and_then(Value::as_u64) else { return false };
        if let Some(w) = workspaces.get_mut(&id) {
            w.has_windows = e.get("active_window_id").is_some_and(|w| !w.is_null());
        }
    } else if let Some(e) = event.get("WorkspaceUrgencyChanged") {
        let Some(id) = e.get("id").and_then(Value::as_u64) else { return false };
        if let Some(w) = workspaces.get_mut(&id) {
            w.is_urgent = e.get("urgent").and_then(Value::as_bool).unwrap_or(false);
        }
    } else {
        return false;
    }
    true
}

fn sorted_workspaces(workspaces: &BTreeMap<u64, Workspace>) -> Vec<Workspace> {
    let mut list: Vec<Workspace> = workspaces.values().cloned().collect();
    list.sort_by(|a, b| a.output.cmp(&b.output).then(a.idx.cmp(&b.idx)));
    list
}

/// Starts the event-stream thread.
pub fn spawn_event_stream() -> async_channel::Receiver<Event> {
    let (tx, rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("niri-events".into())
        .spawn(move || {
            if socket_path().is_none() {
                eprintln!("suave: NIRI_SOCKET is not set; running dock without window tracking");
                return;
            }
            loop {
                match run_event_stream(&tx) {
                    Ok(()) => return, // the UI went away
                    Err(e) => eprintln!("suave: niri event stream: {e}; retrying"),
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .expect("failed to spawn niri thread");
    rx
}

fn run_event_stream(tx: &async_channel::Sender<Event>) -> io::Result<()> {
    let path = socket_path().ok_or_else(|| io::Error::other("NIRI_SOCKET not set"))?;
    let mut stream = UnixStream::connect(path)?;
    stream.write_all(b"\"EventStream\"\n")?;
    stream.flush()?;

    let mut windows: BTreeMap<u64, Window> = BTreeMap::new();
    let mut workspaces: BTreeMap<u64, Workspace> = BTreeMap::new();
    let mut serial: u64 = 0;
    // Stream id → whether frames are being sent.
    let mut casts: BTreeMap<u64, bool> = BTreeMap::new();

    for line in BufReader::new(stream).lines() {
        let line = line?;
        let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };

        if apply_workspace_event(&event, &mut workspaces) {
            if tx.send_blocking(Event::Workspaces(sorted_workspaces(&workspaces))).is_err() {
                return Ok(());
            }
            continue;
        }
        if apply_cast_event(&event, &mut casts) {
            if tx.send_blocking(Event::Sharing(casts.values().any(|active| *active))).is_err() {
                return Ok(());
            }
            continue;
        }
        if let Some(e) = event.get("ScreenshotCaptured") {
            let path = e.get("path").and_then(Value::as_str).map(str::to_string);
            if tx.send_blocking(Event::Screenshot(path)).is_err() {
                return Ok(());
            }
            continue;
        }

        let changed = if let Some(e) = event.get("WindowsChanged") {
            let old = std::mem::take(&mut windows);
            for w in e.get("windows").and_then(Value::as_array).into_iter().flatten() {
                if let Some(mut w) = parse_window(w) {
                    w.focus_serial = old.get(&w.id).map_or(0, |o| o.focus_serial);
                    if w.is_focused {
                        serial += 1;
                        w.focus_serial = serial;
                    }
                    windows.insert(w.id, w);
                }
            }
            true
        } else if let Some(e) = event.get("WindowOpenedOrChanged") {
            if let Some(mut w) = e.get("window").and_then(parse_window) {
                w.focus_serial = windows.get(&w.id).map_or(0, |o| o.focus_serial);
                if w.is_focused {
                    for other in windows.values_mut() {
                        other.is_focused = false;
                    }
                    serial += 1;
                    w.focus_serial = serial;
                }
                windows.insert(w.id, w);
            }
            true
        } else if let Some(e) = event.get("WindowClosed") {
            if let Some(id) = e.get("id").and_then(Value::as_u64) {
                windows.remove(&id);
            }
            true
        } else if let Some(e) = event.get("WindowFocusChanged") {
            let focused = e.get("id").and_then(Value::as_u64);
            for w in windows.values_mut() {
                w.is_focused = Some(w.id) == focused;
                if w.is_focused {
                    serial += 1;
                    w.focus_serial = serial;
                }
            }
            true
        } else if let Some(e) = event.get("WindowLayoutsChanged") {
            let mut resized = false;
            for change in e.get("changes").and_then(Value::as_array).into_iter().flatten() {
                let window = change.get(0).and_then(Value::as_u64).and_then(|id| windows.get_mut(&id));
                if let (Some(w), Some(size)) = (window, change.get(1).and_then(|l| l.get("window_size")).and_then(parse_size)) {
                    resized |= w.size != size;
                    w.size = size;
                }
            }
            resized
        } else {
            false
        };

        if changed && tx.send_blocking(Event::Windows(windows.values().cloned().collect())).is_err() {
            return Ok(());
        }
    }
    Err(io::Error::other("niri closed the connection"))
}

/// Sends one request and returns niri's reply.
fn request(req: &Value) -> io::Result<Value> {
    let path = socket_path().ok_or_else(|| io::Error::other("NIRI_SOCKET not set"))?;
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    let mut payload = serde_json::to_vec(req)?;
    payload.push(b'\n');
    stream.write_all(&payload)?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    Ok(serde_json::from_str(&reply)?)
}

fn action(action: Value) {
    match request(&json!({ "Action": action })) {
        Ok(reply) if reply.get("Err").is_some() => eprintln!("suave: niri refused action: {reply}"),
        Ok(_) => {}
        Err(e) => eprintln!("suave: niri action failed: {e}"),
    }
}

pub fn focus_window(id: u64) {
    action(json!({ "FocusWindow": { "id": id } }));
}

pub fn close_window(id: u64) {
    action(json!({ "CloseWindow": { "id": id } }));
}

pub fn focus_workspace(id: u64) {
    action(json!({ "FocusWorkspace": { "reference": { "Id": id } } }));
}

/// Next (`down`) or previous workspace on the focused output.
pub fn focus_workspace_step(down: bool) {
    action(if down { json!({ "FocusWorkspaceDown": {} }) } else { json!({ "FocusWorkspaceUp": {} }) });
}

/// Which screenshot to take. niri saves it (to its screenshot-path) and copies it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Screenshot {
    /// niri's own selection tool: drag a region, or press Space for the whole screen.
    Area,
    Screen,
    Window,
}

pub fn screenshot(kind: Screenshot) {
    action(match kind {
        Screenshot::Area => json!({ "Screenshot": { "show_pointer": false } }),
        Screenshot::Screen => json!({ "ScreenshotScreen": { "write_to_disk": true, "show_pointer": false } }),
        Screenshot::Window => json!({ "ScreenshotWindow": { "write_to_disk": true } }),
    });
}

/// Sends a request and returns the `Ok` payload, or niri's error message.
pub fn request_ok(req: &Value) -> Result<Value, String> {
    match request(req) {
        Ok(reply) => match reply.get("Ok") {
            Some(ok) => Ok(ok.clone()),
            None => Err(reply.get("Err").and_then(Value::as_str).unwrap_or("unexpected reply").to_string()),
        },
        Err(e) => Err(e.to_string()),
    }
}

/// Ends the niri session (logs out), without niri's own confirmation dialog.
pub fn quit() {
    action(json!({ "Quit": { "skip_confirmation": true } }));
}

pub fn power_off_monitors() {
    action(json!({ "PowerOffMonitors": {} }));
}

pub fn power_on_monitors() {
    action(json!({ "PowerOnMonitors": {} }));
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    /// Hz.
    pub refresh: f64,
    pub preferred: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub name: String,
    /// "Make Model", or the connector name if unknown.
    pub description: String,
    pub modes: Vec<Mode>,
    /// Index into `modes`; `None` if the output is off.
    pub current_mode: Option<usize>,
    pub vrr_supported: bool,
    pub vrr_enabled: bool,
    /// Logical layout; `None` if the output is off.
    pub logical: Option<Logical>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Logical {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    /// niri IPC name, e.g. "Normal", "_90", "Flipped180".
    pub transform: String,
}

/// Connected outputs, sorted by name.
pub fn outputs() -> Result<Vec<Output>, String> {
    let reply = request_ok(&json!("Outputs"))?;
    let map = reply.get("Outputs").and_then(Value::as_object).ok_or("unexpected reply")?;
    let mut list: Vec<Output> = map.values().filter_map(parse_output).collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

fn parse_output(v: &Value) -> Option<Output> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let name = s("name");
    let make_model = format!("{} {}", s("make"), s("model")).trim().to_string();
    let modes = v
        .get("modes")
        .and_then(Value::as_array)
        .map(|modes| {
            modes
                .iter()
                .map(|m| Mode {
                    width: m.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
                    height: m.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
                    refresh: m.get("refresh_rate").and_then(Value::as_u64).unwrap_or(0) as f64 / 1000.0,
                    preferred: m.get("is_preferred").and_then(Value::as_bool).unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();
    let logical = v.get("logical").filter(|l| !l.is_null()).map(|l| Logical {
        x: l.get("x").and_then(Value::as_i64).unwrap_or(0) as i32,
        y: l.get("y").and_then(Value::as_i64).unwrap_or(0) as i32,
        width: l.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
        height: l.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
        scale: l.get("scale").and_then(Value::as_f64).unwrap_or(1.0),
        transform: l.get("transform").and_then(Value::as_str).unwrap_or("Normal").to_string(),
    });
    Some(Output {
        description: if make_model.is_empty() { name.clone() } else { make_model },
        name,
        modes,
        current_mode: v.get("current_mode").and_then(Value::as_u64).map(|i| i as usize),
        vrr_supported: v.get("vrr_supported").and_then(Value::as_bool).unwrap_or(false),
        vrr_enabled: v.get("vrr_enabled").and_then(Value::as_bool).unwrap_or(false),
        logical,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    #[test]
    fn workspace_events() {
        let mut ws = BTreeMap::new();
        let ev = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
        assert!(super::apply_workspace_event(
            &ev(r#"{"WorkspacesChanged":{"workspaces":[
                {"id":1,"idx":1,"name":null,"output":"eDP-1","is_urgent":false,"is_active":true,"is_focused":true,"active_window_id":7},
                {"id":2,"idx":2,"name":"web","output":"eDP-1","is_urgent":false,"is_active":false,"is_focused":false,"active_window_id":null},
                {"id":3,"idx":1,"name":null,"output":"HDMI-A-1","is_urgent":false,"is_active":true,"is_focused":false,"active_window_id":null}]}}"#),
            &mut ws
        ));
        assert!(ws[&1].has_windows && !ws[&2].has_windows);
        assert_eq!(ws[&2].name.as_deref(), Some("web"));
        super::apply_workspace_event(&ev(r#"{"WorkspaceActivated":{"id":2,"focused":true}}"#), &mut ws);
        assert!(ws[&2].is_active && ws[&2].is_focused && !ws[&1].is_active && !ws[&1].is_focused);
        // The other screen keeps its own active workspace.
        assert!(ws[&3].is_active);
        super::apply_workspace_event(&ev(r#"{"WorkspaceActiveWindowChanged":{"workspace_id":2,"active_window_id":9}}"#), &mut ws);
        assert!(ws[&2].has_windows);
        super::apply_workspace_event(&ev(r#"{"WorkspaceUrgencyChanged":{"id":1,"urgent":true}}"#), &mut ws);
        assert!(ws[&1].is_urgent);
        assert!(!super::apply_workspace_event(&ev(r#"{"WindowClosed":{"id":1}}"#), &mut ws));
        let sorted = super::sorted_workspaces(&ws);
        assert_eq!(sorted.iter().map(|w| w.id).collect::<Vec<_>>(), vec![3, 1, 2]);
    }

    #[test]
    fn parses_outputs() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"name":"eDP-1","make":"BOE","model":"0x0abc","serial":null,"physical_size":[300,190],
            "modes":[{"width":1920,"height":1080,"refresh_rate":60008,"is_preferred":true},
                     {"width":1280,"height":720,"refresh_rate":59940,"is_preferred":false}],
            "current_mode":0,"is_custom_mode":false,"vrr_supported":false,"vrr_enabled":false,
            "logical":{"x":0,"y":0,"width":1536,"height":864,"scale":1.25,"transform":"Normal"}}"#,
        )
        .unwrap();
        let o = super::parse_output(&v).unwrap();
        assert_eq!(o.description, "BOE 0x0abc");
        assert_eq!(o.modes[0].refresh, 60.008);
        assert_eq!(o.logical.unwrap().scale, 1.25);
    }
}
