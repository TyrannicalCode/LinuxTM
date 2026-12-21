//! Per-process network byte counter built on a tiny eBPF program (disk time is in `disk`).
//!
//! Used only by the `linuxtm-netd` helper, which runs as root. A hash map keyed by the thread
//! group id (the process id) holds `{ tx: u64, rx: u64 }`. Programs are attached to the
//! `sock:sock_send_length` / `sock:sock_recv_length` tracepoints (kernel 6.4+), or, on older
//! kernels, to kprobes on the TCP/UDP send and receive paths.
//!
//! The programs are about 30 instructions, so they are assembled here directly instead of
//! needing clang and libbpf at build time.

pub mod disk;
pub mod raw;

use std::collections::HashSet;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};

// --- a minimal eBPF assembler ------------------------------------------------------------

const R0: u8 = 0;
const R1: u8 = 1;
const R2: u8 = 2;
const R3: u8 = 3;
const R4: u8 = 4;
const R6: u8 = 6;
const R7: u8 = 7;
const R8: u8 = 8;
const R10: u8 = 10;

/// Encode one 8-byte instruction (little-endian layout as the kernel reads it on this host).
pub fn insn(code: u8, dst: u8, src: u8, off: i16, imm: i32) -> u64 {
    let mut b = [0u8; 8];
    b[0] = code;
    b[1] = (dst & 0x0f) | ((src & 0x0f) << 4);
    b[2..4].copy_from_slice(&off.to_ne_bytes());
    b[4..8].copy_from_slice(&imm.to_ne_bytes());
    u64::from_ne_bytes(b)
}

#[derive(Clone, Copy)]
enum Jmp {
    Eq,
    Ne,
    Sle,
    Set,
}

