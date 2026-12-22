//! Parsers for /proc files.

/// Aggregated jiffies from a `cpu` line of /proc/stat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTimes {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
}

impl CpuTimes {
    pub fn total(&self) -> u64 {
        self.user + self.nice + self.system + self.idle + self.iowait + self.irq + self.softirq + self.steal
    }
    pub fn busy(&self) -> u64 {
        self.total() - self.idle - self.iowait
    }
    pub fn kernel(&self) -> u64 {
        self.system + self.irq + self.softirq
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcStat {
    pub total: CpuTimes,
    pub per_cpu: Vec<CpuTimes>,
    pub ctxt: u64,
    pub boot_time: u64,
    pub procs_running: u32,
}

fn cpu_times(fields: &[&str]) -> CpuTimes {
    let n = |i: usize| fields.get(i).and_then(|s| s.parse().ok()).unwrap_or(0);
    CpuTimes {
        user: n(0),
        nice: n(1),
        system: n(2),
        idle: n(3),
        iowait: n(4),
        irq: n(5),
        softirq: n(6),
        steal: n(7),
    }
}

pub fn parse_proc_stat(s: &str) -> Option<ProcStat> {
    let mut out = ProcStat::default();
    let mut saw_total = false;
    for line in s.lines() {
        let mut it = line.split_whitespace();
        let Some(key) = it.next() else { continue };
        let rest: Vec<&str> = it.collect();
        if key == "cpu" {
            out.total = cpu_times(&rest);
            saw_total = true;
        } else if key.starts_with("cpu") {
            out.per_cpu.push(cpu_times(&rest));
        } else if key == "ctxt" {
            out.ctxt = rest.first().and_then(|v| v.parse().ok()).unwrap_or(0);
        } else if key == "btime" {
            out.boot_time = rest.first().and_then(|v| v.parse().ok()).unwrap_or(0);
        } else if key == "procs_running" {
            out.procs_running = rest.first().and_then(|v| v.parse().ok()).unwrap_or(0);
        }
    }
    saw_total.then_some(out)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PidStat {
    pub pid: i32,
    pub comm: String,
    pub state: char,
    pub ppid: i32,
    pub pgrp: i32,
    pub session: i32,
    pub utime: u64,
    pub stime: u64,
    pub priority: i64,
    pub nice: i32,
    pub num_threads: u32,
    pub starttime: u64,
    pub vsize: u64,
    pub rss_pages: u64,
    pub processor: i32,
    pub rt_priority: u32,
    pub policy: u32,
    pub minflt: u64,
    pub majflt: u64,
}

/// /proc/<pid>/stat. The comm field sits between the first '(' and the LAST ')'.
pub fn parse_pid_stat(s: &str) -> Option<PidStat> {
    let open = s.find('(')?;
    let close = s.rfind(')')?;
    if close < open {
        return None;
    }
    let pid = s[..open].trim().parse().ok()?;
    let comm = s[open + 1..close].to_string();
    let mut o = PidStat { pid, comm, ..Default::default() };
    // Field numbers as in proc(5): the first field after the comm is field 3 (state).
    for (i, v) in s[close + 1..].split_whitespace().enumerate() {
        let u = || v.parse::<u64>().unwrap_or(0);
        let n = || v.parse::<i64>().unwrap_or(0);
        match i + 3 {
            3 => o.state = v.chars().next()?,
            4 => o.ppid = n() as i32,
            5 => o.pgrp = n() as i32,
            6 => o.session = n() as i32,
            10 => o.minflt = u(),
            12 => o.majflt = u(),
            14 => o.utime = u(),
            15 => o.stime = u(),
            18 => o.priority = n(),
            19 => o.nice = n() as i32,
            20 => o.num_threads = u() as u32,
            22 => o.starttime = u(),
            23 => o.vsize = u(),
            24 => o.rss_pages = u(),
            39 => o.processor = n() as i32,
            40 => o.rt_priority = u() as u32,
            41 => {
                o.policy = u() as u32;
                break;
            }
            _ => {}
        }
    }
    (o.state != '\0').then_some(o)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PidStatus {
    pub uid: u32,
    pub euid: u32,
    pub vm_size: u64,
    /// Private writable memory other than the stack, and the stack.
    pub vm_data: u64,
    pub vm_stk: u64,
    pub vm_rss: u64,
    pub vm_hwm: u64,
    pub rss_anon: u64,
    pub rss_file: u64,
    pub rss_shmem: u64,
    pub vm_swap: u64,
    pub threads: u32,
    pub voluntary_ctxt: u64,
    pub cpus_allowed_list: String,
    /// x86 shadow stack: Some(true) active, Some(false) supported but off, None unknown.
    pub shstk: Option<bool>,
    /// Runs in a PID namespace below ours: it cannot see the other processes.
    pub own_pid_ns: bool,
    /// Has a seccomp filter on its system calls.
    pub seccomp_filter: bool,
}

impl PidStatus {
    /// Memory the process may write to privately: what Windows calls its commit size.
    /// VmSize would also count files, shared memory and address space that is only reserved.
    pub fn commit(&self) -> u64 {
        self.vm_data + self.vm_stk
    }
}

fn kb(v: &str) -> u64 {
    v.split_whitespace().next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0) * 1024
}

pub fn parse_pid_status(s: &str) -> PidStatus {
    let mut o = PidStatus::default();
    for line in s.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim();
        match k {
            "Uid" => {
                let mut it = v.split_whitespace().filter_map(|x| x.parse().ok());
                o.uid = it.next().unwrap_or(0);
                o.euid = it.next().unwrap_or(o.uid);
            }
            "VmSize" => o.vm_size = kb(v),
            "VmData" => o.vm_data = kb(v),
            "VmStk" => o.vm_stk = kb(v),
            "VmRSS" => o.vm_rss = kb(v),
            "VmHWM" => o.vm_hwm = kb(v),
            "RssAnon" => o.rss_anon = kb(v),
            "RssFile" => o.rss_file = kb(v),
            "RssShmem" => o.rss_shmem = kb(v),
            "VmSwap" => o.vm_swap = kb(v),
            "Threads" => o.threads = v.parse().unwrap_or(0),
            "voluntary_ctxt_switches" => o.voluntary_ctxt = v.parse().unwrap_or(0),
            "Cpus_allowed_list" => o.cpus_allowed_list = v.to_string(),
            "NSpid" => o.own_pid_ns = v.split_whitespace().count() > 1,
            "Seccomp" => o.seccomp_filter = v == "2",
            "x86_Thread_features" => o.shstk = Some(v.split_whitespace().any(|f| f == "shstk")),
            _ => {}
        }
    }
    o
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PidIo {
    pub rchar: u64,
    pub wchar: u64,
    pub syscr: u64,
    pub syscw: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
}

pub fn parse_pid_io(s: &str) -> Option<PidIo> {
    let mut o = PidIo::default();
    let mut any = false;
    for line in s.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v: u64 = v.trim().parse().unwrap_or(0);
        any = true;
        match k {
            "rchar" => o.rchar = v,
            "wchar" => o.wchar = v,
            "syscr" => o.syscr = v,
            "syscw" => o.syscw = v,
            "read_bytes" => o.read_bytes = v,
            "write_bytes" => o.write_bytes = v,
            _ => {}
        }
    }
    any.then_some(o)
}

/// The systemd unit (".service"/".scope") a process belongs to, from /proc/<pid>/cgroup.
pub fn parse_cgroup_unit(s: &str) -> Option<String> {
    let path = s
        .lines()
        .find_map(|l| l.strip_prefix("0::"))
        .or_else(|| s.lines().find_map(|l| l.split_once(":name=systemd:").map(|x| x.1)))?;
    path.split('/')
        .rev()
        .find(|seg| seg.ends_with(".service") || seg.ends_with(".scope"))
        .map(str::to_string)
}

/// The sign-in session in a cgroup path: "/user.slice/user-1000.slice/session-2.scope" -> "2".
pub fn session_of_cgroup(path: &str) -> Option<&str> {
    path.split('/').find_map(|seg| seg.strip_prefix("session-")?.strip_suffix(".scope"))
}

/// The user whose systemd manager runs a process: ".../user@1000.service/app.slice/..." -> 1000.
pub fn user_manager_of_cgroup(path: &str) -> Option<u32> {
    path.split('/').find_map(|seg| seg.strip_prefix("user@")?.strip_suffix(".service")?.parse().ok())
}

/// The app package or container a cgroup path belongs to: "Flatpak", "Snap" or "Container".
pub fn isolation_of_cgroup(path: &str) -> Option<&'static str> {
    path.split('/').find_map(|seg| {
        let is = |prefixes: &[&str]| prefixes.iter().any(|p| seg.starts_with(p));
        if is(&["app-flatpak-"]) {
            Some("Flatpak")
        } else if is(&["snap."]) {
            Some("Snap")
        } else if is(&["libpod-conmon-", "crio-conmon-"]) {
            None // the monitor outside the container
        } else if is(&["docker-", "libpod-", "cri-containerd-", "crio-", "lxc.payload."]) && !seg.ends_with(".slice") && !seg.ends_with(".service") {
            Some("Container")
        } else {
            None
        }
    })
}

/// An AppArmor label from /proc/PID/attr/current that is enforced: "snap.firefox.firefox (enforce)".
/// Snaps with classic confinement or in developer mode only have "(complain)" or "unconfined".
pub fn apparmor_enforced(label: &str) -> bool {
    label.trim_end_matches(['\0', '\n']).ends_with("(enforce)")
}

/// The full cgroup path (v2 line).
pub fn parse_cgroup_path(s: &str) -> Option<String> {
    s.lines().find_map(|l| l.strip_prefix("0::")).map(str::to_string)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemInfo {
    pub total: u64,
    pub free: u64,
    pub available: u64,
    pub buffers: u64,
    pub cached: u64,
    pub dirty: u64,
    pub writeback: u64,
    pub slab_reclaimable: u64,
    pub slab_unreclaimable: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    pub committed_as: u64,
    pub commit_limit: u64,
    pub shmem: u64,
    pub zswap: u64,
    pub sreclaimable_present: bool,
}

pub fn parse_meminfo(s: &str) -> MemInfo {
    let mut m = MemInfo::default();
    for line in s.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = kb(v);
        match k {
            "MemTotal" => m.total = v,
            "MemFree" => m.free = v,
            "MemAvailable" => m.available = v,
            "Buffers" => m.buffers = v,
            "Cached" => m.cached = v,
            "Dirty" => m.dirty = v,
            "Writeback" => m.writeback = v,
            "SReclaimable" => {
                m.slab_reclaimable = v;
                m.sreclaimable_present = true
            }
            "SUnreclaim" => m.slab_unreclaimable = v,
            "SwapTotal" => m.swap_total = v,
            "SwapFree" => m.swap_free = v,
            "Committed_AS" => m.committed_as = v,
            "CommitLimit" => m.commit_limit = v,
            "Shmem" => m.shmem = v,
            "Zswap" => m.zswap = v,
            _ => {}
        }
    }
    if m.available == 0 {
        m.available = m.free + m.cached + m.buffers;
    }
    m
}

/// /proc/sys/fs/file-nr: "allocated unused max". Returns allocated handles.
pub fn parse_file_nr(s: &str) -> Option<u64> {
    s.split_whitespace().next()?.parse().ok()
}

/// /proc/uptime: first field seconds.
pub fn parse_uptime(s: &str) -> Option<f64> {
    s.split_whitespace().next()?.parse().ok()
}

/// "0-3,6" -> mask of len n.
pub fn affinity_from_list(list: &str, n: usize) -> Vec<bool> {
    let mut v = vec![false; n];
    for part in list.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.parse::<usize>().ok(), b.parse::<usize>().ok()),
            None => (part.parse().ok(), part.parse().ok()),
        };
        if let (Some(a), Some(b)) = (a, b) {
            if n > 0 && a < n {
                v[a..=b.min(n - 1)].iter_mut().for_each(|x| *x = true);
            }
        }
    }
    v
}

