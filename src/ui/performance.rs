//! Performance page: device list with sparklines and a detail pane per device.

use super::graph::{nice_scale, sparkline, Graph};
use super::{theme, PageOut};
use crate::collect::Snapshot;
use crate::settings::Settings;
use crate::util::{fmt_bits, fmt_bytes, fmt_duration, fmt_rate_auto};
use egui::{Color32, RichText, Sense, Stroke, Ui};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Device {
    #[default]
    Cpu,
    Memory,
    Disk(usize),
    Net(usize),
    Gpu(usize),
    Npu(usize),
}

#[derive(Default)]
pub struct State {
    pub device: Device,
    pub logical: bool,
    /// Show one graph per NUMA node (takes precedence over `logical`).
    pub numa: bool,
    pub summary: bool,
    /// Engine shown in each of the four GPU engine graphs (by label).
    pub gpu_engine_sel: [Option<&'static str>; 4],
}

pub fn toolbar(ui: &mut Ui, st: &mut State, _out: &mut PageOut) {
    if ui.button("🗗 Graph summary view").on_hover_text("Show only the graphs (double-click a graph; Esc to return)").clicked() {
        st.summary = !st.summary;
    }
}

fn devices(snap: &Snapshot) -> Vec<Device> {
    let mut v = vec![Device::Cpu, Device::Memory];
    v.extend((0..snap.disks.len()).map(Device::Disk));
    v.extend((0..snap.nets.len()).map(Device::Net));
    v.extend((0..snap.gpus.len()).map(Device::Gpu));
    v.extend((0..snap.npus.len()).map(Device::Npu));
    v
}

fn title(snap: &Snapshot, d: Device) -> (String, String, Color32) {
    match d {
        Device::Cpu => ("CPU".into(), format!("{:.0}%  {:.2} GHz", snap.cpu.total.last(), snap.cpu.speed_mhz / 1000.0), theme::CPU),
        Device::Memory => (
            "Memory".into(),
            format!("{}/{} ({:.0}%)", short_gb(snap.mem.in_use()), short_gb(snap.mem.info.total), snap.mem.used.last()),
            theme::MEMORY,
        ),
        Device::Disk(i) => {
            let disk = &snap.disks[i];
            let mounts = if disk.mounts.is_empty() { String::new() } else { format!(" ({})", disk.mounts.iter().take(2).cloned().collect::<Vec<_>>().join(", ")) };
            (format!("Disk {} ({}){}", i, disk.name, mounts), format!("{}\n{:.0}%", disk.kind.label(), disk.active.last()), theme::DISK)
        }
        Device::Net(i) => {
            let n = &snap.nets[i];
            (
                n.kind.label().to_string(),
                format!("{}\nS: {} R: {}", n.name, fmt_bits(n.send.last() as f64), fmt_bits(n.recv.last() as f64)),
                theme::NET,
            )
        }
        Device::Gpu(i) => {
            let g = &snap.gpus[i];
            (format!("GPU {i}"), format!("{}\n{:.0}%{}", g.name, g.util.last(), g.temp_c.map(|t| format!(" ({t:.0} °C)")).unwrap_or_default()), theme::GPU)
        }
        Device::Npu(i) => {
            let n = &snap.npus[i];
            (format!("NPU {i}"), format!("{}\n{}", n.name, n.util.as_ref().map(|u| format!("{:.0}%", u.last())).unwrap_or_else(|| "—".into())), theme::NPU)
        }
    }
}

fn short_gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / 1024f64.powi(3))
}

fn spark(ui: &mut Ui, snap: &Snapshot, d: Device, size: egui::Vec2) -> egui::Response {
    match d {
        Device::Cpu => sparkline(ui, &snap.cpu.total, 100.0, theme::CPU, size),
        Device::Memory => sparkline(ui, &snap.mem.used, 100.0, theme::MEMORY, size),
        Device::Disk(i) => sparkline(ui, &snap.disks[i].active, 100.0, theme::DISK, size),
        Device::Net(i) => {
            let n = &snap.nets[i];
            let m = nice_scale(n.send.max().max(n.recv.max()));
            let mut g = Graph::new(size, m, theme::NET);
            g.grid = false;
            g.line(&n.recv, theme::NET, true).dashed(&n.send, theme::NET).show(ui)
        }
        Device::Gpu(i) => sparkline(ui, &snap.gpus[i].util, 100.0, theme::GPU, size),
        Device::Npu(i) => match &snap.npus[i].util {
            Some(u) => sparkline(ui, u, 100.0, theme::NPU, size),
            None => sparkline(ui, &crate::collect::history::Ring::default(), 100.0, theme::NPU, size),
        },
    }
}

