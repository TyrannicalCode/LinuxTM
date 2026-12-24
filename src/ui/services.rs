//! Services page (systemd units).

use super::table::{self, col, ColumnDef, SortState};
use super::dialogs::Dialog;
use super::{theme, Loader, PageOut};
use crate::actions::{Action, ServiceVerb};
use crate::collect::Snapshot;
use crate::services::{load_services, Service, ServiceStatus};
use crate::settings::Page;
use egui::RichText;
use egui_extras::Column;
use std::collections::HashMap;
use std::time::Duration;

const COLUMNS: &[ColumnDef] = &[
    col("name", "Name", 220.0, false),
    col("pid", "PID", 70.0, true).asc(),
    col("description", "Description", 320.0, false),
    col("status", "Status", 90.0, false),
    col("startup", "Startup type", 100.0, false),
];

pub struct State {
    pub user: bool,
    pub force_reload: bool,
    pub selected: Option<String>,
    pub scroll_to_selected: bool,
    sort: SortState,
    loader: Loader<Option<Vec<Service>>>,
    loaded_user: bool,
    cols: Vec<String>,
    /// Shown in the Services window, which has no process list to take PIDs from.
    pub in_window: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            user: false,
            force_reload: false,
            selected: None,
            scroll_to_selected: false,
            sort: SortState::new("name", false),
            loader: Loader::default(),
            loaded_user: false,
            cols: COLUMNS.iter().map(|c| c.id.to_string()).collect(),
            in_window: false,
        }
    }
}

impl State {
    pub fn for_window(unit: Option<String>, user: bool) -> State {
        let cols = COLUMNS.iter().filter(|c| c.id != "pid").map(|c| c.id.to_string()).collect();
        State { user, scroll_to_selected: unit.is_some(), selected: unit, cols, in_window: true, ..Default::default() }
    }
}

/// Opens the Services window, at `unit` when there is one.
fn open_window(unit: Option<&str>, user: bool, out: &mut PageOut) {
    let Some(exe) = crate::util::own_exe() else { return };
    let mut argv = vec![exe, "--services".into()];
    argv.extend(unit.map(String::from));
    if user {
        argv.push("--user".into());
    }
    out.actions.push(Action::OpenProgram(argv));
}

pub fn toolbar(ui: &mut egui::Ui, st: &mut State, out: &mut PageOut) {
    for (user, label) in [(false, "System services"), (true, "My services")] {
        if ui.selectable_label(st.user == user, label).clicked() && st.user != user {
            st.user = user;
            st.force_reload = true;
            // The buttons must not act on a service of the other list.
            st.selected = None;
        }
    }
    ui.separator();
    let sel = st.selected.clone();
    for (label, verb) in [("▶ Start", ServiceVerb::Start), ("■ Stop", ServiceVerb::Stop), ("⟳ Restart", ServiceVerb::Restart)] {
        if ui.add_enabled(sel.is_some(), egui::Button::new(label)).clicked() {
            if let Some(u) = &sel {
                out.actions.push(Action::Service { unit: u.clone(), verb, user: st.user });
            }
        }
    }
    if !st.in_window && ui.button("Open Services").clicked() {
        open_window(sel.as_deref(), st.user, out);
    }
}

fn unit_pids(snap: &Snapshot, user: bool) -> HashMap<String, i32> {
    let mut m: HashMap<String, i32> = HashMap::new();
    for p in snap.processes.iter() {
        let Some(u) = &p.sample.info.cgroup_unit else { continue };
        let is_user = p.sample.info.cgroup_path.as_deref().map(|c| c.contains("/user@")).unwrap_or(false);
        if is_user != user {
            continue;
        }
        let e = m.entry(u.clone()).or_insert(p.pid());
        if p.pid() < *e {
            *e = p.pid();
        }
    }
    m
}

/// Do `verb`, but ask first when it would keep the service from starting at the next boot.
pub fn request(unit: &str, verb: ServiceVerb, user: bool, out: &mut PageOut) {
    let action = Action::Service { unit: unit.into(), verb, user };
    if verb != ServiceVerb::Disable {
        out.actions.push(action);
        return;
    }
    let name = unit.trim_end_matches(".service");
    out.dialogs.push(Dialog::Confirm {
        title: format!("Do you want to disable {name} at boot?"),
        body: "It will no longer start by itself, and what depends on it may stop working after the next restart. If it is running now, it keeps running.".into(),
        yes: "Disable at boot".into(),
        action,
    });
}

fn menu(ui: &mut egui::Ui, s: &Service, user: bool, in_window: bool, out: &mut PageOut) {
    let mut act = |ui: &mut egui::Ui, label: &str, verb: ServiceVerb, enabled: bool| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            request(&s.unit, verb, user, out);
            ui.close();
        }
    };
    let running = s.status == ServiceStatus::Running;
    act(ui, "Start", ServiceVerb::Start, !running);
    act(ui, "Stop", ServiceVerb::Stop, running);
    act(ui, "Restart", ServiceVerb::Restart, true);
    ui.separator();
    act(ui, "Enable at boot", ServiceVerb::Enable, s.startup == "disabled");
    act(ui, "Disable at boot", ServiceVerb::Disable, s.startup == "enabled");
    ui.separator();
    if !in_window && ui.button("Open Services").clicked() {
        open_window(Some(&s.unit), user, out);
        ui.close();
    }
    if ui.button("Search online").clicked() {
        out.actions.push(Action::SearchOnline(format!("{} systemd service", s.name())));
        ui.close();
    }
    if let Some(pid) = s.pid {
        if ui.button("Go to details").clicked() {
            out.goto = Some((Page::Details, Some(pid)));
            ui.close();
        }
    }
}