/// Mask -> "0-3,6".
pub fn list_from_affinity(mask: &[bool]) -> String {
    let mut parts = Vec::new();
    let mut i = 0;
    while i < mask.len() {
        if mask[i] {
            let start = i;
            while i + 1 < mask.len() && mask[i + 1] {
                i += 1;
            }
            parts.push(if start == i { start.to_string() } else { format!("{start}-{i}") });
        }
        i += 1;
    }
    parts.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "cpu  100 5 50 800 10 3 2 0 0 0
cpu0 25 1 12 200 2 1 1 0 0 0
cpu1 25 1 13 200 3 1 0 0 0 0
cpu2 25 2 12 200 2 0 1 0 0 0
cpu3 25 1 13 200 3 1 0 0 0 0
intr 12345 0 0
ctxt 987654
btime 1766300000
processes 4242
procs_running 3
procs_blocked 0
";

    #[test]
    fn proc_stat() {
        let p = parse_proc_stat(STAT).unwrap();
        assert_eq!(p.total.user, 100);
        assert_eq!(p.total.total(), 970);
        assert_eq!(p.total.busy(), 160);
        assert_eq!(p.per_cpu.len(), 4);
        assert_eq!(p.ctxt, 987654);
        assert_eq!(p.boot_time, 1766300000);
        assert_eq!(p.procs_running, 3);
        assert!(parse_proc_stat("").is_none());
    }

    #[test]
    fn pid_stat_with_spaces_and_parens() {
        let s = "1234 (tmux: server) S 1 1234 1234 0 -1 4194560 300 0 0 0 150 50 0 0 20 0 1 0 5000 12345678 900 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 2 0 0 0 0 0";
        let p = parse_pid_stat(s).unwrap();
        assert_eq!(p.pid, 1234);
        assert_eq!(p.comm, "tmux: server");
        assert_eq!(p.state, 'S');
        assert_eq!(p.ppid, 1);
        assert_eq!(p.utime, 150);
        assert_eq!(p.stime, 50);
        assert_eq!(p.nice, 0);
        assert_eq!(p.num_threads, 1);
        assert_eq!(p.starttime, 5000);
        assert_eq!(p.rss_pages, 900);
        assert_eq!(p.processor, 2);
        let q = parse_pid_stat("5 (a) b) R 2 0 0 0 -1 0 0 0 0 0 1 2 0 0 20 -5 3 0 77 0 0").unwrap();
        assert_eq!(q.comm, "a) b");
        assert_eq!(q.state, 'R');
        assert_eq!(q.nice, -5);
        assert_eq!(q.starttime, 77);
    }

    #[test]
    fn pid_status() {
        let s = "Name:\tbash\nUid:\t1000\t1000\t1000\t1000\nVmSize:\t  10000 kB\nVmRSS:\t   2000 kB\nRssAnon:\t 1500 kB\nVmSwap:\t 10 kB\nThreads:\t4\nCpus_allowed_list:\t0-7\n";
        let p = parse_pid_status(s);
        assert_eq!(p.uid, 1000);
        assert_eq!(p.vm_rss, 2000 * 1024);
        assert_eq!(p.rss_anon, 1500 * 1024);
        assert_eq!(p.vm_swap, 10 * 1024);
        assert_eq!(p.threads, 4);
        assert_eq!(p.cpus_allowed_list, "0-7");
        let s = parse_pid_status("VmSize:\t  900 kB\nVmData:\t  100 kB\nVmStk:\t  20 kB\n");
        assert_eq!((s.vm_size, s.commit()), (900 * 1024, 120 * 1024), "reserved address space is not commit");
        assert_eq!(session_of_cgroup("/user.slice/user-1000.slice/session-2.scope"), Some("2"));
        assert_eq!(session_of_cgroup("/system.slice/cron.service"), None);
        assert_eq!(user_manager_of_cgroup("/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope"), Some(1000));
    }

    #[test]
    fn pid_io() {
        assert!(parse_pid_io("").is_none());
        let io = parse_pid_io("rchar: 10\nwchar: 20\nsyscr: 1\nsyscw: 2\nread_bytes: 4096\nwrite_bytes: 8192\ncancelled_write_bytes: 0\n").unwrap();
        assert_eq!(io.read_bytes, 4096);
        assert_eq!(io.write_bytes, 8192);
    }

    #[test]
    fn cgroup() {
        assert_eq!(parse_cgroup_unit("0::/system.slice/cron.service\n").as_deref(), Some("cron.service"));
        assert_eq!(
            parse_cgroup_unit("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-firefox-123.scope\n").as_deref(),
            Some("app-firefox-123.scope")
        );
        assert_eq!(parse_cgroup_unit("0::/\n"), None);
    }

    #[test]
    fn meminfo() {
        let m = parse_meminfo("MemTotal:       16000000 kB\nMemFree:         1000000 kB\nMemAvailable:    8000000 kB\nCached:          5000000 kB\nSwapTotal:       2000000 kB\nSwapFree:        1500000 kB\nCommitted_AS:    9000000 kB\nCommitLimit:    10000000 kB\n");
        assert_eq!(m.total, 16_000_000 * 1024);
        assert_eq!(m.available, 8_000_000 * 1024);
        assert_eq!(m.swap_total - m.swap_free, 500_000 * 1024);
    }

    #[test]
    fn affinity() {
        assert_eq!(affinity_from_list("0-3,6", 8), vec![true, true, true, true, false, false, true, false]);
        assert_eq!(list_from_affinity(&[true, true, true, true, false, false, true, false]), "0-3,6");
        assert_eq!(parse_file_nr("1234\t0\t9223372036854775807\n"), Some(1234));
    }
}

