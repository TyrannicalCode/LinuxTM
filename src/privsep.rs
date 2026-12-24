//! Keeps LinuxTM's extra rights out of the window's process.
//!
//! The installed program file carries capabilities (`sys::Caps`). A graphical program loads a lot of code
//! that is not its own (graphics drivers and what the environment tells them to load), and all of it can do
//! whatever the process may do. So [`split`] runs before anything is loaded: it starts a small helper process
//! that keeps the rights and answers only the requests below, and the program itself gives them up for good.
//! The helper ends when the program does.

use crate::sys::{self, Caps};
use crate::waitchain::Call;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

struct Helper {
    /// One request and its answer at a time. None once the helper has failed to answer.
    socket: Mutex<Option<File>>,
    caps: Caps,
}

static HELPER: OnceLock<Helper> = OnceLock::new();

/// Longest message; an answer in /proc is shorter, except for paths, which fit too.
const MAX: usize = 8192;
/// Bytes of a processor mask (1024 processors).
const MASK: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Op {
    /// `/proc/PID/io`: bytes read and written.
    Io,
    /// Path of the program file.
    Exe,
    /// Which user namespace the process is in.
    UserNs,
    /// The kernel function a thread sleeps in.
    Wchan,
    /// What a thread waits for.
    Call,
    Nice,
    Scheduler,
    Affinity,
}

impl Op {
    const ALL: [Op; 8] = [Op::Io, Op::Exe, Op::UserNs, Op::Wchan, Op::Call, Op::Nice, Op::Scheduler, Op::Affinity];
}

/// Move the extra rights into a helper process. Call it first thing in `main`: no other thread may run yet,
/// and nothing that could load foreign code. Does nothing without the rights, or as root.
pub fn split() {
    let caps = sys::permitted_caps();
    if sys::uid() == 0 {
        return;
    }
    if caps != Caps::default() {
        match sys::fork_with_socket() {
            Ok((true, socket)) => {
                sys::keep_caps(caps);
                serve(socket);
            }
            Ok((false, socket)) => {
                let _ = HELPER.set(Helper { socket: Mutex::new(Some(socket)), caps });
            }
            Err(_) => {}
        }
    }
    // Also after a failed fork: better without the extra data than with the rights in this process.
    sys::keep_caps(Caps::default());
}

/// What LinuxTM may do beyond the user's own rights.
pub fn caps() -> Caps {
    match HELPER.get() {
        Some(h) if h.socket.lock().is_ok_and(|s| s.is_some()) => h.caps,
        Some(_) => Caps::default(),
        None if sys::uid() == 0 => sys::permitted_caps(),
        None => Caps::default(),
    }
}

// The helper's side.

