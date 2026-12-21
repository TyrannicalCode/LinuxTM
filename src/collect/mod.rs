//! Background collector: samples the system on a timer and publishes immutable snapshots.

pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod history;
pub mod memory;
pub mod net;
pub mod npu;
pub mod nvml;
pub mod process;

use crate::apps::{Classifier, ProcKind, X11};
use crate::parse::proc as pp;
use crate::settings::UpdateSpeed;
use cpu::{CpuState, CpuStatic};
use disk::{DiskState, DiskTracker};
use gpu::{GpuDevice, GpuState, NvidiaRow};
use memory::MemState;
use net::{NetState, NetTracker};
use process::{ProcessInfo, ProcessTracker};
use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct Snapshot {
    pub seq: u64,
    /// Increases only when the per-process data below was sampled again.
    pub proc_seq: u64,
    pub processes: Arc<Vec<ProcessInfo>>,
    pub kinds: Arc<HashMap<i32, ProcKind>>,
    pub display: Arc<HashMap<i32, String>>,
    pub descriptions: Arc<HashMap<i32, String>>,
    pub icons: Arc<HashMap<i32, std::path::PathBuf>>,
    pub windows: Arc<HashMap<i32, Vec<String>>>,
    pub have_windows: bool,
    pub cpu: CpuState,
    pub cpu_static: Arc<CpuStatic>,
    pub mem: MemState,
    pub disks: Vec<DiskState>,
    pub nets: Vec<NetState>,
    pub gpus: Vec<GpuState>,
    pub users: Arc<HashMap<u32, String>>,
    pub boot_time: u64,
    pub self_uid: u32,
    pub interval: Duration,
    pub net_helper: NetHelper,
    pub npus: Vec<npu::NpuState>,
    /// Memory slots/speed from the root helper; None without it.
    pub mem_hw: Option<crate::parse::hwinfo::MemHw>,
    /// NetworkManager says the current connection is metered.
    pub metered: Option<bool>,
}

/// State of the per-process network helper (linuxtm-netd).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetHelper {
    /// No netstats file: helper not installed or not running.
    #[default]
    Missing,
    /// File exists but has not been updated for a while.
    Stale,
    Running,
}

pub const NETSTATS_PATH: &str = "/run/linuxtm/netstats";
pub const HWINFO_PATH: &str = "/run/linuxtm/hwinfo";

/// Read the helper's counters if the file is fresh (updated in the last 5 seconds).
pub fn read_netstats(path: &Path) -> (NetHelper, HashMap<i32, (u64, u64)>) {
    let Ok(meta) = std::fs::metadata(path) else { return (NetHelper::Missing, HashMap::new()) };
    let age = meta.modified().ok().and_then(|m| m.elapsed().ok()).unwrap_or(Duration::ZERO);
    if age > Duration::from_secs(5) {
        return (NetHelper::Stale, HashMap::new());
    }
    match std::fs::read_to_string(path) {
        Ok(s) => (NetHelper::Running, crate::parse::net::parse_netstats(&s)),
        Err(_) => (NetHelper::Missing, HashMap::new()),
    }
}

impl Snapshot {
    pub fn user_name(&self, uid: u32) -> String {
        self.users.get(&uid).cloned().unwrap_or_else(|| uid.to_string())
    }
    pub fn proc(&self, pid: i32) -> Option<&ProcessInfo> {
        self.processes.iter().find(|p| p.pid() == pid)
    }
    pub fn name_of(&self, pid: i32) -> String {
        self.display
            .get(&pid)
            .cloned()
            .or_else(|| self.proc(pid).map(|p| p.sample.info.name.clone()))
            .unwrap_or_else(|| pid.to_string())
    }
    pub fn kind(&self, pid: i32) -> ProcKind {
        self.kinds.get(&pid).copied().unwrap_or(ProcKind::Background)
    }
}

pub enum CollectorCmd {
    Speed(UpdateSpeed),
    RefreshNow,
}

#[derive(Default)]
struct SlowData {
    nvidia: Vec<NvidiaRow>,
    /// Per-process GPU use from `nvidia-smi pmon` (proprietary NVIDIA driver has no DRM fdinfo).
    nv_pmon: Option<HashMap<i32, gpu::PmonRow>>,
    net: net::NetExtra,
    metered: Option<bool>,
    gl_version: Option<String>,
    vulkan_version: Option<String>,
}

