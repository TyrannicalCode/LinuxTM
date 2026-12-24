//! Settings page.

use super::{theme, PageOut};
use crate::actions::Action;
use crate::settings::{Page, Settings, Theme, UpdateSpeed};
use crate::shortcut;
use egui::RichText;
use std::time::Duration;

fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(8).inner_margin(12).show(ui, |ui| {
        ui.set_width(ui.available_width().min(640.0));
        ui.label(RichText::new(title).strong());
        ui.add_space(4.0);
        add(ui);
    });
    ui.add_space(8.0);
}

#[derive(Default)]
pub struct State {
    /// Who has Ctrl+Shift+Esc.
    shortcut: super::Loader<shortcut::State>,
    pub reload_shortcut: bool,
}

/// Ctrl+Shift+Esc: what it does now, and a button to change that.
fn shortcut_row(ui: &mut egui::Ui, st: &mut State, out: &mut PageOut) {
    let force = std::mem::take(&mut st.reload_shortcut);
    st.shortcut.ensure(ui.ctx(), Duration::from_secs(60), force, shortcut::state);
    let Some(now) = &st.shortcut.value else { return };
    let (text, button) = match now {
        shortcut::State::Unsupported => (
            "To open LinuxTM with Ctrl+Shift+Esc, add a custom shortcut for the command “linuxtm” in your desktop's keyboard settings.".to_string(),
            None,
        ),
        shortcut::State::Free => ("Ctrl+Shift+Esc is not used yet.".into(), Some(("Open LinuxTM with Ctrl+Shift+Esc", true))),
        shortcut::State::Ours => ("Ctrl+Shift+Esc opens LinuxTM.".into(), Some(("Remove shortcut", false))),
        shortcut::State::Custom(c) => (format!("Ctrl+Shift+Esc now runs “{c}”."), Some(("Open LinuxTM instead", true))),
        shortcut::State::Desktop(what) => (format!("Your desktop uses Ctrl+Shift+Esc for “{what}”. Change that in its keyboard settings first."), None),
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(text);
        if let Some((label, on)) = button {
            if ui.button(label).clicked() {
                out.actions.push(Action::Shortcut { on });
            }
        }
    });
}

