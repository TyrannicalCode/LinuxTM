//! Details page: every process in a flat, sortable table with all columns available.

use super::table::{self, col, ColumnDef, SortState};
use super::{theme, PageOut};
use crate::actions::{Action, Priority};
use crate::collect::process::ProcessInfo;
use crate::collect::Snapshot;
use crate::settings::Settings;
use crate::util;
use egui::RichText;
use egui_extras::Column;

pub const COLUMNS: &[ColumnDef] = &[
    col("name", "Name", 200.0, false),
    col("pid", "PID", 70.0, true).asc(),
    col("status", "Status", 100.0, false),
    col("user", "User name", 100.0, false),
    col("cpu", "CPU", 60.0, true),
    col("private", "Memory (private working set)", 150.0, true),
    col("arch", "Architecture", 90.0, false),
    col("platform", "Platform", 70.0, false),
    col("package", "Package name", 160.0, false),
    col("description", "Description", 220.0, false),
    col("ppid", "Parent PID", 80.0, true).asc(),
    col("cputime", "CPU time", 90.0, true),
    col("cpuutil", "CPU Utility", 80.0, true),
    col("cycle", "Cycle", 60.0, true),
    col("gpu", "GPU", 60.0, true),
    col("gpuengine", "GPU engine", 110.0, false),
    col("gpudedicated", "Dedicated GPU memory", 140.0, true),
    col("gpushared", "Shared GPU memory", 130.0, true),
    col("npu", "NPU", 60.0, true).needs_npu(),
    col("npuengine", "NPU engine", 110.0, false).needs_npu(),
    col("npudedicated", "Dedicated NPU memory", 140.0, true).needs_npu(),
    col("npushared", "Shared NPU memory", 130.0, true).needs_npu(),
    col("cmdline", "Command line", 300.0, false),
    col("path", "Image path name", 240.0, false),
    col("threads", "Threads", 70.0, true),
    col("handles", "Handles", 70.0, true),
    col("priority", "Base priority", 100.0, false),
    col("nice", "Nice", 50.0, true),
    col("session", "Session ID", 80.0, true),
    col("ws", "Working set (memory)", 140.0, true),
    col("peakws", "Peak working set", 120.0, true),
    col("wsdelta", "Working set delta", 120.0, true),
    col("activepriv", "Memory (active private working set)", 200.0, true),
    col("commit", "Commit size", 100.0, true),
    col("shared", "Memory (shared)", 110.0, true),
    col("pagefaults", "Page faults", 100.0, true),
    col("pfdelta", "PF delta", 70.0, true),
    col("ioread", "I/O reads", 90.0, true),
    col("iowrite", "I/O writes", 90.0, true),
    col("ioreadbytes", "I/O read bytes", 110.0, true),
    col("iowritebytes", "I/O write bytes", 110.0, true),
    col("diskrate", "Disk", 80.0, true),
    col("netrate", "Network", 90.0, true),
    col("netsent", "Network sent", 110.0, true),
    col("netrecv", "Network received", 120.0, true),
    col("cgroup", "Control group", 260.0, false),
    col("unit", "systemd unit", 180.0, false),
    col("start", "Start time", 130.0, false),
    col("elevated", "Elevated", 70.0, false),
    col("powerthrottle", "Power throttling", 110.0, false),
    col("isolation", "Isolation", 80.0, false),
    col("shstk", "Hardware-enforced stack protection", 220.0, false),
];

pub struct State {
    pub sort: SortState,
    pub scroll_to_selected: bool,
    /// The order of the rows as last sorted, as indexes into the snapshot's processes, and the snapshot's
    /// number and the sorting it is for: a redraw for a mouse move does not sort again.
    order: Option<(u64, SortState, Vec<usize>)>,
}

impl Default for State {
    fn default() -> Self {
        State { sort: SortState::new("name", false), scroll_to_selected: false, order: None }
    }
}

pub fn status_text(state: char) -> &'static str {
    match state {
        'R' => "Running",
        'S' => "Sleeping",
        'D' => "Waiting (disk)",
        'T' | 't' => "Suspended",
        'Z' => "Zombie",
        'I' => "Idle",
        'X' => "Dead",
        _ => "Unknown",
    }
}

fn dash() -> String {
    "—".into()
}

