//! Analyze wait chain: which processes and threads a process is blocked on.
//!
//! Linux has no single wait-chain API, so this puts together the waits the kernel does show:
//! mutexes and thread joins (futex arguments), file locks (/proc/locks), pipes, and waiting for a
//! child process. Reading another process's futex needs the same rights as a debugger, which
//! `privsep` has.

use crate::parse::proc::parse_pid_stat;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;

/// A process, or one thread of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub pid: i32,
    pub tid: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wait {
    /// The waiting thread.
    pub tid: i32,
    pub on: Target,
    pub why: String,
}

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub pid: i32,
    pub tid: Option<i32>,
    pub name: String,
    pub starttime: u64,
    /// Why the parent node waits for this one (empty for the root).
    pub why: String,
    /// This node is already above itself in the chain.
    pub cycle: bool,
    pub children: Vec<Node>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub root: Node,
    /// (thread, what it is doing)
    pub threads: Vec<(String, String)>,
    /// The kernel did not let us read what the threads wait on, so mutexes and pipes are missing.
    pub limited: bool,
}

impl Node {
    pub fn has_cycle(&self) -> bool {
        self.cycle || self.children.iter().any(Node::has_cycle)
    }

    /// The tree as indented text, for Copy.
    pub fn text(&self, depth: usize) -> String {
        let mut s = format!("{}{}", "    ".repeat(depth), self.label());
        for c in &self.children {
            s.push('\n');
            s.push_str(&c.text(depth + 1));
        }
        s
    }

    pub fn label(&self) -> String {
        let thread = self.tid.map(|t| format!(", thread {t}")).unwrap_or_default();
        let why = if self.why.is_empty() { String::new() } else { format!(": {}", self.why) };
        let cycle = if self.cycle { " (already in this chain: possible deadlock)" } else { "" };
        format!("{} (PID {}{thread}){why}{cycle}", self.name, self.pid)
    }
}

const MAX_DEPTH: usize = 16;
const MAX_NODES: usize = 200;

/// Follow waits from `at`. `waits` lists what the threads of a process wait on.
fn build(at: Target, why: String, path: &mut Vec<Target>, left: &mut usize, waits: &mut dyn FnMut(i32) -> Vec<Wait>) -> Node {
    let mut node = Node { pid: at.pid, tid: at.tid, why, cycle: path.contains(&at), ..Default::default() };
    if node.cycle || path.len() >= MAX_DEPTH {
        return node;
    }
    path.push(at);
    let mut seen = HashSet::new();
    for w in waits(at.pid) {
        if at.tid.is_some_and(|t| t != w.tid) || !seen.insert((w.on, w.why.clone())) {
            continue;
        }
        if *left == 0 {
            break;
        }
        *left -= 1;
        node.children.push(build(w.on, w.why, path, left, waits));
    }
    path.pop();
    node
}

/// One line of /proc/locks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lock {
    /// Lock number; a waiter shares it with the holder it waits for.
    pub id: u64,
    pub blocked: bool,
    pub pid: i32,
    pub inode: u64,
}

pub fn parse_locks(s: &str) -> Vec<Lock> {
    s.lines()
        .filter_map(|l| {
            let mut t = l.split_whitespace().peekable();
            let id = t.next()?.strip_suffix(':')?.parse().ok()?;
            let blocked = t.next_if_eq(&"->").is_some();
            // kind, mode, type, then the pid and "major:minor:inode".
            let pid = t.nth(3)?.parse().ok()?;
            let inode = t.next()?.rsplit(':').next()?.parse().ok()?;
            Some(Lock { id, blocked, pid, inode })
        })
        .collect()
}

/// /proc/<pid>/task/<tid>/syscall: the number and arguments of the call a blocked thread is in.
pub fn parse_syscall(s: &str) -> Option<(libc::c_long, [u64; 6])> {
    let mut t = s.split_whitespace();
    let nr: libc::c_long = t.next()?.parse().ok().filter(|n| *n >= 0)?;
    let mut a = [0; 6];
    for x in &mut a {
        *x = u64::from_str_radix(t.next()?.strip_prefix("0x")?, 16).ok()?;
    }
    Some((nr, a))
}

