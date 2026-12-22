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
    /// NUMA nodes: (node id, logical CPU indexes).
    pub numa: Vec<(u32, Vec<usize>)>,
}

/// NUMA nodes from /sys/devices/system/node/node*/cpulist.
pub fn load_numa(root: &Path) -> Vec<(u32, Vec<usize>)> {
    let mut v: Vec<(u32, Vec<usize>)> = std::fs::read_dir(root)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let id: u32 = e.file_name().to_str()?.strip_prefix("node")?.parse().ok()?;
                    let list = std::fs::read_to_string(e.path().join("cpulist")).ok()?;
                    let cpus = crate::parse::proc::affinity_from_list(list.trim(), 4096).iter().enumerate().filter(|(_, b)| **b).map(|(i, _)| i).collect();
                    Some((id, cpus))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|n| n.0);
    v
}

fn read_f(p: impl AsRef<Path>) -> Option<f32> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

/// "Intel(R) Core(TM) i7-6700 CPU @ 3.40GHz" -> 3400.
fn mhz_in_model(model: &str) -> Option<f32> {
    let ghz: f32 = model.rsplit_once('@')?.1.trim().strip_suffix("GHz")?.trim().parse().ok()?;
    Some(ghz * 1000.0)
}

/// Base (not boost) speed of the CPU in `cpu_dir`, None when nothing reports it.
/// `cpuinfo_max_freq` is not a source: with most drivers it is the boost speed.
fn base_mhz(cpu_dir: &Path, model: &str, cur_mhz: Option<f32>) -> Option<f32> {
    let some = |v: Option<f32>| v.filter(|f| *f > 0.0);
    // intel_pstate (kHz), then the firmware's CPPC table (MHz; AMD and others), then the model name.
    some(read_f(cpu_dir.join("cpufreq/base_frequency")).map(|k| k / 1000.0))
        .or_else(|| some(read_f(cpu_dir.join("acpi_cppc/nominal_freq"))))
        .or_else(|| some(mhz_in_model(model)))
        // Without frequency scaling (virtual machines) the CPU always runs at its base speed.
        .or_else(|| some(cur_mhz).filter(|_| !cpu_dir.join("cpufreq").exists()))
}

impl CpuStatic {
    pub fn load() -> CpuStatic {
        let ci = ps::parse_cpuinfo(&std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default());
        let base = "/sys/devices/system/cpu/cpu0/cpufreq";
        let base_mhz = base_mhz(Path::new("/sys/devices/system/cpu/cpu0"), &ci.model_name, ci.mhz.first().copied());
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
            numa: load_numa(Path::new("/sys/devices/system/node")),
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
    /// Average utilisation per NUMA node (same order as `CpuStatic::numa`).
    pub per_node: Vec<Ring>,
    /// Average kernel time per NUMA node.
    pub per_node_kernel: Vec<Ring>,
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

    /// Push one sample per NUMA node: the average of its CPUs' latest values.
    pub fn update_nodes(&mut self, numa: &[(u32, Vec<usize>)]) {
        for (nodes, cores) in [(&mut self.per_node, &self.per_core), (&mut self.per_node_kernel, &self.per_core_kernel)] {
            nodes.resize(numa.len(), Ring::default());
            for (node, (_, cpus)) in nodes.iter_mut().zip(numa) {
                let vals: Vec<f32> = cpus.iter().filter_map(|c| cores.get(*c)).map(|r| r.last()).collect();
                node.push(if vals.is_empty() { 0.0 } else { vals.iter().sum::<f32>() / vals.len() as f32 });
            }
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
    fn base_speed_is_never_the_boost_speed() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        assert_eq!(base_mhz(d, "Virtual CPU", Some(2100.0)), Some(2100.0));
        std::fs::create_dir_all(d.join("cpufreq")).unwrap();
        std::fs::write(d.join("cpufreq/cpuinfo_max_freq"), "5400000\n").unwrap();
        assert_eq!(base_mhz(d, "AMD Ryzen 7 7700X 8-Core Processor", Some(5100.0)), None);
        assert_eq!(base_mhz(d, "Intel(R) Core(TM) i7-6700 CPU @ 3.40GHz", None), Some(3400.0));
        std::fs::create_dir_all(d.join("acpi_cppc")).unwrap();
        std::fs::write(d.join("acpi_cppc/nominal_freq"), "0\n").unwrap();
        assert_eq!(base_mhz(d, "AMD", None), None, "firmware reports nothing");
        std::fs::write(d.join("acpi_cppc/nominal_freq"), "4500\n").unwrap();
        assert_eq!(base_mhz(d, "AMD", None), Some(4500.0));
        std::fs::write(d.join("cpufreq/base_frequency"), "3400000\n").unwrap();
        assert_eq!(base_mhz(d, "Intel", None), Some(3400.0));
    }

    #[test]
    fn static_loads() {
        let s = CpuStatic::load();
        assert!(s.logical >= 1);
    }
}

#[cfg(test)]
mod numa_tests {
    use super::*;
    #[test]
    fn numa_nodes_from_sysfs() {
        let t = tempfile::tempdir().unwrap();
        for (n, l) in [("node0", "0-1\n"), ("node1", "2,3\n")] {
            std::fs::create_dir_all(t.path().join(n)).unwrap();
            std::fs::write(t.path().join(n).join("cpulist"), l).unwrap();
        }
        std::fs::create_dir_all(t.path().join("power")).unwrap();
        let v = load_numa(t.path());
        assert_eq!(v, vec![(0, vec![0, 1]), (1, vec![2, 3])]);
        let mut c = CpuState { per_core: vec![Ring::default(); 4], ..Default::default() };
        for (i, x) in [10.0, 30.0, 50.0, 70.0].iter().enumerate() {
            c.per_core[i].push(*x);
        }
        c.update_nodes(&v);
        assert_eq!(c.per_node[0].last(), 20.0);
        assert_eq!(c.per_node[1].last(), 60.0);
    }
}
