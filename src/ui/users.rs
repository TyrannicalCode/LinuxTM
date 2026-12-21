//! Users page: one row per signed-in user, expandable into their processes.

use super::table::{self, col, ColumnDef, SortState};
use super::{theme, Loader, PageOut};
use crate::actions::{Action, SessionVerb};
use crate::collect::Snapshot;
use crate::parse::systemd::Session;
use crate::settings::{Page, Settings};
use crate::users::{aggregate_users, load_sessions, manage_users_command};
use crate::util;
use egui::RichText;
use egui_extras::{Column, TableBuilder};
use std::collections::HashSet;
use std::time::Duration;

const COLUMNS: &[ColumnDef] = &[
    col("user", "User", 160.0, false),
    col("status", "Status", 80.0, false),
    col("id", "ID", 45.0, true).asc(),
    col("session", "Session", 70.0, false),
    col("client", "Client name", 90.0, false),
    col("cpu", "CPU", 65.0, true),
    col("memory", "Memory", 90.0, true),
    col("disk", "Disk", 80.0, true),
    col("network", "Network", 80.0, true),
    col("gpu", "GPU", 55.0, true),
    col("gpuengine", "GPU engine", 100.0, false),
];

pub struct State {
    pub force_reload: bool,
    expanded: HashSet<u32>,
    selected_uid: Option<u32>,
    loader: Loader<Vec<Session>>,
    sort: SortState,
}

impl Default for State {
    fn default() -> Self {
        State { force_reload: false, expanded: HashSet::new(), selected_uid: None, loader: Loader::default(), sort: SortState::new("user", false) }
    }
}

/// Sort key for a user row or a process row: (number, text).
fn user_key(id: &str, u: &crate::users::UserRow) -> (f64, String) {
    match id {
        "status" => (0.0, u.status.to_string()),
        "id" => (u.sessions.first().and_then(|s| s.id.parse().ok()).unwrap_or(f64::MAX), String::new()),
        "session" => (0.0, u.sessions.first().map(|s| s.tty.clone().or(s.seat.clone()).unwrap_or_default()).unwrap_or_default()),
        "cpu" => (u.cpu_pct as f64, String::new()),
        "memory" => (u.mem_bytes as f64, String::new()),
        "disk" => (u.disk_bps, String::new()),
        "diskpct" => (u.disk_pct as f64, String::new()),
        "network" => (u.net_bps.unwrap_or(-1.0), String::new()),
        "gpu" => (u.gpu_pct.map(|g| g as f64).unwrap_or(-1.0), String::new()),
        "client" => (0.0, u.sessions.iter().find_map(|s| s.remote_host.clone()).unwrap_or_default()),
        _ => (0.0, u.name.to_lowercase()),
    }
}

fn proc_key(id: &str, p: &crate::collect::process::ProcessInfo, snap: &Snapshot) -> (f64, String) {
    match id {
        "status" => (0.0, super::details::status_text(p.sample.state).to_string()),
        "id" => (p.pid() as f64, String::new()),
        "cpu" => (p.cpu_pct as f64, String::new()),
        "memory" => (p.private_bytes as f64, String::new()),
        "disk" => (p.disk_bps(), String::new()),
        "diskpct" => (p.disk_pct() as f64, String::new()),
        "network" => (p.net_bps().unwrap_or(-1.0), String::new()),
        "gpu" => (p.gpu_pct.map(|g| g as f64).unwrap_or(-1.0), String::new()),
        "gpuengine" => (0.0, super::gpu_engine_text(snap, std::iter::once(p)).unwrap_or_default()),
        _ => (0.0, snap.name_of(p.pid()).to_lowercase()),
    }
}

fn cmp_keys(a: (f64, String), b: (f64, String), sort: &SortState) -> std::cmp::Ordering {
    sort.apply(a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)))
}

/// Pick the session to act on for a user: the active one if any, else the first.
fn pick_session(sessions: &[Session]) -> Option<&Session> {
    sessions.iter().find(|s| s.state.as_deref() == Some("active")).or(sessions.first())
}

fn send_message_dialog(user: &str, uid: u32) -> super::dialogs::Dialog {
    super::dialogs::Dialog::SendMessage { user: user.to_string(), uid, title: String::from("Message from LinuxTM"), body: String::new() }
}

