//! The LinuxTM window: navigation rail, header bar, pages, dialogs and toasts.

pub mod app_history;
pub mod details;
pub mod dialogs;
pub mod graph;
pub mod performance;
pub mod processes;
pub mod properties;
pub mod services;
pub mod services_window;
pub mod settings_page;
pub mod startup;
pub mod table;
pub mod theme;
pub mod users;

use crate::actions::{elevate, Action, ActionError, ProcId, Worker};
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
    /// Asked for while another load was running, which may have looked too early or for something else.
    next: Option<Load<T>>,
    pub value: Option<T>,
    pub loading: bool,
    pub last: Option<Instant>,
}

type Load<T> = Box<dyn FnOnce() -> T + Send>;

impl<T: Send + 'static> Default for Loader<T> {
    fn default() -> Self {
        Loader { slot: Arc::new(Mutex::new(None)), next: None, value: None, loading: false, last: None }
    }
}

impl<T: Send + 'static> Loader<T> {
    /// Start a load if none is running and the last one is older than `max_age`. With `force`, because
    /// something has changed, `f` runs in any case: after the running load, whose result is then dropped.
    pub fn ensure(&mut self, ctx: &egui::Context, max_age: Duration, force: bool, f: impl FnOnce() -> T + Send + 'static) {
        if let Some(v) = self.slot.lock().ok().and_then(|mut g| g.take()) {
            self.loading = false;
            match self.next.take() {
                Some(next) => self.start(ctx, next),
                None => self.value = Some(v),
            }
        }
        let stale = self.last.map(|t| t.elapsed() > max_age).unwrap_or(true);
        if self.loading {
            if force {
                self.next = Some(Box::new(f));
            }
        } else if stale || force {
            self.start(ctx, Box::new(f));
        } else if self.value.is_some() {
            // Come back when the value goes stale: quiet pages get no collector frames.
            let age = self.last.map(|t| t.elapsed()).unwrap_or_default();
            ctx.request_repaint_after(max_age.saturating_sub(age).max(Duration::from_millis(1)));
        }
    }

    fn start(&mut self, ctx: &egui::Context, f: Load<T>) {
        self.loading = true;
        self.last = Some(Instant::now());
        let (slot, ctx) = (self.slot.clone(), ctx.clone());
        std::thread::spawn(move || {
            let v = f();
            if let Ok(mut g) = slot.lock() {
                *g = Some(v);
            }
            ctx.request_repaint_after(Duration::from_millis(1));
        });
    }
}

/// The shown view draws nothing from the per-second snapshot, so the collector may go quiet.
/// `perf_summary` only matters on the Performance page, which is never static.
pub fn is_static_view(page: Page, compact: bool, perf_summary: bool, dialogs_open: bool) -> bool {
    let _ = perf_summary;
    !compact && !dialogs_open && matches!(page, Page::Startup | Page::Services | Page::Settings)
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
    /// A GPU panel was drawn: fetch the OpenGL/Vulkan versions.
    pub want_gpu_versions: bool,
}

impl PageOut {
    /// Turn Efficiency mode on or off for `procs`, asking first (turning on only) when the user wants that.
    pub fn efficiency(&mut self, settings: &Settings, name: &str, procs: Vec<ProcId>, on: bool) {
        if on && settings.confirm_efficiency {
            self.dialogs.push(Dialog::Efficiency { name: name.to_string(), procs, dont_ask: false });
        } else {
            self.actions.extend(procs.into_iter().map(|(pid, starttime)| Action::Efficiency { pid, starttime, on }));
        }
    }

    /// End a process. With `ask` the user confirms it first, and always when the system may need it.
    pub fn end_task(&mut self, ask: bool, snap: &Snapshot, name: &str, action: Action) {
        let pids: Vec<i32> = match &action {
            Action::EndTask { pid, .. } | Action::EndTree { pid, .. } | Action::Kill { pid, .. } => vec![*pid],
            Action::EndGroup { procs, .. } => procs.iter().map(|p| p.0).collect(),
            _ => vec![],
        };
        let system = pids.iter().any(|p| needed_by_system(snap, *p));
        if !ask && !system {
            self.actions.push(action);
            return;
        }
        let what = match &action {
            Action::EndTree { .. } => "process tree",
            Action::EndGroup { .. } => "all processes",
            _ => "process",
        };
        self.dialogs.push(Dialog::Confirm {
            title: match &action {
                Action::EndTree { .. } => format!("End process tree of “{name}”?"),
                Action::EndGroup { procs, .. } if procs.len() > 1 => format!("End all {} processes of “{name}”?", procs.len()),
                _ => format!("End “{name}”?"),
            },
            body: match &action {
                _ if system => "This is a system process. Ending it can sign you out, or stop parts of the system until you restart. Unsaved data will be lost.",
                Action::EndTree { .. } => "This ends the process and every process it started. Unsaved data will be lost.",
                _ => "If an open program is associated with this process, it will close and you will lose any unsaved data.",
            }
            .into(),
            yes: format!("End {what}"),
            action,
        });
    }
}

