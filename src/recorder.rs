//! Background App history recorder (`linuxtm --record-history`): keeps the history going while the
//! window is closed. Started at sign-in by the autostart entry, or by the window.
//!
//! Only one side records at a time. An open window holds a shared lock; the recorder takes the lock
//! exclusively for each pass and skips the pass when it can't. The history file holds the counters it
//! is based on, so nothing is lost or counted twice when the two change places.

use crate::app_history::AppHistory;
use crate::apps::{Classifier, X11};
use crate::collect::process::{ProcessTracker, SampleOpts};
use crate::collect::{NetHelper, Snapshot};
use crate::settings::Settings;
use crate::sys::Slept;
use std::collections::HashMap;
use std::fs::File;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often processes are read. Programs that start and end in between are missed.
const EVERY: Duration = Duration::from_secs(10);
/// How often the history is written, and slower things are looked at.
const SAVE_EVERY: Duration = Duration::from_secs(60);

fn address() -> Option<SocketAddr> {
    SocketAddr::from_abstract_name(format!("linuxtm-recorder-{}", crate::sys::uid())).ok()
}

fn open_lock(history: &Path) -> Option<File> {
    std::fs::create_dir_all(history.parent()?).ok()?;
    File::options().create(true).truncate(false).write(true).open(history.with_extension("lock")).ok()
}

/// Make the recorder stand aside until the returned file is closed. Waits for a pass in progress.
pub fn pause() -> Option<File> {
    let f = open_lock(&crate::app_history::default_path())?;
    crate::sys::lock_file(&f, false, true).ok()?.then_some(f)
}

/// Start the recorder unless one is running.
pub fn ensure_running() {
    // An AppImage's program file goes away with its window.
    if std::env::var_os("APPIMAGE").is_some() || address().is_some_and(|a| UnixStream::connect_addr(&a).is_ok()) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let child = Command::new(exe).arg("--record-history").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn();
    if let Ok(mut c) = child {
        // Reap it if it ends before the window does.
        std::thread::spawn(move || c.wait());
    }
}

/// The desktop session this recorder belongs to. A process without a window is not always ended at
/// sign-out, so the recorder has to notice by itself.
enum Session {
    X11(Box<X11>),
    Wayland(PathBuf),
}

impl Session {
    fn find() -> Option<Session> {
        // On Wayland, an X11 connection would only keep Xwayland running.
        if let Some(w) = std::env::var_os("WAYLAND_DISPLAY").filter(|w| !w.is_empty()) {
            let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_default();
            return Some(Session::Wayland(dir.join(w)));
        }
        X11::connect().map(|x| Session::X11(Box::new(x)))
    }

    fn alive(&self) -> bool {
        match self {
            Session::X11(x) => x.alive(),
            Session::Wayland(p) => UnixStream::connect(p).is_ok(),
        }
    }

    fn windows(&self) -> HashMap<i32, Vec<String>> {
        match self {
            Session::X11(x) => x.window_pids(),
            Session::Wayland(_) => HashMap::new(),
        }
    }
}

/// Which version of the history file is in memory.
type Stamp = Option<(u64, i64, i64)>;

fn stamp(p: &Path) -> Stamp {
    std::fs::metadata(p).ok().map(|m| (m.ino(), m.mtime(), m.mtime_nsec()))
}

/// The history file and its lock.
struct Store {
    path: PathBuf,
    history: Option<AppHistory>,
    loaded: Stamp,
    saved: Instant,
}

impl Store {
    fn new(path: PathBuf) -> Store {
        Store { path, history: None, loaded: None, saved: Instant::now() }
    }

    /// Run `f` on the current history while no window is open; false when one is.
    /// Writes the file with `save`, or when that was last done a while ago.
    fn with(&mut self, save: bool, f: impl FnOnce(&mut AppHistory)) -> bool {
        // Held until the end of this function: closing the file releases it.
        let Some(_lock) = open_lock(&self.path).filter(|l| crate::sys::lock_file(l, true, false).unwrap_or(false)) else {
            self.history = None;
            return false;
        };
        if self.history.is_none() || stamp(&self.path) != self.loaded {
            // A window was open meanwhile and has written newer numbers.
            self.history = Some(AppHistory::load(&self.path));
            self.loaded = stamp(&self.path);
        }
        if let Some(h) = &mut self.history {
            f(h);
            if save || self.saved.elapsed() >= SAVE_EVERY {
                let _ = h.save(&self.path);
                self.loaded = stamp(&self.path);
                self.saved = Instant::now();
            }
        }
        true
    }
}

/// The part of the collector that App history needs: this user's processes and which apps they are.
struct Sampler {
    procs: ProcessTracker,
    classifier: Classifier,
    apps_mtime: Option<std::time::SystemTime>,
    seq: u64,
    metered: Option<bool>,
    gdbus: bool,
}

impl Sampler {
    fn new() -> Sampler {
        Sampler {
            procs: ProcessTracker::default(),
            classifier: Classifier::load(),
            apps_mtime: crate::apps::dirs_mtime(&crate::apps::application_dirs()),
            seq: 0,
            metered: None,
            gdbus: crate::util::which("gdbus").is_some(),
        }
    }

