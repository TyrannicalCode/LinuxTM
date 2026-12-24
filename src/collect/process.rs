//! Per-process sampling from /proc and rate computation between samples.

use crate::parse::proc::{self as pp, PidIo, PidStatus};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Information that changes only when a process starts another program (exec), which gives it another `comm`;
/// cached per (pid, starttime).
#[derive(Clone, Debug, Default)]
pub struct StaticInfo {
    pub name: String,
    /// The kernel's name for it, at most 15 bytes, that this was read under.
    pub comm: String,
    pub cmdline: Vec<String>,
    pub exe: Option<PathBuf>,
    pub cgroup_unit: Option<String>,
    pub cgroup_path: Option<String>,
    pub kernel_thread: bool,
    /// logind session the process belongs to; None for system services.
    pub login_session: Option<String>,
    pub arch: &'static str,
    /// 32 or 64 (ELF class of the executable).
    pub bits: Option<u8>,
    /// "Flatpak", "Snap" or "Container" when it was started as one.
    pub isolation: Option<&'static str>,
}

/// GPU use of one process, summed over its DRM clients.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuSample {
    pub pdev: Option<String>,
    pub engines: Vec<(String, u64)>,
    pub dedicated: u64,
    /// None when the driver does not report system memory use.
    pub shared: Option<u64>,
}

/// NPU use of one process, summed over its clients. None fields: the driver does not report them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NpuSample {
    pub pdev: Option<String>,
    pub busy_ns: Option<u64>,
    pub dedicated: Option<u64>,
    pub shared: Option<u64>,
}

/// What a process holds open on the GPUs and NPUs.
#[derive(Default)]
struct DrmUse {
    gpu: Option<GpuSample>,
    npu: Option<NpuSample>,
    /// Clients already counted: (is an NPU's, drm-client-id).
    clients: Vec<(bool, String)>,
}

