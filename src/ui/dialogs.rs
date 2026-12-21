//! Modal dialogs: confirmations, Run new task, affinity, properties, errors.

use super::PageOut;
use crate::actions::Action;
use crate::collect::Snapshot;
use crate::settings::Settings;
use crate::util;
use egui::RichText;
use std::sync::{Arc, Mutex};

/// Result slot for a file chooser running on a helper thread.
pub type Browse = Arc<Mutex<Option<Option<String>>>>;

pub enum Dialog {
    Confirm { title: String, body: String, yes: String, action: Action },
    RunTask { cmd: String, admin: bool, browse: Option<Browse> },
    Efficiency { name: String, pids: Vec<i32>, dont_ask: bool },
    SendMessage { user: String, uid: u32, title: String, body: String },
    Affinity { pid: i32, name: String, mask: Vec<bool> },
    Error { title: String, body: String, retry: Option<Vec<String>> },
    Text { title: String, body: String },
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

/// Quote a path for the shell if it needs it.
pub fn shell_quote(p: &str) -> String {
    if !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c)) {
        p.to_string()
    } else {
        format!("'{}'", p.replace('\'', "'\\''"))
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

/// Build the Properties dialog for a process.
pub fn properties(snap: &Snapshot, pid: i32) -> Dialog {
    let Some(p) = snap.proc(pid) else {
        return Dialog::Error { title: "Properties".into(), body: "The process is no longer running.".into(), retry: None };
    };
    let s = &p.sample;
    let dir = format!("/proc/{pid}");
    let cwd = std::fs::read_link(format!("{dir}/cwd")).map(|p| p.display().to_string()).unwrap_or_else(|_| "—".into());
    let wchan = std::fs::read_to_string(format!("{dir}/wchan")).ok().filter(|w| !w.is_empty() && w != "0").unwrap_or_else(|| "—".into());
    let env_count = std::fs::read(format!("{dir}/environ")).map(|b| b.split(|c| *c == 0).filter(|x| !x.is_empty()).count().to_string()).unwrap_or_else(|_| "—".into());
    let start_secs = snap.boot_time + s.starttime / crate::sys::clk_tck();
    let rows = [
        ("Name", snap.name_of(pid)),
        ("Process name", s.info.name.clone()),
        ("Description", snap.descriptions.get(&pid).cloned().unwrap_or_else(|| "—".into())),
        ("PID", pid.to_string()),
        ("Parent PID", s.ppid.to_string()),
        ("User", snap.user_name(s.uid)),
        ("Location", s.info.exe.as_ref().map(|e| e.display().to_string()).unwrap_or_else(|| "—".into())),
        ("Command line", if s.info.cmdline.is_empty() { "—".into() } else { s.info.cmdline.join(" ") }),
        ("Working directory", cwd),
        ("Architecture", if s.info.arch.is_empty() { "—".into() } else { s.info.arch.to_string() }),
        ("Started", util::fmt_unix_local(start_secs)),
        ("CPU time", util::fmt_hms(p.cpu_time)),
        ("Threads", s.threads.to_string()),
        ("Open handles (file descriptors)", s.fds.map(|f| f.to_string()).unwrap_or_else(|| "—".into())),
        ("Memory (private working set)", util::fmt_bytes(p.private_bytes)),
        ("Working set (RSS)", util::fmt_bytes(s.mem.vm_rss)),
        ("Peak working set", util::fmt_bytes(s.mem.vm_hwm)),
        ("Commit size (virtual)", util::fmt_bytes(s.mem.vm_size)),
        ("Nice / policy", format!("{} / {}", s.nice, s.policy)),
        ("Allowed CPUs", if s.mem.cpus_allowed_list.is_empty() { "—".into() } else { s.mem.cpus_allowed_list.clone() }),
        ("Control group", s.info.cgroup_path.clone().unwrap_or_else(|| "—".into())),
        ("systemd unit", s.info.cgroup_unit.clone().unwrap_or_else(|| "—".into())),
        ("Environment variables", env_count),
        ("Wait channel", wchan),
    ];
    let body = rows.iter().map(|(k, v)| format!("{k}\t{v}")).collect::<Vec<_>>().join("\n");
    Dialog::Text { title: format!("{} properties", snap.name_of(pid)), body }
}

fn kv_grid(ui: &mut egui::Ui, body: &str) {
    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
        egui::Grid::new("kv").num_columns(2).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
            for line in body.lines() {
                let (k, v) = line.split_once('\t').unwrap_or((line, ""));
                ui.label(RichText::new(k).color(ui.visuals().weak_text_color()));
                ui.add(egui::Label::new(v).wrap());
                ui.end_row();
            }
        });
    });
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
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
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
                            *cmd = shell_quote(&p);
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
            Dialog::Efficiency { name, pids, dont_ask } => {
                ui.label(RichText::new(format!("Turn on Efficiency mode for “{name}”?")).size(17.0).strong());
                ui.add_space(6.0);
                ui.label("Efficiency mode lowers the process's priority (nice 19, idle scheduling). It uses less power but may run slower or become unstable while other work is busy.");
                ui.add_space(6.0);
                ui.checkbox(dont_ask, "Don't show again");
                ui.add_space(8.0);
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Turn on Efficiency mode").strong()).clicked() || enter {
                        out.actions.extend(pids.iter().map(|&pid| Action::Efficiency { pid, on: true }));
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
            Dialog::Affinity { pid, name, mask } => {
                ui.label(RichText::new("Processor affinity").size(17.0).strong());
                ui.label(format!("Which processors are allowed to run “{name}” (PID {pid})?"));
                ui.add_space(6.0);
                let mut all = mask.iter().all(|b| *b);
                if ui.checkbox(&mut all, "<All processors>").changed() {
                    mask.iter_mut().for_each(|b| *b = all);
                }
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    egui::Grid::new("aff").num_columns(4).show(ui, |ui| {
                        for (i, b) in mask.iter_mut().enumerate() {
                            ui.checkbox(b, format!("CPU {i}"));
                            if i % 4 == 3 {
                                ui.end_row();
                            }
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let any = mask.iter().any(|b| *b);
                    if ui.add_enabled(any, egui::Button::new(RichText::new("OK").strong())).clicked() {
                        let cpus = mask.iter().enumerate().filter(|(_, b)| **b).map(|(i, _)| i).collect();
                        out.actions.push(Action::SetAffinity { pid: *pid, cpus });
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
            Dialog::Text { title, body } => {
                ui.label(RichText::new(title.as_str()).size(17.0).strong());
                ui.add_space(6.0);
                kv_grid(ui, body);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(body.replace('\t', ": "));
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
    #[test]
    fn shell_quote_only_when_needed() {
        assert_eq!(super::shell_quote("/usr/bin/gimp"), "/usr/bin/gimp");
        assert_eq!(super::shell_quote("/home/a/My App"), "'/home/a/My App'");
        assert_eq!(super::shell_quote("/x/it's"), "'/x/it'\\''s'");
    }
}