/// The system, or the user's own session, may stop working without this process.
fn needed_by_system(snap: &Snapshot, pid: i32) -> bool {
    pid == 1 || snap.kind(pid) == crate::apps::ProcKind::System || snap.proc(pid).is_some_and(|p| p.sample.info.name == "systemd")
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
    /// `proc_seq` of the last snapshot folded into the history.
    hist_proc_seq: u64,
    /// The window had keyboard focus at the last pass.
    focused: bool,
    /// Snapshot held while Ctrl alone is pressed, so a moving list can be read.
    frozen: Option<std::sync::Arc<Snapshot>>,
    raise_rx: Option<Receiver<Option<Page>>>,
    tray: Option<crate::tray::TrayHandle>,
    notify: Option<crate::notify_watch::Watcher>,
    /// Held while the window is open: tells the background recorder to pause.
    _history_lock: Option<std::fs::File>,
    /// True while the window is minimized and hidden from the taskbar.
    hidden_from_taskbar: bool,
    applied_on_top: Option<bool>,
    cmd_width: f32,
    /// When the last frame was started.
    last_frame: Instant,
    pub processes: processes::State,
    pub perf: performance::State,
    pub details: details::State,
    pub services: services::State,
    pub startup: startup::State,
    pub users: users::State,
    pub app_hist: app_history::State,
    pub settings_page: settings_page::State,
}