/// One DRM client from /proc/<pid>/fdinfo/<fd>.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrmFdInfo {
    pub client_id: Option<String>,
    pub pdev: Option<String>,
    /// (engine name, busy ns)
    pub engines: Vec<(String, u64)>,
    /// Bytes in device-local (dedicated) memory.
    pub dedicated: u64,
    /// Bytes in system memory used by the GPU (shared); None when the driver has no such key.
    pub shared: Option<u64>,
}

fn drm_bytes(v: &str) -> u64 {
    let mut it = v.split_whitespace();
    let n: u64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    match it.next() {
        Some("KiB") => n * 1024,
        Some("MiB") => n * 1024 * 1024,
        Some("GiB") => n * 1024 * 1024 * 1024,
        _ => n,
    }
}

/// Parse DRM fdinfo. None when it has no engine or memory keys (not a GPU client).
pub fn parse_drm_fdinfo(s: &str) -> Option<DrmFdInfo> {
    let mut o = DrmFdInfo::default();
    let mut any = false;
    for l in s.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim();
        if k == "drm-client-id" {
            o.client_id = Some(v.to_string());
        } else if k == "drm-pdev" {
            o.pdev = Some(v.to_lowercase());
        } else if let Some(e) = k.strip_prefix("drm-engine-") {
            if e.starts_with("capacity") {
                continue;
            }
            any = true;
            o.engines.push((e.to_string(), v.trim_end_matches("ns").trim().parse().unwrap_or(0)));
        } else if k == "drm-memory-vram" || k.starts_with("drm-resident-local") || k.starts_with("drm-resident-vram") {
            any = true;
            o.dedicated += drm_bytes(v);
        } else if k == "drm-memory-gtt" || k.starts_with("drm-resident-system") || k.starts_with("drm-resident-gtt") {
            any = true;
            o.shared = Some(o.shared.unwrap_or(0) + drm_bytes(v));
        }
    }
    any.then_some(o)
}

