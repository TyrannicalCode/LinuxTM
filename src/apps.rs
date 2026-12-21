//! Deciding which processes are "apps": X11 top-level windows plus .desktop entries.

use crate::collect::process::ProcSample;
use crate::parse::desktop::{exec_program, parse_desktop, DesktopEntry};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, Window};
use x11rb::rust_connection::RustConnection;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProcKind {
    App,
    Background,
    System,
}

impl ProcKind {
    pub fn group_title(self) -> &'static str {
        match self {
            ProcKind::App => "Apps",
            ProcKind::Background => "Background processes",
            ProcKind::System => "System processes",
        }
    }
}

/// A live connection to the X server, reused across samples.
pub struct X11 {
    conn: RustConnection,
    root: Window,
    atoms: [u32; 5], // client_list, wm_pid, net_wm_name, utf8, active_window
}

impl X11 {
    pub fn connect() -> Option<X11> {
        std::env::var_os("DISPLAY")?;
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let names = ["_NET_CLIENT_LIST", "_NET_WM_PID", "_NET_WM_NAME", "UTF8_STRING", "_NET_ACTIVE_WINDOW"];
        let mut atoms = [0u32; 5];
        for (i, n) in names.iter().enumerate() {
            atoms[i] = conn.intern_atom(false, n.as_bytes()).ok()?.reply().ok()?.atom;
        }
        Some(X11 { conn, root, atoms })
    }

    fn clients(&self) -> Vec<Window> {
        self.conn
            .get_property(false, self.root, self.atoms[0], AtomEnum::WINDOW, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    fn pid_of(&self, w: Window) -> Option<i32> {
        let r = self.conn.get_property(false, w, self.atoms[1], AtomEnum::CARDINAL, 0, 1).ok()?.reply().ok()?;
        let v = r.value32()?.next().map(|v| v as i32);
        v
    }

    fn title_of(&self, w: Window) -> String {
        let get = |atom: u32, ty: u32| -> Option<String> {
            let r = self.conn.get_property(false, w, atom, ty, 0, 1024).ok()?.reply().ok()?;
            (!r.value.is_empty()).then(|| String::from_utf8_lossy(&r.value).into_owned())
        };
        get(self.atoms[2], self.atoms[3])
            .or_else(|| get(AtomEnum::WM_NAME.into(), AtomEnum::STRING.into()))
            .unwrap_or_default()
    }

    /// pid → window titles of top-level client windows.
    pub fn window_pids(&self) -> HashMap<i32, Vec<String>> {
        let mut m: HashMap<i32, Vec<String>> = HashMap::new();
        for w in self.clients() {
            if let Some(pid) = self.pid_of(w) {
                m.entry(pid).or_default().push(self.title_of(w));
            }
        }
        m
    }

    /// Ask the window manager to activate the first window owned by `pid`.
    pub fn activate(&self, pid: i32) -> bool {
        let Some(w) = self.clients().into_iter().find(|w| self.pid_of(*w) == Some(pid)) else {
            return false;
        };
        let ev = ClientMessageEvent::new(32, w, self.atoms[4], [2u32, 0, 0, 0, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let ok = self.conn.send_event(false, self.root, mask, ev).is_ok();
        let _ = self.conn.flush();
        ok
    }
}

impl X11 {
    /// Add or remove `_NET_WM_STATE_SKIP_TASKBAR` on every top-level window owned by `pid`.
    pub fn set_skip_taskbar(&self, pid: i32, on: bool) -> bool {
        let atom = |n: &str| self.conn.intern_atom(false, n.as_bytes()).ok().and_then(|c| c.reply().ok()).map(|r| r.atom);
        let (Some(state), Some(skip)) = (atom("_NET_WM_STATE"), atom("_NET_WM_STATE_SKIP_TASKBAR")) else {
            return false;
        };
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let mut any = false;
        for w in self.clients().into_iter().filter(|w| self.pid_of(*w) == Some(pid)) {
            let ev = ClientMessageEvent::new(32, w, state, [u32::from(on), skip, 0, 2, 0]);
            any |= self.conn.send_event(false, self.root, mask, ev).is_ok();
        }
        let _ = self.conn.flush();
        any
    }
}

/// Window list without a persistent connection; empty when there is no X display.
#[cfg(test)]
pub fn x11_window_pids() -> anyhow::Result<HashMap<i32, Vec<String>>> {
    Ok(X11::connect().map(|x| x.window_pids()).unwrap_or_default())
}

pub fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![crate::util::home().join(".local/share/applications")];
    let data = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    for d in data.split(':').filter(|d| !d.is_empty()) {
        dirs.push(PathBuf::from(d).join("applications"));
    }
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs.push(crate::util::home().join(".local/share/flatpak/exports/share/applications"));
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    dirs
}

/// Newest modification time of the dirs that exist (changes when entries are added, removed or renamed).
pub fn dirs_mtime(dirs: &[PathBuf]) -> Option<SystemTime> {
    dirs.iter().filter_map(|d| std::fs::metadata(d).ok()?.modified().ok()).max()
}

pub fn load_entries(dirs: &[PathBuf]) -> Vec<DesktopEntry> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let id = e.file_name().to_string_lossy().into_owned();
            if !id.ends_with(".desktop") || !seen.insert(id.clone()) {
                continue;
            }
            if let Some(ent) = std::fs::read_to_string(e.path()).ok().and_then(|s| parse_desktop(&id, e.path(), &s)) {
                out.push(ent);
            }
        }
    }
    out
}