impl LinuxTmApp {
    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings, start: Option<Page>, raise_rx: Option<Receiver<Option<Page>>>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx, settings.theme);
        let collector = CollectorHandle::spawn(cc.egui_ctx.clone(), settings.update_speed);
        let worker = Worker::spawn(cc.egui_ctx.clone());
        let tray = if settings.tray_icon { crate::tray::TrayHandle::spawn(&cc.egui_ctx, settings.always_on_top) } else { None };
        collector.set_on_sample(tray.as_ref().map(|t| {
            let mut m = t.meter();
            Box::new(move |s: &Snapshot| m.set(s.cpu.total.last(), s.mem.used.last())) as _
        }));
        // Before the history is loaded, so the recorder has written its last numbers.
        let history_lock = crate::recorder::pause();
        if settings.history_in_background {
            crate::recorder::ensure_running();
        }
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
            hist_proc_seq: 0,
            focused: false,
            frozen: None,
            raise_rx,
            tray,
            hidden_from_taskbar: false,
            notify: {
                let ctx = cc.egui_ctx.clone();
                crate::notify_watch::spawn(move || ctx.request_repaint())
            },
            _history_lock: history_lock,
            applied_on_top: None,
            cmd_width: 0.0,
            last_frame: Instant::now(),
            processes: Default::default(),
            perf: Default::default(),
            details: Default::default(),
            services: Default::default(),
            startup: Default::default(),
            users: Default::default(),
            app_hist: Default::default(),
            settings_page: Default::default(),
            settings,
        }
    }

    fn save_settings(&self) {
        let _ = self.settings.save();
    }

    fn handle_results(&mut self) {
        for (action, res) in self.worker.poll() {
            if matches!(action, Action::Shortcut { .. }) {
                self.settings_page.reload_shortcut = true;
            }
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
                Err(e) => self.dialogs.push(error_dialog(e)),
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
                self.search.clear();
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
            if self.settings.history_in_background {
                crate::recorder::ensure_running();
            }
        }
        if let Some(t) = out.toast {
            self.toasts.push((t, Instant::now(), false));
        }
        if out.want_gpu_versions {
            self.collector.want_gpu_versions();
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, snap: &Snapshot, out: &mut PageOut) {
        let typing = ctx.memory(|m| m.focused().is_some());
        let modal = !self.dialogs.is_empty();
        let (ctrl_f, ctrl_n, del, f5, esc, alt_e, tab_next, tab_prev, alt_v) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::F),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::N) || i.consume_key(egui::Modifiers::ALT, egui::Key::N),
                !typing && i.key_pressed(egui::Key::Delete),
                i.consume_key(egui::Modifiers::NONE, egui::Key::F5),
                i.key_pressed(egui::Key::Escape),
                i.consume_key(egui::Modifiers::ALT, egui::Key::E),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::Tab),
                i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Tab),
                i.consume_key(egui::Modifiers::ALT, egui::Key::V),
            )
        });
        if alt_v && !modal && matches!(self.page, Page::Processes | Page::Details | Page::Users) {
            self.toggle_efficiency(snap, out);
        }
        if ctrl_f {
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique("linuxtm-search")));
        }
        if ctrl_n {
            out.dialogs.push(dialogs::run_task());
        }
        if f5 {
            self.collector.refresh_now();
            self.services.force_reload = true;
            self.startup.force_reload = true;
            self.users.force_reload = true;
        }
        if esc && !modal {
            if self.perf.summary {
                self.perf.summary = false;
            } else if !self.search.is_empty() {
                self.search.clear();
            }
        }
        if (del || alt_e) && !modal {
            self.end_selected(snap, out);
        }
        if (tab_next || tab_prev) && !modal {
            let pages: Vec<Page> = Page::ALL.into_iter().filter(|p| *p != Page::Settings).collect();
            let i = pages.iter().position(|p| *p == self.page).unwrap_or(0);
            let n = pages.len();
            self.page = pages[if tab_prev { (i + n - 1) % n } else { (i + 1) % n }];
        }
    }

    /// End the selected process. Like the classic task manager, End task on the Processes page acts at
    /// once; on Details and Users it asks first (when "Ask before ending" is on).
    fn end_selected(&mut self, snap: &Snapshot, out: &mut PageOut) {
        if self.page == Page::Processes {
            if let Some((name, action)) = self.processes.selected_row().and_then(|r| r.end_task(snap)) {
                out.end_task(false, snap, &name, action);
            }
        } else if let Some(&(pid, starttime)) = self.selection(snap).first() {
            out.end_task(self.settings.confirm_end_task, snap, &snap.name_of(pid), Action::EndTask { pid, starttime });
        }
    }

    /// The processes that the highlighted row of this page stands for.
    fn selection(&self, snap: &Snapshot) -> Vec<ProcId> {
        if self.page == Page::Processes {
            return self.processes.selected_row().map(|r| r.procs(snap)).unwrap_or_default();
        }
        // The other pages show no processes, so Delete has nothing to end there.
        let pid = self.selected.filter(|_| matches!(self.page, Page::Details | Page::Users));
        pid.and_then(|pid| snap.proc(pid)).map(|p| (p.pid(), p.sample.starttime)).into_iter().collect()
    }

    fn toggle_efficiency(&self, snap: &Snapshot, out: &mut PageOut) {
        let procs = self.selection(snap);
        let Some(&(first, _)) = procs.first() else { return };
        let on = procs.iter().all(|p| snap.proc(p.0).is_some_and(|p| p.efficiency));
        out.efficiency(&self.settings, &snap.name_of(first), procs, !on);
    }

    fn title_strip(&mut self, ui: &mut egui::Ui) {
        let dark = ui.visuals().dark_mode;
        egui::Panel::top("titlestrip")
            .exact_size(44.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(theme::nav_fill(dark)).inner_margin(egui::Margin { left: 12, right: 12, top: 6, bottom: 6 }))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.add(egui::Image::new(egui::include_image!("../../assets/linuxtm.svg")).fit_to_exact_size(egui::vec2(18.0, 18.0)));
                    ui.label(RichText::new("LinuxTM").size(13.0));
                    let searchable = !matches!(self.page, Page::Performance | Page::Settings);
                    let w = (ui.available_width() * 0.5).clamp(240.0, 520.0);
                    let left_pad = ((ui.max_rect().width() - w) / 2.0 - ui.min_rect().width()).max(8.0);
                    ui.add_space(left_pad);
                    ui.add_enabled_ui(searchable, |ui| {
                        let hint = match self.page {
                            Page::Services => "Type a service name to search",
                            Page::Startup => "Type a name or publisher to search",
                            Page::Users => "Type a user name to search",
                            Page::AppHistory => "Type an app name to search",
                            _ => "Type a name, publisher, or PID to search",
                        };
                        ui.add(
                            egui::TextEdit::singleline(&mut self.search)
                                .id(egui::Id::unique("linuxtm-search"))
                                .hint_text(format!("🔍  {hint}"))
                                .desired_width(w)
                                .margin(egui::Margin::symmetric(10, 5)),
                        );
                    });
                });
            });
    }

    fn nav(&mut self, ui: &mut egui::Ui) {
        let dark = ui.visuals().dark_mode;
        let width = if self.nav_collapsed { 56.0 } else { 220.0 };
        egui::Panel::left("nav")
            .resizable(false)
            .show_separator_line(false)
            .exact_size(width)
            .frame(egui::Frame::new().fill(theme::nav_fill(dark)).inner_margin(egui::Margin { left: 6, right: 6, top: 4, bottom: 8 }))
            .show(ui, |ui| {
                if ui
                    .add(egui::Button::new(RichText::new("☰").size(17.0)).frame(false).min_size(egui::vec2(40.0, 34.0)))
                    .on_hover_text(if self.nav_collapsed { "Open navigation" } else { "Close navigation" })
                    .clicked()
                {
                    self.nav_collapsed = !self.nav_collapsed;
                }
                ui.add_space(6.0);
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
        let dark = ui.visuals().dark_mode;
        let sel = self.page == p;
        let w = ui.available_width();
        let (rect, r) = ui.allocate_exact_size(egui::vec2(w, 36.0), egui::Sense::click());
        let bg = if sel {
            if dark { Color32::from_rgb(0x2D, 0x2D, 0x2D) } else { Color32::from_rgb(0xE6, 0xE6, 0xE6) }
        } else if r.hovered() {
            if dark { Color32::from_rgb(0x26, 0x26, 0x26) } else { Color32::from_rgb(0xEC, 0xEC, 0xEC) }
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, 4, bg);
        if sel {
            let pill = egui::Rect::from_center_size(egui::pos2(rect.left() + 2.0, rect.center().y), egui::vec2(3.0, 16.0));
            ui.painter().rect_filled(pill, 2, theme::accent(dark));
        }
        let text_col = ui.visuals().text_color();
        ui.painter().text(egui::pos2(rect.left() + 16.0, rect.center().y), egui::Align2::LEFT_CENTER, icon, egui::FontId::proportional(15.0), text_col);
        if !self.nav_collapsed {
            ui.painter().text(egui::pos2(rect.left() + 46.0, rect.center().y), egui::Align2::LEFT_CENTER, p.title(), egui::FontId::proportional(14.0), text_col);
        }
        let r = if self.nav_collapsed { r.on_hover_text(p.title()) } else { r };
        if r.clicked() {
            self.page = p;
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, snap: &Snapshot, out: &mut PageOut) {
        egui::Panel::top("header")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin { left: 20, right: 14, top: 12, bottom: 8 }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(self.page.title()).size(19.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Right-to-left: overflow menu first, then page actions, then the common commands.
                        ui.menu_button(RichText::new("•••").size(11.0), |ui| self.overflow_menu(ui, out));
                        let proc_page = matches!(self.page, Page::Processes | Page::Details | Page::Users);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add_space((ui.available_width() - self.cmd_width).max(0.0));
                            let start = ui.cursor().left();
                            if self.page != Page::Settings && ui.button("➕ Run new task").on_hover_text("Ctrl+N").clicked() {
                                out.dialogs.push(dialogs::run_task());
                            }
                            if proc_page {
                                let sel = self.selection(snap);
                                if ui.add_enabled(!sel.is_empty(), egui::Button::new("✖ End task")).on_hover_text("Delete or Alt+E").clicked() {
                                    self.end_selected(snap, out);
                                }
                                let on = !sel.is_empty() && sel.iter().all(|p| snap.proc(p.0).is_some_and(|p| p.efficiency));
                                let label = RichText::new("🍃 Efficiency mode").color(if on { theme::LEAF } else { ui.visuals().text_color() });
                                if ui
                                    .add_enabled(!sel.is_empty(), egui::Button::selectable(on, label))
                                    .on_hover_text("Lower this process's priority so it uses less power (nice 19, idle scheduling)")
                                    .clicked()
                                {
                                    self.toggle_efficiency(snap, out);
                                }
                            }
                            match self.page {
                                Page::Processes => processes::toolbar(ui, &mut self.processes, snap, &mut self.settings, out),
                                Page::Performance => performance::toolbar(ui, &mut self.perf, out),
                                Page::Services => services::toolbar(ui, &mut self.services, out),
                                Page::Startup => startup::toolbar(ui, &mut self.startup, out),
                                Page::AppHistory => app_history::toolbar(ui, &mut self.history, out),
                                Page::Details => details::toolbar(ui, &mut self.details, &mut self.settings, out),
                                Page::Users => users::toolbar(ui, &mut self.users, &mut self.settings, out),
                                Page::Settings => {}
                            }
                            self.cmd_width = ui.cursor().left() - start;
                        });
                    });
                });
            });
    }

    fn overflow_menu(&mut self, ui: &mut egui::Ui, out: &mut PageOut) {
        if ui.button("Refresh now        F5").clicked() {
            self.collector.refresh_now();
            ui.close();
        }
        ui.menu_button("Real-time update speed", |ui| {
            for s in UpdateSpeed::ALL {
                if ui.radio_value(&mut self.settings.update_speed, s, s.label()).clicked() {
                    out.settings_changed = true;
                    ui.close();
                }
            }
        });
        ui.separator();
        if ui.checkbox(&mut self.settings.always_on_top, "Always on top").changed() {
            out.settings_changed = true;
        }
        if ui.button("Fewer details").clicked() {
            self.settings.compact = true;
            out.settings_changed = true;
            ui.close();
        }
    }

    fn compact(&mut self, ui: &mut egui::Ui, snap: &Snapshot, out: &mut PageOut) {
        egui::Panel::bottom("compact-bottom").frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(12, 8))).show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.link("⏷ More details").clicked() {
                    self.settings.compact = false;
                    out.settings_changed = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Only what the list shows: another page may have left a process selected.
                    let app = self.selected.filter(|p| snap.kind(*p) == crate::apps::ProcKind::App);
                    if ui.add_enabled(app.is_some(), egui::Button::new("End task")).clicked() {
                        if let Some((name, action)) = app.and_then(|p| processes::end_app(snap, p)) {
                            out.end_task(false, snap, &name, action);
                        }
                    }
                });
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(12)).show(ui, |ui| {
            processes::compact_list(ui, snap, &mut self.selected, out);
        });
    }
}

