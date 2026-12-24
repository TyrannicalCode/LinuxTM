//! Background collector: samples the system on a timer and publishes immutable snapshots.

pub mod cpu;
pub mod disk;
pub mod diskuse;
pub mod gpu;
pub mod history;
pub mod memory;
pub mod net;
pub mod npu;
pub mod nvml;
pub mod power;
pub mod process;

use crate::apps::{Classifier, ProcKind, X11};
use crate::hung::HungWindows;
use crate::parse::proc as pp;
use crate::settings::UpdateSpeed;
use cpu::{CpuState, CpuStatic};
use disk::{DiskState, DiskTracker};
use gpu::{GpuDevice, GpuState, NvidiaRow};
use memory::MemState;
use net::{NetState, NetTracker};
use process::{ProcessInfo, ProcessTracker};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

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
    /// Processes with a window that does not answer (X11 only).
    pub hung: Arc<HashSet<i32>>,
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
    /// The helper measures disk time, so `ProcessInfo::disk_use` is known.
    pub disk_times: bool,
    /// Watts of the processor, from the helper; None without it or when the processor does not measure them.
    pub cpu_watts: Option<f32>,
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
pub const DISKSTATS_PATH: &str = "/run/linuxtm/diskstats";
pub const POWER_PATH: &str = "/run/linuxtm/power";
const POWERCAP: &str = "/sys/class/powercap";
pub const HWINFO_PATH: &str = "/run/linuxtm/hwinfo";

