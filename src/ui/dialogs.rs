//! Modal dialogs: confirmations, Run new task, affinity, wait chain, errors.

use super::PageOut;
use crate::actions::{Action, ProcId};
use crate::collect::Snapshot;
use crate::settings::Settings;
use crate::util;
use crate::waitchain::{self, Node, Report};
use egui::RichText;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// Result slot for a file chooser running on a helper thread.
pub type Browse = Arc<Mutex<Option<Option<String>>>>;

pub enum Dialog {
    Confirm { title: String, body: String, yes: String, action: Action },
    RunTask { cmd: String, admin: bool, browse: Option<Browse> },
    Efficiency { name: String, procs: Vec<ProcId>, dont_ask: bool },
    SendMessage { user: String, uid: u32, title: String, body: String },
    Affinity { pid: i32, starttime: u64, name: String, cpus: Vec<(usize, bool)> },
    Error { title: String, body: String, retry: Option<Vec<String>> },
    Properties(super::properties::Properties),
    WaitChain { pid: i32, name: String, slot: WaitSlot, report: Option<Report>, checked: BTreeSet<ProcId> },
}

pub fn run_task() -> Dialog {
    Dialog::RunTask { cmd: String::new(), admin: false, browse: None }
}

/// The desktop's file chooser command, if one is installed.
fn chooser_argv() -> Option<Vec<&'static str>> {
    if util::which("zenity").is_some() {
        Some(vec!["zenity", "--file-selection", "--title=Browse"])
    } else if util::which("kdialog").is_some() {
        Some(vec!["kdialog", "--getopenfilename", "."])
    } else if util::which("yad").is_some() {
        Some(vec!["yad", "--file", "--title=Browse"])
    } else {
        None
    }
}

fn start_browse(ctx: &egui::Context, argv: Vec<&'static str>) -> Browse {
    let slot: Browse = Arc::new(Mutex::new(None));
    let s2 = slot.clone();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let r = std::process::Command::new(argv[0])
            .args(&argv[1..])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|p| !p.is_empty());
        if let Ok(mut g) = s2.lock() {
            *g = Some(r);
        }
        ctx.request_repaint();
    });
    slot
}

/// Result slot of a wait chain analysis running on a helper thread.
pub type WaitSlot = Arc<Mutex<Option<Report>>>;

fn start_analysis(ctx: &egui::Context, pid: i32) -> WaitSlot {
    let slot = WaitSlot::default();
    let (s2, ctx) = (slot.clone(), ctx.clone());
    std::thread::spawn(move || {
        let r = waitchain::analyze(pid);
        if let Ok(mut g) = s2.lock() {
            *g = Some(r);
        }
        ctx.request_repaint();
    });
    slot
}

pub fn wait_chain(ctx: &egui::Context, snap: &Snapshot, pid: i32) -> Dialog {
    Dialog::WaitChain { pid, name: snap.name_of(pid), slot: start_analysis(ctx, pid), report: None, checked: BTreeSet::new() }
}

fn wait_node(ui: &mut egui::Ui, n: &Node, depth: usize, checked: &mut BTreeSet<ProcId>) {
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * 22.0);
        let key = (n.pid, n.starttime);
        let mut on = checked.contains(&key);
        let label = if n.cycle { RichText::new(n.label()).color(super::theme::WARN) } else { RichText::new(n.label()) };
        // An ended process has no start time and nothing to end.
        if ui.add_enabled(n.starttime > 0, egui::Checkbox::new(&mut on, label)).changed() {
            if on {
                checked.insert(key);
            } else {
                checked.remove(&key);
            }
        }
    });
    for c in &n.children {
        wait_node(ui, c, depth + 1, checked);
    }
}

pub fn kv_grid(ui: &mut egui::Ui, rows: &[(String, String)]) {
    egui::Grid::new("kv").num_columns(2).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
        for (k, v) in rows {
            ui.label(RichText::new(k).color(ui.visuals().weak_text_color()));
            ui.add(egui::Label::new(v).wrap());
            ui.end_row();
        }
    });
}