enum Op {
    I(u64),
    /// conditional jump to label (reg, imm)
    J(Jmp, u8, i32, &'static str),
    Label(&'static str),
    /// ld_imm64 of a map fd (two slots)
    LdMap(u8, i32),
}

struct Asm {
    ops: Vec<Op>,
}

impl Asm {
    fn new() -> Asm {
        Asm { ops: Vec::new() }
    }
    fn i(&mut self, x: u64) -> &mut Self {
        self.ops.push(Op::I(x));
        self
    }
    fn mov_reg(&mut self, dst: u8, src: u8) -> &mut Self {
        self.i(insn(0xbf, dst, src, 0, 0))
    }
    fn mov_imm(&mut self, dst: u8, imm: i32) -> &mut Self {
        self.i(insn(0xb7, dst, 0, 0, imm))
    }
    fn add_imm(&mut self, dst: u8, imm: i32) -> &mut Self {
        self.i(insn(0x07, dst, 0, 0, imm))
    }
    fn lsh_imm(&mut self, dst: u8, imm: i32) -> &mut Self {
        self.i(insn(0x67, dst, 0, 0, imm))
    }
    fn rsh_imm(&mut self, dst: u8, imm: i32) -> &mut Self {
        self.i(insn(0x77, dst, 0, 0, imm))
    }
    fn arsh_imm(&mut self, dst: u8, imm: i32) -> &mut Self {
        self.i(insn(0xc7, dst, 0, 0, imm))
    }
    /// dst = *(size *)(src + off); size 1, 2, 4 or 8
    fn ldx(&mut self, size: u8, dst: u8, src: u8, off: i16) -> &mut Self {
        let sz = match size {
            1 => 0x10,
            2 => 0x08,
            4 => 0x00,
            _ => 0x18,
        };
        self.i(insn(0x61 | sz, dst, src, off, 0))
    }
    /// *(u32 *)(dst + off) = src
    fn stx_w(&mut self, dst: u8, off: i16, src: u8) -> &mut Self {
        self.i(insn(0x63, dst, src, off, 0))
    }
    /// *(u64 *)(dst + off) = src
    fn stx_dw(&mut self, dst: u8, off: i16, src: u8) -> &mut Self {
        self.i(insn(0x7b, dst, src, off, 0))
    }
    fn sub_reg(&mut self, dst: u8, src: u8) -> &mut Self {
        self.i(insn(0x1f, dst, src, 0, 0))
    }
    /// Call a map helper with the key at `fp + key`.
    fn map_call(&mut self, helper: i32, map_fd: i32, key: i16) -> &mut Self {
        self.ld_map(R1, map_fd).mov_reg(R2, R10).add_imm(R2, key as i32).call(helper)
    }
    /// Set the entry with the key at `fp + key` to the value at `fp + value`.
    fn map_update(&mut self, map_fd: i32, key: i16, value: i16, flags: i32) -> &mut Self {
        self.mov_reg(R3, R10).add_imm(R3, value as i32).mov_imm(R4, flags).map_call(HELPER_MAP_UPDATE, map_fd, key)
    }
    /// *(u64 *)(dst + off) = imm
    fn st_dw(&mut self, dst: u8, off: i16, imm: i32) -> &mut Self {
        self.i(insn(0x7a, dst, 0, off, imm))
    }
    /// lock *(u64 *)(dst + off) += src
    fn xadd_dw(&mut self, dst: u8, off: i16, src: u8) -> &mut Self {
        self.i(insn(0xdb, dst, src, off, 0))
    }
    fn call(&mut self, helper: i32) -> &mut Self {
        self.i(insn(0x85, 0, 0, 0, helper))
    }
    fn exit(&mut self) -> &mut Self {
        self.i(insn(0x95, 0, 0, 0, 0))
    }
    fn jmp(&mut self, j: Jmp, reg: u8, imm: i32, to: &'static str) -> &mut Self {
        self.ops.push(Op::J(j, reg, imm, to));
        self
    }
    fn label(&mut self, l: &'static str) -> &mut Self {
        self.ops.push(Op::Label(l));
        self
    }
    fn ld_map(&mut self, dst: u8, map_fd: i32) -> &mut Self {
        self.ops.push(Op::LdMap(dst, map_fd));
        self
    }
    fn finish(&self) -> Vec<u64> {
        // pass 1: label positions in instruction slots
        let mut pos = std::collections::HashMap::new();
        let mut n = 0i32;
        for op in &self.ops {
            match op {
                Op::Label(l) => {
                    pos.insert(*l, n);
                }
                Op::LdMap(..) => n += 2,
                _ => n += 1,
            }
        }
        let mut out = Vec::new();
        for op in &self.ops {
            match op {
                Op::I(x) => out.push(*x),
                Op::Label(_) => {}
                Op::LdMap(dst, map_fd) => {
                    // BPF_LD | BPF_DW | BPF_IMM with src = BPF_PSEUDO_MAP_FD
                    out.push(insn(0x18, *dst, 1, 0, *map_fd));
                    out.push(insn(0, 0, 0, 0, 0));
                }
                Op::J(j, reg, imm, to) => {
                    let code = match j {
                        Jmp::Eq => 0x15,
                        Jmp::Ne => 0x55,
                        Jmp::Sle => 0xd5,
                        Jmp::Set => 0x45,
                    };
                    let here = out.len() as i32;
                    let off = pos[to] - here - 1;
                    out.push(insn(code, *reg, 0, off as i16, *imm));
                }
            }
        }
        out
    }
}

const HELPER_MAP_LOOKUP: i32 = 1;
const HELPER_MAP_UPDATE: i32 = 2;
const HELPER_MAP_DELETE: i32 = 3;
const HELPER_KTIME_GET_NS: i32 = 5;
const HELPER_GET_PID_TGID: i32 = 14;
const BPF_ANY: i32 = 0;
const BPF_NOEXIST: i32 = 1;
const MSG_PEEK: i32 = 2;

/// Where a program finds its byte count.
#[derive(Clone, Copy, Debug)]
pub enum Source {
    /// sock_{send,recv}_length tracepoint: field offsets from the tracefs `format` file.
    Tracepoint { family: i16, ret: i16, flags: i16, skip_peek: bool },
    /// pt_regs offset of an argument or the return value (kprobe / kretprobe).
    Regs { off: i16 },
}

/// Assemble the counting program. `slot` 0 = transmitted bytes, 1 = received bytes.
pub fn program(src: Source, slot: u8, map_fd: i32) -> Vec<u64> {
    let mut a = Asm::new();
    a.mov_reg(R6, R1);
    match src {
        Source::Tracepoint { family, ret, flags, skip_peek } => {
            a.ldx(2, R2, R6, family)
                .jmp(Jmp::Eq, R2, 2, "inet")
                .jmp(Jmp::Ne, R2, 10, "out")
                .label("inet")
                .ldx(4, R7, R6, ret)
                .lsh_imm(R7, 32)
                .arsh_imm(R7, 32);
            if skip_peek {
                a.ldx(4, R2, R6, flags).jmp(Jmp::Set, R2, MSG_PEEK, "out");
            }
        }
        Source::Regs { off } => {
            // int-sized argument: sign-extend the low 32 bits
            a.ldx(8, R7, R6, off).lsh_imm(R7, 32).arsh_imm(R7, 32);
        }
    }
    a.jmp(Jmp::Sle, R7, 0, "out")
        .call(HELPER_GET_PID_TGID)
        .rsh_imm(R0, 32)
        .stx_w(R10, -4, R0)
        .ld_map(R1, map_fd)
        .mov_reg(R2, R10)
        .add_imm(R2, -4)
        .call(HELPER_MAP_LOOKUP)
        .jmp(Jmp::Ne, R0, 0, "add")
        .st_dw(R10, -16, 0)
        .st_dw(R10, -24, 0)
        .ld_map(R1, map_fd)
        .mov_reg(R2, R10)
        .add_imm(R2, -4)
        .mov_reg(R3, R10)
        .add_imm(R3, -24)
        .mov_imm(R4, BPF_NOEXIST)
        .call(HELPER_MAP_UPDATE)
        .ld_map(R1, map_fd)
        .mov_reg(R2, R10)
        .add_imm(R2, -4)
        .call(HELPER_MAP_LOOKUP)
        .jmp(Jmp::Eq, R0, 0, "out")
        .label("add")
        .xadd_dw(R0, slot as i16 * 8, R7)
        .label("out")
        .mov_imm(R0, 0)
        .exit();
    a.finish()
}

// --- tracefs / kprobe discovery -------------------------------------------------------------

/// Parse `field:<type> <name>;\toffset:<n>;` from a tracepoint format file.
pub fn field_offset(format: &str, name: &str) -> Option<i16> {
    for line in format.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("field:") else { continue };
        let mut parts = rest.split(';');
        let decl = parts.next()?.trim();
        let fname = decl.rsplit([' ', '*']).next()?.trim();
        let fname = fname.split('[').next().unwrap_or(fname);
        if fname != name {
            continue;
        }
        for p in parts {
            if let Some(v) = p.trim().strip_prefix("offset:") {
                return v.trim().parse().ok();
            }
        }
    }
    None
}

/// "6.8.0-49-generic" -> KERNEL_VERSION(6, 8, 0)
pub fn version_code(release: &str) -> u32 {
    let nums: Vec<u32> = release.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).take(3).map(|s| s.parse().unwrap_or(0)).collect();
    let g = |i: usize| nums.get(i).copied().unwrap_or(0);
    (g(0) << 16) | (g(1) << 8) | g(2).min(255)
}