fn serve(mut socket: File) -> ! {
    let mut buf = [0u8; MAX];
    loop {
        match socket.read(&mut buf) {
            Ok(n) if n > 0 => {
                let answer = match answer(&buf[..n]) {
                    Ok(b) => [&0i32.to_ne_bytes()[..], &b].concat(),
                    Err(e) => e.raw_os_error().unwrap_or(libc::EINVAL).to_ne_bytes().to_vec(),
                };
                if socket.write_all(&answer).is_err() {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            // The program has ended.
            _ => break,
        }
    }
    sys::exit_now()
}

/// Do what one message asks, if it is one of the known requests.
fn answer(m: &[u8]) -> io::Result<Vec<u8>> {
    let bad = || io::Error::from_raw_os_error(libc::EINVAL);
    let (&op, rest) = m.split_first().ok_or_else(bad)?;
    let op = Op::ALL.into_iter().find(|o| *o as u8 == op).ok_or_else(bad)?;
    let (numbers, mask) = rest.split_at_checked(12).ok_or_else(bad)?;
    let n = |i: usize| i32::from_ne_bytes([numbers[i], numbers[i + 1], numbers[i + 2], numbers[i + 3]]);
    let (pid, a, b) = (n(0), n(4), n(8));
    if pid <= 0 {
        return Err(bad());
    }
    let short = |mut b: Vec<u8>| {
        b.truncate(MAX - 4);
        b
    };
    match op {
        Op::Io => std::fs::read(format!("/proc/{pid}/io")).map(short),
        Op::Exe => std::fs::read_link(format!("/proc/{pid}/exe")).map(|p| short(p.into_os_string().into_vec())),
        Op::UserNs => std::fs::read_link(format!("/proc/{pid}/ns/user")).map(|p| short(p.into_os_string().into_vec())),
        Op::Wchan => std::fs::read(format!("/proc/{pid}/task/{a}/wchan")).map(short),
        Op::Call => Call::read(pid, a).map(|c| c.to_bytes()),
        // `pid` is a thread id for these. The right would cover everybody's programs, but only the user's own
        // are theirs to change without a password.
        Op::Nice | Op::Scheduler | Op::Affinity if !is_own(pid) => Err(io::Error::from_raw_os_error(libc::EPERM)),
        Op::Nice => sys::set_nice(pid, a).map(|()| vec![]),
        Op::Scheduler => sys::set_scheduler(pid, a as u32, b).map(|()| vec![]),
        Op::Affinity => {
            let cpus: Vec<usize> = (0..mask.len().min(MASK) * 8).filter(|i| mask[i / 8] & (1 << (i % 8)) != 0).collect();
            sys::set_affinity(pid, &cpus).map(|()| vec![])
        }
    }
}

/// The thread belongs to a program that the user started, and that has not become somebody else since.
fn is_own(tid: i32) -> bool {
    let status = std::fs::read(format!("/proc/{tid}/status")).unwrap_or_default();
    let line = status.split(|c| *c == b'\n').find_map(|l| l.strip_prefix(b"Uid:"));
    let ids: Vec<u32> = line.map(|l| String::from_utf8_lossy(l).split_whitespace().filter_map(|w| w.parse().ok()).collect()).unwrap_or_default();
    ids.len() == 4 && ids.iter().all(|u| *u == sys::uid())
}

// The program's side. Every function first tries with the user's own rights.

fn ask(op: Op, pid: i32, a: i32, b: i32, mask: &[u8]) -> io::Result<Vec<u8>> {
    let denied = || io::Error::from_raw_os_error(libc::EPERM);
    let h = HELPER.get().ok_or_else(denied)?;
    let mut m = vec![op as u8];
    for n in [pid, a, b] {
        m.extend(n.to_ne_bytes());
    }
    m.extend(mask);
    let mut buf = [0u8; MAX];
    let mut socket = h.socket.lock().map_err(|_| denied())?;
    let n = exchange(socket.as_mut().ok_or_else(denied)?, &m, &mut buf);
    if !matches!(n, Ok(4..)) {
        // It has ended or hangs. A late answer must not be taken for that to the next question.
        *socket = None;
    }
    drop(socket);
    let (status, body) = buf[..n.map_err(|_| denied())?].split_at_checked(4).ok_or_else(denied)?;
    match i32::from_ne_bytes([status[0], status[1], status[2], status[3]]) {
        0 => Ok(body.to_vec()),
        e => Err(io::Error::from_raw_os_error(e)),
    }
}

fn exchange(socket: &mut File, question: &[u8], answer: &mut [u8]) -> io::Result<usize> {
    socket.write_all(question)?;
    loop {
        match socket.read(answer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            r => return r,
        }
    }
}

fn is_denied(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EPERM | libc::EACCES))
}

/// `r`, or what the helper answers when the user's own rights were not enough.
fn or_ask<T>(r: io::Result<T>, ask: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    match r {
        Err(e) if is_denied(&e) && HELPER.get().is_some() => ask(),
        r => r,
    }
}

/// `/proc/PID/io` of a process whose file can't be read directly.
pub fn io(pid: i32) -> Option<String> {
    ask(Op::Io, pid, 0, 0, &[]).ok().map(crate::util::lossy)
}

/// Path of a process's program file, " (deleted)" included.
pub fn exe(pid: i32) -> io::Result<PathBuf> {
    or_ask(std::fs::read_link(format!("/proc/{pid}/exe")), || ask(Op::Exe, pid, 0, 0, &[]).map(|b| PathBuf::from(std::ffi::OsStr::from_bytes(&b))))
}

/// The user namespace of a process, as "user:[4026531837]".
pub fn user_ns(pid: i32) -> io::Result<PathBuf> {
    or_ask(std::fs::read_link(format!("/proc/{pid}/ns/user")), || ask(Op::UserNs, pid, 0, 0, &[]).map(|b| PathBuf::from(std::ffi::OsStr::from_bytes(&b))))
}