pub fn toolbar(ui: &mut egui::Ui, st: &mut State, settings: &mut Settings, out: &mut PageOut) {
    let all = st.loader.value.clone().unwrap_or_default();
    let mine: Vec<Session> = st.selected_uid.map(|u| all.iter().filter(|s| s.uid == u).cloned().collect()).unwrap_or_default();
    let sess = pick_session(&mine).cloned();
    let inactive = mine.iter().find(|s| s.state.as_deref() != Some("active") && s.seat.is_some()).cloned();
    if ui.add_enabled(inactive.is_some(), egui::Button::new("🔗 Connect")).on_hover_text("Switch to this user's session").clicked() {
        if let Some(s) = &inactive {
            out.actions.push(Action::Session { id: s.id.clone(), verb: SessionVerb::Activate });
        }
    }
    if ui.add_enabled(sess.is_some(), egui::Button::new("🔒 Disconnect")).on_hover_text("Lock this user's session").clicked() {
        if let Some(s) = &sess {
            out.actions.push(Action::Session { id: s.id.clone(), verb: SessionVerb::Lock });
        }
    }
    if ui.add_enabled(sess.is_some(), egui::Button::new("⏏ Sign out")).clicked() {
        if let Some(s) = &sess {
            out.dialogs.push(super::dialogs::Dialog::Confirm {
                title: format!("Sign out {}?", s.user),
                body: "All of this user's apps will close and unsaved data will be lost.".into(),
                yes: "Sign out user".into(),
                action: Action::Session { id: s.id.clone(), verb: SessionVerb::Terminate },
            });
        }
    }
    if ui.add_enabled(sess.is_some(), egui::Button::new("✉ Send message")).clicked() {
        if let Some(s) = &sess {
            out.dialogs.push(send_message_dialog(&s.user, s.uid));
        }
    }
    if let Some(cmd) = manage_users_command() {
        if ui.button("👤 Manage user accounts").clicked() {
            out.actions.push(Action::OpenProgram(cmd));
        }
    }
    ui.menu_button("View", |ui| {
        if ui.checkbox(&mut settings.show_full_name, "Show full account name").changed() {
            out.settings_changed = true;
        }
    });
}