const SOCK_EVENT: &str = "sock/sock_send_length";

/// Find a tracefs mount that has the tracepoint `event`, mounting one at `fallback` if needed.
/// The bool is true when the mount was made here (the caller detaches it when done).
pub fn find_tracefs(fallback: &Path, event: &str) -> Option<(PathBuf, bool)> {
    let has_event = |dir: &Path| dir.join("events").join(event).join("id").exists();
    for d in ["/sys/kernel/tracing", "/sys/kernel/debug/tracing"] {
        let p = Path::new(d);
        if has_event(p) {
            return Some((p.to_path_buf(), false));
        }
    }
    let _ = std::fs::create_dir_all(fallback);
    if raw::mount_tracefs(fallback).is_ok() {
        if has_event(fallback) {
            return Some((fallback.to_path_buf(), true));
        }
        raw::umount_detach(fallback);
    }
    let _ = std::fs::remove_dir(fallback);
    None
}

#[cfg(target_arch = "x86_64")]
mod regs {
    // struct pt_regs offsets: rax 80, si 104, dx 96
    pub const ARG2: i16 = 104;
    pub const ARG3: i16 = 96;
    pub const RC: i16 = 80;
}
#[cfg(target_arch = "aarch64")]
mod regs {
    // struct user_pt_regs: regs[31] then sp, pc, pstate
    pub const ARG2: i16 = 8;
    pub const ARG3: i16 = 16;
    pub const RC: i16 = 0;
}

