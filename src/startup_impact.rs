//! Startup impact: a small recorder (`linuxtm --record-startup`, run from its own autostart entry at
//! sign-in) measures CPU time and disk I/O of each startup item's processes during the first minute,
//! and the Startup page reads the result. The same process then goes on as the App history recorder. Also tracks when items were disabled.

use crate::parse::proc::{parse_cgroup_unit, parse_pid_io, parse_pid_stat};
use crate::startup::Impact;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Desktop-file id of the recorder's own autostart entry (hidden from the Startup list).
pub const RECORDER_ID: &str = "linuxtm-startup-recorder.desktop";
/// How long after sign-in to measure.
pub const WINDOW: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measured {
    pub cpu_ms: u64,
    pub disk_bytes: u64,
}

impl Measured {
    /// High: >1 s CPU or >3 MB disk. Medium: >300 ms CPU or >300 KB disk. Otherwise Low.
    pub fn impact(&self) -> Impact {
        if self.cpu_ms > 1000 || self.disk_bytes > 3_000_000 {
            Impact::High
        } else if self.cpu_ms > 300 || self.disk_bytes > 300_000 {
            Impact::Medium
        } else {
            Impact::Low
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImpactFile {
    pub recorded_at: u64,
    /// Key: autostart file id (`foo.desktop`) or user unit name (`foo.service`).
    pub items: BTreeMap<String, Measured>,
}

pub fn impact_path() -> PathBuf {
    crate::util::data_dir().join("startup_impact.json")
}

pub fn state_path() -> PathBuf {
    crate::util::data_dir().join("startup_state.json")
}

pub fn load_impact(path: &Path) -> ImpactFile {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Disabled-at times (unix seconds) by item key.
pub fn load_disabled_times(path: &Path) -> HashMap<String, u64> {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Record (disable) or forget (enable) when an item was disabled.
pub fn note_enabled(path: &Path, key: &str, enabled: bool, now: u64) -> std::io::Result<()> {
    let mut m = load_disabled_times(path);
    if enabled {
        m.remove(key);
    } else {
        m.insert(key.to_string(), now);
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(&m).unwrap_or_default())
}

/// What a startup item launches, for matching it to running processes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Matcher {
    /// Program base name (from the desktop entry's Exec).
    Program(String),
    /// systemd user unit name.
    Unit(String),
}

/// One process as seen in /proc.
#[derive(Clone, Debug, Default)]
pub struct ProcView {
    pub pid: i32,
    pub ppid: i32,
    pub starttime: u64,
    pub comm: String,
    pub exe_base: Option<String>,
    pub argv: Vec<String>,
    pub unit: Option<String>,
    pub cpu_ticks: u64,
    pub disk_bytes: u64,
}

fn base(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

impl Matcher {
    pub fn key_program(exec: &str) -> Option<Matcher> {
        crate::parse::desktop::exec_program(exec).map(|p| Matcher::Program(base(&p).to_string())).filter(|m| !matches!(m, Matcher::Program(p) if p.is_empty()))
    }

    pub fn matches(&self, p: &ProcView) -> bool {
        match self {
            Matcher::Unit(u) => p.unit.as_deref() == Some(u.as_str()),
            Matcher::Program(prog) => {
                // comm is truncated to 15 bytes by the kernel.
                let short: String = prog.chars().take(15).collect();
                p.comm == short
                    || p.exe_base.as_deref() == Some(prog.as_str())
                    || p.argv.first().map(|a| base(a) == prog).unwrap_or(false)
                    // Interpreted programs: `python3 /usr/bin/foo`.
                    || p.argv.get(1).map(|a| base(a) == prog).unwrap_or(false)
            }
        }
    }
}

/// Sum CPU and disk for each item over its matching processes and their descendants, counting each
/// process once (first matching item wins). Only processes started in `[from, to]` (clock ticks since
/// boot) can be roots.
pub fn measure(procs: &[ProcView], items: &[(String, Matcher)], from: u64, to: u64, clk: u64) -> BTreeMap<String, Measured> {
    let mut children: HashMap<i32, Vec<usize>> = HashMap::new();
    for (i, p) in procs.iter().enumerate() {
        children.entry(p.ppid).or_default().push(i);
    }
    let mut owner: HashMap<usize, usize> = HashMap::new();
    for (k, (_, m)) in items.iter().enumerate() {
        for (i, p) in procs.iter().enumerate() {
            if owner.contains_key(&i) || p.starttime < from || p.starttime > to || !m.matches(p) {
                continue;
            }
            let mut stack = vec![i];
            while let Some(j) = stack.pop() {
                if owner.contains_key(&j) {
                    continue;
                }
                owner.insert(j, k);
                stack.extend(children.get(&procs[j].pid).into_iter().flatten().copied());
            }
        }
    }
    let mut out = BTreeMap::new();
    for (i, k) in owner {
        let e: &mut Measured = out.entry(items[k].0.clone()).or_default();
        e.cpu_ms += procs[i].cpu_ticks * 1000 / clk.max(1);
        e.disk_bytes += procs[i].disk_bytes;
    }
    out
}

/// Read this user's processes from /proc.
pub fn scan_procs(uid: u32) -> Vec<ProcView> {
    let mut v = Vec::new();
    let Ok(rd) = std::fs::read_dir("/proc") else { return v };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else { continue };
        let dir = e.path();
        if std::fs::metadata(&dir).map(|m| std::os::unix::fs::MetadataExt::uid(&m)).ok() != Some(uid) {
            continue;
        }
        let Some(st) = std::fs::read_to_string(dir.join("stat")).ok().and_then(|s| parse_pid_stat(&s)) else { continue };
        let io = std::fs::read_to_string(dir.join("io")).ok().and_then(|s| parse_pid_io(&s));
        v.push(ProcView {
            pid,
            ppid: st.ppid,
            starttime: st.starttime,
            comm: st.comm.clone(),
            exe_base: std::fs::read_link(dir.join("exe")).ok().and_then(|p| p.file_name().map(|f| f.to_string_lossy().trim_end_matches(" (deleted)").to_string())),
            argv: std::fs::read(dir.join("cmdline")).map(|b| b.split(|c| *c == 0).filter(|x| !x.is_empty()).map(|x| String::from_utf8_lossy(x).into_owned()).collect()).unwrap_or_default(),
            unit: std::fs::read_to_string(dir.join("cgroup")).ok().and_then(|s| parse_cgroup_unit(&s)),
            cpu_ticks: st.utime + st.stime,
            disk_bytes: io.map(|i| i.read_bytes + i.write_bytes).unwrap_or(0),
        });
    }
    v
}

/// Matchers for every startup item, keyed like `ImpactFile::items`.
pub fn matchers(items: &[crate::startup::StartupItem]) -> Vec<(String, Matcher)> {
    items
        .iter()
        .filter_map(|it| match &it.source {
            crate::startup::StartupSource::Autostart { id, .. } => Matcher::key_program(&it.command).map(|m| (id.clone(), m)),
            crate::startup::StartupSource::UserUnit(u) => Some((u.clone(), Matcher::Unit(u.clone()))),
        })
        .collect()
}

/// `linuxtm --record-startup`: wait out the sign-in window, then measure and save.
pub fn run_recorder() {
    let uid = unsafe { libc::getuid() };
    let clk = crate::sys::clk_tck();
    let me = std::fs::read_to_string("/proc/self/stat").ok().and_then(|s| parse_pid_stat(&s));
    let Some(me) = me else { return };
    // Autostart entries are launched together; allow ones that started a little before us.
    let from = me.starttime.saturating_sub(30 * clk);
    let to = me.starttime + WINDOW.as_secs() * clk;
    if crate::sys::sleep_held(WINDOW) == crate::sys::Slept::Stop {
        std::process::exit(0);
    }
    let (items, _) = crate::startup::load_startup_items(false);
    let ms = matchers(&items);
    let procs = scan_procs(uid);
    let file = ImpactFile { recorded_at: crate::util::now_unix(), items: measure(&procs, &ms, from, to, clk) };
    let p = impact_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(&p, serde_json::to_string_pretty(&file).unwrap_or_default());
}

/// Which items have a process running right now (autostart by program, units by cgroup).
pub fn running_now(items: &[(String, Matcher)], procs: &[ProcView]) -> std::collections::HashSet<String> {
    items.iter().filter(|(_, m)| procs.iter().any(|p| m.matches(p))).map(|(k, _)| k.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pv(pid: i32, ppid: i32, start: u64, comm: &str, ticks: u64, disk: u64) -> ProcView {
        ProcView { pid, ppid, starttime: start, comm: comm.into(), cpu_ticks: ticks, disk_bytes: disk, ..Default::default() }
    }

    #[test]
    fn impact_thresholds() {
        assert_eq!(Measured { cpu_ms: 1001, disk_bytes: 0 }.impact(), Impact::High);
        assert_eq!(Measured { cpu_ms: 0, disk_bytes: 3_000_001 }.impact(), Impact::High);
        assert_eq!(Measured { cpu_ms: 301, disk_bytes: 0 }.impact(), Impact::Medium);
        assert_eq!(Measured { cpu_ms: 0, disk_bytes: 300_001 }.impact(), Impact::Medium);
        assert_eq!(Measured { cpu_ms: 300, disk_bytes: 300_000 }.impact(), Impact::Low);
    }

    #[test]
    fn measures_tree_inside_window_once() {
        let procs = [
            pv(10, 1, 500, "nm-applet", 100, 1000),
            pv(11, 10, 600, "helper", 50, 10),
            pv(12, 1, 99_999, "nm-applet", 900, 0), // started long after sign-in: not a root
            pv(20, 1, 510, "python3", 20, 0),
        ];
        let mut p20 = procs[3].clone();
        p20.argv = vec!["/usr/bin/python3".into(), "/usr/bin/blueman-applet".into()];
        let procs = vec![procs[0].clone(), procs[1].clone(), procs[2].clone(), p20];
        let items = vec![
            ("nm-applet.desktop".to_string(), Matcher::Program("nm-applet".into())),
            ("blueman.desktop".to_string(), Matcher::Program("blueman-applet".into())),
            ("dup.desktop".to_string(), Matcher::Program("helper".into())),
        ];
        let m = measure(&procs, &items, 400, 6500, 100);
        assert_eq!(m["nm-applet.desktop"], Measured { cpu_ms: 1500, disk_bytes: 1010 });
        assert_eq!(m["blueman.desktop"].cpu_ms, 200);
        assert!(!m.contains_key("dup.desktop"), "child already counted for its parent's item");
    }

    #[test]
    fn long_program_names_match_truncated_comm() {
        let p = pv(1, 0, 0, "gnome-keyring-d", 0, 0);
        assert!(Matcher::Program("gnome-keyring-daemon".into()).matches(&p));
        assert!(!Matcher::Program("gnome-keyring".into()).matches(&p));
    }

    #[test]
    fn disabled_times_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("s.json");
        note_enabled(&p, "a.desktop", false, 100).unwrap();
        note_enabled(&p, "b.service", false, 200).unwrap();
        note_enabled(&p, "a.desktop", true, 300).unwrap();
        let m = load_disabled_times(&p);
        assert_eq!(m.get("b.service"), Some(&200));
        assert!(!m.contains_key("a.desktop"));
    }
}