fn device_list(ui: &mut Ui, st: &mut State, snap: &Snapshot, compact: bool) {
    for d in devices(snap) {
        let (t, sub, color) = title(snap, d);
        let sel = st.device == d && !compact;
        let frame = egui::Frame::new()
            .inner_margin(6)
            .corner_radius(6)
            .fill(if sel { ui.visuals().selection.bg_fill } else { Color32::TRANSPARENT });
        let r = frame
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    spark(ui, snap, d, egui::vec2(if compact { 56.0 } else { 72.0 }, if compact { 34.0 } else { 44.0 }));
                    ui.vertical(|ui| {
                        ui.label(RichText::new(t).strong().color(color));
                        ui.label(RichText::new(sub).small());
                    });
                });
            })
            .response
            .interact(egui::Sense::click());
        if r.clicked() {
            st.device = d;
        }
    }
}

fn stat(ui: &mut Ui, label: &str, value: String, big: bool) {
    ui.vertical(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.label(RichText::new(label).small().color(super::muted(ui)));
        ui.label(if big { RichText::new(value).size(19.0) } else { RichText::new(value) });
    });
}

fn kv(ui: &mut Ui, rows: &[(&str, String)]) {
    egui::Grid::new(ui.next_auto_id()).num_columns(2).spacing([18.0, 3.0]).show(ui, |ui| {
        for (k, v) in rows {
            ui.label(RichText::new(*k).color(super::muted(ui)));
            ui.label(v);
            ui.end_row();
        }
    });
}

/// Plain-text stats for "Copy".
pub fn stats_text(snap: &Snapshot, d: Device) -> String {
    let mut lines: Vec<String> = Vec::new();
    match d {
        Device::Cpu => {
            let c = &snap.cpu_static;
            lines.push(format!("CPU\n\t{}", c.model));
            lines.push(format!("Utilisation:\t{:.0}%", snap.cpu.total.last()));
            lines.push(format!("Speed:\t{:.2} GHz", snap.cpu.speed_mhz / 1000.0));
            if let Some(b) = c.base_mhz {
                lines.push(format!("Base speed:\t{:.2} GHz", b / 1000.0));
            }
            lines.push(format!("Processes:\t{}", snap.cpu.processes));
            lines.push(format!("Threads:\t{}", snap.cpu.threads));
            lines.push(format!("Handles:\t{}", snap.cpu.handles));
            lines.push(format!("Up time:\t{}", fmt_duration(snap.cpu.uptime)));
            lines.push(format!("Sockets:\t{}", c.sockets));
            lines.push(format!("Cores:\t{}", c.cores));
            lines.push(format!("Logical processors:\t{}", c.logical));
            lines.push(format!("Virtualisation:\t{}", c.virtualization.unwrap_or("Not supported")));
            for (n, v) in [("L1 cache", c.l1_kb), ("L2 cache", c.l2_kb), ("L3 cache", c.l3_kb)] {
                if let Some(v) = v {
                    lines.push(format!("{n}:\t{}", fmt_bytes(v as u64 * 1024)));
                }
            }
        }
        Device::Memory => {
            let m = &snap.mem;
            lines.push(format!("Memory\n\t{} total", fmt_bytes(m.info.total)));
            lines.push(format!("In use:\t{}", fmt_bytes(m.in_use())));
            lines.push(format!("Available:\t{}", fmt_bytes(m.info.available)));
            lines.push(format!("Committed:\t{} / {}", fmt_bytes(m.info.committed_as), fmt_bytes(m.info.commit_limit)));
            lines.push(format!("Cached:\t{}", fmt_bytes(m.info.cached + m.info.buffers)));
            lines.push(format!("Swap:\t{} / {}", fmt_bytes(m.swap_in_use()), fmt_bytes(m.info.swap_total)));
            for (k, v) in mem_hw_rows(snap) {
                lines.push(format!("{k}\t{v}"));
            }
        }
        Device::Disk(i) => {
            let k = &snap.disks[i];
            lines.push(format!("Disk {i} ({})\n\t{}", k.name, k.model));
            lines.push(format!("Active time:\t{:.0}%", k.active.last()));
            lines.push(format!("Average response time:\t{:.1} ms", k.avg_response_ms));
            lines.push(format!("Read speed:\t{}", fmt_rate_auto(k.read.last() as f64)));
            lines.push(format!("Write speed:\t{}", fmt_rate_auto(k.write.last() as f64)));
            lines.push(format!("Capacity:\t{}", fmt_bytes(k.capacity)));
            lines.push(format!("Formatted:\t{}", fmt_bytes(k.formatted)));
            lines.push(format!("System disk:\t{}", if k.system_disk { "Yes" } else { "No" }));
            lines.push(format!("Page file:\t{}", if k.page_file { "Yes" } else { "No" }));
            lines.push(format!("Type:\t{}", k.kind.label()));
        }
        Device::Net(i) => {
            let n = &snap.nets[i];
            lines.push(format!("{}\n\t{}", n.kind.label(), n.name));
            lines.push(format!("Send:\t{}", fmt_bits(n.send.last() as f64)));
            lines.push(format!("Receive:\t{}", fmt_bits(n.recv.last() as f64)));
            lines.push(format!("Adapter name:\t{}", n.name));
            if let Some(s) = &n.ssid {
                lines.push(format!("SSID:\t{s}"));
            }
            if let Some(d) = &n.dns_name {
                lines.push(format!("DNS name:\t{d}"));
            }
            lines.push(format!("Connection type:\t{}", n.kind.label()));
            if let Some(sig) = n.signal {
                lines.push(format!("Signal strength:\t{sig}%"));
            }
            if let Some(l) = n.link_mbps {
                lines.push(format!("Link speed:\t{l} Mbps"));
            }
            lines.push(format!("IPv4 address:\t{}", if n.ipv4.is_empty() { "—".into() } else { n.ipv4.join(", ") }));
            lines.push(format!("IPv6 address:\t{}", if n.ipv6.is_empty() { "—".into() } else { n.ipv6.join(", ") }));
        }
        Device::Gpu(i) => {
            let g = &snap.gpus[i];
            lines.push(format!("GPU {i}\n\t{}", g.name));
            lines.push(format!("Utilisation:\t{:.0}%", g.util.last()));
            lines.push(format!("Dedicated GPU memory:\t{} / {}", fmt_bytes(g.mem_used), fmt_bytes(g.mem_total)));
            if let Some(s) = g.shared_used {
                lines.push(format!("Shared GPU memory:\t{}", fmt_bytes(s)));
            }
            lines.push(format!("Driver:\t{} {}", g.driver, g.driver_version));
            if let Some(t) = g.temp_c {
                lines.push(format!("GPU temperature:\t{t:.0} °C"));
            }
            lines.push(format!("Location:\tPCI {}", g.pci_slot));
            for (k, v) in gpu_info_rows(g) {
                lines.push(format!("{k}\t{v}"));
            }
        }
        Device::Npu(i) => {
            let n = &snap.npus[i];
            lines.push(format!("NPU {i}\n\t{}", n.name));
            if let Some(u) = &n.util {
                lines.push(format!("Utilisation:\t{:.0}%", u.last()));
            }
            lines.push(format!("Driver:\t{}", n.driver));
            lines.push(format!("Location:\tPCI {}", n.pci_slot));
        }
    }
    lines.join("\n")
}