impl LinuxTmApp {
    fn static_view(&self) -> bool {
        is_static_view(self.page, self.settings.compact, self.perf.summary, !self.dialogs.is_empty())
    }

    /// Tray icon: run menu commands, and hide from the taskbar when minimized.
    fn tray_tick(&mut self, ctx: &egui::Context) {
        let Some(tray) = &mut self.tray else { return };
        tray.set_on_top(self.settings.always_on_top);
        let cmds: Vec<_> = tray.rx.try_iter().collect();
        for c in cmds {
            match c {
                crate::tray::TrayCmd::Open => {
                    self.hidden_from_taskbar = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                crate::tray::TrayCmd::ToggleOnTop => {
                    self.settings.always_on_top = !self.settings.always_on_top;
                    self.save_settings();
                }
                crate::tray::TrayCmd::Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            }
        }
        let minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        let want_hidden = minimized && self.settings.hide_when_minimized;
        if want_hidden != self.hidden_from_taskbar {
            if let Some(x) = crate::apps::X11::connect() {
                x.set_skip_taskbar(std::process::id() as i32, want_hidden);
            }
            self.hidden_from_taskbar = want_hidden;
        }
    }
}

/// Least time between two frames drawn for the pointer. Every mouse move redraws the whole window, up to the
/// monitor's refresh rate; 60 times a second looks smooth and spares the processor and the graphics card.
const POINTER_FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);

