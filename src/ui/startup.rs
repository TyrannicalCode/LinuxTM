//! Startup apps page.

use super::table::{self, col, ColumnDef, SortState};
use super::{theme, Loader, PageOut};
use crate::actions::Action;
use crate::startup::{load_startup, StartupItem};
use egui::RichText;
use egui_extras::{Column, TableBuilder};
use std::time::Duration;

const COLUMNS: &[ColumnDef] = &[
    col("name", "Name", 240.0, false),
    col("publisher", "Publisher", 150.0, false),
    col("status", "Status", 90.0, false),
    col("impact", "Startup impact", 110.0, false).desc(),
    col("running", "Running now", 90.0, false),
    col("disabled", "Disabled time", 140.0, false),
    col("cpustart", "CPU at startup", 110.0, true),
    col("diskstart", "Disk I/O at startup", 130.0, true),
    col("source", "Source", 130.0, false),
    col("command", "Command", 300.0, false),
];

pub struct State {
    pub force_reload: bool,
    selected: Option<usize>,
    sort: SortState,
    loader: Loader<(Vec<StartupItem>, Option<Duration>)>,
    cols: Vec<String>,
}

impl Default for State {
    fn default() -> Self {
        State {
            force_reload: false,
            selected: None,
            sort: SortState::new("name", false),
            loader: Loader::default(),
            // Like the classic task manager, extra measurements are off by default (right-click a header to add them).
            cols: ["name", "publisher", "status", "impact", "running", "disabled", "cpustart", "source"].map(String::from).to_vec(),
        }
    }
}

pub fn toolbar(ui: &mut egui::Ui, st: &mut State, out: &mut PageOut) {
    let item = st.selected.and_then(|i| st.loader.value.as_ref().and_then(|v| v.0.get(i)));
    let (en, dis) = match item {
        Some(it) => (!it.enabled, it.enabled),
        None => (false, false),
    };
    if ui.add_enabled(en, egui::Button::new("✔ Enable")).clicked() {
        if let Some(it) = item {
            out.actions.push(Action::Startup { source: it.source.clone(), enable: true });
        }
    }
    if ui.add_enabled(dis, egui::Button::new("⏸ Disable")).clicked() {
        if let Some(it) = item {
            out.actions.push(Action::Startup { source: it.source.clone(), enable: false });
        }
    }
    if ui.button("📂 Open autostart folder").clicked() {
        let d = crate::startup::user_autostart_dir();
        let _ = std::fs::create_dir_all(&d);
        out.actions.push(Action::OpenLocation(d));
    }
}