const FUTEX_PRIVATE: u64 = 128;
const FUTEX_WAIT: u64 = 0;
const FUTEX_WAIT_BITSET: u64 = 9;
const FUTEX_LOCK_PI: [u64; 2] = [6, 13];
const FUTEX_TID_MASK: u32 = 0x3fff_ffff;

/// What a futex wait is for: a held glibc mutex, or a thread being joined.
/// `words` are the first three 32-bit words at the futex address.
fn futex_owner(op: u64, val: u64, words: [u32; 3], is_thread: &dyn Fn(i32) -> bool) -> Option<Call> {
    let cmd = op & 0x7f;
    if FUTEX_LOCK_PI.contains(&cmd) {
        let t = (words[0] & FUTEX_TID_MASK) as i32;
        return is_thread(t).then_some(Call::Mutex(t));
    }
    if cmd != FUTEX_WAIT && cmd != FUTEX_WAIT_BITSET {
        return None;
    }
    // pthread_join waits (never "private") for the thread's own id to be cleared.
    if op & FUTEX_PRIVATE == 0 && words[0] as u64 == val & 0xffff_ffff && is_thread(words[0] as i32) {
        return Some(Call::Join(words[0] as i32));
    }
    // pthread_mutex_t: lock word (2 = locked with waiters), recursion count, owner thread id.
    (words[0] == 2 && val == 2 && is_thread(words[2] as i32)).then_some(Call::Mutex(words[2] as i32))
}

/// The system call a thread waits in, as far as it tells whom the thread waits for. Nothing else of what the
/// kernel shows (registers, memory) leaves the helper process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    /// Waiting for a child process: this one, or any when it is not above 0.
    Child(i32),
    Read(i32),
    Write(i32),
    /// A mutex that this thread holds.
    Mutex(i32),
    /// The end of this thread.
    Join(i32),
    Other,
}

impl Call {
    pub fn read(pid: i32, tid: i32) -> std::io::Result<Call> {
        let Some((nr, a)) = parse_syscall(&std::fs::read_to_string(format!("/proc/{pid}/task/{tid}/syscall"))?) else { return Ok(Call::Other) };
        let same_process = |tid: i32| tid > 0 && Path::new(&format!("/proc/{pid}/task/{tid}")).exists();
        Ok(match nr {
            libc::SYS_wait4 => Call::Child(a[0] as i32),
            libc::SYS_waitid if a[0] == libc::P_PID as u64 => Call::Child(a[1] as i32),
            libc::SYS_waitid => Call::Child(-1),
            libc::SYS_read => Call::Read(a[0] as i32),
            libc::SYS_write => Call::Write(a[0] as i32),
            libc::SYS_futex => read_words(pid, a[0]).and_then(|w| futex_owner(a[1], a[2], w, &same_process)).unwrap_or(Call::Other),
            _ => Call::Other,
        })
    }

    pub fn to_bytes(self) -> Vec<u8> {
        let (kind, n) = match self {
            Call::Child(n) => (0, n),
            Call::Read(n) => (1, n),
            Call::Write(n) => (2, n),
            Call::Mutex(n) => (3, n),
            Call::Join(n) => (4, n),
            Call::Other => (5, 0),
        };
        [&[kind][..], &n.to_ne_bytes()].concat()
    }

    pub fn from_bytes(b: &[u8]) -> Option<Call> {
        let (kind, n) = b.split_first()?;
        let n = i32::from_ne_bytes(n.try_into().ok()?);
        Some(match kind {
            0 => Call::Child(n),
            1 => Call::Read(n),
            2 => Call::Write(n),
            3 => Call::Mutex(n),
            4 => Call::Join(n),
            5 => Call::Other,
            _ => return None,
        })
    }
}

struct Thread {
    tid: i32,
    name: String,
    state: char,
    wchan: String,
    /// None when it may not be read.
    call: Option<Call>,
}

fn read(p: String) -> Option<String> {
    crate::util::read_lossy(p)
}

fn threads(pid: i32) -> Vec<Thread> {
    let Ok(rd) = std::fs::read_dir(format!("/proc/{pid}/task")) else { return vec![] };
    let mut tids: Vec<i32> = rd.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect();
    tids.sort_unstable();
    tids.into_iter()
        .take(1000)
        .filter_map(|tid| {
            let base = format!("/proc/{pid}/task/{tid}");
            let st = parse_pid_stat(&read(format!("{base}/stat"))?)?;
            Some(Thread {
                tid,
                name: st.comm,
                state: st.state,
                wchan: crate::privsep::wchan(pid, tid),
                call: crate::privsep::call(pid, tid).ok(),
            })
        })
        .collect()
}