/// The kernel function a thread sleeps in; empty when it runs or it may not be read.
pub fn wchan(pid: i32, tid: i32) -> String {
    // Anyone may read the file, but it says "0" to those who lack the right.
    let own = crate::util::read_lossy(format!("/proc/{pid}/task/{tid}/wchan"));
    let hidden = |w: &Option<String>| w.as_deref().is_none_or(|w| w.is_empty() || w == "0");
    let w = if hidden(&own) { ask(Op::Wchan, pid, tid, 0, &[]).ok().map(crate::util::lossy) } else { own };
    if hidden(&w) { String::new() } else { w.unwrap_or_default() }
}

/// What a thread waits for.
pub fn call(pid: i32, tid: i32) -> io::Result<Call> {
    or_ask(Call::read(pid, tid), || ask(Op::Call, pid, tid, 0, &[]).and_then(|b| Call::from_bytes(&b).ok_or_else(|| io::ErrorKind::InvalidData.into())))
}

pub fn set_nice(tid: i32, nice: i32) -> io::Result<()> {
    or_ask(sys::set_nice(tid, nice), || ask(Op::Nice, tid, nice, 0, &[]).map(drop))
}

pub fn set_scheduler(tid: i32, policy: u32, prio: i32) -> io::Result<()> {
    or_ask(sys::set_scheduler(tid, policy, prio), || ask(Op::Scheduler, tid, policy as i32, prio, &[]).map(drop))
}

pub fn set_affinity(tid: i32, cpus: &[usize]) -> io::Result<()> {
    or_ask(sys::set_affinity(tid, cpus), || {
        let mut mask = [0u8; MASK];
        for &c in cpus.iter().filter(|c| **c < MASK * 8) {
            mask[c / 8] |= 1 << (c % 8);
        }
        ask(Op::Affinity, tid, 0, 0, &mask).map(drop)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(op: u8, pid: i32, a: i32, b: i32, mask: &[u8]) -> Vec<u8> {
        [&[op][..], &pid.to_ne_bytes(), &a.to_ne_bytes(), &b.to_ne_bytes(), mask].concat()
    }

    #[test]
    fn only_known_requests_are_answered() {
        let me = std::process::id() as i32;
        let errno = |m: &[u8]| answer(m).unwrap_err().raw_os_error();
        assert_eq!(errno(&[]), Some(libc::EINVAL));
        assert_eq!(errno(&[Op::Io as u8, 1]), Some(libc::EINVAL), "cut off");
        assert_eq!(errno(&message(Op::ALL.len() as u8, me, 0, 0, &[])), Some(libc::EINVAL));
        assert_eq!(errno(&message(Op::Io as u8, -1, 0, 0, &[])), Some(libc::EINVAL));
        assert_eq!(errno(&message(Op::Exe as u8, i32::MAX, 0, 0, &[])), Some(libc::ENOENT));
        assert!(answer(&message(Op::Io as u8, me, 0, 0, &[])).unwrap().starts_with(b"rchar:"));
        let exe = answer(&message(Op::Exe as u8, me, 0, 0, &[])).unwrap();
        assert_eq!(std::env::current_exe().unwrap().as_os_str().as_bytes(), exe);
    }

    #[test]
    fn changes_only_the_users_own_programs() {
        let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id() as i32;
        let cpus = std::fs::read_to_string("/proc/self/status").unwrap().lines().find_map(|l| l.strip_prefix("Cpus_allowed_list:").map(|v| v.trim().to_string())).unwrap();
        let first: usize = cpus.split([',', '-']).next().unwrap().parse().unwrap();
        let mut mask = [0u8; MASK];
        mask[first / 8] |= 1 << (first % 8);
        let results = [
            answer(&message(Op::Nice as u8, pid, 11, 0, &[])).is_ok(),
            answer(&message(Op::Scheduler as u8, pid, sys::SCHED_IDLE as i32, 0, &[])).is_ok(),
            answer(&message(Op::Affinity as u8, pid, 0, 0, &mask)).is_ok(),
        ];
        let stat = crate::parse::proc::parse_pid_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap()).unwrap();
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(results, [true; 3]);
        assert_eq!((stat.nice, stat.policy), (11, sys::SCHED_IDLE));
        assert!(status.contains(&format!("Cpus_allowed_list:\t{first}\n")), "{status}");
        // Somebody else's: init belongs to root, and nobody else is root here.
        if sys::uid() != 0 {
            for op in [Op::Nice, Op::Scheduler, Op::Affinity] {
                assert_eq!(answer(&message(op as u8, 1, 5, 0, &mask)).unwrap_err().raw_os_error(), Some(libc::EPERM));
            }
        }
        assert!(!is_own(i32::MAX));
    }
}
