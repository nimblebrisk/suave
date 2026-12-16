// SPDX-License-Identifier: GPL-3.0-or-later
//! Finding files by name for the launcher. The list of names is made when a search starts and
//! dropped when the launcher closes, so there's no index to keep up to date.

use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 40_000;
const MAX_DEPTH: u32 = 7;
/// Folders full of files nobody looks for by name.
const SKIP: &[&str] = &["node_modules", "target", "__pycache__", "venv"];

pub struct Found {
    pub path: PathBuf,
    /// Lowercased file name.
    name: String,
    pub is_dir: bool,
}

/// Everything under `root`, nearest first, without hidden files.
pub fn index(root: &Path) -> Vec<Found> {
    let mut found = Vec::new();
    let mut folders = std::collections::VecDeque::from([(root.to_path_buf(), 0)]);
    while let Some((folder, depth)) = folders.pop_front() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            // Not following links, which could go round in circles.
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            if is_dir && depth < MAX_DEPTH && !SKIP.contains(&name.as_str()) {
                folders.push_back((entry.path(), depth + 1));
            }
            found.push(Found { path: entry.path(), name: name.to_lowercase(), is_dir });
            if found.len() >= MAX_ENTRIES {
                return found;
            }
        }
    }
    found
}

/// The best `limit` matches for a lowercase `query`: names starting with it come first.
pub fn search<'a>(index: &'a [Found], query: &str, limit: usize) -> Vec<&'a Found> {
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let matches = index.iter().filter(|f| words.iter().all(|w| f.name.contains(w)));
    let mut first = Vec::new();
    let mut rest = Vec::new();
    for f in matches {
        if f.name.starts_with(words[0]) { &mut first } else { &mut rest }.push(f);
        if first.len() >= limit {
            break;
        }
    }
    first.into_iter().chain(rest).take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_by_name() {
        let dir = std::env::temp_dir().join(format!("suave-search-{}", std::process::id()));
        for f in ["a/Tax Report.pdf", "a/b/report.txt", ".hidden/report.md", "node_modules/report.js"] {
            let p = dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        let all = index(&dir);
        let names: Vec<String> = search(&all, "report", 5).iter().map(|f| f.name.clone()).collect();
        assert_eq!(names, ["report.txt", "tax report.pdf"]);
        assert_eq!(search(&all, "tax pdf", 5).len(), 1);
        assert!(search(&all, "", 5).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