/// Enter means the main button, unless the keyboard is on another one: then it presses that.
fn enter_pressed(ui: &egui::Ui) -> bool {
    ui.memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

/// Show the top dialog. Pops it when closed.
pub fn show(ctx: &egui::Context, stack: &mut Vec<Dialog>, _snap: &Snapshot, settings: &mut Settings, out: &mut PageOut) {
    let Some(top) = stack.last_mut() else { return };
    let mut close = false;
    let resp = egui::Modal::new(egui::Id::unique("linuxtm-dialog")).show(ctx, |ui| {
        ui.set_max_width(520.0);
        match top {
            Dialog::Confirm { title, body, yes, action } => {
                ui.label(RichText::new(title.as_str()).size(17.0).strong());
                ui.add_space(6.0);
                ui.label(body.as_str());
                ui.add_space(12.0);
                let enter = enter_pressed(ui);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new(yes.as_str()).strong()).clicked() || enter {
                        out.actions.push(action.clone());
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            }
            Dialog::RunTask { cmd, admin, browse } => {
                ui.label(RichText::new("Create new task").size(17.0).strong());
                ui.label("Type the name of a program or command, and LinuxTM will start it for you.");
                ui.add_space(6.0);
                if let Some(slot) = browse.clone() {
                    let done = slot.lock().ok().and_then(|mut g| g.take());
                    if let Some(r) = done {
                        if let Some(p) = r {
                            *cmd = util::shell_quote(&p);
                        }
                        *browse = None;
                    }
                }
                let mut enter = false;
                ui.horizontal(|ui| {
                    let w = ui.available_width() - if settings.recent_commands.is_empty() { 0.0 } else { 30.0 };
                    let r = ui.add(egui::TextEdit::singleline(cmd).hint_text("e.g. firefox, gnome-terminal, xdg-open ~/Documents").desired_width(w));
                    if !r.has_focus() && cmd.is_empty() && browse.is_none() {
                        r.request_focus();
                    }
                    enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if !settings.recent_commands.is_empty() {
                        ui.menu_button("⏷", |ui| {
                            for c in settings.recent_commands.clone() {
                                if ui.button(&c).clicked() {
                                    *cmd = c;
                                    ui.close();
                                }
                            }
                        })
                        .response
                        .on_hover_text("Recent commands");
                    }
                });
                ui.checkbox(admin, "Create this task with administrative privileges");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!cmd.trim().is_empty(), egui::Button::new(RichText::new("OK").strong())).clicked() || (enter && !cmd.trim().is_empty()) {
                        settings.push_recent(cmd);
                        out.settings_changed = true;
                        out.actions.push(Action::RunCommand { cmd: cmd.clone(), admin: *admin });
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                    let argv = chooser_argv();
                    let tip = if argv.is_some() { "Choose a program file" } else { "Install zenity or kdialog to browse for files" };
                    if ui.add_enabled(argv.is_some() && browse.is_none(), egui::Button::new("Browse…")).on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
                        if let Some(a) = argv {
                            *browse = Some(start_browse(ui.ctx(), a));
                        }
                    }
                    if browse.is_some() {
                        ui.spinner();
                    }
                });
            }
            Dialog::Efficiency { name, procs, dont_ask } => {
                ui.label(RichText::new(format!("Turn on Efficiency mode for “{name}”?")).size(17.0).strong());
                ui.add_space(6.0);
                ui.label("Efficiency mode lowers the process's priority (nice 19, idle scheduling). It uses less power but may run slower or become unstable while other work is busy.");
                ui.add_space(6.0);
                ui.checkbox(dont_ask, "Don't show again");
                ui.add_space(8.0);
                let enter = enter_pressed(ui);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Turn on Efficiency mode").strong()).clicked() || enter {
                        out.actions.extend(procs.iter().map(|&(pid, starttime)| Action::Efficiency { pid, starttime, on: true }));
                        if *dont_ask {
                            settings.confirm_efficiency = false;
                            out.settings_changed = true;
                        }
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            }
            Dialog::SendMessage { user, uid, title, body } => {
                ui.label(RichText::new(format!("Send message to {user}")).size(17.0).strong());
                ui.add_space(6.0);
                ui.label("Message title:");
                ui.add(egui::TextEdit::singleline(title).desired_width(f32::INFINITY));
                ui.label("Message:");
                ui.add(egui::TextEdit::multiline(body).desired_rows(4).desired_width(f32::INFINITY));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!body.trim().is_empty(), egui::Button::new(RichText::new("OK").strong())).clicked() {
                        out.actions.push(Action::SendMessage { user: user.clone(), uid: *uid, title: title.clone(), body: body.clone() });
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            }
            Dialog::Affinity { pid, starttime, name, cpus } => {
                ui.label(RichText::new("Processor affinity").size(17.0).strong());
                ui.label(format!("Which processors are allowed to run “{name}” (PID {pid})?"));
                ui.add_space(6.0);
                let mut all = cpus.iter().all(|c| c.1);
                if ui.checkbox(&mut all, "<All processors>").changed() {
                    cpus.iter_mut().for_each(|c| c.1 = all);
                }
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    egui::Grid::new("aff").num_columns(4).show(ui, |ui| {
                        for (i, (cpu, on)) in cpus.iter_mut().enumerate() {
                            ui.checkbox(on, format!("CPU {cpu}"));
                            if i % 4 == 3 {
                                ui.end_row();
                            }
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let any = cpus.iter().any(|c| c.1);
                    if ui.add_enabled(any, egui::Button::new(RichText::new("OK").strong())).clicked() {
                        let cpus = cpus.iter().filter(|c| c.1).map(|c| c.0).collect();
                        out.actions.push(Action::SetAffinity { pid: *pid, starttime: *starttime, cpus });
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            }
            Dialog::Error { title, body, retry } => {
                ui.label(RichText::new(format!("⚠ {title}")).size(17.0).strong().color(super::theme::WARN));
                ui.add_space(6.0);
                ui.label(body.as_str());
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if let Some(argv) = retry {
                        if ui.button(RichText::new("🛡 Retry as administrator").strong()).clicked() {
                            out.actions.push(Action::Elevated(argv.clone()));
                            close = true;
                        }
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            }
            Dialog::Properties(p) => close = p.show(ui),
            Dialog::WaitChain { pid, name, slot, report, checked } => {
                ui.set_max_width(680.0);
                ui.set_min_width(680.0);
                if let Some(r) = slot.lock().ok().and_then(|mut g| g.take()) {
                    *report = Some(r);
                }
                ui.label(RichText::new(format!("Analyze wait chain: {name}")).size(17.0).strong());
                ui.add_space(6.0);
                match report {
                    None => {
                        ui.spinner();
                    }
                    Some(r) if r.threads.is_empty() => {
                        ui.label("The process is no longer running.");
                    }
                    Some(r) => {
                        if r.root.has_cycle() {
                            ui.label(RichText::new("⚠ The chain comes back to itself. These may be stuck waiting for each other.").color(super::theme::WARN));
                        } else if r.root.children.is_empty() {
                            ui.label(format!("{name} is not waiting for another process or thread, as far as Linux shows."));
                        } else {
                            ui.label("Each item waits for the ones indented below it. Ending a process lets those above it go on.");
                        }
                        if r.limited {
                            ui.label(RichText::new("Mutex and pipe waits of this process can't be read without the extra permissions (Settings).").small().color(super::muted(ui)));
                        }
                        ui.add_space(6.0);
                        egui::ScrollArea::both().max_height(360.0).show(ui, |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                            wait_node(ui, &r.root, 0, checked);
                            ui.add_space(6.0);
                            ui.collapsing(format!("Threads ({})", r.threads.len()), |ui| kv_grid(ui, &r.threads));
                        });
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!checked.is_empty(), egui::Button::new("End process")).on_disabled_hover_text("Tick the processes to end").clicked() {
                        out.actions.extend(checked.iter().map(|&(pid, starttime)| Action::EndTask { pid, starttime }));
                        close = true;
                    }
                    if ui.button("Refresh").clicked() {
                        *slot = start_analysis(ui.ctx(), *pid);
                        *report = None;
                        checked.clear();
                    }
                    if let Some(r) = report {
                        if ui.button("Copy").clicked() {
                            let threads: Vec<String> = r.threads.iter().map(|(k, v)| format!("{k}: {v}")).collect();
                            ui.ctx().copy_text(format!("{}\n\n{}", r.root.text(0), threads.join("\n")));
                        }
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            }
        }
    });
    if resp.should_close() {
        close = true;
    }
    if close {
        stack.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The actions that a question leads to when these keys are pressed one after the other.
    fn answer(keys: &[egui::Key]) -> (Vec<Action>, bool) {
        let ctx = egui::Context::default();
        let action = Action::Kill { pid: 1, starttime: 1 };
        let mut stack = vec![Dialog::Confirm { title: "End?".into(), body: "…".into(), yes: "End".into(), action }];
        let mut out = PageOut::default();
        // A first look without a key, as when the question comes up.
        for key in std::iter::once(None).chain(keys.iter().map(Some)) {
            let event = |pressed| key.map(|&key| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() });
            for pressed in [true, false] {
                let input = egui::RawInput { events: event(pressed).into_iter().collect(), ..Default::default() };
                ctx.run_ui(input, |ui| show(ui.ctx(), &mut stack, &Snapshot::default(), &mut Settings::default(), &mut out)).drop_without_applying_deltas();
            }
        }
        (out.actions, stack.is_empty())
    }

    #[test]
    fn enter_on_cancel_cancels() {
        use egui::Key::{Enter, Tab};
        assert_eq!(answer(&[]), (vec![], false));
        assert_eq!(answer(&[Enter]).0.len(), 1);
        assert_eq!(answer(&[Tab, Enter]).0.len(), 1, "on the main button");
        assert_eq!(answer(&[Tab, Tab, Enter]), (vec![], true), "on Cancel");
    }

    #[test]
    fn shell_quote_only_when_needed() {
        assert_eq!(crate::util::shell_quote("/usr/bin/gimp"), "/usr/bin/gimp");
        assert_eq!(crate::util::shell_quote("/home/a/My App"), "'/home/a/My App'");
        assert_eq!(crate::util::shell_quote("/x/it's"), "'/x/it'\\''s'");
    }
}
