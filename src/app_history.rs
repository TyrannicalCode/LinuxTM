//! Per-app resource usage history. The window records it while open, and the background recorder
//! (`crate::recorder`) while it is closed; the file carries each process's last counters, so whoever
//! records next continues where the other stopped.

use crate::collect::Snapshot;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppUsage {
    pub cpu_time_ms: u64,
    pub disk_bytes: u64,
    /// Bytes sent + received (only counted while linuxtm-netd runs).
    #[serde(default)]
    pub net_bytes: u64,
    pub launches: u32,
    pub last_seen: u64,
    #[serde(default)]
    pub net_rx: u64,
    #[serde(default)]
    pub net_tx: u64,
    /// Network bytes used while the active connection was marked metered.
    #[serde(default)]
    pub metered_bytes: u64,
    #[serde(default)]
    pub non_metered_bytes: u64,
    /// Desktop notifications the app sent (seen on the session bus).
    #[serde(default)]
    pub notifications: u64,
    /// Recorded as an app (false = only listed with "Show history for all processes").
    #[serde(default = "yes")]
    pub is_app: bool,
}

fn yes() -> bool {
    true
}

/// Counters of a process up to which its use is already in the history.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Counted {
    pid: i32,
    starttime: u64,
    cpu_ticks: u64,
    /// Bytes read and written; None while they can't be read.
    disk: Option<u64>,
    /// (sent, received)
    net: Option<(u64, u64)>,
    /// Its launch was counted, or it was already running when recording first began.
    launched: bool,
}

/// When the last sample was taken: which boot, and clock ticks since it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SampledAt {
    boot: String,
    ticks: u64,
}

fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default().trim().to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppHistory {
    pub since: u64,
    pub apps: BTreeMap<String, AppUsage>,
    #[serde(default, with = "counted_list")]
    last: HashMap<(i32, u64), Counted>,
    /// None until the first sample ever, and in files from before v0.6.
    #[serde(default)]
    sampled_at: Option<SampledAt>,
    #[serde(skip)]
    last_proc_seq: u64,
}

/// JSON has no tuple keys, so the map is stored as a list.
mod counted_list {
    use super::Counted;
    use serde::{Deserialize, Deserializer, Serializer};
    use std::collections::HashMap;

    pub fn serialize<S: Serializer>(m: &HashMap<(i32, u64), Counted>, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(m.values())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<HashMap<(i32, u64), Counted>, D::Error> {
        Ok(Vec::<Counted>::deserialize(d)?.into_iter().map(|c| ((c.pid, c.starttime), c)).collect())
    }
}

pub fn default_path() -> PathBuf {
    crate::util::data_dir().join("app_history.json")
}

impl Default for AppHistory {
    fn default() -> Self {
        AppHistory { since: crate::util::now_unix(), apps: BTreeMap::new(), last: HashMap::new(), sampled_at: None, last_proc_seq: 0 }
    }
}

impl AppHistory {
    pub fn load(path: &Path) -> AppHistory {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<AppHistory>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::util::write_atomic(path, &serde_json::to_string(self)?)
    }

    pub fn reset(&mut self) {
        self.apps.clear();
        self.since = crate::util::now_unix();
    }

    /// Count a desktop notification sent under `app_name` (the Notify call's app name).
    /// Matches a recorded app case-insensitively; otherwise starts an entry under that name.
    pub fn add_notification(&mut self, app_name: &str) {
        let n = app_name.trim();
        if n.is_empty() {
            return;
        }
        let key = self.apps.keys().find(|k| k.eq_ignore_ascii_case(n)).cloned().unwrap_or_else(|| n.to_string());
        let e = self.apps.entry(key).or_default();
        e.notifications += 1;
        e.is_app = true;
        e.last_seen = crate::util::now_unix();
    }