#[derive(Default)]
pub struct Classifier {
    by_key: HashMap<String, DesktopEntry>,
}

impl Classifier {
    pub fn load() -> Classifier {
        Self::from_entries(load_entries(&application_dirs()))
    }

    pub fn from_entries(entries: Vec<DesktopEntry>) -> Classifier {
        let mut by_key = HashMap::new();
        for e in entries {
            if e.hidden {
                continue;
            }
            let stem = e.id.trim_end_matches(".desktop").to_lowercase();
            let mut keys = vec![stem.clone()];
            if let Some(p) = exec_program(&e.exec) {
                keys.push(p.to_lowercase());
            }
            if let Some(w) = &e.startup_wm_class {
                keys.push(w.to_lowercase());
            }
            for k in keys {
                // Visible entries win over NoDisplay ones.
                let replace = by_key.get(&k).map(|o: &DesktopEntry| o.no_display && !e.no_display).unwrap_or(true);
                if replace {
                    by_key.insert(k, e.clone());
                }
            }
        }
        Classifier { by_key }
    }

    /// Desktop entry for a process: by cgroup scope app id, process name, or exe basename.
    pub fn entry(&self, p: &ProcSample) -> Option<&DesktopEntry> {
        if let Some(unit) = &p.info.cgroup_unit {
            // app-flatpak-org.gimp.GIMP-1234.scope, app-gnome-firefox-1234.scope
            if let Some(rest) = unit.strip_prefix("app-").and_then(|u| u.strip_suffix(".scope")) {
                let rest = rest.rsplit_once('-').map(|(a, _)| a).unwrap_or(rest);
                let id = rest.split_once('-').map(|(_, b)| b).unwrap_or(rest).to_lowercase();
                if let Some(e) = self.by_key.get(&id) {
                    return Some(e);
                }
            }
        }
        let name = p.info.name.to_lowercase();
        self.by_key
            .get(&name)
            .or_else(|| {
                p.info
                    .exe
                    .as_ref()
                    .and_then(|e| e.file_name())
                    .and_then(|f| self.by_key.get(&f.to_string_lossy().to_lowercase()))
            })
    }

    pub fn classify(&self, p: &ProcSample, windows: &HashMap<i32, Vec<String>>, have_windows: bool, self_uid: u32) -> ProcKind {
        if p.info.kernel_thread {
            return ProcKind::System;
        }
        if windows.contains_key(&p.pid) {
            return ProcKind::App;
        }
        if p.uid != self_uid && p.uid < 1000 {
            return ProcKind::System;
        }
        if !have_windows && p.uid == self_uid {
            if let Some(e) = self.entry(p) {
                if !e.no_display {
                    return ProcKind::App;
                }
            }
        }
        ProcKind::Background
    }

