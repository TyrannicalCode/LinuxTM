//! Things the user can do to processes, services, startup items and sessions.
//! All of them run on a worker thread; results come back to the UI as messages.

use crate::collect::process::list_pids;
use crate::parse::proc as pp;
use crate::privsep;
use crate::startup::StartupSource;
use crate::sys;
use std::collections::{HashMap, HashSet};
use std::io;
use std::os::unix::fs::PermissionsExt;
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
    /// The nice value to set. Realtime programs run before all others whatever theirs is.
    fn nice(self) -> Option<i32> {
        match self {
            Priority::Realtime => None,
            Priority::High => Some(-10),
            Priority::AboveNormal => Some(-5),
            Priority::Normal => Some(0),
            Priority::BelowNormal => Some(5),
            Priority::Low => Some(19),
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

/// A process and its start time. The number alone may belong to another program once the first has ended.
pub type ProcId = (i32, u64);

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    EndTask { pid: i32, starttime: u64 },
    /// End exactly these processes, shown together as `name`.
    EndGroup { name: String, procs: Vec<ProcId> },
    EndTree { pid: i32, starttime: u64 },
    Kill { pid: i32, starttime: u64 },
    SetPriority { pid: i32, starttime: u64, prio: Priority },
    SetAffinity { pid: i32, starttime: u64, cpus: Vec<usize> },
    Suspend { pid: i32, starttime: u64 },
    Resume { pid: i32, starttime: u64 },
    Efficiency { pid: i32, starttime: u64, on: bool },
    OpenLocation(PathBuf),
    SearchOnline(String),
    RunCommand { cmd: String, admin: bool },
    Service { unit: String, verb: ServiceVerb, user: bool },
    Startup { source: StartupSource, enable: bool },
    Session { id: String, verb: SessionVerb },
    Dump { pid: i32, starttime: u64, name: String },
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
    ["notify-send", "-a", "LinuxTM", "-i", "linuxtm", "--", title, body].iter().map(|s| s.to_string()).collect()
}

impl Action {
    pub fn describe(&self) -> String {
        match self {
            Action::EndTask { pid, .. } => format!("End task (PID {pid})"),
            Action::EndTree { pid, .. } => format!("End process tree (PID {pid})"),
            Action::EndGroup { name, procs } => format!("End {name} ({} processes)", procs.len()),
            Action::Kill { pid, .. } => format!("Kill (PID {pid})"),
            Action::SetPriority { pid, prio, .. } => format!("Set priority of PID {pid} to {}", prio.label()),
            Action::SetAffinity { pid, .. } => format!("Set affinity of PID {pid}"),
            Action::Suspend { pid, .. } => format!("Suspend PID {pid}"),
            Action::Resume { pid, .. } => format!("Resume PID {pid}"),
            Action::Efficiency { pid, on, .. } => format!("Efficiency mode {} for PID {pid}", if *on { "on" } else { "off" }),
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

fn stat_in(dir: &str) -> Option<pp::PidStat> {
    pp::parse_pid_stat(&crate::util::read_lossy(format!("{dir}/stat"))?)
}

fn starttime_of(pid: i32) -> Option<u64> {
    stat_in(&format!("/proc/{pid}")).map(|s| s.starttime)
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

/// `pid` and everything it started, children first.
fn live_tree(pid: i32) -> Vec<ProcId> {
    let live: HashMap<i32, pp::PidStat> =
        list_pids(Path::new("/proc")).into_iter().filter_map(|p| Some((p, stat_in(&format!("/proc/{p}"))?))).collect();
    let parents = live.iter().map(|(p, s)| (*p, s.ppid)).collect();
    descendants(&parents, pid).into_iter().filter_map(|p| Some((p, live.get(&p)?.starttime))).collect()
}

/// The first process, or a part of the kernel: Linux can't do without them.
fn is_vital(pid: i32) -> bool {
    pid <= 2 || stat_in(&format!("/proc/{pid}")).is_some_and(|s| s.ppid == 2)
}

/// Ask processes to end, and kill those that still run three seconds later.
fn end_all(name: &str, procs: &[ProcId]) -> Result<usize, ActionError> {
    let mut procs: Vec<ProcId> = procs.iter().copied().filter(|p| starttime_of(p.0) == Some(p.1)).collect();
    if procs.is_empty() {
        return Err(ActionError::NoSuchProcess);
    }
    procs.retain(|p| !is_vital(p.0));
    if procs.is_empty() {
        return Err(vital(name));
    }
    // LinuxTM itself last, or the others would stay.
    procs.sort_by_key(|p| p.0 == std::process::id() as i32);
    let is_denied = |p: &ProcId| sys::kill(p.0, libc::SIGTERM).is_err_and(|e| e.raw_os_error() == Some(libc::EPERM));
    let (denied, ended): (Vec<ProcId>, Vec<ProcId>) = procs.into_iter().partition(is_denied);
    let n = ended.len();
    if n > 0 {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            for (pid, _) in ended.into_iter().filter(|p| starttime_of(p.0) == Some(p.1)) {
                let _ = sys::kill(pid, libc::SIGKILL);
            }
        });
    }
    if denied.is_empty() {
        Ok(n)
    } else {
        Err(ActionError::PermissionDenied { action: Action::EndGroup { name: name.into(), procs: denied } })
    }
}

fn vital(name: &str) -> ActionError {
    ActionError::Failed(format!("Linux can't run without {name}, so it can't be ended."))
}

/// Do `f` to every thread of a process, also to those that start meanwhile. Linux keeps the priority and
/// the allowed processors for each thread, and a new thread copies them from the one that starts it.
fn each_thread(pid: i32, mut f: impl FnMut(i32, &pp::PidStat) -> io::Result<()>) -> io::Result<()> {
    let task = format!("/proc/{pid}/task");
    let mut done = HashSet::new();
    let mut todo = vec![pid];
    // A program that starts threads all the time must not keep this going for ever.
    for _ in 0..10 {
        for t in todo {
            done.insert(t);
            // The process itself must work; other threads may have ended.
            match stat_in(&format!("{task}/{t}")).ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH)).and_then(|s| f(t, &s)) {
                Err(e) if t == pid || e.raw_os_error() != Some(libc::ESRCH) => return Err(e),
                _ => {}
            }
        }
        todo = list_pids(Path::new(&task)).into_iter().filter(|t| !done.contains(t)).collect();
        if todo.is_empty() {
            break;
        }
    }
    Ok(())
}

/// The policy that goes with a priority class, for a process that has `old` now.
fn policy_for(prio: Priority, old: u32) -> u32 {
    match prio {
        Priority::Realtime => sys::SCHED_RR,
        _ if matches!(old, sys::SCHED_RR | sys::SCHED_FIFO | sys::SCHED_IDLE) => sys::SCHED_OTHER,
        _ => old,
    }
}

/// Set policy and nice value of a whole process. Threads with a policy of their own, such as the realtime
/// ones that play sound, keep it.
fn set_sched(pid: i32, policy: impl Fn(u32) -> u32, nice: Option<i32>) -> io::Result<()> {
    let old = stat_in(&format!("/proc/{pid}")).ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH))?.policy;
    let policy = policy(old);
    each_thread(pid, |tid, s| {
        if s.policy != old && s.policy != policy {
            return Ok(());
        }
        if s.policy != policy {
            privsep::set_scheduler(tid, policy, (policy == sys::SCHED_RR) as i32)?;
        }
        match nice {
            Some(n) if n != s.nice => privsep::set_nice(tid, n),
            _ => Ok(()),
        }
    })
}