/// (display text, numeric sort key)
/// The 2025 "CPU Utility" column: utilisation scaled by current / base frequency, capped at 100.
pub fn cpu_utility(cpu_pct: f32, cur_mhz: f32, base_mhz: Option<f32>) -> f32 {
    match base_mhz.filter(|b| *b > 0.0 && cur_mhz > 0.0) {
        Some(b) => (cpu_pct * cur_mhz / b).min(100.0),
        None => cpu_pct,
    }
}

fn signed_bytes(v: i64) -> String {
    if v < 0 {
        format!("-{}", util::fmt_bytes(v.unsigned_abs()))
    } else {
        util::fmt_bytes(v as u64)
    }
}

/// Sign-in session of a process. Services belong to none and show 0, like session 0 on Windows.
fn login_session(id: Option<&str>) -> (String, f64) {
    let id = id.unwrap_or("0");
    // Ids such as "c2" (a greeter or a container) sort by their number too.
    (id.to_string(), id.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0.0))
}

pub fn value(id: &str, p: &ProcessInfo, snap: &Snapshot) -> (String, f64) {
    let s = &p.sample;
    let opt = |v: Option<u64>| v.map(|x| (x.to_string(), x as f64)).unwrap_or((dash(), -1.0));
    let bytes = |v: u64| (util::fmt_bytes(v), v as f64);
    match id {
        "name" => (s.info.name.clone(), 0.0),
        "pid" => (s.pid.to_string(), s.pid as f64),
        "status" => (
            if snap.hung.contains(&s.pid) && !matches!(s.state, 'T' | 't') {
                super::processes::NOT_RESPONDING.into()
            } else if p.efficiency { "Efficiency mode".into() } else { status_text(s.state).into() },
            0.0,
        ),
        "user" => (snap.user_name(s.uid), 0.0),
        "cpu" => (format!("{:02.0}", p.cpu_pct), p.cpu_pct as f64),
        "private" => bytes(p.private_bytes),
        "arch" => (s.info.arch.to_string(), 0.0),
        "description" => (snap.descriptions.get(&s.pid).cloned().unwrap_or_else(|| if s.info.kernel_thread { "Kernel thread".into() } else { String::new() }), 0.0),
        "ppid" => (s.ppid.to_string(), s.ppid as f64),
        "cputime" => (util::fmt_hms(p.cpu_time), p.cpu_time.as_secs_f64()),
        "cpuutil" => {
            let v = cpu_utility(p.cpu_pct, snap.cpu.speed_mhz, snap.cpu_static.base_mhz);
            (format!("{v:02.0}"), v as f64)
        }
        "cycle" => p.cycle_pct.map(|c| (format!("{c:02.0}"), c as f64)).unwrap_or((dash(), -1.0)),
        "wsdelta" => (signed_bytes(p.ws_delta), p.ws_delta as f64),
        "activepriv" => bytes(if matches!(s.state, 'T' | 't') { 0 } else { p.private_bytes }),
        "pfdelta" => (p.pf_delta.to_string(), p.pf_delta as f64),
        "platform" => (s.info.bits.map(|b| format!("{b}-bit")).unwrap_or_default(), s.info.bits.unwrap_or(0) as f64),
        "package" => (super::package_of(p).unwrap_or_default(), 0.0),
        "gpuengine" => (super::gpu_engine_text(snap, std::iter::once(p)).unwrap_or_default(), 0.0),
        "gpudedicated" => p.gpu_dedicated.map(bytes).unwrap_or((dash(), -1.0)),
        "gpushared" => p.gpu_shared.map(bytes).unwrap_or((dash(), -1.0)),
        "npu" => p.npu_pct.map(|n| (format!("{n:.0}"), n as f64)).unwrap_or((dash(), -1.0)),
        "npuengine" => (super::npu_engine_text(snap, std::iter::once(p)).unwrap_or_default(), 0.0),
        "npudedicated" => s.npu.as_ref().and_then(|n| n.dedicated).map(bytes).unwrap_or((dash(), -1.0)),
        "npushared" => s.npu.as_ref().and_then(|n| n.shared).map(bytes).unwrap_or((dash(), -1.0)),
        "isolation" => (s.isolation.unwrap_or_default().into(), 0.0),
        "powerthrottle" => ((if p.efficiency { "Enabled" } else { "Disabled" }).into(), p.efficiency as u8 as f64),
        "shstk" => (
            match s.mem.shstk {
                Some(true) => "Active".into(),
                Some(false) => "Disabled".into(),
                None => dash(),
            },
            0.0,
        ),
        "gpu" => p.gpu_pct.map(|g| (format!("{g:.0}"), g as f64)).unwrap_or((dash(), -1.0)),
        "cmdline" => (s.info.cmdline.join(" "), 0.0),
        "path" => (s.info.exe.as_ref().map(|e| e.display().to_string()).unwrap_or_default(), 0.0),
        "threads" => (s.threads.to_string(), s.threads as f64),
        "handles" => opt(s.fds.map(|f| f as u64)),
        "priority" => {
            let class = Priority::from_nice(s.nice, s.policy);
            (class.label().into(), -(class as i32 as f64))
        }
        "nice" => (s.nice.to_string(), s.nice as f64),
        "session" => login_session(s.info.login_session.as_deref()),
        "ws" => bytes(s.mem.vm_rss),
        "peakws" => bytes(s.mem.vm_hwm),
        "commit" => bytes(s.mem.commit()),
        "shared" => bytes(s.mem.rss_shmem + s.mem.rss_file),
        "pagefaults" => (s.page_faults.to_string(), s.page_faults as f64),
        "ioread" => opt(s.io.map(|i| i.syscr)),
        "iowrite" => opt(s.io.map(|i| i.syscw)),
        "ioreadbytes" => s.io.map(|i| bytes(i.read_bytes)).unwrap_or((dash(), -1.0)),
        "iowritebytes" => s.io.map(|i| bytes(i.write_bytes)).unwrap_or((dash(), -1.0)),
        "diskrate" => (util::fmt_rate(p.disk_bps()), p.disk_bps()),
        "netrate" => p.net_bps().map(|n| (util::fmt_mbps(n), n)).unwrap_or((dash(), -1.0)),
        "netsent" => s.net.map(|n| bytes(n.0)).unwrap_or((dash(), -1.0)),
        "netrecv" => s.net.map(|n| bytes(n.1)).unwrap_or((dash(), -1.0)),
        "cgroup" => (s.info.cgroup_path.clone().unwrap_or_default(), 0.0),
        "unit" => (s.info.cgroup_unit.clone().unwrap_or_default(), 0.0),
        "start" => {
            let secs = snap.boot_time + s.starttime / crate::sys::clk_tck();
            (util::fmt_unix_local(secs), s.starttime as f64)
        }
        "elevated" => ((if s.euid == 0 { "Yes" } else { "No" }).into(), (s.euid == 0) as u8 as f64),
        _ => (String::new(), 0.0),
    }
}

