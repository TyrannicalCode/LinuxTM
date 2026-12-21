//! App history page.

use super::table::{self, col, ColumnDef, SortState};
use super::{theme, PageOut};
use crate::app_history::AppHistory;
use crate::util;
use egui::RichText;
use egui_extras::{Column, TableBuilder};
use std::time::Duration;

const COLUMNS: &[ColumnDef] = &[
    col("name", "Name", 260.0, false),
    col("cpu", "CPU time", 110.0, true),
    col("disk", "Disk I/O", 110.0, true),
    col("network", "Network", 90.0, true),
    col("metered", "Metered network", 120.0, true),
    col("nonmetered", "Non-metered network", 140.0, true),
    col("downloads", "Downloads", 90.0, true),
    col("uploads", "Uploads", 90.0, true),
    col("notifications", "Notifications", 100.0, true),
    col("launches", "Launches", 90.0, true),
    col("last", "Last used", 140.0, false),
];

pub struct State {
    sort: SortState,
    cols: Vec<String>,
}

impl Default for State {
    fn default() -> Self {
        State {
            sort: SortState::new("cpu", true),
            // Downloads, Uploads, Non-metered network and Disk I/O are available from the header's right-click menu.
            cols: ["name", "cpu", "network", "metered", "notifications", "launches", "last"].map(String::from).to_vec(),
        }
    }
}

pub fn toolbar(ui: &mut egui::Ui, h: &mut AppHistory, out: &mut PageOut) {
    if ui.button("🗑 Delete usage history").clicked() {
        h.reset();
        let _ = h.save(&crate::app_history::default_path());
        out.toast = Some("Usage history deleted".into());
    }
}

pub fn show(ui: &mut egui::Ui, st: &mut State, h: &AppHistory, snap: &crate::collect::Snapshot, settings: &crate::settings::Settings, q: &str) {
    ui.label(
        RichText::new(format!(
            "Resource usage since {} for the current user account.{}",
            util::fmt_unix_local(h.since),
            if settings.history_in_background { "" } else { " Recording stops while LinuxTM is closed (Settings)." }
        ))
        .small()
        .color(super::muted(ui)),
    );
    let mut rows: Vec<(&String, &crate::app_history::AppUsage)> = h.apps.iter().filter(|(n, u)| (u.is_app || settings.history_all_processes) && (q.is_empty() || n.to_lowercase().contains(q))).collect();
    let sort = st.sort;
    rows.sort_by(|a, b| {
        let o = match sort.col {
            "cpu" => a.1.cpu_time_ms.cmp(&b.1.cpu_time_ms),
            "disk" => a.1.disk_bytes.cmp(&b.1.disk_bytes),
            "network" => a.1.net_bytes.cmp(&b.1.net_bytes),
            "metered" => a.1.metered_bytes.cmp(&b.1.metered_bytes),
            "nonmetered" => a.1.non_metered_bytes.cmp(&b.1.non_metered_bytes),
            "downloads" => a.1.net_rx.cmp(&b.1.net_rx),
            "uploads" => a.1.net_tx.cmp(&b.1.net_tx),
            "notifications" => a.1.notifications.cmp(&b.1.notifications),
            "launches" => a.1.launches.cmp(&b.1.launches),
            "last" => a.1.last_seen.cmp(&b.1.last_seen),
            _ => a.0.to_lowercase().cmp(&b.0.to_lowercase()),
        };
        sort.apply(o)
    });
    if rows.is_empty() {
        ui.add_space(30.0);
        ui.vertical_centered(|ui| ui.label(RichText::new("No app usage recorded yet. Usage appears here as you use apps.").color(super::muted(ui))));
        return;
    }
    let net_ok = snap.net_helper == crate::collect::NetHelper::Running;
    let max_cpu = rows.iter().map(|r| r.1.cpu_time_ms).max().unwrap_or(1).max(1) as f32;
    let cols = table::visible(COLUMNS, &st.cols);
    let mut tb = TableBuilder::new(ui).id_salt("apphist-v2").striped(false).resizable(true).cell_layout(egui::Layout::left_to_right(egui::Align::Center));
    for (i, c) in cols.iter().enumerate() {
        tb = tb.column(if i == cols.len() - 1 { Column::remainder() } else { Column::initial(c.width).clip(true) });
    }
    let mut ids = st.cols.clone();
    tb.header(26.0, |mut hr| {
        for c in &cols {
            let _ = table::header_col(&mut hr, c, &mut st.sort, None, COLUMNS, &mut ids);
        }
    })
    .body(|body| {
        body.rows(24.0, rows.len(), |mut row| {
            let (name, u) = rows[row.index()];
            for c in &cols {
                row.col(|ui| match c.id {
                    "name" => {
                        theme::app_icon(ui, crate::icons::resolve(&name.to_lowercase()).as_deref(), name, 16.0);
                        ui.add(egui::Label::new(name.as_str()).truncate());
                    }
                    "cpu" => {
                        table::heat_bg(ui, u.cpu_time_ms as f32 / max_cpu);
                        table::cell_text(ui, true, util::fmt_hms(Duration::from_millis(u.cpu_time_ms)));
                    }
                    "disk" => table::cell_text(ui, true, util::fmt_bytes(u.disk_bytes)),
                    "network" if u.net_bytes > 0 || snap.net_helper == crate::collect::NetHelper::Running => table::cell_text(ui, true, util::fmt_bytes(u.net_bytes)),
                    "network" => {
                        table::cell_text(ui, true, RichText::new("—").color(super::muted(ui)));
                        ui.response().on_hover_text(super::net_unavailable_text(snap));
                    }
                    "metered" | "nonmetered" | "downloads" | "uploads" if !net_ok && u.net_bytes == 0 => {
                        table::cell_text(ui, true, RichText::new("—").color(super::muted(ui)));
                        ui.response().on_hover_text(super::net_unavailable_text(snap));
                    }
                    "metered" => table::cell_text(ui, true, util::fmt_bytes(u.metered_bytes)),
                    "nonmetered" => table::cell_text(ui, true, util::fmt_bytes(u.non_metered_bytes)),
                    "downloads" => table::cell_text(ui, true, util::fmt_bytes(u.net_rx)),
                    "uploads" => table::cell_text(ui, true, util::fmt_bytes(u.net_tx)),
                    "notifications" => table::cell_text(ui, true, u.notifications.to_string()),
                    "launches" => table::cell_text(ui, true, u.launches.to_string()),
                    "last" => table::cell_text(ui, false, util::fmt_unix_local(u.last_seen)),
                    _ => {}
                });
            }
        });
    });
    st.cols = ids;
}