/// An fd whose fdinfo describes a DRM client.
struct DrmFd {
    fd: String,
    npu: bool,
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
    pub fds: Option<u32>,
    pub mem: PidStatus,
    pub io: Option<PidIo>,
    pub gpu: Option<GpuSample>,
    pub npu: Option<NpuSample>,
    /// How it is shut off from the rest of the system: "Flatpak", "Snap", "Container" or "Sandbox".
    pub isolation: Option<&'static str>,
    /// CPU time of all threads in ns, from the process's CPU clock.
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
    /// Percent of the time each disk worked for this process (`Snapshot::disk_times`).
    pub disk_use: super::diskuse::DiskUse,
    pub gpu_pct: Option<f32>,
    /// Per-engine GPU % (engine label, %), busiest first.
    pub gpu_engines: Vec<(&'static str, f32)>,
    pub gpu_pdev: Option<String>,
    pub gpu_dedicated: Option<u64>,
    pub gpu_shared: Option<u64>,
    /// None when it does not use an NPU, or the driver gives no time per process.
    pub npu_pct: Option<f32>,
    /// Share of the cycles of all processors, from the scheduler's cycle counter times.
    pub cycle_pct: Option<f32>,
    /// Watts it uses; None when the CPU's power is not known.
    pub power: Option<super::power::Power>,
    /// Average of `power` over about 2 minutes.
    pub power_avg: Option<f32>,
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
    pub fn disk_pct(&self) -> f32 {
        super::diskuse::busiest(std::iter::once(&self.disk_use))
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
    crate::util::read_lossy(p)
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

/// The sign-in session of a process. Apps started by the user's systemd manager are in no session
/// of their own, so they count for the user's graphical session (`users_dir`/UID, as sd_uid_get_display does).
fn login_session(cgroup_path: &str, users_dir: &Path) -> Option<String> {
    if let Some(s) = pp::session_of_cgroup(cgroup_path) {
        return Some(s.to_string());
    }
    let uid = pp::user_manager_of_cgroup(cgroup_path)?;
    let user = read(&users_dir.join(uid.to_string()))?;
    user.lines().find_map(|l| l.strip_prefix("DISPLAY=")).filter(|s| !s.is_empty()).map(str::to_string)
}

/// The package or container a process was started in. A snap counts only while AppArmor confines it;
/// when the label can't be read it is taken as confined, as most snaps are.
fn package_isolation(cgroup_path: &str, dir: &Path) -> Option<&'static str> {
    pp::isolation_of_cgroup(cgroup_path).filter(|i| *i != "Snap" || read(&dir.join("attr/current")).is_none_or(|l| pp::apparmor_enforced(&l)))
}

/// Whether a process shut itself in: it can't see other processes (own PID namespace), or it has its own
/// user namespace and a system call filter, as Firefox's content processes do.
fn sandboxed(status: &PidStatus, dir: &mut PathBuf, pid: i32) -> bool {
    static OUR_USER_NS: OnceLock<Option<PathBuf>> = OnceLock::new();
    if status.own_pid_ns {
        return true;
    }
    if !status.seccomp_filter {
        return false;
    }
    dir.push("ns/user");
    let theirs = std::fs::read_link(&*dir).or_else(|_| crate::privsep::user_ns(pid)).ok();
    dir.pop();
    let ours = OUR_USER_NS.get_or_init(|| std::fs::read_link("/proc/self/ns/user").ok());
    theirs.is_some() && ours.is_some() && theirs != *ours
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
    let exe = std::fs::read_link(dir.join("exe")).or_else(|_| crate::privsep::exe(pid)).ok().map(|p| {
        // strip " (deleted)" suffix
        let s = p.to_string_lossy();
        PathBuf::from(s.trim_end_matches(" (deleted)"))
    });
    let kernel_thread = pid == 2 || ppid == 2 || (cmdline.is_empty() && exe.is_none() && ppid == 0 && pid != 1);
    // Prefer the untruncated basename of argv[0] (or exe) when it extends comm. The kernel cuts comm after
    // 15 bytes, if need be in the middle of a character, which then reads as U+FFFD.
    let cut = comm.len() >= 15;
    let stem = comm.trim_end_matches('\u{FFFD}');
    let mut name = comm.to_string();
    let cand = cmdline
        .first()
        .map(|a| a.rsplit('/').next().unwrap_or(a).split(' ').next().unwrap_or("").to_string())
        .filter(|a| !a.is_empty());
    if let Some(c) = cand {
        if c.starts_with(stem) {
            name = c;
        }
    }
    if name == comm && cut {
        if let Some(e) = exe.as_ref().and_then(|e| e.file_name()).map(|s| s.to_string_lossy().into_owned()) {
            if e.starts_with(stem) {
                name = e;
            }
        }
    }
    let cg = read(&dir.join("cgroup")).unwrap_or_default();
    let (arch, bits) = exe.as_deref().map(elf_arch).unwrap_or(("", None));
    let cgroup_path = pp::parse_cgroup_path(&cg);
    StaticInfo {
        name,
        comm: comm.to_string(),
        cmdline,
        exe,
        cgroup_unit: pp::parse_cgroup_unit(&cg),
        login_session: cgroup_path.as_deref().and_then(|p| login_session(p, Path::new("/run/systemd/users"))),
        isolation: cgroup_path.as_deref().and_then(|p| package_isolation(p, dir)),
        cgroup_path,
        kernel_thread,
        arch,
        bits,
    }
}

/// What `sample_all` reads besides the basics.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SampleOpts {
    /// Read per-process GPU and NPU use from DRM fdinfo.
    pub drm: bool,
    /// Only this user's processes.
    pub only_uid: Option<u32>,
}

fn count_entries(dir: &Path) -> Option<u32> {
    Some(std::fs::read_dir(dir).ok()?.count() as u32)
}

/// Number of open fds. Since Linux 6.2 `st_size` of /proc/PID/fd is the count; older kernels report 0,
/// so there the directory is listed.
pub fn fd_count(pid_dir: &Path) -> Option<u32> {
    static SIZE_IS_COUNT: OnceLock<bool> = OnceLock::new();
    let fd = pid_dir.join("fd");
    if *SIZE_IS_COUNT.get_or_init(|| std::fs::metadata("/proc/self/fd").is_ok_and(|m| m.len() > 0)) {
        std::fs::metadata(&fd).ok().map(|m| m.len() as u32)
    } else {
        count_entries(&fd)
    }
}

/// Whether to list all fds of a process looking for DRM clients: on first sight, then every 15 ticks
/// (spread over ticks by pid).
pub fn needs_full_drm_scan(first_sight: bool, pid: i32, tick: u64) -> bool {
    first_sight || (pid as u64).wrapping_add(tick) % 15 == 0
}

/// Whether a process is read again even though it has not run since the last pass: every 10 ticks, for what
/// others can change about it (priority, memory the kernel reclaimed), and when its fds are due to be listed.
fn reread_due(pid: i32, tick: u64, drm: bool) -> bool {
    (pid as u64).wrapping_add(tick) % 10 == 0 || (drm && needs_full_drm_scan(false, pid, tick))
}

/// Read a file into `buf` (cleared first, its memory is used again). A process may have any bytes in its name,
/// so what is not UTF-8 is replaced: such a process must not go missing from the list.
fn read_into(path: &Path, buf: &mut String) -> bool {
    use std::io::Read;
    let mut bytes = std::mem::take(buf).into_bytes();
    bytes.clear();
    let ok = std::fs::File::open(path).and_then(|mut f| f.read_to_end(&mut bytes)).is_ok();
    *buf = crate::util::lossy(bytes);
    ok
}

/// Fold one fd's fdinfo into `sum`, skipping DRM clients already counted. Returns whether it parsed as DRM.
/// `dir` is the process dir; it is restored before returning.
fn add_drm_fd(dir: &mut PathBuf, buf: &mut String, fd: &DrmFd, sum: &mut DrmUse) -> bool {
    dir.push("fdinfo");
    dir.push(&fd.fd);
    let ok = read_into(dir, buf);
    dir.pop();
    dir.pop();
    ok && if fd.npu { sum.add_npu(buf) } else { sum.add_gpu(buf) }
}

impl DrmUse {
    /// Remember a client. False when it was counted already (a duplicated fd).
    fn new_client(&mut self, npu: bool, id: &Option<String>) -> bool {
        let Some(id) = id else { return true };
        if self.clients.iter().any(|(n, c)| *n == npu && c == id) {
            return false;
        }
        self.clients.push((npu, id.clone()));
        true
    }

    fn add_gpu(&mut self, fdinfo: &str) -> bool {
        let Some(info) = pp::parse_drm_fdinfo(fdinfo) else { return false };
        if !self.new_client(false, &info.client_id) {
            return true;
        }
        let g = self.gpu.get_or_insert_with(GpuSample::default);
        if g.pdev.is_none() {
            g.pdev = info.pdev;
        }
        for (name, ns) in info.engines {
            match g.engines.iter_mut().find(|(n, _)| *n == name) {
                Some(x) => x.1 += ns,
                None => g.engines.push((name, ns)),
            }
        }
        g.dedicated += info.dedicated;
        g.shared = add_opt(g.shared, info.shared);
        true
    }

