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
