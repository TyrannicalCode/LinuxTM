//! Parsers for systemctl / loginctl / systemd-analyze output.

use std::collections::HashMap;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitRow {
    pub unit: String,
    pub load: String,
    pub active: String,
    pub sub: String,
    pub description: String,
}

/// `systemctl list-units --type=service --all --plain --no-legend --no-pager`
pub fn parse_list_units(s: &str) -> Vec<UnitRow> {
    s.lines()
        .filter_map(|l| {
            let l = l.trim_start_matches(['●', '*', ' ']).trim();
            let parts: Vec<&str> = l.split_whitespace().collect();
            if parts.len() < 4 {
                return None;
            }
            // description = rest after 4th token
            let mut rest = l;
            for p in &parts[..4] {
                rest = rest.trim_start();
                rest = &rest[p.len()..];
            }
            Some(UnitRow {
                unit: parts[0].to_string(),
                load: parts[1].to_string(),
                active: parts[2].to_string(),
                sub: parts[3].to_string(),
                description: rest.trim().to_string(),
            })
        })
        .collect()
}

/// `systemctl list-unit-files --type=service --no-legend --no-pager` → (unit, state). Template units excluded.
pub fn parse_list_unit_files(s: &str) -> Vec<(String, String)> {
    s.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let unit = it.next()?;
            let state = it.next()?;
            if unit.contains("@.") {
                return None;
            }
            Some((unit.to_string(), state.to_string()))
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub uid: u32,
    pub user: String,
    pub seat: Option<String>,
    pub tty: Option<String>,
    pub state: Option<String>,
    /// Remote client host (ssh / xrdp sessions), from `loginctl show-session -p RemoteHost`.
    pub remote_host: Option<String>,
}

/// `loginctl list-sessions --no-legend`. Old: "SESSION UID USER SEAT TTY", new (≥252):
/// "SESSION UID USER SEAT LEADER CLASS TTY IDLE SINCE" ; 255: "SESSION UID USER SEAT TTY STATE IDLE SINCE".
pub fn parse_sessions(s: &str) -> Vec<Session> {
    s.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 3 {
                return None;
            }
            let opt = |i: usize| f.get(i).filter(|v| **v != "-" && !v.is_empty()).map(|v| v.to_string());
            let uid = f[1].parse().ok()?;
            // Find a tty-ish token and a state token among the remaining fields.
            let tty = f.iter().skip(3).find(|t| t.starts_with("tty") || t.starts_with("pts/")).map(|t| t.to_string());
            let state = f
                .iter()
                .skip(3)
                .find(|t| matches!(**t, "active" | "online" | "closing" | "opening"))
                .map(|t| t.to_string());
            let seat = opt(3).filter(|v| v.starts_with("seat"));
            Some(Session { id: f[0].to_string(), uid, user: f[2].to_string(), seat, tty, state, remote_host: None })
        })
        .collect()
}

/// `loginctl show-session A B -p Id -p RemoteHost`: blocks of `Key=value` lines, blank-line separated.
/// Returns session id → remote host for sessions that have one.
pub fn parse_remote_hosts(s: &str) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    for block in s.split("\n\n") {
        let mut id = None;
        let mut host = None;
        for l in block.lines() {
            match l.split_once('=') {
                Some(("Id", v)) => id = Some(v.trim().to_string()),
                Some(("RemoteHost", v)) if !v.trim().is_empty() => host = Some(v.trim().to_string()),
                _ => {}
            }
        }
        if let (Some(i), Some(h)) = (id, host) {
            out.insert(i, h);
        }
    }
    out
}

fn parse_time_token(t: &str) -> Option<Duration> {
    // "1min 2.5s", "1.203s", "512ms", "2h"
    let t = t.trim();
    if let Some(v) = t.strip_suffix("ms") {
        return v.parse::<f64>().ok().map(|x| Duration::from_secs_f64(x / 1000.0));
    }
    if let Some(v) = t.strip_suffix("us").or_else(|| t.strip_suffix("µs")) {
        return v.parse::<f64>().ok().map(|x| Duration::from_secs_f64(x / 1e6));
    }
    if let Some(v) = t.strip_suffix("min") {
        return v.parse::<f64>().ok().map(|x| Duration::from_secs_f64(x * 60.0));
    }
    if let Some(v) = t.strip_suffix('s') {
        return v.parse::<f64>().ok().map(Duration::from_secs_f64);
    }
    if let Some(v) = t.strip_suffix('h') {
        return v.parse::<f64>().ok().map(|x| Duration::from_secs_f64(x * 3600.0));
    }
    None
}

