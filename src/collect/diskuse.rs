//! Each process's share of the time every disk is active, from the root helper's totals.
//!
//! A disk can work on many requests at once, so request times add up to more than the time the
//! disk was active. Each disk's active time is therefore split by request time. A process is only
//! ever charged for disks it used.

use crate::parse::diskuse::{parse, DiskTimes};
use std::collections::HashMap;
use std::path::Path;

/// (device, percent of the time) pairs.
pub type DiskUse = Vec<((u32, u32), f32)>;

#[derive(Default)]
pub struct DiskUseTracker {
    prev: Option<DiskTimes>,
    /// None until two readings of the running helper were made.
    pub by_pid: Option<HashMap<i32, DiskUse>>,
}

impl DiskUseTracker {
    pub fn update(&mut self, path: &Path) {
        // The helper has stopped when the file is old.
        let fresh = std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|m| m.elapsed().map_or(true, |a| a.as_secs() <= 5));
        match fresh.then(|| std::fs::read_to_string(path).ok()).flatten().and_then(|s| parse(&s)) {
            Some(now) => self.add(now),
            None => *self = Self::default(),
        }
    }

    fn add(&mut self, now: DiskTimes) {
        match &self.prev {
            // Not written again since the last look: the last result stands.
            Some(p) if p.ms == now.ms => return,
            Some(p) if p.ms < now.ms => self.by_pid = Some(shares(p, &now)),
            // First reading, or the helper restarted.
            _ => self.by_pid = None,
        }
        self.prev = Some(now);
    }
}

fn shares(a: &DiskTimes, b: &DiskTimes) -> HashMap<i32, DiskUse> {
    let wall = (b.ms - a.ms) as f64;
    // Entries that are new since the last reading started at zero.
    let used: Vec<_> = b.used.iter().map(|(k, v)| (k.0, k.1, v.saturating_sub(a.used.get(k).copied().unwrap_or(0)) as f64)).filter(|u| u.2 > 0.0).collect();
    let mut total: HashMap<(u32, u32), f64> = HashMap::new();
    for (_, dev, ns) in &used {
        *total.entry(*dev).or_default() += ns;
    }
    let mut out: HashMap<i32, DiskUse> = HashMap::new();
    for (pid, dev, ns) in used {
        // A disk that is new in the file has no earlier active time to compare with; its requests are the best bound.
        let active_ms = match (a.active.get(&dev), b.active.get(&dev)) {
            (Some(x), Some(y)) => y.saturating_sub(*x) as f64,
            _ => total[&dev] / 1e6,
        };
        let pct = (active_ms / wall * 100.0).min(100.0) * ns / total[&dev];
        out.entry(pid).or_default().push((dev, pct as f32));
    }
    out
}

/// Percent for a group of processes: that of the disk they use most, like the column's total.
pub fn busiest<'a>(uses: impl Iterator<Item = &'a DiskUse>) -> f32 {
    let mut by_dev: Vec<((u32, u32), f32)> = Vec::new();
    for (dev, pct) in uses.flatten() {
        match by_dev.iter_mut().find(|d| d.0 == *dev) {
            Some(d) => d.1 += pct,
            None => by_dev.push((*dev, *pct)),
        }
    }
    by_dev.iter().map(|d| d.1).fold(0.0, f32::max).min(100.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    const HDD: (u32, u32) = (8, 0);
    const SSD: (u32, u32) = (259, 0);

    fn times(ms: u64, active: &[((u32, u32), u64)], used: &[(i32, (u32, u32), u64)]) -> DiskTimes {
        DiskTimes { ms, active: active.iter().copied().collect(), used: used.iter().map(|u| ((u.0, u.1), u.2 * 1_000_000)).collect() }
    }

    #[test]
    fn busy_hard_disk_does_not_count_for_ssd_users() {
        let mut t = DiskUseTracker::default();
        t.add(times(1000, &[(HDD, 500), (SSD, 100)], &[(1, HDD, 500), (2, SSD, 50)]));
        assert!(t.by_pid.is_none(), "one reading says nothing");
        // In one second the hard disk was active for 940 ms (pid 1) and the SSD for 140 ms, on
        // 300 ms of requests: 200 by pid 2 and 100 by pid 3, which had none before.
        t.add(times(2000, &[(HDD, 1440), (SSD, 240)], &[(1, HDD, 5000), (2, SSD, 250), (3, SSD, 100)]));
        let m = t.by_pid.clone().unwrap();
        let pct = |p: i32| busiest(m.get(&p).into_iter()).round();
        assert_eq!((pct(1), pct(2), pct(3), pct(4)), (94.0, 9.0, 5.0, 0.0));
        // Same file again: unchanged. Helper restart: unknown until the next reading.
        t.add(times(2000, &[], &[]));
        assert_eq!(t.by_pid, Some(m));
        t.add(times(10, &[], &[]));
        assert!(t.by_pid.is_none());
    }

    #[test]
    fn groups_add_up_per_disk() {
        let a: DiskUse = vec![(HDD, 30.0), (SSD, 5.0)];
        let b: DiskUse = vec![(HDD, 20.0), (SSD, 40.0)];
        assert_eq!(busiest([&a, &b].into_iter()), 50.0);
        assert_eq!(busiest(std::iter::empty()), 0.0);
    }

    #[test]
    fn missing_helper() {
        let mut t = DiskUseTracker { prev: None, by_pid: Some(HashMap::new()) };
        t.update(Path::new("/nonexistent/diskstats"));
        assert!(t.by_pid.is_none());
    }
}
