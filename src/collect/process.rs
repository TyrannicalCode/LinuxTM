//! Per-process sampling from /proc and rate computation between samples.

use crate::parse::proc::{self as pp, PidIo, PidStatus};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Information that does not change during a process's life; cached per (pid, starttime).
#[derive(Clone, Debug, Default)]
pub struct StaticInfo {
    pub name: String,
    pub cmdline: Vec<String>,
    pub exe: Option<PathBuf>,
    pub cgroup_unit: Option<String>,
    pub cgroup_path: Option<String>,
    pub kernel_thread: bool,
    pub arch: &'static str,
    /// 32 or 64 (ELF class of the executable).
    pub bits: Option<u8>,
}

/// GPU use of one process, summed over its DRM clients.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuSample {
    pub pdev: Option<String>,
    pub engines: Vec<(String, u64)>,
    pub dedicated: u64,
    pub shared: u64,
}

#[derive(Clone, Debug)]
pub struct ProcSample {
    pub pid: i32,
    pub ppid: i32,
    pub starttime: u64,
    pub info: Arc<StaticInfo>,
    pub state: char,
    pub uid: u32,
    pub euid: u32,
    pub cpu_ticks: u64,
    pub nice: i32,
    pub policy: u32,
    pub threads: u32,
    pub session: i32,
    pub fds: Option<u32>,
    pub mem: PidStatus,
    pub io: Option<PidIo>,
    pub gpu: Option<GpuSample>,
    /// Run time from /proc/<pid>/schedstat (ns).
    pub run_ns: Option<u64>,
    pub page_faults: u64,
    /// Total (sent, received) socket bytes from linuxtm-netd; None when the helper is not running.
    pub net: Option<(u64, u64)>,
}

impl ProcSample {
    pub fn key(&self) -> (i32, u64) {
        (self.pid, self.starttime)
    }
    #[cfg(test)]
    pub fn name(&self) -> &str {
        &self.info.name
    }
}

#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub sample: ProcSample,
    pub cpu_pct: f32,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    pub gpu_pct: Option<f32>,
    /// Per-engine GPU % (engine label, %), busiest first.
    pub gpu_engines: Vec<(&'static str, f32)>,
    pub gpu_pdev: Option<String>,
    pub gpu_dedicated: Option<u64>,
    pub gpu_shared: Option<u64>,
    /// Share of all CPU time from schedstat run time (ns precision).
    pub cycle_pct: Option<f32>,
    /// Change of working set (bytes) and page faults since the previous sample.
    pub ws_delta: i64,
    pub pf_delta: u64,
    /// Sent / received bytes per second; None when per-process network is unavailable.
    pub net_tx_bps: Option<f64>,
    pub net_rx_bps: Option<f64>,
    pub cpu_time: Duration,
    pub private_bytes: u64,
    pub efficiency: bool,
}

impl ProcessInfo {
    pub fn pid(&self) -> i32 {
        self.sample.pid
    }
    pub fn disk_bps(&self) -> f64 {
        self.disk_read_bps + self.disk_write_bps
    }
    pub fn net_bps(&self) -> Option<f64> {
        Some(self.net_tx_bps? + self.net_rx_bps?)
    }
}

pub fn list_pids(root: &Path) -> Vec<i32> {
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    rd.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok()).collect()
}

fn read(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok()
}

fn elf_arch(exe: &Path) -> (&'static str, Option<u8>) {
    use std::io::Read;
    let mut b = [0u8; 20];
    let ok = std::fs::File::open(exe).and_then(|mut f| f.read_exact(&mut b)).is_ok();
    if !ok || &b[..4] != b"\x7fELF" {
        return ("", None);
    }
    let bits = match b[4] {
        1 => Some(32),
        2 => Some(64),
        _ => None,
    };
    let arch = match u16::from_le_bytes([b[18], b[19]]) {
        0x3e => "x64",
        0x03 => "x86",
        0xb7 => "ARM64",
        0x28 => "ARM",
        0xf3 => "RISC-V",
        _ => "other",
    };
    (arch, bits)
}

