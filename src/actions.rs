//! Things the user can do to processes, services, startup items and sessions.
//! All of them run on a worker thread; results come back to the UI as messages.

use crate::parse::proc as pp;
use crate::startup::StartupSource;
use crate::sys;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Realtime,
    High,
    AboveNormal,
    Normal,
    BelowNormal,
    Low,
}

impl Priority {
    pub const ALL: [Priority; 6] = [
        Priority::Realtime,
        Priority::High,
        Priority::AboveNormal,
        Priority::Normal,
        Priority::BelowNormal,
        Priority::Low,
    ];
    pub fn nice(self) -> i32 {
        match self {
            Priority::Realtime => -20,
            Priority::High => -10,
            Priority::AboveNormal => -5,
            Priority::Normal => 0,
            Priority::BelowNormal => 5,
            Priority::Low => 19,
        }
    }
    pub fn from_nice(nice: i32, policy: u32) -> Priority {
        if policy == sys::SCHED_RR || policy == sys::SCHED_FIFO {
            return Priority::Realtime;
        }
        match nice {
            i32::MIN..=-8 => Priority::High,
            -7..=-3 => Priority::AboveNormal,
            -2..=2 => Priority::Normal,
            3..=12 => Priority::BelowNormal,
            _ => Priority::Low,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Priority::Realtime => "Realtime",
            Priority::High => "High",
            Priority::AboveNormal => "Above normal",
            Priority::Normal => "Normal",
            Priority::BelowNormal => "Below normal",
            Priority::Low => "Low",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceVerb {
    Start,
    Stop,
    Restart,
    Enable,
    Disable,
}

impl ServiceVerb {
    pub fn arg(self) -> &'static str {
        match self {
            ServiceVerb::Start => "start",
            ServiceVerb::Stop => "stop",
            ServiceVerb::Restart => "restart",
            ServiceVerb::Enable => "enable",
            ServiceVerb::Disable => "disable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionVerb {
    Lock,
    Terminate,
    /// Switch to this session ("Connect").
    Activate,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    EndTask { pid: i32, starttime: u64 },
    EndTree { pid: i32, starttime: u64 },
    Kill { pid: i32 },
    SetPriority { pid: i32, prio: Priority },
    SetAffinity { pid: i32, cpus: Vec<usize> },
    Suspend { pid: i32 },
    Resume { pid: i32 },
    Efficiency { pid: i32, on: bool },
    OpenLocation(PathBuf),
    SearchOnline(String),
    RunCommand { cmd: String, admin: bool },
    Service { unit: String, verb: ServiceVerb, user: bool },
    Startup { source: StartupSource, enable: bool },
    Session { id: String, verb: SessionVerb },
    Dump { pid: i32, name: String },
    Raise { pid: i32 },
    OpenProgram(Vec<String>),
    /// Give Ctrl+Shift+Esc to LinuxTM, or take it away.
    Shortcut { on: bool },
    Elevated(Vec<String>),
    /// Restart a desktop shell process (panel, desktop icons) the way it supports.
    RestartShell { pid: i32, starttime: u64, name: String },
    /// Show a desktop notification in another user's (or your own) session.
    SendMessage { user: String, uid: u32, title: String, body: String },
}

/// How to restart a known desktop shell: (end the old process first, command to run).
pub fn restart_argv(name: &str) -> Option<(bool, &'static [&'static str])> {
    Some(match name {
        "cinnamon" => (false, &["cinnamon", "--replace"]),
        "plasmashell" => (false, &["plasmashell", "--replace"]),
        "xfce4-panel" => (false, &["xfce4-panel", "-r"]),
        "mate-panel" => (false, &["mate-panel", "--replace"]),
        "budgie-panel" => (false, &["budgie-panel", "--replace"]),
        "nemo-desktop" => (true, &["nemo-desktop"]),
        "xfdesktop" => (true, &["xfdesktop"]),
        "caja" => (true, &["caja", "-n"]),
        _ => return None,
    })
}

fn notify_argv(title: &str, body: &str) -> Vec<String> {
    ["notify-send", "-a", "LinuxTM", "-i", "linuxtm", title, body].iter().map(|s| s.to_string()).collect()
}

impl Action {
    pub fn describe(&self) -> String {
        match self {
            Action::EndTask { pid, .. } => format!("End task (PID {pid})"),
            Action::EndTree { pid, .. } => format!("End process tree (PID {pid})"),
            Action::Kill { pid } => format!("Kill (PID {pid})"),
            Action::SetPriority { pid, prio } => format!("Set priority of PID {pid} to {}", prio.label()),
            Action::SetAffinity { pid, .. } => format!("Set affinity of PID {pid}"),
            Action::Suspend { pid } => format!("Suspend PID {pid}"),
            Action::Resume { pid } => format!("Resume PID {pid}"),
            Action::Efficiency { pid, on } => format!("Efficiency mode {} for PID {pid}", if *on { "on" } else { "off" }),
            Action::OpenLocation(p) => format!("Open {}", p.display()),
            Action::SearchOnline(q) => format!("Search online for {q}"),
            Action::RunCommand { cmd, .. } => format!("Run {cmd}"),
            Action::Service { unit, verb, .. } => format!("{} {unit}", verb.arg()),
            Action::Startup { enable, .. } => (if *enable { "Enable startup item" } else { "Disable startup item" }).into(),
            Action::Session { verb, id } => format!("{:?} session {id}", verb),
            Action::Dump { pid, .. } => format!("Create dump file of PID {pid}"),
            Action::Raise { pid } => format!("Switch to PID {pid}"),
            Action::OpenProgram(a) => format!("Open {}", a.join(" ")),
            Action::Elevated(a) => a.join(" "),
            Action::Shortcut { .. } => "Set the Ctrl+Shift+Esc shortcut".into(),
            Action::RestartShell { name, .. } => format!("Restart {name}"),
            Action::SendMessage { user, .. } => format!("Send message to {user}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ActionError {
    PermissionDenied { action: Action },
    NoSuchProcess,
    Failed(String),
}

impl std::fmt::Display for ActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ActionError::PermissionDenied { .. } => write!(f, "Access is denied. This needs administrator rights."),
            ActionError::NoSuchProcess => write!(f, "The process is no longer running."),
            ActionError::Failed(s) => write!(f, "{s}"),
        }
    }
}

fn map_err(e: io::Error, a: &Action) -> ActionError {
    match e.raw_os_error() {
        Some(libc::EPERM) | Some(libc::EACCES) => ActionError::PermissionDenied { action: a.clone() },
        Some(libc::ESRCH) => ActionError::NoSuchProcess,
        _ => ActionError::Failed(e.to_string()),
    }
}

fn starttime_of(pid: i32) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    pp::parse_pid_stat(&s).map(|s| s.starttime)
}

/// All descendants of `root` (children before parents), then root itself.
pub fn descendants(parent_of: &HashMap<i32, i32>, root: i32) -> Vec<i32> {
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for (&pid, &ppid) in parent_of {
        children.entry(ppid).or_default().push(pid);
    }
    for v in children.values_mut() {
        v.sort();
    }
    fn walk(c: &HashMap<i32, Vec<i32>>, p: i32, out: &mut Vec<i32>) {
        if let Some(kids) = c.get(&p) {
            for &k in kids {
                walk(c, k, out);
                out.push(k);
            }
        }
    }
    let mut out = Vec::new();
    walk(&children, root, &mut out);
    out.push(root);
    out
}

fn live_parent_map() -> HashMap<i32, i32> {
    crate::collect::process::list_pids(Path::new("/proc"))
        .into_iter()
        .filter_map(|pid| {
            let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            Some((pid, pp::parse_pid_stat(&s)?.ppid))
        })
        .collect()
}

fn service_argv(unit: &str, verb: ServiceVerb, user: bool, init_d: &Path) -> Vec<String> {
    // For a service that also has an old init script, systemctl changes the script's boot links itself,
    // as whoever runs it. Only root may, and systemd asks for a password for its own part only.
    let boot = matches!(verb, ServiceVerb::Enable | ServiceVerb::Disable);
    let as_root = boot && !user && sys::uid() != 0 && init_d.join(unit.trim_end_matches(".service")).exists();
    let words = [as_root.then_some("pkexec"), Some("systemctl"), user.then_some("--user"), Some(verb.arg()), Some(unit)];
    words.into_iter().flatten().map(String::from).collect()
}

/// The pkexec command line that performs `a` as root, when one exists.
pub fn elevate(a: &Action) -> Option<Vec<String>> {
    let v = |x: &[&str]| Some(x.iter().map(|s| s.to_string()).collect());
    match a {
        Action::EndTask { pid, .. } => v(&["pkexec", "kill", "-TERM", &pid.to_string()]),
        Action::Kill { pid } => v(&["pkexec", "kill", "-KILL", &pid.to_string()]),
        Action::EndTree { pid, .. } => {
            let pids: Vec<String> = descendants(&live_parent_map(), *pid).iter().map(|p| p.to_string()).collect();
            let mut out = vec!["pkexec".to_string(), "kill".into(), "-KILL".into()];
            out.extend(pids);
            Some(out)
        }
        Action::SendMessage { user, uid, title, body } => {
            let mut a: Vec<String> = ["pkexec", "runuser", "-u", user, "--", "env"].iter().map(|s| s.to_string()).collect();
            a.push(format!("DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{uid}/bus"));
            a.extend(notify_argv(title, body));
            Some(a)
        }
        Action::SetPriority { pid, prio: Priority::Realtime } => v(&["pkexec", "chrt", "-r", "-p", "1", &pid.to_string()]),
        Action::SetPriority { pid, prio } => v(&["pkexec", "renice", "-n", &prio.nice().to_string(), "-p", &pid.to_string()]),
        Action::SetAffinity { pid, cpus } => {
            let mut mask = vec![false; cpus.iter().copied().max().unwrap_or(0) + 1];
            for &c in cpus {
                mask[c] = true;
            }
            v(&["pkexec", "taskset", "-pc", &pp::list_from_affinity(&mask), &pid.to_string()])
        }
        Action::Suspend { pid } => v(&["pkexec", "kill", "-STOP", &pid.to_string()]),
        Action::Resume { pid } => v(&["pkexec", "kill", "-CONT", &pid.to_string()]),
        Action::Efficiency { pid, on: true } => v(&["pkexec", "chrt", "-i", "-p", "0", &pid.to_string()]),
        Action::Efficiency { pid, on: false } => v(&["pkexec", "chrt", "-o", "-p", "0", &pid.to_string()]),
        _ => None,
    }
}

fn spawn_detached(argv: &[String]) -> Result<String, ActionError> {
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ActionError::Failed(format!("Could not start {}: {e}", argv[0])))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(format!("Started {}", argv[0]))
}

fn run_checked(argv: &[String]) -> Result<String, ActionError> {
    let out = Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| ActionError::Failed(format!("Could not run {}: {e}", argv[0])))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        // pkexec: 126 = dismissed, 127 = not authorized
        match out.status.code() {
            Some(126) if argv[0] == "pkexec" => Err(ActionError::Failed("Authentication was cancelled.".into())),
            Some(127) if argv[0] == "pkexec" => Err(ActionError::Failed("Not authorized.".into())),
            _ => Err(ActionError::Failed(if err.is_empty() { format!("{} failed", argv[0]) } else { err })),
        }
    }
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn check_alive(pid: i32, starttime: u64) -> Result<(), ActionError> {
    match starttime_of(pid) {
        Some(s) if s == starttime || starttime == 0 => Ok(()),
        _ => Err(ActionError::NoSuchProcess),
    }
}