/// How long to hold back a frame that comes `since` the one before. Only for frames with nothing but mouse
/// moves and scrolling, or no input at all (scrolling glides on for some frames). A click or key is drawn at
/// once, or at the end of the pause that it came in.
fn frame_pause(events: &[egui::Event], since: Duration) -> Duration {
    use egui::Event::{MouseMoved, MouseWheel, PointerMoved};
    if events.iter().all(|e| matches!(e, PointerMoved(_) | MouseMoved(_) | MouseWheel { .. })) {
        POINTER_FRAME.saturating_sub(since)
    } else {
        Duration::ZERO
    }
}

impl eframe::App for LinuxTmApp {
    /// Called before each frame. Moves that arrive during the pause are handled together in the next one.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        std::thread::sleep(frame_pause(&raw.events, self.last_frame.elapsed()));
        self.last_frame = Instant::now();
    }

    /// Work that does not draw. eframe also calls this while the window is minimized (when `ui` is not),
    /// woken by the collector's repaint requests, so App history keeps going.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(rx) = &self.raise_rx {
            if let Ok(page) = rx.try_recv() {
                if let Some(p) = page {
                    self.page = p;
                }
                self.hidden_from_taskbar = false;
                if let Some(x) = crate::apps::X11::connect() {
                    x.set_skip_taskbar(std::process::id() as i32, false);
                }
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
        let live = self.collector.snapshot();
        self.tray_tick(ctx);
        if live.proc_seq != self.hist_proc_seq {
            self.hist_proc_seq = live.proc_seq;
            let classify = processes::app_owner_fn(&live);
            self.history.record(&live, &classify, self.settings.history_all_processes);
        }
        if let Some(w) = &self.notify {
            for app in w.rx.try_iter() {
                self.history.add_notification(&app);
            }
        }
        if self.history_saved.elapsed() > Duration::from_secs(60) {
            let _ = self.history.save(&crate::app_history::default_path());
            self.history_saved = Instant::now();
        }
        let hidden = ctx.input(|i| i.viewport().visible() == Some(false));
        // Switching to the window (Alt+Tab, a click) shows fresh numbers at once, even after a quiet spell.
        let focused = ctx.input(|i| i.focused);
        if focused && !self.focused {
            self.collector.focus_gained();
        }
        self.focused = focused;
        self.collector.set_view(hidden, self.static_view());
        self.collector.set_want_hung(self.settings.compact || matches!(self.page, Page::Processes | Page::Details));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let was_static = self.static_view();
        let live = self.collector.snapshot();
        // Holding Ctrl by itself pauses the display (like the classic task manager).
        let ctrl_alone = ctx.input(|i| i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.shift && i.keys_down.is_empty() && !i.pointer.any_down());
        if ctrl_alone && self.dialogs.is_empty() {
            self.frozen.get_or_insert_with(|| live.clone());
        } else {
            self.frozen = None;
        }
        let snap = self.frozen.clone().unwrap_or(live);

        let mut out = PageOut::default();
        let modal = !self.dialogs.is_empty();
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("linuxtm-modal"), modal));
        self.shortcuts(&ctx, &snap, &mut out);

        if self.settings.compact {
            self.compact(ui, &snap, &mut out);
        } else {
            if self.page == Page::Performance && self.perf.summary {
                egui::CentralPanel::default().frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(8)).show(ui, |ui| {
                    performance::summary(ui, &mut self.perf, &snap, &mut self.settings, &mut out);
                });
            } else {
            self.title_strip(ui);
            self.nav(ui);
            self.header(ui, &snap, &mut out);
            egui::CentralPanel::default().frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin { left: 16, right: 10, top: 0, bottom: 6 })).show(ui, |ui| {
                if snap.seq == 0 {
                    ui.centered_and_justified(|ui| ui.spinner());
                    return;
                }
                let search = self.search.trim().to_lowercase();
                match self.page {
                    Page::Processes => processes::show(ui, &mut self.processes, &snap, &mut self.settings, &search, &mut self.selected, &mut out),
                    Page::Performance => performance::show(ui, &mut self.perf, &snap, &mut self.settings, &mut out),
                    Page::AppHistory => app_history::show(ui, &mut self.app_hist, &self.history, &snap, &self.settings, &search),
                    Page::Startup => startup::show(ui, &mut self.startup, &search, &mut out),
                    Page::Users => users::show(ui, &mut self.users, &snap, &mut self.settings, &search, &mut self.selected, &mut out),
                    Page::Details => details::show(ui, &mut self.details, &snap, &mut self.settings, &search, &mut self.selected, &mut out),
                    Page::Services => services::show(ui, &mut self.services, &snap, &search, &mut out),
                    Page::Settings => settings_page::show(ui, &mut self.settings_page, &mut self.settings, &snap, &mut out),
                }
            });
            }
        }
        show_toasts(&ctx, &mut self.toasts);

        let mut more = PageOut::default();
        dialogs::show(&ctx, &mut self.dialogs, &snap, &mut self.settings, &mut more);
        out.actions.extend(more.actions);
        out.dialogs.extend(more.dialogs);
        out.settings_changed |= more.settings_changed;
        self.apply_out(&ctx, out);
        if self.static_view() != was_static {
            // One more pass so `logic` tells the collector at once.
            ctx.request_repaint_after(Duration::from_millis(1));
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.history.save(&crate::app_history::default_path());
        self.save_settings();
    }
}

