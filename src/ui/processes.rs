//! Processes page: apps / background / system groups with expandable rows and heat-shaded metrics.

use super::table::{self, col, ColumnDef, SortState};
use super::{theme, PageOut};
use crate::actions::{Action, ProcId};
use crate::apps::ProcKind;
use crate::collect::diskuse::busiest;
use crate::collect::power::Power;
use crate::collect::process::ProcessInfo;
use crate::collect::Snapshot;
use crate::settings::{Page, Settings};
use crate::util;
use egui::RichText;
use egui_extras::Column;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub const COLUMNS: &[ColumnDef] = &[
    col("name", "Name", 250.0, false),
    col("type", "Type", 90.0, false),
    col("status", "Status", 120.0, false),
    col("publisher", "Publisher", 150.0, false),
    col("pid", "PID", 70.0, true).asc(),
    col("procname", "Process name", 130.0, false),
    col("cmdline", "Command line", 260.0, false),
    col("cpu", "CPU", 70.0, true),
    col("memory", "Memory", 90.0, true),
    col("disk", "Disk", 80.0, true),
    col("network", "Network", 80.0, true),
    col("gpu", "GPU", 60.0, true),
    col("gpuengine", "GPU engine", 110.0, false),
    col("npu", "NPU", 60.0, true).needs_npu(),
    col("npuengine", "NPU engine", 110.0, false).needs_npu(),
    col("isolation", "Isolation", 80.0, false),
    col("power", "Power usage", 130.0, false).desc(),
    col("powertrend", "Power usage trend", 130.0, false).desc(),
];

#[derive(Clone, Debug, PartialEq)]
pub enum RowKind {
    Group(ProcKind, usize),
    Parent,
    Child,
    Window,
    Single,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub kind: RowKind,
    pub key: String,
    pub name: String,
    pub pid: Option<i32>,
    pub starttime: u64,
    pub pids: Vec<i32>,
    pub cpu: f32,
    pub mem: u64,
    pub disk: f64,
    pub disk_pct: f32,
    pub net: Option<f64>,
    pub gpu: Option<f32>,
    pub npu: Option<f32>,
    pub power: Option<Power>,
    pub power_avg: Option<f32>,
    pub status: String,
    pub proc_kind: ProcKind,
    pub has_window: bool,
    pub expanded: bool,
}

pub struct State {
    pub sort: SortState,
    /// The Disk column shows percents, so it sorts by them.
    pub disk_pct: bool,
    pub expanded: HashSet<String>,
    pub collapsed_groups: HashSet<ProcKind>,
    pub selected_key: Option<String>,
    /// The rows last drawn.
    shown: Rc<Vec<Row>>,
    /// The rows as last built, and what for: a redraw for a mouse move needs no new ones.
    rows: Option<(RowsKey, Rc<Vec<Row>>)>,
}

/// Everything `build_rows` depends on.
#[derive(PartialEq)]
struct RowsKey {
    seq: u64,
    group_by_type: bool,
    sort: SortState,
    disk_pct: bool,
    expanded: HashSet<String>,
    collapsed_groups: HashSet<ProcKind>,
}

impl State {
    /// The highlighted row, which may be gone by now.
    pub fn selected_row(&self) -> Option<&Row> {
        self.selected_key.as_ref().and_then(|k| self.shown.iter().find(|r| r.key == *k))
    }
}

impl Row {
    /// The processes behind a row that still run.
    pub fn procs(&self, snap: &Snapshot) -> Vec<ProcId> {
        let own = [self.pid.unwrap_or(-1)];
        // The row of a window stands for the process that owns it.
        let pids = if self.pids.is_empty() { &own[..] } else { &self.pids };
        pids.iter().filter_map(|p| snap.proc(*p)).map(|p| (p.pid(), p.sample.starttime)).collect()
    }

    /// What End task does to this row, with the name to show: a group ends as a whole, just as it is listed.
    pub fn end_task(&self, snap: &Snapshot) -> Option<(String, Action)> {
        let procs = self.procs(snap);
        let (pid, starttime) = (self.pid?, self.starttime);
        // Threads of the kernel can't be ended.
        if snap.proc(pid)?.sample.info.kernel_thread {
            return None;
        }
        let name = if self.kind == RowKind::Parent { self.key.split_once(':')?.1.to_string() } else { snap.name_of(pid) };
        Some(if procs.len() > 1 { (name.clone(), Action::EndGroup { name, procs }) } else { (name, Action::EndTask { pid, starttime }) })
    }
}

impl Default for State {
    fn default() -> Self {
        State {
            sort: SortState::new("name", false),
            disk_pct: false,
            expanded: HashSet::new(),
            collapsed_groups: HashSet::new(),
            selected_key: None,
            shown: Rc::default(),
            rows: None,
        }
    }
}

fn matches(snap: &Snapshot, p: &ProcessInfo, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let s = &p.sample;
    s.info.name.to_lowercase().contains(q)
        || snap.display.get(&s.pid).map(|d| d.to_lowercase().contains(q)).unwrap_or(false)
        || s.pid.to_string() == q
        || s.info.cmdline.join(" ").to_lowercase().contains(q)
        || super::publisher_matches(p, q)
}

/// Status of an app with a window that does not answer.
pub const NOT_RESPONDING: &str = "Not responding";