    fn sample(&mut self, windows: HashMap<i32, Vec<String>>, slow: bool) -> Snapshot {
        if slow {
            let m = crate::apps::dirs_mtime(&crate::apps::application_dirs());
            if m != self.apps_mtime {
                self.apps_mtime = m;
                self.classifier = Classifier::load();
            }
        }
        let uid = crate::sys::uid();
        let mut snap = Snapshot { self_uid: uid, ..Default::default() };
        snap.cpu.uptime = std::fs::read_to_string("/proc/uptime").ok().and_then(|s| crate::parse::proc::parse_uptime(&s)).map(Duration::from_secs_f64).unwrap_or_default();
        let mut samples = self.procs.sample_all(Path::new("/proc"), SampleOpts { only_uid: Some(uid), ..Default::default() });
        let (helper, net_at) = crate::collect::add_net(Path::new(crate::collect::NETSTATS_PATH), &mut samples);
        snap.net_helper = helper;
        if slow && self.gdbus && snap.net_helper == NetHelper::Running {
            self.metered = crate::collect::read_metered();
        }
        snap.metered = self.metered;
        let processes = self.procs.update(samples, Instant::now(), net_at, 1);
        let have_windows = !windows.is_empty();
        snap.kinds = Arc::new(processes.iter().map(|p| (p.pid(), self.classifier.classify(&p.sample, &windows, have_windows, uid))).collect());
        snap.display = Arc::new(processes.iter().map(|p| (p.pid(), self.classifier.display_name(&p.sample))).collect());
        snap.processes = Arc::new(processes);
        self.seq += 1;
        (snap.seq, snap.proc_seq) = (self.seq, self.seq);
        snap
    }
}

/// Where the new program file is, when this one was replaced (an upgrade) or removed.
fn replaced() -> Option<PathBuf> {
    let link = std::fs::read_link("/proc/self/exe").ok()?;
    link.to_str()?.strip_suffix(" (deleted)").map(PathBuf::from)
}

/// Record until the session ends, a stop signal arrives, the setting is turned off or LinuxTM is removed.
/// `sys::hold_signals` must have been called.
pub fn run() {
    // One recorder per user; the listener also tells the window that one is running.
    let Some(Ok(single)) = address().map(|a| UnixListener::bind_addr(&a)) else { return };
    let _ = single.set_nonblocking(true);
    let Some(session) = Session::find() else { return };
    let mut store = Store::new(crate::app_history::default_path());
    let mut sampler = Sampler::new();
    let notify = crate::notify_watch::spawn(crate::sys::wake);
    let mut pass = 0u64;
    let mut was_replaced = false;
    'record: loop {
        // Once enough callers wait to be let in, the next one would hang.
        while single.accept().is_ok() {}
        let slow = pass % (SAVE_EVERY.as_secs() / EVERY.as_secs()) == 0;
        pass += 1;
        let settings = Settings::load();
        if !settings.history_in_background || !session.alive() {
            break;
        }
        store.with(false, |h| {
            let snap = sampler.sample(session.windows(), slow);
            h.record(&snap, &crate::ui::processes::app_owner_fn(&snap), settings.history_all_processes);
        });
        if let Some(path) = replaced() {
            // Second look, so a package upgrade has finished with the new file.
            if was_replaced {
                store.with(true, |_| ());
                if path.exists() {
                    drop((notify, single));
                    let _ = Command::new(path).arg("--record-history").exec();
                }
                return;
            }
            was_replaced = true;
        }
        let next = Instant::now() + EVERY;
        loop {
            match crate::sys::sleep_held(next.saturating_duration_since(Instant::now())) {
                Slept::Full => break,
                Slept::Stop => break 'record,
                // Notifications are written as they come: whoever has the lock at that moment, the
                // recorder or a window, is the one that counts them.
                Slept::Woken => {
                    let notes: Vec<String> = notify.iter().flat_map(|w| w.rx.try_iter()).collect();
                    if !notes.is_empty() {
                        store.with(true, |h| notes.iter().for_each(|n| h.add_notification(n)));
                    }
                }
            }
        }
    }
    store.with(true, |_| ());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stands_aside_while_a_window_is_open() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("app_history.json");
        let mut s = Store::new(path.clone());
        assert!(s.with(true, |h| {
            h.add_notification("Mail");
        }));
        assert_eq!(AppHistory::load(&path).apps["Mail"].notifications, 1);

        // A window opens, records and saves.
        let window = open_lock(&path).unwrap();
        assert!(crate::sys::lock_file(&window, false, true).unwrap());
        assert!(!s.with(true, |_| panic!("must not record")));
        let mut h = AppHistory::load(&path);
        h.add_notification("Mail");
        h.save(&path).unwrap();
        drop(window);

        // The recorder goes on from the window's numbers.
        assert!(s.with(true, |h| {
            h.add_notification("Mail");
        }));
        assert_eq!(AppHistory::load(&path).apps["Mail"].notifications, 3);
    }

    #[test]
    fn reloads_after_a_window_came_and_went_between_passes() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("app_history.json");
        let mut s = Store::new(path.clone());
        s.with(true, |_| ());
        let mut h = AppHistory::load(&path);
        h.add_notification("Mail");
        h.save(&path).unwrap();
        s.with(true, |h| {
            assert_eq!(h.apps["Mail"].notifications, 1);
        });
    }

    #[test]
    fn samples_only_own_processes() {
        let s = Sampler::new().sample(HashMap::new(), false);
        let uid = crate::sys::uid();
        assert!(s.proc(std::process::id() as i32).is_some());
        assert!(s.processes.iter().all(|p| p.sample.uid == uid));
        assert!(s.cpu.uptime > Duration::ZERO);
    }
}
