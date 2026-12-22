//! The Services window ("Open Services"): the list of services with everything systemd knows about the
//! selected one. It runs as a program of its own, so it stays open without the main window.

use super::dialogs::{kv_grid, Dialog};
use super::{dialogs, error_dialog, services, show_toasts, theme, Loader, PageOut};
use crate::actions::{Action, ServiceVerb, Worker};
use crate::collect::Snapshot;
use crate::services::{load_info, ServiceInfo, ServiceStatus};
use crate::settings::Settings;
use crate::util;
use egui::RichText;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Tab {
    General,
    LogOn,
    Recovery,
    Dependencies,
    Log,
}

const TABS: [(Tab, &str); 5] = [(Tab::General, "General"), (Tab::LogOn, "Log on"), (Tab::Recovery, "Recovery"), (Tab::Dependencies, "Dependencies"), (Tab::Log, "Log")];

/// A service: its unit, and whether it is one of the user's own.
type Id = (String, bool);

pub struct ServicesWindow {
    list: services::State,
    info: Loader<(Id, Option<ServiceInfo>)>,
    /// The service asked for last.
    asked: Option<Id>,
    tab: Tab,
    search: String,
    worker: Worker,
    dialogs: Vec<Dialog>,
    toasts: Vec<(String, Instant, bool)>,
    settings: Settings,
}

/// Show the window until it is closed.
pub fn run(unit: Option<String>, user: bool, icon: egui::IconData) -> eframe::Result<()> {
    let settings = Settings::load();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Services").with_app_id("linuxtm").with_inner_size([1160.0, 680.0]).with_min_inner_size([720.0, 420.0]).with_icon(icon),
        // Its own size and place, apart from the main window's.
        persistence_path: Some(util::data_dir().join("services-window.ron")),
        ..Default::default()
    };
    let app = move |cc: &eframe::CreationContext<'_>| {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx, settings.theme);
        Ok(Box::new(ServicesWindow {
            list: services::State::for_window(unit, user),
            info: Loader::default(),
            asked: None,
            tab: Tab::General,
            search: String::new(),
            worker: Worker::spawn(cc.egui_ctx.clone()),
            dialogs: Vec::new(),
            toasts: Vec::new(),
            settings,
        }) as Box<dyn eframe::App>)
    };
    eframe::run_native("LinuxTM Services", options, Box::new(app))
}

fn rows(tab: Tab, i: &ServiceInfo) -> Vec<(String, String)> {
    let text = |k: &str| i.get(k).map(String::from);
    let bytes = |k: &str| i.number(k).map(util::fmt_bytes);
    let units = |k: &str| i.get(k).map(|v| v.split_whitespace().map(|u| u.trim_matches('"')).collect::<Vec<_>>().join("\n"));
    let v = match tab {
        Tab::General => vec![
            ("Description", text("Description")),
            ("Status", Some(status(i).label().to_string())),
            ("State", i.get("ActiveState").map(|a| format!("{a} ({})", i.get("SubState").unwrap_or("?")))),
            ("Running since", i.get("ActiveEnterTimestamp").filter(|_| status(i) == ServiceStatus::Running).map(String::from)),
            ("Last result", text("Result")),
            ("Startup type", text("UnitFileState")),
            ("Command", i.command().map(String::from)),
            ("Main PID", i.number("MainPID").filter(|p| *p > 0).map(|p| p.to_string())),
            ("Memory", bytes("MemoryCurrent")),
            ("Tasks", text("TasksCurrent")),
            ("CPU time", i.number("CPUUsageNSec").map(|ns| util::fmt_hms(Duration::from_nanos(ns)))),
            ("Unit file", text("FragmentPath")),
            ("Documentation", units("Documentation")),
        ],
        Tab::LogOn => {
            let dynamic = i.get("DynamicUser") == Some("yes");
            let default = if dynamic { "A temporary user made for this service" } else { "The user of the service manager (root for system services)" };
            vec![("User", text("User").or_else(|| Some(default.into()))), ("Group", text("Group"))]
        }
        Tab::Recovery => vec![
            ("Restart it", text("Restart")),
            ("Wait before a restart", text("RestartUSec")),
            ("Automatic restarts so far", text("NRestarts")),
            ("Start on failure", units("OnFailure")),
        ],
        Tab::Dependencies => vec![
            ("Needs", units("Requires")),
            ("Wants", units("Wants")),
            ("Needed by", units("RequiredBy")),
            ("Wanted by", units("WantedBy")),
            ("Started by", units("TriggeredBy")),
        ],
        Tab::Log => vec![],
    };
    v.into_iter().map(|(k, v)| (k.to_string(), v.unwrap_or_else(|| "—".into()))).collect()
}

fn status(i: &ServiceInfo) -> ServiceStatus {
    ServiceStatus::from_active(i.get("ActiveState").unwrap_or_default(), i.get("SubState").unwrap_or_default())
}