fn mem_hw_rows(snap: &Snapshot) -> Vec<(&'static str, String)> {
    let dash = || "—".to_string();
    let hw = snap.mem_hw.as_ref();
    vec![
        ("Speed:", hw.and_then(|h| h.speed_mts).map(|s| format!("{s} MT/s")).unwrap_or_else(dash)),
        ("Slots used:", hw.filter(|h| h.slots_total > 0).map(|h| format!("{} of {}", h.slots_used, h.slots_total)).unwrap_or_else(dash)),
        (
            "Form factor:",
            hw.and_then(|h| match (&h.form_factor, &h.mem_type) {
                (Some(f), Some(t)) => Some(format!("{f} ({t})")),
                (Some(f), None) => Some(f.clone()),
                (None, Some(t)) => Some(t.clone()),
                _ => None,
            })
            .unwrap_or_else(dash),
        ),
        ("Hardware reserved:", hw.and_then(|h| h.hardware_reserved()).map(fmt_bytes).unwrap_or_else(dash)),
    ]
}

fn gpu_info_rows(g: &crate::collect::gpu::GpuState) -> Vec<(&'static str, String)> {
    let or = |v: &Option<String>| v.clone().unwrap_or_else(|| "—".into());
    vec![("Driver date:", or(&g.driver_date)), ("OpenGL version:", or(&g.gl_version)), ("Vulkan version:", or(&g.vulkan_version))]
}