    fn add_npu(&mut self, fdinfo: &str) -> bool {
        let Some(info) = pp::parse_npu_fdinfo(fdinfo) else { return false };
        if !self.new_client(true, &info.client_id) {
            return true;
        }
        let n = self.npu.get_or_insert_with(NpuSample::default);
        if n.pdev.is_none() {
            n.pdev = info.pdev;
        }
        n.busy_ns = add_opt(n.busy_ns, info.busy_ns);
        n.dedicated = add_opt(n.dedicated, info.dedicated);
        n.shared = add_opt(n.shared, info.shared);
        true
    }
}

fn add_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    b.map(|b| b + a.unwrap_or(0)).or(a)
}

/// List all fds and collect GPU and NPU use from fdinfo (deduplicated by drm-client-id).
/// Also returns the fds whose fdinfo parsed as DRM.
fn scan_drm(dir: &mut PathBuf, buf: &mut String) -> (Vec<DrmFd>, DrmUse) {
    let mut fds = Vec::new();
    let mut sum = DrmUse::default();
    let Ok(rd) = std::fs::read_dir(dir.join("fd")) else { return (fds, sum) };
    for e in rd.flatten() {
        let Ok(target) = std::fs::read_link(e.path()) else { continue };
        let target = target.as_os_str().as_encoded_bytes();
        let npu = target.starts_with(b"/dev/accel/");
        if !npu && !target.starts_with(b"/dev/dri/") {
            continue;
        }
        let fd = DrmFd { fd: e.file_name().to_string_lossy().into_owned(), npu };
        if add_drm_fd(dir, buf, &fd, &mut sum) {
            fds.push(fd);
        }
    }
    (fds, sum)
}