/// Fill in each process's network counters, if the helper runs (it writes them every second). Also tells
/// when they were written.
pub fn add_net(path: &Path, samples: &mut [process::ProcSample]) -> (NetHelper, Option<SystemTime>) {
    // The opened file stays the same one while the helper puts a new one in its place.
    let Ok(mut f) = std::fs::File::open(path) else { return (NetHelper::Missing, None) };
    let written = f.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
    if written.elapsed().is_ok_and(|age| age > Duration::from_secs(5)) {
        return (NetHelper::Stale, None);
    }
    let mut text = String::new();
    if f.read_to_string(&mut text).is_err() {
        return (NetHelper::Missing, None);
    }
    let counts = crate::parse::net::parse_netstats(&text);
    for s in samples.iter_mut().filter(|s| !s.info.kernel_thread) {
        s.net = Some(counts.get(&s.pid).copied().unwrap_or((0, 0)));
    }
    (NetHelper::Running, Some(written))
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

/// Set by the UI, read by the collector threads.
#[derive(Default)]
pub struct CollectorFlags {
    /// The window is minimized or otherwise not visible.
    pub hidden: AtomicBool,
    /// The shown page draws nothing from the snapshot (Startup, Services, Settings).
    pub static_page: AtomicBool,
    /// Other windows cover the window, or it is on another workspace.
    pub covered: AtomicBool,
    /// The page shows whether apps respond, so their windows are asked.
    pub want_hung: AtomicBool,
    /// A GPU panel was shown: OpenGL/Vulkan versions are wanted (two process spawns, once).
    pub want_gpu_versions: AtomicBool,
    /// Set to wake the slow loop early (the window got focus); it then reads NVIDIA at once.
    slow_wake: (Mutex<bool>, std::sync::Condvar),
    /// The collector's command channel, so the slow loop can ask for a pass after an early read.
    refresh: Mutex<Option<Sender<CollectorCmd>>>,
}

impl CollectorFlags {
    /// Nothing on screen needs per-second updates: light ticks, and repaints only after full passes.
    pub fn quiet(&self) -> bool {
        self.hidden.load(Ordering::Relaxed) || self.static_page.load(Ordering::Relaxed) || self.covered.load(Ordering::Relaxed)
    }

    /// Wake the slow loop now.
    pub fn wake_slow(&self) {
        if let Ok(mut w) = self.slow_wake.0.lock() {
            *w = true;
            self.slow_wake.1.notify_all();
        }
    }

    /// Sleep up to `max`; true when woken early by `wake_slow`.
    pub fn wait_slow(&self, max: Duration) -> bool {
        let Ok(g) = self.slow_wake.0.lock() else {
            std::thread::sleep(max);
            return false;
        };
        let Ok((mut g, _)) = self.slow_wake.1.wait_timeout_while(g, max, |w| !*w) else { return false };
        std::mem::take(&mut *g)
    }
}

/// Whether a tick should wake the UI: always when not quiet, else only after a full pass (App history).
pub fn wants_repaint(quiet: bool, full_pass: bool) -> bool {
    !quiet || full_pass
}

pub enum CollectorCmd {
    Speed(UpdateSpeed),
    /// The user asked for new numbers, or changed something.
    RefreshNow,
    /// The window shows something that was not read lately. Means nothing while updates are paused.
    Shown,
}

/// Shorter readings are not worth much: the kernel counts some times in steps of 10 ms.
const MIN_GAP: Duration = Duration::from_millis(250);

/// Wait until the next reading is due after the last one; `None` when the window is gone.
/// `Some(true)` when somebody asked for it.
fn wait_for_next(rx: &Receiver<CollectorCmd>, speed: &mut UpdateSpeed, last: Instant) -> Option<bool> {
    let asked = loop {
        let cmd = match speed.interval() {
            Some(iv) => match rx.recv_timeout((last + iv).saturating_duration_since(Instant::now())) {
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => break false,
                Err(RecvTimeoutError::Disconnected) => return None,
            },
            None => rx.recv().ok()?,
        };
        match cmd {
            CollectorCmd::Speed(s) if s != *speed => {
                *speed = s;
                if s.interval().is_some() {
                    break false;
                }
            }
            CollectorCmd::RefreshNow => break true,
            CollectorCmd::Shown if speed.interval().is_some() => break true,
            _ => {}
        }
    };
    std::thread::sleep((last + MIN_GAP).saturating_duration_since(Instant::now()));
    // One reading answers everything that was asked until now, as after ending many tasks at once.
    let mut asked = asked;
    for c in rx.try_iter() {
        match c {
            CollectorCmd::Speed(s) => *speed = s,
            CollectorCmd::RefreshNow => asked = true,
            CollectorCmd::Shown => {}
        }
    }
    Some(asked)
}

#[derive(Clone, Default)]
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

/// Ask NetworkManager (through `gdbus`) whether the connection is metered.
pub fn read_metered() -> Option<bool> {
    crate::util::run_capture(
        "gdbus",
        &[
            "call", "--system", "--dest", "org.freedesktop.NetworkManager", "--object-path", "/org/freedesktop/NetworkManager", "--method",
            "org.freedesktop.DBus.Properties.Get", "org.freedesktop.NetworkManager", "Metered",
        ],
    )
    .and_then(|s| parse_nm_metered(&s))
}

/// GPU rows and per-process use from `nvidia-smi` (the fallback without NVML).
fn nvidia_smi(on: bool) -> (Vec<NvidiaRow>, Option<HashMap<i32, gpu::PmonRow>>) {
    if !on {
        return (vec![], None);
    }
    let nv = crate::util::run_capture(
        "nvidia-smi",
        &["--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,driver_version,pci.bus_id,power.draw", "--format=csv,noheader,nounits"],
    )
    .map(|s| gpu::parse_nvidia_smi(&s))
    .unwrap_or_default();
    let pmon = crate::util::run_capture("nvidia-smi", &["pmon", "-c", "1", "-s", "um"]).and_then(|s| gpu::parse_nvidia_pmon(&s));
    (nv, pmon)
}

/// Some network interface is wireless (worth asking NetworkManager for Wi-Fi details).
fn have_wireless() -> bool {
    let Ok(rd) = std::fs::read_dir("/sys/class/net") else { return false };
    rd.flatten().any(|e| e.path().join("wireless").exists() || e.path().join("phy80211").exists())
}

/// Sources that are slow to read or need a process spawn, each on its own cadence.
/// `nv_devs`: (PCI slot, PCI device dir) of the NVIDIA GPUs, to leave runtime-suspended ones asleep.
fn slow_loop(slow: Arc<Mutex<SlowData>>, want_nv: bool, flags: Arc<CollectorFlags>, nv_devs: Vec<(String, std::path::PathBuf)>) {
    let have = |c: &str| crate::util::which(c).is_some();
    let (nmcli, gdbus) = (have("nmcli"), have("gdbus"));
    let wifi = nmcli && have_wireless();
    // NVML is opened once an NVIDIA GPU is awake (opening it resumes a sleeping one); nvidia-smi is the fallback.
    let (mut nvml, mut nv_tried, mut smi) = (None, !want_nv, false);
    let awake = |bus: &str| !nv_devs.iter().any(|(slot, dir)| bus.ends_with(slot.as_str()) && gpu::runtime_suspended(dir));
    let all_asleep = || !nv_devs.is_empty() && nv_devs.iter().all(|(_, dir)| gpu::runtime_suspended(dir));
    let due = |last: Option<Instant>, secs: u64| last.is_none_or(|t| t.elapsed() >= Duration::from_secs(secs));
    let (mut t_nv, mut t_wifi, mut t_show, mut t_resolv, mut t_metered) = (None, None, None, None, None);
    let mut versions_done = false;
    // Values not due this round keep what was read before.
    let mut d = SlowData::default();
    let mut woken = false;
    loop {
        if woken {
            t_nv = None;
        }
        let quiet = flags.quiet();
        if !nv_tried && !all_asleep() {
            nv_tried = true;
            nvml = nvml::open();
            smi = nvml.is_none() && have("nvidia-smi");
        }
        if let Some(src) = nvml.as_mut() {
            if due(t_nv, 1) {
                t_nv = Some(Instant::now());
                d.nvidia = src.rows(awake);
                d.nv_pmon = if quiet { None } else { Some(src.processes(awake)) };
            }
        } else if smi && !quiet && due(t_nv, 2) {
            t_nv = Some(Instant::now());
            (d.nvidia, d.nv_pmon) = if all_asleep() { (vec![], None) } else { nvidia_smi(true) };
        }
        if quiet {
            d.nv_pmon = None;
        }
        if wifi && !quiet && due(t_wifi, 10) {
            t_wifi = Some(Instant::now());
            // What NetworkManager knows already: a scan would interrupt the connection every time.
            let args = ["-t", "-f", "active,device,ssid,signal", "dev", "wifi", "list", "--rescan", "no"];
            d.net.wifi = crate::util::run_capture("nmcli", &args).map(|s| net::parse_nmcli_wifi(&s)).unwrap_or_default();
        }
        if nmcli && !quiet && due(t_show, 30) {
            t_show = Some(Instant::now());
            d.net.domains = crate::util::run_capture("nmcli", &["-t", "-f", "GENERAL.DEVICE,IP4.DOMAIN", "dev", "show"]).map(|s| net::parse_nmcli_domains(&s)).unwrap_or_default();
        }
        if due(t_resolv, 30) {
            t_resolv = Some(Instant::now());
            d.net.resolv_domain = net::parse_resolv_domain(&read("/etc/resolv.conf"));
        }
        // Also while quiet: App history splits traffic by it.
        if gdbus && due(t_metered, 30) {
            t_metered = Some(Instant::now());
            d.metered = read_metered();
        }
        if !versions_done && flags.want_gpu_versions.load(Ordering::Relaxed) {
            versions_done = true;
            d.gl_version = if have("glxinfo") { crate::util::run_capture("glxinfo", &["-B"]).and_then(|s| gpu::parse_glxinfo_version(&s)) } else { None };
            d.vulkan_version = if have("vulkaninfo") { crate::util::run_capture("vulkaninfo", &["--summary"]).and_then(|s| gpu::parse_vulkan_version(&s)) } else { None };
        }
        if let Ok(mut g) = slow.lock() {
            *g = d.clone();
        }
        if woken {
            // NVIDIA numbers are fresh now; let the collector show them.
            if let Some(tx) = flags.refresh.lock().ok().and_then(|g| g.clone()) {
                let _ = tx.send(CollectorCmd::Shown);
            }
        }
        woken = flags.wait_slow(Duration::from_secs(1));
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
    disk_use: diskuse::DiskUseTracker,
    power: power::PowerTracker,
    hung: Option<HungWindows>,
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
    /// Classifier results per process, computed once per (pid, starttime) and program.
    names: HashMap<(i32, u64), Arc<Names>>,
    /// Newest mtime of the .desktop dirs when the classifier was loaded.
    apps_mtime: Option<std::time::SystemTime>,
    flags: Arc<CollectorFlags>,
    /// Per-process data of the last full pass, reused by light ticks.
    pd: ProcData,
}

#[derive(Default)]
struct ProcData {
    proc_seq: u64,
    processes: Arc<Vec<ProcessInfo>>,
    kinds: Arc<HashMap<i32, ProcKind>>,
    display: Arc<HashMap<i32, String>>,
    descriptions: Arc<HashMap<i32, String>>,
    icons: Arc<HashMap<i32, std::path::PathBuf>>,
    windows: Arc<HashMap<i32, Vec<String>>>,
    have_windows: bool,
    hung: Arc<HashSet<i32>>,
    net_helper: NetHelper,
    disk_times: bool,
}

struct Names {
    /// What they were looked up for; another one after exec.
    info: Arc<process::StaticInfo>,
    display: Option<String>,
    description: Option<String>,
    icon: Option<std::path::PathBuf>,
    /// Kind was System when the icon was chosen (it picks the generic icon).
    system: bool,
}

/// Fold `nvidia-smi pmon` / NVML per-process use into the processes (proprietary driver has no DRM fdinfo).
fn merge_pmon(processes: &mut [ProcessInfo], pm: &HashMap<i32, gpu::PmonRow>) {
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
    pub fn new(flags: Arc<CollectorFlags>) -> Collector {
        let gpu_devs = gpu::detect_gpus(Path::new("/sys"));
        let gpus = gpu_devs.iter().enumerate().map(|(i, d)| GpuState::new(i, d)).collect();
        let slow = Arc::new(Mutex::new(SlowData::default()));
        let nv_devs: Vec<_> =
            gpu_devs.iter().filter(|d| d.vendor == gpu::GpuVendor::Nvidia).map(|d| (d.pci_slot.to_lowercase(), d.device_dir.clone())).collect();
        let want_nv = !nv_devs.is_empty();
        {
            let (slow, flags) = (slow.clone(), flags.clone());
            std::thread::Builder::new().name("linuxtm-slow".into()).spawn(move || slow_loop(slow, want_nv, flags, nv_devs)).ok();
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
            disk_use: Default::default(),
            power: Default::default(),
            hung: None,
            nets: NetTracker::default(),
            gpu_devs,
            gpus,
            apps_mtime: crate::apps::dirs_mtime(&crate::apps::application_dirs()),
            classifier: Classifier::load(),
            x11: X11::connect(),
            users: load_users(),
            slow,
            npus: npu::detect_npus(Path::new("/sys")),
            mem_hw: None,
            tick: 0,
            interval: Duration::from_secs(1),
            names: HashMap::new(),
            flags,
            pd: ProcData::default(),
        }
    }

    /// Display name, description and icon of a process (the classifier's file lookups).
    fn names_of(&self, p: &ProcessInfo, system: bool) -> Names {
        let s = &p.sample;
        let kernel = s.info.kernel_thread;
        Names {
            info: s.info.clone(),
            display: (!kernel).then(|| self.classifier.display_name(s)).filter(|d| *d != s.info.name),
            description: if kernel { None } else { self.classifier.description(s) },
            icon: self.classifier.icon(s, if system { ProcKind::System } else { ProcKind::Background }),
            system,
        }
    }

    /// Classify processes and look up their names and icons; stores the result for this pass.
    fn classify(&mut self, processes: &[ProcessInfo], self_uid: u32) {
        let windows = self.x11.as_ref().map(|x| x.window_pids()).unwrap_or_default();
        let have_windows = !windows.is_empty();
        let mut kinds = HashMap::with_capacity(processes.len());
        let mut display = HashMap::new();
        let mut descriptions = HashMap::new();
        let mut icons = HashMap::new();
        let mut names = HashMap::with_capacity(processes.len());
        for p in processes {
            let k = self.classifier.classify(&p.sample, &windows, have_windows, self_uid);
            kinds.insert(p.pid(), k);
            let system = p.sample.info.kernel_thread || k == ProcKind::System;
            let n = match self.names.remove(&p.sample.key()) {
                Some(n) if n.system == system && Arc::ptr_eq(&n.info, &p.sample.info) => n,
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
        let pd = &mut self.pd;
        pd.proc_seq = self.seq;
        pd.kinds = Arc::new(kinds);
        pd.display = Arc::new(display);
        pd.descriptions = Arc::new(descriptions);
        pd.icons = Arc::new(icons);
        pd.windows = Arc::new(windows);
        pd.have_windows = have_windows;
    }

    /// Look whether other windows cover ours (only while it is otherwise visible); unknown means not covered.
    fn check_covered(&self) {
        let covered = !self.flags.hidden.load(Ordering::Relaxed)
            && self.x11.as_ref().and_then(|x| x.hidden_by_others(std::process::id() as i32)).unwrap_or(false);
        self.flags.covered.store(covered, Ordering::Relaxed);
    }

    /// Ask the windows whether they respond, while that is on screen.
    fn find_hung(&mut self, quiet: bool) -> HashSet<i32> {
        if quiet || !self.flags.want_hung.load(Ordering::Relaxed) {
            self.hung = None;
            return HashSet::new();
        }
        if self.hung.is_none() {
            self.hung = HungWindows::connect();
        }
        self.hung.as_mut().map(|h| h.update()).unwrap_or_default()
    }

    /// Full pass: system-wide and per-process data.
    pub fn sample_once(&mut self) -> Snapshot {
        self.sample(true)
    }

    /// System-wide data only; the per-process data of the last full pass is reused.
    pub fn sample_light(&mut self) -> Snapshot {
        self.sample(false)
    }

    fn sample(&mut self, full: bool) -> Snapshot {
        let now = Instant::now();
        let dt = self.last.map(|t| now - t).unwrap_or(Duration::from_secs(1));
        self.last = Some(now);
        self.tick += 1;
        if self.tick % 60 == 0 {
            self.users = load_users();
        }
        if self.tick % 10 == 0 {
            let m = crate::apps::dirs_mtime(&crate::apps::application_dirs());
            if m != self.apps_mtime {
                self.apps_mtime = m;
                self.classifier = Classifier::load();
                self.names.clear();
            }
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
        // Processes
        if full {
            let quiet = self.flags.quiet();
            let opts = process::SampleOpts { drm: !quiet && !(self.gpu_devs.is_empty() && self.npus.is_empty()), only_uid: None };
            let mut samples = self.procs.sample_all(Path::new("/proc"), opts);
            let (net_helper, net_at) = add_net(Path::new(NETSTATS_PATH), &mut samples);
            let mut processes = self.procs.update(samples, now, net_at, self.cpu.per_core.len().max(1));
            self.cpu.processes = processes.iter().filter(|p| !p.sample.info.kernel_thread).count() as u32;
            self.cpu.threads = processes.iter().map(|p| p.sample.threads).sum();
            if let Some(pm) = &pmon {
                merge_pmon(&mut processes, pm);
            }
            self.disk_use.update(Path::new(DISKSTATS_PATH));
            if let Some(m) = &self.disk_use.by_pid {
                for p in &mut processes {
                    p.disk_use = m.get(&p.pid()).cloned().unwrap_or_default();
                }
            }
            self.pd.disk_times = self.disk_use.by_pid.is_some();
            self.pd.net_helper = net_helper;
            self.pd.processes = Arc::new(processes);
        }
        let processes = &self.pd.processes;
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
            let slot = st.pci_slot.to_lowercase();
            let fd_shared = processes
                .iter()
                .filter(|p| single || p.gpu_pdev.as_deref().is_some_and(|d| d.ends_with(&slot)))
                .filter_map(|p| p.gpu_shared)
                .reduce(|a, b| a + b);
            st.update(dev, &nv, if single { fd_sum } else { None }, fd_shared);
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

        if full {
            let quiet = self.flags.quiet();
            // Unique here: this pass has just made it.
            let processes: &mut Vec<_> = Arc::make_mut(&mut self.pd.processes);
            self.power.update(Path::new(POWER_PATH), Path::new(POWERCAP), processes, &self.gpus, pmon.as_ref(), !quiet);
            self.pd.hung = Arc::new(self.find_hung(quiet));
        }
        let processes = self.pd.processes.clone();

        self.seq += 1;
        let self_uid = crate::sys::uid();
        if full {
            self.classify(&processes, self_uid);
        }
        let pd = &self.pd;
        Snapshot {
            seq: self.seq,
            proc_seq: pd.proc_seq,
            processes,
            kinds: pd.kinds.clone(),
            display: pd.display.clone(),
            descriptions: pd.descriptions.clone(),
            icons: pd.icons.clone(),
            windows: pd.windows.clone(),
            have_windows: pd.have_windows,
            net_helper: pd.net_helper,
            disk_times: pd.disk_times,
            cpu_watts: self.power.cpu_watts,
            hung: pd.hung.clone(),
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
            npus: self.npus.clone(),
            mem_hw: self.mem_hw.clone(),
            metered,
        }
    }

}

/// Called on the collector thread with every snapshot (the tray meter).
pub type SampleHook = Box<dyn FnMut(&Snapshot) + Send>;

#[derive(Clone)]
pub struct CollectorHandle {
    latest: Arc<Mutex<Arc<Snapshot>>>,
    ctl: Sender<CollectorCmd>,
    flags: Arc<CollectorFlags>,
    on_sample: Arc<Mutex<Option<SampleHook>>>,
}

/// While quiet, full per-process passes run only this often; light ticks fill the gaps.
const HIDDEN_FULL_EVERY: Duration = Duration::from_secs(5);

impl CollectorHandle {
    pub fn spawn(ctx: egui::Context, speed: UpdateSpeed) -> CollectorHandle {
        let latest = Arc::new(Mutex::new(Arc::new(Snapshot::default())));
        let flags = Arc::new(CollectorFlags::default());
        let (tx, rx): (Sender<CollectorCmd>, Receiver<CollectorCmd>) = channel();
        let on_sample: Arc<Mutex<Option<SampleHook>>> = Arc::default();
        if let Ok(mut r) = flags.refresh.lock() {
            *r = Some(tx.clone());
        }
        let (l2, f2, h2) = (latest.clone(), flags.clone(), on_sample.clone());
        std::thread::Builder::new()
            .name("linuxtm-collector".into())
            .spawn(move || {
                let mut c = Collector::new(f2.clone());
                let mut speed = speed;
                // Two quick samples so rates are available immediately.
                let s = c.sample_once();
                *l2.lock().unwrap() = Arc::new(s);
                std::thread::sleep(Duration::from_millis(250));
                let mut last_full = Instant::now();
                loop {
                    c.interval = speed.interval().unwrap_or(Duration::from_secs(1));
                    c.check_covered();
                    let quiet = f2.quiet();
                    let full = !quiet || last_full.elapsed() >= HIDDEN_FULL_EVERY;
                    let s = if full {
                        last_full = Instant::now();
                        c.sample_once()
                    } else {
                        c.sample_light()
                    };
                    let s = Arc::new(s);
                    *l2.lock().unwrap() = s.clone();
                    if let Some(hook) = h2.lock().ok().as_mut().and_then(|g| g.as_mut()) {
                        hook(&s);
                    }
                    if wants_repaint(quiet, full) {
                        // A zero delay makes egui paint twice per request; any non-zero delay paints once.
                        ctx.request_repaint_after(Duration::from_millis(1));
                    }
                    match wait_for_next(&rx, &mut speed, Instant::now()) {
                        // Asked for, or something was just changed: idle processes are read too.
                        Some(true) => c.procs.forget_idle(),
                        Some(false) => {}
                        None => return,
                    }
                }
            })
            .expect("spawn collector");
        CollectorHandle { latest, ctl: tx, flags, on_sample }
    }

    /// A handle with no collector thread, and the receiving end of its commands.
    #[cfg(test)]
    pub fn test_handle() -> (CollectorHandle, Receiver<CollectorCmd>) {
        let (tx, rx) = channel();
        (CollectorHandle { latest: Default::default(), ctl: tx, flags: Default::default(), on_sample: Default::default() }, rx)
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
    /// The window got focus (e.g. Alt+Tab): it is on top, so take a full reading now, GPU included,
    /// instead of waiting for the next tick or the next coverage check.
    pub fn focus_gained(&self) {
        self.flags.covered.store(false, Ordering::Relaxed);
        let _ = self.ctl.send(CollectorCmd::Shown);
        self.flags.wake_slow();
    }
    /// Tell the collector whether the window is visible and whether a static page is shown.
    /// Leaving quiet mode refreshes at once, so the process list is not up to 5 s old.
    pub fn set_view(&self, hidden: bool, static_page: bool) {
        let was = self.flags.quiet();
        self.flags.hidden.store(hidden, Ordering::Relaxed);
        self.flags.static_page.store(static_page, Ordering::Relaxed);
        if was && !self.flags.quiet() {
            let _ = self.ctl.send(CollectorCmd::Shown);
        }
    }
    /// Run `hook` after every sample, light or full, on the collector thread.
    pub fn set_on_sample(&self, hook: Option<SampleHook>) {
        if let Ok(mut g) = self.on_sample.lock() {
            *g = hook;
        }
    }
    pub fn set_want_hung(&self, on: bool) {
        self.flags.want_hung.store(on, Ordering::Relaxed);
    }
    /// Ask once for the OpenGL/Vulkan versions (read on the next slow-loop round).
    pub fn want_gpu_versions(&self) {
        self.flags.want_gpu_versions.store(true, Ordering::Relaxed);
    }
    #[cfg(test)]
    pub fn flags(&self) -> &CollectorFlags {
        &self.flags
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_tick_reuses_processes() {
        let mut c = Collector::new(Arc::default());
        let a = c.sample_once();
        let b = c.sample_light();
        assert_eq!(b.seq, a.seq + 1);
        assert_eq!(b.proc_seq, a.proc_seq);
        assert!(Arc::ptr_eq(&a.processes, &b.processes));
        assert_eq!(b.cpu.total.len(), a.cpu.total.len() + 1);
    }

    #[test]
    fn waits_for_the_next_reading() {
        let (tx, rx) = channel();
        let next = |cmds: Vec<CollectorCmd>, speed: UpdateSpeed| {
            cmds.into_iter().for_each(|c| tx.send(c).unwrap());
            let (t, mut s) = (Instant::now(), speed);
            let asked = wait_for_next(&rx, &mut s, t);
            (asked, s, t.elapsed())
        };
        use CollectorCmd::*;
        // Many requests make one reading, and not at once: over a few ms the numbers would only be noise.
        let (asked, _, took) = next(vec![RefreshNow, RefreshNow, RefreshNow], UpdateSpeed::Normal);
        assert!(asked == Some(true) && took >= MIN_GAP && took < Duration::from_millis(900), "{took:?}");
        // The same speed again (any changed setting sends it) is no reason to read early.
        let (asked, _, took) = next(vec![Speed(UpdateSpeed::High)], UpdateSpeed::High);
        assert!(asked == Some(false) && took >= Duration::from_millis(500), "{took:?}");
        // Paused: focus does not count, F5 does, and so does another speed.
        assert_eq!(next(vec![Shown, Speed(UpdateSpeed::Paused), RefreshNow], UpdateSpeed::Paused).0, Some(true));
        let (asked, speed, took) = next(vec![Speed(UpdateSpeed::Low)], UpdateSpeed::Paused);
        assert!(asked == Some(false) && speed == UpdateSpeed::Low && took < Duration::from_secs(1));
        drop(tx);
        assert_eq!(wait_for_next(&rx, &mut UpdateSpeed::Paused, Instant::now()), None);
    }

    #[test]
    fn network_counters_come_with_their_time() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("netstats");
        let mut s = ProcessTracker::default().sample_all(Path::new("/proc"), Default::default());
        assert_eq!(add_net(&path, &mut s), (NetHelper::Missing, None));
        std::fs::write(&path, format!("# linuxtm-netd 1\n{} 5 6\n", std::process::id())).unwrap();
        let (helper, at) = add_net(&path, &mut s);
        assert_eq!((helper, at), (NetHelper::Running, Some(std::fs::metadata(&path).unwrap().modified().unwrap())));
        assert_eq!(s.iter().find(|s| s.pid == std::process::id() as i32).unwrap().net, Some((5, 6)));
        std::fs::File::open(&path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(9)).unwrap();
        assert_eq!(add_net(&path, &mut s), (NetHelper::Stale, None));
    }

    #[test]
    fn view_change_requests_refresh() {
        let (h, rx) = CollectorHandle::test_handle();
        h.set_view(true, false);
        h.set_view(true, false);
        h.set_view(false, true);
        assert_eq!(rx.try_iter().count(), 0);
        h.set_view(false, false);
        h.set_view(false, false);
        let cmds: Vec<_> = rx.try_iter().collect();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(cmds[0], CollectorCmd::Shown));
        assert!(!h.flags().quiet());
    }

    #[test]
    fn focus_refreshes_and_wakes_slow_loop() {
        let (h, rx) = CollectorHandle::test_handle();
        h.flags().covered.store(true, Ordering::Relaxed);
        h.focus_gained();
        assert!(!h.flags().quiet());
        assert!(matches!(rx.try_iter().collect::<Vec<_>>()[..], [CollectorCmd::Shown]));
        let t = Instant::now();
        assert!(h.flags().wait_slow(Duration::from_secs(5)), "woken, not timed out");
        assert!(t.elapsed() < Duration::from_secs(1));
        assert!(!h.flags().wait_slow(Duration::from_millis(20)), "the wake is used up");
    }

    #[test]
    fn quiet_combines_flags() {
        let f = CollectorFlags::default();
        assert!(!f.quiet());
        for flag in [&f.hidden, &f.static_page, &f.covered] {
            flag.store(true, Ordering::Relaxed);
            assert!(f.quiet());
            flag.store(false, Ordering::Relaxed);
        }
        assert!(!f.quiet());
    }

    #[test]
    fn repaint_only_after_full_pass_when_quiet() {
        assert!(wants_repaint(false, false));
        assert!(wants_repaint(true, true));
        assert!(!wants_repaint(true, false));
    }

    #[test]
    fn on_sample_hook_runs_each_tick() {
        use std::sync::atomic::AtomicUsize;
        let h = CollectorHandle::spawn(egui::Context::default(), UpdateSpeed::Normal);
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        h.set_on_sample(Some(Box::new(move |_: &Snapshot| {
            n2.fetch_add(1, Ordering::Relaxed);
        })));
        let t = Instant::now();
        while n.load(Ordering::Relaxed) < 2 && t.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(n.load(Ordering::Relaxed) >= 2);
    }

    #[test]
    fn collector_produces_snapshots() {
        let mut c = Collector::new(Arc::default());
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
