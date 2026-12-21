//! The diskstats file written by `linuxtm-netd`: `t ms`, then `d major:minor active_ms` per disk
//! and `p tgid major:minor request_ns` per process and disk. All are running totals.

use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiskTimes {
    pub ms: u64,
    /// Active time in ms by device.
    pub active: HashMap<(u32, u32), u64>,
    /// Request time in ns by process and device.
    pub used: HashMap<(i32, (u32, u32)), u64>,
}

pub fn parse(s: &str) -> Option<DiskTimes> {
    let dev = |s: &str| s.split_once(':').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
    let mut d = DiskTimes::default();
    let mut time = None;
    for l in s.lines() {
        match l.split_whitespace().collect::<Vec<_>>()[..] {
            ["t", ms] => time = ms.parse().ok(),
            ["d", disk, ms] => {
                if let (Some(disk), Ok(ms)) = (dev(disk), ms.parse()) {
                    d.active.insert(disk, ms);
                }
            }
            ["p", pid, disk, ns] => {
                if let (Ok(pid), Some(disk), Ok(ns)) = (pid.parse(), dev(disk), ns.parse()) {
                    d.used.insert((pid, disk), ns);
                }
            }
            _ => {}
        }
    }
    d.ms = time?;
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_and_skips_junk() {
        let d = parse("# linuxtm-netd disk 1\nt 1500\nd 259:0 1234\nd x 1\np 3 8:0 6\np 3 259:0 7\np 4 8 1\nwhat\n").unwrap();
        assert_eq!(d.ms, 1500);
        assert_eq!(d.active, HashMap::from([((259, 0), 1234)]));
        assert_eq!(d.used, HashMap::from([((3, (8, 0)), 6), ((3, (259, 0)), 7)]));
        assert_eq!(parse("d 8:0 1\n"), None);
    }
}
