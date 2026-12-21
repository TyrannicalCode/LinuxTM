//! System tray icon (StatusNotifierItem) showing a live CPU meter, like the classic task manager's
//! notification-area icon. Menu: Open, Always on top, Exit. Left click opens the window.

use ksni::blocking::TrayMethods;
use std::sync::mpsc::{channel, Receiver, Sender};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCmd {
    Open,
    ToggleOnTop,
    Exit,
}

struct Meter {
    cpu: f32,
    mem: f32,
    on_top: bool,
    tx: Sender<TrayCmd>,
    ctx: egui::Context,
}

impl Meter {
    fn send(&self, c: TrayCmd) {
        if c == TrayCmd::Open {
            // Raise directly so this works even while the window is minimized and not repainting.
            if let Some(x) = crate::apps::X11::connect() {
                x.set_skip_taskbar(std::process::id() as i32, false);
                x.activate(std::process::id() as i32);
            }
        }
        let _ = self.tx.send(c);
        self.ctx.request_repaint();
    }
}

/// ARGB32 (network byte order) pixels of a `size`×`size` meter: dark tile, bar filled to `pct`.
pub fn meter_pixels(size: i32, pct: f32) -> Vec<u8> {
    let n = size.max(1);
    let fill = ((pct.clamp(0.0, 100.0) / 100.0) * (n - 4) as f32).round() as i32;
    let mut v = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let border = x == 0 || y == 0 || x == n - 1 || y == n - 1;
            let inside = x >= 2 && x < n - 2 && y >= 2 && y < n - 2;
            let lit = inside && y >= n - 2 - fill;
            let (a, r, g, b) = if border {
                (255, 0x60, 0x60, 0x60)
            } else if lit {
                (255, 0x2B, 0xB3, 0xA3) // brand teal
            } else {
                (255, 0x1E, 0x1E, 0x1E)
            };
            v.extend_from_slice(&[a, r, g, b]);
        }
    }
    v
}

impl ksni::Tray for Meter {
    fn id(&self) -> String {
        "linuxtm".into()
    }
    fn title(&self) -> String {
        "LinuxTM".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [16, 22, 32].iter().map(|&s| ksni::Icon { width: s, height: s, data: meter_pixels(s, self.cpu) }).collect()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "LinuxTM".into(), description: format!("CPU usage: {:.0}%\nMemory usage: {:.0}%", self.cpu, self.mem), ..Default::default() }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayCmd::Open);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem { label: "Open".into(), activate: Box::new(|t: &mut Self| t.send(TrayCmd::Open)), ..Default::default() }.into(),
            CheckmarkItem { label: "Always on top".into(), checked: self.on_top, activate: Box::new(|t: &mut Self| t.send(TrayCmd::ToggleOnTop)), ..Default::default() }.into(),
            MenuItem::Separator,
            StandardItem { label: "Exit".into(), activate: Box::new(|t: &mut Self| t.send(TrayCmd::Exit)), ..Default::default() }.into(),
        ]
    }
}

pub struct TrayHandle {
    handle: ksni::blocking::Handle<Meter>,
    pub rx: Receiver<TrayCmd>,
    on_top: bool,
}

/// Feeds the meter from the collector thread, so it keeps moving while the window does not redraw.
pub struct TrayMeter {
    handle: ksni::blocking::Handle<Meter>,
    shown: (i32, i32),
}

impl TrayMeter {
    /// Push new values; only talks to the tray service when the rounded values changed.
    pub fn set(&mut self, cpu: f32, mem: f32) {
        let key = (cpu.round() as i32, mem.round() as i32);
        if key != self.shown {
            self.shown = key;
            self.handle.update(|t| {
                t.cpu = cpu;
                t.mem = mem;
            });
        }
    }
}

impl TrayHandle {
    /// Start the tray icon. None when no StatusNotifierItem host (or session bus) is available.
    pub fn spawn(ctx: &egui::Context, on_top: bool) -> Option<TrayHandle> {
        let (tx, rx) = channel();
        let handle = Meter { cpu: 0.0, mem: 0.0, on_top, tx, ctx: ctx.clone() }.spawn().ok()?;
        Some(TrayHandle { handle, rx, on_top })
    }

    pub fn meter(&self) -> TrayMeter {
        TrayMeter { handle: self.handle.clone(), shown: (-1, -1) }
    }

    /// Show the "Always on top" check; only talks to the tray service when it changed.
    pub fn set_on_top(&mut self, on: bool) {
        if on != self.on_top {
            self.on_top = on;
            self.handle.update(|t| t.on_top = on);
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.handle.shutdown().wait();
    }
}

#[cfg(test)]
mod tests {
    use super::meter_pixels;

    fn lit_rows(px: &[u8], n: usize) -> usize {
        (0..n).filter(|y| px[(y * n + n / 2) * 4 + 1] == 0x2B).count()
    }

    #[test]
    fn meter_fills_from_bottom() {
        let n = 22;
        assert_eq!(meter_pixels(n as i32, 0.0).len(), n * n * 4);
        assert_eq!(lit_rows(&meter_pixels(n as i32, 0.0), n), 0);
        assert_eq!(lit_rows(&meter_pixels(n as i32, 50.0), n), 9);
        assert_eq!(lit_rows(&meter_pixels(n as i32, 100.0), n), 18);
        assert_eq!(lit_rows(&meter_pixels(n as i32, 250.0), n), 18);
        // Bottom inner row is lit at 50%, top inner row is not.
        let p = meter_pixels(n as i32, 50.0);
        assert_eq!(p[((n - 3) * n + n / 2) * 4 + 1], 0x2B);
        assert_ne!(p[(2 * n + n / 2) * 4 + 1], 0x2B);
    }
}
