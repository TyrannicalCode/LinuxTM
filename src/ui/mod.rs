//! The LinuxTM window: navigation rail, header bar, pages, dialogs and toasts.

pub mod app_history;
pub mod details;
pub mod dialogs;
pub mod graph;
pub mod performance;
pub mod processes;
pub mod services;
pub mod settings_page;
pub mod startup;
pub mod table;
pub mod theme;
pub mod users;

use crate::actions::{elevate, Action, ActionError, Worker};
use crate::app_history::AppHistory;
use crate::collect::{CollectorHandle, Snapshot};
use crate::settings::{Page, Settings, UpdateSpeed};
use dialogs::Dialog;
use egui::{Color32, RichText};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Result of a background load (services, startup items, sessions).
pub struct Loader<T> {
    slot: Arc<Mutex<Option<T>>>,
    pub value: Option<T>,
    pub loading: bool,
    pub last: Option<Instant>,
}

impl<T: Send + 'static> Default for Loader<T> {
    fn default() -> Self {
        Loader { slot: Arc::new(Mutex::new(None)), value: None, loading: false, last: None }
    }
}

impl<T: Send + 'static> Loader<T> {
    /// Start a load if none is running and the last one is older than `max_age` (or `force`).
    pub fn ensure(&mut self, ctx: &egui::Context, max_age: Duration, force: bool, f: impl FnOnce() -> T + Send + 'static) {
        if let Some(v) = self.slot.lock().ok().and_then(|mut g| g.take()) {
            self.value = Some(v);
            self.loading = false;
        }
        let stale = self.last.map(|t| t.elapsed() > max_age).unwrap_or(true);
        if !self.loading && (stale || force) {
            self.loading = true;
            self.last = Some(Instant::now());
            let slot = self.slot.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let v = f();
                if let Ok(mut g) = slot.lock() {
                    *g = Some(v);
                }
                ctx.request_repaint();
            });
        }
    }
}

/// What a page can ask the window to do.
#[derive(Default)]
pub struct PageOut {
    pub actions: Vec<Action>,
    pub dialogs: Vec<Dialog>,
    pub goto: Option<(Page, Option<i32>)>,
    pub settings_changed: bool,
    pub toast: Option<String>,
    pub select_service: Option<(String, bool)>,
}

impl PageOut {
    /// End a process, asking first when the user wants confirmation.
    pub fn end_task(&mut self, settings: &Settings, name: &str, action: Action) {
        if settings.confirm_end_task {
            let tree = matches!(action, Action::EndTree { .. });
            self.dialogs.push(Dialog::Confirm {
                title: if tree { format!("End process tree of “{name}”?") } else { format!("End “{name}”?") },
                body: if tree {
                    "This ends the process and every process it started. Unsaved data will be lost.".into()
                } else {
                    "If an open program is associated with this process, it will close and you will lose any unsaved data.".into()
                },
                yes: if tree { "End process tree".into() } else { "End process".into() },
                action,
            });
        } else {
            self.actions.push(action);
        }
    }
}

pub struct LinuxTmApp {
    settings: Settings,
    collector: CollectorHandle,
    worker: Worker,
    page: Page,
    search: String,
    selected: Option<i32>,
    dialogs: Vec<Dialog>,
    toasts: Vec<(String, Instant, bool)>,
    nav_collapsed: bool,
    history: AppHistory,
    history_saved: Instant,
    raise_rx: Option<Receiver<()>>,
    applied_on_top: Option<bool>,
    pub processes: processes::State,
    pub perf: performance::State,
    pub details: details::State,
    pub services: services::State,
    pub startup: startup::State,
    pub users: users::State,
    pub app_hist: app_history::State,
}

