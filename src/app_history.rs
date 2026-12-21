//! Per-app resource usage history, kept by LinuxTM itself while it runs.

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

/// (cpu ticks, disk bytes, network (tx, rx)) at the previous sample.
type LastSample = (u64, u64, Option<(u64, u64)>);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppHistory {
    pub since: u64,
    pub apps: BTreeMap<String, AppUsage>,
    #[serde(skip)]
    last: HashMap<(i32, u64), LastSample>,
    #[serde(skip)]
    last_proc_seq: u64,
}

pub fn default_path() -> PathBuf {
    crate::util::data_dir().join("app_history.json")
}

impl Default for AppHistory {
    fn default() -> Self {
        AppHistory { since: crate::util::now_unix(), apps: BTreeMap::new(), last: HashMap::new(), last_proc_seq: 0 }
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
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self).unwrap_or_default())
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
        let mut next = HashMap::new();
        for p in snap.processes.iter() {
            if p.sample.uid != snap.self_uid {
                continue;
            }
            let (app, is_app) = match app_of(p.pid()) {
                Some(a) => (a, true),
                None if all => (snap.name_of(p.pid()), false),
                None => continue,
            };
            let key = p.sample.key();
            let disk = p.sample.io.map(|i| i.read_bytes + i.write_bytes).unwrap_or(0);
            let cur = (p.sample.cpu_ticks, disk, p.sample.net);
            let entry = self.apps.entry(app.clone()).or_insert_with(|| AppUsage { is_app, ..Default::default() });
            entry.is_app |= is_app;
            match self.last.get(&key) {
                Some(prev) => {
                    entry.cpu_time_ms += cur.0.saturating_sub(prev.0) * 1000 / clk;
                    entry.disk_bytes += cur.1.saturating_sub(prev.1);
                    if let (Some((atx, arx)), Some((btx, brx))) = (prev.2, cur.2) {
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
                }
                None => {
                    // First sighting: count a launch for the app's root process only.
                    let parent_same = app_of(p.sample.ppid).map(|a| a == app).unwrap_or(false);
                    if !parent_same && self.last_proc_seq > 1 {
                        entry.launches += 1;
                    }
                }
            }
            entry.last_seen = now;
            next.insert(key, cur);
        }
        self.last = next;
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
            session: 0,
            fds: None,
            mem: Default::default(),
            io: None,
            gpu: None,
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
                gpu_pct: None,
                gpu_engines: vec![],
                gpu_pdev: None,
                gpu_dedicated: None,
                gpu_shared: None,
                cycle_pct: None,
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
