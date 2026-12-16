// SPDX-License-Identifier: GPL-3.0-or-later
//! Searching a folder and everything below it by name, on a background thread. Results
//! stream in batches while the search goes on (the current folder first, then deeper ones),
//! so the first matches show up at once even in a big home folder.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Stop after this many matches: more aren't useful to scroll through.
pub const MAX_RESULTS: usize = 5000;

#[derive(Debug)]
pub struct Hit {
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub mtime: i64,
}

pub enum Event {
    Hits(Vec<Hit>),
    Done { truncated: bool },
}

/// Stops the search when dropped.
pub struct Search {
    stop: Arc<AtomicBool>,
    pub events: async_channel::Receiver<Event>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Lowercase words that must all appear in a name.
pub fn terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

pub fn matches(name: &str, terms: &[String]) -> bool {
    if terms.is_empty() {
        return false;
    }
    let name = name.to_lowercase();
    terms.iter().all(|t| name.contains(t.as_str()))
}

pub fn start(root: PathBuf, query: &str, show_hidden: bool) -> Search {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, events) = async_channel::unbounded();
    let terms = terms(query);
    let flag = stop.clone();
    let _ = std::thread::Builder::new().name("search".into()).spawn(move || {
        let truncated = walk(&root, &terms, show_hidden, &flag, &tx);
        let _ = tx.send_blocking(Event::Done { truncated });
    });
    Search { stop, events }
}

/// Breadth-first, so near matches come first. Returns whether it stopped at the limit.
fn walk(root: &Path, terms: &[String], show_hidden: bool, stop: &AtomicBool, tx: &async_channel::Sender<Event>) -> bool {
    let mut queue = std::collections::VecDeque::from([root.to_path_buf()]);
    let mut batch = Vec::new();
    let mut found = 0;
    let mut last_sent = Instant::now();
    while let Some(dir) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !show_hidden && (name.starts_with('.') || name.ends_with('~')) {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            // Never follow folder links (they can loop) or into the kernel's own folders.
            if kind.is_dir() && !matches!(path.to_str(), Some("/proc" | "/sys" | "/dev" | "/run/user")) {
                queue.push_back(path.clone());
            }
            if matches(&name, terms) {
                // Links show what they point to, like in a folder.
                let meta = std::fs::metadata(&path).or_else(|_| entry.metadata());
                let (is_dir, size, mtime) = match &meta {
                    Ok(m) => (m.is_dir(), m.len(), m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)),
                    Err(_) => (kind.is_dir(), 0, 0),
                };
                batch.push(Hit { path, is_dir, is_symlink: kind.is_symlink(), size, mtime });
                found += 1;
                if found >= MAX_RESULTS {
                    let _ = tx.send_blocking(Event::Hits(std::mem::take(&mut batch)));
                    return true;
                }
            }
            if !batch.is_empty() && (batch.len() >= 200 || last_sent.elapsed() > Duration::from_millis(150)) {
                last_sent = Instant::now();
                if tx.send_blocking(Event::Hits(std::mem::take(&mut batch))).is_err() {
                    return false;
                }
            }
        }
    }
    if !batch.is_empty() {
        let _ = tx.send_blocking(Event::Hits(batch));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_all_words() {
        let t = terms("hol  PHOTO");
        assert!(matches("Holiday photo 2.jpg", &t));
        assert!(!matches("Holiday video.mp4", &t));
        assert!(!matches("anything", &[]));
    }

    #[test]
    fn finds_nested_files() {
        let root = std::env::temp_dir().join(format!("suave-search-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::write(root.join("a/b/Report.txt"), "x").unwrap();
        std::fs::write(root.join(".hidden/report.md"), "x").unwrap();
        std::fs::write(root.join("report-top.txt"), "x").unwrap();
        let s = start(root.clone(), "report", false);
        let mut hits = Vec::new();
        while let Event::Hits(h) = s.events.recv_blocking().unwrap() {
            hits.extend(h);
        }
        let names: Vec<_> = hits.iter().map(|h| h.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        // Breadth-first: the top-level match comes first; hidden folders are skipped.
        assert_eq!(names, ["report-top.txt", "Report.txt"]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