/// Perform an action (blocking).
pub fn perform(a: &Action) -> Result<String, ActionError> {
    let e = |r: io::Result<()>| r.map_err(|err| map_err(err, a));
    match a {
        Action::EndTask { pid, starttime } => {
            check_alive(*pid, *starttime)?;
            e(sys::kill(*pid, libc::SIGTERM))?;
            let (pid, st) = (*pid, *starttime);
            std::thread::spawn(move || {
                sys::raise_thread_caps();
                std::thread::sleep(Duration::from_secs(3));
                if starttime_of(pid) == Some(st) || (st == 0 && starttime_of(pid).is_some()) {
                    let _ = sys::kill(pid, libc::SIGKILL);
                }
            });
            Ok("Process ended".into())
        }
        Action::EndTree { pid, starttime } => {
            check_alive(*pid, *starttime)?;
            let pids = descendants(&live_parent_map(), *pid);
            let mut denied = false;
            for p in &pids {
                if let Err(err) = sys::kill(*p, libc::SIGKILL) {
                    if err.raw_os_error() == Some(libc::EPERM) {
                        denied = true;
                    }
                }
            }
            if denied {
                return Err(ActionError::PermissionDenied { action: a.clone() });
            }
            Ok(format!("Ended {} processes", pids.len()))
        }
        Action::Kill { pid } => e(sys::kill(*pid, libc::SIGKILL)).map(|_| "Process killed".into()),
        Action::SetPriority { pid, prio } => {
            if *prio == Priority::Realtime {
                e(sys::set_scheduler(*pid, sys::SCHED_RR, 1))?;
            } else {
                let cur = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|s| pp::parse_pid_stat(&s));
                if cur.map(|c| c.policy != sys::SCHED_OTHER).unwrap_or(false) {
                    e(sys::set_scheduler(*pid, sys::SCHED_OTHER, 0))?;
                }
                e(sys::set_nice(*pid, prio.nice()))?;
            }
            Ok(format!("Priority set to {}", prio.label()))
        }
        Action::SetAffinity { pid, cpus } => {
            if cpus.is_empty() {
                return Err(ActionError::Failed("The process must be allowed to run on at least one processor.".into()));
            }
            e(sys::set_affinity(*pid, cpus)).map(|_| "Affinity updated".into())
        }
        Action::Suspend { pid } => e(sys::kill(*pid, libc::SIGSTOP)).map(|_| "Process suspended".into()),
        Action::Resume { pid } => e(sys::kill(*pid, libc::SIGCONT)).map(|_| "Process resumed".into()),
        Action::Efficiency { pid, on } => {
            if *on {
                e(sys::set_scheduler(*pid, sys::SCHED_IDLE, 0))?;
                e(sys::set_nice(*pid, 19))?;
                Ok("Efficiency mode on".into())
            } else {
                e(sys::set_scheduler(*pid, sys::SCHED_OTHER, 0))?;
                e(sys::set_nice(*pid, 0))?;
                Ok("Efficiency mode off".into())
            }
        }
        Action::OpenLocation(p) => {
            let dir = if p.is_dir() { p.clone() } else { p.parent().map(Path::to_path_buf).unwrap_or_else(|| p.clone()) };
            spawn_detached(&["xdg-open".into(), dir.to_string_lossy().into_owned()])
        }
        Action::SearchOnline(q) => spawn_detached(&["xdg-open".into(), format!("https://duckduckgo.com/?q={}", url_encode(q))]),
        Action::RunCommand { cmd, admin } => {
            if cmd.trim().is_empty() {
                return Err(ActionError::Failed("Type the name of a program to run.".into()));
            }
            let mut argv: Vec<String> = Vec::new();
            if *admin {
                argv.push("pkexec".into());
                argv.push("env".into());
                for k in ["DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
                    if let Ok(v) = std::env::var(k) {
                        argv.push(format!("{k}={v}"));
                    }
                }
            }
            argv.extend(["sh".into(), "-c".into(), cmd.clone()]);
            spawn_detached(&argv)
        }
        Action::Service { unit, verb, user } => {
            run_checked(&service_argv(unit, *verb, *user, Path::new("/etc/init.d"))).map(|_| format!("{} {}", verb.arg(), unit))
        }
        Action::Startup { source, enable } => {
            crate::startup::set_enabled(source, *enable).map_err(|err| ActionError::Failed(err.to_string()))?;
            Ok((if *enable { "Enabled" } else { "Disabled" }).into())
        }
        Action::Session { id, verb } => {
            let v = match verb {
                SessionVerb::Lock => "lock-session",
                SessionVerb::Terminate => "terminate-session",
                SessionVerb::Activate => "activate",
            };
            run_checked(&["loginctl".into(), v.into(), id.clone()]).map(|_| "Done".into())
        }
        Action::Dump { pid, name } => {
            if crate::util::which("gcore").is_none() {
                return Err(ActionError::Failed("Creating dump files needs gdb's gcore (install the gdb package).".into()));
            }
            let dir = crate::util::data_dir().join("dumps");
            std::fs::create_dir_all(&dir).map_err(|e| ActionError::Failed(e.to_string()))?;
            let base = dir.join(format!("{}-{}", name.replace('/', "_"), pid));
            run_checked(&["gcore".into(), "-o".into(), base.to_string_lossy().into_owned(), pid.to_string()])
                .map(|_| format!("Dump written to {}.{pid}", base.display()))
        }
        Action::RestartShell { pid, starttime, name } => {
            let (kill_first, argv) = restart_argv(name).ok_or_else(|| ActionError::Failed(format!("{name} cannot be restarted from here.")))?;
            check_alive(*pid, *starttime)?;
            if kill_first {
                e(sys::kill(*pid, libc::SIGTERM))?;
                for _ in 0..20 {
                    if starttime_of(*pid) != Some(*starttime) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
            let mut cmd = Command::new(&argv[0]);
            {
                use std::os::unix::process::CommandExt;
                // Own process group, so it outlives LinuxTM.
                cmd.process_group(0);
            }
            let mut child = cmd
                .args(&argv[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| ActionError::Failed(format!("Could not restart {name}: {err}")))?;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(format!("Restarted {name}"))
        }
        Action::SendMessage { uid, title, body, .. } => {
            if *uid != sys::uid() {
                return Err(ActionError::PermissionDenied { action: a.clone() });
            }
            if crate::util::which("notify-send").is_none() {
                return Err(ActionError::Failed("Sending messages needs notify-send (package libnotify-bin).".into()));
            }
            run_checked(&notify_argv(title, body)).map(|_| "Message sent".into())
        }
        Action::Raise { pid } => {
            let ok = crate::apps::X11::connect().map(|x| x.activate(*pid)).unwrap_or(false);
            if ok {
                Ok("Switched".into())
            } else {
                Err(ActionError::Failed("That app has no window this desktop lets us switch to.".into()))
            }
        }
        Action::OpenProgram(argv) => spawn_detached(argv),
        Action::Shortcut { on } => crate::shortcut::set(*on).map_err(ActionError::Failed),
        Action::Elevated(argv) => run_checked(argv).map(|_| "Done".into()),
    }
}

pub type ActionResult = (Action, Result<String, ActionError>);

pub struct Worker {
    tx: Sender<Action>,
    results: Receiver<ActionResult>,
}

impl Worker {
    pub fn spawn(ctx: egui::Context) -> Worker {
        let (tx, rx) = channel::<Action>();
        let (rtx, rrx) = channel::<ActionResult>();
        std::thread::Builder::new()
            .name("linuxtm-actions".into())
            .spawn(move || {
                sys::raise_thread_caps();
                for a in rx {
                    let r = perform(&a);
                    if rtx.send((a, r)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            })
            .expect("spawn worker");
        Worker { tx, results: rrx }
    }
    pub fn send(&self, a: Action) {
        let _ = self.tx.send(a);
    }
    pub fn poll(&self) -> Vec<ActionResult> {
        self.results.try_iter().collect()
    }
}

#[cfg(test)]
mod restart_tests {
    #[test]
    fn known_shells() {
        assert_eq!(super::restart_argv("cinnamon"), Some((false, &["cinnamon", "--replace"][..])));
        assert!(super::restart_argv("nemo-desktop").unwrap().0);
        assert!(super::restart_argv("bash").is_none());
        let a = super::elevate(&super::Action::SendMessage { user: "bob".into(), uid: 1001, title: "Hi".into(), body: "Back up".into() }).unwrap();
        assert_eq!(&a[..5], &["pkexec", "runuser", "-u", "bob", "--"]);
        assert!(a.contains(&"DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1001/bus".to_string()));
        assert_eq!(a.last().unwrap(), "Back up");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_services_change_their_boot_links_as_root() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("cron"), "").unwrap();
        let cmd = |unit, verb, user| service_argv(unit, verb, user, d.path()).join(" ");
        let root = if sys::uid() == 0 { "" } else { "pkexec " };
        assert_eq!(cmd("cron.service", ServiceVerb::Disable, false), format!("{root}systemctl disable cron.service"));
        assert_eq!(cmd("cron.service", ServiceVerb::Restart, false), "systemctl restart cron.service");
        assert_eq!(cmd("cron.service", ServiceVerb::Enable, true), "systemctl --user enable cron.service");
        assert_eq!(cmd("ssh.service", ServiceVerb::Enable, false), "systemctl enable ssh.service");
    }

    #[test]
    fn priority_classes() {
        assert_eq!(Priority::from_nice(-10, 0), Priority::High);
        assert_eq!(Priority::from_nice(0, 2), Priority::Realtime);
        assert_eq!(Priority::from_nice(7, 0), Priority::BelowNormal);
        assert_eq!(Priority::from_nice(19, 0), Priority::Low);
        assert_eq!(Priority::from_nice(-4, 0), Priority::AboveNormal);
    }

    #[test]
    fn elevate_argv() {
        assert_eq!(
            elevate(&Action::SetPriority { pid: 5, prio: Priority::High }).unwrap(),
            vec!["pkexec", "renice", "-n", "-10", "-p", "5"]
        );
        assert_eq!(
            elevate(&Action::SetAffinity { pid: 5, cpus: vec![0, 2] }).unwrap(),
            vec!["pkexec", "taskset", "-pc", "0,2", "5"]
        );
        assert!(elevate(&Action::SearchOnline("x".into())).is_none());
    }

    #[test]
    fn tree_order() {
        let m: HashMap<i32, i32> = [(2, 1), (3, 1), (4, 2), (1, 0)].into_iter().collect();
        assert_eq!(descendants(&m, 1), vec![4, 2, 3, 1]);
    }

    fn spawn_sleep() -> std::process::Child {
        Command::new("sleep").arg("30").spawn().unwrap()
    }

    #[test]
    fn end_task_and_priority_on_real_process() {
        let mut child = spawn_sleep();
        let pid = child.id() as i32;
        std::thread::sleep(Duration::from_millis(50));
        perform(&Action::SetPriority { pid, prio: Priority::Low }).unwrap();
        let st = pp::parse_pid_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap()).unwrap();
        assert_eq!(st.nice, 19);
        perform(&Action::SetAffinity { pid, cpus: vec![0] }).unwrap();
        perform(&Action::Suspend { pid }).unwrap();
        perform(&Action::Resume { pid }).unwrap();
        let start = starttime_of(pid).unwrap();
        perform(&Action::EndTask { pid, starttime: start }).unwrap();
        let t = std::time::Instant::now();
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(1), "child did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
        // PID reuse guard
        assert_eq!(perform(&Action::EndTask { pid, starttime: start }), Err(ActionError::NoSuchProcess));
    }

    #[test]
    fn kill_init_is_denied() {
        if sys::euid() == 0 {
            return;
        }
        assert!(matches!(perform(&Action::Kill { pid: 1 }), Err(ActionError::PermissionDenied { .. })));
    }
}
