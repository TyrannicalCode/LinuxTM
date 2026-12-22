//! Thin libc wrappers. The only module allowed to use `unsafe`.

use std::io;
use std::sync::OnceLock;

pub fn clk_tck() -> u64 {
    static V: OnceLock<u64> = OnceLock::new();
    // SAFETY: sysconf has no preconditions.
    *V.get_or_init(|| unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64)
}

pub fn num_cpus() -> usize {
    // SAFETY: sysconf has no preconditions.
    (unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }).max(1) as usize
}

pub fn uid() -> u32 {
    // SAFETY: getuid never fails.
    unsafe { libc::getuid() }
}

#[cfg(test)]
pub fn euid() -> u32 {
    // SAFETY: geteuid never fails.
    unsafe { libc::geteuid() }
}

/// CPU time the process has used in ns, all its threads included, ended ones too. Anyone may read it for
/// any process. On x86 the scheduler counts this with the processor's cycle counter (TSC).
pub fn process_run_ns(pid: i32) -> Option<u64> {
    // The kernel's MAKE_PROCESS_CPUCLOCK(pid, CPUCLOCK_SCHED).
    let clock = (!pid << 3) | 2;
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: ts is written by the call.
    check(unsafe { libc::clock_gettime(clock, &mut ts) }).ok()?;
    Some(ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64)
}

fn check(r: libc::c_int) -> io::Result<()> {
    if r == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn kill(pid: i32, sig: i32) -> io::Result<()> {
    // SAFETY: plain syscall.
    check(unsafe { libc::kill(pid, sig) })
}

pub fn set_nice(pid: i32, nice: i32) -> io::Result<()> {
    // SAFETY: plain syscall.
    check(unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, nice) })
}

pub const SCHED_OTHER: u32 = 0;
pub const SCHED_FIFO: u32 = 1;
pub const SCHED_RR: u32 = 2;
pub const SCHED_IDLE: u32 = 5;

pub fn set_scheduler(pid: i32, policy: u32, prio: i32) -> io::Result<()> {
    let p = libc::sched_param { sched_priority: prio };
    // SAFETY: p lives for the call.
    check(unsafe { libc::sched_setscheduler(pid, policy as libc::c_int, &p) })
}

pub fn set_affinity(pid: i32, cpus: &[usize]) -> io::Result<()> {
    // SAFETY: cpu_set_t is plain data; CPU_* macros only touch the set.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_ZERO(&mut set);
        for &c in cpus {
            libc::CPU_SET(c, &mut set);
        }
        check(libc::sched_setaffinity(pid, std::mem::size_of::<libc::cpu_set_t>(), &set))
    }
}

/// `flock(2)`: a lock that other processes see, released when `f` is closed.
/// `Ok(false)` when `wait` is off and someone else holds it.
pub fn lock_file(f: &std::fs::File, exclusive: bool, wait: bool) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    let op = if exclusive { libc::LOCK_EX } else { libc::LOCK_SH } | if wait { 0 } else { libc::LOCK_NB };
    // SAFETY: the descriptor is open for the call.
    match check(unsafe { libc::flock(f.as_raw_fd(), op) }) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
        Err(e) => Err(e),
    }
}

const WAKE: libc::c_int = libc::SIGUSR1;

fn held_signals() -> libc::sigset_t {
    // SAFETY: sigset_t is plain data, initialised by sigemptyset.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, WAKE] {
            libc::sigaddset(&mut set, s);
        }
        set
    }
}

/// Hold back SIGTERM, SIGINT, SIGHUP and the `wake` signal for `sleep_held`. Call before starting any thread.
pub fn hold_signals() {
    // SAFETY: the set lives for the call.
    unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &held_signals(), std::ptr::null_mut()) };
}

/// Make `sleep_held` return early, from any thread. Only for a process that holds signals.
pub fn wake() {
    let _ = kill(std::process::id() as i32, WAKE);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slept {
    Full,
    /// `wake` was called.
    Woken,
    /// Asked to stop (SIGTERM, SIGINT or SIGHUP).
    Stop,
}

/// Sleep for `d`, or until a held signal arrives.
pub fn sleep_held(d: std::time::Duration) -> Slept {
    let ts = libc::timespec { tv_sec: d.as_secs() as libc::time_t, tv_nsec: d.subsec_nanos() as _ };
    // SAFETY: set and timeout live for the call.
    match unsafe { libc::sigtimedwait(&held_signals(), std::ptr::null_mut(), &ts) } {
        WAKE => Slept::Woken,
        s if s > 0 => Slept::Stop,
        _ => Slept::Full,
    }
}

/// Interface addresses: (ifname, address string, is_ipv6).
pub fn interface_addresses() -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    // SAFETY: getifaddrs allocates a list we walk read-only and free once.
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null() {
                let name = std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                match (*ifa.ifa_addr).sa_family as i32 {
                    libc::AF_INET => {
                        let sa = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                        let ip = std::net::Ipv4Addr::from(u32::from_be(sa.sin_addr.s_addr));
                        out.push((name, ip.to_string(), false));
                    }
                    libc::AF_INET6 => {
                        let sa = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                        let ip = std::net::Ipv6Addr::from(sa.sin6_addr.s6_addr);
                        out.push((name, ip.to_string(), true));
                    }
                    _ => {}
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    out
}

/// (total, free) bytes of the filesystem mounted at `path`.
pub fn statvfs(path: &str) -> Option<(u64, u64)> {
    let c = std::ffi::CString::new(path).ok()?;
    // SAFETY: c is a valid C string; st is written by the call.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return None;
        }
        let f = st.f_frsize as u64;
        Some((st.f_blocks as u64 * f, st.f_bavail as u64 * f))
    }
}