/// Sum of tokens like "1min 2.5s".
pub fn parse_duration_words(s: &str) -> Option<Duration> {
    let mut total = Duration::ZERO;
    let mut any = false;
    for t in s.split_whitespace() {
        if let Some(d) = parse_time_token(t) {
            total += d;
            any = true;
        }
    }
    any.then_some(total)
}

/// `systemd-analyze [--user] blame`
pub fn parse_blame(s: &str) -> HashMap<String, Duration> {
    s.lines()
        .filter_map(|l| {
            let toks: Vec<&str> = l.split_whitespace().collect();
            let unit = toks.last()?;
            let d = parse_duration_words(&toks[..toks.len() - 1].join(" "))?;
            Some((unit.to_string(), d))
        })
        .collect()
}

/// `systemd-analyze` first line → firmware time.
pub fn parse_firmware_time(s: &str) -> Option<Duration> {
    let line = s.lines().next()?;
    let rest = line.split_once("in ")?.1;
    for part in rest.split('+') {
        if let Some(t) = part.trim().strip_suffix("(firmware)") {
            return parse_duration_words(t);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_units() {
        let s = "cron.service                 loaded active   running Regular background program processing daemon\n● foo.service loaded failed failed Foo Thing\nbar.service not-found inactive dead bar.service\n";
        let u = parse_list_units(s);
        assert_eq!(u.len(), 3);
        assert_eq!(u[0].unit, "cron.service");
        assert_eq!(u[0].sub, "running");
        assert_eq!(u[0].description, "Regular background program processing daemon");
        assert_eq!(u[1].unit, "foo.service");
        assert_eq!(u[1].active, "failed");
        assert!(parse_list_units("").is_empty());
    }

    #[test]
    fn unit_files() {
        let f = parse_list_unit_files("cron.service enabled enabled\ngetty@.service enabled enabled\nfoo.service disabled enabled\n");
        assert_eq!(f, vec![("cron.service".into(), "enabled".into()), ("foo.service".into(), "disabled".into())]);
    }

    #[test]
    fn sessions() {
        let s = parse_sessions("      2 1000 alice seat0 tty2 active no -\n c1 1001 bob - pts/0 active no 5min\n");
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].uid, 1000);
        assert_eq!(s[0].seat.as_deref(), Some("seat0"));
        assert_eq!(s[0].tty.as_deref(), Some("tty2"));
        assert_eq!(s[1].seat, None);
        assert_eq!(s[1].tty.as_deref(), Some("pts/0"));
    }

    #[test]
    fn analyze() {
        assert_eq!(
            parse_firmware_time("Startup finished in 7.012s (firmware) + 3.2s (loader) + 2.1s (kernel) + 9s (userspace) = 21.3s"),
            Some(Duration::from_secs_f64(7.012))
        );
        assert_eq!(parse_firmware_time("Startup finished in 2.1s (kernel) + 9s (userspace) = 11.1s"), None);
        let b = parse_blame("1.203s foo.service\n 512ms bar.service\n1min 2.5s slow.service\n");
        assert_eq!(b["foo.service"], Duration::from_secs_f64(1.203));
        assert_eq!(b["bar.service"], Duration::from_millis(512));
        assert_eq!(b["slow.service"], Duration::from_secs_f64(62.5));
    }

    #[test]
    fn remote_hosts_by_session() {
        let m = super::parse_remote_hosts("Id=2\nRemoteHost=\n\nId=7\nRemoteHost=10.0.0.5\n");
        assert_eq!(m.len(), 1);
        assert_eq!(m.get("7").map(String::as_str), Some("10.0.0.5"));
    }
}