/// NetworkManager's global Metered property: 1 yes, 3 guess-yes, 2 no, 4 guess-no, 0 unknown.
pub fn parse_nm_metered(s: &str) -> Option<bool> {
    let n: u32 = s.split(|c: char| !c.is_ascii_digit()).rfind(|t| !t.is_empty())?.parse().ok()?;
    match n {
        1 | 3 => Some(true),
        2 | 4 => Some(false),
        _ => None,
    }
}

/// GPU rows and per-process use from `nvidia-smi` (the fallback without NVML).
fn nvidia_smi(on: bool) -> (Vec<NvidiaRow>, Option<HashMap<i32, gpu::PmonRow>>) {
    if !on {
        return (vec![], None);
    }
    let nv = crate::util::run_capture(
        "nvidia-smi",
        &["--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,driver_version,pci.bus_id", "--format=csv,noheader,nounits"],
    )
    .map(|s| gpu::parse_nvidia_smi(&s))
    .unwrap_or_default();
    let pmon = crate::util::run_capture("nvidia-smi", &["pmon", "-c", "1", "-s", "um"]).and_then(|s| gpu::parse_nvidia_pmon(&s));
    (nv, pmon)
}

fn slow_loop(slow: Arc<Mutex<SlowData>>, want_nv: bool) {
    crate::sys::raise_thread_caps();
    let have = |c: &str| crate::util::which(c).is_some();
    let (nmcli, gdbus) = (have("nmcli"), have("gdbus"));
    let gl = if have("glxinfo") { crate::util::run_capture("glxinfo", &["-B"]).and_then(|s| gpu::parse_glxinfo_version(&s)) } else { None };
    let vk = if have("vulkaninfo") { crate::util::run_capture("vulkaninfo", &["--summary"]).and_then(|s| gpu::parse_vulkan_version(&s)) } else { None };
    let mut nvml = if want_nv { nvml::open() } else { None };
    let smi = want_nv && nvml.is_none() && have("nvidia-smi");
    let mut n = 0u64;
    loop {
        let (nv, pmon) = match nvml.as_mut() {
            Some(src) => (src.rows(), Some(src.processes())),
            None => nvidia_smi(smi),
        };
        let mut extra = net::NetExtra { resolv_domain: net::parse_resolv_domain(&read("/etc/resolv.conf")), ..Default::default() };
        if nmcli {
            extra.wifi = crate::util::run_capture("nmcli", &["-t", "-f", "active,ssid,signal", "dev", "wifi"]).and_then(|s| net::parse_nmcli_wifi(&s));
            extra.domains = crate::util::run_capture("nmcli", &["-t", "-f", "GENERAL.DEVICE,IP4.DOMAIN", "dev", "show"]).map(|s| net::parse_nmcli_domains(&s)).unwrap_or_default();
        }
        let metered = if gdbus {
            crate::util::run_capture(
                "gdbus",
                &[
                    "call", "--system", "--dest", "org.freedesktop.NetworkManager", "--object-path", "/org/freedesktop/NetworkManager", "--method",
                    "org.freedesktop.DBus.Properties.Get", "org.freedesktop.NetworkManager", "Metered",
                ],
            )
            .and_then(|s| parse_nm_metered(&s))
        } else {
            None
        };
        if let Ok(mut g) = slow.lock() {
            g.nvidia = nv;
            g.nv_pmon = pmon;
            g.net = extra;
            g.metered = metered;
            g.gl_version = gl.clone();
            g.vulkan_version = vk.clone();
        }
        n += 1;
        // Without NVIDIA the remaining sources change slowly.
        std::thread::sleep(Duration::from_secs(if want_nv || n < 3 { 2 } else { 5 }));
    }
}