/// Processes that hold each end of a pipe, by pipe inode.
#[derive(Default)]
struct PipeEnds {
    writers: Vec<i32>,
    readers: Vec<i32>,
}

fn pipe_inode(link: &Path) -> Option<u64> {
    link.to_str()?.strip_prefix("pipe:[")?.strip_suffix(']')?.parse().ok()
}

fn scan_pipes() -> HashMap<u64, PipeEnds> {
    let mut m: HashMap<u64, PipeEnds> = HashMap::new();
    for pid in crate::collect::process::list_pids(Path::new("/proc")) {
        let Ok(rd) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { continue };
        for e in rd.flatten() {
            let Some(ino) = std::fs::read_link(e.path()).ok().and_then(|l| pipe_inode(&l)) else { continue };
            // The link's own permission bits show how the file was opened.
            let Ok(mode) = std::fs::symlink_metadata(e.path()).map(|m| m.mode()) else { continue };
            let ends = m.entry(ino).or_default();
            for (bit, v) in [(0o200, &mut ends.writers), (0o400, &mut ends.readers)] {
                if mode & bit != 0 && v.last() != Some(&pid) {
                    v.push(pid);
                }
            }
        }
    }
    m
}

/// Everything read once per analysis, however long the chain gets.
struct Scan {
    children: HashMap<i32, Vec<i32>>,
    locks: Vec<Lock>,
    pipes: Option<HashMap<u64, PipeEnds>>,
}

impl Scan {
    fn new() -> Scan {
        let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
        for pid in crate::collect::process::list_pids(Path::new("/proc")) {
            if let Some(st) = read(format!("/proc/{pid}/stat")).and_then(|s| parse_pid_stat(&s)).filter(|s| s.state != 'Z') {
                children.entry(st.ppid).or_default().push(pid);
            }
        }
        Scan { children, locks: parse_locks(&read("/proc/locks".into()).unwrap_or_default()), pipes: None }
    }

    fn waits(&mut self, pid: i32) -> Vec<Wait> {
        let ths = threads(pid);
        let mut out = Vec::new();
        for t in ths.iter().filter(|t| matches!(t.state, 'S' | 'D')) {
            self.thread_waits(pid, t, &mut out);
        }
        for w in self.locks.iter().filter(|l| l.blocked && l.pid == pid) {
            let tid = ths.iter().find(|t| t.wchan.contains("lock_inode")).map_or(pid, |t| t.tid);
            let file = open_file_by_inode(pid, w.inode).map_or_else(|| "a file".to_string(), |p| p.display().to_string());
            for h in self.locks.iter().filter(|h| h.id == w.id && !h.blocked && h.pid > 0) {
                out.push(Wait { tid, on: Target { pid: h.pid, tid: None }, why: format!("waiting for its lock on {file}") });
            }
        }
        out
    }

    fn thread_waits(&mut self, pid: i32, t: &Thread, out: &mut Vec<Wait>) {
        let mut push = |on: Target, why: &str| out.push(Wait { tid: t.tid, on, why: why.to_string() });
        let call = match t.call {
            None if t.wchan == "do_wait" => Call::Child(-1),
            c => c.unwrap_or(Call::Other),
        };
        match call {
            Call::Child(only) => {
                for &c in self.children.get(&pid).into_iter().flatten().filter(|c| only <= 0 || only == **c) {
                    push(Target { pid: c, tid: None }, "waiting for this child process to end");
                }
            }
            Call::Mutex(tid) => push(Target { pid, tid: Some(tid) }, "waiting for a mutex it holds"),
            Call::Join(tid) => push(Target { pid, tid: Some(tid) }, "waiting for this thread to finish"),
            Call::Read(fd) | Call::Write(fd) => {
                let Some(ino) = std::fs::read_link(format!("/proc/{pid}/fd/{fd}")).ok().and_then(|l| pipe_inode(&l)) else { return };
                let Some(ends) = self.pipes.get_or_insert_with(scan_pipes).get(&ino) else { return };
                let (others, why) = match call {
                    Call::Read(_) => (&ends.writers, "waiting for it to write to a pipe"),
                    _ => (&ends.readers, "waiting for it to read from a full pipe"),
                };
                for &p in others.iter().filter(|p| **p != pid) {
                    push(Target { pid: p, tid: None }, why);
                }
            }
            Call::Other => {}
        }
    }
}