impl LinuxTmApp {
    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings, start: Option<Page>, raise_rx: Option<Receiver<()>>) -> Self {
        theme::apply(&cc.egui_ctx, settings.theme);
        let collector = CollectorHandle::spawn(cc.egui_ctx.clone(), settings.update_speed);
        let worker = Worker::spawn(cc.egui_ctx.clone());
        LinuxTmApp {
            page: start.unwrap_or(settings.start_page),
            collector,
            worker,
            search: String::new(),
            selected: None,
            dialogs: Vec::new(),
            toasts: Vec::new(),
            nav_collapsed: false,
            history: AppHistory::load(&crate::app_history::default_path()),
            history_saved: Instant::now(),
            raise_rx,
            applied_on_top: None,
            processes: Default::default(),
            perf: Default::default(),
            details: Default::default(),
            services: Default::default(),
            startup: Default::default(),
            users: Default::default(),
            app_hist: Default::default(),
            settings,
        }
    }

    fn save_settings(&self) {
        let _ = self.settings.save();
    }

    fn handle_results(&mut self) {
        for (action, res) in self.worker.poll() {
            match res {
                Ok(msg) => {
                    if !msg.is_empty() {
                        self.toasts.push((msg, Instant::now(), false));
                    }
                    if matches!(action, Action::Service { .. }) {
                        self.services.force_reload = true;
                    }
                    if matches!(action, Action::Startup { .. }) {
                        self.startup.force_reload = true;
                    }
                    self.collector.refresh_now();
                }
                Err(ActionError::PermissionDenied { action }) => {
                    let retry = elevate(&action);
                    self.dialogs.push(Dialog::Error {
                        title: "Access denied".into(),
                        body: format!(
                            "{} needs administrator rights.{}",
                            action.describe(),
                            if retry.is_some() { " You can retry as administrator; your system will ask for your password." } else { "" }
                        ),
                        retry,
                    });
                }
                Err(e) => {
                    self.dialogs.push(Dialog::Error { title: "Unable to complete the operation".into(), body: e.to_string(), retry: None });
                }
            }
        }
    }

    fn apply_out(&mut self, ctx: &egui::Context, out: PageOut) {
        for a in out.actions {
            if let Action::Raise { .. } = a {
                if self.settings.minimize_on_use {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
            }
            self.worker.send(a);
        }
        self.dialogs.extend(out.dialogs);
        if let Some((p, pid)) = out.goto {
            self.page = p;
            if pid.is_some() {
                self.selected = pid;
                self.details.scroll_to_selected = true;
            }
        }
        if let Some((unit, user)) = out.select_service {
            self.page = Page::Services;
            if self.services.user != user {
                self.services.user = user;
                self.services.force_reload = true;
            }
            self.services.selected = Some(unit);
            self.services.scroll_to_selected = true;
            self.search.clear();
        }
        if out.settings_changed {
            self.collector.set_speed(self.settings.update_speed);
            theme::apply(ctx, self.settings.theme);
            self.save_settings();
        }
        if let Some(t) = out.toast {
            self.toasts.push((t, Instant::now(), false));
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, snap: &Snapshot, out: &mut PageOut) {
        let typing = ctx.memory(|m| m.focused().is_some());
        let (ctrl_f, ctrl_n, del, f5, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::F),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::N),
                !typing && i.key_pressed(egui::Key::Delete),
                i.consume_key(egui::Modifiers::NONE, egui::Key::F5),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if ctrl_f {
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique("linuxtm-search")));
        }
        if ctrl_n {
            out.dialogs.push(Dialog::RunTask { cmd: String::new(), admin: false });
        }
        if f5 {
            self.collector.refresh_now();
            self.services.force_reload = true;
            self.startup.force_reload = true;
            self.users.force_reload = true;
        }
        if esc && self.dialogs.is_empty() && !self.search.is_empty() {
            self.search.clear();
        }
        if del && self.dialogs.is_empty() {
            self.end_selected(snap, out);
        }
    }

    fn end_selected(&mut self, snap: &Snapshot, out: &mut PageOut) {
        let Some(pid) = self.selected else { return };
        let Some(p) = snap.proc(pid) else { return };
        let tree = self.page == Page::Processes && self.processes.selected_is_group;
        let a = if tree {
            Action::EndTree { pid, starttime: p.sample.starttime }
        } else {
            Action::EndTask { pid, starttime: p.sample.starttime }
        };
        out.end_task(&self.settings, &snap.name_of(pid), a);
    }

    fn nav(&mut self, ui: &mut egui::Ui) {
        let dark = ui.visuals().dark_mode;
        let width = if self.nav_collapsed { 52.0 } else { 196.0 };
        egui::Panel::left("nav")
            .resizable(false)
            .exact_size(width)
            .frame(egui::Frame::new().fill(theme::nav_fill(dark)).inner_margin(egui::Margin::symmetric(6, 10)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new("☰").size(18.0)).frame(false)).on_hover_text("Collapse navigation").clicked() {
                        self.nav_collapsed = !self.nav_collapsed;
                    }
                    if !self.nav_collapsed {
                        ui.label(RichText::new("LinuxTM").strong().size(17.0).color(theme::ACCENT));
                    }
                });
                ui.add_space(12.0);
                for p in Page::ALL {
                    if p == Page::Settings {
                        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                            self.nav_item(ui, p);
                        });
                    } else {
                        self.nav_item(ui, p);
                    }
                }
            });
    }

    fn nav_item(&mut self, ui: &mut egui::Ui, p: Page) {
        let icon = match p {
            Page::Processes => "📋",
            Page::Performance => "📈",
            Page::AppHistory => "🕘",
            Page::Startup => "🚀",
            Page::Users => "👥",
            Page::Details => "☰",
            Page::Services => "🔧",
            Page::Settings => "⚙",
        };
        let sel = self.page == p;
        let text = if self.nav_collapsed { RichText::new(icon).size(17.0) } else { RichText::new(format!("{icon}   {}", p.title())).size(14.0) };
        let w = ui.available_width();
        let btn = egui::Button::selectable(sel, text).min_size(egui::vec2(w, 34.0));
        let r = ui.add(btn);
        if sel {
            let rr = r.rect;
            ui.painter().rect_filled(egui::Rect::from_min_size(rr.left_top() + egui::vec2(0.0, 8.0), egui::vec2(3.0, rr.height() - 16.0)), 2, theme::ACCENT);
        }
        let r = if self.nav_collapsed { r.on_hover_text(p.title()) } else { r };
        if r.clicked() {
            self.page = p;
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, snap: &Snapshot, out: &mut PageOut) {
        egui::Panel::top("header").frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin { left: 16, right: 12, top: 10, bottom: 6 })).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(self.page.title()).size(20.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let searchable = !matches!(self.page, Page::Performance | Page::Settings);
                    ui.add_enabled_ui(searchable, |ui| {
                        let hint = match self.page {
                            Page::Services => "Search services",
                            Page::Startup => "Search startup apps",
                            Page::Users => "Search users",
                            Page::AppHistory => "Search apps",
                            _ => "Type a name, publisher or PID to search",
                        };
                        ui.add(egui::TextEdit::singleline(&mut self.search).id(egui::Id::unique("linuxtm-search")).hint_text(format!("🔍 {hint}")).desired_width(320.0));
                    });
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("▶ Run new task").on_hover_text("Ctrl+N").clicked() {
                    out.dialogs.push(Dialog::RunTask { cmd: String::new(), admin: false });
                }
                let proc_page = matches!(self.page, Page::Processes | Page::Details | Page::Users);
                if proc_page {
                    let sel = self.selected.and_then(|pid| snap.proc(pid));
                    if ui.add_enabled(sel.is_some(), egui::Button::new("✖ End task")).on_hover_text("Delete").clicked() {
                        self.end_selected(snap, out);
                    }
                    if let Some(p) = sel {
                        let on = p.efficiency;
                        if ui.add(egui::Button::selectable(on, "🍃 Efficiency mode")).on_hover_text("Lowest CPU priority (nice 19, idle scheduling)").clicked() {
                            out.actions.push(Action::Efficiency { pid: p.pid(), on: !on });
                        }
                    } else {
                        ui.add_enabled(false, egui::Button::new("🍃 Efficiency mode"));
                    }
                }
                if self.page != Page::Settings {
                    ui.separator();
                }
                match self.page {
                    Page::Processes => processes::toolbar(ui, &mut self.processes, &mut self.settings, out),
                    Page::Performance => performance::toolbar(ui, &mut self.perf, out),
                    Page::Services => services::toolbar(ui, &mut self.services, out),
                    Page::Startup => startup::toolbar(ui, &mut self.startup, out),
                    Page::AppHistory => app_history::toolbar(ui, &mut self.history, out),
                    Page::Details => details::toolbar(ui, &mut self.details, &mut self.settings, out),
                    Page::Users => users::toolbar(ui, &mut self.users, out),
                    Page::Settings => {}
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.menu_button("View ⏷", |ui| {
                        if ui.button("Refresh now   F5").clicked() {
                            self.collector.refresh_now();
                            ui.close();
                        }
                        ui.separator();
                        ui.label(RichText::new("Real-time update speed").small());
                        for s in UpdateSpeed::ALL {
                            if ui.radio_value(&mut self.settings.update_speed, s, s.label()).clicked() {
                                out.settings_changed = true;
                            }
                        }
                    });
                });
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        egui::Panel::bottom("status").frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(14, 4))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let small = |s: String| RichText::new(s).small();
                ui.label(small(format!("Processes: {}", snap.cpu.processes)));
                ui.separator();
                ui.label(small(format!("CPU usage: {:.0}%", snap.cpu.total.last())));
                ui.separator();
                ui.label(small(format!("Physical memory: {:.0}%", snap.mem.used.last())));
                if self.settings.update_speed == UpdateSpeed::Paused {
                    ui.separator();
                    ui.label(small("Updates paused".into()).color(theme::SECONDARY));
                }
                self.toasts.retain(|t| t.1.elapsed() < Duration::from_secs(4));
                if let Some((t, _, _)) = self.toasts.last() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("✔ {t}")).small().color(theme::ACCENT));
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(500));
                }
            });
        });
    }

    fn compact(&mut self, ui: &mut egui::Ui, snap: &Snapshot, out: &mut PageOut) {
        egui::Panel::bottom("compact-bottom").frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(12, 8))).show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.link("⌄ More details").clicked() {
                    self.settings.compact = false;
                    out.settings_changed = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let sel = self.selected.and_then(|p| snap.proc(p));
                    if ui.add_enabled(sel.is_some(), egui::Button::new("End task")).clicked() {
                        if let Some(p) = sel {
                            out.end_task(&self.settings, &snap.name_of(p.pid()), Action::EndTree { pid: p.pid(), starttime: p.sample.starttime });
                        }
                    }
                });
            });
        });
        egui::CentralPanel::default_margins().show(ui, |ui| {
            processes::compact_list(ui, snap, &mut self.selected, out);
        });
    }
}