/// What to tell the user when an action failed.
pub fn error_dialog(e: ActionError) -> Dialog {
    match e {
        ActionError::PermissionDenied { action } => {
            let retry = elevate(&action);
            let more = if retry.is_some() { " You can retry as administrator; your system will ask for your password." } else { "" };
            Dialog::Error { title: "Access denied".into(), body: format!("{} needs administrator rights.{more}", action.describe()), retry }
        }
        e => Dialog::Error { title: "Unable to complete the operation".into(), body: e.to_string(), retry: None },
    }
}

/// Show the newest short message in the corner for a few seconds.
pub fn show_toasts(ctx: &egui::Context, toasts: &mut Vec<(String, Instant, bool)>) {
    toasts.retain(|t| t.1.elapsed() < Duration::from_secs(4));
    let Some((t, _, _)) = toasts.last() else { return };
    egui::Area::new(egui::Id::unique("linuxtm-toast")).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -16.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.label(RichText::new(format!("✔ {t}")));
        });
    });
    ctx.request_repaint_after(Duration::from_millis(500));
}

/// True while a dialog is open, so pages ignore keys meant for the dialog.
pub fn keys_free(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.focused().is_none()) && !ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("linuxtm-modal")).unwrap_or(false))
}

/// The row that ↑ or ↓ moves to in a list of `len` rows, when one of them was pressed for the list.
pub fn arrow_target(ctx: &egui::Context, cur: Option<usize>, len: usize) -> Option<usize> {
    if len == 0 || !keys_free(ctx) {
        return None;
    }
    let (up, down) = ctx.input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown)));
    match (up, down) {
        (_, true) => Some(cur.map_or(0, |c| (c + 1).min(len - 1))),
        (true, _) => Some(cur.map_or(0, |c| c.saturating_sub(1))),
        _ => None,
    }
}

pub fn muted(ui: &egui::Ui) -> Color32 {
    ui.visuals().weak_text_color()
}

/// Turns usage into cell text, as values or percents as chosen under "Resource values".
/// Percents are parts of the column's header total: memory of installed RAM, disk of the
/// active time of the disk a process uses most, network of the link speed.
pub struct Usage {
    mem_total: f64,
    /// Bytes per second all links can carry; 0 when no adapter reports its speed.
    pub net_cap: f64,
    mem_pct: bool,
    /// Disk shows percents: chosen, and the helper measures disk time.
    pub disk_pct: bool,
    net_pct: bool,
}

impl Usage {
    pub fn new(snap: &crate::collect::Snapshot, s: &Settings) -> Usage {
        Usage {
            mem_total: snap.mem.info.total.max(1) as f64,
            net_cap: snap.nets.iter().filter_map(|n| n.link_mbps).map(|m| m as f64 * 125_000.0).sum(),
            mem_pct: s.values_as_percent,
            disk_pct: s.disk_as_percent && snap.disk_times,
            net_pct: s.network_as_percent,
        }
    }
    pub fn mem(&self, bytes: u64) -> String {
        if self.mem_pct { format!("{:.1}%", bytes as f64 / self.mem_total * 100.0) } else { crate::util::fmt_bytes(bytes) }
    }
    /// Stays in MB/s without the helper.
    pub fn disk(&self, bps: f64, pct: f32) -> String {
        if self.disk_pct { format!("{pct:.1}%") } else { crate::util::fmt_rate(bps) }
    }
    /// Stays in Mbps when no adapter reports a link speed.
    pub fn net(&self, bps: f64) -> String {
        if self.net_pct && self.net_cap > 0.0 { format!("{:.1}%", (bps / self.net_cap * 100.0).min(100.0)) } else { crate::util::fmt_mbps(bps) }
    }
}

