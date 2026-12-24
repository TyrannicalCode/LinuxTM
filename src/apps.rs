//! Deciding which processes are "apps": X11 top-level windows plus .desktop entries.

use crate::collect::process::ProcSample;
use crate::parse::desktop::{exec_program, parse_desktop, script, DesktopEntry};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, GetGeometryReply, GetPropertyReply, TranslateCoordinatesReply, Window,
};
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

/// A rectangle in root-window coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// No part of `target` is left visible by the rectangles `above` it.
pub fn fully_covered(target: Rect, above: &[Rect]) -> bool {
    if target.w <= 0 || target.h <= 0 {
        return false;
    }
    // Visible pieces of the target; each covering rect splits a piece into up to 4 remainders.
    let mut left = vec![target];
    for c in above {
        let mut next = Vec::with_capacity(left.len());
        for p in left {
            let (x0, y0, x1, y1) = (p.x.max(c.x), p.y.max(c.y), (p.x + p.w).min(c.x + c.w), (p.y + p.h).min(c.y + c.h));
            if x0 >= x1 || y0 >= y1 {
                next.push(p);
                continue;
            }
            if p.y < y0 {
                next.push(Rect { x: p.x, y: p.y, w: p.w, h: y0 - p.y });
            }
            if y1 < p.y + p.h {
                next.push(Rect { x: p.x, y: y1, w: p.w, h: p.y + p.h - y1 });
            }
            if p.x < x0 {
                next.push(Rect { x: p.x, y: y0, w: x0 - p.x, h: y1 - y0 });
            }
            if x1 < p.x + p.w {
                next.push(Rect { x: x1, y: y0, w: p.x + p.w - x1, h: y1 - y0 });
            }
        }
        left = next;
        if left.is_empty() {
            return true;
        }
        if left.len() > 4096 {
            return false; // pathological stacking; never go quiet by mistake
        }
    }
    false
}

/// A live connection to the X server, reused across samples.
pub struct X11 {
    pub(crate) conn: RustConnection,
    pub(crate) root: Window,
    atoms: [u32; 13],
}

// Indices into `X11::atoms`, in the order of `ATOM_NAMES`.
const CLIENT_LIST: usize = 0;
const WM_PID: usize = 1;
const WM_NAME: usize = 2;
const UTF8: usize = 3;
const ACTIVE_WINDOW: usize = 4;
const STACKING: usize = 5;
const CURRENT_DESKTOP: usize = 6;
const WM_DESKTOP: usize = 7;
const WM_STATE: usize = 8;
const STATE_HIDDEN: usize = 9;
const OPACITY: usize = 10;
const FRAME_EXTENTS: usize = 11;
const GTK_FRAME_EXTENTS: usize = 12;
const ATOM_NAMES: [&str; 13] = [
    "_NET_CLIENT_LIST",
    "_NET_WM_PID",
    "_NET_WM_NAME",
    "UTF8_STRING",
    "_NET_ACTIVE_WINDOW",
    "_NET_CLIENT_LIST_STACKING",
    "_NET_CURRENT_DESKTOP",
    "_NET_WM_DESKTOP",
    "_NET_WM_STATE",
    "_NET_WM_STATE_HIDDEN",
    "_NET_WM_WINDOW_OPACITY",
    "_NET_FRAME_EXTENTS",
    "_GTK_FRAME_EXTENTS",
];

/// `_NET_WM_DESKTOP` value of a window shown on every desktop.
const ALL_DESKTOPS: u32 = 0xFFFF_FFFF;

impl X11 {
    pub fn connect() -> Option<X11> {
        std::env::var_os("DISPLAY")?;
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let cookies: Vec<_> = ATOM_NAMES.iter().map(|n| conn.intern_atom(false, n.as_bytes()).ok()).collect();
        let mut atoms = [0u32; 13];
        for (a, c) in atoms.iter_mut().zip(cookies) {
            *a = c?.reply().ok()?.atom;
        }
        Some(X11 { conn, root, atoms })
    }

    /// The X server still answers (it stops when the session ends).
    pub fn alive(&self) -> bool {
        self.conn.get_input_focus().is_ok_and(|c| c.reply().is_ok())
    }