fn graph_menu(r: &egui::Response, st: &mut State, snap: &Snapshot, settings: &mut Settings, out: &mut PageOut) {
    if r.double_clicked() {
        st.summary = !st.summary;
    }
    r.context_menu(|ui| {
        if st.device == Device::Cpu {
            ui.menu_button("Change graph to", |ui| {
                let cur = if st.numa { 2 } else if st.logical { 1 } else { 0 };
                for (i, label) in ["Overall utilisation", "NUMA nodes", "Logical processors"].iter().enumerate() {
                    let v = [0, 2, 1][i];
                    let enabled = v != 2 || !snap.cpu_static.numa.is_empty();
                    if ui.add_enabled(enabled, egui::RadioButton::new(cur == v, *label)).clicked() {
                        st.logical = v == 1;
                        st.numa = v == 2;
                        ui.close();
                    }
                }
            });
            if ui.checkbox(&mut settings.show_kernel_times, "Show kernel times").changed() {
                out.settings_changed = true;
                ui.close();
            }
            ui.separator();
        }
        if ui.button(if st.summary { "Close graph summary view" } else { "Graph summary view" }).clicked() {
            st.summary = !st.summary;
            ui.close();
        }
        if ui.button("Copy").clicked() {
            ui.ctx().copy_text(stats_text(snap, st.device));
            ui.close();
        }
    });
}

fn header(ui: &mut Ui, big: &str, right: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(big).size(26.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(right).size(15.0)).truncate());
        });
    });
}

fn axis_labels(ui: &mut Ui, left: &str, right: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(left).small().color(super::muted(ui)));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(right).small().color(super::muted(ui)));
        });
    });
}