fn service_argv(unit: &str, verb: ServiceVerb, user: bool, init_d: &Path) -> Vec<String> {
    // For a service that also has an old init script, systemctl changes the script's boot links itself,
    // as whoever runs it. Only root may, and systemd asks for a password for its own part only.
    let boot = matches!(verb, ServiceVerb::Enable | ServiceVerb::Disable);
    let as_root = boot && !user && sys::uid() != 0 && init_d.join(unit.trim_end_matches(".service")).exists();
    let words = [as_root.then_some("pkexec"), Some("systemctl"), user.then_some("--user"), Some(verb.arg()), Some(unit)];
    words.into_iter().flatten().map(String::from).collect()
}

/// Does an action on processes as root. A process is given as PID:START, because the number may belong to
/// another program by the time the password is typed. In `/proc/PID/stat`, field 3 is the state, 19 the nice
/// value, 22 the start time and 41 the policy; the name before them may hold anything, ") " too.
const ROOT_SCRIPT: &str = r#"
look() {
    s=$(cat "$1/stat" 2>/dev/null) || return 1
    set -- . . ${s##*") "}
    state=$3 start=${22} policy=${41}
}
same() { look "/proc/${1%:*}" && [ "$start" = "${1#*:}" ] && [ "$state" != Z ]; }
need() { same "$1" || { echo "The process is no longer running." >&2; exit 1; }; }
verb=$1
shift
case $verb in
end)
    for p; do same "$p" && kill -TERM "${p%:*}"; done
    for i in 1 2 3 4 5 6 7 8 9 10 11 12; do
        left=
        for p; do same "$p" && left=1; done
        [ "$left" ] || exit 0
        sleep 0.25
    done
    for p; do same "$p" && kill -KILL "${p%:*}"; done
    exit 0 ;;
