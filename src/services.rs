//! systemd services for the Services page.

use crate::parse::systemd as psd;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ServiceStatus {
    Running,
    Starting,
    Stopping,
    Failed,
    Stopped,
}

impl ServiceStatus {
    pub fn label(self) -> &'static str {
        match self {
            ServiceStatus::Running => "Running",
            ServiceStatus::Starting => "Starting",
            ServiceStatus::Stopping => "Stopping",
            ServiceStatus::Failed => "Failed",
            ServiceStatus::Stopped => "Stopped",
        }
    }
    pub fn from_active(active: &str, sub: &str) -> ServiceStatus {
        match active {
            "active" | "reloading" | "refreshing" => {
                if sub == "exited" {
                    ServiceStatus::Stopped
                } else {
                    ServiceStatus::Running
                }
            }
            "activating" => ServiceStatus::Starting,
            "deactivating" => ServiceStatus::Stopping,
            "failed" => ServiceStatus::Failed,
            _ => ServiceStatus::Stopped,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Service {
    pub unit: String,
    pub description: String,
    pub status: ServiceStatus,
    pub startup: String,
    pub pid: Option<i32>,
}

impl Service {
    pub fn name(&self) -> &str {
        self.unit.trim_end_matches(".service")
    }
}

/// Merge list-units and list-unit-files output; PIDs come from the process cgroup map.
pub fn merge(units: &str, files: &str, unit_pids: &HashMap<String, i32>) -> Vec<Service> {
    let rows = psd::parse_list_units(units);
    let files: HashMap<String, String> = psd::parse_list_unit_files(files).into_iter().collect();
    let mut out: Vec<Service> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for r in rows {
        if !r.unit.ends_with(".service") || r.load == "not-found" && r.active == "inactive" {
            continue;
        }
        seen.insert(r.unit.clone());
        out.push(Service {
            status: ServiceStatus::from_active(&r.active, &r.sub),
            startup: files.get(&r.unit).cloned().unwrap_or_else(|| if r.load == "masked" { "masked".into() } else { "static".into() }),
            pid: unit_pids.get(&r.unit).copied(),
            description: r.description,
            unit: r.unit,
        });
    }
    for (unit, state) in files {
        if seen.contains(&unit) {
            continue;
        }
        out.push(Service {
            description: String::new(),
            status: ServiceStatus::Stopped,
            startup: state,
            pid: None,
            unit,
        });
    }
    out.sort_by(|a, b| a.unit.cmp(&b.unit));
    out
}

/// Blocking: query systemctl. Returns None when systemd is not available.
pub fn load_services(user: bool, unit_pids: &HashMap<String, i32>) -> Option<Vec<Service>> {
    let mut a = vec!["list-units", "--type=service", "--all", "--plain", "--no-legend", "--no-pager"];
    let mut b = vec!["list-unit-files", "--type=service", "--no-legend", "--no-pager"];
    if user {
        a.insert(0, "--user");
        b.insert(0, "--user");
    }
    let units = crate::util::run_capture("systemctl", &a)?;
    let files = crate::util::run_capture("systemctl", &b).unwrap_or_default();
    Some(merge(&units, &files, unit_pids))
}

/// `systemctl show` of one service, for the Services window.
#[derive(Clone, Debug, Default)]
pub struct ServiceInfo {
    props: HashMap<String, String>,
    pub log: String,
}

const PROPS: &str = "Description,LoadState,ActiveState,SubState,Result,UnitFileState,FragmentPath,ExecStart,MainPID,MemoryCurrent,TasksCurrent,CPUUsageNSec,ActiveEnterTimestamp,User,Group,DynamicUser,Restart,RestartUSec,NRestarts,OnFailure,Requires,Wants,RequiredBy,WantedBy,TriggeredBy,Documentation";

impl ServiceInfo {
    fn parse(show: &str, log: String) -> ServiceInfo {
        let props = show.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
        ServiceInfo { props, log }
    }

    /// A property's value; None when it is empty or systemd says it has none.
    pub fn get(&self, key: &str) -> Option<&str> {
        let v = self.props.get(key)?.trim();
        // u64::MAX is how older versions print an unset number.
        (!matches!(v, "" | "[not set]" | "18446744073709551615" | "n/a")).then_some(v)
    }

    pub fn number(&self, key: &str) -> Option<u64> {
        self.get(key)?.parse().ok()
    }

    /// The command line from "{ path=/usr/sbin/cron ; argv[]=/usr/sbin/cron -f ; ignore_errors=no ; ... }".
    pub fn command(&self) -> Option<&str> {
        self.get("ExecStart")?.split_once("argv[]=")?.1.split(" ; ").next()
    }
}

/// journalctl's lines without the time zone and this PC's name, so that the message fits:
/// "2026-12-22T01:00:01+01:00 pc cron[812]: text" becomes "2026-12-22 01:00:01 cron[812]: text".
fn short_log(log: &str) -> String {
    let short = |l: &str| {
        let (time, rest) = l.split_once(' ')?;
        let (date, clock) = time.split_once('T')?;
        Some(format!("{date} {} {}", clock.get(..8)?, rest.split_once(' ')?.1))
    };
    // Further lines of a message are indented, and "-- Boot ... --" has no time.
    log.lines().map(|l| short(l).unwrap_or_else(|| l.to_string())).collect::<Vec<_>>().join("\n")
}

/// Blocking: everything the Services window shows about `unit`.
pub fn load_info(unit: &str, user: bool) -> Option<ServiceInfo> {
    let scope: &[&str] = if user { &["--user"] } else { &[] };
    let show = crate::util::run_capture("systemctl", &[scope, &["show", "--no-pager", "-p", PROPS, "--", unit]].concat())?;
    let log_unit = format!("{}={unit}", if user { "--user-unit" } else { "--unit" });
    let log = crate::util::run_capture("journalctl", &[&log_unit, "--no-pager", "-q", "-n", "200", "-o", "short-iso"]).unwrap_or_default();
    Some(ServiceInfo::parse(&show, short_log(&log)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_info() {
        let s = "MainPID=812\nMemoryCurrent=[not set]\nTasksCurrent=18446744073709551615\nUser=\nExecStart={ path=/usr/sbin/cron ; argv[]=/usr/sbin/cron -f -P ; ignore_errors=no ; pid=812 }\nDescription=a=b\n";
        let i = ServiceInfo::parse(s, String::new());
        assert_eq!(i.number("MainPID"), Some(812));
        assert_eq!((i.number("MemoryCurrent"), i.number("TasksCurrent"), i.get("User")), (None, None, None));
        assert_eq!(i.command(), Some("/usr/sbin/cron -f -P"));
        assert_eq!(i.get("Description"), Some("a=b"));
    }

    #[test]
    fn log_lines() {
        let s = "2026-12-22T01:00:01+01:00 pc cron[812]: (root) CMD (x)\n                      T more\n-- Boot 0123 --\n2026-12-22T01:00:02+0100 pc cron[812]: b\n";
        assert_eq!(short_log(s), "2026-12-22 01:00:01 cron[812]: (root) CMD (x)\n                      T more\n-- Boot 0123 --\n2026-12-22 01:00:02 cron[812]: b");
    }

    #[test]
    fn merge_units() {
        let units = "cron.service loaded active running Regular background program processing daemon\n● foo.service loaded failed failed Foo\nsnapd.seeded.service loaded active exited Wait\n";
        let files = "cron.service enabled enabled\nfoo.service disabled enabled\nbar.service disabled enabled\ngetty@.service enabled enabled\n";
        let pids: HashMap<String, i32> = [("cron.service".to_string(), 812)].into_iter().collect();
        let s = merge(units, files, &pids);
        assert_eq!(s.len(), 4);
        let cron = s.iter().find(|x| x.unit == "cron.service").unwrap();
        assert_eq!(cron.status, ServiceStatus::Running);
        assert_eq!(cron.pid, Some(812));
        assert_eq!(cron.startup, "enabled");
        assert_eq!(s.iter().find(|x| x.unit == "foo.service").unwrap().status, ServiceStatus::Failed);
        assert_eq!(s.iter().find(|x| x.unit == "bar.service").unwrap().status, ServiceStatus::Stopped);
        assert!(s.iter().all(|x| !x.unit.contains('@')));
        assert!(merge("", "", &HashMap::new()).is_empty());
    }
}