pub fn toolbar(ui: &mut egui::Ui, _st: &mut State, settings: &mut Settings, out: &mut PageOut) {
    ui.menu_button("☰ Select columns", |ui| {
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            if table::column_menu(ui, COLUMNS, &mut settings.details_columns) {
                out.settings_changed = true;
            }
        });
    });
}

pub fn process_menu(ui: &mut egui::Ui, p: &ProcessInfo, snap: &Snapshot, settings: &Settings, out: &mut PageOut) {
    let pid = p.pid();
    let starttime = p.sample.starttime;
    let name = p.sample.info.name.clone();
    let item = |ui: &mut egui::Ui, label: &str| {
        let c = ui.button(label).clicked();
        if c {
            ui.close();
        }
        c
    };
    if item(ui, "End task") {
        out.end_task(settings.confirm_end_task, snap, &name, Action::EndTask { pid, starttime });
    }
    if item(ui, "End process tree") {
        out.end_task(settings.confirm_end_task, snap, &name, Action::EndTree { pid, starttime });
    }
    ui.separator();
    if ui.add(egui::Button::new("Efficiency mode").selected(p.efficiency)).clicked() {
        out.efficiency(settings, &name, vec![(pid, starttime)], !p.efficiency);
        ui.close();
    }
    ui.menu_button("Set priority", |ui| {
        let cur = Priority::from_nice(p.sample.nice, p.sample.policy);
        for pr in Priority::ALL {
            if ui.radio(cur == pr, pr.label()).clicked() {
                out.actions.push(Action::SetPriority { pid, starttime, prio: pr });
                ui.close();
            }
        }
    });
    if item(ui, "Set affinity") {
        let online = std::fs::read_to_string("/sys/devices/system/cpu/online").unwrap_or_default();
        let cpus = cpu_choices(&online, &p.sample.mem.cpus_allowed_list, snap.cpu.per_core.len());
        out.dialogs.push(super::dialogs::Dialog::Affinity { pid, starttime, name: name.clone(), cpus });
    }
    ui.separator();
    if item(ui, "Analyze wait chain") {
        out.dialogs.push(super::dialogs::wait_chain(ui.ctx(), snap, pid));
    }
    if p.sample.state == 'T' {
        if item(ui, "Resume process") {
            out.actions.push(Action::Resume { pid, starttime });
        }
    } else if item(ui, "Suspend process") {
        out.actions.push(Action::Suspend { pid, starttime });
    }
    if item(ui, "Kill (force end now)") {
        out.end_task(settings.confirm_end_task, snap, &name, Action::Kill { pid, starttime });
    }
    if item(ui, "Create memory dump file") {
        out.actions.push(Action::Dump { pid, starttime, name: name.clone() });
    }
    ui.separator();
    if let Some(exe) = p.sample.info.exe.clone() {
        if item(ui, "Open file location") {
            out.actions.push(Action::OpenLocation(exe));
        }
    }
    if item(ui, "Search online") {
        out.actions.push(Action::SearchOnline(format!("{name} linux process")));
    }
    if item(ui, "Properties") {
        out.dialogs.push(super::properties::process(snap, pid));
    }
    if let Some(unit) = p.sample.info.cgroup_unit.clone().filter(|u| u.ends_with(".service")) {
        if item(ui, "Go to service(s)") {
            let user = p.sample.info.cgroup_path.as_deref().map(|c| c.contains("/user@")).unwrap_or(false);
            out.select_service = Some((unit, user));
        }
    }
}