pub fn show(ui: &mut egui::Ui, st: &mut State, s: &mut Settings, snap: &crate::collect::Snapshot, out: &mut PageOut) {
    let before = s.clone();
    egui::ScrollArea::vertical().show(ui, |ui| {
        section(ui, "App theme", |ui| {
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.theme, Theme::System, "Use system setting");
                ui.radio_value(&mut s.theme, Theme::Light, "Light");
                ui.radio_value(&mut s.theme, Theme::Dark, "Dark");
            });
        });
        section(ui, "Default start page", |ui| {
            egui::ComboBox::from_id_salt("startpage").selected_text(s.start_page.title()).show_ui(ui, |ui| {
                for p in Page::ALL.into_iter().filter(|p| *p != Page::Settings) {
                    ui.selectable_value(&mut s.start_page, p, p.title());
                }
            });
        });
        section(ui, "Real-time update speed", |ui| {
            egui::ComboBox::from_id_salt("speed").selected_text(s.update_speed.label()).show_ui(ui, |ui| {
                for sp in UpdateSpeed::ALL {
                    ui.selectable_value(&mut s.update_speed, sp, sp.label());
                }
            });
        });
        section(ui, "Window management", |ui| {
            ui.checkbox(&mut s.always_on_top, "Always on top");
            ui.checkbox(&mut s.minimize_on_use, "Minimize when “Switch to” is used");
            ui.checkbox(&mut s.compact, "Compact mode (show only apps and End task)");
            ui.checkbox(&mut s.tray_icon, "Show a CPU meter in the system tray (takes effect at next start)");
            ui.add_enabled(s.tray_icon, egui::Checkbox::new(&mut s.hide_when_minimized, "Hide when minimized (restore from the tray icon)"));
        });
        section(ui, "Other options", |ui| {
            ui.checkbox(&mut s.confirm_end_task, "Ask before ending a process from Details or Users (End task on Processes acts at once)");
            ui.checkbox(&mut s.group_by_type, "Group processes by type");
            ui.checkbox(&mut s.show_kernel_times, "Show kernel times on CPU graphs");
            ui.horizontal(|ui| {
                ui.label("Show as a percentage:");
                ui.checkbox(&mut s.values_as_percent, "Memory");
                ui.add_enabled(snap.disk_times, egui::Checkbox::new(&mut s.disk_as_percent, "Disk")).on_disabled_hover_text(super::DISK_TIMES_HINT);
                ui.checkbox(&mut s.network_as_percent, "Network");
            });
            ui.checkbox(&mut s.confirm_efficiency, "Ask before turning on Efficiency mode");
            ui.checkbox(&mut s.show_full_name, "Show full account name on the Users page");
            ui.checkbox(&mut s.history_all_processes, "Show history for all processes (App history)");
            ui.checkbox(&mut s.history_in_background, "Keep recording App history while LinuxTM is closed");
        });
        section(ui, "Keyboard shortcuts", |ui| {
            egui::Grid::new("keys").num_columns(2).spacing([24.0, 2.0]).show(ui, |ui| {
                for (k, v) in [
                    ("Ctrl+F", "Search"),
                    ("Ctrl+N / Alt+N", "Run new task"),
                    ("Alt+V", "Efficiency mode for the selected process"),
                    ("Hold Ctrl", "Pause the display so the list stops moving"),
                    ("Delete / Alt+E", "End the selected task"),
                    ("Ctrl+Tab", "Next page (Ctrl+Shift+Tab: previous)"),
                    ("Up / Down", "Move the selection"),
                    ("Enter", "Switch to (Processes) / Properties (Details)"),
                    ("F5", "Refresh now"),
                    ("Esc", "Clear search / leave graph summary view"),
                ] {
                    ui.label(RichText::new(k).monospace());
                    ui.label(v);
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            shortcut_row(ui, st, out);
        });
        section(ui, "Extra permissions", |ui| {
            extra_permissions(ui, snap);
        });
        section(ui, "About", |ui| {
            ui.label(RichText::new(format!("LinuxTM {}", env!("CARGO_PKG_VERSION"))).color(theme::accent(ui.visuals().dark_mode)).strong());
            ui.label("A task manager for Linux, written in Rust.");
        });
    });
    if *s != before {
        out.settings_changed = true;
    }
}

fn extra_permissions(ui: &mut egui::Ui, snap: &crate::collect::Snapshot) {
    let caps = crate::privsep::caps();
    let ok = |ui: &mut egui::Ui, on: bool, what: &str, off_hint: &str| {
        ui.horizontal(|ui| {
            if on {
                ui.label(RichText::new("✔").color(super::theme::LEAF));
                ui.label(what);
            } else {
                ui.label(RichText::new("✖").color(super::muted(ui)));
                ui.label(RichText::new(what).color(super::muted(ui)));
                ui.label(RichText::new(off_hint).small().color(super::muted(ui)));
            }
        });
    };
    let root = crate::sys::uid() == 0;
    let hint = if root { "" } else { "(run ./install.sh to grant)" };
    ok(ui, caps.read && caps.ptrace, "Disk usage and details of other users' processes", hint);
    ok(ui, caps.nice, "High and Realtime priority for your own programs without a password prompt", hint);
    let (net_on, net_hint) = match snap.net_helper {
        crate::collect::NetHelper::Running => (true, ""),
        crate::collect::NetHelper::Stale => (false, "(helper stopped: systemctl status linuxtm-netd)"),
        crate::collect::NetHelper::Missing => (false, "(run ./install.sh to install the linuxtm-netd helper)"),
    };
    ok(ui, net_on, "Network usage per process", net_hint);
    ok(ui, snap.disk_times, "Disk time per process, for disk percents", if snap.disk_times { "" } else { "(run ./install.sh to install or update the helper)" });
    ok(ui, snap.cpu_watts.is_some(), "Processor power, for the Power usage columns", if snap.cpu_watts.is_some() { "" } else if net_on { "(not reported by this processor, or the helper is too old)" } else { "(run ./install.sh to install the helper)" });
    ui.label(
        RichText::new("LinuxTM never runs as root. The installer gives the app three narrow abilities, which only a tiny helper process keeps, and a small separate service counts network bytes and disk time per process and reads the processor's energy meter.")
            .small()
            .color(super::muted(ui)),
    );
}