pub struct Collector {
    seq: u64,
    procs: ProcessTracker,
    prev_stat: Option<pp::ProcStat>,
    last: Option<Instant>,
    cpu: CpuState,
    cpu_static: Arc<CpuStatic>,
    mem: MemState,
    disks: DiskTracker,
    nets: NetTracker,
    gpu_devs: Vec<GpuDevice>,
    gpus: Vec<GpuState>,
    classifier: Classifier,
    x11: Option<X11>,
    users: Arc<HashMap<u32, String>>,
    slow: Arc<Mutex<SlowData>>,
    npus: Vec<npu::NpuState>,
    mem_hw: Option<crate::parse::hwinfo::MemHw>,
    tick: u64,
    interval: Duration,
    /// Classifier results per process, computed once per (pid, starttime).
    names: HashMap<(i32, u64), Arc<Names>>,
}

struct Names {
    display: Option<String>,
    description: Option<String>,
    icon: Option<std::path::PathBuf>,
    /// Kind was System when the icon was chosen (it picks the generic icon).
    system: bool,
}

fn read(p: &str) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

fn load_users() -> Arc<HashMap<u32, String>> {
    let mut m = crate::parse::sys::parse_passwd(&read("/etc/passwd"));
    if let Some(name) = std::env::var("USER").ok().filter(|u| !u.is_empty()) {
        m.entry(crate::sys::uid()).or_insert(name);
    }
    Arc::new(m)
}

impl Collector {
    pub fn new() -> Collector {
        let gpu_devs = gpu::detect_gpus(Path::new("/sys"));
        let gpus = gpu_devs.iter().enumerate().map(|(i, d)| GpuState::new(i, d)).collect();
        let slow = Arc::new(Mutex::new(SlowData::default()));
        let want_nv = gpu_devs.iter().any(|d| d.vendor == gpu::GpuVendor::Nvidia);
        {
            let slow = slow.clone();
            std::thread::Builder::new().name("linuxtm-slow".into()).spawn(move || slow_loop(slow, want_nv)).ok();
        }
        Collector {
            seq: 0,
            procs: ProcessTracker::default(),
            prev_stat: None,
            last: None,
            cpu: CpuState::default(),
            cpu_static: Arc::new(CpuStatic::load()),
            mem: MemState::default(),
            disks: DiskTracker::default(),
            nets: NetTracker::default(),
            gpu_devs,
            gpus,
            classifier: Classifier::load(),
            x11: X11::connect(),
            users: load_users(),
            slow,
            npus: npu::detect_npus(Path::new("/sys")),
            mem_hw: None,
            tick: 0,
            interval: Duration::from_secs(1),
            names: HashMap::new(),
        }
    }

    /// Display name, description and icon of a process (the classifier's file lookups).
    fn names_of(&self, p: &ProcessInfo, system: bool) -> Names {
        let s = &p.sample;
        let kernel = s.info.kernel_thread;
        Names {
            display: (!kernel).then(|| self.classifier.display_name(s)).filter(|d| *d != s.info.name),
            description: if kernel { None } else { self.classifier.description(s) },
            icon: self.classifier.icon(s, if system { ProcKind::System } else { ProcKind::Background }),
            system,
        }
    }

