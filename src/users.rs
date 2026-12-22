//! Logged-in users and per-user resource totals.

use crate::collect::Snapshot;
use crate::parse::systemd::{parse_sessions, Session};

#[derive(Clone, Debug)]
pub struct UserRow {
    pub uid: u32,
    pub name: String,
    /// Full account name from /etc/passwd, when set.
    pub full_name: Option<String>,
    pub sessions: Vec<Session>,
    pub status: &'static str,
    pub cpu_pct: f32,
    pub mem_bytes: u64,
    pub disk_bps: f64,
    pub disk_pct: f32,
    pub net_bps: Option<f64>,
    pub gpu_pct: Option<f32>,
    pub npu_pct: Option<f32>,
    pub pids: Vec<i32>,
}

pub fn load_sessions() -> Vec<Session> {
    let mut v = crate::util::run_capture("loginctl", &["list-sessions", "--no-legend", "--no-pager"])
        .map(|s| parse_sessions(&s))
        .unwrap_or_default();
    if !v.is_empty() {
        let mut args: Vec<&str> = vec!["show-session", "--no-pager"];
        args.extend(v.iter().map(|s| s.id.as_str()));
        args.extend(["-p", "Id", "-p", "RemoteHost"]);
        if let Some(out) = crate::util::run_capture("loginctl", &args) {
            let hosts = crate::parse::systemd::parse_remote_hosts(&out);
            for s in &mut v {
                s.remote_host = hosts.get(&s.id).cloned();
            }
        }
    }
    v
}

/// Full name (first GECOS field) for `uid` from passwd-format text.
pub fn gecos_name(passwd: &str, uid: u32) -> Option<String> {
    passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() >= 5 && f[2].parse::<u32>().ok() == Some(uid))
            .then(|| f[4].split(',').next().unwrap_or("").trim().to_string())
            .filter(|n| !n.is_empty())
    })
}

pub fn aggregate_users(snap: &Snapshot, sessions: &[Session]) -> Vec<UserRow> {
    let mut uids: Vec<u32> = sessions.iter().map(|s| s.uid).collect();
    if sessions.is_empty() {
        uids.extend(snap.processes.iter().map(|p| p.sample.uid).filter(|u| *u >= 1000 && *u < 60000));
        uids.push(snap.self_uid);
    }
    uids.sort();
    uids.dedup();
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    uids.into_iter()
        .map(|uid| {
            let mine: Vec<_> = snap.processes.iter().filter(|p| p.sample.uid == uid && !p.sample.info.kernel_thread).collect();
            let ss: Vec<Session> = sessions.iter().filter(|s| s.uid == uid).cloned().collect();
            let active = ss.iter().any(|s| s.state.as_deref() == Some("active")) || (ss.is_empty() && uid == snap.self_uid);
            let gpus: Vec<f32> = mine.iter().filter_map(|p| p.gpu_pct).collect();
            UserRow {
                uid,
                name: ss.first().map(|s| s.user.clone()).unwrap_or_else(|| snap.user_name(uid)),
                full_name: gecos_name(&passwd, uid),
                status: if active { "Active" } else { "Disconnected" },
                cpu_pct: mine.iter().map(|p| p.cpu_pct).sum::<f32>().min(100.0),
                mem_bytes: mine.iter().map(|p| p.private_bytes).sum(),
                disk_pct: crate::collect::diskuse::busiest(mine.iter().map(|p| &p.disk_use)),
                disk_bps: mine.iter().map(|p| p.disk_bps()).sum(),
                net_bps: mine.iter().filter_map(|p| p.net_bps()).reduce(|a, b| a + b),
                gpu_pct: (!gpus.is_empty()).then(|| gpus.iter().sum::<f32>().min(100.0)),
                npu_pct: crate::ui::npu_sum(mine.iter().copied()),
                pids: mine.iter().map(|p| p.pid()).collect(),
                sessions: ss,
            }
        })
        .collect()
}

/// First available "manage users" settings tool for this desktop.
pub fn manage_users_command() -> Option<Vec<String>> {
    let cands: [&[&str]; 4] = [
        &["cinnamon-settings", "user"],
        &["gnome-control-center", "system"],
        &["systemsettings", "kcm_users"],
        &["mate-about-me"],
    ];
    cands
        .iter()
        .find(|c| crate::util::which(c[0]).is_some())
        .map(|c| c.iter().map(|s| s.to_string()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::process::{ProcSample, ProcessInfo, StaticInfo};
    use std::sync::Arc;
    use std::time::Duration;

    fn p(pid: i32, uid: u32, cpu: f32) -> ProcessInfo {
        ProcessInfo {
            sample: ProcSample {
                pid,
                ppid: 1,
                starttime: 1,
                info: Arc::new(StaticInfo::default()),
                state: 'S',
                uid,
                euid: uid,
                cpu_ticks: 0,
                nice: 0,
                policy: 0,
                threads: 1,
                fds: None,
                mem: Default::default(),
                io: None,
                gpu: None,
                npu: None,
                isolation: None,
                run_ns: None,
                page_faults: 0,
                net: None,
            },
            cpu_pct: cpu,
            disk_read_bps: 0.0,
            disk_write_bps: 0.0,
            disk_use: vec![],
            gpu_pct: None,
            gpu_engines: vec![],
            gpu_pdev: None,
            gpu_dedicated: None,
            gpu_shared: None,
            npu_pct: None,
            cycle_pct: None,
            power: None,
            power_avg: None,
            ws_delta: 0,
            pf_delta: 0,
            net_tx_bps: None,
            net_rx_bps: None,
            cpu_time: Duration::ZERO,
            private_bytes: 100,
            efficiency: false,
        }
    }

    #[test]
    fn gecos_first_field() {
        let pw = "root:x:0:0:root:/root:/bin/bash\nalice:x:1000:1000:Alice Liddell,,,:/home/alice:/bin/bash\nbob:x:1001:1001::/home/bob:/bin/sh\n";
        assert_eq!(gecos_name(pw, 1000).as_deref(), Some("Alice Liddell"));
        assert_eq!(gecos_name(pw, 1001), None);
        assert_eq!(gecos_name(pw, 42), None);
    }

    #[test]
    fn sums_per_user() {
        let snap = Snapshot { processes: vec![p(1, 1000, 2.0), p(2, 1000, 3.0), p(3, 0, 50.0)].into(), self_uid: 1000, ..Default::default() };
        let sessions = parse_sessions("2 1000 alice seat0 tty2 active no -\n");
        let rows = aggregate_users(&snap, &sessions);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "alice");
        assert_eq!(rows[0].cpu_pct, 5.0);
        assert_eq!(rows[0].mem_bytes, 200);
        assert_eq!(rows[0].status, "Active");
    }
}