/// Read GPU and NPU use from the fdinfo of fds already known to be DRM clients.
fn read_drm(dir: &mut PathBuf, buf: &mut String, fds: &[DrmFd]) -> DrmUse {
    let mut sum = DrmUse::default();
    for fd in fds {
        add_drm_fd(dir, buf, fd, &mut sum);
    }
    sum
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
    npu: Option<f32>,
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

/// What `update` keeps of a sample to compute rates at the next one.
struct PrevSample {
    cpu_ticks: u64,
    io: Option<PidIo>,
    gpu_engines: Option<Vec<(String, u64)>>,
    npu_busy_ns: Option<u64>,
    run_ns: Option<u64>,
    vm_rss: u64,
    page_faults: u64,
    net: Option<(u64, u64)>,
    /// Bytes per second (sent, received) as last found.
    net_bps: (f64, f64),
    at: Instant,
}

#[derive(Default)]
pub struct ProcessTracker {
    prev: HashMap<(i32, u64), PrevSample>,
    pub cache: HashMap<(i32, u64), Arc<StaticInfo>>,
    /// Fds whose fdinfo parsed as DRM, per process; re-found by a full fd scan now and then.
    drm_fds: HashMap<(i32, u64), Vec<DrmFd>>,
    /// The last pass read DRM fdinfo. After a pass without (window hidden), every process is scanned again,
    /// so GPU users that started meanwhile show at once.
    drm_last: bool,
    /// The last pass by pid. A process that has not run since is taken from here instead of being read again.
    kept: HashMap<i32, ProcSample>,
    kept_opts: SampleOpts,
    tick: u64,
    /// When the network counters of the last pass were written.
    net_at: Option<SystemTime>,
    /// Read buffer and path reused across a whole pass.
    buf: String,
    path: PathBuf,
}

impl ProcessTracker {
    pub fn sample_all(&mut self, root: &Path, opts: SampleOpts) -> Vec<ProcSample> {
        let (mut dir, mut buf) = (std::mem::take(&mut self.path), std::mem::take(&mut self.buf));
        let mut old = std::mem::take(&mut self.kept);
        if self.kept_opts != opts {
            old.clear();
        }
        let pids = list_pids(root);
        let mut kept = HashMap::with_capacity(pids.len());
        let mut out = Vec::with_capacity(pids.len());
        for pid in pids {
            // Read before the files, so a process that runs in between is read again next time.
            let run_ns = crate::sys::process_run_ns(pid);
            // A graphics card or an NPU can go on working for a process that sleeps.
            let idle = |s: &ProcSample| run_ns.is_some() && s.run_ns == run_ns && s.gpu.is_none() && s.npu.is_none();
            let same = old.remove(&pid).filter(|s| idle(s) && !reread_due(pid, self.tick, opts.drm));
            let Some(s) = same.or_else(|| self.read_pid(root, pid, run_ns, opts, &mut dir, &mut buf)) else { continue };
            kept.insert(pid, s.clone());
            out.push(s);
        }
        (self.kept, self.kept_opts) = (kept, opts);
        (self.path, self.buf) = (dir, buf);
        self.drm_last = opts.drm;
        self.tick += 1;
        out
    }

    /// Read every process again in the next pass, also those that have not run.
    pub fn forget_idle(&mut self) {
        self.kept.clear();
    }

    #[cfg(test)]
    fn sample_pid(&mut self, root: &Path, pid: i32, opts: SampleOpts) -> Option<ProcSample> {
        self.read_pid(root, pid, crate::sys::process_run_ns(pid), opts, &mut PathBuf::new(), &mut String::new())
    }

    /// Read one process; static info comes from the cache if this (pid, starttime, name) was seen before.
    fn read_pid(&mut self, root: &Path, pid: i32, run_ns: Option<u64>, opts: SampleOpts, dir: &mut PathBuf, buf: &mut String) -> Option<ProcSample> {
        dir.clear();
        dir.push(root);
        dir.push(pid.to_string());
        let read = |dir: &mut PathBuf, buf: &mut String, name: &str| {
            dir.push(name);
            let ok = read_into(dir, buf);
            dir.pop();
            ok
        };
        let st = if read(dir, buf, "stat") { pp::parse_pid_stat(buf)? } else { return None };
        let status = if read(dir, buf, "status") { pp::parse_pid_status(buf) } else { pp::parse_pid_status("") };
        if opts.only_uid.is_some_and(|u| u != status.uid) {
            return None;
        }
        let key = (pid, st.starttime);
        // exec() keeps the pid and the start time but makes it another program, with another name. Threads of
        // the kernel only change the name, some of them all the time.
        let known = self.cache.get(&key).filter(|i| i.kernel_thread || i.comm == st.comm).cloned();
        let info = known.unwrap_or_else(|| Arc::new(load_static(dir, &st.comm, st.ppid, pid)));
        let kernel = info.kernel_thread;
        let io = match kernel {
            true => None,
            false if read(dir, buf, "io") => pp::parse_pid_io(buf),
            false => crate::privsep::io(pid).and_then(|s| pp::parse_pid_io(&s)),
        };
        let fds = if kernel { None } else { fd_count(dir) };
        let used = if kernel || !opts.drm {
            DrmUse::default()
        } else {
            let first_sight = !self.drm_last || (!self.drm_fds.contains_key(&key) && !self.prev.contains_key(&key));
            let (list, used) = if needs_full_drm_scan(first_sight, pid, self.tick) {
                scan_drm(dir, buf)
            } else {
                let list = self.drm_fds.remove(&key).unwrap_or_default();
                let used = read_drm(dir, buf, &list);
                (list, used)
            };
            if used.gpu.is_some() || used.npu.is_some() {
                self.drm_fds.insert(key, list);
            } else {
                self.drm_fds.remove(&key);
            }
            used
        };
        let isolation = if kernel { None } else { info.isolation.or_else(|| sandboxed(&status, dir, pid).then_some("Sandbox")) };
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
            fds,
            io,
            gpu: used.gpu,
            npu: used.npu,
            isolation,
            run_ns,
            page_faults: st.minflt + st.majflt,
            net: None,
            mem: status,
            info,
        })
    }

    /// Compute rates since the last pass. `net_at` is when the network counters in `samples` were written.
    pub fn update(&mut self, samples: Vec<ProcSample>, now: Instant, net_at: Option<SystemTime>, ncpu: usize) -> Vec<ProcessInfo> {
        // The root helper writes them once a second at times of its own, so between two passes there may be
        // no new counters, or those of two seconds.
        let net_secs = self.net_at.zip(net_at).and_then(|(a, b)| b.duration_since(a).ok()).map(|d| d.as_secs_f64());
        self.net_at = net_at;
        let clk = crate::sys::clk_tck();
        let mut out = Vec::with_capacity(samples.len());
        let mut next = HashMap::with_capacity(samples.len());
        let mut cache = HashMap::with_capacity(samples.len());
        for s in samples {
            let key = s.key();
            let mut extra = Extra::default();
            let (cpu, rd, wr, net_bps) = match self.prev.get(&key) {
                Some(p) => {
                    let dt = now.saturating_duration_since(p.at);
                    let secs = dt.as_secs_f64().max(1e-3);
                    let (rd, wr) = match (&p.io, &s.io) {
                        (Some(a), Some(b)) => (
                            b.read_bytes.saturating_sub(a.read_bytes) as f64 / secs,
                            b.write_bytes.saturating_sub(a.write_bytes) as f64 / secs,
                        ),
                        _ => (0.0, 0.0),
                    };
                    if let (Some(a), Some(b)) = (&p.gpu_engines, &s.gpu) {
                        extra.engines = engine_rates(a, &b.engines, secs);
                    }
                    if let (Some(a), Some(b)) = (p.npu_busy_ns, s.npu.as_ref().and_then(|n| n.busy_ns)) {
                        extra.npu = Some((b.saturating_sub(a) as f64 / (secs * 1e9) * 100.0).min(100.0) as f32);
                    }
                    if let (Some(a), Some(b)) = (p.run_ns, s.run_ns) {
                        extra.cycle = Some((b.saturating_sub(a) as f64 / (secs * 1e9 * ncpu.max(1) as f64) * 100.0).clamp(0.0, 100.0) as f32);
                    }
                    extra.ws_delta = s.mem.vm_rss as i64 - p.vm_rss as i64;
                    extra.pf_delta = s.page_faults.saturating_sub(p.page_faults);
                    // A counter that went backwards (helper restarted) counts as no traffic.
                    let net = match (p.net, s.net, net_secs) {
                        (Some(_), Some(_), Some(0.0)) => p.net_bps,
                        (Some(a), Some(b), Some(t)) => (b.0.saturating_sub(a.0) as f64 / t, b.1.saturating_sub(a.1) as f64 / t),
                        _ => (0.0, 0.0),
                    };
                    // The same time as the ticks, but these come in steps of 10 ms.
                    let cpu = extra.cycle.unwrap_or_else(|| cpu_pct(p.cpu_ticks, s.cpu_ticks, dt, clk, ncpu));
                    (cpu, rd, wr, net)
                }
                None => {
                    extra.cycle = s.run_ns.map(|_| 0.0);
                    (0.0, 0.0, 0.0, (0.0, 0.0))
                }
            };
            let npu_busy_ns = s.npu.as_ref().and_then(|n| n.busy_ns);
            let gpu = s.gpu.as_ref().map(|_| extra.engines.first().map(|e| e.1).unwrap_or(0.0));
            cache.insert(key, s.info.clone());
            next.insert(
                key,
                PrevSample {
                    cpu_ticks: s.cpu_ticks,
                    io: s.io,
                    gpu_engines: s.gpu.as_ref().map(|g| g.engines.clone()),
                    npu_busy_ns,
                    run_ns: s.run_ns,
                    vm_rss: s.mem.vm_rss,
                    page_faults: s.page_faults,
                    net: s.net,
                    net_bps,
                    at: now,
                },
            );
            let efficiency = s.nice == 19 && s.policy == crate::sys::SCHED_IDLE;
            out.push(ProcessInfo {
                cpu_time: Duration::from_secs_f64(s.cpu_ticks as f64 / clk as f64),
                private_bytes: s.mem.rss_anon + s.mem.vm_swap,
                cpu_pct: cpu,
                disk_read_bps: rd,
                disk_write_bps: wr,
                disk_use: Vec::new(),
                gpu_pct: gpu,
                gpu_pdev: s.gpu.as_ref().and_then(|g| g.pdev.clone()),
                gpu_dedicated: s.gpu.as_ref().map(|g| g.dedicated),
                gpu_shared: s.gpu.as_ref().and_then(|g| g.shared),
                gpu_engines: extra.engines,
                npu_pct: npu_busy_ns.map(|_| extra.npu.unwrap_or(0.0)),
                cycle_pct: extra.cycle,
                power: None,
                power_avg: None,
                ws_delta: extra.ws_delta,
                pf_delta: extra.pf_delta,
                net_tx_bps: s.net.map(|_| net_bps.0),
                net_rx_bps: s.net.map(|_| net_bps.1),
                efficiency,
                sample: s,
            });
        }
        self.prev = next;
        self.cache = cache;
        self.drm_fds.retain(|k, _| self.prev.contains_key(k));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_sessions() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("1000"), "NAME=a\nSTATE=active\nDISPLAY=2\n").unwrap();
        std::fs::write(d.path().join("1001"), "NAME=b\nSTATE=lingering\n").unwrap();
        let s = |p: &str| login_session(p, d.path());
        assert_eq!(s("/user.slice/user-1000.slice/session-c4.scope").as_deref(), Some("c4"));
        assert_eq!(s("/user.slice/user-1000.slice/user@1000.service/app.slice/app-x.scope").as_deref(), Some("2"));
        assert_eq!(s("/user.slice/user-1001.slice/user@1001.service/init.scope"), None);
        assert_eq!(s("/system.slice/cron.service"), None);
    }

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
            fds: None,
            mem: Default::default(),
            io: None,
            gpu: None,
            npu: None,
            isolation: None,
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
        // Passes and counters each have times of their own.
        let mut update = |s: ProcSample, pass: f64, written: Option<f64>| {
            let written = written.map(|w| SystemTime::UNIX_EPOCH + Duration::from_secs_f64(w));
            let p = t.update(vec![s], t0 + Duration::from_secs_f64(pass), written, 1).remove(0);
            p.net_tx_bps.zip(p.net_rx_bps)
        };
        assert_eq!(update(with(7, 1, 1000, 5000), 0.0, Some(10.0)), Some((0.0, 0.0)), "first sample is a baseline, not a spike");
        assert_eq!(update(with(7, 1, 3000, 9000), 1.0, Some(12.0)), Some((1000.0, 2000.0)));
        // No new counters since: the rate stands, and the next one is over their time, not the pass's.
        assert_eq!(update(with(7, 1, 3000, 9000), 2.0, Some(12.0)), Some((1000.0, 2000.0)));
        assert_eq!(update(with(7, 1, 5000, 9000), 2.1, Some(14.0)), Some((1000.0, 0.0)));
        // helper restarted: counters dropped
        assert_eq!(update(with(7, 1, 10, 10), 3.0, Some(15.0)), Some((0.0, 0.0)));
        // pid reused by another process: baseline again
        assert_eq!(update(with(7, 2, 999_999, 999_999), 4.0, Some(16.0)), Some((0.0, 0.0)));
        // the clock was set back
        assert_eq!(update(with(7, 2, 1_999_999, 999_999), 5.0, Some(1.0)), Some((0.0, 0.0)));
        // helper not running
        assert_eq!(update(fake(7, 2, 0), 6.0, None), None);
        assert_eq!(update(with(7, 2, 5, 5), 7.0, Some(20.0)), Some((0.0, 0.0)));
    }

    #[test]
    fn cpu_use_is_finer_than_the_ticks() {
        let mut t = ProcessTracker::default();
        let t0 = Instant::now();
        let s = |ticks, ms: u64| ProcSample { run_ns: Some(ms * 1_000_000), ..fake(7, 1, ticks) };
        t.update(vec![s(100, 1000)], t0, None, 2);
        let out = t.update(vec![s(101, 1002)], t0 + Duration::from_millis(100), None, 2);
        assert!((out[0].cpu_pct - 1.0).abs() < 0.01, "2 ms of 200, not one tick of 20: {}", out[0].cpu_pct);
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
        t.update(vec![fake(42, 1, 1000)], t0, None, 1);
        let out = t.update(vec![fake(42, 9, 5)], t0 + Duration::from_secs(1), None, 1);
        assert_eq!(out[0].cpu_pct, 0.0);
        // same process twice → real rate
        let out = t.update(vec![fake(42, 9, 5 + crate::sys::clk_tck() / 2)], t0 + Duration::from_secs(2), None, 1);
        assert!((out[0].cpu_pct - 50.0).abs() < 0.5, "{}", out[0].cpu_pct);
    }

    #[test]
    fn rates_survive_long_gap() {
        let mut t = ProcessTracker::default();
        let t0 = Instant::now();
        let clk = crate::sys::clk_tck();
        t.update(vec![fake(42, 1, 1000)], t0, None, 1);
        let out = t.update(vec![fake(42, 1, 1500)], t0 + Duration::from_secs(5), None, 1);
        assert_eq!(out[0].cpu_pct, cpu_pct(0, 500, Duration::from_secs(5), clk, 1));
        assert!(t.prev[&(42, 1)].at == t0 + Duration::from_secs(5));
    }

    #[test]
    fn sample_pid_missing_returns_none() {
        assert!(ProcessTracker::default().sample_pid(Path::new("/proc"), i32::MAX, SampleOpts::default()).is_none());
    }

    #[test]
    fn sample_self() {
        let me = std::process::id() as i32;
        let s = ProcessTracker::default().sample_pid(Path::new("/proc"), me, SampleOpts::default()).unwrap();
        assert!(!s.name().is_empty());
        assert!(s.io.is_some());
        assert!(s.fds.unwrap() > 0);
        assert!(list_pids(Path::new("/proc")).contains(&me));
    }

    #[test]
    fn idle_processes_are_not_read_again() {
        let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id() as i32;
        std::thread::sleep(Duration::from_millis(200)); // until it sleeps
        let mut t = ProcessTracker::default();
        let nice = |t: &mut ProcessTracker, tick: u64| {
            t.tick = tick;
            let s = t.sample_all(Path::new("/proc"), SampleOpts::default());
            s.iter().find(|s| s.pid == pid).unwrap().nice
        };
        // A tick at which this process is not due, nor at the next one.
        let quiet = (0..).find(|&k| !reread_due(pid, k, false) && !reread_due(pid, k + 1, false)).unwrap();
        let due = (0..).find(|&k| reread_due(pid, k, false)).unwrap();
        let before = nice(&mut t, quiet);
        // Someone else changes it while it sleeps.
        // SAFETY: plain system call on our own child.
        assert_eq!(unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, 7) }, 0);
        let kept = nice(&mut t, quiet + 1);
        let in_turn = nice(&mut t, due);
        assert_eq!(unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, 9) }, 0);
        t.forget_idle();
        let refreshed = nice(&mut t, quiet);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((kept, in_turn, refreshed), (before, 7, 9));
        assert!(!t.sample_all(Path::new("/proc"), SampleOpts::default()).iter().any(|s| s.pid == pid), "it has ended");
    }

    /// A copy of `sleep` named `name`, running until it is killed.
    fn sleep_named(dir: &Path, name: &std::ffi::OsStr) -> std::process::Child {
        let exe = dir.join(name);
        std::fs::copy(crate::util::which("sleep").unwrap(), &exe).unwrap();
        // Another test may be between fork and exec with the copy still open for writing.
        (0..100)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(5));
                std::process::Command::new(&exe).arg("60").spawn().ok()
            })
            .unwrap()
    }

    #[test]
    fn names_with_cut_or_odd_characters_are_listed() {
        use std::os::unix::ffi::OsStrExt;
        let d = tempfile::tempdir().unwrap();
        // The kernel cuts the first after 15 bytes, inside its last character; the second is not UTF-8 at all.
        for (raw, shown) in [("aübersetzungsprögramm".as_bytes(), "aübersetzungsprögramm"), (&b"\xff\xfeodd"[..], "\u{FFFD}\u{FFFD}odd"), ("abcdefghijklmnöx".as_bytes(), "abcdefghijklmnöx")] {
            let mut child = sleep_named(d.path(), std::ffi::OsStr::from_bytes(raw));
            let pid = child.id() as i32;
            let s = ProcessTracker::default().sample_all(Path::new("/proc"), SampleOpts::default()).into_iter().find(|s| s.pid == pid);
            child.kill().unwrap();
            child.wait().unwrap();
            let s = s.expect("in the list");
            assert_eq!(s.name(), shown);
            assert_eq!(s.uid, crate::sys::uid());
        }
    }

    #[test]
    fn exec_gives_a_process_its_new_name() {
        use std::io::Write;
        // The shell becomes `sleep` once it reads a line; pid and start time stay the same.
        let mut child = std::process::Command::new("sh").args(["-c", "read x; exec sleep 60"]).stdin(std::process::Stdio::piped()).spawn().unwrap();
        let pid = child.id() as i32;
        let mut t = ProcessTracker::default();
        let mut name = || {
            let s = t.sample_all(Path::new("/proc"), SampleOpts::default());
            let out = t.update(s, Instant::now(), None, 1);
            out.iter().find(|p| p.pid() == pid).map(|p| (p.sample.info.name.clone(), p.sample.starttime)).unwrap()
        };
        let wait = Instant::now();
        while name().0.is_empty() || std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap().trim() != "sh" {
            assert!(wait.elapsed() < Duration::from_secs(5));
        }
        let before = name();
        child.stdin.take().unwrap().write_all(b"\n").unwrap();
        while std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap().trim() != "sleep" {
            assert!(wait.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        let after = name();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((before.0.as_str(), after.0.as_str(), before.1), ("sh", "sleep", after.1));
    }

    #[test]
    fn a_process_that_ran_is_read_again() {
        let me = std::process::id() as i32;
        let mut t = ProcessTracker::default();
        let mut ticks = || {
            t.tick = (0..).find(|&k| !reread_due(me, k, false)).unwrap();
            t.sample_all(Path::new("/proc"), SampleOpts::default()).iter().find(|s| s.pid == me).unwrap().run_ns.unwrap()
        };
        assert!(ticks() < ticks());
    }

    #[test]
    fn efficiency_flag() {
        let mut t = ProcessTracker::default();
        let mut s = fake(7, 1, 0);
        s.nice = 19;
        s.policy = crate::sys::SCHED_IDLE;
        let out = t.update(vec![s, fake(8, 1, 0)], Instant::now(), None, 1);
        assert!(out[0].efficiency);
        assert!(!out[1].efficiency);
    }
}

#[cfg(test)]
mod fd_tests {
    use super::*;

    #[test]
    fn fd_count_matches_listing() {
        let dir = tempfile::tempdir().unwrap();
        let _files: Vec<_> = (0..3).map(|i| std::fs::File::create(dir.path().join(i.to_string())).unwrap()).collect();
        // Other test threads open and close fds meanwhile, so allow a few tries.
        let close = (0..50).any(|_| {
            let n = fd_count(Path::new("/proc/self")).unwrap() as i64;
            let listed = std::fs::read_dir("/proc/self/fd").unwrap().count() as i64;
            (n - listed).abs() <= 1
        });
        assert!(close);
    }

    #[test]
    fn fd_count_by_listing_on_plain_dir() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..4 {
            std::fs::write(dir.path().join(i.to_string()), "").unwrap();
        }
        assert_eq!(count_entries(dir.path()), Some(4));
        assert_eq!(count_entries(&dir.path().join("missing")), None);
    }

    #[test]
    fn drm_scan_cadence() {
        assert!(needs_full_drm_scan(true, 7, 3));
        assert_eq!((0..15).filter(|&t| needs_full_drm_scan(false, 7, t)).count(), 1);
    }

    #[test]
    fn drm_holders_cached_between_full_scans() {
        let root = tempfile::tempdir().unwrap();
        let d = root.path().join("42");
        std::fs::create_dir_all(d.join("fd")).unwrap();
        std::fs::create_dir_all(d.join("fdinfo")).unwrap();
        std::fs::write(d.join("stat"), "42 (fake) S 1 42 42 0 -1 0 0 0 0 0 5 5 0 0 20 0 1 0 777 0 0\n").unwrap();
        std::fs::write(d.join("status"), "").unwrap();
        std::fs::write(d.join("io"), "").unwrap();
        std::os::unix::fs::symlink("/dev/dri/renderD128", d.join("fd/5")).unwrap();
        std::fs::write(
            d.join("fdinfo/5"),
            "pos:\t0\nflags:\t02100002\ndrm-driver:\tamdgpu\ndrm-pdev:\t0000:03:00.0\ndrm-client-id:\t42\ndrm-engine-gfx:\t1000 ns\n",
        )
        .unwrap();
        let opts = SampleOpts { drm: true, ..Default::default() };
        let mut t = ProcessTracker::default();
        let gpu = |s: &[ProcSample]| s.iter().find(|s| s.pid == 42).and_then(|s| s.gpu.clone());
        assert!(gpu(&t.sample_all(root.path(), opts)).is_some(), "first sight scans the fds");
        std::fs::remove_file(d.join("fd/5")).unwrap();
        assert!(!needs_full_drm_scan(false, 42, t.tick));
        assert!(gpu(&t.sample_all(root.path(), opts)).is_some(), "cached fd list is read without listing fds");
        std::fs::remove_file(d.join("fdinfo/5")).unwrap();
        assert!(gpu(&t.sample_all(root.path(), opts)).is_none(), "closed fd shows no GPU use");
        assert!(!t.drm_fds.contains_key(&(42, 777)));
    }

    /// A fake /proc with one process, 42.
    fn fake_proc(status: &str) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let d = root.path().join("42");
        std::fs::create_dir_all(d.join("fd")).unwrap();
        std::fs::create_dir_all(d.join("fdinfo")).unwrap();
        std::fs::create_dir_all(d.join("attr")).unwrap();
        std::fs::create_dir_all(d.join("ns")).unwrap();
        std::fs::write(d.join("stat"), "42 (fake) S 1 42 42 0 -1 0 0 0 0 0 5 5 0 0 20 0 1 0 777 0 0\n").unwrap();
        std::fs::write(d.join("status"), status).unwrap();
        (root, d)
    }

    #[test]
    fn npu_use_is_kept_apart_from_the_gpu() {
        let (root, d) = fake_proc("");
        let fdinfo = |ns: u64| format!("drm-driver:\tamdxdna_accel_driver\ndrm-pdev:\t0000:c5:00.1\ndrm-client-id:\t9\ndrm-engine-npu:\t{ns} ns\ndrm-total-memory:\t1024 KiB\n");
        for fd in ["5", "6"] {
            // the same client through a duplicated fd
            std::os::unix::fs::symlink("/dev/accel/accel0", d.join("fd").join(fd)).unwrap();
            std::fs::write(d.join("fdinfo").join(fd), fdinfo(1_000_000_000)).unwrap();
        }
        // a GPU client with the same id is another client
        std::os::unix::fs::symlink("/dev/dri/renderD128", d.join("fd/7")).unwrap();
        std::fs::write(d.join("fdinfo/7"), "drm-client-id:\t9\ndrm-engine-gfx:\t5 ns\n").unwrap();
        let opts = SampleOpts { drm: true, ..Default::default() };
        let (mut t, t0) = (ProcessTracker::default(), Instant::now());
        let s = t.sample_all(root.path(), opts);
        assert_eq!(s[0].npu, Some(NpuSample { pdev: Some("0000:c5:00.1".into()), busy_ns: Some(1_000_000_000), dedicated: Some(0), shared: Some(1 << 20) }));
        assert_eq!(s[0].gpu.as_ref().unwrap().engines, vec![("gfx".to_string(), 5)]);
        assert_eq!(t.update(s, t0, None, 1)[0].npu_pct, Some(0.0), "first sample is a baseline");
        for fd in ["5", "6"] {
            std::fs::write(d.join("fdinfo").join(fd), fdinfo(1_500_000_000)).unwrap();
        }
        let s = t.sample_all(root.path(), opts);
        assert_eq!(t.update(s, t0 + Duration::from_secs(2), None, 1)[0].npu_pct, Some(25.0));
    }

    #[test]
    fn npu_without_busy_time_has_no_percent() {
        let (root, d) = fake_proc("");
        std::os::unix::fs::symlink("/dev/accel/accel0", d.join("fd/5")).unwrap();
        std::fs::write(d.join("fdinfo/5"), "drm-driver:\tintel_vpu\ndrm-client-id:\t9\ndrm-resident-memory:\t2 MiB\n").unwrap();
        let mut t = ProcessTracker::default();
        let s = t.sample_all(root.path(), SampleOpts { drm: true, ..Default::default() });
        let p = t.update(s, Instant::now(), None, 1);
        assert_eq!((p[0].npu_pct, p[0].gpu_pct), (None, None));
        assert_eq!(p[0].sample.npu.as_ref().unwrap().shared, Some(2 << 20));
    }

    #[test]
    fn isolation_kinds() {
        let of = |status: &str, cgroup: &str, label: Option<&str>, user_ns: Option<&str>| {
            let (root, d) = fake_proc(status);
            std::fs::write(d.join("cgroup"), format!("0::{cgroup}\n")).unwrap();
            std::fs::write(d.join("cmdline"), "fake\0").unwrap();
            if let Some(l) = label {
                std::fs::write(d.join("attr/current"), l).unwrap();
            }
            if let Some(n) = user_ns {
                std::os::unix::fs::symlink(n, d.join("ns/user")).unwrap();
            }
            ProcessTracker::default().sample_all(root.path(), SampleOpts::default())[0].isolation
        };
        let snap = "/user.slice/snap.a.a-1.scope";
        assert_eq!(of("", "/app-flatpak-a.b-1.scope", None, None), Some("Flatpak"));
        assert_eq!(of("", snap, Some("snap.a.a (enforce)\n"), None), Some("Snap"));
        assert_eq!(of("", snap, Some("snap.a.a (complain)\n"), None), None, "a classic snap is not confined");
        assert_eq!(of("NSpid:\t42\t1\n", "/x.scope", None, None), Some("Sandbox"));
        let ours = std::fs::read_link("/proc/self/ns/user").unwrap();
        assert_eq!(of("Seccomp:\t2\n", "/x.scope", None, Some("user:[1]")), Some("Sandbox"));
        assert_eq!(of("Seccomp:\t2\n", "/x.service", None, ours.to_str()), None, "a filter alone is no sandbox");
        assert_eq!(of("Seccomp:\t2\n", "/x.service", None, None), None);
        assert_eq!(of("NSpid:\t42\n", "/x.scope", None, None), None);
    }

    #[test]
    fn drm_rescanned_after_pass_without_drm() {
        let root = tempfile::tempdir().unwrap();
        let d = root.path().join("42");
        std::fs::create_dir_all(d.join("fd")).unwrap();
        std::fs::create_dir_all(d.join("fdinfo")).unwrap();
        std::fs::write(d.join("stat"), "42 (fake) S 1 42 42 0 -1 0 0 0 0 0 5 5 0 0 20 0 1 0 777 0 0\n").unwrap();
        std::fs::write(d.join("status"), "").unwrap();
        std::fs::write(d.join("io"), "").unwrap();
        let mut t = ProcessTracker::default();
        let on = SampleOpts { drm: true, ..Default::default() };
        let s = t.sample_all(root.path(), on);
        t.update(s, Instant::now(), None, 1);
        // Window hidden: no DRM reads; the process starts using the GPU meanwhile.
        let s = t.sample_all(root.path(), SampleOpts::default());
        t.update(s, Instant::now(), None, 1);
        std::os::unix::fs::symlink("/dev/dri/renderD128", d.join("fd/5")).unwrap();
        std::fs::write(d.join("fdinfo/5"), "drm-driver:\tamdgpu\ndrm-client-id:\t42\ndrm-engine-gfx:\t1000 ns\n").unwrap();
        assert!(!needs_full_drm_scan(false, 42, t.tick));
        let s = t.sample_all(root.path(), on);
        assert!(s.iter().find(|s| s.pid == 42).unwrap().gpu.is_some(), "visible again: all fds are scanned once");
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