fn read_words(pid: i32, addr: u64) -> Option<[u32; 3]> {
    let mut b = [0u8; 12];
    std::fs::File::open(format!("/proc/{pid}/mem")).ok()?.read_exact_at(&mut b, addr).ok()?;
    let w = |i: usize| u32::from_ne_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    Some([w(0), w(4), w(8)])
}

fn open_file_by_inode(pid: i32, inode: u64) -> Option<std::path::PathBuf> {
    let rd = std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    let e = rd.flatten().find(|e| std::fs::metadata(e.path()).is_ok_and(|m| m.ino() == inode))?;
    std::fs::read_link(e.path()).ok()
}

/// Look up the wait chain of `pid`.
pub fn analyze(pid: i32) -> Report {
    let ths = threads(pid);
    let mut scan = Scan::new();
    let mut cache: HashMap<i32, Vec<Wait>> = HashMap::new();
    let mut waits = |p: i32| cache.entry(p).or_insert_with(|| scan.waits(p)).clone();
    let mut root = build(Target { pid, tid: None }, String::new(), &mut Vec::new(), &mut { MAX_NODES }, &mut waits);
    fill_names(&mut root);
    Report {
        root,
        limited: !ths.is_empty() && ths.iter().all(|t| t.call.is_none()),
        threads: ths
            .iter()
            .map(|t| {
                let state = crate::ui::details::status_text(t.state);
                let at = if t.wchan.is_empty() { String::new() } else { format!(", waiting in {}", t.wchan) };
                (format!("Thread {} ({})", t.tid, t.name), format!("{state}{at}"))
            })
            .collect(),
    }
}

