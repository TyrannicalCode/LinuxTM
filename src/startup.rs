//! Startup apps: XDG autostart entries and enabled systemd --user units.

use crate::parse::desktop::{self, exec_program, parse_desktop, set_key, tokenize};
use crate::parse::systemd as psd;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum StartupSource {
    Autostart { id: String, system_path: Option<PathBuf>, user_path: Option<PathBuf> },
    UserUnit(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Impact {
    Low,
    Medium,
    High,
    NotMeasured,
}

impl Impact {
    pub fn label(self) -> &'static str {
        match self {
            Impact::Low => "Low",
            Impact::Medium => "Medium",
            Impact::High => "High",
            Impact::NotMeasured => "Not measured",
        }
    }
    pub fn from_duration(d: Duration) -> Impact {
        if d < Duration::from_millis(300) {
            Impact::Low
        } else if d < Duration::from_secs(1) {
            Impact::Medium
        } else {
            Impact::High
        }
    }
}

#[derive(Clone, Debug)]
pub struct StartupItem {
    pub name: String,
    pub publisher: Option<String>,
    pub enabled: bool,
    pub impact: Impact,
    pub source: StartupSource,
    pub command: String,
    pub comment: Option<String>,
    pub file: Option<PathBuf>,
    pub icon: Option<PathBuf>,
    /// CPU and disk use during the last recorded sign-in.
    pub measured: Option<crate::startup_impact::Measured>,
    /// A process for this item is running now.
    pub running: bool,
    /// When it was disabled (unix seconds), if known.
    pub disabled_at: Option<u64>,
}

impl StartupItem {
    /// Stable key: desktop file id or unit name.
    pub fn key(&self) -> &str {
        match &self.source {
            StartupSource::Autostart { id, .. } => id,
            StartupSource::UserUnit(u) => u,
        }
    }

    pub fn source_label(&self) -> &'static str {
        match self.source {
            StartupSource::Autostart { .. } => "Autostart entry",
            StartupSource::UserUnit(_) => "systemd user unit",
        }
    }
}

pub fn user_autostart_dir() -> PathBuf {
    crate::util::config_home().join("autostart")
}

pub fn system_autostart_dirs() -> Vec<PathBuf> {
    std::env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/etc/xdg".into())
        .split(':')
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join("autostart"))
        .collect()
}

fn read_dir_desktop(dir: &Path) -> Vec<(String, PathBuf)> {
    std::fs::read_dir(dir)
        .map(|r| {
            r.flatten()
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                .filter(|(n, _)| n.ends_with(".desktop"))
                .collect()
        })
        .unwrap_or_default()
}

/// The file whose package tells an item's publisher: its program, or the unit file.
fn publisher_file(it: &StartupItem) -> Option<PathBuf> {
    match it.source {
        // `flatpak run ...` would name flatpak's own publisher, not the app's.
        StartupSource::Autostart { .. } => resolve_program(&it.command).map(PathBuf::from).filter(|p| !p.ends_with("flatpak")),
        StartupSource::UserUnit(_) => it.file.clone(),
    }
}

fn resolve_program(exec: &str) -> Option<String> {
    let toks = tokenize(exec);
    let first = toks.iter().find(|t| !t.contains('=') && t.as_str() != "env")?;
    if first.starts_with('/') {
        return Some(first.clone());
    }
    crate::util::which(&exec_program(exec)?).map(|p| p.to_string_lossy().into_owned())
}