/// Number of every processor that is on, and whether a process may use it. The numbers can have gaps, as
/// when hyper-threading is turned off.
fn cpu_choices(online: &str, allowed: &str, count: usize) -> Vec<(usize, bool)> {
    let list = |s: &str| crate::parse::proc::affinity_from_list(s.trim(), 1024);
    let (online, allowed) = (list(online), list(allowed));
    let on = |i: usize| if online.contains(&true) { online[i] } else { i < count };
    (0..online.len()).filter(|i| on(*i)).map(|i| (i, allowed[i])).collect()
}

/// The processes that match `q`, in the order of `sort`, as indexes into the snapshot's.
fn sorted(snap: &Snapshot, sort: &SortState, q: &str) -> Vec<usize> {
    let matches = |p: &ProcessInfo| {
        q.is_empty()
            || p.sample.info.name.to_lowercase().contains(q)
            || p.pid().to_string() == q
            || p.sample.info.cmdline.join(" ").to_lowercase().contains(q)
            || snap.user_name(p.sample.uid).to_lowercase() == q
            || super::publisher_matches(p, q)
    };
    let col = COLUMNS.iter().find(|c| c.id == sort.col).unwrap_or(&COLUMNS[0]);
    // These hold words or a date, which would come out in the order of the alphabet.
    let by_number = col.numeric || matches!(col.id, "priority" | "start");
    // Each sort key is made once, not at every comparison.
    let mut keys: Vec<(usize, String, f64)> = snap
        .processes
        .iter()
        .enumerate()
        .filter(|(_, p)| matches(p))
        .map(|(i, p)| {
            let (text, number) = value(col.id, p, snap);
            (i, if by_number { String::new() } else { text.to_lowercase() }, number)
        })
        .collect();
    keys.sort_by(|a, b| {
        let o = if by_number { a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal) } else { a.1.cmp(&b.1) };
        sort.apply(o).then_with(|| snap.processes[a.0].pid().cmp(&snap.processes[b.0].pid()))
    });
    keys.into_iter().map(|k| k.0).collect()
}

