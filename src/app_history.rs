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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppHistory {
    pub since: u64,
    pub apps: BTreeMap<String, AppUsage>,
    #[serde(skip)]
    last: HashMap<(i32, u64), (u64, u64, Option<u64>)>,
    #[serde(skip)]
    last_seq: u64,
}

pub fn default_path() -> PathBuf {
    crate::util::data_dir().join("app_history.json")
}

impl Default for AppHistory {
    fn default() -> Self {
        AppHistory { since: crate::util::now_unix(), apps: BTreeMap::new(), last: HashMap::new(), last_seq: 0 }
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

    /// Fold a snapshot in. `app_of` maps a pid to the app it belongs to (None = not an app).
    pub fn record(&mut self, snap: &Snapshot, app_of: &dyn Fn(i32) -> Option<String>) {
        if snap.seq == self.last_seq {
            return;
        }
        self.last_seq = snap.seq;
        let clk = crate::sys::clk_tck();
        let now = crate::util::now_unix();
        let mut next = HashMap::new();
        for p in &snap.processes {
            if p.sample.uid != snap.self_uid {
                continue;
            }
            let Some(app) = app_of(p.pid()) else { continue };
            let key = p.sample.key();
            let disk = p.sample.io.map(|i| i.read_bytes + i.write_bytes).unwrap_or(0);
            let cur = (p.sample.cpu_ticks, disk, p.sample.net.map(|(tx, rx)| tx + rx));
            let entry = self.apps.entry(app.clone()).or_default();
            match self.last.get(&key) {
                Some(prev) => {
                    entry.cpu_time_ms += cur.0.saturating_sub(prev.0) * 1000 / clk;
                    entry.disk_bytes += cur.1.saturating_sub(prev.1);
                    if let (Some(a), Some(b)) = (prev.2, cur.2) {
                        entry.net_bytes += b.saturating_sub(a);
                    }
                }
                None => {
                    // First sighting: count a launch for the app's root process only.
                    let parent_same = app_of(p.sample.ppid).map(|a| a == app).unwrap_or(false);
                    if !parent_same && self.last_seq > 1 {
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
            gpu_ns: None,
            page_faults: 0,
            net: Some((ticks * 2, ticks)),
        };
        Snapshot {
            seq,
            self_uid: 1000,
            processes: vec![ProcessInfo {
                sample: s,
                cpu_pct: 0.0,
                disk_read_bps: 0.0,
                disk_write_bps: 0.0,
                gpu_pct: None,
                net_tx_bps: None,
                net_rx_bps: None,
                cpu_time: Duration::ZERO,
                private_bytes: 0,
                efficiency: false,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn accumulates_and_resets() {
        let mut h = AppHistory::default();
        let f = |pid: i32| (pid == 10).then(|| "Editor".to_string());
        h.record(&snap(1, 100), &f);
        h.record(&snap(2, 100 + 3 * crate::sys::clk_tck()), &f);
        assert_eq!(h.apps["Editor"].cpu_time_ms, 3000);
        assert_eq!(h.apps["Editor"].net_bytes, 3 * 3 * crate::sys::clk_tck());
        let j = serde_json::to_string(&h).unwrap();
        let back: AppHistory = serde_json::from_str(&j).unwrap();
        assert_eq!(back.apps["Editor"].cpu_time_ms, 3000);
        h.reset();
        assert!(h.apps.is_empty());
    }

    #[test]
    fn old_history_files_without_network_still_load() {
        let old = r#"{"since":1,"apps":{"Editor":{"cpu_time_ms":5,"disk_bytes":6,"launches":1,"last_seen":2}}}"#;
        let h: AppHistory = serde_json::from_str(old).unwrap();
        assert_eq!(h.apps["Editor"].net_bytes, 0);
        assert_eq!(h.apps["Editor"].disk_bytes, 6);
    }
}
