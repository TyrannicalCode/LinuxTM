use super::history::Ring;
use crate::parse::sys::{self as ps, DiskStat};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskKind {
    Ssd,
    Hdd,
    Nvme,
    Removable,
    Unknown,
}

impl DiskKind {
    pub fn label(self) -> &'static str {
        match self {
            DiskKind::Ssd => "SSD",
            DiskKind::Hdd => "HDD",
            DiskKind::Nvme => "SSD (NVMe)",
            DiskKind::Removable => "Removable",
            DiskKind::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DiskState {
    pub index: usize,
    pub name: String,
    pub model: String,
    pub kind: DiskKind,
    pub capacity: u64,
    pub formatted: u64,
    pub mounts: Vec<String>,
    pub system_disk: bool,
    pub page_file: bool,
    pub active: Ring,
    pub read: Ring,
    pub write: Ring,
    pub avg_response_ms: f32,
}

impl DiskState {
    pub fn new(name: &str) -> DiskState {
        DiskState {
            index: 0,
            name: name.to_string(),
            model: String::new(),
            kind: DiskKind::Unknown,
            capacity: 0,
            formatted: 0,
            mounts: vec![],
            system_disk: false,
            page_file: false,
            active: Ring::default(),
            read: Ring::default(),
            write: Ring::default(),
            avg_response_ms: 0.0,
        }
    }
}

fn rd(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn is_physical(name: &str) -> bool {
    !["loop", "ram", "zram", "dm-", "sr", "fd", "nbd"].iter().any(|p| name.starts_with(p))
}

/// Block device basename for a /dev path (follows symlinks like /dev/mapper/x → dm-0).
fn dev_block_name(dev: &str) -> Option<String> {
    if !dev.starts_with("/dev/") {
        return None;
    }
    let real = std::fs::canonicalize(dev).unwrap_or_else(|_| PathBuf::from(dev));
    real.file_name().map(|s| s.to_string_lossy().into_owned())
}

/// All block names that live on disk `disk`: its partitions and any dm/md holders of them.
fn members(disk: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    let base = Path::new("/sys/block").join(disk);
    let mut stack = vec![disk.to_string()];
    if let Ok(rdir) = std::fs::read_dir(&base) {
        for e in rdir.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(disk) {
                stack.push(n);
            }
        }
    }
    while let Some(n) = stack.pop() {
        if !set.insert(n.clone()) {
            continue;
        }
        let holders = if n == disk { base.join("holders") } else { base.join(&n).join("holders") };
        let holders = if holders.exists() { holders } else { Path::new("/sys/class/block").join(&n).join("holders") };
        if let Ok(h) = std::fs::read_dir(holders) {
            for e in h.flatten() {
                stack.push(e.file_name().to_string_lossy().into_owned());
            }
        }
    }
    set
}

#[derive(Default)]
pub struct DiskTracker {
    prev: HashMap<String, DiskStat>,
    pub disks: Vec<DiskState>,
    static_age: u32,
}

/// The device of the file system that a file is on.
fn device_of<'a>(file: &str, mounts: &'a [(String, String, String)]) -> Option<&'a str> {
    let holds = |m: &&(String, String, String)| Path::new(file).starts_with(&m.1);
    // Of two mounts at the same place, the later one covers the other.
    mounts.iter().filter(holds).max_by_key(|m| Path::new(&m.1).components().count()).map(|m| m.0.as_str())
}

