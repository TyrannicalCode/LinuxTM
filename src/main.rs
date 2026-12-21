//! LinuxTM — a task manager for Linux.

mod actions;
mod app_history;
mod apps;
mod collect;
mod icons;
mod parse;
mod services;
mod settings;
mod startup;
mod sys;
mod ui;
mod users;
mod util;

use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::sync::mpsc::{channel, Receiver};

/// Single instance: the first instance listens on an abstract socket; later ones ask it to raise and exit.
fn single_instance() -> Result<Option<Receiver<()>>, ()> {
    let name = format!("linuxtm-{}", sys::uid());
    let Ok(addr) = SocketAddr::from_abstract_name(name.as_bytes()) else { return Ok(None) };
    match UnixListener::bind_addr(&addr) {
        Ok(l) => {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                for mut s in l.incoming().flatten() {
                    let mut b = [0u8; 8];
                    let _ = s.read(&mut b);
                    if tx.send(()).is_err() {
                        return;
                    }
                }
            });
            Ok(Some(rx))
        }
        Err(_) => {
            if let Ok(mut s) = UnixStream::connect_addr(&addr) {
                let _ = s.write_all(b"raise");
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
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("Usage: linuxtm [--page <processes|performance|app-history|startup|users|details|services|settings>] [--new-instance]");
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("linuxtm {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let page = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).and_then(|p| settings::Page::from_arg(p));
    let raise_rx = if args.iter().any(|a| a == "--new-instance") {
        None
    } else {
        match single_instance() {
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