fn detail(ui: &mut Ui, st: &mut State, snap: &Snapshot, settings: &mut Settings, out: &mut PageOut) {
    let w = ui.available_width();
    let secs = (snap.interval.as_secs_f32() * 60.0).round() as u32;
    match st.device {
        Device::Cpu => {
            let c = &snap.cpu_static;
            header(ui, "CPU", &c.model);
            axis_labels(ui, &format!("% Utilisation over {secs} seconds"), "100%");
            let h = (ui.available_height() - 270.0).max(150.0);
            let numa = st.numa && !snap.cpu.per_node.is_empty();
            if numa || (st.logical && !snap.cpu.per_core.is_empty()) {
                let rings: &[crate::collect::history::Ring] = if numa { &snap.cpu.per_node } else { &snap.cpu.per_core };
                let n = rings.len();
                let cols = (n as f32).sqrt().ceil() as usize;
                let rows = n.div_ceil(cols);
                let cw = (w - 6.0 * (cols as f32 - 1.0)) / cols as f32;
                let ch = (h - 6.0 * (rows as f32 - 1.0)) / rows as f32;
                // The graphs take the clicks, so the menu hangs on all of them together.
                let mut resp: Option<egui::Response> = None;
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    for r in 0..rows {
                        ui.horizontal(|ui| {
                            for k in 0..cols {
                                let i = r * cols + k;
                                if i < n {
                                    ui.vertical(|ui| {
                                        if numa {
                                            ui.label(RichText::new(format!("Node {}", snap.cpu_static.numa.get(i).map(|x| x.0).unwrap_or(i as u32))).small().color(super::muted(ui)));
                                        }
                                        let gh = if numa { ch - 18.0 } else { ch };
                                        let mut g = Graph::new(egui::vec2(cw, gh), 100.0, theme::CPU).line(&rings[i], theme::CPU, true);
                                        if settings.show_kernel_times {
                                            let kernel = if numa { &snap.cpu.per_node_kernel } else { &snap.cpu.per_core_kernel };
                                            g = g.line(&kernel[i], theme::KERNEL, true);
                                        }
                                        g.grid = gh > 60.0;
                                        let r = g.show(ui);
                                        resp = Some(match resp.take() {
                                            Some(all) => all | r,
                                            None => r,
                                        });
                                    });
                                }
                            }
                        });
                    }
                });
                if let Some(r) = resp {
                    graph_menu(&r, st, snap, settings, out);
                }
            } else {
                let mut g = Graph::new(egui::vec2(w, h), 100.0, theme::CPU).line(&snap.cpu.total, theme::CPU, true);
                if settings.show_kernel_times {
                    g = g.line(&snap.cpu.kernel, theme::KERNEL, true);
                }
                let r = g.show(ui);
                graph_menu(&r, st, snap, settings, out);
            }
            axis_labels(ui, "", "0");
            ui.add_space(6.0);
            ui.horizontal_top(|ui| {
                egui::Grid::new("cpu-big").num_columns(3).spacing([28.0, 8.0]).show(ui, |ui| {
                    stat(ui, "Utilisation", format!("{:.0}%", snap.cpu.total.last()), true);
                    stat(ui, "Speed", format!("{:.2} GHz", snap.cpu.speed_mhz / 1000.0), true);
                    ui.label("");
                    ui.end_row();
                    stat(ui, "Processes", snap.cpu.processes.to_string(), true);
                    stat(ui, "Threads", snap.cpu.threads.to_string(), true);
                    stat(ui, "Handles", snap.cpu.handles.to_string(), true);
                    ui.end_row();
                    stat(ui, "Up time", fmt_duration(snap.cpu.uptime), true);
                    ui.end_row();
                });
                ui.add_space(30.0);
                let cache = |v: Option<u32>| v.map(|k| fmt_bytes(k as u64 * 1024)).unwrap_or_else(|| "—".into());
                kv(
                    ui,
                    &[
                        ("Base speed:", c.base_mhz.map(|b| format!("{:.2} GHz", b / 1000.0)).unwrap_or_else(|| "—".into())),
                        ("Maximum speed:", c.max_mhz.map(|b| format!("{:.2} GHz", b / 1000.0)).unwrap_or_else(|| "—".into())),
                        ("Sockets:", c.sockets.to_string()),
                        ("Cores:", c.cores.to_string()),
                        ("Logical processors:", c.logical.to_string()),
                        ("Virtualisation:", c.virtualization.map(|v| format!("Supported ({v})")).unwrap_or_else(|| "Not reported".into())),
                        ("L1 cache:", cache(c.l1_kb)),
                        ("L2 cache:", cache(c.l2_kb)),
                        ("L3 cache:", cache(c.l3_kb)),
                    ],
                );
            });
            if settings.show_kernel_times {
                ui.label(RichText::new("■ Kernel time").small().color(theme::KERNEL));
            }
        }
        Device::Memory => {
            let m = &snap.mem;
            header(ui, "Memory", &format!("{} total", short_gb(m.info.total)));
            axis_labels(ui, "Memory usage", &short_gb(m.info.total));
            let h = (ui.available_height() - 300.0).max(130.0);
            let r = Graph::new(egui::vec2(w, h), 100.0, theme::MEMORY).line(&m.used, theme::MEMORY, true).show(ui);
            graph_menu(&r, st, snap, settings, out);
            ui.add_space(6.0);
            ui.label(RichText::new("Memory composition").small().color(super::muted(ui)));
            composition_bar(ui, snap, w);
            ui.add_space(6.0);
            ui.horizontal_top(|ui| {
                egui::Grid::new("mem-big").num_columns(2).spacing([28.0, 8.0]).show(ui, |ui| {
                    stat(
                        ui,
                        "In use (Compressed)",
                        format!("{} ({})", short_gb(m.in_use()), fmt_bytes(m.info.zswap)),
                        true,
                    );
                    stat(ui, "Available", short_gb(m.info.available), true);
                    ui.end_row();
                    stat(ui, "Committed", format!("{}/{}", short_gb(m.info.committed_as), short_gb(m.info.commit_limit)), true);
                    stat(ui, "Cached", short_gb(m.info.cached + m.info.buffers), true);
                    ui.end_row();
                    stat(ui, "Kernel slab (reclaimable)", fmt_bytes(m.info.slab_reclaimable), false);
                    stat(ui, "Kernel slab (unreclaimable)", fmt_bytes(m.info.slab_unreclaimable), false);
                    ui.end_row();
                });
                ui.add_space(30.0);
                kv(
                    ui,
                    &[
                        ("Swap in use:", format!("{} / {}", fmt_bytes(m.swap_in_use()), fmt_bytes(m.info.swap_total))),
                        ("Shared (tmpfs):", fmt_bytes(m.info.shmem)),
                        ("Modified (dirty):", fmt_bytes(m.modified())),
                    ]
                    .into_iter()
                    .chain(mem_hw_rows(snap))
                    .collect::<Vec<_>>(),
                );
            });
        }
        Device::Disk(i) => {
            let Some(d) = snap.disks.get(i) else { return };
            header(ui, &format!("Disk {i} ({})", d.name), &d.model);
            axis_labels(ui, "Active time", "100%");
            let h = ((ui.available_height() - 300.0) / 2.0).max(80.0);
            let r = Graph::new(egui::vec2(w, h), 100.0, theme::DISK).line(&d.active, theme::DISK, true).show(ui);
            graph_menu(&r, st, snap, settings, out);
            let m = nice_scale(d.read.max().max(d.write.max()));
            axis_labels(ui, "Disk transfer rate", &fmt_rate_auto(m as f64));
            let r = Graph::new(egui::vec2(w, h), m, theme::DISK).line(&d.read, theme::DISK, true).dashed(&d.write, theme::SECONDARY).show(ui);
            graph_menu(&r, st, snap, settings, out);
            legend(ui, ("Read", theme::DISK), ("Write", theme::SECONDARY));
            ui.horizontal_top(|ui| {
                egui::Grid::new("disk-big").num_columns(2).spacing([28.0, 8.0]).show(ui, |ui| {
                    stat(ui, "Active time", format!("{:.0}%", d.active.last()), true);
                    stat(ui, "Average response time", format!("{:.1} ms", d.avg_response_ms), true);
                    ui.end_row();
                    stat(ui, "Read speed", fmt_rate_auto(d.read.last() as f64), true);
                    stat(ui, "Write speed", fmt_rate_auto(d.write.last() as f64), true);
                    ui.end_row();
                });
                ui.add_space(30.0);
                kv(
                    ui,
                    &[
                        ("Capacity:", fmt_bytes(d.capacity)),
                        ("Formatted:", if d.formatted > 0 { fmt_bytes(d.formatted) } else { "—".into() }),
                        ("System disk:", (if d.system_disk { "Yes" } else { "No" }).into()),
                        ("Page file (swap):", (if d.page_file { "Yes" } else { "No" }).into()),
                        ("Type:", d.kind.label().into()),
                        ("Mount points:", if d.mounts.is_empty() { "—".into() } else { d.mounts.join(", ") }),
                    ],
                );
            });
        }
        Device::Net(i) => {
            let Some(n) = snap.nets.get(i) else { return };
            header(ui, n.kind.label(), &n.name);
            let m = nice_scale(n.send.max().max(n.recv.max()));
            axis_labels(ui, "Throughput", &fmt_bits(m as f64));
            let h = (ui.available_height() - 280.0).max(130.0);
            let r = Graph::new(egui::vec2(w, h), m, theme::NET).line(&n.recv, theme::NET, true).dashed(&n.send, theme::SECONDARY).show(ui);
            graph_menu(&r, st, snap, settings, out);
            legend(ui, ("Receive", theme::NET), ("Send", theme::SECONDARY));
            ui.horizontal_top(|ui| {
                egui::Grid::new("net-big").num_columns(1).spacing([28.0, 8.0]).show(ui, |ui| {
                    stat(ui, "Send", fmt_bits(n.send.last() as f64), true);
                    ui.end_row();
                    stat(ui, "Receive", fmt_bits(n.recv.last() as f64), true);
                    ui.end_row();
                });
                ui.add_space(30.0);
                let mut rows = vec![("Adapter name:", n.name.clone())];
                if let Some(s) = &n.ssid {
                    rows.push(("SSID:", s.clone()));
                }
                rows.push(("DNS name:", n.dns_name.clone().unwrap_or_else(|| "—".into())));
                rows.push(("Connection type:", n.kind.label().into()));
                if n.kind == crate::collect::net::NetKind::WiFi {
                    rows.push(("Signal strength:", n.signal.map(signal_bars).unwrap_or_else(|| "—".into())));
                }
                rows.push(("Driver:", if n.driver.is_empty() { "—".into() } else { n.driver.clone() }));
                rows.push(("Link speed:", n.link_mbps.map(|l| format!("{l} Mbps")).unwrap_or_else(|| "—".into())));
                rows.push(("IPv4 address:", if n.ipv4.is_empty() { "—".into() } else { n.ipv4.join(", ") }));
                rows.push(("IPv6 address:", if n.ipv6.is_empty() { "—".into() } else { n.ipv6.join("\n") }));
                rows.push(("Total sent:", fmt_bytes(n.total_sent)));
                rows.push(("Total received:", fmt_bytes(n.total_recv)));
                kv(ui, &rows);
            });
        }
        Device::Gpu(i) => {
            let Some(g) = snap.gpus.get(i) else { return };
            header(ui, &format!("GPU {i}"), &g.name);
            // Four engine graphs, each with its own engine selector.
            let labels: Vec<&'static str> = g.engines.iter().map(|e| e.0).collect();
            let gw = (w - 12.0) / 2.0;
            let gh = ((ui.available_height() - 380.0) / 2.0).clamp(70.0, 180.0);
            for row in 0..2 {
                ui.horizontal(|ui| {
                    for col in 0..2 {
                        let k = row * 2 + col;
                        let sel = st.gpu_engine_sel[k].filter(|l| labels.contains(l)).unwrap_or(labels.get(k).copied().unwrap_or("3D"));
                        ui.vertical(|ui| {
                            ui.set_width(gw);
                            ui.horizontal(|ui| {
                                egui::ComboBox::from_id_salt(("gpu-eng", i, k)).selected_text(sel).show_ui(ui, |ui| {
                                    for l in &labels {
                                        if ui.selectable_label(*l == sel, *l).clicked() {
                                            st.gpu_engine_sel[k] = Some(l);
                                        }
                                    }
                                });
                                if let Some(r) = g.engines.iter().find(|e| e.0 == sel) {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(RichText::new(format!("{:.0}%", r.1.last())).small().color(super::muted(ui)));
                                    });
                                }
                            });
                            if let Some(r) = g.engines.iter().find(|e| e.0 == sel) {
                                let mut gr = Graph::new(egui::vec2(gw, gh), 100.0, theme::GPU).line(&r.1, theme::GPU, true);
                                gr.grid = false;
                                let resp = gr.show(ui);
                                graph_menu(&resp, st, snap, settings, out);
                            }
                        });
                    }
                });
            }
            let mh = 60.0;
            axis_labels(ui, "Dedicated GPU memory usage", &fmt_bytes(g.mem_total));
            let r = Graph::new(egui::vec2(w, mh), 100.0, theme::GPU).line(&g.mem, theme::GPU, true).show(ui);
            graph_menu(&r, st, snap, settings, out);
            axis_labels(ui, "Shared GPU memory usage", &fmt_bytes(g.shared_total.unwrap_or(0)));
            let mut gr = Graph::new(egui::vec2(w, mh), 100.0, theme::GPU);
            // An unreported value is not a zero: leave the graph empty and say so.
            if g.shared_used.is_some() {
                gr = gr.line(&g.shared_ring, theme::GPU, true);
            }
            let r = gr.show(ui);
            if g.shared_used.is_none() {
                ui.painter().text(r.rect.center(), egui::Align2::CENTER_CENTER, "Not reported by this driver", egui::FontId::proportional(12.0), super::muted(ui));
            }
            graph_menu(&r, st, snap, settings, out);
            ui.horizontal_top(|ui| {
                egui::Grid::new("gpu-big").num_columns(2).spacing([28.0, 8.0]).show(ui, |ui| {
                    stat(ui, "Utilisation", format!("{:.0}%", g.util.last()), true);
                    stat(ui, "Dedicated GPU memory", format!("{}/{}", fmt_bytes(g.mem_used), fmt_bytes(g.mem_total)), true);
                    ui.end_row();
                    stat(
                        ui,
                        "Shared GPU memory",
                        g.shared_used.map(|u| format!("{}/{}", fmt_bytes(u), fmt_bytes(g.shared_total.unwrap_or(0)))).unwrap_or_else(|| "—".into()),
                        true,
                    );
                    stat(ui, "GPU memory", fmt_bytes(g.mem_total + g.shared_total.unwrap_or(0)), true);
                    ui.end_row();
                    stat(ui, "GPU temperature", g.temp_c.map(|t| format!("{t:.0} °C")).unwrap_or_else(|| "—".into()), true);
                    ui.end_row();
                });
                ui.add_space(30.0);
                let mut rows = vec![
                    ("Vendor:", format!("{:?}", g.vendor)),
                    ("Driver:", g.driver.clone()),
                    ("Driver version:", if g.driver_version.is_empty() { "—".into() } else { g.driver_version.clone() }),
                ];
                rows.extend(gpu_info_rows(g));
                rows.push(("Physical location:", format!("PCI {}", g.pci_slot)));
                kv(ui, &rows);
            });
            if g.util.max() == 0.0 && g.mem_total == 0 {
                ui.label(RichText::new("This driver does not report utilisation to unprivileged apps. Install nvidia-smi for NVIDIA cards.").small().color(super::muted(ui)));
            }
        }
        Device::Npu(i) => {
            let Some(n) = snap.npus.get(i) else { return };
            header(ui, &format!("NPU {i}"), &n.name);
            match &n.util {
                Some(u) => {
                    axis_labels(ui, "Utilisation", "100%");
                    let h = (ui.available_height() - 200.0).max(130.0);
                    let r = Graph::new(egui::vec2(w, h), 100.0, theme::NPU).line(u, theme::NPU, true).show(ui);
                    graph_menu(&r, st, snap, settings, out);
                }
                None => {
                    ui.label(RichText::new("This driver does not report NPU utilisation.").color(super::muted(ui)));
                }
            }
            ui.horizontal_top(|ui| {
                if let Some(u) = &n.util {
                    stat(ui, "Utilisation", format!("{:.0}%", u.last()), true);
                    ui.add_space(30.0);
                }
                kv(ui, &[("Driver:", n.driver.clone()), ("Physical location:", format!("PCI {}", n.pci_slot))]);
            });
        }
    }
}