    pub(crate) fn clients(&self) -> Vec<Window> {
        self.conn
            .get_property(false, self.root, self.atoms[CLIENT_LIST], AtomEnum::WINDOW, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    pub(crate) fn pid_of(&self, w: Window) -> Option<i32> {
        let r = self.conn.get_property(false, w, self.atoms[WM_PID], AtomEnum::CARDINAL, 0, 1).ok()?.reply().ok()?;
        let v = r.value32()?.next().map(|v| v as i32);
        v
    }

    fn title_of(&self, w: Window) -> String {
        let get = |atom: u32, ty: u32| -> Option<String> {
            let r = self.conn.get_property(false, w, atom, ty, 0, 1024).ok()?.reply().ok()?;
            (!r.value.is_empty()).then(|| String::from_utf8_lossy(&r.value).into_owned())
        };
        get(self.atoms[WM_NAME], self.atoms[UTF8])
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
        let ev = ClientMessageEvent::new(32, w, self.atoms[ACTIVE_WINDOW], [2u32, 0, 0, 0, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let ok = self.conn.send_event(false, self.root, mask, ev).is_ok();
        let _ = self.conn.flush();
        ok
    }
}

impl X11 {
    /// 32-bit values of a window property; None when it is not set or on any X error.
    fn prop32(&self, c: Option<x11rb::cookie::Cookie<'_, RustConnection, GetPropertyReply>>) -> Option<Vec<u32>> {
        let v: Vec<u32> = c?.reply().ok()?.value32()?.collect();
        (!v.is_empty()).then_some(v)
    }

    fn get32(&self, w: Window, atom: usize, n: u32) -> Option<x11rb::cookie::Cookie<'_, RustConnection, GetPropertyReply>> {
        self.conn.get_property(false, w, self.atoms[atom], AtomEnum::ANY, 0, n).ok()
    }

    /// Client area of `w` in root coordinates.
    fn client_rect(
        &self,
        geo: Option<x11rb::cookie::Cookie<'_, RustConnection, GetGeometryReply>>,
        pos: Option<x11rb::cookie::Cookie<'_, RustConnection, TranslateCoordinatesReply>>,
    ) -> Option<Rect> {
        let (g, p) = (geo?.reply().ok()?, pos?.reply().ok()?);
        Some(Rect { x: p.dst_x.into(), y: p.dst_y.into(), w: g.width.into(), h: g.height.into() })
    }

    /// Whether the window of `pid` is fully covered by other windows or on another desktop.
    /// None when it is not found (Wayland, no EWMH window manager) or on an X error.
    /// Compositing X servers never report a window as obscured, so this looks at the stacking order.
    pub fn hidden_by_others(&self, pid: i32) -> Option<bool> {
        let stack = self.get32(self.root, STACKING, 4096);
        let cur = self.get32(self.root, CURRENT_DESKTOP, 1);
        let stack = self.prop32(stack)?;
        let cur = self.prop32(cur).map(|v| v[0]);
        let first = |w: Window, a: usize| self.get32(w, a, 1);
        let pd: Vec<_> = stack.iter().map(|&w| (first(w, WM_PID), first(w, WM_DESKTOP))).collect();
        let pd: Vec<_> = pd.into_iter().map(|(p, d)| (self.prop32(p).map(|v| v[0] as i32), self.prop32(d).map(|v| v[0]))).collect();
        let ours = pd.iter().rposition(|(p, _)| *p == Some(pid))?;
        let elsewhere = |d: Option<u32>| matches!((d, cur), (Some(d), Some(c)) if d != ALL_DESKTOPS && d != c);
        if elsewhere(pd[ours].1) {
            return Some(true);
        }
        let rect_req = |w: Window| (self.conn.get_geometry(w).ok(), self.conn.translate_coordinates(w, self.root, 0, 0).ok());
        let (g, p) = rect_req(stack[ours]);
        // Send every request for the windows above before reading any reply.
        let reqs: Vec<_> = stack[ours + 1..]
            .iter()
            .zip(&pd[ours + 1..])
            .filter(|(_, (_, d))| !elsewhere(*d))
            .map(|(&w, _)| (rect_req(w), self.get32(w, WM_STATE, 64), self.get32(w, OPACITY, 1), self.get32(w, FRAME_EXTENTS, 4), self.get32(w, GTK_FRAME_EXTENTS, 4)))
            .collect();
        let target = self.client_rect(g, p)?;
        let mut above = Vec::with_capacity(reqs.len());
        for ((g, p), state, opacity, frame, gtk) in reqs {
            let rect = self.client_rect(g, p);
            let hidden = self.prop32(state).is_some_and(|v| v.contains(&self.atoms[STATE_HIDDEN]));
            let translucent = self.prop32(opacity).is_some_and(|v| v[0] < 0xFFFF_FFFF);
            let (frame, gtk) = (self.prop32(frame), self.prop32(gtk));
            let Some(mut r) = rect.filter(|_| !hidden && !translucent) else { continue };
            // The WM frame is opaque; a client-side decoration's shadow is not.
            if let Some([l, rt, t, b]) = frame.as_deref().and_then(|v| <[u32; 4]>::try_from(v).ok()) {
                let (l, rt, t, b) = (l as i32, rt as i32, t as i32, b as i32);
                r = Rect { x: r.x - l, y: r.y - t, w: r.w + l + rt, h: r.h + t + b };
            }
            if let Some([l, rt, t, b]) = gtk.as_deref().and_then(|v| <[u32; 4]>::try_from(v).ok()) {
                let (l, rt, t, b) = (l as i32, rt as i32, t as i32, b as i32);
                r = Rect { x: r.x + l, y: r.y + t, w: r.w - l - rt, h: r.h - t - b };
            }
            above.push(r);
        }
        Some(fully_covered(target, &above))
    }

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
                // systemd writes a "-" within the name as "\x2d".
                let id = rest.split_once('-').map(|(_, b)| b).unwrap_or(rest).replace("\\x2d", "-").to_lowercase();
                if let Some(e) = self.by_key.get(&id) {
                    return Some(e);
                }
            }
        }
        if let Some(e) = script(&p.info.cmdline).and_then(|s| self.by_key.get(&s.to_lowercase())) {
            return Some(e);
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
        // Any process can give itself any name, also that of a file. The kernel's threads have no icons.
        let name = Some(p.info.name.to_lowercase()).filter(|n| !p.info.kernel_thread && !n.contains('/'));
        if let Some(f) = name.and_then(|n| crate::icons::resolve(&n)) {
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
            fds: None,
            mem: Default::default(),
            io: None,
            gpu: None,
            npu: None,
            isolation: None,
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

    #[test]
    fn interpreted_apps_and_escaped_scopes() {
        let entry = |id: &str, name: &str, exec: &str| parse_desktop(id, "/x".into(), &format!("[Desktop Entry]\nName={name}\nExec={exec}\n")).unwrap();
        let c = Classifier::from_entries(vec![entry("foo.desktop", "Foo", "python3 /usr/share/foo/foo.py"), entry("gnome-terminal.desktop", "Terminal", "term")]);
        let python = |script: &str, unit: Option<&str>| {
            let mut p = proc_(10, 1, 1000, "python3", false);
            p.info = Arc::new(StaticInfo { name: "python3".into(), cmdline: vec!["python3".into(), script.into()], cgroup_unit: unit.map(String::from), ..Default::default() });
            c.display_name(&p)
        };
        assert_eq!(python("/usr/share/foo/foo.py", None), "Foo");
        assert_eq!(python("/home/me/other.py", None), "python3", "another program in the same language");
        assert_eq!(python("x.py", Some("app-gnome-gnome\\x2dterminal-1234.scope")), "Terminal");
    }

    #[test]
    fn fully_covered_cases() {
        let r = |x, y, w, h| Rect { x, y, w, h };
        let t = r(100, 100, 200, 100);
        assert!(fully_covered(t, &[r(0, 0, 1000, 1000)]));
        assert!(fully_covered(t, &[r(100, 100, 100, 100), r(200, 100, 100, 100)]));
        assert!(fully_covered(t, &[r(100, 100, 100, 50), r(200, 100, 100, 50), r(100, 150, 100, 50), r(200, 150, 100, 50)]));
        assert!(!fully_covered(t, &[r(100, 100, 199, 100)]));
        assert!(!fully_covered(t, &[r(100, 100, 100, 100), r(201, 100, 100, 100)]));
        assert!(!fully_covered(t, &[]));
        assert!(!fully_covered(r(100, 100, 0, 100), &[r(0, 0, 1000, 1000)]));
        assert!(!fully_covered(t, &[r(300, 100, 100, 100)]));
        assert!(!fully_covered(t, &[r(0, 0, 100, 1000), r(300, 0, 100, 1000)]));
    }
}
