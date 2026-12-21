//! Background collector: samples the system on a timer and publishes immutable snapshots.

pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod history;
pub mod memory;
pub mod net;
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
    pub processes: Vec<ProcessInfo>,
    pub kinds: HashMap<i32, ProcKind>,
    pub display: HashMap<i32, String>,
    pub descriptions: HashMap<i32, String>,
    pub icons: HashMap<i32, std::path::PathBuf>,
    pub windows: HashMap<i32, Vec<String>>,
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
    /// Per-process GPU % from `nvidia-smi pmon` (proprietary NVIDIA driver has no DRM fdinfo).
    nv_pmon: Option<HashMap<i32, f32>>,
    ssid: Option<String>,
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
    tick: u64,
    interval: Duration,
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
        let want_nv = gpu_devs.iter().any(|d| d.vendor == gpu::GpuVendor::Nvidia) && crate::util::which("nvidia-smi").is_some();
        let want_ssid = crate::util::which("nmcli").is_some();
        if want_nv || want_ssid {
            let slow = slow.clone();
            std::thread::Builder::new()
                .name("linuxtm-slow".into())
                .spawn(move || loop {
                    crate::sys::raise_thread_caps();
                    let nv = if want_nv {
                        crate::util::run_capture(
                            "nvidia-smi",
                            &[
                                "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,driver_version,pci.bus_id",
                                "--format=csv,noheader,nounits",
                            ],
                        )
                        .map(|s| gpu::parse_nvidia_smi(&s))
                        .unwrap_or_default()
                    } else {
                        vec![]
                    };
                    let pmon = if want_nv { crate::util::run_capture("nvidia-smi", &["pmon", "-c", "1", "-s", "u"]).and_then(|s| gpu::parse_nvidia_pmon(&s)) } else { None };
                    let ssid = if want_ssid {
                        crate::util::run_capture("nmcli", &["-t", "-f", "active,ssid", "dev", "wifi"]).and_then(|s| {
                            s.lines().find_map(|l| l.strip_prefix("yes:").or_else(|| l.strip_prefix("ja:")).map(str::to_string))
                        })
                    } else {
                        None
                    };
                    if let Ok(mut g) = slow.lock() {
                        g.nvidia = nv;
                        g.nv_pmon = pmon;
                        g.ssid = ssid;
                    }
                    std::thread::sleep(Duration::from_secs(2));
                })
                .ok();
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
            tick: 0,
            interval: Duration::from_secs(1),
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
        let mut samples = self.procs.sample_all(Path::new("/proc"));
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
        let (nv, pmon, ssid) = self.slow.lock().map(|g| (g.nvidia.clone(), g.nv_pmon.clone(), g.ssid.clone())).unwrap_or_default();
        if let Some(pm) = &pmon {
            for p in processes.iter_mut().filter(|p| !p.sample.info.kernel_thread) {
                let v = pm.get(&p.pid()).copied().unwrap_or(0.0);
                p.gpu_pct = Some(p.gpu_pct.map_or(v, |g| g.max(v)));
            }
        }
        self.nets.update(&read("/proc/net/dev"), dt, ssid.as_deref());

        // GPU: fdinfo sum as fallback utilisation when the driver exposes nothing else
        let fd_sum: Option<f32> = {
            let v: Vec<f32> = processes.iter().filter_map(|p| p.gpu_pct).collect();
            (!v.is_empty()).then(|| v.iter().sum::<f32>().min(100.0))
        };
        let single = self.gpu_devs.len() == 1;
        for (st, dev) in self.gpus.iter_mut().zip(&self.gpu_devs) {
            st.update(dev, &nv, if single { fd_sum } else { None });
        }

        // Classification
        let windows = self.x11.as_ref().map(|x| x.window_pids()).unwrap_or_default();
        let have_windows = !windows.is_empty();
        let self_uid = crate::sys::uid();
        let mut kinds = HashMap::with_capacity(processes.len());
        let mut display = HashMap::new();
        let mut descriptions = HashMap::new();
        let mut icons = HashMap::new();
        for p in &processes {
            let k = self.classifier.classify(&p.sample, &windows, have_windows, self_uid);
            kinds.insert(p.pid(), k);
            if let Some(i) = self.classifier.icon(&p.sample, if p.sample.info.kernel_thread { ProcKind::System } else { k }) {
                icons.insert(p.pid(), i);
            }
            if !p.sample.info.kernel_thread {
                let dn = self.classifier.display_name(&p.sample);
                if dn != p.sample.info.name {
                    display.insert(p.pid(), dn);
                }
                if let Some(d) = self.classifier.description(&p.sample) {
                    descriptions.insert(p.pid(), d);
                }
            }
        }

        self.seq += 1;
        Snapshot {
            seq: self.seq,
            processes,
            kinds,
            display,
            descriptions,
            icons,
            windows,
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