fn load_static(dir: &Path, comm: &str, ppid: i32, pid: i32) -> StaticInfo {
    let cmdline: Vec<String> = std::fs::read(dir.join("cmdline"))
        .map(|b| {
            b.split(|c| *c == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect()
        })
        .unwrap_or_default();
    let exe = std::fs::read_link(dir.join("exe")).ok().map(|p| {
        // strip " (deleted)" suffix
        let s = p.to_string_lossy();
        PathBuf::from(s.trim_end_matches(" (deleted)"))
    });
    let kernel_thread = pid == 2 || ppid == 2 || (cmdline.is_empty() && exe.is_none() && ppid == 0 && pid != 1);
    // Prefer the untruncated basename of argv[0] (or exe) when it extends comm.
    let mut name = comm.to_string();
    let cand = cmdline
        .first()
        .map(|a| a.rsplit('/').next().unwrap_or(a).split(' ').next().unwrap_or("").to_string())
        .filter(|a| !a.is_empty());
    if let Some(c) = cand {
        if c.starts_with(comm) || (comm.len() >= 15 && c.starts_with(&comm[..15.min(comm.len())])) {
            name = c;
        }
    }
    if name == comm && comm.len() == 15 {
        if let Some(e) = exe.as_ref().and_then(|e| e.file_name()).map(|s| s.to_string_lossy().into_owned()) {
            if e.starts_with(comm) {
                name = e;
            }
        }
    }
    let cg = read(&dir.join("cgroup")).unwrap_or_default();
    let (arch, bits) = exe.as_deref().map(elf_arch).unwrap_or(("", None));
    StaticInfo {
        name,
        cmdline,
        exe,
        cgroup_unit: pp::parse_cgroup_unit(&cg),
        cgroup_path: pp::parse_cgroup_path(&cg),
        kernel_thread,
        arch,
        bits,
    }
}

/// Count fds and collect DRM engine time and GPU memory from fdinfo (deduplicated by drm-client-id).
fn fds_and_gpu(dir: &Path) -> (Option<u32>, Option<GpuSample>) {
    let Ok(rd) = std::fs::read_dir(dir.join("fd")) else { return (None, None) };
    let mut count = 0u32;
    let mut gpu: Option<GpuSample> = None;
    let mut clients: Vec<String> = Vec::new();
    for e in rd.flatten() {
        count += 1;
        let Ok(target) = std::fs::read_link(e.path()) else { continue };
        if !target.as_os_str().as_encoded_bytes().starts_with(b"/dev/dri/") {
            continue;
        }
        let Some(info) = read(&dir.join("fdinfo").join(e.file_name())).and_then(|s| pp::parse_drm_fdinfo(&s)) else { continue };
        if let Some(c) = &info.client_id {
            if clients.contains(c) {
                continue;
            }
            clients.push(c.clone());
        }
        let g = gpu.get_or_insert_with(GpuSample::default);
        if g.pdev.is_none() {
            g.pdev = info.pdev.clone();
        }
        for (name, ns) in info.engines {
            match g.engines.iter_mut().find(|(n, _)| *n == name) {
                Some(x) => x.1 += ns,
                None => g.engines.push((name, ns)),
            }
        }
        g.dedicated += info.dedicated;
        g.shared += info.shared;
    }
    (Some(count), gpu)
}

/// Read one process. `cache` supplies static info if this (pid, starttime) was seen before.
pub fn sample_pid(root: &Path, pid: i32, cache: Option<&HashMap<(i32, u64), Arc<StaticInfo>>>) -> Option<ProcSample> {
    let dir = root.join(pid.to_string());
    let st = pp::parse_pid_stat(&read(&dir.join("stat"))?)?;
    let status = pp::parse_pid_status(&read(&dir.join("status")).unwrap_or_default());
    let info = cache
        .and_then(|c| c.get(&(pid, st.starttime)).cloned())
        .unwrap_or_else(|| Arc::new(load_static(&dir, &st.comm, st.ppid, pid)));
    let io = if info.kernel_thread { None } else { read(&dir.join("io")).and_then(|s| pp::parse_pid_io(&s)) };
    let (fds, gpu) = if info.kernel_thread { (None, None) } else { fds_and_gpu(&dir) };
    let run_ns = if info.kernel_thread { None } else { read(&dir.join("schedstat")).and_then(|s| pp::parse_schedstat(&s)) };
    Some(ProcSample {
        pid,
        ppid: st.ppid,
        starttime: st.starttime,
        state: st.state,
        uid: status.uid,
        euid: status.euid,
        cpu_ticks: st.utime + st.stime,
        nice: st.nice,
        policy: st.policy,
        threads: st.num_threads.max(status.threads),
        session: st.session,
        fds,
        io,
        gpu,
        run_ns,
        page_faults: st.minflt + st.majflt,
        net: None,
        mem: status,
        info,
    })
}

/// CPU % of total machine capacity.
pub fn cpu_pct(prev_ticks: u64, cur_ticks: u64, dt: Duration, clk_tck: u64, ncpu: usize) -> f32 {
    let secs = dt.as_secs_f64();
    if cur_ticks < prev_ticks || secs <= 0.0 {
        return 0.0;
    }
    let pct = (cur_ticks - prev_ticks) as f64 / (secs * clk_tck as f64 * ncpu.max(1) as f64) * 100.0;
    pct.clamp(0.0, 100.0) as f32
}

#[derive(Default)]
struct Extra {
    engines: Vec<(&'static str, f32)>,
    cycle: Option<f32>,
    ws_delta: i64,
    pf_delta: u64,
}

/// Per-engine-label GPU % between two samples, busiest first. Engines with the same label
/// (e.g. two video decoders) are summed and capped at 100.
pub fn engine_rates(prev: &[(String, u64)], cur: &[(String, u64)], secs: f64) -> Vec<(&'static str, f32)> {
    let mut out: Vec<(&'static str, f32)> = Vec::new();
    for (name, ns) in cur {
        let before = prev.iter().find(|(n, _)| n == name).map(|x| x.1).unwrap_or(*ns);
        let pct = (ns.saturating_sub(before) as f64 / (secs * 1e9) * 100.0) as f32;
        let label = super::gpu::engine_label(name);
        match out.iter_mut().find(|(l, _)| *l == label) {
            Some(x) => x.1 = (x.1 + pct).min(100.0),
            None => out.push((label, pct.min(100.0))),
        }
    }
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    out
}

#[derive(Default)]
pub struct ProcessTracker {
    prev: HashMap<(i32, u64), (ProcSample, Instant)>,
    pub cache: HashMap<(i32, u64), Arc<StaticInfo>>,
}

impl ProcessTracker {
    pub fn sample_all(&mut self, root: &Path) -> Vec<ProcSample> {
        list_pids(root)
            .into_iter()
            .filter_map(|pid| sample_pid(root, pid, Some(&self.cache)))
            .collect()
    }

    pub fn update(&mut self, samples: Vec<ProcSample>, now: Instant, ncpu: usize) -> Vec<ProcessInfo> {
        let clk = crate::sys::clk_tck();
        let mut out = Vec::with_capacity(samples.len());
        let mut next = HashMap::with_capacity(samples.len());
        let mut cache = HashMap::with_capacity(samples.len());
        for s in samples {
            let key = s.key();
            let mut extra = Extra::default();
            let (cpu, rd, wr, ntx, nrx) = match self.prev.get(&key) {
                Some((p, t)) => {
                    let dt = now.saturating_duration_since(*t);
                    let secs = dt.as_secs_f64().max(1e-3);
                    let (rd, wr) = match (&p.io, &s.io) {
                        (Some(a), Some(b)) => (
                            b.read_bytes.saturating_sub(a.read_bytes) as f64 / secs,
                            b.write_bytes.saturating_sub(a.write_bytes) as f64 / secs,
                        ),
                        _ => (0.0, 0.0),
                    };
                    if let (Some(a), Some(b)) = (&p.gpu, &s.gpu) {
                        extra.engines = engine_rates(&a.engines, &b.engines, secs);
                    }
                    if let (Some(a), Some(b)) = (p.run_ns, s.run_ns) {
                        extra.cycle = Some((b.saturating_sub(a) as f64 / (secs * 1e9 * ncpu.max(1) as f64) * 100.0).clamp(0.0, 100.0) as f32);
                    }
                    extra.ws_delta = s.mem.vm_rss as i64 - p.mem.vm_rss as i64;
                    extra.pf_delta = s.page_faults.saturating_sub(p.page_faults);
                    // A counter that went backwards (helper restarted) counts as no traffic.
                    let (ntx, nrx) = match (p.net, s.net) {
                        (Some(a), Some(b)) => (Some(b.0.saturating_sub(a.0) as f64 / secs), Some(b.1.saturating_sub(a.1) as f64 / secs)),
                        (_, Some(_)) => (Some(0.0), Some(0.0)),
                        _ => (None, None),
                    };
                    (cpu_pct(p.cpu_ticks, s.cpu_ticks, dt, clk, ncpu), rd, wr, ntx, nrx)
                }
                None => {
                    let z = s.net.map(|_| 0.0);
                    extra.cycle = s.run_ns.map(|_| 0.0);
                    (0.0, 0.0, 0.0, z, z)
                }
            };
            let gpu = s.gpu.as_ref().map(|_| extra.engines.first().map(|e| e.1).unwrap_or(0.0));
            cache.insert(key, s.info.clone());
            next.insert(key, (s.clone(), now));
            let efficiency = s.nice == 19 && s.policy == crate::sys::SCHED_IDLE;
            out.push(ProcessInfo {
                cpu_time: Duration::from_secs_f64(s.cpu_ticks as f64 / clk as f64),
                private_bytes: s.mem.rss_anon + s.mem.vm_swap,
                cpu_pct: cpu,
                disk_read_bps: rd,
                disk_write_bps: wr,
                gpu_pct: gpu,
                gpu_pdev: s.gpu.as_ref().and_then(|g| g.pdev.clone()),
                gpu_dedicated: s.gpu.as_ref().map(|g| g.dedicated),
                gpu_shared: s.gpu.as_ref().map(|g| g.shared),
                gpu_engines: extra.engines,
                cycle_pct: extra.cycle,
                ws_delta: extra.ws_delta,
                pf_delta: extra.pf_delta,
                net_tx_bps: ntx,
                net_rx_bps: nrx,
                efficiency,
                sample: s,
            });
        }
        self.prev = next;
        self.cache = cache;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(pid: i32, start: u64, ticks: u64) -> ProcSample {
        ProcSample {
            pid,
            ppid: 1,
            starttime: start,
            info: Arc::new(StaticInfo { name: "x".into(), ..Default::default() }),
            state: 'S',
            uid: 0,
            euid: 0,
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
            net: None,
        }
    }

    #[test]
    fn net_rate_keyed_by_process_and_safe_on_reset() {
        let mut t = ProcessTracker::default();
        let t0 = Instant::now();
        let with = |pid, start, tx, rx| ProcSample { net: Some((tx, rx)), ..fake(pid, start, 0) };
        let out = t.update(vec![with(7, 1, 1000, 5000)], t0, 1);
        assert_eq!(out[0].net_bps(), Some(0.0), "first sample is a baseline, not a spike");
        let out = t.update(vec![with(7, 1, 3000, 9000)], t0 + Duration::from_secs(2), 1);
        assert_eq!(out[0].net_tx_bps, Some(1000.0));
        assert_eq!(out[0].net_rx_bps, Some(2000.0));
        // helper restarted: counters dropped
        let out = t.update(vec![with(7, 1, 10, 10)], t0 + Duration::from_secs(3), 1);
        assert_eq!(out[0].net_bps(), Some(0.0));
        // pid reused by another process: baseline again
        let out = t.update(vec![with(7, 2, 999_999, 999_999)], t0 + Duration::from_secs(4), 1);
        assert_eq!(out[0].net_bps(), Some(0.0));
        // helper not running
        let out = t.update(vec![fake(7, 2, 0)], t0 + Duration::from_secs(5), 1);
        assert_eq!(out[0].net_bps(), None);
    }

    #[test]
    fn cpu_pct_math() {
        assert_eq!(cpu_pct(100, 200, Duration::from_secs(1), 100, 4), 25.0);
        assert_eq!(cpu_pct(200, 100, Duration::from_secs(1), 100, 4), 0.0);
    }

    #[test]
    fn cpu_pct_resets_on_pid_reuse() {
        let mut t = ProcessTracker::default();
        let t0 = Instant::now();
        t.update(vec![fake(42, 1, 1000)], t0, 1);
        let out = t.update(vec![fake(42, 9, 5)], t0 + Duration::from_secs(1), 1);
        assert_eq!(out[0].cpu_pct, 0.0);
        // same process twice → real rate
        let out = t.update(vec![fake(42, 9, 5 + crate::sys::clk_tck() / 2)], t0 + Duration::from_secs(2), 1);
        assert!((out[0].cpu_pct - 50.0).abs() < 0.5, "{}", out[0].cpu_pct);
    }

    #[test]
    fn sample_pid_missing_returns_none() {
        assert!(sample_pid(Path::new("/proc"), i32::MAX, None).is_none());
    }

    #[test]
    fn sample_self() {
        let me = std::process::id() as i32;
        let s = sample_pid(Path::new("/proc"), me, None).unwrap();
        assert!(!s.name().is_empty());
        assert!(s.io.is_some());
        assert!(s.fds.unwrap() > 0);
        assert!(list_pids(Path::new("/proc")).contains(&me));
    }

    #[test]
    fn efficiency_flag() {
        let mut t = ProcessTracker::default();
        let mut s = fake(7, 1, 0);
        s.nice = 19;
        s.policy = crate::sys::SCHED_IDLE;
        let out = t.update(vec![s, fake(8, 1, 0)], Instant::now(), 1);
        assert!(out[0].efficiency);
        assert!(!out[1].efficiency);
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    #[test]
    fn engine_rates_by_label() {
        let a = vec![("gfx".to_string(), 0), ("dec".to_string(), 0), ("dec_1".to_string(), 0)];
        let b = vec![("gfx".to_string(), 500_000_000), ("dec".to_string(), 100_000_000), ("dec_1".to_string(), 100_000_000)];
        let r = engine_rates(&a, &b, 1.0);
        assert_eq!(r[0], ("3D", 50.0));
        assert_eq!(r[1], ("Video Decode", 20.0));
    }
}
