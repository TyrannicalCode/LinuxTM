//! The tabbed Properties sheet for a process or a startup item.

use super::dialogs::{kv_grid, Dialog};
use crate::collect::Snapshot;
use crate::startup::StartupItem;
use crate::util;
use egui::RichText;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

type Rows = Vec<(String, String)>;

pub struct Properties {
    title: String,
    icon: Option<PathBuf>,
    tabs: Vec<(&'static str, Rows)>,
    tab: usize,
    /// Executable and cgroup unit whose package is shown on the Details tab. Looked up while the sheet
    /// is open, because the answer can take a moment.
    package_of: Option<(Option<PathBuf>, Option<String>)>,
}

fn dash() -> String {
    "—".into()
}

fn rows<const N: usize>(r: [(&str, String); N]) -> Rows {
    r.into_iter().map(|(k, v)| (k.to_string(), if v.is_empty() { dash() } else { v })).collect()
}

fn time(t: std::io::Result<SystemTime>) -> String {
    // Some filesystems give 0 for a time they don't keep.
    t.ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).filter(|d| d.as_secs() > 0).map_or_else(dash, |d| util::fmt_unix_local(d.as_secs()))
}

fn size(bytes: u64) -> String {
    if bytes < 1024 { util::fmt_bytes(bytes) } else { format!("{} ({bytes} bytes)", util::fmt_bytes(bytes)) }
}

/// "Program (ELF)", "Script (/bin/sh)", … from the first bytes of a file.
fn file_type(path: &Path) -> String {
    use std::io::Read;
    let mut b = Vec::new();
    // Only regular files: opening a FIFO or device could block.
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) || std::fs::File::open(path).and_then(|f| f.take(128).read_to_end(&mut b)).is_err() {
        return dash();
    }
    if b.starts_with(b"\x7fELF") {
        return "Program (ELF)".into();
    }
    if let Some(l) = b.strip_prefix(b"#!") {
        let line = l.split(|c| *c == b'\n').next().unwrap_or(l);
        return format!("Script ({})", String::from_utf8_lossy(line).trim());
    }
    match path.extension().and_then(|e| e.to_str()) {
        Some("desktop") => "Desktop entry".into(),
        Some("service") => "systemd service".into(),
        _ => "File".into(),
    }
}

/// "Read, write, run" for one rwx triple.
fn rwx(bits: u32) -> String {
    let v: Vec<&str> = [(4, "Read"), (2, "Write"), (1, "Run")].into_iter().filter(|(b, _)| bits & b != 0).map(|x| x.1).collect();
    if v.is_empty() { "None".into() } else { v.join(", ") }
}

fn mode_text(mode: u32) -> String {
    let mut s: String = (0..9).map(|i| if mode & (0o400 >> i) != 0 { ['r', 'w', 'x'][i % 3] } else { '-' }).collect();
    s.push_str(&format!(" ({:04o})", mode & 0o7777));
    s
}

/// Name of a user or group id in /etc/passwd or /etc/group text (both are name:x:id:…).
fn id_name(db: &str, id: u32) -> String {
    db.lines()
        .find_map(|l| {
            let mut f = l.split(':');
            let name = f.next()?;
            (f.nth(1)?.parse() == Ok(id)).then(|| name.to_string())
        })
        .unwrap_or_else(|| id.to_string())
}

/// Rows for the General and Security tabs of a file.
fn file_rows(path: &Path) -> (Rows, Rows) {
    let Ok(m) = std::fs::metadata(path) else {
        return (rows([("Location", path.display().to_string()), ("File", "Not readable, or no longer on disk (a program may have been updated)".into())]), Vec::new());
    };
    let general = rows([
        ("Type of file", file_type(path)),
        ("Location", path.parent().map(|p| p.display().to_string()).unwrap_or_default()),
        ("Size", size(m.len())),
        ("Size on disk", size(m.blocks() * 512)),
        ("Created", time(m.created())),
        ("Modified", time(m.modified())),
        ("Accessed", time(m.accessed())),
    ]);
    let db = |f| std::fs::read_to_string(f).unwrap_or_default();
    let mode = m.mode();
    let owner = id_name(&db("/etc/passwd"), m.uid());
    let group = id_name(&db("/etc/group"), m.gid());
    let special: Vec<&str> = [(0o4000, "Runs as its owner (setuid)"), (0o2000, "Runs as its group (setgid)")].into_iter().filter(|(b, _)| mode & b != 0).map(|x| x.1).collect();
    let mut security = vec![
        ("File".to_string(), path.display().to_string()),
        (format!("Owner ({owner})"), rwx(mode >> 6)),
        (format!("Group ({group})"), rwx(mode >> 3)),
        ("Everyone else".to_string(), rwx(mode)),
        ("Mode".to_string(), mode_text(mode)),
    ];
    if !special.is_empty() {
        security.push(("Special".to_string(), special.join(", ")));
    }
    (general, security)
}

