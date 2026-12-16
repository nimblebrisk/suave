// SPDX-License-Identifier: GPL-3.0-or-later
//! File operations (copy, move, trash, delete, restore, empty trash), each on its own
//! background thread so the window never freezes. The thread reports progress at most ten
//! times a second, and when a name is already taken it asks the window what to do and waits.

use gtk::gio;
use gtk::prelude::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::trash;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Copy,
    Move,
    Trash,
    Delete,
    Restore,
    EmptyTrash,
}

impl Kind {
    /// "Copying", "Moving", … for the progress line.
    pub fn verb(self) -> &'static str {
        match self {
            Kind::Copy => "Copying",
            Kind::Move => "Moving",
            Kind::Trash => "Moving to Trash",
            Kind::Delete => "Deleting",
            Kind::Restore => "Restoring",
            Kind::EmptyTrash => "Emptying Trash",
        }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Progress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub done_items: u64,
    pub total_items: u64,
    pub current: String,
}

impl Progress {
    pub fn fraction(&self) -> f64 {
        if self.total_bytes > 0 {
            (self.done_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0)
        } else if self.total_items > 0 {
            (self.done_items as f64 / self.total_items as f64).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// A name that is already taken where something is going.
#[derive(Clone, Debug)]
pub struct Conflict {
    pub name: String,
    pub folder: String,
    pub source_is_dir: bool,
    pub dest_is_dir: bool,
    pub source: (u64, i64),
    pub dest: (u64, i64),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    Replace,
    Merge,
    Skip,
    KeepBoth,
    Cancel,
}

pub struct Answer {
    pub choice: Choice,
    pub for_all: bool,
}

#[derive(Default, Debug)]
pub struct Report {
    pub cancelled: bool,
    pub errors: Vec<String>,
    /// Top-level results: copies, moved items, restored items.
    pub created: Vec<gio::File>,
    /// What moved where (for Undo).
    pub moved: Vec<(gio::File, gio::File)>,
    pub trashed: Vec<trash::Item>,
    /// Files on drives without a trash: they can only be deleted.
    pub untrashable: Vec<gio::File>,
}

pub enum Event {
    Progress(Progress),
    Conflict(Conflict),
    Done(Report),
}

pub struct Handle {
    pub events: async_channel::Receiver<Event>,
    pub answers: async_channel::Sender<Answer>,
    pub cancel: gio::Cancellable,
}

/// Starts an operation. `dest` is the target folder for Copy and Move.
pub fn start(kind: Kind, sources: Vec<gio::File>, dest: Option<gio::File>) -> Handle {
    let (tx, events) = async_channel::unbounded();
    let (answers, answers_rx) = async_channel::bounded(1);
    let cancel = gio::Cancellable::new();
    let worker_cancel = cancel.clone();
    let _ = std::thread::Builder::new().name("file-operation".into()).spawn(move || {
        let mut w = Worker {
            tx,
            answers: answers_rx,
            cancel: worker_cancel,
            progress: Progress::default(),
            last_sent: Instant::now(),
            file_choice: None,
            dir_choice: None,
            report: Report::default(),
        };
        match kind {
            Kind::Copy => w.copy_all(&sources, dest.as_ref()),
            Kind::Move => w.move_all(&sources, dest.as_ref()),
            Kind::Trash => w.trash_all(&sources),
            Kind::Delete => w.delete_all(&sources),
            Kind::Restore => w.restore_all(&sources),
            Kind::EmptyTrash => w.empty_trash(),
        }
        w.report.cancelled = w.cancel.is_cancelled();
        let report = std::mem::take(&mut w.report);
        let _ = w.tx.send_blocking(Event::Progress(w.progress.clone()));
        let _ = w.tx.send_blocking(Event::Done(report));
    });
    Handle { events, answers, cancel }
}

const SCAN_ATTRS: &str = "standard::name,standard::type,standard::size,time::modified";

struct Worker {
    tx: async_channel::Sender<Event>,
    answers: async_channel::Receiver<Answer>,
    cancel: gio::Cancellable,
    progress: Progress,
    last_sent: Instant,
    file_choice: Option<Choice>,
    dir_choice: Option<Choice>,
    report: Report,
}

/// Where a copy or move goes once a name clash is settled.
enum Target {
    Fresh(gio::File),
    Merge(gio::File),
    Replace(gio::File),
}

impl Worker {
    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    fn send_progress(&mut self, force: bool) {
        if force || self.last_sent.elapsed() >= Duration::from_millis(100) {
            self.last_sent = Instant::now();
            let _ = self.tx.send_blocking(Event::Progress(self.progress.clone()));
        }
    }

    fn error(&mut self, file: &gio::File, e: &gtk::glib::Error) {
        if e.matches(gio::IOErrorEnum::Cancelled) {
            return;
        }
        let name = display_name(file);
        let msg = e.message();
        // GIO messages often repeat the path; keep just the reason.
        let reason = msg.rsplit(": ").next().unwrap_or(msg);
        self.report.errors.push(format!("{name}: {reason}"));
    }

    /// Adds up sizes and item counts, for the progress bar.
    fn scan(&mut self, files: &[gio::File]) {
        self.progress.current = "Preparing…".into();
        self.send_progress(true);
        let mut stack: Vec<gio::File> = files.to_vec();
        while let Some(f) = stack.pop() {
            if self.cancelled() {
                return;
            }
            let Ok(info) = f.query_info(SCAN_ATTRS, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, Some(&self.cancel)) else {
                continue;
            };
            self.progress.total_items += 1;
            if info.file_type() == gio::FileType::Directory {
                if let Ok(children) = f.enumerate_children(SCAN_ATTRS, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, Some(&self.cancel)) {
                    for child in children.flatten() {
                        if child.file_type() == gio::FileType::Directory {
                            stack.push(f.child(child.name()));
                        } else {
                            self.progress.total_items += 1;
                            self.progress.total_bytes += child.size().max(0) as u64;
                        }
                    }
                }
            } else {
                self.progress.total_bytes += info.size().max(0) as u64;
            }
            self.send_progress(false);
        }
    }

    fn item_done(&mut self) {
        self.progress.done_items += 1;
        self.send_progress(false);
    }

    /// Asks the window what to do about a name clash (unless "for all" was picked before).
    fn ask(&mut self, conflict: Conflict) -> Choice {
        let both_dirs = conflict.source_is_dir && conflict.dest_is_dir;
        let remembered = if both_dirs { self.dir_choice } else { self.file_choice };
        if let Some(choice) = remembered {
            return choice;
        }
        if self.tx.send_blocking(Event::Conflict(conflict)).is_err() {
            return Choice::Cancel;
        }
        let Ok(answer) = self.answers.recv_blocking() else { return Choice::Cancel };
        if answer.choice == Choice::Cancel {
            self.cancel.cancel();
        } else if answer.for_all {
            if both_dirs {
                self.dir_choice = Some(answer.choice);
            } else {
                self.file_choice = Some(answer.choice);
            }
        }
        answer.choice
    }

    /// Settles what happens when `target` exists. `None` means skip.
    fn resolve(&mut self, source_info: &gio::FileInfo, target: gio::File) -> Option<Target> {
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        let Ok(existing) = target.query_info(SCAN_ATTRS, flags, Some(&self.cancel)) else {
            return Some(Target::Fresh(target));
        };
        let source_is_dir = source_info.file_type() == gio::FileType::Directory;
        let dest_is_dir = existing.file_type() == gio::FileType::Directory;
        let parent = target.parent()?;
        let choice = self.ask(Conflict {
            name: display_name(&target),
            folder: display_name(&parent),
            source_is_dir,
            dest_is_dir,
            source: (source_info.size().max(0) as u64, mtime(source_info)),
            dest: (existing.size().max(0) as u64, mtime(&existing)),
        });
        match choice {
            Choice::Skip | Choice::Cancel => None,
            Choice::KeepBoth => {
                let name = target.basename()?.to_string_lossy().into_owned();
                Some(Target::Fresh(gio::File::for_path(unique_path(&parent.path()?, &name))))
            }
            Choice::Merge if source_is_dir && dest_is_dir => Some(Target::Merge(target)),
            Choice::Merge | Choice::Replace => {
                if dest_is_dir {
                    // A folder is replaced by removing it first.
                    if let Err(e) = delete_tree(&target, &self.cancel) {
                        self.error(&target, &e);
                        return None;
                    }
                    Some(Target::Fresh(target))
                } else if source_is_dir {
                    if let Err(e) = target.delete(Some(&self.cancel)) {
                        self.error(&target, &e);
                        return None;
                    }
                    Some(Target::Fresh(target))
                } else {
                    Some(Target::Replace(target))
                }
            }
        }
    }

    fn copy_all(&mut self, sources: &[gio::File], dest: Option<&gio::File>) {
        let Some(dest) = dest else { return };
        self.scan(sources);
        for source in sources {
            if self.cancelled() {
                break;
            }
            let Some(name) = source.basename() else { continue };
            let mut target = dest.child(&name);
            if target.equal(source) {
                // Pasting into the same folder makes a copy next to it.
                if let Some(dir) = dest.path() {
                    target = gio::File::for_path(unique_path(&dir, &name.to_string_lossy()));
                }
            } else if is_inside(&target, source) {
                self.report.errors.push(format!("{}: can't copy a folder into itself", display_name(source)));
                continue;
            }
            if let Some(done) = self.copy_tree(source, target) {
                self.report.created.push(done);
            }
        }
    }

    /// Copies a file or a whole folder. Returns where it went, or `None` if skipped or failed.
    fn copy_tree(&mut self, source: &gio::File, target: gio::File) -> Option<gio::File> {
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        let info = match source.query_info(SCAN_ATTRS, flags, Some(&self.cancel)) {
            Ok(i) => i,
            Err(e) => {
                self.error(source, &e);
                return None;
            }
        };
        self.progress.current = display_name(source);
        let size = info.size().max(0) as u64;
        let target = match self.resolve(&info, target) {
            Some(t) => t,
            None => {
                self.progress.done_bytes += size;
                self.item_done();
                return None;
            }
        };
        if info.file_type() == gio::FileType::Directory {
            let dir = match target {
                Target::Merge(d) => d,
                Target::Fresh(d) | Target::Replace(d) => {
                    if let Err(e) = d.make_directory(Some(&self.cancel)) {
                        self.error(&d, &e);
                        return None;
                    }
                    d
                }
            };
            self.item_done();
            match source.enumerate_children("standard::name", flags, Some(&self.cancel)) {
                Ok(children) => {
                    for child in children.flatten() {
                        if self.cancelled() {
                            break;
                        }
                        let name = child.name();
                        self.copy_tree(&source.child(&name), dir.child(&name));
                    }
                }
                Err(e) => self.error(source, &e),
            }
            // Keep the folder's date and permissions.
            let _ = source.copy_attributes(&dir, gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::ALL_METADATA, gio::Cancellable::NONE);
            Some(dir)
        } else {
            let (file, overwrite) = match target {
                Target::Replace(f) => (f, true),
                Target::Fresh(f) | Target::Merge(f) => (f, false),
            };
            let mut copy_flags = gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::ALL_METADATA;
            if overwrite {
                copy_flags |= gio::FileCopyFlags::OVERWRITE;
            }
            let base = self.progress.done_bytes;
            let cancel = self.cancel.clone();
            let result = {
                let mut on_progress = |current: i64, _total: i64| {
                    self.progress.done_bytes = base + current.max(0) as u64;
                    self.send_progress(false);
                };
                source.copy(&file, copy_flags, Some(&cancel), Some(&mut on_progress))
            };
            self.progress.done_bytes = base + size;
            self.item_done();
            match result {
                Ok(()) => Some(file),
                Err(e) => {
                    self.error(source, &e);
                    // Don't leave half a file behind.
                    if !overwrite {
                        let _ = file.delete(gio::Cancellable::NONE);
                    }
                    None
                }
            }
        }
    }

    fn move_all(&mut self, sources: &[gio::File], dest: Option<&gio::File>) {
        let Some(dest) = dest else { return };
        self.progress.total_items = sources.len() as u64;
        let mut across_drives = Vec::new();
        for source in sources {
            if self.cancelled() {
                return;
            }
            if source.parent().is_some_and(|p| p.equal(dest)) {
                // Already there.
                self.item_done();
                continue;
            }
            let Some(name) = source.basename() else { continue };
            let target = dest.child(&name);
            if is_inside(&target, source) || target.equal(source) {
                self.report.errors.push(format!("{}: can't move a folder into itself", display_name(source)));
                continue;
            }
            match self.move_one(source, target) {
                MoveResult::Done(Some(to)) => {
                    self.report.moved.push((source.clone(), to.clone()));
                    self.report.created.push(to);
                }
                MoveResult::Done(None) => {}
                MoveResult::OtherDrive => across_drives.push(source.clone()),
            }
            self.item_done();
        }
        if across_drives.is_empty() || self.cancelled() {
            return;
        }
        // Moving to another drive: copy, then remove the original once it's safely there.
        self.progress = Progress::default();
        self.scan(&across_drives);
        for source in across_drives {
            if self.cancelled() {
                break;
            }
            let Some(name) = source.basename() else { continue };
            let errors_before = self.report.errors.len();
            if let Some(to) = self.copy_tree(&source, dest.child(&name)) {
                if self.report.errors.len() == errors_before && !self.cancelled() {
                    if let Err(e) = delete_tree(&source, &self.cancel) {
                        self.error(&source, &e);
                    }
                    self.report.moved.push((source.clone(), to.clone()));
                }
                self.report.created.push(to);
            }
        }
    }

    fn move_one(&mut self, source: &gio::File, target: gio::File) -> MoveResult {
        self.progress.current = display_name(source);
        let flags = gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE | gio::FileCopyFlags::ALL_METADATA;
        match source.move_(&target, flags, Some(&self.cancel), None) {
            Ok(()) => MoveResult::Done(Some(target)),
            Err(e) if e.matches(gio::IOErrorEnum::NotSupported) || e.matches(gio::IOErrorEnum::WouldRecurse) => MoveResult::OtherDrive,
            Err(e) if e.matches(gio::IOErrorEnum::Exists) => {
                let info = match source.query_info(SCAN_ATTRS, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, Some(&self.cancel)) {
                    Ok(i) => i,
                    Err(e) => {
                        self.error(source, &e);
                        return MoveResult::Done(None);
                    }
                };
                match self.resolve(&info, target) {
                    None => MoveResult::Done(None),
                    Some(Target::Fresh(t)) => self.move_one(source, t),
                    Some(Target::Replace(t)) => match source.move_(&t, flags | gio::FileCopyFlags::OVERWRITE, Some(&self.cancel), None) {
                        Ok(()) => MoveResult::Done(Some(t)),
                        Err(e) if e.matches(gio::IOErrorEnum::NotSupported) => MoveResult::OtherDrive,
                        Err(e) => {
                            self.error(source, &e);
                            MoveResult::Done(None)
                        }
                    },
                    Some(Target::Merge(dir)) => {
                        // Move what's inside one by one, then drop the emptied folder.
                        let children: Vec<String> = match source.enumerate_children("standard::name", gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, Some(&self.cancel)) {
                            Ok(c) => c.flatten().map(|i| i.name().to_string_lossy().into_owned()).collect(),
                            Err(e) => {
                                self.error(source, &e);
                                return MoveResult::Done(None);
                            }
                        };
                        for name in children {
                            if self.cancelled() {
                                break;
                            }
                            let child = source.child(&name);
                            if let MoveResult::OtherDrive = self.move_one(&child, dir.child(&name))
                                && self.copy_tree(&child, dir.child(&name)).is_some()
                                && let Err(e) = delete_tree(&child, &self.cancel)
                            {
                                self.error(&child, &e);
                            }
                        }
                        let _ = source.delete(gio::Cancellable::NONE);
                        MoveResult::Done(Some(dir))
                    }
                }
            }
            Err(e) => {
                self.error(source, &e);
                MoveResult::Done(None)
            }
        }
    }

    fn trash_all(&mut self, sources: &[gio::File]) {
        let started = SystemTime::now();
        self.progress.total_items = sources.len() as u64;
        let mut trashed = Vec::new();
        for f in sources {
            if self.cancelled() {
                break;
            }
            self.progress.current = display_name(f);
            match f.trash(Some(&self.cancel)) {
                Ok(()) => trashed.extend(f.path()),
                Err(e) if e.matches(gio::IOErrorEnum::NotSupported) => self.report.untrashable.push(f.clone()),
                Err(e) => self.error(f, &e),
            }
            self.item_done();
        }
        self.report.trashed = trash::find_trashed(&trashed, started);
    }

    fn delete_all(&mut self, sources: &[gio::File]) {
        self.progress.total_items = sources.len() as u64;
        for f in sources {
            if self.cancelled() {
                break;
            }
            self.progress.current = display_name(f);
            if let Err(e) = delete_tree(f, &self.cancel) {
                self.error(f, &e);
            }
            // Its trash entry goes too, if it was in the trash.
            if let Some(path) = f.path()
                && let Some(dir) = trash::dir_of(&path)
                && let Some(name) = path.file_name()
            {
                let mut info = name.to_os_string();
                info.push(".trashinfo");
                let _ = std::fs::remove_file(dir.info().join(info));
            }
            self.item_done();
        }
    }

    fn restore_all(&mut self, sources: &[gio::File]) {
        self.progress.total_items = sources.len() as u64;
        for f in sources {
            if self.cancelled() {
                break;
            }
            let Some(path) = f.path() else { continue };
            self.progress.current = display_name(f);
            let item = trash::dir_of(&path).and_then(|dir| {
                let mut info = path.file_name()?.to_os_string();
                info.push(".trashinfo");
                let info = dir.info().join(info);
                let (original, _) = trash::read_info(&info, &dir.top)?;
                Some(trash::Item { path: path.clone(), info, original })
            });
            match item {
                Some(item) => match trash::restore(&item) {
                    Ok(to) => self.report.created.push(gio::File::for_path(to)),
                    Err(e) => self.report.errors.push(e),
                },
                None => self.report.errors.push(format!("{}: no record of where it came from", display_name(f))),
            }
            self.item_done();
        }
    }

    fn empty_trash(&mut self) {
        let dirs = trash::dirs();
        let mut items = Vec::new();
        for dir in &dirs {
            if let Ok(entries) = std::fs::read_dir(dir.files()) {
                items.extend(entries.flatten().map(|e| e.path()));
            }
        }
        self.progress.total_items = items.len() as u64;
        for path in items {
            if self.cancelled() {
                return;
            }
            let f = gio::File::for_path(&path);
            self.progress.current = display_name(&f);
            if let Err(e) = delete_tree(&f, &self.cancel) {
                self.error(&f, &e);
            }
            self.item_done();
        }
        for dir in &dirs {
            if let Ok(entries) = std::fs::read_dir(dir.info()) {
                for e in entries.flatten() {
                    // Only entries whose file is gone (all of them, unless something failed).
                    let path = e.path();
                    if let Some(stem) = path.file_stem()
                        && dir.files().join(stem).symlink_metadata().is_err()
                    {
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
            let _ = std::fs::remove_dir_all(dir.root.join("expunged"));
        }
    }
}

enum MoveResult {
    Done(Option<gio::File>),
    OtherDrive,
}

/// Deletes a file or a folder with everything in it. Symlinks are removed, never followed.
pub fn delete_tree(file: &gio::File, cancel: &gio::Cancellable) -> Result<(), gtk::glib::Error> {
    if let Some(path) = file.path() {
        let meta = std::fs::symlink_metadata(&path).map_err(|e| io_error(&e))?;
        let result = if meta.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
        return result.map_err(|e| io_error(&e));
    }
    let info = file.query_info("standard::type", gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, Some(cancel))?;
    if info.file_type() == gio::FileType::Directory {
        for child in file.enumerate_children("standard::name", gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, Some(cancel))?.flatten() {
            delete_tree(&file.child(child.name()), cancel)?;
        }
    }
    file.delete(Some(cancel))
}

fn io_error(e: &std::io::Error) -> gtk::glib::Error {
    let code = match e.kind() {
        std::io::ErrorKind::NotFound => gio::IOErrorEnum::NotFound,
        std::io::ErrorKind::PermissionDenied => gio::IOErrorEnum::PermissionDenied,
        _ => gio::IOErrorEnum::Failed,
    };
    // Plain reason, like "Permission denied".
    let text = e.to_string();
    let text = text.split(" (os error").next().unwrap_or(&text).to_string();
    gtk::glib::Error::new(code, &text)
}

fn mtime(info: &gio::FileInfo) -> i64 {
    info.modification_date_time().map(|d| d.to_unix()).unwrap_or(0)
}

pub fn display_name(file: &gio::File) -> String {
    file.basename().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| file.parse_name().to_string())
}

/// Whether `inner` is `outer` or somewhere inside it.
fn is_inside(inner: &gio::File, outer: &gio::File) -> bool {
    inner.equal(outer) || inner.has_prefix(outer)
}

/// Splits "photo.tar.gz" into ("photo", ".tar.gz") and "notes.txt" into ("notes", ".txt").
/// Hidden files (".bashrc") and folders-like names without a dot keep all as the stem.
pub fn split_extension(name: &str) -> (&str, &str) {
    for double in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tar.lz", ".tar.lzma"] {
        if name.len() > double.len() && name.to_ascii_lowercase().ends_with(double) {
            let at = name.len() - double.len();
            return (&name[..at], &name[at..]);
        }
    }
    match name.rfind('.') {
        Some(0) | None => (name, ""),
        Some(i) => (&name[..i], &name[i..]),
    }
}

/// A free name in `dir` like "name (2).ext".
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let (stem, ext) = split_extension(name);
    // "photo (2).jpg" counts up from 2 instead of becoming "photo (2) (2).jpg".
    let (base, mut n) = match stem.rsplit_once(" (") {
        Some((b, rest)) if rest.ends_with(')') && rest[..rest.len() - 1].parse::<u32>().is_ok() => {
            (b, rest[..rest.len() - 1].parse::<u32>().unwrap_or(1) + 1)
        }
        _ => (stem, 2),
    };
    loop {
        let candidate = dir.join(format!("{base} ({n}){ext}"));
        if candidate.symlink_metadata().is_err() {
            return candidate;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_extensions() {
        assert_eq!(split_extension("notes.txt"), ("notes", ".txt"));
        assert_eq!(split_extension("backup.tar.gz"), ("backup", ".tar.gz"));
        assert_eq!(split_extension(".bashrc"), (".bashrc", ""));
        assert_eq!(split_extension("Makefile"), ("Makefile", ""));
        assert_eq!(split_extension("a.b.c"), ("a.b", ".c"));
    }

    #[test]
    fn finds_free_names() {
        let dir = std::env::temp_dir().join(format!("suave-ops-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "").unwrap();
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a (2).txt"));
        std::fs::write(dir.join("a (2).txt"), "").unwrap();
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a (3).txt"));
        assert_eq!(unique_path(&dir, "a (2).txt"), dir.join("a (3).txt"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn wait(handle: &Handle) -> Report {
        loop {
            match handle.events.recv_blocking().unwrap() {
                Event::Done(r) => return r,
                Event::Conflict(_) => handle.answers.send_blocking(Answer { choice: Choice::KeepBoth, for_all: true }).unwrap(),
                Event::Progress(_) => {}
            }
        }
    }

    #[test]
    fn copies_and_moves_folders() {
        let root = std::env::temp_dir().join(format!("suave-ops-copy-{}", std::process::id()));
        let src = root.join("src");
        std::fs::create_dir_all(src.join("inner")).unwrap();
        std::fs::write(src.join("inner/file.txt"), "hello").unwrap();
        std::fs::create_dir_all(root.join("dest")).unwrap();
        let dest = gio::File::for_path(root.join("dest"));

        // Copy a folder, then copy it again: the second one is kept as "src (2)".
        let r = wait(&start(Kind::Copy, vec![gio::File::for_path(&src)], Some(dest.clone())));
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(std::fs::read_to_string(root.join("dest/src/inner/file.txt")).unwrap(), "hello");
        let r = wait(&start(Kind::Copy, vec![gio::File::for_path(&src)], Some(dest.clone())));
        assert_eq!(r.created[0].path().unwrap(), root.join("dest/src (2)"));

        // Copying into the same folder makes a duplicate next to it.
        let r = wait(&start(Kind::Copy, vec![gio::File::for_path(src.join("inner/file.txt"))], Some(gio::File::for_path(src.join("inner")))));
        assert_eq!(r.created[0].path().unwrap(), src.join("inner/file (2).txt"));

        // A folder can't go into itself.
        let r = wait(&start(Kind::Move, vec![gio::File::for_path(&src)], Some(gio::File::for_path(src.join("inner")))));
        assert_eq!(r.errors.len(), 1);
        assert!(src.exists());

        // Move (same drive: a rename).
        let r = wait(&start(Kind::Move, vec![gio::File::for_path(&src)], Some(gio::File::for_path(root.join("dest/src (2)")))));
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(!src.exists());
        assert!(root.join("dest/src (2)/src/inner/file (2).txt").exists());

        // Delete everything.
        let r = wait(&start(Kind::Delete, vec![gio::File::for_path(&root)], None));
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(!root.exists());
    }
}