/// Load autostart entries (user overrides system by file id).
pub fn load_autostart(user_dir: &Path, system_dirs: &[PathBuf], current_desktop: &str) -> Vec<StartupItem> {
    let mut by_id: HashMap<String, (Option<PathBuf>, Option<PathBuf>)> = HashMap::new();
    for d in system_dirs.iter().rev() {
        for (id, p) in read_dir_desktop(d) {
            by_id.entry(id).or_default().0 = Some(p);
        }
    }
    for (id, p) in read_dir_desktop(user_dir) {
        by_id.entry(id).or_default().1 = Some(p);
    }
    let mut out = Vec::new();
    for (id, (sys, user)) in by_id {
        if id == crate::startup_impact::RECORDER_ID {
            continue;
        }
        let file = user.clone().or_else(|| sys.clone());
        let Some(path) = file.clone() else { continue };
        let Some(e) = std::fs::read_to_string(&path).ok().and_then(|s| parse_desktop(&id, path.clone(), &s)) else {
            continue;
        };
        if !desktop::shown_in(&e, current_desktop) {
            continue;
        }
        out.push(StartupItem {
            name: e.name.clone(),
            publisher: None,
            enabled: !e.hidden && e.gnome_autostart_enabled != Some(false),
            impact: Impact::NotMeasured,
            source: StartupSource::Autostart { id: id.clone(), system_path: sys, user_path: user },
            command: e.exec.clone(),
            comment: e.comment.clone(),
            icon: e.icon.as_deref().and_then(crate::icons::resolve),
            file,
            measured: None,
            running: false,
            disabled_at: None,
        });
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Everything shown on the Startup page plus the "Last BIOS time", with measured impact, running
/// state and disabled time filled in.
pub fn load_startup() -> (Vec<StartupItem>, Option<Duration>) {
    use crate::startup_impact as si;
    let (mut items, bios) = load_startup_items(true);
    let impact = si::load_impact(&si::impact_path());
    let disabled = si::load_disabled_times(&si::state_path());
    let ms = si::matchers(&items);
    let running = si::running_now(&ms, &si::scan_procs(unsafe { libc::getuid() }));
    for it in &mut items {
        let key = it.key().to_string();
        if let Some(m) = impact.items.get(&key) {
            it.measured = Some(*m);
            it.impact = m.impact();
        }
        it.running = running.contains(&key);
        if !it.enabled {
            it.disabled_at = disabled.get(&key).copied().or_else(|| {
                // Fall back to when the user's override file was written.
                match &it.source {
                    StartupSource::Autostart { user_path: Some(p), .. } => std::fs::metadata(p).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs()),
                    _ => None,
                }
            });
        }
    }
    (items, bios)
}

/// Startup items and BIOS time, without the impact/running/disabled-time enrichment.
pub fn load_startup_items(with_publisher: bool) -> (Vec<StartupItem>, Option<Duration>) {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let mut items = load_autostart(&user_autostart_dir(), &system_autostart_dirs(), &desktop);
    let blame = crate::util::run_capture("systemd-analyze", &["--user", "blame", "--no-pager"])
        .map(|s| psd::parse_blame(&s))
        .unwrap_or_default();
    if let Some(files) = crate::util::run_capture(
        "systemctl",
        &["--user", "list-unit-files", "--type=service", "--no-legend", "--no-pager"],
    ) {
        for (unit, state) in psd::parse_list_unit_files(&files) {
            if state != "enabled" && state != "disabled" {
                continue;
            }
            let desc = crate::util::run_capture("systemctl", &["--user", "show", "-p", "Description,ExecStart,FragmentPath", "--value", &unit])
                .unwrap_or_default();
            let mut lines = desc.lines();
            let description = lines.next().unwrap_or("").trim().to_string();
            let exec = lines.next().unwrap_or("").to_string();
            let fragment = lines.next().map(|l| PathBuf::from(l.trim())).filter(|p| !p.as_os_str().is_empty());
            // Don't list the desktop session's own plumbing (units shipped in /usr/lib that are 'static' are skipped above).
            let command = exec
                .split("argv[]=")
                .nth(1)
                .map(|s| s.split(" ;").next().unwrap_or("").trim().to_string())
                .unwrap_or_default();
            // Disabled units shipped by the OS are not "startup apps"; only show disabled ones the user owns.
            let user_owned = fragment.as_ref().map(|f| f.starts_with(crate::util::home())).unwrap_or(false);
            if state == "disabled" && !user_owned {
                continue;
            }
            let impact = blame.get(&unit).map(|d| Impact::from_duration(*d)).unwrap_or(Impact::NotMeasured);
            items.push(StartupItem {
                name: if description.is_empty() { unit.clone() } else { description },
                publisher: None,
                enabled: state == "enabled",
                impact,
                source: StartupSource::UserUnit(unit),
                command,
                comment: None,
                icon: ["system-run", "application-x-executable"].iter().find_map(|n| crate::icons::resolve(n)),
                file: fragment,
                measured: None,
                running: false,
                disabled_at: None,
            });
        }
    }
    if with_publisher {
        let files: Vec<Option<PathBuf>> = items.iter().map(publisher_file).collect();
        let found = crate::packages::lookup_all(&files.iter().flatten().cloned().collect::<Vec<_>>());
        for (it, f) in items.iter_mut().zip(files) {
            it.publisher = f.and_then(|f| found.get(&f)?.publisher.clone());
        }
    }
    let bios = crate::util::run_capture("systemd-analyze", &["--no-pager"]).and_then(|s| psd::parse_firmware_time(&s));
    (items, bios)
}

/// Enable/disable a startup item. For autostart files, writes the user copy.
pub fn set_enabled(source: &StartupSource, enable: bool) -> std::io::Result<()> {
    set_enabled_inner(source, enable)?;
    let key = match source {
        StartupSource::Autostart { id, .. } => id,
        StartupSource::UserUnit(u) => u,
    };
    let _ = crate::startup_impact::note_enabled(&crate::startup_impact::state_path(), key, enable, crate::util::now_unix());
    Ok(())
}

fn set_enabled_inner(source: &StartupSource, enable: bool) -> std::io::Result<()> {
    match source {
        StartupSource::Autostart { id, system_path, user_path } => {
            set_autostart_enabled(&user_autostart_dir(), id, system_path.as_deref(), user_path.as_deref(), enable)
        }
        StartupSource::UserUnit(unit) => {
            let verb = if enable { "enable" } else { "disable" };
            let st = std::process::Command::new("systemctl").args(["--user", verb, unit]).status()?;
            if st.success() {
                Ok(())
            } else {
                Err(std::io::Error::other(format!("systemctl --user {verb} {unit} failed")))
            }
        }
    }
}

pub fn set_autostart_enabled(
    user_dir: &Path,
    id: &str,
    system_path: Option<&Path>,
    user_path: Option<&Path>,
    enable: bool,
) -> std::io::Result<()> {
    let target = user_dir.join(id);
    let src = user_path.or(system_path).ok_or_else(|| std::io::Error::other("no desktop file"))?;
    let text = std::fs::read_to_string(src)?;
    let text = set_key(&text, "Hidden", if enable { "false" } else { "true" });
    let text = set_key(&text, "X-GNOME-Autostart-enabled", if enable { "true" } else { "false" });
    // Often a link to the program's own launcher, which must stay in the menu.
    crate::util::write_atomic(&target, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disable_and_enable_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let sys = tmp.path().join("sys");
        let user = tmp.path().join("user");
        std::fs::create_dir_all(&sys).unwrap();
        std::fs::write(sys.join("foo.desktop"), "[Desktop Entry]\nName=Foo\nExec=foo\n").unwrap();
        let items = load_autostart(&user, std::slice::from_ref(&sys), "X-Cinnamon");
        assert_eq!(items.len(), 1);
        assert!(items[0].enabled);
        let StartupSource::Autostart { id, system_path, user_path } = &items[0].source else { panic!() };
        set_autostart_enabled(&user, id, system_path.as_deref(), user_path.as_deref(), false).unwrap();
        let t = std::fs::read_to_string(user.join("foo.desktop")).unwrap();
        assert!(t.contains("Hidden=true"));
        assert!(t.contains("X-GNOME-Autostart-enabled=false"));
        let items = load_autostart(&user, std::slice::from_ref(&sys), "X-Cinnamon");
        assert!(!items[0].enabled);
        let StartupSource::Autostart { id, system_path, user_path } = &items[0].source else { panic!() };
        set_autostart_enabled(&user, id, system_path.as_deref(), user_path.as_deref(), true).unwrap();
        let items = load_autostart(&user, &[sys], "X-Cinnamon");
        assert!(items[0].enabled);
    }

    #[test]
    fn disabling_a_linked_entry_leaves_the_launcher_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let (launcher, user) = (tmp.path().join("foo.desktop"), tmp.path().join("autostart"));
        std::fs::create_dir(&user).unwrap();
        std::fs::write(&launcher, "[Desktop Entry]\nName=Foo\nExec=foo\n").unwrap();
        std::os::unix::fs::symlink(&launcher, user.join("foo.desktop")).unwrap();
        set_autostart_enabled(&user, "foo.desktop", None, Some(&user.join("foo.desktop")), false).unwrap();
        assert!(!load_autostart(&user, &[], "X-Cinnamon")[0].enabled);
        assert!(!std::fs::read_to_string(&launcher).unwrap().contains("Hidden"));
    }

    #[test]
    fn recorder_entry_is_hidden() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(crate::startup_impact::RECORDER_ID), "[Desktop Entry]\nName=Rec\nExec=linuxtm --record-startup\n").unwrap();
        std::fs::write(tmp.path().join("a.desktop"), "[Desktop Entry]\nName=A\nExec=a\n").unwrap();
        let v = load_autostart(tmp.path(), &[], "X-Cinnamon");
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].key(), "a.desktop");
    }

    #[test]
    fn publisher_comes_from_the_program() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.desktop"), "[Desktop Entry]\nName=A\nExec=/opt/a/a --hidden\n").unwrap();
        std::fs::write(tmp.path().join("b.desktop"), "[Desktop Entry]\nName=B\nExec=/usr/bin/flatpak run org.b.B\n").unwrap();
        let v = load_autostart(tmp.path(), &[], "X-Cinnamon");
        assert_eq!(publisher_file(&v[0]), Some(PathBuf::from("/opt/a/a")));
        assert_eq!(publisher_file(&v[1]), None);
    }

    #[test]
    fn only_show_in_filters() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("g.desktop"), "[Desktop Entry]\nName=G\nExec=g\nOnlyShowIn=GNOME;\n").unwrap();
        assert!(load_autostart(&tmp.path().join("none"), &[tmp.path().to_path_buf()], "X-Cinnamon").is_empty());
    }

    #[test]
    fn impact_bands() {
        assert_eq!(Impact::from_duration(Duration::from_millis(100)), Impact::Low);
        assert_eq!(Impact::from_duration(Duration::from_millis(500)), Impact::Medium);
        assert_eq!(Impact::from_duration(Duration::from_secs(2)), Impact::High);
    }
}