/// Why disk percents are not available.
pub const DISK_TIMES_HINT: &str = "Disk percents need the linuxtm-netd helper of this version. Run ./install.sh without --no-root to install it.";

/// The "Resource values" submenus: Memory, Disk and Network, each as Values or Percents.
pub fn resource_values_menu(ui: &mut egui::Ui, snap: &Snapshot, s: &mut Settings, out: &mut PageOut) {
    for (label, on, can) in [("Memory", &mut s.values_as_percent, true), ("Disk", &mut s.disk_as_percent, snap.disk_times), ("Network", &mut s.network_as_percent, true)] {
        ui.menu_button(label, |ui| {
            let mut shown = *on && can;
            let values = ui.radio_value(&mut shown, false, "Values").clicked();
            let percents = ui.add_enabled_ui(can, |ui| ui.radio_value(&mut shown, true, "Percents").on_disabled_hover_text(DISK_TIMES_HINT).clicked()).inner;
            if values || percents {
                *on = shown;
                out.settings_changed = true;
                ui.close();
            }
        });
    }
}

/// Tooltip for a "—" in a per-process network cell.
pub fn net_unavailable_text(snap: &crate::collect::Snapshot) -> &'static str {
    match snap.net_helper {
        crate::collect::NetHelper::Stale => "The network usage helper (linuxtm-netd) has stopped updating. Check: systemctl status linuxtm-netd",
        _ => "Per-process network usage needs the linuxtm-netd helper. Run ./install.sh without --no-root to install it.",
    }
}

/// "GPU 0 - 3D": the busiest engine of a process (or several), with the GPU's index.
pub fn gpu_engine_text<'a>(snap: &crate::collect::Snapshot, procs: impl Iterator<Item = &'a crate::collect::process::ProcessInfo>) -> Option<String> {
    let mut best: Option<(&'static str, f32, Option<&str>)> = None;
    for p in procs {
        if let Some((l, v)) = p.gpu_engines.first() {
            if best.is_none_or(|b| *v > b.1) {
                best = Some((l, *v, p.gpu_pdev.as_deref()));
            }
        }
    }
    let (label, _, pdev) = best?;
    let idx = pdev.and_then(|d| snap.gpus.iter().position(|g| !g.pci_slot.is_empty() && d.ends_with(&g.pci_slot.to_lowercase()))).unwrap_or(0);
    Some(format!("GPU {idx} - {label}"))
}

/// NPU % of several processes together; None when none of them has a known value.
pub fn npu_sum<'a>(procs: impl Iterator<Item = &'a crate::collect::process::ProcessInfo>) -> Option<f32> {
    procs.filter_map(|p| p.npu_pct).reduce(|a, b| a + b).map(|v| v.min(100.0))
}

/// NPU % of the whole PC: the busiest NPU that reports it, or else the sum over the processes.
pub fn npu_total(snap: &crate::collect::Snapshot) -> Option<f32> {
    snap.npus.iter().filter_map(|n| n.util.as_ref()).map(|u| u.last()).reduce(f32::max).or_else(|| npu_sum(snap.processes.iter()))
}

/// "NPU 0 - Compute" for the busiest NPU user among `procs`; "NPU 0" when the driver gives no engine time.
pub fn npu_engine_text<'a>(snap: &crate::collect::Snapshot, procs: impl Iterator<Item = &'a crate::collect::process::ProcessInfo>) -> Option<String> {
    let (_, n) = procs.filter_map(|p| Some((p.npu_pct.unwrap_or(-1.0), p.sample.npu.as_ref()?))).reduce(|a, b| if b.0 > a.0 { b } else { a })?;
    let idx = n.pdev.as_deref().and_then(|d| snap.npus.iter().position(|x| x.pci_slot.eq_ignore_ascii_case(d))).unwrap_or(0);
    Some(format!("NPU {idx}{}", if n.busy_ns.is_some() { " - Compute" } else { "" }))
}

/// Publisher (package maintainer or vendor) of a process's executable.
pub fn publisher_of(p: &crate::collect::process::ProcessInfo) -> Option<String> {
    crate::packages::for_process(p.sample.info.exe.as_deref(), p.sample.info.cgroup_unit.as_deref()).and_then(|i| i.publisher)
}

/// `q` (lower case) is part of the publisher's name. False while the package lookup is still running.
pub fn publisher_matches(p: &crate::collect::process::ProcessInfo, q: &str) -> bool {
    publisher_of(p).is_some_and(|n| n.to_lowercase().contains(q))
}