fn kprobe_pmu() -> Option<(u32, u32)> {
    let t = std::fs::read_to_string("/sys/bus/event_source/devices/kprobe/type").ok()?.trim().parse().ok()?;
    let bit = std::fs::read_to_string("/sys/bus/event_source/devices/kprobe/format/retprobe")
        .ok()
        .and_then(|s| s.trim().strip_prefix("config:").and_then(|b| b.parse().ok()))
        .unwrap_or(0);
    Some((t, bit))
}

/// The `format` text and id of tracepoint `event` ("group/name").
fn tracepoint(tfs: &Path, event: &str) -> io::Result<(String, u64)> {
    let dir = tfs.join("events").join(event);
    let id = std::fs::read_to_string(dir.join("id"))?.trim().parse().map_err(|_| io::Error::other("bad tracepoint id"))?;
    Ok((std::fs::read_to_string(dir.join("format"))?, id))
}

// --- the tracker ---------------------------------------------------------------------------

pub struct Tracker {
    map: OwnedFd,
    _progs: Vec<OwnedFd>,
    _links: Vec<OwnedFd>,
    pub mode: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub tgid: u32,
    pub tx: u64,
    pub rx: u64,
}

impl Tracker {
    /// Create the map, load and attach the programs. `tracefs_fallback` is where a private
    /// tracefs gets mounted if the system has none mounted.
    pub fn open(tracefs_fallback: &Path) -> io::Result<Tracker> {
        let map = raw::map_create(raw::BPF_MAP_TYPE_HASH, 4, 16, 16384)?;
        let mut progs = Vec::new();
        let mut links = Vec::new();
        if let Some((tfs, mounted)) = find_tracefs(tracefs_fallback, SOCK_EVENT) {
            let attached = Self::attach_tracepoints(&tfs, &map, &mut progs, &mut links);
            if mounted {
                raw::umount_detach(&tfs);
                let _ = std::fs::remove_dir(&tfs);
            }
            if attached? {
                return Ok(Tracker { map, _progs: progs, _links: links, mode: "tracepoints" });
            }
            progs.clear();
            links.clear();
        }
        let Some((pmu, retbit)) = kprobe_pmu() else {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "kernel has neither sock tracepoints (6.4+) nor kprobes"));
        };
        let kver = raw::kernel_version_code();
        let probes: [(&str, bool, i16, u8); 6] = [
            ("tcp_sendmsg", false, regs::ARG3, 0),
            ("udp_sendmsg", false, regs::ARG3, 0),
            ("udpv6_sendmsg", false, regs::ARG3, 0),
            ("tcp_cleanup_rbuf", false, regs::ARG2, 1),
            ("udp_recvmsg", true, regs::RC, 1),
            ("udpv6_recvmsg", true, regs::RC, 1),
        ];
        for (func, ret, off, slot) in probes {
            let insns = program(Source::Regs { off }, slot, map.as_raw_fd());
            let p = raw::prog_load(raw::BPF_PROG_TYPE_KPROBE, &insns, kver, &format!("ltm_{func}"))?;
            let config = if ret { 1u64 << retbit } else { 0 };
            match raw::perf_attach(pmu, config, Some(func), p.as_raw_fd()) {
                Ok(l) => {
                    links.push(l);
                    progs.push(p);
                }
                // udpv6 may be a module that is not loaded, or a symbol may be inlined.
                Err(e) if func.starts_with("udpv6") => eprintln!("linuxtm-netd: skipping {func}: {e}"),
                Err(e) => return Err(io::Error::new(e.kind(), format!("attach {func}: {e}"))),
            }
        }
        Ok(Tracker { map, _progs: progs, _links: links, mode: "kprobes" })
    }

    /// Attach the two sock tracepoints. Ok(false) when the format lacks the expected fields.
    fn attach_tracepoints(tfs: &Path, map: &OwnedFd, progs: &mut Vec<OwnedFd>, links: &mut Vec<OwnedFd>) -> io::Result<bool> {
        for (ev, slot) in [("sock_send_length", 0u8), ("sock_recv_length", 1u8)] {
            let (fmt, id) = tracepoint(tfs, &format!("sock/{ev}"))?;
            let (Some(family), Some(ret), Some(flags)) = (field_offset(&fmt, "family"), field_offset(&fmt, "ret"), field_offset(&fmt, "flags")) else {
                return Ok(false);
            };
            let insns = program(Source::Tracepoint { family, ret, flags, skip_peek: slot == 1 }, slot, map.as_raw_fd());
            let p = raw::prog_load(raw::BPF_PROG_TYPE_TRACEPOINT, &insns, 0, &format!("ltm_{ev}"))?;
            links.push(raw::perf_attach(raw::PERF_TYPE_TRACEPOINT, id, None, p.as_raw_fd())?);
            progs.push(p);
        }
        Ok(true)
    }

    /// All counters in the map.
    pub fn read(&self) -> Vec<Counts> {
        map_entries::<4, 16>(&self.map)
            .into_iter()
            .map(|(k, v)| Counts {
                tgid: u32::from_ne_bytes(k),
                tx: u64::from_ne_bytes(v[0..8].try_into().unwrap()),
                rx: u64::from_ne_bytes(v[8..16].try_into().unwrap()),
            })
            .collect()
    }

    /// Drop entries of processes that no longer exist.
    pub fn prune(&self, counts: &[Counts], alive: &HashSet<u32>) {
        for c in counts {
            if !alive.contains(&c.tgid) {
                let _ = raw::map_delete(self.map.as_raw_fd(), &c.tgid.to_ne_bytes());
            }
        }
    }
}

