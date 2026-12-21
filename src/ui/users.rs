//! Users page: one row per signed-in user, expandable into their processes.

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

#[derive(Default)]
pub struct State {
    pub force_reload: bool,
    expanded: HashSet<u32>,
    selected_uid: Option<u32>,
    loader: Loader<Vec<Session>>,
}

pub fn toolbar(ui: &mut egui::Ui, st: &mut State, out: &mut PageOut) {
    let sess = st.selected_uid.and_then(|u| st.loader.value.as_ref().and_then(|v| v.iter().find(|s| s.uid == u).cloned()));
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
    if let Some(cmd) = manage_users_command() {
        if ui.button("👤 Manage user accounts").clicked() {
            out.actions.push(Action::OpenProgram(cmd));
        }
    }
}

pub fn show(ui: &mut egui::Ui, st: &mut State, snap: &Snapshot, settings: &Settings, q: &str, selected: &mut Option<i32>, out: &mut PageOut) {
    let force = std::mem::take(&mut st.force_reload);
    st.loader.ensure(ui.ctx(), Duration::from_secs(10), force, load_sessions);
    let sessions = st.loader.value.clone().unwrap_or_default();
    let users: Vec<_> = aggregate_users(snap, &sessions).into_iter().filter(|u| q.is_empty() || u.name.to_lowercase().contains(q)).collect();
    // Flatten rows: (Some(user idx), None) = user row; (Some, Some(pid)) = process row
    let mut rows: Vec<(usize, Option<i32>)> = Vec::new();
    for (i, u) in users.iter().enumerate() {
        rows.push((i, None));
        if st.expanded.contains(&u.uid) {
            let mut pids = u.pids.clone();
            pids.sort_by(|a, b| {
                let c = |p: &i32| snap.proc(*p).map(|x| x.cpu_pct).unwrap_or(0.0);
                c(b).partial_cmp(&c(a)).unwrap_or(std::cmp::Ordering::Equal)
            });
            rows.extend(pids.into_iter().map(|p| (i, Some(p))));
        }
    }
    let mem_total = snap.mem.info.total.max(1) as f32;
    let tb = TableBuilder::new(ui)
        .id_salt("users")
        .striped(false)
        .resizable(true)
        .sense(egui::Sense::click())
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::initial(260.0).clip(true))
        .column(Column::initial(100.0))
        .column(Column::initial(70.0))
        .column(Column::initial(110.0))
        .column(Column::initial(70.0))
        .column(Column::initial(100.0))
        .column(Column::initial(90.0))
        .column(Column::remainder());
    let headers = [
        ("User", None),
        ("Status", None),
        ("ID", None),
        ("Session", None),
        ("CPU", Some(format!("{:.0}%", snap.cpu.total.last()))),
        ("Memory", Some(format!("{:.0}%", snap.mem.used.last()))),
        ("Disk", Some(format!("{:.0}%", snap.disks.iter().map(|d| d.active.last()).fold(0.0, f32::max)))),
        ("GPU", if snap.gpus.is_empty() { None } else { Some(format!("{:.0}%", snap.gpus.iter().map(|g| g.util.last()).fold(0.0, f32::max))) }),
    ];
    tb.header(40.0, |mut h| {
        for (t, total) in &headers {
            h.col(|ui| {
                ui.vertical(|ui| {
                    if let Some(x) = total {
                        ui.label(RichText::new(x).strong().size(15.0));
                    }
                    ui.label(RichText::new(*t).small());
                });
            });
        }
    })
    .body(|body| {
        body.rows(26.0, rows.len(), |mut row| {
            let (ui_idx, pid) = rows[row.index()];
            let u = &users[ui_idx];
            match pid {
                None => {
                    row.set_selected(st.selected_uid == Some(u.uid));
                    let sess = u.sessions.first();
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
                        ui.label(RichText::new(format!("{} ({})", u.name, u.pids.len())).strong());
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
                        super::table::heat_bg(ui, u.cpu_pct / 50.0);
                        super::table::cell_text(ui, true, format!("{:.1}%", u.cpu_pct));
                    });
                    row.col(|ui| {
                        super::table::heat_bg(ui, u.mem_bytes as f32 / mem_total * 2.0);
                        let t = if settings.values_as_percent { format!("{:.1}%", u.mem_bytes as f32 / mem_total * 100.0) } else { util::fmt_bytes(u.mem_bytes) };
                        super::table::cell_text(ui, true, t);
                    });
                    row.col(|ui| super::table::cell_text(ui, true, util::fmt_rate(u.disk_bps)));
                    row.col(|ui| super::table::cell_text(ui, true, u.gpu_pct.map(|g| format!("{g:.0}%")).unwrap_or_else(|| "—".into())));
                    let r = row.response();
                    if r.clicked() || r.secondary_clicked() {
                        st.selected_uid = Some(u.uid);
                    }
                    if r.double_clicked() && !st.expanded.remove(&u.uid) {
                        st.expanded.insert(u.uid);
                    }
                    r.context_menu(|ui| {
                        if let Some(s) = sess {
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
                        for _ in 0..8 {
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
                    row.col(|ui| {
                        super::table::heat_bg(ui, p.cpu_pct / 50.0);
                        super::table::cell_text(ui, true, format!("{:.1}%", p.cpu_pct));
                    });
                    row.col(|ui| super::table::cell_text(ui, true, util::fmt_bytes(p.private_bytes)));
                    row.col(|ui| super::table::cell_text(ui, true, util::fmt_rate(p.disk_bps())));
                    row.col(|ui| super::table::cell_text(ui, true, p.gpu_pct.map(|g| format!("{g:.0}%")).unwrap_or_else(|| "—".into())));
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
