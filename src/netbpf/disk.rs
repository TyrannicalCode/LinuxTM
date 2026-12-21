//! Per-process disk time: how long each process's requests kept each disk busy.
//!
//! The time of a request runs from `block:block_rq_issue` to `block:block_rq_complete`. The
//! process that issues it is often not the one that wants it: files are written to memory first,
//! and a kernel worker sends them to the disk later. So the process that last wrote to a file is
//! remembered from `writeback:writeback_dirty_folio`, and `writeback:writeback_single_inode*` tell
//! which file a worker is busy with. A request that waits in an I/O scheduler may be issued by yet
//! another worker, so its owner is noted when it enters the queue (`block:block_rq_insert`).
//!
//! Maps (all sizes in bytes):
//! - `owners`: file {bdi name 16, inode 8} -> process id 4
//! - `current`: kernel thread id 4 -> the file it writes back 24
//! - `requests`: {device 8, sector 8} -> {issue time 8 (0 = still queued), process id 8}
//! - `usage`: {process id 4, device 4} -> nanoseconds 8

use super::*;
use std::collections::BTreeSet;
use std::fmt::Write;

const FILE: usize = 24;

/// Tracepoint field offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rq {
    dev: i16,
    sector: i16,
    nr_sector: i16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inode {
    name: i16,
    ino: i16,
}

fn rq_fields(format: &str) -> io::Result<Rq> {
    let f = |n| field_offset(format, n).ok_or_else(|| io::Error::other(format!("block tracepoint has no field {n}")));
    Ok(Rq { dev: f("dev")?, sector: f("sector")?, nr_sector: f("nr_sector")? })
}

fn inode_fields(format: &str) -> io::Result<Inode> {
    let f = |n| field_offset(format, n).ok_or_else(|| io::Error::other(format!("writeback tracepoint has no field {n}")));
    Ok(Inode { name: f("name")?, ino: f("ino")? })
}

/// Raw fds of the maps, for the programs.
#[derive(Clone, Copy)]
struct Fds {
    owners: i32,
    current: i32,
    requests: i32,
    usage: i32,
}

fn end(a: &mut Asm) -> Vec<u64> {
    a.label("out").mov_imm(R0, 0).exit();
    a.finish()
}

/// Copy the file identity from the tracepoint record (r6) to `fp + at`.
fn load_file(a: &mut Asm, f: Inode, at: i16) {
    for (from, to) in [(f.name, at), (f.name + 8, at + 8), (f.ino, at + 16)] {
        a.ldx(8, R1, R6, from).stx_dw(R10, to, R1);
    }
}

/// r7 = the process the current thread works for: the last writer of the file it writes back,
/// or its own process. Uses `fp - 4`.
fn load_owner(a: &mut Asm, m: Fds) {
    a.call(HELPER_GET_PID_TGID)
        .stx_w(R10, -4, R0)
        .mov_reg(R7, R0)
        .rsh_imm(R7, 32)
        .map_call(HELPER_MAP_LOOKUP, m.current, -4)
        .jmp(Jmp::Eq, R0, 0, "owned")
        .mov_reg(R2, R0)
        .ld_map(R1, m.owners)
        .call(HELPER_MAP_LOOKUP)
        .jmp(Jmp::Eq, R0, 0, "owned")
        .ldx(4, R7, R0, 0)
        .label("owned");
}

/// Copy {device, sector} to `fp - 24`; requests without sectors (cache flushes) are left out, as
/// the kernel's own active time leaves them out.
fn load_request(a: &mut Asm, f: Rq) {
    a.ldx(4, R1, R6, f.nr_sector)
        .jmp(Jmp::Eq, R1, 0, "out")
        .ldx(4, R1, R6, f.dev)
        .stx_dw(R10, -24, R1)
        .ldx(8, R1, R6, f.sector)
        .stx_dw(R10, -16, R1);
}

