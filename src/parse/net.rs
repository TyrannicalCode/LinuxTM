//! The netstats file written by `linuxtm-netd`: `tgid tx_bytes rx_bytes` per line.

use std::collections::HashMap;

pub fn parse_netstats(s: &str) -> HashMap<i32, (u64, u64)> {
    s.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let tx = it.next()?.parse().ok()?;
            let rx = it.next()?.parse().ok()?;
            it.next().is_none().then_some((pid, (tx, rx)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_and_skips_junk() {
        let m = parse_netstats("# linuxtm-netd 1\n12 100 200\n\nbad line\n13 1 x\n14 5 6 7\n15 0 9\n");
        assert_eq!(m.len(), 2);
        assert_eq!(m[&12], (100, 200));
        assert_eq!(m[&15], (0, 9));
    }
}
