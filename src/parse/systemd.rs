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

/// `loginctl show-session A B` with the properties below: blocks of `Key=value` lines with empty lines between.
/// Its columns differ between versions of `list-sessions`, and newer ones leave the state out. The service
/// manager of each user, which systemd lists as one more session, is not one.
pub fn parse_session_details(s: &str) -> Vec<Session> {
    let block = |b: &str| {
        let get = |k: &str| b.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::trim).filter(|v| !v.is_empty()).map(String::from);
        if get("Class").is_some_and(|c| c.starts_with("manager")) {
            return None;
        }
        Some(Session {
            id: get("Id")?,
            uid: get("User")?.parse().ok()?,
            user: get("Name")?,
            seat: get("Seat"),
            tty: get("TTY"),
            state: get("State"),
            remote_host: get("RemoteHost"),
        })
    };
    s.split("\n\n").filter_map(block).collect()
}

pub const SESSION_PROPERTIES: &str = "Id,User,Name,Seat,TTY,State,RemoteHost,Class";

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
    fn session_details() {
        let s = "Id=2\nUser=1000\nName=alice\nSeat=seat0\nTTY=tty2\nRemoteHost=\nClass=user\nState=active\n\n\
                 Id=3\nUser=1000\nName=alice\nSeat=\nTTY=\nRemoteHost=\nClass=manager\nState=active\n\n\
                 Id=c7\nUser=1001\nName=bob\nSeat=\nTTY=pts/3\nRemoteHost=10.0.0.5\nClass=user\nState=online\n";
        let text = |s: &str| Some(s.to_string());
        let alice = Session { id: "2".into(), uid: 1000, user: "alice".into(), seat: text("seat0"), tty: text("tty2"), state: text("active"), remote_host: None };
        let bob = Session { id: "c7".into(), uid: 1001, user: "bob".into(), seat: None, tty: text("pts/3"), state: text("online"), remote_host: text("10.0.0.5") };
        assert_eq!(super::parse_session_details(s), [alice, bob]);
        assert!(super::parse_session_details("").is_empty());
        assert!(super::SESSION_PROPERTIES.split(',').all(|p| s.contains(&format!("{p}="))));
    }
}