pub fn show(ui: &mut egui::Ui, st: &mut State, snap: &Snapshot, q: &str, out: &mut PageOut) {
    let pids = unit_pids(snap, st.user);
    let (user, in_window) = (st.user, st.in_window);
    let force = st.force_reload || st.loaded_user != user;
    st.force_reload = false;
    if force {
        st.loaded_user = user;
        st.loader.value = None;
    }
    st.loader.ensure(ui.ctx(), Duration::from_secs(5), force, move || load_services(user, &pids));
    // PIDs change faster than the list reload; patch them from the live snapshot.
    let live = unit_pids(snap, st.user);
    let Some(list) = st.loader.value.as_ref() else {
        ui.centered_and_justified(|ui| ui.spinner());
        return;
    };
    let Some(list) = list else {
        ui.label(RichText::new("systemd is not available on this system, so services can't be listed.").color(super::muted(ui)));
        return;
    };
    let mut rows: Vec<Service> = list
        .iter()
        .filter(|s| q.is_empty() || s.unit.to_lowercase().contains(q) || s.description.to_lowercase().contains(q))
        .cloned()
        .map(|mut s| {
            s.pid = live.get(&s.unit).copied();
            s
        })
        .collect();
    let sort = st.sort;
    rows.sort_by(|a, b| {
        let o = match sort.col {
            "pid" => a.pid.cmp(&b.pid),
            "description" => a.description.to_lowercase().cmp(&b.description.to_lowercase()),
            "status" => a.status.cmp(&b.status),
            "startup" => a.startup.cmp(&b.startup),
            _ => a.unit.cmp(&b.unit),
        };
        sort.apply(o).then(a.unit.cmp(&b.unit))
    });
    let running = rows.iter().filter(|s| s.status == ServiceStatus::Running).count();
    ui.label(RichText::new(format!("{} services, {} running", rows.len(), running)).small().color(super::muted(ui)));
    let cur = rows.iter().position(|s| Some(&s.unit) == st.selected.as_ref());
    // Nor on one that the search hides. The Services window names the one it shows beside the list.
    if cur.is_none() && !in_window {
        st.selected = None;
    }
    let moved = super::arrow_target(ui.ctx(), cur, rows.len());
    if let Some(i) = moved {
        st.selected = Some(rows[i].unit.clone());
    }
    let cols = table::visible(COLUMNS, &st.cols);
    let mut tb = table::clickable(ui, "services", true);
    if let Some(i) = moved {
        tb = tb.scroll_to_row(i, None);
    }
    if st.scroll_to_selected {
        st.scroll_to_selected = false;
        if let Some(i) = rows.iter().position(|s| Some(&s.unit) == st.selected.as_ref()) {
            tb = tb.scroll_to_row(i, Some(egui::Align::Center));
        }
    }
    for (i, c) in cols.iter().enumerate() {
        tb = tb.column(if i == cols.len() - 1 { Column::remainder() } else { Column::initial(if in_window { c.width.min(190.0) } else { c.width }).at_least(40.0).clip(true) });
    }
    let mut ids = st.cols.clone();
    tb.header(26.0, |mut h| {
        for c in &cols {
            let _ = table::header_col(&mut h, c, &mut st.sort, None, COLUMNS, &mut ids);
        }
    })
    .body(|body| {
        body.rows(22.0, rows.len(), |mut row| {
            let s = &rows[row.index()];
            row.set_selected(st.selected.as_ref() == Some(&s.unit));
            for c in &cols {
                row.col(|ui| match c.id {
                    "name" => table::cell_text(ui, false, s.name()),
                    "pid" => table::cell_text(ui, true, s.pid.map(|p| p.to_string()).unwrap_or_default()),
                    "description" => table::cell_text(ui, false, &s.description),
                    "status" => {
                        let color = match s.status {
                            ServiceStatus::Running => theme::ACCENT,
                            ServiceStatus::Failed => theme::WARN,
                            _ => ui.visuals().text_color(),
                        };
                        table::cell_text(ui, false, RichText::new(s.status.label()).color(color));
                    }
                    "startup" => table::cell_text(ui, false, &s.startup),
                    _ => {}
                });
            }
            let r = row.response();
            if r.clicked() || r.secondary_clicked() {
                st.selected = Some(s.unit.clone());
            }
            r.context_menu(|ui| menu(ui, s, user, in_window, out));
        });
    });
    st.cols = ids;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Start, Stop and Restart act on the highlighted service, and on nothing when none is.
    #[test]
    fn a_service_out_of_sight_is_not_selected() {
        let service = |unit: &str| Service { unit: unit.into(), description: String::new(), status: ServiceStatus::Running, startup: "enabled".into(), pid: None };
        let mut st = State::default();
        st.loader.value = Some(Some(vec![service("cron.service"), service("ssh.service")]));
        st.loader.last = Some(std::time::Instant::now());
        let list = |st: &mut State, q: &str| table::click_on_text("ssh", egui::PointerButton::Primary, |ui| show(ui, st, &Snapshot::default(), q, &mut PageOut::default()));
        list(&mut st, "");
        assert_eq!(st.selected.as_deref(), Some("ssh.service"), "by a click on its name");
        st.selected = Some("cron.service".into());
        egui::Context::default().run_ui(Default::default(), |ui| show(ui, &mut st, &Snapshot::default(), "ssh", &mut PageOut::default())).drop_without_applying_deltas();
        assert_eq!(st.selected, None, "hidden by the search");

        st.selected = Some("cron.service".into());
        table::click_on_text("My services", egui::PointerButton::Primary, |ui| {
            ui.horizontal(|ui| toolbar(ui, &mut st, &mut PageOut::default()));
        });
        assert_eq!((st.user, st.selected), (true, None), "the other list");
    }
}
