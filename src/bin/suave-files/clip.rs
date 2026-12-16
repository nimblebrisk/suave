// SPDX-License-Identifier: GPL-3.0-or-later
//! Copy, cut and paste through the system clipboard, in the formats other file managers
//! and apps use: a file list (text/uri-list), GNOME's "copy or cut" list, and plain paths
//! for pasting into a text field or terminal.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const GNOME_FILES: &str = "x-special/gnome-copied-files";

pub enum Paste {
    Files { files: Vec<gio::File>, cut: bool },
    /// A picture (e.g. a screenshot) to save as a file.
    Image(glib::Bytes),
}

pub fn clipboard() -> Option<gdk::Clipboard> {
    gdk::Display::default().map(|d| d.clipboard())
}

pub fn set(files: &[gio::File], cut: bool) {
    let Some(clipboard) = clipboard() else { return };
    let uris: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
    let gnome = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
    let paths: Vec<String> = files.iter().map(|f| f.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| f.uri().to_string())).collect();
    let provider = gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_bytes(GNOME_FILES, &glib::Bytes::from_owned(gnome.into_bytes())),
        gdk::ContentProvider::for_value(&gdk::FileList::from_array(files).to_value()),
        gdk::ContentProvider::for_value(&paths.join("\n").to_value()),
    ]);
    if let Err(e) = clipboard.set_content(Some(&provider)) {
        eprintln!("suave-files: couldn't copy: {e}");
    }
}

/// Whether the clipboard has something we can paste into a folder.
pub fn can_paste(clipboard: &gdk::Clipboard) -> bool {
    let formats = clipboard.formats();
    formats.contain_mime_type(GNOME_FILES)
        || formats.contain_mime_type("text/uri-list")
        || formats.contains_type(gdk::FileList::static_type())
        || formats.contain_mime_type("image/png")
}

async fn read_all(stream: gio::InputStream) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let chunk = stream.read_bytes_future(64 << 10, glib::Priority::DEFAULT).await.ok()?;
        if chunk.is_empty() {
            return Some(out);
        }
        out.extend_from_slice(&chunk);
        if out.len() > 64 << 20 {
            return None;
        }
    }
}

fn parse_uris(text: &str) -> Vec<gio::File> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| if l.starts_with('/') { gio::File::for_path(l) } else { gio::File::for_uri(l) })
        .collect()
}

pub async fn read(clipboard: &gdk::Clipboard) -> Option<Paste> {
    let formats = clipboard.formats();
    if formats.contain_mime_type(GNOME_FILES)
        && let Ok((stream, _)) = clipboard.read_future(&[GNOME_FILES], glib::Priority::DEFAULT).await
        && let Some(data) = read_all(stream).await
    {
        let text = String::from_utf8_lossy(&data);
        let mut lines = text.lines();
        let cut = lines.next().map(str::trim) == Some("cut");
        let files = parse_uris(&lines.collect::<Vec<_>>().join("\n"));
        if !files.is_empty() {
            return Some(Paste::Files { files, cut });
        }
    }
    if (formats.contains_type(gdk::FileList::static_type()) || formats.contain_mime_type("text/uri-list"))
        && let Ok(value) = clipboard.read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT).await
        && let Ok(list) = value.get::<gdk::FileList>()
    {
        let files = list.files();
        if !files.is_empty() {
            return Some(Paste::Files { files, cut: false });
        }
    }
    if formats.contain_mime_type("image/png")
        && let Ok((stream, _)) = clipboard.read_future(&["image/png"], glib::Priority::DEFAULT).await
        && let Some(data) = read_all(stream).await
    {
        return Some(Paste::Image(glib::Bytes::from_owned(data)));
    }
    None
}

#[cfg(test)]
mod tests {
    use gtk::prelude::*;

    #[test]
    fn parses_uri_lists() {
        let files = super::parse_uris("# comment\nfile:///home/u/a%20b.txt\r\n/home/u/c\n\n");
        let paths: Vec<_> = files.iter().map(|f| f.path().unwrap()).collect();
        assert_eq!(paths, [std::path::PathBuf::from("/home/u/a b.txt"), std::path::PathBuf::from("/home/u/c")]);
    }
}