    /// Fold a snapshot in. `app_of` maps a pid to the app it belongs to (None = not an app).
    /// With `all`, processes outside apps are recorded too, under their process name.
    pub fn record(&mut self, snap: &Snapshot, app_of: &dyn Fn(i32) -> Option<String>, all: bool) {
        if snap.proc_seq == self.last_proc_seq {
            return;
        }
        self.last_proc_seq = snap.proc_seq;
        let clk = crate::sys::clk_tck();
        let now = crate::util::now_unix();
        let at = SampledAt { boot: boot_id(), ticks: (snap.cpu.uptime.as_secs_f64() * clk as f64) as u64 };
        let prev_at = self.sampled_at.replace(at.clone());
        let same_boot = prev_at.as_ref().is_some_and(|p| p.boot == at.boot);
        // Started since the last sample, so all of its use is still uncounted.
        let is_new = |starttime: u64| prev_at.as_ref().is_some_and(|p| !same_boot || starttime >= p.ticks);
        let last = if same_boot { std::mem::take(&mut self.last) } else { HashMap::new() };
        for p in snap.processes.iter() {
            if p.sample.uid != snap.self_uid {
                continue;
            }
            let s = &p.sample;
            let disk = s.io.map(|i| i.read_bytes + i.write_bytes);
            let cur = Counted { pid: s.pid, starttime: s.starttime, cpu_ticks: s.cpu_ticks, disk, net: s.net, launched: false };
            let prev = last.get(&s.key()).copied().unwrap_or_else(|| {
                if is_new(s.starttime) {
                    Counted { cpu_ticks: 0, disk: Some(0), net: Some((0, 0)), ..cur }
                } else {
                    // Already running when recording began: count from here on.
                    Counted { launched: prev_at.is_none(), ..cur }
                }
            });
            let (app, is_app) = match app_of(p.pid()) {
                Some(a) => (a, true),
                None if all => (snap.name_of(p.pid()), false),
                None => {
                    // Not an app so far. Its use stays uncounted until its window appears.
                    self.last.insert(s.key(), prev);
                    continue;
                }
            };
            let entry = self.apps.entry(app.clone()).or_insert_with(|| AppUsage { is_app, ..Default::default() });
            entry.is_app |= is_app;
            entry.cpu_time_ms += cur.cpu_ticks.saturating_sub(prev.cpu_ticks) * 1000 / clk;
            entry.disk_bytes += prev.disk.zip(cur.disk).map_or(0, |(a, b)| b.saturating_sub(a));
            if let (Some((atx, arx)), Some((btx, brx))) = (prev.net, cur.net) {
                let (dtx, drx) = (btx.saturating_sub(atx), brx.saturating_sub(arx));
                entry.net_bytes += dtx + drx;
                entry.net_tx += dtx;
                entry.net_rx += drx;
                if snap.metered == Some(true) {
                    entry.metered_bytes += dtx + drx;
                } else {
                    entry.non_metered_bytes += dtx + drx;
                }
            }
            // One launch per app start: only its root process counts.
            if !prev.launched && app_of(s.ppid).as_ref() != Some(&app) {
                entry.launches += 1;
            }
            entry.last_seen = now;
            self.last.insert(s.key(), Counted { launched: true, disk: cur.disk.or(prev.disk), net: cur.net.or(prev.net), ..cur });
        }
        // Processes that have ended are dropped with `last`.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::process::{ProcSample, ProcessInfo, StaticInfo};
    use std::sync::Arc;
    use std::time::Duration;

    fn snap(seq: u64, ticks: u64) -> Snapshot {
        let s = ProcSample {
            pid: 10,
            ppid: 1,
            starttime: 5,
            info: Arc::new(StaticInfo::default()),
            state: 'S',
            uid: 1000,
            euid: 1000,
            cpu_ticks: ticks,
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
            net: Some((ticks * 2, ticks)),
        };
        Snapshot {
            seq,
            proc_seq: seq,
            self_uid: 1000,
            processes: vec![ProcessInfo {
                sample: s,
                cpu_pct: 0.0,
                disk_read_bps: 0.0,
                disk_write_bps: 0.0,
                disk_use: vec![],
                gpu_pct: None,
                gpu_engines: vec![],
                gpu_pdev: None,
                gpu_dedicated: None,
                gpu_shared: None,
                npu_pct: None,
                cycle_pct: None,
                power: None,
                power_avg: None,
                ws_delta: 0,
                pf_delta: 0,
                net_tx_bps: None,
                net_rx_bps: None,
                cpu_time: Duration::ZERO,
                private_bytes: 0,
                efficiency: false,
            }]
            .into(),
            ..Default::default()
        }
    }

    #[test]
    fn accumulates_and_resets() {
        let mut h = AppHistory::default();
        let f = |pid: i32| (pid == 10).then(|| "Editor".to_string());
        h.record(&snap(1, 100), &f, false);
        h.record(&snap(2, 100 + 3 * crate::sys::clk_tck()), &f, false);
        assert_eq!(h.apps["Editor"].cpu_time_ms, 3000);
        assert_eq!(h.apps["Editor"].net_bytes, 3 * 3 * crate::sys::clk_tck());
        let j = serde_json::to_string(&h).unwrap();
        let back: AppHistory = serde_json::from_str(&j).unwrap();
        assert_eq!(back.apps["Editor"].cpu_time_ms, 3000);
        h.reset();
        assert!(h.apps.is_empty());
    }

    #[test]
    fn record_skips_unchanged_process_data() {
        let mut h = AppHistory::default();
        let f = |pid: i32| (pid == 10).then(|| "Editor".to_string());
        h.record(&snap(1, 100), &f, false);
        let before = h.apps["Editor"].clone();
        // A light tick: new seq, same process data.
        h.record(&Snapshot { proc_seq: 1, ..snap(2, 100) }, &f, false);
        assert_eq!(h.apps["Editor"].launches, before.launches);
        assert_eq!(h.apps["Editor"].cpu_time_ms, before.cpu_time_ms);
        assert_eq!(h.last_proc_seq, 1, "a light tick is not folded in again");
        h.record(&Snapshot { proc_seq: 2, ..snap(3, 200) }, &f, false);
        assert_eq!(h.apps["Editor"].cpu_time_ms, before.cpu_time_ms + 1000 * 100 / crate::sys::clk_tck());
    }

    fn at(mut s: Snapshot, uptime_ticks: u64, starttime: u64) -> Snapshot {
        s.cpu.uptime = Duration::from_secs_f64(uptime_ticks as f64 / crate::sys::clk_tck() as f64);
        let mut p = s.processes.to_vec();
        p[0].sample.starttime = starttime;
        s.processes = p.into();
        s
    }

    #[test]
    fn the_next_recorder_continues_from_the_file() {
        let clk = crate::sys::clk_tck();
        let f = |pid: i32| (pid == 10).then(|| "Editor".to_string());
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("h.json");
        let mut window = AppHistory::default();
        window.record(&at(snap(1, 50 * clk), 1000 * clk, 5), &f, false);
        assert_eq!(window.apps["Editor"].cpu_time_ms, 0, "use from before the first sample ever is not counted");
        assert_eq!(window.apps["Editor"].launches, 0);
        window.save(&path).unwrap();
        // Another program instance picks the same process up later: only the difference counts.
        let mut rec = AppHistory::load(&path);
        rec.record(&at(snap(1, 53 * clk), 1010 * clk, 5), &f, false);
        assert_eq!((rec.apps["Editor"].cpu_time_ms, rec.apps["Editor"].launches), (3000, 0));
        // A process started since the last sample counts in full, launch included.
        rec.record(&at(snap(2, 2 * clk), 1020 * clk, 1015 * clk), &f, false);
        assert_eq!((rec.apps["Editor"].cpu_time_ms, rec.apps["Editor"].launches), (5000, 1));
        rec.record(&at(snap(3, 2 * clk), 1030 * clk, 1015 * clk), &f, false);
        assert_eq!((rec.apps["Editor"].cpu_time_ms, rec.apps["Editor"].launches), (5000, 1), "nothing twice");
    }

    /// A program that starts another one can make its counters unreadable for a while, as sudo does.
    #[test]
    fn disk_use_is_counted_once_when_it_was_hidden_for_a_while() {
        let f = |pid: i32| (pid == 10).then(|| "Editor".to_string());
        let mut h = AppHistory::default();
        for (i, read) in [Some(1000), Some(1500), None, Some(1700)].into_iter().enumerate() {
            let mut s = snap(i as u64 + 1, 0);
            let mut p = s.processes.to_vec();
            p[0].sample.io = read.map(|read_bytes| crate::parse::proc::PidIo { read_bytes, ..Default::default() });
            s.processes = p.into();
            h.record(&s, &f, false);
        }
        assert_eq!(h.apps["Editor"].disk_bytes, 700);
    }

    #[test]
    fn after_a_reboot_everything_running_is_new() {
        let clk = crate::sys::clk_tck();
        let f = |pid: i32| (pid == 10).then(|| "Editor".to_string());
        let mut h = AppHistory::default();
        h.record(&at(snap(1, 50 * clk), 9000 * clk, 5), &f, false);
        h.sampled_at.as_mut().unwrap().boot = "another boot".into();
        // Same pid and start time as before the reboot, but a different process.
        h.record(&at(snap(2, 4 * clk), 100 * clk, 5), &f, false);
        assert_eq!((h.apps["Editor"].cpu_time_ms, h.apps["Editor"].launches), (4000, 1));
    }

    #[test]
    fn use_before_the_window_appears_is_counted() {
        let clk = crate::sys::clk_tck();
        let none = |_: i32| None::<String>;
        let f = |pid: i32| (pid == 10).then(|| "Editor".to_string());
        let mut h = AppHistory::default();
        h.record(&Snapshot { processes: Default::default(), ..at(snap(1, 0), 100 * clk, 5) }, &none, false);
        h.record(&at(snap(2, 2 * clk), 110 * clk, 105 * clk), &none, false);
        assert!(h.apps.is_empty());
        h.record(&at(snap(3, 3 * clk), 120 * clk, 105 * clk), &f, false);
        assert_eq!((h.apps["Editor"].cpu_time_ms, h.apps["Editor"].launches), (3000, 1));
    }

    #[test]
    fn old_history_files_without_network_still_load() {
        let old = r#"{"since":1,"apps":{"Editor":{"cpu_time_ms":5,"disk_bytes":6,"launches":1,"last_seen":2}}}"#;
        let h: AppHistory = serde_json::from_str(old).unwrap();
        assert_eq!(h.apps["Editor"].net_bytes, 0);
        assert_eq!(h.apps["Editor"].disk_bytes, 6);
        assert!(h.apps["Editor"].is_app);
        assert_eq!(h.apps["Editor"].notifications, 0);
    }

    #[test]
    fn splits_network_by_direction_and_metering() {
        let clk = crate::sys::clk_tck();
        let f = |pid: i32| (pid == 10).then(|| "Editor".to_string());
        let mut h = AppHistory::default();
        h.record(&snap(1, 100), &f, false);
        let mut s2 = snap(2, 100 + clk);
        s2.metered = Some(true);
        h.record(&s2, &f, false);
        let mut s3 = snap(3, 100 + 2 * clk);
        s3.metered = Some(false);
        h.record(&s3, &f, false);
        let e = &h.apps["Editor"];
        assert_eq!((e.net_tx, e.net_rx), (4 * clk, 2 * clk));
        assert_eq!((e.metered_bytes, e.non_metered_bytes), (3 * clk, 3 * clk));
    }

    #[test]
    fn all_processes_records_non_apps_by_name() {
        let none = |_: i32| None::<String>;
        let mut h = AppHistory::default();
        h.record(&snap(1, 100), &none, false);
        assert!(h.apps.is_empty());
        h.record(&snap(2, 200), &none, true);
        assert_eq!(h.apps.len(), 1);
        assert!(!h.apps.values().next().unwrap().is_app);
    }

    #[test]
    fn notifications_match_existing_app_ignoring_case() {
        let f = |pid: i32| (pid == 10).then(|| "Editor".to_string());
        let mut h = AppHistory::default();
        h.record(&snap(1, 100), &f, false);
        h.add_notification("editor");
        h.add_notification("Mail");
        h.add_notification(" ");
        assert_eq!(h.apps["Editor"].notifications, 1);
        assert_eq!(h.apps["Mail"].notifications, 1);
        assert_eq!(h.apps.len(), 2);
    }
}