impl DiskTracker {
    fn refresh_static(&mut self) {
        let mounts = ps::parse_mounts(&std::fs::read_to_string("/proc/mounts").unwrap_or_default());
        let swaps = ps::parse_swaps(&std::fs::read_to_string("/proc/swaps").unwrap_or_default());
        let mut names: Vec<String> = std::fs::read_dir("/sys/block")
            .map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        names.retain(|n| is_physical(n));
        names.sort();
        let old: HashMap<String, DiskState> = self.disks.drain(..).map(|d| (d.name.clone(), d)).collect();
        for (i, name) in names.into_iter().enumerate() {
            let sys = Path::new("/sys/block").join(&name);
            let size = rd(sys.join("size")).parse::<u64>().unwrap_or(0) * 512;
            if size == 0 {
                continue;
            }
            let mem = members(&name);
            let mut formatted = 0;
            let mut mps = Vec::new();
            let mut seen_dev = HashSet::new();
            for (dev, mp, _fs) in &mounts {
                if let Some(b) = dev_block_name(dev) {
                    if mem.contains(&b) {
                        mps.push(mp.clone());
                        if seen_dev.insert(b) {
                            formatted += crate::sys::statvfs(mp).map(|x| x.0).unwrap_or(0);
                        }
                    }
                }
            }
            let page_file = swaps.iter().any(|s| {
                dev_block_name(s).map(|b| mem.contains(&b)).unwrap_or(false)
                    || device_of(s, &mounts).and_then(dev_block_name).is_some_and(|b| mem.contains(&b))
            });
            let kind = if rd(sys.join("removable")) == "1" {
                DiskKind::Removable
            } else if name.starts_with("nvme") {
                DiskKind::Nvme
            } else {
                match rd(sys.join("queue/rotational")).as_str() {
                    "0" => DiskKind::Ssd,
                    "1" => DiskKind::Hdd,
                    _ => DiskKind::Unknown,
                }
            };
            let mut model = rd(sys.join("device/model"));
            if model.is_empty() {
                model = rd(sys.join("device/name"));
            }
            let mut d = old.get(&name).cloned().unwrap_or_else(|| DiskState::new(&name));
            d.index = i;
            d.model = model;
            d.kind = kind;
            d.capacity = size;
            d.formatted = formatted;
            d.system_disk = mps.iter().any(|m| m == "/");
            d.mounts = mps;
            d.page_file = page_file;
            self.disks.push(d);
        }
        for (i, d) in self.disks.iter_mut().enumerate() {
            d.index = i;
        }
    }

    pub fn update(&mut self, stats: &str, dt: Duration) {
        if self.static_age == 0 || self.disks.is_empty() {
            self.refresh_static();
        }
        self.static_age = (self.static_age + 1) % 10;
        let cur: HashMap<String, DiskStat> = ps::parse_diskstats(stats).into_iter().map(|d| (d.name.clone(), d)).collect();
        let secs = dt.as_secs_f64().max(1e-3);
        for d in &mut self.disks {
            let (Some(c), Some(p)) = (cur.get(&d.name), self.prev.get(&d.name)) else {
                continue;
            };
            let busy_ms = c.io_ticks_ms.saturating_sub(p.io_ticks_ms) as f64;
            d.active.push(active_pct(busy_ms, secs));
            d.read.push((c.sectors_read.saturating_sub(p.sectors_read) * 512) as f32 / secs as f32);
            d.write.push((c.sectors_written.saturating_sub(p.sectors_written) * 512) as f32 / secs as f32);
            let ios = c.reads_completed.saturating_sub(p.reads_completed) + c.writes_completed.saturating_sub(p.writes_completed);
            let ms = c.ms_reading.saturating_sub(p.ms_reading) + c.ms_writing.saturating_sub(p.ms_writing);
            d.avg_response_ms = if ios == 0 { 0.0 } else { ms as f32 / ios as f32 };
        }
        self.prev = cur;
    }
}

pub fn active_pct(busy_ms: f64, secs: f64) -> f32 {
    (busy_ms / (secs * 1000.0) * 100.0).clamp(0.0, 100.0) as f32
}

#[cfg(test)]
mod tests {
    #[test]
    fn active() {
        assert_eq!(super::active_pct(500.0, 1.0), 50.0);
        assert_eq!(super::active_pct(5000.0, 1.0), 100.0);
    }
}

#[cfg(test)]
mod mount_tests {
    use super::*;

    #[test]
    fn a_swap_file_is_on_the_innermost_mount() {
        let m = |d: &str, p: &str| (d.to_string(), p.to_string(), "ext4".to_string());
        let mounts = [m("/dev/sda1", "/"), m("/dev/sdb1", "/home"), m("/dev/sdc1", "/home/me")];
        assert_eq!(device_of("/swapfile", &mounts), Some("/dev/sda1"));
        assert_eq!(device_of("/home2/swapfile", &mounts), Some("/dev/sda1"), "not on /home");
        assert_eq!(device_of("/home/me/swapfile", &mounts), Some("/dev/sdc1"));
        assert_eq!(device_of("/dev/sdd1", &[]), None);
    }
}