/// Security of the running process: its user, capabilities and confinement.
fn process_security(snap: &Snapshot, pid: i32, uid: u32, euid: u32) -> Rows {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let field = |k: &str| status.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(':')).map(|v| v.trim().to_string());
    let caps = match field("CapEff").and_then(|c| u64::from_str_radix(&c, 16).ok()) {
        Some(0) => "None".into(),
        Some(c) => format!("{} ({c:#x})", c.count_ones()),
        None => dash(),
    };
    let label = std::fs::read_to_string(format!("/proc/{pid}/attr/current")).map(|s| s.trim_matches(['\0', '\n', ' ']).to_string()).unwrap_or_default();
    rows([
        ("Runs as", if uid == euid { snap.user_name(uid) } else { format!("{} (started by {})", snap.user_name(euid), snap.user_name(uid)) }),
        ("Elevated", (if euid == 0 { "Yes" } else { "No" }).into()),
        ("Kernel capabilities in use", caps),
        ("Security label", label),
        (
            "System call filter (seccomp)",
            match field("Seccomp").as_deref() {
                Some("0") => "Off".into(),
                Some(_) => "On".into(),
                None => dash(),
            },
        ),
        (
            "Can gain privileges",
            match field("NoNewPrivs").as_deref() {
                Some("0") => "Yes".into(),
                Some(_) => "No".into(),
                None => dash(),
            },
        ),
    ])
}

/// Build the Properties sheet for a process.
pub fn process(snap: &Snapshot, pid: i32) -> Dialog {
    let Some(p) = snap.proc(pid) else {
        return Dialog::Error { title: "Properties".into(), body: "The process is no longer running.".into(), retry: None };
    };
    let s = &p.sample;
    let dir = format!("/proc/{pid}");
    let cwd = std::fs::read_link(format!("{dir}/cwd")).map(|p| p.display().to_string()).unwrap_or_default();
    let wchan = std::fs::read_to_string(format!("{dir}/wchan")).ok().filter(|w| w != "0").unwrap_or_default();
    let env_count = std::fs::read(format!("{dir}/environ")).map(|b| b.split(|c| *c == 0).filter(|x| !x.is_empty()).count().to_string()).unwrap_or_default();
    let start_secs = snap.boot_time + s.starttime / crate::sys::clk_tck();
    let description = snap.descriptions.get(&pid).cloned().unwrap_or_default();

    let mut general = rows([("Name", snap.name_of(pid)), ("Description", description)]);
    let mut security = process_security(snap, pid, s.uid, s.euid);
    match &s.info.exe {
        Some(exe) => {
            general.push(("File name".into(), exe.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(dash)));
            let (g, sec) = file_rows(exe);
            general.extend(g);
            security.extend(sec);
        }
        None => general.push(("Location".into(), if s.info.kernel_thread { "Part of the Linux kernel".into() } else { dash() })),
    }
    let process = rows([
        ("Process name", s.info.name.clone()),
        ("PID", pid.to_string()),
        ("Parent PID", s.ppid.to_string()),
        ("Command line", s.info.cmdline.join(" ")),
        ("Working directory", cwd),
        ("Started", util::fmt_unix_local(start_secs)),
        ("CPU time", util::fmt_hms(p.cpu_time)),
        ("Threads", s.threads.to_string()),
        ("Open handles (file descriptors)", s.fds.map(|f| f.to_string()).unwrap_or_default()),
        ("Memory (private working set)", util::fmt_bytes(p.private_bytes)),
        ("Working set (RSS)", util::fmt_bytes(s.mem.vm_rss)),
        ("Peak working set", util::fmt_bytes(s.mem.vm_hwm)),
        ("Commit size", util::fmt_bytes(s.mem.commit())),
        ("Virtual size", util::fmt_bytes(s.mem.vm_size)),
        ("Nice / policy", format!("{} / {}", s.nice, s.policy)),
        ("Allowed CPUs", s.mem.cpus_allowed_list.clone()),
        ("Control group", s.info.cgroup_path.clone().unwrap_or_default()),
        ("systemd unit", s.info.cgroup_unit.clone().unwrap_or_default()),
        ("Environment variables", env_count),
        ("Wait channel", wchan),
    ]);
    let details = rows([("Architecture", s.info.arch.to_string()), ("Platform", s.info.bits.map(|b| format!("{b}-bit")).unwrap_or_default())]);
    Dialog::Properties(Properties {
        title: format!("{} properties", snap.name_of(pid)),
        icon: snap.icons.get(&pid).cloned(),
        tabs: vec![("General", general), ("Process", process), ("Security", security), ("Details", details)],
        tab: 0,
        package_of: Some((s.info.exe.clone(), s.info.cgroup_unit.clone())),
    })
}

