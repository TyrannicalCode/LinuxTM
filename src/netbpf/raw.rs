//! Raw syscalls for the network helper: bpf(2), perf_event_open(2), ioctl and mount.
//! The only `unsafe` code in the helper.

use std::ffi::CString;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};

const BPF_MAP_CREATE: libc::c_long = 0;
const BPF_MAP_LOOKUP_ELEM: libc::c_long = 1;
const BPF_MAP_DELETE_ELEM: libc::c_long = 3;
const BPF_MAP_GET_NEXT_KEY: libc::c_long = 4;
const BPF_PROG_LOAD: libc::c_long = 5;

pub const BPF_MAP_TYPE_HASH: u32 = 1;
pub const BPF_MAP_TYPE_LRU_HASH: u32 = 9;
pub const BPF_PROG_TYPE_KPROBE: u32 = 2;
pub const BPF_PROG_TYPE_TRACEPOINT: u32 = 5;

const PERF_FLAG_FD_CLOEXEC: libc::c_ulong = 8;
const PERF_EVENT_IOC_ENABLE: libc::c_ulong = 0x2400;
const PERF_EVENT_IOC_SET_BPF: libc::c_ulong = 0x4004_2408;
pub const PERF_TYPE_TRACEPOINT: u32 = 2;

/// bpf_attr is a union; 128 zeroed bytes cover every command used here.
#[repr(C, align(8))]
struct Attr([u8; 128]);

impl Attr {
    fn new() -> Attr {
        Attr([0; 128])
    }
    fn u32(&mut self, off: usize, v: u32) -> &mut Self {
        self.0[off..off + 4].copy_from_slice(&v.to_ne_bytes());
        self
    }
    fn u64(&mut self, off: usize, v: u64) -> &mut Self {
        self.0[off..off + 8].copy_from_slice(&v.to_ne_bytes());
        self
    }
}