pub fn show(ui: &mut egui::Ui, st: &mut State, q: &str, out: &mut PageOut) {
    let force = std::mem::take(&mut st.force_reload);
    st.loader.ensure(ui.ctx(), Duration::from_secs(30), force, load_startup);
    let Some((items, bios)) = st.loader.value.as_ref() else {
        ui.centered_and_justified(|ui| ui.spinner());
        return;
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{} startup apps, {} enabled", items.len(), items.iter().filter(|i| i.enabled).count())).small().color(super::muted(ui)));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let t = bios.map(|d| format!("{:.1} seconds", d.as_secs_f32())).unwrap_or_else(|| "not reported".into());
            ui.label(RichText::new(format!("Last firmware (BIOS) time: {t}")).small());
        });
    });
    let mut idx: Vec<usize> = (0..items.len())
        .filter(|&i| {
            let it = &items[i];
            q.is_empty() || it.name.to_lowercase().contains(q) || it.command.to_lowercase().contains(q) || it.publisher.as_deref().unwrap_or("").to_lowercase().contains(q)
        })
        .collect();
    let sort = st.sort;
    idx.sort_by(|&a, &b| {
        let (a, b) = (&items[a], &items[b]);
        let o = match sort.col {
            "publisher" => a.publisher.cmp(&b.publisher),
            "status" => a.enabled.cmp(&b.enabled),
            "impact" => a.impact.cmp(&b.impact),
            "source" => a.source_label().cmp(b.source_label()),
            "running" => a.running.cmp(&b.running),
            "disabled" => a.disabled_at.cmp(&b.disabled_at),
            "cpustart" => a.measured.map(|m| m.cpu_ms).cmp(&b.measured.map(|m| m.cpu_ms)),
            "diskstart" => a.measured.map(|m| m.disk_bytes).cmp(&b.measured.map(|m| m.disk_bytes)),
            "command" => a.command.cmp(&b.command),
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        };
        sort.apply(o)
    });
    let cols = table::visible(COLUMNS, &st.cols);
    let mut tb = TableBuilder::new(ui).id_salt("startup-v2").striped(true).resizable(true).sense(egui::Sense::click()).cell_layout(egui::Layout::left_to_right(egui::Align::Center));
    for (i, c) in cols.iter().enumerate() {
        tb = tb.column(if i == cols.len() - 1 { Column::remainder() } else { Column::initial(c.width).at_least(40.0).clip(true) });
    }
    let mut ids = st.cols.clone();
    tb.header(26.0, |mut h| {
        for c in &cols {
            let _ = table::header_col(&mut h, c, &mut st.sort, None, COLUMNS, &mut ids);
        }
    })
    .body(|body| {
        body.rows(24.0, idx.len(), |mut row| {
            let i = idx[row.index()];
            let it = &items[i];
            row.set_selected(st.selected == Some(i));
            for c in &cols {
                row.col(|ui| match c.id {
                    "name" => {
                        theme::app_icon(ui, it.icon.as_deref(), &it.name, 16.0);
                        ui.add(egui::Label::new(&it.name).truncate());
                    }
                    "publisher" => table::cell_text(ui, false, it.publisher.clone().unwrap_or_default()),
                    "status" => table::cell_text(
                        ui,
                        false,
                        RichText::new(if it.enabled { "Enabled" } else { "Disabled" }).color(if it.enabled { theme::ACCENT } else { super::muted(ui) }),
                    ),
                    "impact" => {
                        table::cell_text(ui, false, it.impact.label());
                        if it.measured.is_none() && it.impact == crate::startup::Impact::NotMeasured {
                            ui.response().on_hover_text("Measured at your next sign-in by LinuxTM's startup recorder (installed by install.sh).");
                        }
                    }
                    "running" => table::cell_text(ui, false, if it.running { "Running" } else { "" }),
                    "disabled" => table::cell_text(ui, false, it.disabled_at.map(crate::util::fmt_unix_local).unwrap_or_default()),
                    "cpustart" => table::cell_text(ui, true, it.measured.map(|m| format!("{} ms", m.cpu_ms)).unwrap_or_else(|| "—".into())),
                    "diskstart" => table::cell_text(ui, true, it.measured.map(|m| crate::util::fmt_bytes(m.disk_bytes)).unwrap_or_else(|| "—".into())),
                    "source" => table::cell_text(ui, false, it.source_label()),
                    "command" => table::cell_text(ui, false, &it.command),
                    _ => {}
                });
            }
            let r = row.response();
            if r.clicked() || r.secondary_clicked() {
                st.selected = Some(i);
            }
            r.context_menu(|ui| {
                if ui.button(if it.enabled { "Disable" } else { "Enable" }).clicked() {
                    out.actions.push(Action::Startup { source: it.source.clone(), enable: !it.enabled });
                    ui.close();
                }
                if let Some(f) = &it.file {
                    if ui.button("Open file location").clicked() {
                        out.actions.push(Action::OpenLocation(f.clone()));
                        ui.close();
                    }
                }
                if ui.button("Search online").clicked() {
                    out.actions.push(Action::SearchOnline(format!("{} linux startup", it.name)));
                    ui.close();
                }
                if ui.button("Properties").clicked() {
                    let body = [
                        ("Name", it.name.clone()),
                        ("Description", it.comment.clone().unwrap_or_else(|| "—".into())),
                        ("Publisher", it.publisher.clone().unwrap_or_else(|| "—".into())),
                        ("Status", (if it.enabled { "Enabled" } else { "Disabled" }).into()),
                        ("Startup impact", it.impact.label().into()),
                        ("CPU at startup", it.measured.map(|m| format!("{} ms", m.cpu_ms)).unwrap_or_else(|| "—".into())),
                        ("Disk I/O at startup", it.measured.map(|m| crate::util::fmt_bytes(m.disk_bytes)).unwrap_or_else(|| "—".into())),
                        ("Running now", (if it.running { "Yes" } else { "No" }).into()),
                        ("Source", it.source_label().into()),
                        ("Command", it.command.clone()),
                        ("File", it.file.as_ref().map(|f| f.display().to_string()).unwrap_or_else(|| "—".into())),
                    ]
                    .iter()
                    .map(|(k, v)| format!("{k}\t{v}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                    out.dialogs.push(super::dialogs::Dialog::Text { title: format!("{} properties", it.name), body });
                    ui.close();
                }
            });
        });
    });
    st.cols = ids;
}
