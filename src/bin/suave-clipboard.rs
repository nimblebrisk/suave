// SPDX-License-Identifier: GPL-3.0-or-later
//! `suave-clipboard store MAX`: remembers one copy for Suave's clipboard history.
//!
//! The shell runs `wl-paste --watch suave-clipboard store MAX` while clipboard history is on,
//! so this runs once per copy. It uses only the standard library (no GTK), so it starts
//! and finishes in a millisecond or two.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("store") => {
            let max = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(50);
            if let Err(e) = suave::clipboard::store_from_stdin(max) {
                eprintln!("suave-clipboard: {e}");
                std::process::exit(1);
            }
        }
        Some("clear") => suave::clipboard::clear(&suave::clipboard::history_dir()),
        Some("-V" | "--version") => println!("suave-clipboard {}", env!("CARGO_PKG_VERSION")),
        _ => {
            eprintln!("Usage: suave-clipboard store MAX   (run by wl-paste --watch)\n       suave-clipboard clear");
            std::process::exit(2);
        }
    }
}