pub fn package_of(p: &crate::collect::process::ProcessInfo) -> Option<String> {
    crate::packages::for_process(p.sample.info.exe.as_deref(), p.sample.info.cgroup_unit.as_deref()).map(|i| i.package)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_move_within_the_list() {
        let press = |key, cur, len| {
            let ctx = egui::Context::default();
            let event = egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
            let mut got = None;
            ctx.run_ui(egui::RawInput { events: vec![event], ..Default::default() }, |ui| got = arrow_target(ui.ctx(), cur, len)).drop_without_applying_deltas();
            got
        };
        use egui::Key::{ArrowDown, ArrowUp, Enter};
        assert_eq!(press(ArrowDown, None, 3), Some(0));
        assert_eq!(press(ArrowDown, Some(0), 3), Some(1));
        assert_eq!(press(ArrowDown, Some(2), 3), Some(2));
        assert_eq!(press(ArrowUp, Some(2), 3), Some(1));
        assert_eq!(press(ArrowUp, Some(0), 3), Some(0));
        assert_eq!(press(ArrowDown, None, 0), None);
        assert_eq!(press(Enter, Some(1), 3), None);
    }

    #[test]
    fn only_pointer_frames_are_held_back() {
        use egui::Event::{PointerButton, PointerMoved, Text};
        let at = egui::pos2(1.0, 1.0);
        let ms = Duration::from_millis;
        let click = PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() };
        assert_eq!(frame_pause(&[PointerMoved(at), PointerMoved(at)], ms(4)), POINTER_FRAME - ms(4));
        assert_eq!(frame_pause(&[], ms(4)), POINTER_FRAME - ms(4), "scrolling glides on");
        assert_eq!(frame_pause(&[PointerMoved(at)], ms(1000)), Duration::ZERO, "the first move is drawn at once");
        assert_eq!(frame_pause(&[PointerMoved(at), click], ms(4)), Duration::ZERO);
        assert_eq!(frame_pause(&[Text("a".into())], ms(4)), Duration::ZERO);
    }

    #[test]
    fn static_views() {
        for p in Page::ALL {
            let want = matches!(p, Page::Startup | Page::Services | Page::Settings);
            assert_eq!(is_static_view(p, false, false, false), want, "{p:?}");
            assert_eq!(is_static_view(p, false, true, false), want, "{p:?}");
            assert!(!is_static_view(p, true, false, false), "{p:?} compact");
            assert!(!is_static_view(p, false, false, true), "{p:?} dialog");
        }
    }

    #[test]
    fn usage_as_percent() {
        let mut snap = Snapshot::default();
        snap.mem.info.total = 1000 * 1024 * 1024;
        let mut s = Settings::default();
        let u = Usage::new(&snap, &s);
        assert_eq!((u.mem(1024 * 1024), u.disk(1_048_576.0, 5.0), u.net(1_250_000.0)), ("1.0 MB".into(), "1.0 MB/s".into(), "10.0 Mbps".into()));
        (s.values_as_percent, s.disk_as_percent, s.network_as_percent) = (true, true, true);
        let mut u = Usage::new(&snap, &s);
        assert_eq!(u.mem(100 * 1024 * 1024), "10.0%");
        assert_eq!(u.disk(1_048_576.0, 5.0), "1.0 MB/s", "helper not running");
        snap.disk_times = true;
        assert_eq!(Usage::new(&snap, &s).disk(1_048_576.0, 5.0), "5.0%");
        assert_eq!(u.net(1_250_000.0), "10.0 Mbps", "no link speed known");
        u.net_cap = 125_000_000.0;
        assert_eq!(u.net(1_250_000.0), "1.0%");
    }

    #[test]
    fn loader_schedules_next_reload() {
        let ctx = egui::Context::default();
        let mut l = Loader::<u32>::default();
        l.ensure(&ctx, Duration::from_secs(5), false, || 1);
        let t = Instant::now();
        while l.slot.lock().unwrap().is_none() && t.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(10));
        }
        // Serve the repaints asked for so far.
        for _ in 0..2 {
            let _ = ctx.run_logic(&egui::RawInput::default(), |_| {});
        }
        assert!(!ctx.has_requested_repaint());
        l.ensure(&ctx, Duration::from_secs(5), false, || 2);
        assert_eq!(l.value, Some(1));
        assert!(!l.loading);
        assert!(ctx.has_requested_repaint());
    }

    /// "My services" must not show the system's because these were still being read at the click.
    #[test]
    fn a_forced_load_replaces_the_one_that_runs() {
        let ctx = egui::Context::default();
        let mut l = Loader::<u32>::default();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        l.ensure(&ctx, Duration::from_secs(5), false, move || {
            let _ = wait.recv();
            1
        });
        l.ensure(&ctx, Duration::from_secs(5), true, || 2);
        l.ensure(&ctx, Duration::from_secs(5), true, || 3);
        l.ensure(&ctx, Duration::from_secs(5), false, || 4);
        assert!(l.loading && l.value.is_none());
        drop(go);
        let t = Instant::now();
        while l.value.is_none() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
            l.ensure(&ctx, Duration::from_secs(5), false, || 4);
        }
        assert_eq!((l.value, l.loading), (Some(3), false));
    }
}