fn status_of(ps: &[&ProcessInfo], snap: &Snapshot) -> String {
    if ps.is_empty() {
        return String::new();
    }
    if ps.iter().all(|p| p.sample.state == 'T' || p.sample.state == 't') {
        "⏸ Suspended".into()
    } else if ps.iter().any(|p| snap.hung.contains(&p.pid())) {
        NOT_RESPONDING.into()
    } else if ps.iter().all(|p| p.sample.state == 'Z') {
        "Zombie".into()
    } else if ps.iter().any(|p| p.efficiency) {
        "🍃 Efficiency mode".into()
    } else {
        String::new()
    }
}

/// pid → app name for every process that is an app window owner or a descendant of one.
pub fn app_members(snap: &Snapshot) -> HashMap<i32, String> {
    let parent: HashMap<i32, i32> = snap.processes.iter().map(|p| (p.pid(), p.sample.ppid)).collect();
    let mut out = HashMap::new();
    for p in snap.processes.iter() {
        // Walk up to find the nearest App ancestor (including self).
        let mut cur = p.pid();
        for _ in 0..64 {
            if snap.kind(cur) == ProcKind::App {
                out.insert(p.pid(), snap.name_of(cur));
                break;
            }
            match parent.get(&cur) {
                Some(&pp) if pp > 1 => cur = pp,
                _ => break,
            }
        }
    }
    out
}

pub fn app_owner_fn(snap: &Snapshot) -> impl Fn(i32) -> Option<String> {
    let m = app_members(snap);
    move |pid| m.get(&pid).cloned()
}

fn cmp_rows(a: &Row, b: &Row, st: &State, snap: &Snapshot) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let sort = &st.sort;
    let watts = |p: Option<Power>| p.map_or(-1.0, |p| p.total());
    let o = match sort.col {
        "power" => watts(a.power).total_cmp(&watts(b.power)),
        "powertrend" => a.power_avg.unwrap_or(-1.0).total_cmp(&b.power_avg.unwrap_or(-1.0)),
        "cpu" => a.cpu.partial_cmp(&b.cpu).unwrap_or(Ordering::Equal),
        "memory" => a.mem.cmp(&b.mem),
        "disk" if st.disk_pct => a.disk_pct.partial_cmp(&b.disk_pct).unwrap_or(Ordering::Equal),
        "disk" => a.disk.partial_cmp(&b.disk).unwrap_or(Ordering::Equal),
        "network" => a.net.unwrap_or(-1.0).partial_cmp(&b.net.unwrap_or(-1.0)).unwrap_or(Ordering::Equal),
        "gpu" => a.gpu.unwrap_or(-1.0).partial_cmp(&b.gpu.unwrap_or(-1.0)).unwrap_or(Ordering::Equal),
        "pid" => a.pid.cmp(&b.pid),
        "status" => a.status.cmp(&b.status),
        "publisher" => {
            let f = |r: &Row| r.pid.and_then(|p| snap.proc(p)).and_then(super::publisher_of).unwrap_or_default();
            f(a).cmp(&f(b))
        }
        "gpuengine" => {
            let f = |r: &Row| super::gpu_engine_text(snap, r.pids.iter().filter_map(|p| snap.proc(*p))).unwrap_or_default();
            f(a).cmp(&f(b))
        }
        "npu" => a.npu.unwrap_or(-1.0).partial_cmp(&b.npu.unwrap_or(-1.0)).unwrap_or(Ordering::Equal),
        "npuengine" => {
            let f = |r: &Row| super::npu_engine_text(snap, r.pids.iter().filter_map(|p| snap.proc(*p))).unwrap_or_default();
            f(a).cmp(&f(b))
        }
        "isolation" => {
            let f = |r: &Row| r.pid.and_then(|p| snap.proc(p)).and_then(|p| p.sample.isolation).unwrap_or_default();
            f(a).cmp(f(b))
        }
        "procname" | "cmdline" => {
            let n = |r: &Row| r.pid.and_then(|p| snap.proc(p)).map(|p| p.sample.info.name.to_lowercase()).unwrap_or_default();
            n(a).cmp(&n(b))
        }
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    };
    sort.apply(o).then_with(|| a.name.cmp(&b.name))
}

