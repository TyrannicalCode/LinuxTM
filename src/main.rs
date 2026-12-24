//! LinuxTM — a task manager for Linux.

mod actions;
mod app_history;
mod apps;
mod collect;
mod hung;
mod icons;
mod notify_watch;
mod packages;
mod parse;
mod privsep;
// Shared with linuxtm-netd, which alone writes the file.
#[allow(dead_code)]
mod rapl;
mod recorder;
mod services;
mod settings;
mod shortcut;
mod startup;
mod startup_impact;
mod tray;
mod sys;
mod ui;
mod users;
mod util;
mod waitchain;

use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::sync::mpsc::{channel, Receiver};

/// Message a second launch sends to the running instance: "raise" or "page:<name>".
fn raise_message(page: Option<&str>) -> String {
    page.map(|p| format!("page:{p}")).unwrap_or_else(|| "raise".into())
}

fn parse_raise_message(m: &str) -> Option<settings::Page> {
    m.trim().strip_prefix("page:").and_then(settings::Page::from_arg)
}

/// What another program of this user has to say. Anyone on the PC can connect to an abstract socket.
fn read_message(mut s: UnixStream) -> Option<String> {
    if sys::peer_uid(&s) != Some(sys::uid()) {
        return None;
    }
    s.set_read_timeout(Some(std::time::Duration::from_secs(1))).ok()?;
    let mut b = [0u8; 64];
    let n = s.read(&mut b).ok()?;
    Some(String::from_utf8_lossy(&b[..n]).into_owned())
}

/// Single instance: the first instance listens on an abstract socket; later ones ask it to raise and exit.
fn single_instance(name: &str, page: Option<&str>) -> Result<Option<Receiver<Option<settings::Page>>>, ()> {
    let Ok(addr) = SocketAddr::from_abstract_name(name.as_bytes()) else { return Ok(None) };
    match UnixListener::bind_addr(&addr) {
        Ok(l) => {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                for m in l.incoming().flatten().filter_map(read_message) {
                    if tx.send(parse_raise_message(&m)).is_err() {
                        return;
                    }
                }
            });
            Ok(Some(rx))
        }
        Err(_) => {
            // The name may also be taken by another user's program, which can't show a window here.
            if let Some(mut s) = UnixStream::connect_addr(&addr).ok().filter(|s| sys::peer_uid(s) == Some(sys::uid())) {
                let _ = s.write_all(raise_message(page).as_bytes());
                return Err(());
            }
            Ok(None)
        }
    }
}

fn icon() -> egui::IconData {
    // 64×64 teal rounded square with a white pulse line, drawn in code.
    let n = 64usize;
    let mut rgba = vec![0u8; n * n * 4];
    let pulse = |x: f32| -> f32 {
        match x {
            x if x < 18.0 => 34.0,
            x if x < 24.0 => 34.0 - (x - 18.0) * 3.0,
            x if x < 32.0 => 16.0 + (x - 24.0) * 4.5,
            x if x < 38.0 => 52.0 - (x - 32.0) * 4.0,
            x if x < 42.0 => 28.0 + (x - 38.0) * 1.5,
            _ => 34.0,
        }
    };
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let r = 12.0;
            let cx = fx.clamp(r, n as f32 - r);
            let cy = fy.clamp(r, n as f32 - r);
            let inside = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() <= r;
            let i = (y * n + x) * 4;
            if inside {
                let line = (fy - pulse(fx)).abs() < 2.6 && (8.0..56.0).contains(&fx);
                let c = if line { [255, 255, 255] } else { [0x2B, 0xB3, 0xA3] };
                rgba[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
    }
    egui::IconData { rgba, width: n as u32, height: n as u32 }
}

fn main() -> eframe::Result<()> {
    // Before anything else: from here on this process has only the user's own rights.
    privsep::split();
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("Usage: linuxtm [--page <processes|performance|app-history|startup|users|details|services|settings>] [--new-instance] [--services [UNIT] [--user]] [--record-startup] [--record-history]");
        return Ok(());
    }
    if args.iter().any(|a| a == "--record-startup") {
        // The autostart entry: measure sign-in, then stay as the App history recorder.
        sys::hold_signals();
        startup_impact::run_recorder();
        recorder::run();
        return Ok(());
    }
    if args.iter().any(|a| a == "--record-history") {
        sys::hold_signals();
        recorder::run();
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("linuxtm {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if let Some(i) = args.iter().position(|a| a == "--services") {
        let unit = args.get(i + 1).filter(|a| !a.starts_with("--")).cloned();
        return ui::services_window::run(unit, args.iter().any(|a| a == "--user"), icon());
    }
    let page_arg = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).cloned();
    let page = page_arg.as_deref().and_then(settings::Page::from_arg);
    let raise_rx = if args.iter().any(|a| a == "--new-instance") {
        None
    } else {
        match single_instance(&format!("linuxtm-{}", sys::uid()), page_arg.as_deref().filter(|_| page.is_some())) {
            Ok(rx) => rx,
            Err(()) => return Ok(()),
        }
    };
    let settings = settings::Settings::load();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("LinuxTM")
            .with_app_id("linuxtm")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([640.0, 420.0])
            .with_icon(icon()),
        ..Default::default()
    };
    eframe::run_native("LinuxTM", options, Box::new(move |cc| Ok(Box::new(ui::LinuxTmApp::new(cc, settings, page, raise_rx)))))
}

#[cfg(test)]
mod tests {
    #[test]
    fn raise_message_carries_page() {
        assert_eq!(super::parse_raise_message("raise"), None);
        let m = super::raise_message(Some("performance"));
        assert_eq!(super::parse_raise_message(&m), Some(super::settings::Page::Performance));
    }

    #[test]
    fn a_second_start_raises_the_first() {
        let name = format!("linuxtm-test-{}", std::process::id());
        let rx = super::single_instance(&name, None).unwrap().unwrap();
        // A program that connects and says nothing must not block those after it.
        let addr = <super::SocketAddr as super::SocketAddrExt>::from_abstract_name(name.as_bytes()).unwrap();
        let _silent = super::UnixStream::connect_addr(&addr).unwrap();
        assert!(super::single_instance(&name, Some("details")).is_err());
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)), Ok(Some(super::settings::Page::Details)));
    }
}