/// What the full line and the dashed line of a graph show.
fn legend(ui: &mut Ui, full: (&str, Color32), dashed: (&str, Color32)) {
    ui.horizontal(|ui| {
        for ((name, color), is_dashed) in [(full, false), (dashed, true)] {
            let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 10.0), Sense::hover());
            let (line, stroke) = ([r.left_center(), r.right_center()], Stroke::new(1.5, color));
            if is_dashed {
                ui.painter().extend(egui::Shape::dashed_line(&line, stroke, 4.0, 2.0));
            } else {
                ui.painter().line_segment(line, stroke);
            }
            ui.label(RichText::new(name).small().color(color));
        }
    });
}

/// "78%  ■■■■" style signal display.
fn signal_bars(sig: u8) -> String {
    let n = (sig as usize * 5).div_ceil(100).clamp(1, 5);
    format!("{sig}%  {}", "■".repeat(n))
}

fn composition_bar(ui: &mut Ui, snap: &Snapshot, w: f32) {
    let m = &snap.mem;
    let total = m.info.total.max(1) as f32;
    let parts = [
        ("In use", m.in_use().saturating_sub(m.modified()), theme::MEMORY),
        ("Modified", m.modified(), theme::SECONDARY),
        ("Standby (cache)", m.standby(), theme::MEMORY.gamma_multiply(0.45)),
        ("Free", m.info.free, Color32::TRANSPARENT),
    ];
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 30.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    let mut x = rect.left();
    let mut tip = String::new();
    for (name, v, c) in parts {
        let pw = rect.width() * (v as f32 / total);
        let r = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(pw, rect.height()));
        p.rect_filled(r, 0, c);
        if x > rect.left() {
            p.line_segment([r.left_top(), r.left_bottom()], egui::Stroke::new(1.0, theme::MEMORY));
        }
        x += pw;
        tip.push_str(&format!("{name}: {}\n", fmt_bytes(v)));
    }
    p.rect_stroke(rect, 0, egui::Stroke::new(1.0, theme::MEMORY), egui::StrokeKind::Inside);
    resp.on_hover_text(tip.trim_end());
}