/// Build the visible rows for the current snapshot.
pub fn build_rows(snap: &Snapshot, st: &State, group_by_type: bool, q: &str) -> Vec<Row> {
    let members = app_members(snap);
    // groups: (kind, name) → pids
    let mut groups: HashMap<(ProcKind, String), Vec<&ProcessInfo>> = HashMap::new();
    for p in snap.processes.iter() {
        if !matches(snap, p, q) && !members.get(&p.pid()).map(|n| n.to_lowercase().contains(q)).unwrap_or(false) {
            continue;
        }
        let (kind, name) = if let Some(app) = members.get(&p.pid()) {
            (ProcKind::App, app.clone())
        } else if p.sample.info.kernel_thread {
            (ProcKind::System, "Linux kernel".to_string())
        } else {
            (snap.kind(p.pid()), snap.name_of(p.pid()))
        };
        groups.entry((kind, name)).or_default().push(p);
    }
    let mut parents: Vec<Row> = Vec::new();
    for ((kind, name), mut ps) in groups {
        ps.sort_by_key(|p| p.sample.starttime);
        let key = format!("{kind:?}:{name}");
        let root = ps.iter().find(|p| snap.windows.contains_key(&p.pid())).or(ps.first()).copied();
        let has_window = ps.iter().any(|p| snap.windows.contains_key(&p.pid()));
        let gpus: Vec<f32> = ps.iter().filter_map(|p| p.gpu_pct).collect();
        parents.push(Row {
            kind: if ps.len() > 1 || has_window { RowKind::Parent } else { RowKind::Single },
            expanded: st.expanded.contains(&key),
            name: if ps.len() > 1 { format!("{name} ({})", ps.len()) } else { name.clone() },
            key,
            pid: root.map(|p| p.pid()),
            starttime: root.map(|p| p.sample.starttime).unwrap_or(0),
            pids: ps.iter().map(|p| p.pid()).collect(),
            cpu: ps.iter().map(|p| p.cpu_pct).sum::<f32>().min(100.0),
            mem: ps.iter().map(|p| p.private_bytes).sum(),
            disk: ps.iter().map(|p| p.disk_bps()).sum(),
            disk_pct: busiest(ps.iter().map(|p| &p.disk_use)),
            net: ps.iter().filter_map(|p| p.net_bps()).reduce(|a, b| a + b),
            gpu: (!gpus.is_empty()).then(|| gpus.iter().sum::<f32>().min(100.0)),
            npu: super::npu_sum(ps.iter().copied()),
            power: ps.iter().filter_map(|p| p.power).reduce(Power::add),
            power_avg: ps.iter().filter_map(|p| p.power_avg).reduce(|a, b| a + b),
            status: status_of(&ps, snap),
            proc_kind: kind,
            has_window,
        });
    }
    parents.sort_by(|a, b| cmp_rows(a, b, st, snap));
    let kinds: &[ProcKind] = if group_by_type { &[ProcKind::App, ProcKind::Background, ProcKind::System] } else { &[ProcKind::App] };
    let mut out = Vec::new();
    for &k in kinds {
        let these: Vec<&Row> = parents.iter().filter(|r| !group_by_type || r.proc_kind == k).collect();
        if group_by_type {
            if these.is_empty() {
                continue;
            }
            out.push(Row {
                kind: RowKind::Group(k, these.len()),
                key: format!("group:{k:?}"),
                name: format!("{} ({})", k.group_title(), these.len()),
                pid: None,
                starttime: 0,
                pids: vec![],
                cpu: 0.0,
                mem: 0,
                disk: 0.0,
                disk_pct: 0.0,
                net: None,
                gpu: None,
                npu: None,
                power: None,
                power_avg: None,
                status: String::new(),
                proc_kind: k,
                has_window: false,
                expanded: !st.collapsed_groups.contains(&k),
            });
            if st.collapsed_groups.contains(&k) {
                continue;
            }
        }
        for r in these {
            out.push(r.clone());
            if r.kind == RowKind::Parent && r.expanded {
                if let Some(pid) = r.pid {
                    for t in snap.windows.get(&pid).into_iter().flatten().filter(|t| !t.is_empty()) {
                        out.push(Row { kind: RowKind::Window, name: t.clone(), pids: vec![], key: format!("{}:w:{t}", r.key), ..r.clone() });
                    }
                }
                let mut kids: Vec<Row> = r
                    .pids
                    .iter()
                    .filter_map(|pid| snap.proc(*pid))
                    .map(|p| Row {
                        kind: RowKind::Child,
                        key: format!("{}:{}", r.key, p.pid()),
                        name: if p.sample.info.kernel_thread { p.sample.info.name.clone() } else { snap.name_of(p.pid()) },
                        pid: Some(p.pid()),
                        starttime: p.sample.starttime,
                        pids: vec![p.pid()],
                        cpu: p.cpu_pct,
                        mem: p.private_bytes,
                        disk: p.disk_bps(),
                        disk_pct: p.disk_pct(),
                        net: p.net_bps(),
                        gpu: p.gpu_pct,
                        npu: p.npu_pct,
                        power: p.power,
                        power_avg: p.power_avg,
                        status: status_of(&[p], snap),
                        proc_kind: r.proc_kind,
                        has_window: snap.windows.contains_key(&p.pid()),
                        expanded: false,
                    })
                    .collect();
                kids.sort_by(|a, b| cmp_rows(a, b, st, snap));
                out.extend(kids);
            }
        }
        if !group_by_type {
            break;
        }
    }
    out
}

/// `build_rows`, or the rows of the last call when nothing they depend on has changed.
fn rows(snap: &Snapshot, st: &mut State, group_by_type: bool, q: &str) -> Rc<Vec<Row>> {
    // Publishers are looked up in the background and may arrive without a new snapshot.
    if !q.is_empty() || st.sort.col == "publisher" {
        st.rows = None;
        return Rc::new(build_rows(snap, st, group_by_type, q));
    }
    let key = RowsKey {
        seq: snap.seq,
        group_by_type,
        sort: st.sort,
        disk_pct: st.disk_pct,
        expanded: st.expanded.clone(),
        collapsed_groups: st.collapsed_groups.clone(),
    };
    if let Some((_, rows)) = st.rows.as_ref().filter(|(k, _)| *k == key) {
        return rows.clone();
    }
    let rows = Rc::new(build_rows(snap, st, group_by_type, q));
    st.rows = Some((key, rows.clone()));
    rows
}