/// A process wrote to a file: remember it, unless this is the writeback worker itself.
fn dirty(f: Inode, m: Fds) -> Vec<u64> {
    let mut a = Asm::new();
    a.mov_reg(R6, R1)
        .call(HELPER_GET_PID_TGID)
        .stx_w(R10, -4, R0)
        .rsh_imm(R0, 32)
        .stx_w(R10, -8, R0)
        .map_call(HELPER_MAP_LOOKUP, m.current, -4)
        .jmp(Jmp::Ne, R0, 0, "out");
    load_file(&mut a, f, -32);
    a.map_update(m.owners, -32, -8, BPF_ANY);
    end(&mut a)
}

fn writeback_start(f: Inode, m: Fds) -> Vec<u64> {
    let mut a = Asm::new();
    a.mov_reg(R6, R1).call(HELPER_GET_PID_TGID).stx_w(R10, -4, R0);
    load_file(&mut a, f, -32);
    a.map_update(m.current, -4, -32, BPF_ANY);
    end(&mut a)
}

fn writeback_end(m: Fds) -> Vec<u64> {
    let mut a = Asm::new();
    a.call(HELPER_GET_PID_TGID).stx_w(R10, -4, R0).map_call(HELPER_MAP_DELETE, m.current, -4);
    end(&mut a)
}

fn insert(f: Rq, m: Fds) -> Vec<u64> {
    let mut a = Asm::new();
    a.mov_reg(R6, R1);
    load_request(&mut a, f);
    // A request that was issued before is being retried by a worker: keep its owner.
    a.map_call(HELPER_MAP_LOOKUP, m.requests, -24).jmp(Jmp::Eq, R0, 0, "new").ldx(8, R1, R0, 0).jmp(Jmp::Ne, R1, 0, "out").label("new");
    load_owner(&mut a, m);
    a.st_dw(R10, -40, 0).stx_dw(R10, -32, R7).map_update(m.requests, -24, -40, BPF_ANY);
    end(&mut a)
}

fn issue(f: Rq, m: Fds) -> Vec<u64> {
    let mut a = Asm::new();
    a.mov_reg(R6, R1);
    load_request(&mut a, f);
    a.call(HELPER_KTIME_GET_NS)
        .stx_dw(R10, -40, R0)
        .mov_reg(R8, R0)
        .map_call(HELPER_MAP_LOOKUP, m.requests, -24)
        .jmp(Jmp::Eq, R0, 0, "direct")
        .stx_dw(R0, 0, R8)
        .jmp(Jmp::Ne, R0, 0, "out")
        .label("direct");
    load_owner(&mut a, m);
    a.stx_dw(R10, -32, R7).map_update(m.requests, -24, -40, BPF_ANY);
    end(&mut a)
}

fn complete(f: Rq, m: Fds) -> Vec<u64> {
    let mut a = Asm::new();
    a.mov_reg(R6, R1);
    load_request(&mut a, f);
    a.map_call(HELPER_MAP_LOOKUP, m.requests, -24)
        .jmp(Jmp::Eq, R0, 0, "out")
        .ldx(8, R7, R0, 0)
        .ldx(8, R1, R0, 8)
        .stx_w(R10, -32, R1)
        .ldx(4, R1, R6, f.dev)
        .stx_w(R10, -28, R1)
        .map_call(HELPER_MAP_DELETE, m.requests, -24)
        .jmp(Jmp::Eq, R7, 0, "out")
        .call(HELPER_KTIME_GET_NS)
        .sub_reg(R0, R7)
        .mov_reg(R7, R0)
        .map_call(HELPER_MAP_LOOKUP, m.usage, -32)
        .jmp(Jmp::Ne, R0, 0, "add")
        .st_dw(R10, -40, 0)
        .map_update(m.usage, -32, -40, BPF_NOEXIST)
        .map_call(HELPER_MAP_LOOKUP, m.usage, -32)
        .jmp(Jmp::Eq, R0, 0, "out")
        .label("add")
        .xadd_dw(R0, 0, R7);
    end(&mut a)
}

/// Disk time of one process on one disk since the helper started.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DiskTime {
    pub tgid: u32,
    /// Kernel device number: major << 20 | minor.
    pub dev: u32,
    pub ns: u64,
}