    pub fn display_name(&self, p: &ProcSample) -> String {
        match self.entry(p) {
            Some(e) if !e.no_display => e.name.clone(),
            _ => p.info.name.clone(),
        }
    }

    /// Icon file for a process: its desktop entry's icon, else a generic one for its kind.
    pub fn icon(&self, p: &ProcSample, kind: ProcKind) -> Option<std::path::PathBuf> {
        if let Some(i) = self.entry(p).and_then(|e| e.icon.clone()) {
            if let Some(f) = crate::icons::resolve(&i) {
                return Some(f);
            }
        }
        if let Some(f) = crate::icons::resolve(&p.info.name.to_lowercase()) {
            return Some(f);
        }
        let generic = if kind == ProcKind::System { ["preferences-system", "applications-system", "system-run"] } else { ["application-x-executable", "utilities-terminal", "system-run"] };
        generic.iter().find_map(|g| crate::icons::resolve(g))
    }

    pub fn description(&self, p: &ProcSample) -> Option<String> {
        self.entry(p).map(|e| e.comment.clone().unwrap_or_else(|| e.name.clone()))
    }
}

#[cfg(test)]
mod mtime_tests {
    use super::*;

    #[test]
    fn dirs_mtime_changes() {
        let d = tempfile::tempdir().unwrap();
        let dirs = vec![d.path().to_path_buf(), d.path().join("missing")];
        let before = dirs_mtime(&dirs).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(d.path().join("new.desktop"), "").unwrap();
        assert!(dirs_mtime(&dirs).unwrap() > before);
        assert_eq!(dirs_mtime(&dirs[1..]), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::process::StaticInfo;
    use std::sync::Arc;

    fn proc_(pid: i32, ppid: i32, uid: u32, name: &str, kernel: bool) -> ProcSample {
        ProcSample {
            pid,
            ppid,
            starttime: 1,
            info: Arc::new(StaticInfo { name: name.into(), kernel_thread: kernel, ..Default::default() }),
            state: 'S',
            uid,
            euid: uid,
            cpu_ticks: 0,
            nice: 0,
            policy: 0,
            threads: 1,
            session: 0,
            fds: None,
            mem: Default::default(),
            io: None,
            gpu: None,
                run_ns: None,
            page_faults: 0,
            net: None,
        }
    }

    #[test]
    fn no_display_gives_empty() {
        let saved = std::env::var_os("DISPLAY");
        std::env::remove_var("DISPLAY");
        assert!(x11_window_pids().unwrap().is_empty());
        if let Some(s) = saved {
            std::env::set_var("DISPLAY", s);
        }
    }

    #[test]
    fn classify_kinds() {
        let ff = parse_desktop("firefox.desktop", "/x".into(), "[Desktop Entry]\nName=Firefox Web Browser\nExec=firefox %u\n").unwrap();
        let c = Classifier::from_entries(vec![ff]);
        let mut w = HashMap::new();
        w.insert(10, vec!["Mozilla".to_string()]);
        assert_eq!(c.classify(&proc_(5, 2, 0, "kworker/0:1", true), &w, true, 1000), ProcKind::System);
        assert_eq!(c.classify(&proc_(10, 1, 1000, "firefox", false), &w, true, 1000), ProcKind::App);
        assert_eq!(c.classify(&proc_(11, 1, 1000, "firefox", false), &w, true, 1000), ProcKind::Background);
        assert_eq!(c.classify(&proc_(11, 1, 1000, "firefox", false), &HashMap::new(), false, 1000), ProcKind::App);
        assert_eq!(c.classify(&proc_(12, 1, 0, "cron", false), &w, true, 1000), ProcKind::System);
        assert_eq!(c.display_name(&proc_(10, 1, 1000, "firefox", false)), "Firefox Web Browser");
    }
}
