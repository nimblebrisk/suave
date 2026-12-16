// SPDX-License-Identifier: GPL-3.0-or-later
//! What's going on right now that you should know about: a screen recording (made with
//! `wf-recorder`), the microphone or camera in use, and screen sharing.

use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use suave::config::{Config, RecordingSound};
use suave::niri;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    /// When the screen recording started.
    pub recording: Option<Instant>,
    pub microphone: bool,
    pub camera: bool,
    /// Another program is showing your screen (a video call, for instance).
    pub sharing: bool,
}

/// What to say once a recording has ended.
pub enum Recorded {
    Saved(PathBuf),
    Failed(String),
}

type Listener = Box<dyn Fn(State) -> bool>;

type Finished = Box<dyn Fn(Recorded)>;

#[derive(Default)]
pub struct Activity {
    state: Cell<State>,
    listeners: RefCell<Vec<Listener>>,
    recorder: RefCell<Option<gio::Subprocess>>,
    finished: RefCell<Option<Finished>>,
    /// Choosing the area to record.
    choosing: Cell<bool>,
}

impl Activity {
    pub fn new() -> Rc<Self> {
        let this = Rc::new(Self::default());
        let weak = Rc::downgrade(&this);
        crate::privacy::start(move |microphone, camera| {
            if let Some(this) = weak.upgrade() {
                this.update(|s| {
                    s.microphone = microphone;
                    s.camera = camera;
                });
            }
        });
        this
    }

    pub fn get(&self) -> State {
        self.state.get()
    }

    /// Calls `f` on every change until it returns false.
    pub fn connect_changed(&self, f: impl Fn(State) -> bool + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    pub fn connect_recorded(&self, f: impl Fn(Recorded) + 'static) {
        self.finished.replace(Some(Box::new(f)));
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut next = self.state.get();
        change(&mut next);
        if next == self.state.replace(next) {
            return;
        }
        // Taken out while calling, so a listener may add listeners.
        let mut listeners = self.listeners.take();
        listeners.retain(|f| f(next));
        listeners.extend(self.listeners.take());
        self.listeners.replace(listeners);
    }

    pub fn set_sharing(&self, sharing: bool) {
        self.update(|s| s.sharing = sharing);
    }

    fn fail(&self, message: String) {
        if let Some(f) = self.finished.borrow().as_ref() {
            f(Recorded::Failed(message));
        }
    }

    /// Stops the recording, or starts one: of the focused screen, or of an area you pick.
    pub fn record(self: &Rc<Self>, area: bool) {
        if self.stop_recording() || self.choosing.get() {
            return;
        }
        if !area {
            let output = niri::focused_output();
            return self.start_recorder(output.map(|o| vec!["-o".into(), o]).unwrap_or_default());
        }
        let argv = ["slurp"].map(std::ffi::OsStr::new);
        let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
        let Ok(slurp) = gio::Subprocess::newv(&argv, flags) else {
            return self.fail("Install slurp to record part of the screen.".into());
        };
        self.choosing.set(true);
        let this = self.clone();
        let done = slurp.clone();
        slurp.communicate_utf8_async(None, gio::Cancellable::NONE, move |r| {
            this.choosing.set(false);
            let region = r.ok().and_then(|(out, _)| out).map(|s| s.trim().to_string()).unwrap_or_default();
            // Escape in slurp: nothing chosen, nothing recorded.
            if done.is_successful() && !region.is_empty() {
                this.start_recorder(vec!["-g".into(), region]);
            }
        });
    }

    fn start_recorder(self: &Rc<Self>, region: Vec<String>) {
        let folder = glib::user_special_dir(glib::UserDirectory::Videos).unwrap_or_else(|| glib::home_dir().join("Videos")).join("Recordings");
        if let Err(e) = std::fs::create_dir_all(&folder) {
            return self.fail(format!("Couldn't make {}: {e}", folder.display()));
        }
        let stamp = glib::DateTime::now_local().ok().and_then(|t| t.format("%Y-%m-%d %H-%M-%S").ok()).unwrap_or_default();
        let file = folder.join(format!("Recording {stamp}.mp4"));
        // H.264 as almost everything plays it; a fast preset keeps slow processors up.
        let mut args: Vec<String> = ["wf-recorder", "-c", "libx264", "-p", "preset=veryfast", "-x", "yuv420p"].map(String::from).to_vec();
        match Config::load().0.recording_sound {
            RecordingSound::None => {}
            RecordingSound::Microphone => args.push("--audio".into()),
            RecordingSound::System => {
                if let Some(sink) = suave::audio::default_sink_name() {
                    args.push(format!("--audio={sink}.monitor"));
                }
            }
        }
        args.extend(region);
        args.push("-f".into());
        let mut argv: Vec<std::ffi::OsString> = args.into_iter().map(Into::into).collect();
        argv.push(file.clone().into_os_string());
        let argv: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
        let recorder = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
            Ok(r) => r,
            Err(e) => return self.fail(format!("Couldn't start wf-recorder: {}", e.message())),
        };
        self.recorder.replace(Some(recorder.clone()));
        self.update(|s| s.recording = Some(Instant::now()));
        let this = self.clone();
        let ended = recorder.clone();
        recorder.wait_async(gio::Cancellable::NONE, move |_| {
            this.recorder.replace(None);
            this.update(|s| s.recording = None);
            let size = std::fs::metadata(&file).map_or(0, |m| m.len());
            // Stopping it with Ctrl+C's signal ends it cleanly; anything else is a failure.
            if size > 0 && (ended.has_exited() && ended.exit_status() == 0 || ended.has_signaled()) {
                if let Some(f) = this.finished.borrow().as_ref() {
                    f(Recorded::Saved(file));
                }
            } else {
                this.fail("The screen recorder stopped with an error.".into());
            }
        });
    }

    /// Asks the recorder to finish its file. False if nothing was being recorded.
    pub fn stop_recording(&self) -> bool {
        let recorder = self.recorder.borrow().clone();
        match recorder {
            Some(r) => {
                r.send_signal(libc::SIGINT);
                true
            }
            None => false,
        }
    }
}

/// "3:05", for how long a recording has run.
pub fn elapsed(since: Instant) -> String {
    let s = since.elapsed().as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}