    pub fn sample_once(&mut self) -> Snapshot {
        let now = Instant::now();
        let dt = self.last.map(|t| now - t).unwrap_or(Duration::from_secs(1));
        self.last = Some(now);
        self.tick += 1;
        if self.tick % 60 == 0 {
            self.users = load_users();
            self.classifier = Classifier::load();
            self.names.clear();
        }

        // CPU
        let stat = pp::parse_proc_stat(&read("/proc/stat")).unwrap_or_default();
        let prev = self.prev_stat.clone().unwrap_or_else(|| stat.clone());
        if self.prev_stat.is_some() {
            self.cpu.update_times(&prev, &stat);
        } else {
            self.cpu.update_times(&stat, &stat);
        }
        self.prev_stat = Some(stat.clone());
        if self.tick % 2 == 1 {
            self.cpu.speed_mhz = CpuState::read_speed();
        }

        // Processes
        let ncpu = self.cpu.per_core.len().max(1);
        let mut samples = self.procs.sample_all(Path::new("/proc"), process::SampleOpts { cycles: true, drm: !self.gpu_devs.is_empty() });
        let (net_helper, netstats) = read_netstats(Path::new(NETSTATS_PATH));
        if net_helper == NetHelper::Running {
            for s in &mut samples {
                if !s.info.kernel_thread {
                    s.net = Some(netstats.get(&s.pid).copied().unwrap_or((0, 0)));
                }
            }
        }
        let mut processes = self.procs.update(samples, now, ncpu);
        self.cpu.processes = processes.iter().filter(|p| !p.sample.info.kernel_thread).count() as u32;
        self.cpu.threads = processes.iter().map(|p| p.sample.threads).sum();
        self.cpu.handles = pp::parse_file_nr(&read("/proc/sys/fs/file-nr")).unwrap_or(0);
        self.cpu.uptime = Duration::from_secs_f64(pp::parse_uptime(&read("/proc/uptime")).unwrap_or(0.0));

        // Memory, disks, network
        self.mem.update(pp::parse_meminfo(&read("/proc/meminfo")));
        self.disks.update(&read("/proc/diskstats"), dt);
        let (nv, pmon, netx, metered, gl, vk) = self
            .slow
            .lock()
            .map(|g| (g.nvidia.clone(), g.nv_pmon.clone(), g.net.clone(), g.metered, g.gl_version.clone(), g.vulkan_version.clone()))
            .unwrap_or_default();
        if let Some(pm) = &pmon {
            for p in processes.iter_mut().filter(|p| !p.sample.info.kernel_thread) {
                let r = pm.get(&p.pid()).copied().unwrap_or_default();
                p.gpu_pct = Some(p.gpu_pct.map_or(r.sm, |g| g.max(r.sm)));
                if p.gpu_engines.is_empty() {
                    let mut e = vec![("3D", r.sm), ("Video Encode", r.enc), ("Video Decode", r.dec)];
                    e.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                    p.gpu_engines = e;
                }
                if r.fb > 0 || p.gpu_dedicated.is_none() {
                    p.gpu_dedicated = Some(p.gpu_dedicated.unwrap_or(0).max(r.fb));
                }
            }
        }
        self.nets.update(&read("/proc/net/dev"), dt, &netx);
        self.cpu.update_nodes(&self.cpu_static.numa);
        for n in &mut self.npus {
            n.update(dt);
        }
        if self.tick % 30 == 1 {
            self.mem_hw = std::fs::read_to_string(HWINFO_PATH).ok().map(|s| crate::parse::hwinfo::parse(&s));
        }

        // GPU: fdinfo sum as fallback utilisation when the driver exposes nothing else
        let fd_sum: Option<f32> = {
            let v: Vec<f32> = processes.iter().filter_map(|p| p.gpu_pct).collect();
            (!v.is_empty()).then(|| v.iter().sum::<f32>().min(100.0))
        };
        let single = self.gpu_devs.len() == 1;
        for (st, dev) in self.gpus.iter_mut().zip(&self.gpu_devs) {
            st.update(dev, &nv, if single { fd_sum } else { None });
            // Device engine use = sum over the processes on this GPU.
            let mut eng: Vec<(&'static str, f32)> = Vec::new();
            for p in processes.iter().filter(|p| single || p.gpu_pdev.as_deref().is_some_and(|d| d.ends_with(&st.pci_slot.to_lowercase()))) {
                for (l, v) in &p.gpu_engines {
                    match eng.iter_mut().find(|e| e.0 == *l) {
                        Some(e) => e.1 += v,
                        None => eng.push((l, *v)),
                    }
                }
            }
            if dev.vendor == gpu::GpuVendor::Nvidia && !nv.is_empty() {
                eng.retain(|e| e.0 != "3D");
                eng.push(("3D", st.util.last()));
            }
            st.update_engines(&eng);
            st.gl_version = gl.clone();
            st.vulkan_version = vk.clone();
        }

        // Classification
        let windows = self.x11.as_ref().map(|x| x.window_pids()).unwrap_or_default();
        let have_windows = !windows.is_empty();
        let self_uid = crate::sys::uid();
        let mut kinds = HashMap::with_capacity(processes.len());
        let mut display = HashMap::new();
        let mut descriptions = HashMap::new();
        let mut icons = HashMap::new();
        let mut names = HashMap::with_capacity(processes.len());
        for p in &processes {
            let k = self.classifier.classify(&p.sample, &windows, have_windows, self_uid);
            kinds.insert(p.pid(), k);
            let system = p.sample.info.kernel_thread || k == ProcKind::System;
            let n = match self.names.remove(&p.sample.key()) {
                Some(n) if n.system == system => n,
                _ => Arc::new(self.names_of(p, system)),
            };
            if let Some(i) = &n.icon {
                icons.insert(p.pid(), i.clone());
            }
            if let Some(d) = &n.display {
                display.insert(p.pid(), d.clone());
            }
            if let Some(d) = &n.description {
                descriptions.insert(p.pid(), d.clone());
            }
            names.insert(p.sample.key(), n);
        }
        self.names = names;

        self.seq += 1;
        Snapshot {
            seq: self.seq,
            proc_seq: self.seq,
            processes: Arc::new(processes),
            kinds: Arc::new(kinds),
            display: Arc::new(display),
            descriptions: Arc::new(descriptions),
            icons: Arc::new(icons),
            windows: Arc::new(windows),
            have_windows,
            cpu: self.cpu.clone(),
            cpu_static: self.cpu_static.clone(),
            mem: self.mem.clone(),
            disks: self.disks.disks.clone(),
            nets: self.nets.nets.clone(),
            gpus: self.gpus.clone(),
            users: self.users.clone(),
            boot_time: stat.boot_time,
            self_uid,
            interval: self.interval,
            net_helper,
            npus: self.npus.clone(),
            mem_hw: self.mem_hw.clone(),
            metered,
        }
    }

}

#[derive(Clone)]
pub struct CollectorHandle {
    latest: Arc<Mutex<Arc<Snapshot>>>,
    ctl: Sender<CollectorCmd>,
}

impl CollectorHandle {
    pub fn spawn(ctx: egui::Context, speed: UpdateSpeed) -> CollectorHandle {
        let latest = Arc::new(Mutex::new(Arc::new(Snapshot::default())));
        let (tx, rx): (Sender<CollectorCmd>, Receiver<CollectorCmd>) = channel();
        let l2 = latest.clone();
        std::thread::Builder::new()
            .name("linuxtm-collector".into())
            .spawn(move || {
                crate::sys::raise_thread_caps();
                let mut c = Collector::new();
                let mut speed = speed;
                // Two quick samples so rates are available immediately.
                let s = c.sample_once();
                *l2.lock().unwrap() = Arc::new(s);
                std::thread::sleep(Duration::from_millis(250));
                loop {
                    c.interval = speed.interval().unwrap_or(Duration::from_secs(1));
                    let s = c.sample_once();
                    *l2.lock().unwrap() = Arc::new(s);
                    ctx.request_repaint();
                    let cmd = match speed.interval() {
                        Some(iv) => match rx.recv_timeout(iv) {
                            Ok(c) => Some(c),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => return,
                        },
                        None => match rx.recv() {
                            Ok(c) => Some(c),
                            Err(_) => return,
                        },
                    };
                    match cmd {
                        Some(CollectorCmd::Speed(s)) => speed = s,
                        Some(CollectorCmd::RefreshNow) | None => {}
                    }
                }
            })
            .expect("spawn collector");
        CollectorHandle { latest, ctl: tx }
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.latest.lock().map(|g| g.clone()).unwrap_or_default()
    }
    pub fn set_speed(&self, s: UpdateSpeed) {
        let _ = self.ctl.send(CollectorCmd::Speed(s));
    }
    pub fn refresh_now(&self) {
        let _ = self.ctl.send(CollectorCmd::RefreshNow);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collector_produces_snapshots() {
        let mut c = Collector::new();
        let _ = c.sample_once();
        std::thread::sleep(Duration::from_millis(100));
        let s = c.sample_once();
        assert_eq!(s.seq, 2);
        assert!(s.proc(std::process::id() as i32).is_some());
        assert_eq!(s.cpu.total.len(), 2);
        assert!(s.mem.info.total > 0);
    }
}

#[cfg(test)]
mod metered_tests {
    #[test]
    fn nm_metered_values() {
        assert_eq!(super::parse_nm_metered("(<uint32 1>,)"), Some(true));
        assert_eq!(super::parse_nm_metered("(<uint32 4>,)"), Some(false));
        assert_eq!(super::parse_nm_metered("(<uint32 0>,)"), None);
    }
}