impl eframe::App for LinuxTmApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(rx) = &self.raise_rx {
            if rx.try_recv().is_ok() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        if self.applied_on_top != Some(self.settings.always_on_top) {
            self.applied_on_top = Some(self.settings.always_on_top);
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if self.settings.always_on_top {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            }));
        }
        self.handle_results();
        let snap = self.collector.snapshot();
        let classify = processes::app_owner_fn(&snap);
        self.history.record(&snap, &classify);
        if self.history_saved.elapsed() > Duration::from_secs(60) {
            let _ = self.history.save(&crate::app_history::default_path());
            self.history_saved = Instant::now();
        }

        let mut out = PageOut::default();
        self.shortcuts(&ctx, &snap, &mut out);

        if self.settings.compact {
            self.compact(ui, &snap, &mut out);
        } else {
            self.nav(ui);
            self.header(ui, &snap, &mut out);
            self.status_bar(ui, &snap);
            egui::CentralPanel::default().frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin { left: 12, right: 8, top: 4, bottom: 4 })).show(ui, |ui| {
                if snap.seq == 0 {
                    ui.centered_and_justified(|ui| ui.spinner());
                    return;
                }
                let search = self.search.trim().to_lowercase();
                match self.page {
                    Page::Processes => processes::show(ui, &mut self.processes, &snap, &mut self.settings, &search, &mut self.selected, &mut out),
                    Page::Performance => performance::show(ui, &mut self.perf, &snap, &self.settings, &mut out),
                    Page::AppHistory => app_history::show(ui, &mut self.app_hist, &self.history, &search),
                    Page::Startup => startup::show(ui, &mut self.startup, &search, &mut out),
                    Page::Users => users::show(ui, &mut self.users, &snap, &self.settings, &search, &mut self.selected, &mut out),
                    Page::Details => details::show(ui, &mut self.details, &snap, &mut self.settings, &search, &mut self.selected, &mut out),
                    Page::Services => services::show(ui, &mut self.services, &snap, &search, &mut out),
                    Page::Settings => settings_page::show(ui, &mut self.settings, &mut out),
                }
            });
        }

        let mut more = PageOut::default();
        dialogs::show(&ctx, &mut self.dialogs, &snap, &mut more);
        out.actions.extend(more.actions);
        out.dialogs.extend(more.dialogs);
        self.apply_out(&ctx, out);
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.history.save(&crate::app_history::default_path());
        self.save_settings();
    }
}

pub fn muted(ui: &egui::Ui) -> Color32 {
    ui.visuals().weak_text_color()
}
