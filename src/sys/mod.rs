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
pub const SCHED_BATCH: u32 = 3;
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

/// The user who runs the program at the other end of a local socket.
pub fn peer_uid(s: &std::os::unix::net::UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut c = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of_val(&c) as libc::socklen_t;
    // SAFETY: c is plain data of the length given, written by the call.
    check(unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, std::ptr::from_mut(&mut c).cast(), &mut len) }).ok()?;
    Some(c.uid)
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
// Capabilities.
//
// The installed binary carries *permitted-only* file capabilities, the ones in `Caps`. At start
// `privsep::split` moves them into a helper process and takes them from this one. Child processes inherit
// nothing: the inheritable and ambient sets stay empty.

pub const CAP_DAC_READ_SEARCH: u32 = 2;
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
    /// Open files in /proc that only their process's owner may open (disk I/O, the system call a thread is in).
    pub read: bool,
    /// Get what the kernel tells only a debugger: the content of those files, the program file, namespaces.
    pub ptrace: bool,
    /// Raise priority above normal and use realtime scheduling.
    pub nice: bool,
}

impl Caps {
    pub fn from_mask(mask: u64) -> Caps {
        let has = |c: u32| mask & (1 << c) != 0;
        Caps { read: has(CAP_DAC_READ_SEARCH), ptrace: has(CAP_SYS_PTRACE), nice: has(CAP_SYS_NICE) }
    }

    fn mask(self) -> u32 {
        [(self.read, CAP_DAC_READ_SEARCH), (self.ptrace, CAP_SYS_PTRACE), (self.nice, CAP_SYS_NICE)].iter().filter(|c| c.0).map(|c| 1 << c.1).sum()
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

/// Take every capability from the calling thread, and so from the threads and programs it starts later,
/// except `keep`, which is turned on.
pub fn keep_caps(keep: Caps) {
    let Ok(old) = capget() else { return };
    let on = old[0].permitted & keep.mask();
    let d = [CapData { effective: on, permitted: on, inheritable: 0 }, CapData::default()];
    let mut h = CapHeader { version: LINUX_CAPABILITY_VERSION_3, pid: 0 };
    // SAFETY: as in capget; pid 0 = calling thread.
    let _ = unsafe { libc::syscall(libc::SYS_capset, &mut h as *mut CapHeader, d.as_ptr()) };
}

/// Fork, with a socket between the two processes: (whether this is the child, its end of the socket).
/// The socket keeps messages apart and reads as ended when the other side is gone.
/// Only for the start of `main`, while there is a single thread.
pub fn fork_with_socket() -> io::Result<(bool, std::fs::File)> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: fds is written by the call.
    check(unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0, fds.as_mut_ptr()) })?;
    // SAFETY: both descriptors are new and owned by nothing else.
    let [ours, childs] = fds.map(|f| unsafe { OwnedFd::from_raw_fd(f) });
    // SAFETY: the caller has a single thread, so the child may go on as usual.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        0 => {
            drop(ours);
            // SAFETY: plain system calls. The name tells the two processes apart in process lists.
            unsafe {
                libc::prctl(libc::PR_SET_NAME, c"linuxtm-helper".as_ptr());
                libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
                libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
            }
            Ok((true, childs.into()))
        }
        _ => {
            // Nobody may wait for ever, also when the user suspends the helper.
            let limit = libc::timeval { tv_sec: 2, tv_usec: 0 };
            let len = std::mem::size_of_val(&limit) as libc::socklen_t;
            for option in [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO] {
                // SAFETY: the value lives for the call.
                check(unsafe { libc::setsockopt(ours.as_raw_fd(), libc::SOL_SOCKET, option, std::ptr::from_ref(&limit).cast(), len) })?;
            }
            Ok((false, ours.into()))
        }
    }
}

/// End a forked child without running what the parent set up for its own end.
pub fn exit_now() -> ! {
    // SAFETY: never returns.
    unsafe { libc::_exit(0) }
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
        assert_eq!(Caps::from_mask(1 << 19), Caps { ptrace: true, ..Default::default() });
        let all = Caps { read: true, ptrace: true, nice: true };
        assert_eq!((Caps::from_mask(0x1ff_ffff_ffff), all.mask()), (all, 1 << 2 | 1 << 19 | 1 << 23));
    }
    #[test]
    fn rights_are_given_up_for_good() {
        let (before, permitted) = (capget().unwrap()[0].permitted, permitted_caps());
        // Rights are per thread, so this leaves the other tests alone.
        let after = std::thread::spawn(move || {
            keep_caps(permitted);
            let kept = capget().unwrap();
            keep_caps(Caps::default());
            keep_caps(Caps { read: true, ptrace: true, nice: true });
            (kept, capget().unwrap())
        });
        let (kept, none) = after.join().unwrap();
        let ours = before & Caps { read: true, ptrace: true, nice: true }.mask();
        assert_eq!((kept[0].permitted, kept[0].effective, kept[0].inheritable, kept[1].permitted), (ours, ours, 0, 0));
        assert_eq!((none[0].permitted, none[0].effective, none[1].permitted), (0, 0, 0), "and they can't be taken back");
    }
}
