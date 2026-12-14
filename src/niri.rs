// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal niri IPC client: talks JSON over `$NIRI_SOCKET`.
//!
//! The event stream runs on a background thread and sends full window snapshots to the
//! GTK main loop. We parse loosely with `serde_json::Value` so the shell keeps working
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
    })
}

/// Starts the event-stream thread. Each message is the complete, current window list.
pub fn spawn_event_stream() -> async_channel::Receiver<Vec<Window>> {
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

fn run_event_stream(tx: &async_channel::Sender<Vec<Window>>) -> io::Result<()> {
    let path = socket_path().ok_or_else(|| io::Error::other("NIRI_SOCKET not set"))?;
    let mut stream = UnixStream::connect(path)?;
    stream.write_all(b"\"EventStream\"\n")?;
    stream.flush()?;

    let mut windows: BTreeMap<u64, Window> = BTreeMap::new();
    let mut serial: u64 = 0;

    for line in BufReader::new(stream).lines() {
        let line = line?;
        let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };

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
        } else {
            false
        };

        if changed && tx.send_blocking(windows.values().cloned().collect()).is_err() {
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
