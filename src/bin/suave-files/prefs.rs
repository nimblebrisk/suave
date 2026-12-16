// SPDX-License-Identifier: GPL-3.0-or-later
//! View preferences (grid or list, sorting, hidden files, zoom), remembered between runs in
//! `~/.local/state/suave/files.toml`. They're kept apart from Suave's config.toml so that
//! switching views doesn't make the shell reload its settings.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    #[default]
    Grid,
    List,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SortBy {
    #[default]
    Name,
    Size,
    Modified,
    Type,
}

impl SortBy {
    pub const ALL: [SortBy; 4] = [SortBy::Name, SortBy::Size, SortBy::Modified, SortBy::Type];

    pub fn id(self) -> &'static str {
        match self {
            SortBy::Name => "name",
            SortBy::Size => "size",
            SortBy::Modified => "modified",
            SortBy::Type => "type",
        }
    }

    pub fn from_id(id: &str) -> Option<SortBy> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }
}

/// Icon sizes for the grid and the list, smallest to largest.
pub const GRID_SIZES: [i32; 4] = [48, 64, 96, 128];
pub const LIST_SIZES: [i32; 3] = [16, 24, 32];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub view: ViewMode,
    pub sort: SortBy,
    /// Largest first, newest first, Z to A.
    pub reversed: bool,
    pub show_hidden: bool,
    pub thumbnails: bool,
    pub sidebar: bool,
    pub grid_zoom: usize,
    pub list_zoom: usize,
    pub width: i32,
    pub height: i32,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            view: ViewMode::Grid,
            sort: SortBy::Name,
            reversed: false,
            show_hidden: false,
            thumbnails: true,
            sidebar: true,
            grid_zoom: 1,
            list_zoom: 1,
            width: 960,
            height: 620,
        }
    }
}

impl Prefs {
    fn path() -> PathBuf {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| gtk::glib::home_dir().join(".local/state"))
            .join("suave")
            .join("files.toml")
    }

    pub fn load() -> Self {
        let mut p: Prefs = std::fs::read_to_string(Self::path()).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
        p.grid_zoom = p.grid_zoom.min(GRID_SIZES.len() - 1);
        p.list_zoom = p.list_zoom.min(LIST_SIZES.len() - 1);
        p.width = p.width.clamp(360, 8000);
        p.height = p.height.clamp(300, 8000);
        p
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = toml::to_string(self) {
            let tmp = path.with_extension("toml.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
}