/// The rows to show; sorted again only when the snapshot or the sorting has changed.
fn rows<'a>(snap: &'a Snapshot, st: &mut State, q: &str) -> Vec<&'a ProcessInfo> {
    let of = |order: &[usize]| order.iter().map(|&i| &snap.processes[i]).collect();
    // Packages and publishers are looked up in the background and may arrive without a new snapshot.
    if !q.is_empty() || st.sort.col == "package" {
        return of(&sorted(snap, &st.sort, q));
    }
    if st.order.as_ref().is_none_or(|o| (o.0, o.1) != (snap.seq, st.sort)) {
        st.order = Some((snap.seq, st.sort, sorted(snap, &st.sort, q)));
    }
    st.order.as_ref().map(|o| of(&o.2)).unwrap_or_default()
}

pub fn show(ui: &mut egui::Ui, st: &mut State, snap: &Snapshot, settings: &mut Settings, q: &str, selected: &mut Option<i32>, out: &mut PageOut) {
    let rows = rows(snap, st, q);
    // End task and the like must not act on a process that the list does not show, as after a search.
    if selected.is_some_and(|s| !rows.iter().any(|p| p.pid() == s)) {
        *selected = None;
    }
    let cols = table::visible(COLUMNS, &settings.details_columns);
    if super::keys_free(ui.ctx()) {
        let (up, down, enter) = ui.input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown), i.key_pressed(egui::Key::Enter)));
        let cur = rows.iter().position(|p| Some(p.pid()) == *selected);
        let next = if down {
            Some(cur.map(|c| (c + 1).min(rows.len().saturating_sub(1))).unwrap_or(0))
        } else if up {
            Some(cur.map(|c| c.saturating_sub(1)).unwrap_or(0))
        } else {
            None
        };
        if let Some(p) = next.and_then(|n| rows.get(n)) {
            *selected = Some(p.pid());
            st.scroll_to_selected = true;
        }
        if enter {
            if let Some(pid) = *selected {
                out.dialogs.push(super::properties::process(snap, pid));
            }
        }
    }
    let mut tb = table::clickable(ui, "details", true);
    if st.scroll_to_selected {
        st.scroll_to_selected = false;
        if let Some(i) = rows.iter().position(|p| Some(p.pid()) == *selected) {
            tb = tb.scroll_to_row(i, None);
        }
    }
    for (i, c) in cols.iter().enumerate() {
        tb = tb.column(if i == cols.len() - 1 { Column::remainder().at_least(c.width * 0.6) } else { Column::initial(c.width).at_least(36.0).clip(true) });
    }
    let mut ids = settings.details_columns.clone();
    tb.header(26.0, |mut h| {
        for c in &cols {
            let _ = table::header_col(&mut h, c, &mut st.sort, None, COLUMNS, &mut ids);
        }
    })
    .body(|body| {
        body.rows(22.0, rows.len(), |mut row| {
            let p = rows[row.index()];
            row.set_selected(*selected == Some(p.pid()));
            for c in &cols {
                row.col(|ui| {
                    if c.id == "name" {
                        theme::app_icon(ui, snap.icons.get(&p.pid()).map(|x| x.as_path()), &p.sample.info.name, 16.0);
                    }
                    if c.id == "cpu" {
                        table::heat_bg(ui, p.cpu_pct / 50.0);
                    }
                    let (t, _) = value(c.id, p, snap);
                    if c.id == "status" && t == super::processes::NOT_RESPONDING {
                        table::cell_text(ui, false, RichText::new(t).color(theme::WARN));
                    } else if c.id == "status" && p.efficiency {
                        table::cell_text(ui, false, RichText::new(format!("🍃 {t}")).color(theme::ACCENT));
                    } else {
                        table::cell_text(ui, c.numeric, t);
                    }
                });
            }
            let r = row.response();
            if r.clicked() || r.secondary_clicked() {
                *selected = Some(p.pid());
            }
            if r.double_clicked() {
                out.dialogs.push(super::properties::process(snap, p.pid()));
            }
            r.context_menu(|ui| process_menu(ui, p, snap, settings, out));
        });
    });
    if ids != settings.details_columns {
        settings.details_columns = ids;
        out.settings_changed = true;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rows_follow_the_snapshot_the_sorting_and_the_search() {
        use super::*;
        use crate::collect::process::{ProcessTracker, SampleOpts};
        let mut t = ProcessTracker::default();
        let any = t.sample_all(std::path::Path::new("/proc"), SampleOpts::default()).remove(0);
        let mut s = vec![any.clone(), any.clone(), any];
        for (s, (pid, name, rss)) in s.iter_mut().zip([(1, "beta", 30), (2, "Alpha", 10), (3, "gamma", 20)]) {
            s.pid = pid;
            s.mem.vm_rss = rss;
            s.info = std::sync::Arc::new(crate::collect::process::StaticInfo { name: name.into(), ..Default::default() });
        }
        let mut snap = Snapshot { seq: 1, processes: std::sync::Arc::new(t.update(s, std::time::Instant::now(), None, 1)), ..Default::default() };
        let mut st = State::default();
        let pids = |snap: &Snapshot, st: &mut State, q: &str| rows(snap, st, q).iter().map(|p| p.pid()).collect::<Vec<_>>();
        assert_eq!(pids(&snap, &mut st, ""), [2, 1, 3], "by name, whatever the case");
        assert_eq!(pids(&snap, &mut st, "beta"), [1]);
        assert_eq!(pids(&snap, &mut st, ""), [2, 1, 3], "search cleared");
        st.sort = SortState::new("ws", true);
        assert_eq!(pids(&snap, &mut st, ""), [1, 3, 2], "by working set, largest first");
        std::sync::Arc::make_mut(&mut snap.processes)[1].sample.mem.vm_rss = 99;
        assert_eq!(pids(&snap, &mut st, ""), [1, 3, 2], "the same snapshot is not sorted again");
        snap.seq = 2;
        assert_eq!(pids(&snap, &mut st, ""), [2, 1, 3]);

        // A row that the search hides is no longer selected.
        let (mut settings, mut selected) = (Settings::default(), None);
        table::click_on_text("gamma", egui::PointerButton::Primary, |ui| show(ui, &mut st, &snap, &mut settings, "", &mut selected, &mut PageOut::default()));
        assert_eq!(selected, Some(3), "by a click on its name");
        selected = Some(1);
        let draw = |ui: &mut egui::Ui| show(ui, &mut st, &snap, &mut settings, "gamma", &mut selected, &mut PageOut::default());
        egui::Context::default().run_ui(Default::default(), draw).drop_without_applying_deltas();
        assert_eq!(selected, None);
    }
    #[test]
    fn session_ids() {
        assert_eq!(super::login_session(None), ("0".into(), 0.0));
        assert_eq!(super::login_session(Some("12")), ("12".into(), 12.0));
        assert_eq!(super::login_session(Some("c2")), ("c2".into(), 2.0));
    }
    #[test]
    fn statuses() {
        assert_eq!(super::status_text('T'), "Suspended");
        assert_eq!(super::status_text('R'), "Running");
    }
    #[test]
    fn cpu_utility_scales_by_frequency() {
        assert_eq!(super::cpu_utility(20.0, 3000.0, Some(2000.0)), 30.0);
        assert_eq!(super::cpu_utility(90.0, 4000.0, Some(2000.0)), 100.0);
        assert_eq!(super::cpu_utility(20.0, 0.0, None), 20.0);
        assert_eq!(super::signed_bytes(-2048), "-2.0 KB");
    }
}

