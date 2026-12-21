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
    pub sub: String,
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
            sub: r.sub.clone(),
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
            sub: "dead".into(),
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

#[cfg(test)]
mod tests {
    use super::*;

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