/// One NPU client from /proc/<pid>/fdinfo/<fd>. None fields: the driver does not report them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NpuFdInfo {
    pub client_id: Option<String>,
    pub pdev: Option<String>,
    /// Busy time over all engines, in ns.
    pub busy_ns: Option<u64>,
    /// Bytes in memory on the device.
    pub dedicated: Option<u64>,
    /// Bytes of system memory used for the NPU. NPUs built into a processor use only this.
    pub shared: Option<u64>,
}

/// amdxdna gives busy time and `drm-total-memory`; intel_vpu only memory, and newer kernels also how much
/// of it is resident, which then counts. None when the fd is not an accelerator client.
pub fn parse_npu_fdinfo(s: &str) -> Option<NpuFdInfo> {
    let mut o = NpuFdInfo::default();
    // (region, total, resident)
    let mut regions: Vec<(&str, u64, Option<u64>)> = Vec::new();
    for l in s.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim();
        if k == "drm-client-id" {
            o.client_id = Some(v.to_string());
        } else if k == "drm-pdev" {
            o.pdev = Some(v.to_lowercase());
        } else if let Some(e) = k.strip_prefix("drm-engine-") {
            if !e.starts_with("capacity") {
                o.busy_ns = Some(o.busy_ns.unwrap_or(0) + v.trim_end_matches("ns").trim().parse().unwrap_or(0));
            }
        } else if let Some((region, resident)) = k.strip_prefix("drm-total-").map(|r| (r, false)).or(k.strip_prefix("drm-resident-").map(|r| (r, true))) {
            let i = regions.iter().position(|r| r.0 == region).unwrap_or_else(|| {
                regions.push((region, 0, None));
                regions.len() - 1
            });
            if resident {
                regions[i].2 = Some(drm_bytes(v));
            } else {
                regions[i].1 = drm_bytes(v);
            }
        }
    }
    if !regions.is_empty() {
        let sum = |local: bool| {
            let is_local = |r: &str| r.starts_with("vram") || r.starts_with("local");
            regions.iter().filter(|r| is_local(r.0) == local).map(|r| r.2.unwrap_or(r.1)).sum()
        };
        (o.dedicated, o.shared) = (Some(sum(true)), Some(sum(false)));
    }
    o.client_id.is_some().then_some(o)
}