fn bpf(cmd: libc::c_long, attr: &mut Attr) -> io::Result<libc::c_long> {
    // SAFETY: attr is a valid, sufficiently large bpf_attr buffer; pointers inside it point to
    // live buffers owned by the caller for the duration of the call.
    let r = unsafe { libc::syscall(libc::SYS_bpf, cmd, attr.0.as_mut_ptr(), attr.0.len() as libc::c_uint) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

fn owned(fd: libc::c_long) -> OwnedFd {
    // SAFETY: fd was just returned by the kernel and is owned by nobody else.
    unsafe { OwnedFd::from_raw_fd(fd as i32) }
}

pub fn map_create(map_type: u32, key_size: u32, value_size: u32, max_entries: u32) -> io::Result<OwnedFd> {
    let mut a = Attr::new();
    a.u32(0, map_type).u32(4, key_size).u32(8, value_size).u32(12, max_entries);
    // map_name at offset 28
    a.0[28..28 + 11].copy_from_slice(b"linuxtm_net");
    bpf(BPF_MAP_CREATE, &mut a).or_else(|_| {
        // Kernels before 4.15 reject map_name.
        let mut a = Attr::new();
        a.u32(0, map_type).u32(4, key_size).u32(8, value_size).u32(12, max_entries);
        bpf(BPF_MAP_CREATE, &mut a)
    })
    .map(owned)
}

/// Load a program. On failure the verifier log is returned in the error message.
pub fn prog_load(prog_type: u32, insns: &[u64], kern_version: u32, name: &str) -> io::Result<OwnedFd> {
    let license = CString::new("GPL").unwrap();
    let mut log = vec![0u8; 64 * 1024];
    let attempt = |log_level: u32, log: &mut Vec<u8>, with_name: bool| {
        let mut a = Attr::new();
        a.u32(0, prog_type)
            .u32(4, insns.len() as u32)
            .u64(8, insns.as_ptr() as u64)
            .u64(16, license.as_ptr() as u64)
            .u32(24, log_level)
            .u32(28, if log_level > 0 { log.len() as u32 } else { 0 })
            .u64(32, if log_level > 0 { log.as_mut_ptr() as u64 } else { 0 })
            .u32(40, kern_version);
        if with_name {
            let n = name.as_bytes();
            let n = &n[..n.len().min(15)];
            a.0[48..48 + n.len()].copy_from_slice(n);
        }
        bpf(BPF_PROG_LOAD, &mut a)
    };
    match attempt(0, &mut log, true).or_else(|_| attempt(0, &mut log, false)) {
        Ok(fd) => Ok(owned(fd)),
        Err(e) => {
            let _ = attempt(1, &mut log, false);
            let end = log.iter().position(|&b| b == 0).unwrap_or(log.len());
            let text = String::from_utf8_lossy(&log[..end]);
            let tail: Vec<&str> = text.lines().rev().take(6).collect();
            Err(io::Error::new(e.kind(), format!("{e}; verifier: {}", tail.into_iter().rev().collect::<Vec<_>>().join(" | "))))
        }
    }
}

pub fn map_lookup(map: i32, key: &[u8], value: &mut [u8]) -> io::Result<()> {
    let mut a = Attr::new();
    a.u32(0, map as u32).u64(8, key.as_ptr() as u64).u64(16, value.as_mut_ptr() as u64);
    bpf(BPF_MAP_LOOKUP_ELEM, &mut a).map(|_| ())
}

pub fn map_delete(map: i32, key: &[u8]) -> io::Result<()> {
    let mut a = Attr::new();
    a.u32(0, map as u32).u64(8, key.as_ptr() as u64);
    bpf(BPF_MAP_DELETE_ELEM, &mut a).map(|_| ())
}

/// `key == None` returns the first key. Ok(false) at the end of the map.
pub fn map_next_key(map: i32, key: Option<&[u8]>, next: &mut [u8]) -> io::Result<bool> {
    let mut a = Attr::new();
    a.u32(0, map as u32).u64(8, key.map(|k| k.as_ptr() as u64).unwrap_or(0)).u64(16, next.as_mut_ptr() as u64);
    match bpf(BPF_MAP_GET_NEXT_KEY, &mut a) {
        Ok(_) => Ok(true),
        Err(e) if e.raw_os_error() == Some(libc::ENOENT) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Open a perf event of `pmu_type` with `config` (+ `config1` pointing at a C string for
/// kprobes), on CPU 0 for all processes, attach `prog` and enable it.
pub fn perf_attach(pmu_type: u32, config: u64, func: Option<&str>, prog: i32) -> io::Result<OwnedFd> {
    let func_c = func.map(|f| CString::new(f).unwrap());
    let mut attr = [0u64; 16]; // 128 bytes, aligned
    {
        // SAFETY: viewing an aligned [u64; 16] as bytes.
        let b = unsafe { std::slice::from_raw_parts_mut(attr.as_mut_ptr() as *mut u8, 128) };
        b[0..4].copy_from_slice(&pmu_type.to_ne_bytes());
        b[4..8].copy_from_slice(&112u32.to_ne_bytes()); // PERF_ATTR_SIZE_VER5
        b[8..16].copy_from_slice(&config.to_ne_bytes());
        b[16..24].copy_from_slice(&1u64.to_ne_bytes()); // sample_period
        b[48..52].copy_from_slice(&1u32.to_ne_bytes()); // wakeup_events
        if let Some(c) = &func_c {
            b[56..64].copy_from_slice(&(c.as_ptr() as u64).to_ne_bytes()); // kprobe_func
        }
    }
    // SAFETY: attr is a valid perf_event_attr; the CString outlives the call.
    let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, attr.as_ptr(), -1 as libc::pid_t, 0 as libc::c_int, -1 as libc::c_int, PERF_FLAG_FD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = owned(fd);
    use std::os::fd::AsRawFd;
    // SAFETY: plain ioctls on a perf fd we own.
    if unsafe { libc::ioctl(fd.as_raw_fd(), PERF_EVENT_IOC_SET_BPF as _, prog) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above.
    if unsafe { libc::ioctl(fd.as_raw_fd(), PERF_EVENT_IOC_ENABLE as _, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

pub fn mount_tracefs(target: &std::path::Path) -> io::Result<()> {
    let src = CString::new("tracefs").unwrap();
    let t = CString::new(target.as_os_str().as_encoded_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: valid C strings; null data.
    if unsafe { libc::mount(src.as_ptr(), t.as_ptr(), src.as_ptr(), 0, std::ptr::null()) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Lazily detach a mount we made (the attached programs keep working without it).
pub fn umount_detach(target: &std::path::Path) {
    if let Ok(t) = CString::new(target.as_os_str().as_encoded_bytes()) {
        // SAFETY: valid C string.
        unsafe { libc::umount2(t.as_ptr(), libc::MNT_DETACH) };
    }
}

/// LINUX_VERSION_CODE of the running kernel (only checked for kprobe programs on kernels < 5.0).
pub fn kernel_version_code() -> u32 {
    // SAFETY: utsname is plain data; uname fills it.
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    // SAFETY: valid pointer.
    if unsafe { libc::uname(&mut u) } != 0 {
        return 0;
    }
    let rel: Vec<u8> = u.release.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    super::version_code(&String::from_utf8_lossy(&rel))
}