// ---------------------------------------------------------------------------
// Thread-scoped capabilities.
//
// The installed binary carries *permitted-only* file capabilities
// (cap_sys_ptrace,cap_sys_nice+p). Nothing is effective at exec, so the UI thread runs
// with plain user rights. Background threads call `raise_thread_caps()`, which copies the
// two permitted capabilities into that thread's effective set (capabilities are per-thread
// on Linux). Child processes inherit nothing: the inheritable and ambient sets stay empty.

pub const CAP_SYS_PTRACE: u32 = 19;
pub const CAP_SYS_NICE: u32 = 23;
const LINUX_CAPABILITY_VERSION_3: u32 = 0x2008_0522;

#[repr(C)]
struct CapHeader {
    version: u32,
    pid: libc::c_int,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CapData {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    /// Read other users' /proc details (disk I/O, open files, command lines of protected processes).
    pub ptrace: bool,
    /// Raise priority above normal and use realtime scheduling.
    pub nice: bool,
}

impl Caps {
    pub fn from_mask(mask: u64) -> Caps {
        Caps { ptrace: mask & (1 << CAP_SYS_PTRACE) != 0, nice: mask & (1 << CAP_SYS_NICE) != 0 }
    }
}

fn capget() -> io::Result<[CapData; 2]> {
    let mut h = CapHeader { version: LINUX_CAPABILITY_VERSION_3, pid: 0 };
    let mut d = [CapData::default(); 2];
    // SAFETY: header and a 2-element data array as the v3 ABI requires.
    check(unsafe { libc::syscall(libc::SYS_capget, &mut h as *mut CapHeader, d.as_mut_ptr()) } as libc::c_int)?;
    Ok(d)
}

/// Capabilities the process may raise (from the file capabilities, or everything for root).
pub fn permitted_caps() -> Caps {
    capget().map(|d| Caps::from_mask(d[0].permitted as u64)).unwrap_or_default()
}

/// Capabilities currently effective on the calling thread.
pub fn effective_caps() -> Caps {
    capget().map(|d| Caps::from_mask(d[0].effective as u64)).unwrap_or_default()
}

/// Raise CAP_SYS_PTRACE and CAP_SYS_NICE into the calling thread's effective set if they are
/// permitted. Returns what is effective afterwards. Never call this on the UI thread.
pub fn raise_thread_caps() -> Caps {
    let Ok(mut d) = capget() else { return Caps::default() };
    let want = (1u32 << CAP_SYS_PTRACE) | (1u32 << CAP_SYS_NICE);
    let add = d[0].permitted & want;
    if add & !d[0].effective != 0 {
        d[0].effective |= add;
        let mut h = CapHeader { version: LINUX_CAPABILITY_VERSION_3, pid: 0 };
        // SAFETY: as in capget; pid 0 = calling thread.
        let _ = unsafe { libc::syscall(libc::SYS_capset, &mut h as *mut CapHeader, d.as_ptr()) };
    }
    effective_caps()
}

#[cfg(test)]
mod cap_tests {
    use super::*;
    #[test]
    fn run_time_counts_all_threads() {
        let me = std::process::id() as i32;
        let before = process_run_ns(me).unwrap();
        let spin = || {
            let t = std::time::Instant::now();
            let clock = || {
                let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
                // SAFETY: ts is written by the call.
                unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
                ts.tv_nsec
            };
            while clock() < 60_000_000 && t.elapsed().as_secs() < 10 {}
        };
        let threads = [std::thread::spawn(spin), std::thread::spawn(spin)];
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert!(process_run_ns(me).unwrap() - before >= 120_000_000);
        assert!(process_run_ns(1).is_some());
        assert_eq!(process_run_ns(i32::MAX - 1), None);
    }
    #[test]
    fn mask_bits() {
        assert_eq!(Caps::from_mask(0), Caps::default());
        assert_eq!(Caps::from_mask(1 << 19), Caps { ptrace: true, nice: false });
        assert_eq!(Caps::from_mask(0x1ff_ffff_ffff), Caps { ptrace: true, nice: true });
    }
    #[test]
    fn raise_on_a_thread_only_affects_that_thread() {
        let before = effective_caps();
        let raised = std::thread::spawn(raise_thread_caps).join().unwrap();
        assert_eq!(effective_caps(), before);
        // raise never removes anything and never grants what is not permitted
        let p = permitted_caps();
        assert_eq!(raised, Caps { ptrace: p.ptrace, nice: p.nice });
    }
}