/// A band like the ones Windows shows, and the watts behind it. The limits are LinuxTM's own: Microsoft
/// does not publish its.
fn power_text(watts: f32) -> String {
    let band = match watts {
        w if w < 1.0 => "Very low",
        w if w < 5.0 => "Low",
        w if w < 15.0 => "Moderate",
        w if w < 40.0 => "High",
        _ => "Very high",
    };
    match watts {
        w if w < 0.05 => band.into(),
        w if w < 99.95 => format!("{band} ({w:.1} W)"),
        w => format!("{band} ({w:.0} W)"),
    }
}

fn power_cell(ui: &mut egui::Ui, watts: Option<f32>) {
    match watts {
        Some(w) => {
            table::heat_bg(ui, w / 40.0);
            table::cell_text(ui, false, power_text(w));
        }
        None => table::cell_text(ui, false, RichText::new("—").color(super::muted(ui))),
    }
}

/// Why there are no watts.
fn power_hint(snap: &Snapshot) -> &'static str {
    match snap.net_helper {
        crate::collect::NetHelper::Running => "This processor does not report its power, or the linuxtm-netd helper is older than LinuxTM.",
        _ => "Measuring power needs the linuxtm-netd helper. Run ./install.sh without --no-root to install it.",
    }
}

pub fn toolbar(ui: &mut egui::Ui, st: &mut State, snap: &Snapshot, settings: &mut Settings, out: &mut PageOut) {
    ui.menu_button("👁 View ⏷", |ui| {
        if ui.checkbox(&mut settings.group_by_type, "Group by type").changed() {
            out.settings_changed = true;
        }
        if ui.button("Expand all").clicked() {
            st.collapsed_groups.clear();
            st.expanded.insert("__all__".into());
            ui.close();
        }
        if ui.button("Collapse all").clicked() {
            st.expanded.clear();
            ui.close();
        }
        ui.separator();
        ui.menu_button("Resource values", |ui| super::resource_values_menu(ui, snap, settings, out));
    });
}

fn row_menu(ui: &mut egui::Ui, r: &Row, st: &mut State, snap: &Snapshot, settings: &mut Settings, out: &mut PageOut) {
    let Some(pid) = r.pid else { return };
    let p = snap.proc(pid);
    let group = r.kind == RowKind::Parent;
    if group && ui.button(if r.expanded { "Collapse" } else { "Expand" }).clicked() {
        toggle(st, &r.key);
        ui.close();
    }
    if r.has_window && ui.button("Switch to").clicked() {
        out.actions.push(Action::Raise { pid });
        ui.close();
    }
    let end = r.end_task(snap);
    if ui.add_enabled(end.is_some(), egui::Button::new("End task")).clicked() {
        if let Some((name, action)) = end {
            out.end_task(false, snap, &name, action);
        }
        ui.close();
    }
    if let Some(p) = p {
        if crate::actions::restart_argv(&p.sample.info.name).is_some() && ui.button("Restart").clicked() {
            out.actions.push(Action::RestartShell { pid, starttime: r.starttime, name: p.sample.info.name.clone() });
            ui.close();
        }
    }
    ui.menu_button("Resource values", |ui| super::resource_values_menu(ui, snap, settings, out));
    if let Some(p) = p {
        let on = p.efficiency;
        if ui.add(egui::Button::new("Efficiency mode").selected(on)).clicked() {
            out.efficiency(settings, &snap.name_of(pid), r.procs(snap), !on);
            ui.close();
        }
        if p.sample.state == 'T' {
            if ui.button("Resume").clicked() {
                out.actions.push(Action::Resume { pid, starttime: r.starttime });
                ui.close();
            }
        } else if ui.button("Suspend").clicked() {
            out.actions.push(Action::Suspend { pid, starttime: r.starttime });
            ui.close();
        }
    }
    ui.separator();
    if ui.button("Create memory dump file").clicked() {
        out.actions.push(Action::Dump { pid, starttime: r.starttime, name: p.map(|p| p.sample.info.name.clone()).unwrap_or_default() });
        ui.close();
    }
    ui.separator();
    if ui.button("Go to details").clicked() {
        out.goto = Some((Page::Details, Some(pid)));
        ui.close();
    }
    if let Some(exe) = p.and_then(|p| p.sample.info.exe.clone()) {
        if ui.button("Open file location").clicked() {
            out.actions.push(Action::OpenLocation(exe));
            ui.close();
        }
    }
    if ui.button("Search online").clicked() {
        let n = p.map(|p| p.sample.info.name.clone()).unwrap_or_else(|| r.name.clone());
        out.actions.push(Action::SearchOnline(format!("{n} linux process")));
        ui.close();
    }
    if ui.button("Properties").clicked() {
        out.dialogs.push(super::properties::process(snap, pid));
        ui.close();
    }
}

fn toggle(st: &mut State, key: &str) {
    if !st.expanded.remove(key) {
        st.expanded.insert(key.to_string());
    }
}