/// First field of /proc/<pid>/schedstat: time spent running, in ns.
pub fn parse_schedstat(s: &str) -> Option<u64> {
    s.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod npu_tests {
    use super::*;
    #[test]
    fn amdxdna_fdinfo() {
        let s = "pos:\t0\ndrm-driver:\tamdxdna_accel_driver\ndrm-client-id:\t128\ndrm-pdev:\t0000:C5:00.1\namdxdna_accel_driver-heap-alloc:\t60 KiB\ndrm-engine-npu:\t2656446 ns\ndrm-total-memory:\t4 MiB\ndrm-shared-memory:\t0\n";
        let n = parse_npu_fdinfo(s).unwrap();
        assert_eq!((n.client_id.as_deref(), n.pdev.as_deref()), (Some("128"), Some("0000:c5:00.1")));
        assert_eq!(n.busy_ns, Some(2656446));
        assert_eq!((n.dedicated, n.shared), (Some(0), Some(4 << 20)), "system memory counts as shared, like on the GPU");
    }
    #[test]
    fn intel_vpu_fdinfo_has_memory_only() {
        let n = parse_npu_fdinfo("drm-driver:\tintel_vpu\ndrm-client-id:\t3\ndrm-total-memory:\t8 MiB\ndrm-resident-memory:\t2 MiB\n").unwrap();
        assert_eq!((n.busy_ns, n.shared), (None, Some(2 << 20)));
        let old = parse_npu_fdinfo("drm-client-id:\t3\n").unwrap();
        assert_eq!((old.dedicated, old.shared), (None, None), "unknown is not zero");
        assert_eq!(parse_npu_fdinfo("pos:\t0\nflags:\t02\n"), None);
    }
}

#[cfg(test)]
mod isolation_tests {
    use super::*;
    #[test]
    fn cgroups() {
        let app = "/user.slice/user-1000.slice/user@1000.service/app.slice";
        let f = |tail: &str| isolation_of_cgroup(&format!("{app}/{tail}"));
        assert_eq!(f("app-flatpak-org.gnome.Calculator-4242.scope"), Some("Flatpak"));
        assert_eq!(f("snap.firefox.firefox-ab12.scope"), Some("Snap"));
        assert_eq!(f("app-gnome-firefox-77.scope"), None);
        assert_eq!(isolation_of_cgroup("/system.slice/docker-0123abcd.scope"), Some("Container"));
        assert_eq!(isolation_of_cgroup("/machine.slice/libpod-0123abcd.scope/container"), Some("Container"));
        assert_eq!(isolation_of_cgroup("/machine.slice/libpod-conmon-0123abcd.scope"), None);
        assert_eq!(isolation_of_cgroup("/system.slice/docker.service"), None);
        assert_eq!(isolation_of_cgroup("/system.slice/snapd.service"), None);
    }
    #[test]
    fn apparmor_labels() {
        assert!(apparmor_enforced("snap.firefox.firefox (enforce)\n"));
        assert!(!apparmor_enforced("snap.code.code (complain)\n"));
        assert!(!apparmor_enforced("unconfined\n"));
    }
    #[test]
    fn status_flags() {
        let s = parse_pid_status("NSpid:\t4242\t7\nSeccomp:\t2\nSeccomp_filters:\t1\n");
        assert!(s.own_pid_ns && s.seccomp_filter);
        let s = parse_pid_status("NSpid:\t4242\nSeccomp:\t0\n");
        assert!(!s.own_pid_ns && !s.seccomp_filter);
    }
}

#[cfg(test)]
mod drm_tests {
    use super::*;
    #[test]
    fn amdgpu_fdinfo() {
        let s = "pos:\t0\nflags:\t02100002\ndrm-driver:\tamdgpu\ndrm-pdev:\t0000:03:00.0\ndrm-client-id:\t42\ndrm-memory-vram:\t1024 KiB\ndrm-memory-gtt:\t2 MiB\ndrm-engine-gfx:\t1000 ns\ndrm-engine-dec:\t5 ns\ndrm-engine-capacity-gfx:\t1\n";
        let d = parse_drm_fdinfo(s).unwrap();
        assert_eq!(d.client_id.as_deref(), Some("42"));
        assert_eq!(d.pdev.as_deref(), Some("0000:03:00.0"));
        assert_eq!(d.engines, vec![("gfx".to_string(), 1000), ("dec".to_string(), 5)]);
        assert_eq!(d.dedicated, 1024 * 1024);
        assert_eq!(d.shared, Some(2 * 1024 * 1024));
    }
    #[test]
    fn i915_fdinfo_and_non_gpu() {
        let s = "drm-driver:\ti915\ndrm-client-id:\t7\ndrm-engine-render:\t300 ns\ndrm-engine-copy:\t0 ns\ndrm-resident-local0:\t4096\ndrm-resident-system0:\t8 KiB\n";
        let d = parse_drm_fdinfo(s).unwrap();
        assert_eq!(d.engines.len(), 2);
        assert_eq!(d.dedicated, 4096);
        assert_eq!(d.shared, Some(8192));
        // Drivers without a system-memory key report nothing, not zero.
        assert_eq!(parse_drm_fdinfo("drm-engine-gr:\t1 ns\n").unwrap().shared, None);
        assert!(parse_drm_fdinfo("pos:\t0\nflags:\t0\n").is_none());
    }
    #[test]
    fn schedstat_and_shstk() {
        assert_eq!(parse_schedstat("123456 789 10\n"), Some(123456));
        assert_eq!(parse_pid_status("x86_Thread_features:\tshstk wrss\n").shstk, Some(true));
        assert_eq!(parse_pid_status("x86_Thread_features:\t\n").shstk, Some(false));
        assert_eq!(parse_pid_status("Name:\tx\n").shstk, None);
    }
}