signal)
    need "$2"
    kill "$1" "${2%:*}" ;;
affinity)
    need "$2"
    taskset -a -p -c "$1" "${2%:*}" >/dev/null ;;
sched)
    need "$4"
    pid=${4%:*} old=$policy
    chrt "$1" -p "$2" "$pid" || exit 1
    [ -z "$3" ] || renice -n "$3" -p "$pid" >/dev/null || exit 1
    for round in 1 2; do
        for t in "/proc/$pid/task"/*; do
            look "$t" && [ "$policy" = "$old" ] || continue
            chrt "$1" -p "$2" "${t##*/}"
            [ -z "$3" ] || renice -n "$3" -p "${t##*/}"
        done
    done >/dev/null 2>&1
    exit 0 ;;
esac
"#;

/// The command line that performs `a` as root, without the program that asks for the password.
fn root_argv(a: &Action) -> Option<Vec<String>> {
    let script = |args: &[&str], procs: &[ProcId]| {
        let mut v: Vec<String> = ["sh", "-c", ROOT_SCRIPT, "linuxtm"].iter().chain(args).map(|s| s.to_string()).collect();
        v.extend(procs.iter().map(|(pid, start)| format!("{pid}:{start}")));
        Some(v)
    };
    let sched = |pid: i32, starttime: u64, policy: u32, nice: Option<i32>| {
        let (flag, rt) = match policy {
            sys::SCHED_RR => ("-r", "1"),
            sys::SCHED_IDLE => ("-i", "0"),
            sys::SCHED_BATCH => ("-b", "0"),
            _ => ("-o", "0"),
        };
        script(&["sched", flag, rt, &nice.map(|n| n.to_string()).unwrap_or_default()], &[(pid, starttime)])
    };
    match a {
        Action::EndTask { pid, starttime } => script(&["end"], &[(*pid, *starttime)]),
        Action::EndGroup { procs, .. } => script(&["end"], procs),
        Action::Kill { pid, starttime } => script(&["signal", "-KILL"], &[(*pid, *starttime)]),
        Action::Suspend { pid, starttime } => script(&["signal", "-STOP"], &[(*pid, *starttime)]),
        Action::Resume { pid, starttime } => script(&["signal", "-CONT"], &[(*pid, *starttime)]),
        Action::SetPriority { pid, starttime, prio } => {
            let old = stat_in(&format!("/proc/{pid}")).map_or(sys::SCHED_OTHER, |s| s.policy);
            sched(*pid, *starttime, policy_for(*prio, old), prio.nice())
        }
        Action::Efficiency { pid, starttime, on: true } => sched(*pid, *starttime, sys::SCHED_IDLE, Some(19)),
        Action::Efficiency { pid, starttime, on: false } => sched(*pid, *starttime, sys::SCHED_OTHER, Some(0)),
        Action::SetAffinity { pid, starttime, cpus } => {
            let mut mask = vec![false; cpus.iter().copied().max().unwrap_or(0) + 1];
            for &c in cpus {
                mask[c] = true;
            }
            script(&["affinity", &pp::list_from_affinity(&mask)], &[(*pid, *starttime)])
        }
        Action::SendMessage { user, uid, title, body } => {
            let mut v: Vec<String> = ["runuser", "-u", user, "--", "env"].iter().map(|s| s.to_string()).collect();
            v.push(format!("DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{uid}/bus"));
            v.extend(notify_argv(title, body));
            Some(v)
        }
        _ => None,
    }
}

/// The pkexec command line that performs `a` as root, when one exists.
pub fn elevate(a: &Action) -> Option<Vec<String>> {
    root_argv(a).map(|v| [vec!["pkexec".into()], v].concat())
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
        Some(s) if s == starttime => Ok(()),
        _ => Err(ActionError::NoSuchProcess),
    }
}

fn name_of(pid: i32) -> String {
    crate::util::read_lossy(format!("/proc/{pid}/comm")).map_or_else(|| format!("PID {pid}"), |s| s.trim_end().to_string())
}