pub fn show(ui: &mut egui::Ui, st: &mut State, snap: &Snapshot, settings: &mut Settings, q: &str, selected: &mut Option<i32>, out: &mut PageOut) {
    let usage = super::Usage::new(snap, settings);
    st.disk_pct = usage.disk_pct;
    // Expand all request
    if st.expanded.remove("__all__") {
        let rows = build_rows(snap, st, settings.group_by_type, q);
        for r in rows.iter().filter(|r| r.kind == RowKind::Parent) {
            st.expanded.insert(r.key.clone());
        }
    }
    let rows = rows(snap, st, settings.group_by_type, q);
    st.shown = rows.clone();
    if !snap.have_windows && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        ui.label(
            RichText::new("Wayland session: apps are detected from their desktop entries, because Wayland does not let other programs list windows.")
                .small()
                .color(super::muted(ui)),
        );
    }
    let cols = table::visible(COLUMNS, &settings.processes_columns);
    let dark = ui.visuals().dark_mode;
    let mem_total = snap.mem.info.total.max(1) as f32;
    let net_total: f32 = snap.nets.iter().map(|n| n.send.last() + n.recv.last()).sum();
    let net_cap = usage.net_cap as f32;
    let totals: HashMap<&str, String> = [
        ("cpu", format!("{:.0}%", snap.cpu.total.last())),
        ("memory", format!("{:.0}%", snap.mem.used.last())),
        ("disk", format!("{:.0}%", snap.disks.iter().map(|d| d.active.last()).fold(0.0, f32::max))),
        (
            "network",
            match (net_cap > 0.0, snap.processes.iter().filter_map(|p| p.net_bps()).reduce(|a, b| a + b)) {
                (true, _) => format!("{:.0}%", net_total / net_cap * 100.0),
                (false, Some(sum)) => util::fmt_mbps(sum),
                (false, None) => "—".into(),
            },
        ),
        ("gpu", if snap.gpus.is_empty() { "—".into() } else { format!("{:.0}%", snap.gpus.iter().map(|g| g.util.last()).fold(0.0, f32::max)) }),
        ("npu", super::npu_total(snap).map_or("—".into(), |v| format!("{v:.0}%"))),
    ]
    .into_iter()
    .collect();

    // Keyboard: ↑/↓ move, → expand, ← collapse, Enter switches to the app (or expands a group).
    let mut scroll_to: Option<usize> = None;
    if super::keys_free(ui.ctx()) {
        let (up, down, left, right, enter) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::Enter),
            )
        });
        let selectable: Vec<usize> = (0..rows.len()).filter(|&i| !matches!(rows[i].kind, RowKind::Group(..))).collect();
        let cur = selectable.iter().position(|&i| st.selected_key.as_ref() == Some(&rows[i].key));
        let next = if down {
            Some(cur.map(|c| (c + 1).min(selectable.len().saturating_sub(1))).unwrap_or(0))
        } else if up {
            Some(cur.map(|c| c.saturating_sub(1)).unwrap_or(0))
        } else {
            None
        };
        if let Some(n) = next.and_then(|n| selectable.get(n)) {
            let r = &rows[*n];
            st.selected_key = Some(r.key.clone());
            *selected = r.pid;
            scroll_to = Some(*n);
        }
        if let Some(r) = cur.and_then(|c| selectable.get(c)).map(|&i| &rows[i]) {
            if r.kind == RowKind::Parent && ((right && !r.expanded) || (left && r.expanded)) {
                toggle(st, &r.key);
            }
            if enter {
                if r.has_window {
                    if let Some(pid) = r.pid {
                        out.actions.push(Action::Raise { pid });
                    }
                } else if r.kind == RowKind::Parent {
                    toggle(st, &r.key);
                }
            }
        }
    }
    let mut tb = table::clickable(ui, "processes", false);
    if let Some(i) = scroll_to {
        tb = tb.scroll_to_row(i, None);
    }
    for (i, c) in cols.iter().enumerate() {
        tb = tb.column(if i == cols.len() - 1 { Column::remainder().at_least(c.width * 0.6) } else { Column::initial(c.width).at_least(40.0).clip(true) });
    }
    let mut changed_cols = false;
    let mut col_ids = settings.processes_columns.clone();
    tb.header(40.0, |mut h| {
        for c in &cols {
            changed_cols |= table::header_col(&mut h, c, &mut st.sort, totals.get(c.id).cloned(), COLUMNS, &mut col_ids);
        }
    })
    .body(|body| {
        body.rows(26.0, rows.len(), |mut row| {
            let r = &rows[row.index()];
            let is_sel = match (&r.kind, &st.selected_key) {
                (RowKind::Group(..), _) => false,
                (_, Some(k)) => *k == r.key,
                _ => false,
            };
            row.set_selected(is_sel);
            for c in &cols {
                row.col(|ui| cell(ui, c, r, snap, &usage, st, dark, mem_total));
            }
            let resp = row.response();
            if resp.clicked() || resp.secondary_clicked() {
                match r.kind {
                    RowKind::Group(k, _) => {
                        if !st.collapsed_groups.remove(&k) {
                            st.collapsed_groups.insert(k);
                        }
                    }
                    _ => {
                        *selected = r.pid;
                        st.selected_key = Some(r.key.clone());
                    }
                }
            }
            if resp.double_clicked() {
                if r.kind == RowKind::Parent {
                    toggle(st, &r.key);
                }
                if r.has_window {
                    if let Some(pid) = r.pid {
                        out.actions.push(Action::Raise { pid });
                    }
                }
            }
            if !matches!(r.kind, RowKind::Group(..)) {
                resp.context_menu(|ui| row_menu(ui, r, st, snap, settings, out));
            }
        });
    });
    if changed_cols || col_ids != settings.processes_columns {
        settings.processes_columns = col_ids;
        out.settings_changed = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn cell(ui: &mut egui::Ui, c: &ColumnDef, r: &Row, snap: &Snapshot, usage: &super::Usage, st: &mut State, dark: bool, mem_total: f32) {
    if let RowKind::Group(..) = r.kind {
        if c.id == "name" {
            let arrow = if r.expanded { "⏷" } else { "⏵" };
            ui.label(RichText::new(format!("{arrow}  {}", r.name)).strong().size(13.5));
        }
        return;
    }
    let p = r.pid.and_then(|pid| snap.proc(pid));
    match c.id {
        "name" => {
            let indent = match r.kind {
                RowKind::Child => 34.0,
                RowKind::Window => 34.0,
                _ => 4.0,
            };
            ui.add_space(indent);
            if r.kind == RowKind::Parent {
                let arrow = if r.expanded { "⏷" } else { "⏵" };
                if ui.add(egui::Button::new(arrow).frame(false).small()).clicked() {
                    toggle(st, &r.key);
                }
            } else if r.kind == RowKind::Single {
                ui.add_space(18.0);
            }
            if r.kind == RowKind::Window {
                ui.label(RichText::new("🗖").color(theme::ACCENT));
            } else {
                theme::app_icon(ui, r.pid.and_then(|p| snap.icons.get(&p)).map(|x| x.as_path()), &r.name, 16.0);
            }
            ui.add(egui::Label::new(&r.name).truncate());
        }
        _ if r.kind == RowKind::Window => {}
        "type" => table::cell_text(ui, false, if r.has_window || r.proc_kind == ProcKind::App { "App" } else { "Process" }),
        "status" => {
            let col = if r.status.contains("Efficiency") { theme::LEAF } else if r.status == NOT_RESPONDING { theme::WARN } else { ui.visuals().text_color() };
            table::cell_text(ui, false, RichText::new(&r.status).color(col));
        }
        "pid" => table::cell_text(ui, true, if r.kind == RowKind::Parent { String::new() } else { r.pid.map(|p| p.to_string()).unwrap_or_default() }),
        "procname" => table::cell_text(ui, false, p.map(|p| p.sample.info.name.clone()).unwrap_or_default()),
        "publisher" => table::cell_text(ui, false, p.and_then(super::publisher_of).unwrap_or_default()),
        "gpuengine" => table::cell_text(ui, false, super::gpu_engine_text(snap, r.pids.iter().filter_map(|pid| snap.proc(*pid))).unwrap_or_default()),
        "cmdline" => table::cell_text(ui, false, p.map(|p| p.sample.info.cmdline.join(" ")).unwrap_or_default()),
        "cpu" => {
            table::heat_bg(ui, r.cpu / 50.0);
            table::cell_text(ui, true, format!("{:.1}%", r.cpu));
        }
        "memory" => {
            table::heat_bg(ui, r.mem as f32 / mem_total * 4.0);
            table::cell_text(ui, true, usage.mem(r.mem));
        }
        "disk" => {
            table::heat_bg(ui, if usage.disk_pct { r.disk_pct / 50.0 } else { (r.disk / (100.0 * 1024.0 * 1024.0)) as f32 });
            table::cell_text(ui, true, usage.disk(r.disk, r.disk_pct));
        }
        "network" => match r.net {
            Some(n) => {
                table::heat_bg(ui, (n / (10.0 * 1024.0 * 1024.0)) as f32);
                table::cell_text(ui, true, usage.net(n));
            }
            None => {
                table::cell_text(ui, true, RichText::new("—").color(super::muted(ui)));
                ui.response().on_hover_text(super::net_unavailable_text(snap));
            }
        },
        "gpu" => match r.gpu {
            Some(g) => {
                table::heat_bg(ui, g / 100.0);
                table::cell_text(ui, true, format!("{g:.0}%"));
            }
            None => table::cell_text(ui, true, RichText::new("—").color(super::muted(ui))),
        },
        "npu" => match r.npu {
            Some(n) => {
                table::heat_bg(ui, n / 100.0);
                table::cell_text(ui, true, format!("{n:.0}%"));
            }
            None => table::cell_text(ui, true, RichText::new("—").color(super::muted(ui))),
        },
        "npuengine" => table::cell_text(ui, false, super::npu_engine_text(snap, r.pids.iter().filter_map(|pid| snap.proc(*pid))).unwrap_or_default()),
        "isolation" => table::cell_text(ui, false, p.and_then(|p| p.sample.isolation).unwrap_or_default()),
        "power" => {
            power_cell(ui, r.power.map(|p| p.total()));
            let text = match r.power {
                Some(Power { cpu, gpu: Some(gpu) }) => format!("Processor {cpu:.1} W, graphics card {gpu:.1} W"),
                Some(Power { cpu, gpu: None }) => format!("Processor {cpu:.1} W. The power of its graphics card is not known"),
                None => power_hint(snap).into(),
            };
            ui.response().on_hover_text(text);
        }
        "powertrend" => {
            power_cell(ui, r.power_avg);
            ui.response().on_hover_text(if r.power_avg.is_some() { "Average over about 2 minutes" } else { power_hint(snap) });
        }
        _ => {}
    }
    let _ = dark;
}

/// What End task does in the compact list: everything that the Processes page shows as this app.
pub fn end_app(snap: &Snapshot, pid: i32) -> Option<(String, Action)> {
    let name = snap.name_of(pid);
    let key = format!("{:?}:{name}", ProcKind::App);
    build_rows(snap, &State::default(), true, "").iter().find(|r| r.key == key)?.end_task(snap)
}

/// The list shown in compact ("fewer details") mode.
pub fn compact_list(ui: &mut egui::Ui, snap: &Snapshot, selected: &mut Option<i32>, out: &mut PageOut) {
    let mut apps: Vec<(String, i32)> = snap.processes.iter().filter(|p| snap.kind(p.pid()) == ProcKind::App).map(|p| (snap.name_of(p.pid()), p.pid())).collect();
    apps.sort();
    apps.dedup_by(|a, b| a.0 == b.0);
    ui.label(RichText::new("LinuxTM").strong().color(theme::ACCENT));
    ui.add_space(4.0);
    if apps.is_empty() {
        ui.label(RichText::new("No apps with windows are running.").color(super::muted(ui)));
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        for (name, pid) in apps {
            let label = if snap.hung.contains(&pid) { format!("{name} ({NOT_RESPONDING})") } else { name.clone() };
            ui.horizontal(|ui| {
                theme::app_icon(ui, snap.icons.get(&pid).map(|x| x.as_path()), &name, 18.0);
                let r = ui.selectable_label(*selected == Some(pid), label);
                if r.clicked() {
                    *selected = Some(pid);
                }
                if r.double_clicked() {
                    out.actions.push(Action::Raise { pid });
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::process::{ProcSample, StaticInfo};
    use std::sync::Arc;
    use std::time::Duration;

    fn p(pid: i32, ppid: i32, name: &str, cpu: f32) -> ProcessInfo {
        ProcessInfo {
            sample: ProcSample {
                pid,
                ppid,
                starttime: pid as u64,
                info: Arc::new(StaticInfo { name: name.into(), cmdline: vec![name.into()], ..Default::default() }),
                state: 'S',
                uid: 1000,
                euid: 1000,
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
            private_bytes: 10,
            efficiency: false,
        }
    }

    fn snap() -> Snapshot {
        let mut s = Snapshot { processes: vec![p(10, 1, "firefox", 2.0), p(11, 10, "Isolated Web Co", 3.0), p(20, 1, "syncthing", 1.0)].into(), seq: 1, proc_seq: 1, ..Default::default() };
        let kinds = Arc::make_mut(&mut s.kinds);
        kinds.insert(10, ProcKind::App);
        kinds.insert(11, ProcKind::Background);
        kinds.insert(20, ProcKind::Background);
        Arc::make_mut(&mut s.windows).insert(10, vec!["Mozilla Firefox".into()]);
        s
    }

    #[test]
    fn groups_apps_with_children() {
        let s = snap();
        let st = State::default();
        let rows = build_rows(&s, &st, true, "");
        assert_eq!(rows[0].kind, RowKind::Group(ProcKind::App, 1));
        assert_eq!(rows[1].name, "firefox (2)");
        assert_eq!(rows[1].cpu, 5.0);
        assert_eq!(rows[1].pid, Some(10));
        assert_eq!(rows[2].kind, RowKind::Group(ProcKind::Background, 1));
        assert_eq!(rows[3].pid, Some(20));
        assert_eq!(rows.len(), 4);
    }

    #[test]
    fn rows_are_kept_until_something_changes() {
        let mut s = snap();
        let mut st = State::default();
        let first = rows(&s, &mut st, true, "");
        assert!(Rc::ptr_eq(&first, &rows(&s, &mut st, true, "")));
        type Change<'a> = &'a dyn Fn(&mut Snapshot, &mut State);
        let changes: [Change; 5] = [
            &|s, _| s.seq += 1,
            &|_, st| st.sort = SortState::new("cpu", true),
            &|_, st| st.disk_pct = true,
            &|_, st| toggle(st, "App:firefox"),
            &|_, st| _ = st.collapsed_groups.insert(ProcKind::Background),
        ];
        for (i, change) in changes.iter().enumerate() {
            let old = rows(&s, &mut st, true, "");
            change(&mut s, &mut st);
            let new = rows(&s, &mut st, true, "");
            assert!(!Rc::ptr_eq(&old, &new), "change {i}");
            assert_eq!(format!("{new:?}"), format!("{:?}", build_rows(&s, &st, true, "")), "change {i}");
        }
        assert!(!Rc::ptr_eq(&rows(&s, &mut st, true, ""), &rows(&s, &mut st, false, "")));
        assert!(rows(&s, &mut st, true, "fire").iter().all(|r| r.pid != Some(20)));
    }

    #[test]
    fn search_filters() {
        let s = snap();
        let rows = build_rows(&s, &State::default(), true, "fire");
        assert!(rows.iter().all(|r| r.pid != Some(20)));
        assert!(rows.iter().any(|r| r.pid == Some(10)));
    }

    #[test]
    fn expanded_shows_children_and_windows() {
        let s = snap();
        let mut st = State::default();
        st.expanded.insert("App:firefox".into());
        let rows = build_rows(&s, &st, true, "");
        assert_eq!(rows[2].kind, RowKind::Window);
        assert_eq!(rows[2].name, "Mozilla Firefox");
        assert!(rows.iter().any(|r| r.kind == RowKind::Child && r.pid == Some(11)));
    }

    #[test]
    fn disk_sorts_by_what_it_shows() {
        let mut s = snap();
        let ps = Arc::make_mut(&mut s.processes);
        // The browser moves more bytes, but keeps its disk busy for less time.
        ps[0].disk_read_bps = 9e6;
        ps[0].disk_use = vec![((259, 0), 4.0)];
        ps[1].disk_use = vec![((259, 0), 1.0), ((8, 0), 2.0)];
        ps[2].disk_read_bps = 1e6;
        ps[2].disk_use = vec![((8, 0), 60.0)];
        let mut st = State { sort: SortState::new("disk", true), ..Default::default() };
        let first = |st: &State| build_rows(&s, st, false, "").iter().map(|r| (r.pid, r.disk_pct)).next();
        assert_eq!(first(&st), Some((Some(10), 5.0)));
        st.disk_pct = true;
        assert_eq!(first(&st), Some((Some(20), 60.0)));
    }

    #[test]
    fn sorts_by_watts_and_adds_them_up() {
        let mut s = snap();
        let ps = Arc::make_mut(&mut s.processes);
        // Syncthing uses less processor time than the browser, but the graphics card too.
        ps[0].power = Some(Power { cpu: 2.0, gpu: Some(0.0) });
        ps[1].power = Some(Power { cpu: 3.0, gpu: Some(1.0) });
        ps[2].power = Some(Power { cpu: 1.0, gpu: Some(30.0) });
        let st = State { sort: SortState::new("power", true), ..Default::default() };
        let rows = build_rows(&s, &st, false, "");
        assert_eq!(rows.iter().map(|r| r.power.unwrap().total()).collect::<Vec<_>>(), [31.0, 6.0]);
    }

    #[test]
    fn a_hung_window_marks_the_app() {
        let mut s = snap();
        Arc::make_mut(&mut s.hung).insert(10);
        let status = |s: &Snapshot| build_rows(s, &State::default(), true, "")[1].status.clone();
        assert_eq!(status(&s), NOT_RESPONDING);
        for p in Arc::make_mut(&mut s.processes) {
            p.sample.state = 'T';
        }
        assert_eq!(status(&s), "⏸ Suspended", "a suspended app cannot answer");
    }

    #[test]
    fn power_bands() {
        assert_eq!(power_text(0.04), "Very low");
        assert_eq!(power_text(0.5), "Very low (0.5 W)");
        assert_eq!(power_text(5.0), "Moderate (5.0 W)");
        assert_eq!(power_text(120.4), "Very high (120 W)");
    }

    /// End task on a group ends the processes listed under it: not the children that are apps of their own,
    /// and not only the oldest one's.
    #[test]
    fn a_group_ends_as_it_is_shown() {
        let mut s = snap();
        let mut thread = p(12, 2, "kworker", 0.0);
        thread.sample.info = Arc::new(StaticInfo { name: "kworker".into(), kernel_thread: true, ..Default::default() });
        s.processes = Arc::new(vec![p(20, 1, "bash", 0.0), p(21, 1, "bash", 0.0), p(22, 20, "make", 0.0), thread]);
        let rows = build_rows(&s, &State::default(), true, "");
        let end = |name: &str| rows.iter().find(|r| r.name == name).unwrap().end_task(&s);
        assert_eq!(end("bash (2)"), Some(("bash".into(), Action::EndGroup { name: "bash".into(), procs: vec![(20, 20), (21, 21)] })));
        assert_eq!(end("make"), Some(("make".into(), Action::EndTask { pid: 22, starttime: 22 })));
        assert_eq!(end("Linux kernel"), None);
        // The highlighted row counts, and only while it is there.
        let mut st = State { shown: Rc::new(rows), selected_key: Some("Background:bash".into()), ..Default::default() };
        assert_eq!(st.selected_row().unwrap().procs(&s), [(20, 20), (21, 21)]);
        st.shown = Rc::default();
        assert!(st.selected_row().is_none());
    }

    /// The name is what people aim at, so a click on its letters must reach the row.
    #[test]
    fn a_click_on_the_name_selects_the_row() {
        for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
            let (mut st, mut selected, s) = (State::default(), None, snap());
            table::click_on_text("syncthing", button, |ui| show(ui, &mut st, &s, &mut Settings::default(), "", &mut selected, &mut PageOut::default()));
            assert_eq!((st.selected_key.as_deref(), selected), (Some("Background:syncthing"), Some(20)), "{button:?}");
        }
    }

    #[test]
    fn ending_system_processes_always_asks() {
        let mut s = snap();
        s.processes = Arc::new(vec![p(1, 0, "systemd", 0.0), p(20, 1, "bash", 0.0)]);
        for (pid, asks) in [(1, true), (20, false)] {
            let mut out = PageOut::default();
            out.end_task(false, &s, "x", Action::EndTask { pid, starttime: 0 });
            assert_eq!((out.dialogs.len(), out.actions.len()), (asks as usize, !asks as usize));
        }
    }
}
