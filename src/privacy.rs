// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether the camera or a microphone is in use. Nothing is polled: the kernel says when
//! their device files are opened or closed (inotify), and only then is the state read.

use gtk::glib;
use gtk::prelude::*;
use std::os::fd::{FromRawFd, OwnedFd};
use std::cell::RefCell;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

struct Watcher {
    fd: i32,
    /// `/dev`
    devices: PathBuf,
    /// `/proc/asound`
    sound: PathBuf,
    changed: Box<dyn Fn(bool, bool)>,
    pending: RefCell<Option<glib::SourceId>>,
}

impl Watcher {
    /// Watches the camera and capture devices there are now.
    fn watch(&self) {
        let add = |path: &Path, mask: u32| {
            let Ok(path) = CString::new(path.as_os_str().as_bytes()) else { return };
            // SAFETY: a valid inotify descriptor and a NUL-terminated path.
            unsafe { libc::inotify_add_watch(self.fd, path.as_ptr(), mask) };
        };
        let opened = libc::IN_OPEN | libc::IN_CLOSE;
        for folder in [self.devices.clone(), self.devices.join("snd")] {
            // New devices (a webcam or headset being plugged in).
            add(&folder, libc::IN_CREATE);
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                // Video devices, and ALSA's capture ("c") PCM devices.
                if name.starts_with("video") || (name.starts_with("pcm") && name.ends_with('c')) {
                    add(&entry.path(), opened);
                }
            }
        }
    }

    /// Looks again shortly: streams start a moment after their device is opened.
    fn schedule(self: &Rc<Self>) {
        if let Some(id) = self.pending.take() {
            id.remove();
        }
        let this = self.clone();
        let id = glib::timeout_add_local_once(Duration::from_millis(700), move || {
            this.pending.take();
            this.watch();
            (this.changed)(recording(&this.sound), camera_open(&this.devices));
        });
        self.pending.replace(Some(id));
    }
}

/// Whether any sound card is capturing.
fn recording(sound: &Path) -> bool {
    let dirs = |path: &Path| std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let capture = |p: &PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("pcm") && n.to_string_lossy().ends_with('c'));
    dirs(sound)
        .iter()
        .flat_map(|card| dirs(card))
        .filter(capture)
        .flat_map(|pcm| dirs(&pcm))
        .any(|sub| std::fs::read_to_string(sub.join("status")).is_ok_and(|s| s.contains("state: RUNNING")))
}

/// Whether one of your programs has a camera open.
fn camera_open(devices: &Path) -> bool {
    let video = devices.join("video");
    let video = video.as_os_str().as_bytes();
    if !std::fs::read_dir(devices).into_iter().flatten().flatten().any(|e| e.path().as_os_str().as_bytes().starts_with(video)) {
        return false;
    }
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().as_bytes().iter().all(u8::is_ascii_digit))
        // Other users' processes can't be read and are skipped.
        .flat_map(|process| std::fs::read_dir(process.path().join("fd")).into_iter().flatten().flatten())
        .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|target| target.as_os_str().as_bytes().starts_with(video)))
}

/// Calls `changed(microphone, camera)` now and whenever that may have changed.
pub fn start(changed: impl Fn(bool, bool) + 'static) {
    // SAFETY: plain system call; the result is checked.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return eprintln!("suave: can't watch for camera and microphone use");
    }
    // Test builds can point this at stand-in devices.
    let root = std::env::var_os("SUAVE_PRIVACY_ROOT").filter(|_| cfg!(debug_assertions)).map(PathBuf::from);
    let (devices, sound) = match root {
        Some(root) => (root.join("dev"), root.join("asound")),
        None => ("/dev".into(), "/proc/asound".into()),
    };
    let watcher = Rc::new(Watcher { fd, devices, sound, changed: Box::new(changed), pending: RefCell::default() });
    watcher.watch();
    watcher.schedule();
    // SAFETY: the descriptor is ours; the stream closes it, and it lives as long as this task.
    let events = gio_unix::InputStream::take_fd(unsafe { OwnedFd::from_raw_fd(fd) });
    glib::spawn_future_local(async move {
        // Only that something happened matters, not what the events say.
        while events.read_bytes_future(4096, glib::Priority::DEFAULT).await.is_ok_and(|b| !b.is_empty()) {
            watcher.schedule();
        }
    });
}