pub fn show(ui: &mut Ui, st: &mut State, snap: &Snapshot, settings: &mut Settings, out: &mut PageOut) {
    let devs = devices(snap);
    if !devs.contains(&st.device) {
        st.device = Device::Cpu;
    }
    // Ctrl+C copies the selected device's details, like the right-click Copy.
    if super::keys_free(ui.ctx()) && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy))) {
        ui.ctx().copy_text(stats_text(snap, st.device));
        out.toast = Some("Copied".into());
    }
    out.want_gpu_versions |= matches!(st.device, Device::Gpu(_));
    egui::Panel::left("perf-list").resizable(false).exact_size(250.0).frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 8, top: 4, bottom: 4 })).show(ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| device_list(ui, st, snap, false));
    });
    egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 8, top: 4, bottom: 4 })).show(ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| detail(ui, st, snap, settings, out));
    });
}

/// Graph summary view: only the device list and the selected graph, no navigation or header.
/// Double-click a graph or press Esc to go back.
pub fn summary(ui: &mut Ui, st: &mut State, snap: &Snapshot, settings: &mut Settings, out: &mut PageOut) {
    egui::Panel::left("perf-summary-list").resizable(false).exact_size(230.0).frame(egui::Frame::new()).show(ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| device_list(ui, st, snap, true));
    });
    egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin { left: 8, right: 4, top: 4, bottom: 4 })).show(ui, |ui| {
        let size = ui.available_size();
        let r = match st.device {
            Device::Cpu => {
                let mut g = Graph::new(size, 100.0, theme::CPU).line(&snap.cpu.total, theme::CPU, true);
                if settings.show_kernel_times {
                    g = g.line(&snap.cpu.kernel, theme::KERNEL, true);
                }
                g.show(ui)
            }
            Device::Memory => Graph::new(size, 100.0, theme::MEMORY).line(&snap.mem.used, theme::MEMORY, true).show(ui),
            Device::Disk(i) => Graph::new(size, 100.0, theme::DISK).line(&snap.disks[i].active, theme::DISK, true).show(ui),
            Device::Net(i) => {
                let n = &snap.nets[i];
                let m = nice_scale(n.send.max().max(n.recv.max()));
                Graph::new(size, m, theme::NET).line(&n.recv, theme::NET, true).dashed(&n.send, theme::NET).show(ui)
            }
            Device::Gpu(i) => Graph::new(size, 100.0, theme::GPU).line(&snap.gpus[i].util, theme::GPU, true).show(ui),
            Device::Npu(i) => match &snap.npus[i].util {
                Some(u) => Graph::new(size, 100.0, theme::NPU).line(u, theme::NPU, true).show(ui),
                None => ui.label("No utilisation data"),
            },
        };
        graph_menu(&r, st, snap, settings, out);
        r.on_hover_text("Double-click or press Esc to return");
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stats_contains_fields() {
        let s = Snapshot::default();
        let t = stats_text(&s, Device::Cpu);
        assert!(t.contains("Logical processors:"));
        assert!(t.contains("Up time:"));
        assert!(stats_text(&s, Device::Memory).contains("Slots used:"));
        assert_eq!(signal_bars(100), "100%  ■■■■■");
        assert_eq!(signal_bars(10), "10%  ■");
    }
}