#[cfg(test)]
mod affinity_and_sort_tests {
    use super::*;

    #[test]
    fn processors_keep_their_numbers() {
        // Every second one is off.
        assert_eq!(cpu_choices("0,2,4,6\n", "2-4", 4), [(0, false), (2, true), (4, true), (6, false)]);
        assert_eq!(cpu_choices("", "0-7", 2), [(0, true), (1, true)]);
    }

    #[test]
    fn base_priority_sorts_by_rank() {
        let mut t = crate::collect::process::ProcessTracker::default();
        let mut s = t.sample_all(std::path::Path::new("/proc"), Default::default());
        s.truncate(1);
        for (pid, nice, policy) in [(1, 0, 0), (2, 19, 0), (3, -10, 0), (4, 0, crate::sys::SCHED_RR), (5, -5, 0)] {
            s.push(crate::collect::process::ProcSample { pid, nice, policy, ..s[0].clone() });
        }
        s.remove(0);
        let snap = Snapshot { processes: std::sync::Arc::new(t.update(s, std::time::Instant::now(), None, 1)), ..Default::default() };
        let order: Vec<i32> = sorted(&snap, &SortState::new("priority", false), "").into_iter().map(|i| snap.processes[i].pid()).collect();
        assert_eq!(order, [2, 1, 5, 3, 4]);
    }
}