pub struct DiskTracker {
    usage: OwnedFd,
    _maps: Vec<OwnedFd>,
    _progs: Vec<OwnedFd>,
    _links: Vec<OwnedFd>,
}

impl DiskTracker {
    pub fn open(tracefs_fallback: &Path) -> io::Result<DiskTracker> {
        let Some((tfs, mounted)) = find_tracefs(tracefs_fallback, "block/block_rq_issue") else {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "kernel has no block tracepoints"));
        };
        let r = Self::attach(&tfs);
        if mounted {
            raw::umount_detach(&tfs);
            let _ = std::fs::remove_dir(&tfs);
        }
        r
    }

    fn attach(tfs: &Path) -> io::Result<DiskTracker> {
        // LRU maps: entries that are never cleaned up (merged requests, idle files) make room by age.
        let owners = raw::map_create(raw::BPF_MAP_TYPE_LRU_HASH, FILE as u32, 4, 32768)?;
        let current = raw::map_create(raw::BPF_MAP_TYPE_LRU_HASH, 4, FILE as u32, 4096)?;
        let requests = raw::map_create(raw::BPF_MAP_TYPE_LRU_HASH, 16, 16, 16384)?;
        let usage = raw::map_create(raw::BPF_MAP_TYPE_HASH, 8, 8, 16384)?;
        let m = Fds { owners: owners.as_raw_fd(), current: current.as_raw_fd(), requests: requests.as_raw_fd(), usage: usage.as_raw_fd() };
        // The event was called writeback_dirty_page before kernel 5.16.
        let (dirty_event, dirty_tp) = match tracepoint(tfs, "writeback/writeback_dirty_folio") {
            Ok(t) => ("dirty_folio", t),
            Err(_) => ("dirty_page", tracepoint(tfs, "writeback/writeback_dirty_page")?),
        };
        let start = tracepoint(tfs, "writeback/writeback_single_inode_start")?;
        let stop = tracepoint(tfs, "writeback/writeback_single_inode")?;
        let ins = tracepoint(tfs, "block/block_rq_insert")?;
        let iss = tracepoint(tfs, "block/block_rq_issue")?;
        let com = tracepoint(tfs, "block/block_rq_complete")?;
        let programs = [
            (dirty_event, dirty_tp.1, dirty(inode_fields(&dirty_tp.0)?, m)),
            ("wb_end", stop.1, writeback_end(m)),
            ("wb_start", start.1, writeback_start(inode_fields(&start.0)?, m)),
            ("rq_complete", com.1, complete(rq_fields(&com.0)?, m)),
            ("rq_issue", iss.1, issue(rq_fields(&iss.0)?, m)),
            ("rq_insert", ins.1, insert(rq_fields(&ins.0)?, m)),
        ];
        let (mut progs, mut links) = (Vec::new(), Vec::new());
        for (name, id, insns) in programs {
            let p = raw::prog_load(raw::BPF_PROG_TYPE_TRACEPOINT, &insns, 0, &format!("ltm_{name}")).map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
            links.push(raw::perf_attach(raw::PERF_TYPE_TRACEPOINT, id, None, p.as_raw_fd())?);
            progs.push(p);
        }
        Ok(DiskTracker { usage, _maps: vec![owners, current, requests], _progs: progs, _links: links })
    }

    pub fn read(&self) -> Vec<DiskTime> {
        map_entries::<8, 8>(&self.usage)
            .into_iter()
            .map(|(k, v)| DiskTime {
                tgid: u32::from_ne_bytes(k[0..4].try_into().unwrap()),
                dev: u32::from_ne_bytes(k[4..8].try_into().unwrap()),
                ns: u64::from_ne_bytes(v),
            })
            .collect()
    }

    /// Drop entries of processes that no longer exist.
    pub fn prune(&self, times: &[DiskTime], alive: &HashSet<u32>) {
        for t in times.iter().filter(|t| !alive.contains(&t.tgid)) {
            let mut k = [0u8; 8];
            k[0..4].copy_from_slice(&t.tgid.to_ne_bytes());
            k[4..8].copy_from_slice(&t.dev.to_ne_bytes());
            let _ = raw::map_delete(self.usage.as_raw_fd(), &k);
        }
    }
}