impl ServicesWindow {
    fn details(&mut self, ui: &mut egui::Ui, out: &mut PageOut) {
        let Some(id) = self.list.selected.clone().map(|u| (u, self.list.user)) else {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Select a service to see its details.").color(super::muted(ui))));
            return;
        };
        let force = self.asked.as_ref() != Some(&id);
        let (ask, before) = (id.clone(), self.info.last);
        self.info.ensure(ui.ctx(), Duration::from_secs(3), force, move || {
            let info = load_info(&ask.0, ask.1);
            (ask, info)
        });
        // A load that is still running is not interrupted; then this is asked again.
        if self.info.last != before {
            self.asked = Some(id.clone());
        }
        ui.add_space(8.0);
        ui.label(RichText::new(id.0.trim_end_matches(".service")).size(17.0).strong());
        ui.horizontal(|ui| {
            for (t, label) in TABS {
                ui.selectable_value(&mut self.tab, t, label);
            }
        });
        ui.separator();
        // Until the new service is read, the old one's details would be wrong.
        let Some((_, info)) = self.info.value.as_ref().filter(|v| v.0 == id) else {
            ui.spinner();
            return;
        };
        let Some(info) = info else {
            ui.label("systemd gave no details of this service.");
            return;
        };
        if self.tab == Tab::General {
            let state = info.get("UnitFileState").unwrap_or_default();
            let running = matches!(status(info), ServiceStatus::Running | ServiceStatus::Starting);
            let mut act = |ui: &mut egui::Ui, label: &str, verb: ServiceVerb, on: bool| {
                if ui.add_enabled(on, egui::Button::new(label)).clicked() {
                    out.actions.push(Action::Service { unit: id.0.clone(), verb, user: id.1 });
                }
            };
            ui.horizontal(|ui| {
                act(ui, "Start", ServiceVerb::Start, !running);
                act(ui, "Stop", ServiceVerb::Stop, running);
                act(ui, "Restart", ServiceVerb::Restart, running);
                ui.separator();
                act(ui, "Enable at boot", ServiceVerb::Enable, state == "disabled");
                act(ui, "Disable at boot", ServiceVerb::Disable, state == "enabled");
            });
            ui.add_space(4.0);
        }
        if self.tab == Tab::Log {
            if info.log.trim().is_empty() {
                ui.label("There is nothing in the log, or your account may not read it.");
                return;
            }
            egui::ScrollArea::vertical().id_salt(&id).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(info.log.trim_end()).monospace().size(11.5)).wrap());
            });
            return;
        }
        let rows = rows(self.tab, info);
        egui::ScrollArea::vertical().id_salt((&id, self.tab)).auto_shrink([false, false]).show(ui, |ui| kv_grid(ui, &rows));
    }
}

impl eframe::App for ServicesWindow {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut out = PageOut::default();
        for (action, res) in self.worker.poll() {
            match res {
                Ok(msg) if !msg.is_empty() => self.toasts.push((msg, Instant::now(), false)),
                Ok(_) => {}
                Err(e) => self.dialogs.push(error_dialog(e)),
            }
            if matches!(action, Action::Service { .. }) {
                self.list.force_reload = true;
                self.asked = None;
            }
        }
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("linuxtm-modal"), !self.dialogs.is_empty()));
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5)) {
            self.list.force_reload = true;
            self.asked = None;
        }
        let fill = ui.visuals().panel_fill;
        let frame = |x| egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(x, 6));
        egui::Panel::top("toolbar").frame(frame(12)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let user = self.list.user;
                services::toolbar(ui, &mut self.list, &mut out);
                if self.list.user != user {
                    self.list.selected = None;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("🔍  Type a service name to search").desired_width(260.0));
                });
            });
        });
        let width = ctx.content_rect().width();
        egui::Panel::right("details").resizable(true).default_size(width * 0.46).size_range(300.0..=width * 0.7).frame(frame(12)).show(ui, |ui| self.details(ui, &mut out));
        egui::CentralPanel::default().frame(frame(12)).show(ui, |ui| {
            let search = self.search.trim().to_lowercase();
            services::show(ui, &mut self.list, &Snapshot::default(), &search, &mut out);
        });
        show_toasts(&ctx, &mut self.toasts);
        dialogs::show(&ctx, &mut self.dialogs, &Snapshot::default(), &mut self.settings, &mut out);
        for a in out.actions {
            self.worker.send(a);
        }
        self.dialogs.extend(out.dialogs);
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_values_are_a_dash() {
        let i = ServiceInfo::default();
        for (tab, _) in TABS {
            for (k, v) in rows(tab, &i) {
                assert!(v == "—" || k == "Status" || k == "User", "{k}: {v}");
            }
        }
    }
}
