//! Parsers for /proc/diskstats, /proc/net/dev, /proc/cpuinfo, /etc/passwd.

use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiskStat {
    pub name: String,
    pub reads_completed: u64,
    pub sectors_read: u64,
    pub ms_reading: u64,
    pub writes_completed: u64,
    pub sectors_written: u64,
    pub ms_writing: u64,
    pub io_ticks_ms: u64,
}

pub fn parse_diskstats(s: &str) -> Vec<DiskStat> {
    s.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 14 {
                return None;
            }
            let n = |i: usize| f[i].parse::<u64>().unwrap_or(0);
            Some(DiskStat {
                name: f[2].to_string(),
                reads_completed: n(3),
                sectors_read: n(5),
                ms_reading: n(6),
                writes_completed: n(7),
                sectors_written: n(9),
                ms_writing: n(10),
                io_ticks_ms: n(12),
            })
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetDev {
    pub name: String,
    pub rx_bytes: u64,
    pub rx_packets: u64,
    pub tx_bytes: u64,
    pub tx_packets: u64,
}

pub fn parse_net_dev(s: &str) -> Vec<NetDev> {
    s.lines()
        .filter_map(|l| {
            let (name, rest) = l.split_once(':')?;
            let f: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if f.len() < 10 {
                return None;
            }
            Some(NetDev {
                name: name.trim().to_string(),
                rx_bytes: f[0],
                rx_packets: f[1],
                tx_bytes: f[8],
                tx_packets: f[9],
            })
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CpuInfo {
    pub model_name: String,
    pub sockets: u32,
    pub cores: u32,
    pub logical: u32,
    pub virtualization: Option<&'static str>,
    pub mhz: Vec<f32>,
}

pub fn parse_cpuinfo(s: &str) -> CpuInfo {
    let mut o = CpuInfo::default();
    let mut phys: HashSet<String> = HashSet::new();
    let mut core_ids: HashSet<(String, String)> = HashSet::new();
    let mut cur_phys = String::from("0");
    for line in s.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "processor" => o.logical += 1,
            "model name" | "Model" if o.model_name.is_empty() => o.model_name = v.to_string(),
            "physical id" => {
                cur_phys = v.to_string();
                phys.insert(v.to_string());
            }
            "core id" => {
                core_ids.insert((cur_phys.clone(), v.to_string()));
            }
            "cpu MHz" => o.mhz.push(v.parse().unwrap_or(0.0)),
            "flags" if o.virtualization.is_none() => {
                let fl: HashSet<&str> = v.split_whitespace().collect();
                if fl.contains("vmx") {
                    o.virtualization = Some("VT-x");
                } else if fl.contains("svm") {
                    o.virtualization = Some("AMD-V");
                }
            }
            _ => {}
        }
    }
    o.sockets = (phys.len() as u32).max(1);
    o.cores = if core_ids.is_empty() { o.logical } else { core_ids.len() as u32 };
    o
}

pub fn parse_passwd(s: &str) -> HashMap<u32, String> {
    s.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            Some((f.get(2)?.parse().ok()?, f.first()?.to_string()))
        })
        .collect()
}

/// Parse "32K" / "1024K" / "8M" cache size strings into KB.
pub fn parse_cache_size(s: &str) -> Option<u32> {
    let s = s.trim();
    if let Some(v) = s.strip_suffix('K') {
        v.parse().ok()
    } else if let Some(v) = s.strip_suffix('M') {
        v.parse::<u32>().ok().map(|m| m * 1024)
    } else {
        s.parse().ok()
    }
}

/// Lines of /proc/swaps (excluding header): device/file paths.
pub fn parse_swaps(s: &str) -> Vec<String> {
    s.lines().skip(1).filter_map(|l| l.split_whitespace().next().map(unescape)).collect()
}

/// The kernel writes spaces and some other characters of a path as a backslash and three octal digits.
fn unescape(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s.as_bytes();
    while let Some((&c, after)) = rest.split_first() {
        let code = (c == b'\\').then(|| after.get(..3)).flatten().and_then(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, 8).ok());
        out.push(code.unwrap_or(c));
        rest = if code.is_some() { &after[3..] } else { after };
    }
    crate::util::lossy(out)
}

/// /proc/mounts entries: (device, mountpoint, fstype).
pub fn parse_mounts(s: &str) -> Vec<(String, String, String)> {
    s.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((
                unescape(it.next()?),
                unescape(it.next()?),
                it.next()?.to_string(),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diskstats() {
        let s = " 259       0 nvme0n1 1000 10 20000 500 2000 20 40000 900 0 1200 1400 0 0 0 0\n   7       0 loop0 1 0 2 0 0 0 0 0 0 0 0 0 0 0 0\n";
        let d = parse_diskstats(s);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].name, "nvme0n1");
        assert_eq!(d[0].sectors_read, 20000);
        assert_eq!(d[0].sectors_written, 40000);
        assert_eq!(d[0].io_ticks_ms, 1200);
    }

    #[test]
    fn net_dev() {
        let s = "Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    lo: 100 2 0 0 0 0 0 0 100 2 0 0 0 0 0 0\n  eth0: 5000 40 0 0 0 0 0 0 3000 30 0 0 0 0 0 0\n";
        let n = parse_net_dev(s);
        assert_eq!(n.len(), 2);
        assert_eq!(n[1].name, "eth0");
        assert_eq!(n[1].rx_bytes, 5000);
        assert_eq!(n[1].tx_bytes, 3000);
    }

    #[test]
    fn cpuinfo() {
        let s = "processor\t: 0\nmodel name\t: Test CPU 9000\nphysical id\t: 0\ncore id\t: 0\nflags\t\t: fpu vmx sse\ncpu MHz\t\t: 3000.0\n\nprocessor\t: 1\nmodel name\t: Test CPU 9000\nphysical id\t: 1\ncore id\t: 0\nflags\t\t: fpu vmx sse\ncpu MHz\t\t: 3100.0\n";
        let c = parse_cpuinfo(s);
        assert_eq!(c.model_name, "Test CPU 9000");
        assert_eq!(c.sockets, 2);
        assert_eq!(c.cores, 2);
        assert_eq!(c.logical, 2);
        assert_eq!(c.virtualization, Some("VT-x"));
    }

    #[test]
    fn passwd() {
        let p = parse_passwd("root:x:0:0:root:/root:/bin/bash\nalice:x:1000:1000:Alice,,,:/home/alice:/bin/zsh\n");
        assert_eq!(p[&1000], "alice");
        assert_eq!(p[&0], "root");
    }

    #[test]
    fn misc() {
        assert_eq!(parse_cache_size("32K"), Some(32));
        assert_eq!(parse_cache_size("8M"), Some(8192));
        assert_eq!(unescape("/mnt/a\\040b\\134c\\"), "/mnt/a b\\c\\");
        assert_eq!(parse_swaps("Filename Type Size Used Priority\n/swapfile file 2097148 0 -2\n"), vec!["/swapfile"]);
    }
}