/// Render the diskstats file the app reads: `t` milliseconds since the helper started, `d` device
/// and its active time in ms (from /proc/diskstats), `p` process, device and its request time in ns.
pub fn render(ms: u128, times: &[DiskTime], proc_diskstats: &str) -> String {
    let mut s = format!("# linuxtm-netd disk 1\nt {ms}\n");
    let devs: BTreeSet<u32> = times.iter().map(|t| t.dev).collect();
    for l in proc_diskstats.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        let (Some(Ok(major)), Some(Ok(minor)), Some(ticks)) = (f.first().map(|v| v.parse::<u32>()), f.get(1).map(|v| v.parse::<u32>()), f.get(12)) else { continue };
        if devs.contains(&(major << 20 | minor)) {
            let _ = writeln!(s, "d {major}:{minor} {ticks}");
        }
    }
    let mut v = times.to_vec();
    v.sort();
    for t in v {
        let _ = writeln!(s, "p {} {}:{} {}", t.tgid, t.dev >> 20, t.dev & 0xfffff, t.ns);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_devices_and_processes() {
        let ds = " 259       0 nvme0n1 1 2 3 4 5 6 7 8 0 1234 10 0 0 0 0 0 0\n   8       0 sda 1 2 3 4 5 6 7 8 0 77 10\n   8       1 sda1 1 2 3 4 5 6 7 8 0 70 10\n";
        let sda = 8 << 20;
        let s = render(1500, &[DiskTime { tgid: 9, dev: 259 << 20, ns: 5 }, DiskTime { tgid: 3, dev: sda, ns: 6 }], ds);
        assert_eq!(s, "# linuxtm-netd disk 1\nt 1500\nd 259:0 1234\nd 8:0 77\np 3 8:0 6\np 9 259:0 5\n");
    }

    #[test]
    fn finds_fields() {
        let f = "\tfield:dev_t dev;\toffset:8;\tsize:4;\tsigned:0;\n\tfield:sector_t sector;\toffset:16;\tsize:8;\tsigned:0;\n\tfield:unsigned int nr_sector;\toffset:24;\tsize:4;\tsigned:0;\n";
        assert_eq!(rq_fields(f).unwrap(), Rq { dev: 8, sector: 16, nr_sector: 24 });
        assert!(inode_fields(f).is_err());
        let f = "\tfield:char name[32];\toffset:8;\tsize:32;\tsigned:0;\n\tfield:ino_t ino;\toffset:40;\tsize:8;\tsigned:0;\n";
        assert_eq!(inode_fields(f).unwrap(), Inode { name: 8, ino: 40 });
    }

    /// End-to-end: needs root, BPF, and a temp directory on a real disk. Skipped otherwise.
    #[test]
    fn credits_late_writes_to_the_writer() {
        let dir = std::env::temp_dir().join(format!("ltm-tfs-disk-{}", std::process::id()));
        let t = match DiskTracker::open(&dir) {
            Ok(t) => t,
            Err(e) if matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported) => {
                eprintln!("skipping: {e}");
                return;
            }
            Err(e) => panic!("{e}"),
        };
        let file = std::env::temp_dir().join(format!("ltm-disk-{}", std::process::id()));
        std::fs::write(&file, vec![7u8; 32 << 20]).unwrap();
        // A separate process asks for the write to disk, so only writeback tracking can credit us.
        let synced = std::process::Command::new("sync").arg("-f").arg(&file).status();
        std::fs::remove_file(&file).unwrap();
        let times = t.read();
        if !synced.is_ok_and(|s| s.success()) || times.is_empty() {
            eprintln!("skipping: no disk behind the temp directory");
            return;
        }
        let me = std::process::id();
        let mine: u64 = times.iter().filter(|d| d.tgid == me).map(|d| d.ns).sum();
        assert!(mine > 0, "own late writes not credited: {times:?}");
        t.prune(&times, &HashSet::from([me]));
        assert!(!t.read().is_empty() && t.read().iter().any(|d| d.tgid == me));
    }
}
