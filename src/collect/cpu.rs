use super::history::Ring;
use crate::parse::{proc::ProcStat, sys as ps};
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct CpuStatic {
    pub model: String,
    pub base_mhz: Option<f32>,
    pub max_mhz: Option<f32>,
    pub sockets: u32,
    pub cores: u32,
    pub logical: u32,
    pub virtualization: Option<&'static str>,
    pub l1_kb: Option<u32>,
    pub l2_kb: Option<u32>,
    pub l3_kb: Option<u32>,
}

fn read_f(p: impl AsRef<Path>) -> Option<f32> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

impl CpuStatic {
    pub fn load() -> CpuStatic {
        let ci = ps::parse_cpuinfo(&std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default());
        let base = "/sys/devices/system/cpu/cpu0/cpufreq";
        let base_mhz = read_f(format!("{base}/base_frequency"))
            .or_else(|| read_f(format!("{base}/cpuinfo_max_freq")))
            .map(|k| k / 1000.0)
            .or_else(|| ci.mhz.first().copied());
        let max_mhz = read_f(format!("{base}/cpuinfo_max_freq")).map(|k| k / 1000.0);
        // Cache sizes: sum L1 data+instruction for cpu0 times cores, like Windows reports totals.
        let (mut l1, mut l2, mut l3) = (None, None, None);
        if let Ok(rd) = std::fs::read_dir("/sys/devices/system/cpu/cpu0/cache") {
            for e in rd.flatten() {
                let d = e.path();
                let level = std::fs::read_to_string(d.join("level")).unwrap_or_default();
                let Some(size) = std::fs::read_to_string(d.join("size")).ok().and_then(|s| ps::parse_cache_size(&s)) else {
                    continue;
                };
                let shared = std::fs::read_to_string(d.join("shared_cpu_list")).unwrap_or_default();
                let sharers = crate::parse::proc::affinity_from_list(shared.trim(), 4096).iter().filter(|b| **b).count().max(1) as u32;
                let instances = (ci.logical / sharers).max(1);
                let total = size * instances;
                match level.trim() {
                    "1" => *l1.get_or_insert(0) += total,
                    "2" => *l2.get_or_insert(0) += total,
                    "3" => *l3.get_or_insert(0) += total,
                    _ => {}
                }
            }
        }
        CpuStatic {
            model: ci.model_name,
            base_mhz,
            max_mhz,
            sockets: ci.sockets,
            cores: ci.cores,
            logical: ci.logical.max(crate::sys::num_cpus() as u32),
            virtualization: ci.virtualization,
            l1_kb: l1,
            l2_kb: l2,
            l3_kb: l3,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CpuState {
    pub total: Ring,
    pub kernel: Ring,
    pub per_core: Vec<Ring>,
    pub per_core_kernel: Vec<Ring>,
    pub speed_mhz: f32,
    pub processes: u32,
    pub threads: u32,
    pub handles: u64,
    pub uptime: Duration,
}

fn pct(busy: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (busy as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32
    }
}

impl CpuState {
    pub fn update_times(&mut self, prev: &ProcStat, cur: &ProcStat) {
        let d = |a: u64, b: u64| b.saturating_sub(a);
        let dt = d(prev.total.total(), cur.total.total());
        self.total.push(pct(d(prev.total.busy(), cur.total.busy()), dt));
        self.kernel.push(pct(d(prev.total.kernel(), cur.total.kernel()), dt));
        let n = cur.per_cpu.len();
        self.per_core.resize(n, Ring::default());
        self.per_core_kernel.resize(n, Ring::default());
        for i in 0..n {
            let c = &cur.per_cpu[i];
            let p = prev.per_cpu.get(i).copied().unwrap_or(*c);
            let t = d(p.total(), c.total());
            self.per_core[i].push(pct(d(p.busy(), c.busy()), t));
            self.per_core_kernel[i].push(pct(d(p.kernel(), c.kernel()), t));
        }
    }

    pub fn read_speed() -> f32 {
        let mut sum = 0.0;
        let mut n = 0;
        if let Ok(rd) = std::fs::read_dir("/sys/devices/system/cpu") {
            for e in rd.flatten() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                if !name.starts_with("cpu") || !name[3..].chars().all(|c| c.is_ascii_digit()) || name.len() == 3 {
                    continue;
                }
                if let Some(k) = read_f(e.path().join("cpufreq/scaling_cur_freq")) {
                    sum += k / 1000.0;
                    n += 1;
                }
            }
        }
        if n > 0 {
            return sum / n as f32;
        }
        let ci = ps::parse_cpuinfo(&std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default());
        if ci.mhz.is_empty() {
            0.0
        } else {
            ci.mhz.iter().sum::<f32>() / ci.mhz.len() as f32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::proc::CpuTimes;

    #[test]
    fn utilisation_from_deltas() {
        let a = ProcStat { total: CpuTimes { user: 100, idle: 100, ..Default::default() }, per_cpu: vec![], ..Default::default() };
        let b = ProcStat {
            total: CpuTimes { user: 140, system: 10, idle: 250, ..Default::default() },
            per_cpu: vec![],
            ..Default::default()
        };
        let mut s = CpuState::default();
        s.update_times(&a, &b);
        assert_eq!(s.total.last(), 25.0);
        assert_eq!(s.kernel.last(), 5.0);
    }

    #[test]
    fn static_loads() {
        let s = CpuStatic::load();
        assert!(s.logical >= 1);
    }
}