/// All entries of a map with K-byte keys and V-byte values.
fn map_entries<const K: usize, const V: usize>(map: &OwnedFd) -> Vec<([u8; K], [u8; V])> {
    let fd = map.as_raw_fd();
    let mut out = Vec::new();
    let mut key: Option<[u8; K]> = None;
    let mut next = [0u8; K];
    // Deletes while walking can restart the walk, so it is bounded.
    for _ in 0..100_000 {
        if !raw::map_next_key(fd, key.as_ref().map(|k| k.as_slice()), &mut next).unwrap_or(false) {
            break;
        }
        key = Some(next);
        let mut v = [0u8; V];
        if raw::map_lookup(fd, &next, &mut v).is_ok() {
            out.push((next, v));
        }
    }
    out
}

/// Render the netstats file the app reads.
pub fn render(counts: &[Counts]) -> String {
    let mut s = String::from("# linuxtm-netd 1\n");
    let mut v = counts.to_vec();
    v.sort_by_key(|c| c.tgid);
    for c in v {
        s.push_str(&format!("{} {} {}\n", c.tgid, c.tx, c.rx));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_known_instructions() {
        // exit
        assert_eq!(insn(0x95, 0, 0, 0, 0).to_ne_bytes(), [0x95, 0, 0, 0, 0, 0, 0, 0]);
        // r2 = r10 (mov64 reg): dst 2 src 10
        assert_eq!(insn(0xbf, 2, 10, 0, 0).to_ne_bytes()[1], 0xa2);
        // r2 += -4
        let b = insn(0x07, 2, 0, 0, -4).to_ne_bytes();
        assert_eq!(&b[4..8], &(-4i32).to_ne_bytes());
    }

    #[test]
    fn jumps_resolve_forward_and_ld_imm64_takes_two_slots() {
        let p = program(Source::Regs { off: 96 }, 0, 7);
        // the final two instructions are r0 = 0; exit
        assert_eq!(p[p.len() - 1], insn(0x95, 0, 0, 0, 0));
        assert_eq!(p[p.len() - 2], insn(0xb7, 0, 0, 0, 0));
        // every jump lands inside the program
        for (i, x) in p.iter().enumerate() {
            let b = x.to_ne_bytes();
            if b[0] & 0x07 == 0x05 && b[0] != 0x85 && b[0] != 0x95 {
                let off = i16::from_ne_bytes([b[2], b[3]]) as i64;
                let t = i as i64 + 1 + off;
                assert!(t > i as i64 && (t as usize) < p.len(), "jump at {i} lands at {t}");
            }
        }
        // map fd appears in both ld_imm64 instructions' imm with src = PSEUDO_MAP_FD
        let lds: Vec<_> = p.iter().filter(|x| x.to_ne_bytes()[0] == 0x18).collect();
        assert_eq!(lds.len(), 3);
        assert!(lds.iter().all(|x| x.to_ne_bytes()[1] >> 4 == 1 && i32::from_ne_bytes(x.to_ne_bytes()[4..8].try_into().unwrap()) == 7));
    }

    #[test]
    fn parses_tracepoint_format() {
        let f = "name: sock_send_length\nID: 2284\nformat:\n\tfield:unsigned short common_type;\toffset:0;\tsize:2;\tsigned:0;\n\n\tfield:void * sk;\toffset:8;\tsize:8;\tsigned:0;\n\tfield:__u16 family;\toffset:16;\tsize:2;\tsigned:0;\n\tfield:__u16 protocol;\toffset:18;\tsize:2;\tsigned:0;\n\tfield:int ret;\toffset:20;\tsize:4;\tsigned:1;\n\tfield:int flags;\toffset:24;\tsize:4;\tsigned:1;\n";
        assert_eq!(field_offset(f, "family"), Some(16));
        assert_eq!(field_offset(f, "ret"), Some(20));
        assert_eq!(field_offset(f, "flags"), Some(24));
        assert_eq!(field_offset(f, "sk"), Some(8));
        assert_eq!(field_offset(f, "missing"), None);
    }

    #[test]
    fn kernel_version_codes() {
        assert_eq!(version_code("6.8.0-49-generic"), (6 << 16) | (8 << 8));
        assert_eq!(version_code("5.15.300"), (5 << 16) | (15 << 8) | 255);
    }

    #[test]
    fn renders_sorted() {
        let s = render(&[Counts { tgid: 9, tx: 1, rx: 2 }, Counts { tgid: 3, tx: 4, rx: 5 }]);
        assert_eq!(s, "# linuxtm-netd 1\n3 4 5\n9 1 2\n");
    }

    /// End-to-end: needs root and a kernel with BPF. Skipped otherwise.
    #[test]
    fn counts_own_loopback_traffic() {
        if !crate_is_root() {
            eprintln!("skipping: not root");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltm-tfs-{}", std::process::id()));
        let t = match Tracker::open(&dir) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("skipping: {e}");
                return;
            }
        };
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = vec![0u8; 64 * 1024];
            let mut n = 0;
            while n < 1 << 20 {
                let r = s.read(&mut buf).unwrap();
                if r == 0 {
                    break;
                }
                n += r;
            }
            n
        });
        let mut c = std::net::TcpStream::connect(addr).unwrap();
        let chunk = vec![7u8; 64 * 1024];
        for _ in 0..16 {
            c.write_all(&chunk).unwrap();
        }
        assert_eq!(h.join().unwrap(), 1 << 20);
        let me = std::process::id();
        let mine = t.read().into_iter().find(|c| c.tgid == me).expect("own process counted");
        assert!(mine.tx >= 1 << 20, "tx {} via {}", mine.tx, t.mode);
        assert!(mine.rx >= 1 << 20, "rx {} via {}", mine.rx, t.mode);
        // prune removes dead processes but keeps live ones
        let all = t.read();
        let alive: HashSet<u32> = [me].into_iter().collect();
        t.prune(&all, &alive);
        assert!(t.read().iter().all(|c| c.tgid == me));
        drop(t);
        assert!(!std::fs::read_to_string("/proc/mounts").unwrap().contains(dir.to_str().unwrap()), "private tracefs left mounted");
    }

    /// The kprobe fallback cannot be attached here without a kprobe PMU, but its programs must
    /// still pass the verifier. Needs root; skipped otherwise.
    #[test]
    fn kprobe_programs_pass_verifier() {
        if !crate_is_root() {
            return;
        }
        let map = raw::map_create(raw::BPF_MAP_TYPE_HASH, 4, 16, 16).unwrap();
        for (off, slot) in [(regs::ARG3, 0u8), (regs::ARG2, 1), (regs::RC, 1)] {
            let p = program(Source::Regs { off }, slot, map.as_raw_fd());
            raw::prog_load(raw::BPF_PROG_TYPE_KPROBE, &p, raw::kernel_version_code(), "ltm_test").expect("verifier accepts kprobe program");
        }
    }

    fn crate_is_root() -> bool {
        std::fs::read_to_string("/proc/self/status").map(|s| s.lines().any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(2) == Some("0"))).unwrap_or(false)
    }
}