pub fn show(ui: &mut egui::Ui, st: &mut State, snap: &Snapshot, settings: &Settings, q: &str, selected: &mut Option<i32>, out: &mut PageOut) {
    let force = std::mem::take(&mut st.force_reload);
    st.loader.ensure(ui.ctx(), Duration::from_secs(10), force, load_sessions);
    let sessions = st.loader.value.clone().unwrap_or_default();
    let mut users: Vec<_> = aggregate_users(snap, &sessions).into_iter().filter(|u| q.is_empty() || u.name.to_lowercase().contains(q)).collect();
    let usage = super::Usage::new(snap, settings);
    let mut sort = st.sort;
    if sort.col == "disk" && usage.disk_pct {
        sort.col = "diskpct";
    }
    users.sort_by(|a, b| cmp_keys(user_key(sort.col, a), user_key(sort.col, b), &sort).then_with(|| a.uid.cmp(&b.uid)));
    // Flatten rows: (Some(user idx), None) = user row; (Some, Some(pid)) = process row
    let mut rows: Vec<(usize, Option<i32>)> = Vec::new();
    for (i, u) in users.iter().enumerate() {
        rows.push((i, None));
        if st.expanded.contains(&u.uid) {
            let mut pids = u.pids.clone();
            pids.retain(|p| snap.proc(*p).is_some());
            pids.sort_by(|a, b| match (snap.proc(*a), snap.proc(*b)) {
                (Some(x), Some(y)) => cmp_keys(proc_key(sort.col, x, snap), proc_key(sort.col, y, snap), &sort).then_with(|| a.cmp(b)),
                _ => std::cmp::Ordering::Equal,
            });
            rows.extend(pids.into_iter().map(|p| (i, Some(p))));
        }
    }
    let mem_total = snap.mem.info.total.max(1) as f32;
    let mut tb = TableBuilder::new(ui)
        .id_salt("users-v4")
        .striped(false)
        .resizable(true)
        .sense(egui::Sense::click())
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
    for (i, c) in COLUMNS.iter().enumerate() {
        tb = tb.column(if i == COLUMNS.len() - 1 { Column::remainder() } else { Column::initial(c.width).clip(i == 0) });
    }
    let net_total: Option<f64> = snap.processes.iter().filter_map(|p| p.net_bps()).reduce(|a, b| a + b);
    let total = |id: &str| -> Option<String> {
        match id {
            "cpu" => Some(format!("{:.0}%", snap.cpu.total.last())),
            "memory" => Some(format!("{:.0}%", snap.mem.used.last())),
            "disk" => Some(format!("{:.0}%", snap.disks.iter().map(|d| d.active.last()).fold(0.0, f32::max))),
            "network" => net_total.map(util::fmt_mbps),
            "gpu" => (!snap.gpus.is_empty()).then(|| format!("{:.0}%", snap.gpus.iter().map(|g| g.util.last()).fold(0.0, f32::max))),
            _ => None,
        }
    };
    let mut ids: Vec<String> = COLUMNS.iter().map(|c| c.id.to_string()).collect();
    tb.header(40.0, |mut h| {
        for c in COLUMNS {
            let _ = table::header_col(&mut h, c, &mut st.sort, total(c.id), COLUMNS, &mut ids);
        }
    })
    .body(|body| {
        body.rows(26.0, rows.len(), |mut row| {
            let (ui_idx, pid) = rows[row.index()];
            let u = &users[ui_idx];
            match pid {
                None => {
                    row.set_selected(st.selected_uid == Some(u.uid));
                    let sess = pick_session(&u.sessions);
                    row.col(|ui| {
                        let arrow = if st.expanded.contains(&u.uid) { "⏷" } else { "⏵" };
                        if ui.add(egui::Button::new(arrow).frame(false).small()).clicked() && !st.expanded.remove(&u.uid) {
                            st.expanded.insert(u.uid);
                        }
                        match ["avatar-default", "user-info", "system-users"].iter().find_map(|n| crate::icons::resolve(n)) {
                            Some(p) => theme::app_icon(ui, Some(&p), &u.name, 18.0),
                            None => {
                                ui.label(RichText::new("👤").color(theme::accent(ui.visuals().dark_mode)));
                            }
                        }
                        let shown = if settings.show_full_name { u.full_name.as_deref().unwrap_or(&u.name) } else { &u.name };
                        ui.label(RichText::new(format!("{shown} ({})", u.pids.len())).strong()).on_hover_text(u.full_name.clone().map(|f| format!("{f} ({})", u.name)).unwrap_or_else(|| u.name.clone()));
                    });
                    row.col(|ui| {
                        ui.label(u.status);
                    });
                    row.col(|ui| {
                        ui.label(sess.map(|s| s.id.clone()).unwrap_or_default());
                    });
                    row.col(|ui| {
                        ui.label(sess.map(|s| s.tty.clone().or(s.seat.clone()).unwrap_or_default()).unwrap_or_else(|| "—".into()));
                    });
                    row.col(|ui| {
                        ui.label(u.sessions.iter().find_map(|s| s.remote_host.clone()).unwrap_or_default());
                    });
                    row.col(|ui| {
                        super::table::heat_bg(ui, u.cpu_pct / 50.0);
                        super::table::cell_text(ui, true, format!("{:.1}%", u.cpu_pct));
                    });
                    row.col(|ui| {
                        super::table::heat_bg(ui, u.mem_bytes as f32 / mem_total * 2.0);
                        super::table::cell_text(ui, true, usage.mem(u.mem_bytes));
                    });
                    row.col(|ui| super::table::cell_text(ui, true, usage.disk(u.disk_bps, u.disk_pct)));
                    row.col(|ui| net_cell(ui, u.net_bps, snap, &usage));
                    row.col(|ui| super::table::cell_text(ui, true, u.gpu_pct.map(|g| format!("{g:.0}%")).unwrap_or_else(|| "—".into())));
                    row.col(|ui| {
                        ui.label(super::gpu_engine_text(snap, u.pids.iter().filter_map(|p| snap.proc(*p))).unwrap_or_default());
                    });
                    let r = row.response();
                    if r.clicked() || r.secondary_clicked() {
                        st.selected_uid = Some(u.uid);
                    }
                    if r.double_clicked() && !st.expanded.remove(&u.uid) {
                        st.expanded.insert(u.uid);
                    }
                    r.context_menu(|ui| {
                        if let Some(s) = u.sessions.iter().find(|s| s.state.as_deref() != Some("active") && s.seat.is_some()) {
                            if ui.button("Connect").clicked() {
                                out.actions.push(Action::Session { id: s.id.clone(), verb: SessionVerb::Activate });
                                ui.close();
                            }
                        }
                        if let Some(s) = sess {
                            if ui.button("Send message…").clicked() {
                                out.dialogs.push(send_message_dialog(&s.user, s.uid));
                                ui.close();
                            }
                            if ui.button("Disconnect (lock)").clicked() {
                                out.actions.push(Action::Session { id: s.id.clone(), verb: SessionVerb::Lock });
                                ui.close();
                            }
                            if ui.button("Sign out").clicked() {
                                out.dialogs.push(super::dialogs::Dialog::Confirm {
                                    title: format!("Sign out {}?", s.user),
                                    body: "All of this user's apps will close and unsaved data will be lost.".into(),
                                    yes: "Sign out user".into(),
                                    action: Action::Session { id: s.id.clone(), verb: SessionVerb::Terminate },
                                });
                                ui.close();
                            }
                        }
                        if let Some(cmd) = manage_users_command() {
                            if ui.button("Manage user accounts").clicked() {
                                out.actions.push(Action::OpenProgram(cmd));
                                ui.close();
                            }
                        }
                    });
                }
                Some(pid) => {
                    let Some(p) = snap.proc(pid) else {
                        for _ in 0..COLUMNS.len() {
                            row.col(|_| {});
                        }
                        return;
                    };
                    row.set_selected(*selected == Some(pid));
                    row.col(|ui| {
                        ui.add_space(40.0);
                        theme::app_icon(ui, snap.icons.get(&pid).map(|x| x.as_path()), &p.sample.info.name, 16.0);
                        ui.add(egui::Label::new(snap.name_of(pid)).truncate());
                    });
                    row.col(|ui| {
                        ui.label(super::details::status_text(p.sample.state));
                    });
                    row.col(|ui| {
                        ui.label(pid.to_string());
                    });
                    row.col(|_| {});
                    row.col(|_| {});
                    row.col(|ui| {
                        super::table::heat_bg(ui, p.cpu_pct / 50.0);
                        super::table::cell_text(ui, true, format!("{:.1}%", p.cpu_pct));
                    });
                    row.col(|ui| super::table::cell_text(ui, true, usage.mem(p.private_bytes)));
                    row.col(|ui| super::table::cell_text(ui, true, usage.disk(p.disk_bps(), p.disk_pct())));
                    row.col(|ui| net_cell(ui, p.net_bps(), snap, &usage));
                    row.col(|ui| super::table::cell_text(ui, true, p.gpu_pct.map(|g| format!("{g:.0}%")).unwrap_or_else(|| "—".into())));
                    row.col(|ui| {
                        ui.label(super::gpu_engine_text(snap, std::iter::once(p)).unwrap_or_default());
                    });
                    let r = row.response();
                    if r.clicked() || r.secondary_clicked() {
                        *selected = Some(pid);
                    }
                    r.context_menu(|ui| {
                        super::details::process_menu(ui, p, snap, settings, out);
                        if ui.button("Go to details").clicked() {
                            out.goto = Some((Page::Details, Some(pid)));
                            ui.close();
                        }
                    });
                }
            }
        });
    });
}

fn net_cell(ui: &mut egui::Ui, v: Option<f64>, snap: &Snapshot, usage: &super::Usage) {
    match v {
        Some(n) => super::table::cell_text(ui, true, usage.net(n)),
        None => {
            super::table::cell_text(ui, true, RichText::new("—").color(super::muted(ui)));
            ui.response().on_hover_text(super::net_unavailable_text(snap));
        }
    }
}