fn fill_names(n: &mut Node) {
    if let Some(st) = read(format!("/proc/{}/stat", n.pid)).and_then(|s| parse_pid_stat(&s)) {
        n.name = st.comm;
        n.starttime = st.starttime;
    }
    if n.name.is_empty() {
        n.name = "(ended)".into();
    }
    n.children.iter_mut().for_each(fill_names);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn p(pid: i32) -> Target {
        Target { pid, tid: None }
    }

    /// Analyze until `ok`, for up to 5 s (the other side needs a moment to block).
    fn until(pid: i32, ok: impl Fn(&Report) -> bool) -> Report {
        let t = Instant::now();
        loop {
            let r = analyze(pid);
            if ok(&r) || t.elapsed() > Duration::from_secs(5) {
                return r;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn chains_and_cycles() {
        // 1 -> 2 -> 3 -> 1, and thread 11 of process 1 also waits for 4.
        let w = |tid, on, why: &str| Wait { tid, on, why: why.into() };
        let mut waits = |pid| match pid {
            1 => vec![w(1, p(2), "a"), w(1, p(2), "a"), w(11, p(4), "b")],
            2 => vec![w(2, p(3), "c")],
            3 => vec![w(3, p(1), "d")],
            _ => vec![],
        };
        let n = build(p(1), String::new(), &mut vec![], &mut 200, &mut waits);
        assert_eq!(n.children.iter().map(|c| c.pid).collect::<Vec<_>>(), [2, 4], "the same wait is listed once");
        let back = &n.children[0].children[0].children[0];
        assert!(back.pid == 1 && back.cycle && back.children.is_empty());
        assert!(n.has_cycle() && !n.children[1].has_cycle());
        assert_eq!(n.text(0).lines().count(), 5);
    }

    #[test]
    fn a_thread_target_follows_only_that_thread() {
        let mut waits = |_| vec![Wait { tid: 5, on: Target { pid: 1, tid: Some(6) }, why: "m".into() }, Wait { tid: 6, on: Target { pid: 1, tid: Some(5) }, why: "m".into() }];
        let n = build(Target { pid: 1, tid: Some(5) }, String::new(), &mut vec![], &mut 200, &mut waits);
        assert_eq!(n.children.len(), 1);
        assert_eq!(n.children[0].tid, Some(6));
        assert!(n.children[0].children[0].cycle);
    }

    #[test]
    fn parses_locks_and_syscalls() {
        let l = parse_locks("1: POSIX  ADVISORY  WRITE 100 08:01:42 0 EOF\n1: -> POSIX  ADVISORY  WRITE 200 08:01:42 0 EOF\n2: OFDLCK ADVISORY  READ -1 00:06:7 0 0\nbad\n");
        assert_eq!(l.len(), 3);
        assert_eq!(l[0], Lock { id: 1, blocked: false, pid: 100, inode: 42 });
        assert_eq!(l[1], Lock { id: 1, blocked: true, pid: 200, inode: 42 });
        assert_eq!(parse_syscall("0 0x3 0x7f 0x10 0x0 0x0 0x0 0x7ffd 0x7f00\n"), Some((0, [3, 0x7f, 16, 0, 0, 0])));
        assert_eq!(parse_syscall("running\n"), None);
        assert_eq!(parse_syscall("-1 0x7ffd 0x7f00\n"), None);
    }

    #[test]
    fn futex_words() {
        let th = |t: i32| t == 77;
        assert_eq!(futex_owner(128, 2, [2, 1, 77], &th), Some(Call::Mutex(77)));
        assert!(futex_owner(128, 2, [2, 1, 78], &th).is_none(), "owner is not a thread");
        assert!(futex_owner(128 | 9, 0, [0, 0, 77], &th).is_none(), "condition variable");
        assert_eq!(futex_owner(6 | 128, 0, [0x8000_0000 | 77, 0, 0], &th), Some(Call::Mutex(77)));
        assert_eq!(futex_owner(9 | 256, 77, [77, 0, 0], &th), Some(Call::Join(77)));
        for c in [Call::Child(-1), Call::Read(3), Call::Write(4), Call::Mutex(5), Call::Join(6), Call::Other] {
            assert_eq!(Call::from_bytes(&c.to_bytes()), Some(c));
        }
        assert_eq!((Call::from_bytes(&[]), Call::from_bytes(&[9, 0, 0, 0, 0])), (None, None));
    }

    #[test]
    fn sees_a_child_and_a_pipe() {
        // The shell waits for `sleep`; `cat` waits for the shell and its child to write.
        let mut sh = Command::new("sh").args(["-c", "sleep 30; true"]).stdout(Stdio::piped()).spawn().unwrap();
        let mut cat = Command::new("cat").stdin(sh.stdout.take().unwrap()).stdout(Stdio::null()).spawn().unwrap();
        let (shell, reader) = (sh.id() as i32, cat.id() as i32);
        let r = until(shell, |r| r.root.children.first().is_some_and(|c| c.name == "sleep"));
        let c = until(reader, |r| r.limited || !r.root.children.is_empty());
        let sleep = r.root.children.first().map(|c| c.pid);
        for pid in sleep.into_iter().chain([shell, reader]) {
            let _ = crate::sys::kill(pid, libc::SIGKILL);
        }
        let _ = (sh.wait(), cat.wait());
        assert_eq!(r.root.children[0].name, "sleep");
        assert_eq!(r.root.name, "sh");
        if !c.limited {
            let of_shell = c.root.children.iter().find(|n| n.pid == shell).expect("the shell holds the pipe");
            assert!(of_shell.why.contains("pipe"));
            assert_eq!(of_shell.children[0].name, "sleep");
        }
    }

    #[test]
    fn sees_a_file_lock() {
        if crate::util::which("flock").is_none() {
            return;
        }
        let f = tempfile::NamedTempFile::new().unwrap();
        let flock = |secs: &str| Command::new("flock").args(["-F"]).arg(f.path()).args(["sleep", secs]).spawn().unwrap();
        let mut a = flock("30");
        let locks = || parse_locks(&std::fs::read_to_string("/proc/locks").unwrap_or_default());
        let t = Instant::now();
        while !locks().iter().any(|l| l.pid == a.id() as i32) && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let listed = locks().iter().any(|l| l.pid == a.id() as i32);
        let mut b = flock("30");
        let r = listed.then(|| until(b.id() as i32, |r| !r.root.children.is_empty()));
        let _ = (a.kill(), b.kill(), a.wait(), b.wait());
        // Some sandboxes hide /proc/locks.
        if let Some(r) = r {
            assert_eq!(r.root.children[0].pid, a.id() as i32);
            assert!(r.root.children[0].why.contains(&f.path().display().to_string()), "{}", r.root.children[0].why);
        }
    }
}