/// Build the Properties sheet for a startup item.
pub fn startup_item(it: &StartupItem) -> Dialog {
    let mut general = rows([("Name", it.name.clone()), ("Description", it.comment.clone().unwrap_or_default()), ("Publisher", it.publisher.clone().unwrap_or_default()), ("Command", it.command.clone())]);
    let startup = rows([
        ("Status", (if it.enabled { "Enabled" } else { "Disabled" }).into()),
        ("Startup impact", it.impact.label().into()),
        ("CPU at startup", it.measured.map(|m| format!("{} ms", m.cpu_ms)).unwrap_or_default()),
        ("Disk I/O at startup", it.measured.map(|m| util::fmt_bytes(m.disk_bytes)).unwrap_or_default()),
        ("Running now", (if it.running { "Yes" } else { "No" }).into()),
        ("Source", it.source_label().into()),
    ]);
    let mut tabs = Vec::new();
    match &it.file {
        Some(f) => {
            let (g, sec) = file_rows(f);
            general.push(("File name".into(), f.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(dash)));
            general.extend(g);
            tabs.extend([("General", general), ("Startup", startup)]);
            if !sec.is_empty() {
                tabs.push(("Security", sec));
            }
        }
        None => tabs.extend([("General", general), ("Startup", startup)]),
    }
    Dialog::Properties(Properties { title: format!("{} properties", it.name), icon: it.icon.clone(), tabs, tab: 0, package_of: None })
}

impl Properties {
    fn rows(&self, tab: usize) -> Rows {
        let (name, mut r) = self.tabs[tab].clone();
        if let Some((exe, unit)) = self.package_of.as_ref().filter(|_| name == "Details") {
            let i = crate::packages::for_process(exe.as_deref(), unit.as_deref()).unwrap_or_default();
            r.extend(rows([("Package", i.package), ("Package version", i.version.unwrap_or_default()), ("Publisher", i.publisher.unwrap_or_default())]));
        }
        r
    }

    /// Every tab as text.
    fn text(&self) -> String {
        (0..self.tabs.len())
            .map(|i| {
                let body: Vec<String> = self.rows(i).into_iter().map(|(k, v)| format!("{k}: {v}")).collect();
                format!("[{}]\n{}", self.tabs[i].0, body.join("\n"))
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Draw the sheet; true when it was closed.
    pub fn show(&mut self, ui: &mut egui::Ui) -> bool {
        // A fixed size, so the sheet does not jump when the tab changes.
        ui.set_min_width(520.0);
        ui.horizontal(|ui| {
            super::theme::app_icon(ui, self.icon.as_deref(), &self.title, 24.0);
            ui.label(RichText::new(&self.title).size(17.0).strong());
        });
        ui.add_space(6.0);
        // Ctrl+Tab belongs to the pages, so the arrow keys switch tabs here.
        let (left, right) = ui.input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight)));
        let n = self.tabs.len();
        if left {
            self.tab = (self.tab + n - 1) % n;
        }
        if right {
            self.tab = (self.tab + 1) % n;
        }
        ui.horizontal(|ui| {
            for (i, (name, _)) in self.tabs.iter().enumerate() {
                ui.selectable_value(&mut self.tab, i, *name);
            }
        });
        ui.separator();
        let rows = self.rows(self.tab);
        egui::ScrollArea::vertical().id_salt(("properties", self.tab)).auto_shrink([false, false]).max_height(400.0).show(ui, |ui| kv_grid(ui, &rows));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Copy").on_hover_text("Copy every tab as text").clicked() {
                ui.ctx().copy_text(self.text());
            }
            ui.button("Close").clicked()
        })
        .inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_text() {
        assert_eq!(rwx(0o755 >> 6), "Read, Write, Run");
        assert_eq!(rwx(0o750), "None");
        assert_eq!(mode_text(0o104755), "rwxr-xr-x (4755)");
        assert_eq!(id_name("root:x:0:0:r:/:/bin/sh\nme:x:1000:1000::/:/bin/sh\n", 1000), "me");
        assert_eq!(id_name("root:x:0:\n", 7), "7");
    }

    #[test]
    fn file_tabs() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("run.sh");
        std::fs::write(&f, "#!/bin/sh\ntrue\n").unwrap();
        let (general, security) = file_rows(&f);
        assert!(general.contains(&("Type of file".into(), "Script (/bin/sh)".into())));
        assert!(general.contains(&("Size".into(), "15 B".into())));
        assert!(security.iter().any(|(k, _)| k.starts_with("Owner (")));
        assert_eq!(file_type(d.path()), "—");
        assert!(file_rows(&d.path().join("gone")).1.is_empty());
    }

    #[test]
    fn process_sheet_has_tabs() {
        let mut c = crate::collect::Collector::new(Default::default());
        let snap = c.sample_once();
        let Dialog::Properties(p) = process(&snap, std::process::id() as i32) else { panic!("no sheet") };
        assert_eq!(p.tabs.iter().map(|t| t.0).collect::<Vec<_>>(), ["General", "Process", "Security", "Details"]);
        let t = p.text();
        assert!(t.contains("[Security]") && t.contains("Program (ELF)") && t.contains("Package version"), "{t}");
        assert!(matches!(process(&snap, -5), Dialog::Error { .. }));
    }
}