/// Perform an action (blocking).
pub fn perform(a: &Action) -> Result<String, ActionError> {
    let e = |r: io::Result<()>| r.map_err(|err| map_err(err, a));
    match a {
        Action::EndTask { pid, starttime } => match end_all(&name_of(*pid), &[(*pid, *starttime)]) {
            Err(ActionError::PermissionDenied { .. }) => Err(ActionError::PermissionDenied { action: a.clone() }),
            r => r.map(|_| "Process ended".into()),
        },
        Action::EndGroup { name, procs } => end_all(name, procs).map(|n| format!("Ended {name} ({n} processes)")),
        Action::EndTree { pid, starttime } => {
            check_alive(*pid, *starttime)?;
            if is_vital(*pid) {
                return Err(vital(&name_of(*pid)));
            }
            let mut tree = live_tree(*pid);
            tree.sort_by_key(|p| p.0 == std::process::id() as i32);
            let n = tree.len();
            tree.retain(|p| sys::kill(p.0, libc::SIGKILL).is_err_and(|e| e.raw_os_error() == Some(libc::EPERM)));
            if !tree.is_empty() {
                return Err(ActionError::PermissionDenied { action: Action::EndGroup { name: name_of(*pid), procs: tree } });
            }
            Ok(format!("Ended {n} processes"))
        }
        Action::Kill { pid, starttime } => {
            check_alive(*pid, *starttime)?;
            if is_vital(*pid) {
                return Err(vital(&name_of(*pid)));
            }
            e(sys::kill(*pid, libc::SIGKILL)).map(|_| "Process killed".into())
        }
        Action::SetPriority { pid, starttime, prio } => {
            check_alive(*pid, *starttime)?;
            e(set_sched(*pid, |old| policy_for(*prio, old), prio.nice()))?;
            Ok(format!("Priority set to {}", prio.label()))
        }
        Action::SetAffinity { pid, starttime, cpus } => {
            if cpus.is_empty() {
                return Err(ActionError::Failed("The process must be allowed to run on at least one processor.".into()));
            }
            check_alive(*pid, *starttime)?;
            e(each_thread(*pid, |tid, _| privsep::set_affinity(tid, cpus))).map(|_| "Affinity updated".into())
        }
        Action::Suspend { pid, starttime } => {
            check_alive(*pid, *starttime)?;
            if *pid == std::process::id() as i32 {
                return Err(ActionError::Failed("LinuxTM can't suspend itself: nothing could wake it up again.".into()));
            }
            e(sys::kill(*pid, libc::SIGSTOP)).map(|_| "Process suspended".into())
        }
        Action::Resume { pid, starttime } => {
            check_alive(*pid, *starttime)?;
            e(sys::kill(*pid, libc::SIGCONT)).map(|_| "Process resumed".into())
        }
        Action::Efficiency { pid, starttime, on } => {
            check_alive(*pid, *starttime)?;
            let (policy, nice) = if *on { (sys::SCHED_IDLE, 19) } else { (sys::SCHED_OTHER, 0) };
            e(set_sched(*pid, |_| policy, Some(nice)))?;
            Ok((if *on { "Efficiency mode on" } else { "Efficiency mode off" }).into())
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
        Action::Dump { pid, starttime, name } => {
            check_alive(*pid, *starttime)?;
            if crate::util::which("gcore").is_none() {
                return Err(ActionError::Failed("Creating dump files needs gdb's gcore (install the gdb package).".into()));
            }
            let dir = crate::util::data_dir().join("dumps");
            // A dump holds everything the program had in memory, passwords too.
            let private = |d: &Path| std::fs::create_dir_all(d).and_then(|()| std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)));
            private(&dir).map_err(|e| ActionError::Failed(e.to_string()))?;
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

/// May wait for a password, or for another program that takes its time.
fn takes_long(a: &Action) -> bool {
    use Action::*;
    matches!(a, Elevated(_) | Service { .. } | Session { .. } | Startup { .. } | Dump { .. } | Shortcut { .. } | RestartShell { .. } | SendMessage { .. })
}

/// Two threads, so that End task works at once while a password window is open.
pub struct Worker {
    quick: Sender<Action>,
    slow: Sender<Action>,
    results: Receiver<ActionResult>,
}

impl Worker {
    pub fn spawn(ctx: egui::Context) -> Worker {
        let (rtx, results) = channel::<ActionResult>();
        let start = |name: &str| {
            let (tx, rx) = channel::<Action>();
            let (rtx, ctx) = (rtx.clone(), ctx.clone());
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    for a in rx {
                        let r = perform(&a);
                        if rtx.send((a, r)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })
                .expect("spawn worker");
            tx
        };
        Worker { quick: start("linuxtm-actions"), slow: start("linuxtm-slow"), results }
    }
    pub fn send(&self, a: Action) {
        let _ = if takes_long(&a) { &self.slow } else { &self.quick }.send(a);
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
        let words = |a: Action| {
            let v = elevate(&a).unwrap();
            assert_eq!(v[..5], ["pkexec", "sh", "-c", ROOT_SCRIPT, "linuxtm"].map(String::from));
            v[5..].join(" ")
        };
        // No process has this number.
        let (pid, starttime) = (i32::MAX, 7);
        assert_eq!(words(Action::SetPriority { pid, starttime, prio: Priority::High }), format!("sched -o 0 -10 {pid}:7"));
        assert_eq!(words(Action::SetPriority { pid, starttime, prio: Priority::Realtime }), format!("sched -r 1  {pid}:7"));
        assert_eq!(words(Action::Efficiency { pid, starttime, on: true }), format!("sched -i 0 19 {pid}:7"));
        assert_eq!(words(Action::SetAffinity { pid, starttime, cpus: vec![0, 2] }), format!("affinity 0,2 {pid}:7"));
        assert_eq!(words(Action::EndGroup { name: "x".into(), procs: vec![(5, 6), (7, 8)] }), "end 5:6 7:8");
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
        let start = starttime_of(pid).unwrap();
        perform(&Action::SetPriority { pid, starttime: start, prio: Priority::Low }).unwrap();
        let st = pp::parse_pid_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap()).unwrap();
        assert_eq!(st.nice, 19);
        perform(&Action::SetAffinity { pid, starttime: start, cpus: vec![first_cpu()] }).unwrap();
        perform(&Action::Suspend { pid, starttime: start }).unwrap();
        perform(&Action::Resume { pid, starttime: start }).unwrap();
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

    /// The nice value that programs started by the tests have: not 0 in every shell.
    fn own_nice() -> i32 {
        stat_in("/proc/self").unwrap().nice
    }

    fn first_cpu() -> usize {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let list = status.lines().find_map(|l| l.strip_prefix("Cpus_allowed_list:")).unwrap();
        list.trim().split([',', '-']).next().unwrap().parse().unwrap()
    }

    /// A process that another one replaced under the same number is left alone.
    #[test]
    fn only_the_process_that_was_shown_is_changed() {
        let mut child = spawn_sleep();
        let pid = child.id() as i32;
        let start = starttime_of(pid).unwrap();
        let starttime = start + 1;
        for a in [
            Action::EndTask { pid, starttime },
            Action::EndTree { pid, starttime },
            Action::EndGroup { name: "x".into(), procs: vec![(pid, starttime)] },
            Action::Kill { pid, starttime },
            Action::Suspend { pid, starttime },
            Action::Resume { pid, starttime },
            Action::SetPriority { pid, starttime, prio: Priority::Low },
            Action::SetAffinity { pid, starttime, cpus: vec![0] },
            Action::Efficiency { pid, starttime, on: true },
            Action::Dump { pid, starttime, name: "x".into() },
        ] {
            assert_eq!(perform(&a), Err(ActionError::NoSuchProcess), "{a:?}");
            if let Some(argv) = root_argv(&a) {
                let r = run_checked(&argv);
                assert!(matches!(a, Action::EndTask { .. } | Action::EndGroup { .. }) || r.is_err(), "{a:?}: {r:?}");
            }
        }
        let s = stat_in(&format!("/proc/{pid}")).unwrap();
        let lives = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(lives);
        assert_eq!((s.state, s.nice, s.policy), ('S', own_nice(), sys::SCHED_OTHER));
    }

    #[test]
    fn a_group_ends_as_a_whole_and_nothing_else() {
        let mut kids: Vec<_> = (0..3).map(|_| spawn_sleep()).collect();
        let id = |c: &std::process::Child| (c.id() as i32, starttime_of(c.id() as i32).unwrap());
        let procs = vec![id(&kids[0]), id(&kids[1]), (1, starttime_of(1).unwrap())];
        assert_eq!(perform(&Action::EndGroup { name: "sleep".into(), procs }), Ok("Ended sleep (2 processes)".into()));
        for c in &mut kids[..2] {
            assert!(!c.wait().unwrap().success());
        }
        let other = kids[2].try_wait().unwrap();
        // The same as root, by the script. The second one does not end by itself.
        let mut stubborn = Command::new("sh").args(["-c", "trap '' TERM; echo; while :; do sleep 1; done"]).stdout(Stdio::piped()).spawn().unwrap();
        io::Read::read_exact(stubborn.stdout.as_mut().unwrap(), &mut [0]).unwrap();
        let procs = vec![id(&kids[2]), id(&stubborn)];
        run_checked(&root_argv(&Action::EndGroup { name: "x".into(), procs }).unwrap()).unwrap();
        assert!(other.is_none());
        assert!(!kids[2].wait().unwrap().success());
        assert!(!stubborn.wait().unwrap().success());
    }

    #[test]
    fn the_first_process_and_the_kernel_are_never_ended() {
        let (pid, starttime) = (1, starttime_of(1).unwrap());
        for a in [
            Action::EndTask { pid, starttime },
            Action::EndTree { pid, starttime },
            Action::EndGroup { name: "systemd".into(), procs: vec![(pid, starttime)] },
            Action::Kill { pid, starttime },
        ] {
            assert!(matches!(perform(&a), Err(ActionError::Failed(_))), "{a:?}");
        }
        assert!(is_vital(1) && is_vital(2) && !is_vital(std::process::id() as i32));
    }

    /// Not a test: `all_threads_follow` runs this as a program with three more threads, one of which has a
    /// policy of its own, like one that plays sound.
    #[test]
    #[ignore]
    fn program_with_threads() {
        let (ready, wait) = channel();
        for own_policy in [false, false, true] {
            let ready = ready.clone();
            std::thread::spawn(move || {
                if own_policy {
                    sys::set_scheduler(0, sys::SCHED_BATCH, 0).unwrap();
                }
                ready.send(()).unwrap();
                std::thread::sleep(Duration::from_secs(60));
            });
        }
        for _ in 0..3 {
            wait.recv().unwrap();
        }
        println!("ready");
        std::thread::sleep(Duration::from_secs(60));
    }

    /// Linux keeps priority, policy and affinity for each thread, so they must be set for all of them.
    #[test]
    fn all_threads_follow() {
        use std::io::BufRead;
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "actions::tests::program_with_threads", "--ignored", "--nocapture"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = io::BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.any(|l| l.unwrap().ends_with("ready")));
        let pid = child.id() as i32;
        let starttime = starttime_of(pid).unwrap();
        // (policy, nice, processors) of every thread, the one with its own policy last.
        let threads = || {
            let task = format!("/proc/{pid}/task");
            let mut v: Vec<(u32, i32, String)> = list_pids(Path::new(&task))
                .iter()
                .map(|t| {
                    let s = stat_in(&format!("{task}/{t}")).unwrap();
                    let status = std::fs::read_to_string(format!("{task}/{t}/status")).unwrap();
                    (s.policy, s.nice, status.lines().find_map(|l| l.strip_prefix("Cpus_allowed_list:\t")).unwrap().to_string())
                })
                .collect();
            v.sort_by_key(|t| t.0 == sys::SCHED_BATCH);
            v
        };
        let all = threads()[0].2.clone();
        let cpu = first_cpu();
        let low = Action::SetPriority { pid, starttime, prio: Priority::Low };
        let pin = Action::SetAffinity { pid, starttime, cpus: vec![cpu] };
        let green = Action::Efficiency { pid, starttime, on: true };
        let mut seen = vec![threads()];
        for a in [&low, &pin] {
            perform(a).unwrap();
            seen.push(threads());
        }
        // This one the way root does it.
        let by_script = run_checked(&root_argv(&green).unwrap());
        seen.push(threads());
        child.kill().unwrap();
        child.wait().unwrap();
        by_script.unwrap();
        // The test's own harness adds a thread, so there are five.
        let expect = |policy, nice, cpus: &str| {
            let mut v = vec![(policy, nice, cpus.to_string()); 4];
            v.push((sys::SCHED_BATCH, own_nice(), cpus.to_string()));
            v
        };
        let one = cpu.to_string();
        assert_eq!(seen[0], expect(sys::SCHED_OTHER, own_nice(), &all));
        assert_eq!(seen[1], expect(sys::SCHED_OTHER, 19, &all));
        assert_eq!(seen[2], expect(sys::SCHED_OTHER, 19, &one));
        assert_eq!(seen[3], expect(sys::SCHED_IDLE, 19, &one));
    }
}
