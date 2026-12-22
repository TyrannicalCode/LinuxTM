//! linuxtm-netd: root helper that counts network bytes and disk time per process with eBPF, reads the
//! processor's energy meter, and
//! publishes the totals for LinuxTM in /run/linuxtm/netstats (world-readable, one line per process:
//! `tgid tx_bytes rx_bytes`) and /run/linuxtm/diskstats (see `netbpf::disk::render`) and
//! /run/linuxtm/power (see `rapl::render`). It reads nothing from users and accepts no input.

#[path = "../netbpf/mod.rs"]
mod netbpf;
#[path = "../parse/hwinfo.rs"]
#[allow(dead_code)]
mod hwinfo;
#[path = "../rapl.rs"]
mod rapl;

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn usage() -> ! {
    println!("linuxtm-netd {}\nCounts network bytes and disk time per process and reads the processor's energy meter for LinuxTM.\n\nUsage: linuxtm-netd [--dir DIR] [--once]\n  --dir DIR  output directory (default /run/linuxtm)\n  --once     print one sample to stdout after 1 s and exit", env!("CARGO_PKG_VERSION"));
    std::process::exit(0)
}

fn alive_pids() -> HashSet<u32> {
    std::fs::read_dir("/proc")
        .map(|rd| rd.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok()).collect())
        .unwrap_or_default()
}

/// Memory slot details from DMI (root-only files) for the Performance page.
fn write_hwinfo(dir: &std::path::Path) {
    let mut devs: Vec<(String, Vec<u8>)> = std::fs::read_dir("/sys/firmware/dmi/entries")
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("17-"))
                .filter_map(|e| Some((e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path().join("raw")).ok()?)))
                .collect()
        })
        .unwrap_or_default();
    devs.sort();
    let raws: Vec<Vec<u8>> = devs.into_iter().map(|d| d.1).collect();
    let iomem = std::fs::read_to_string("/proc/iomem").unwrap_or_default();
    let text = hwinfo::render(&hwinfo::mem_hw(&raws, &iomem));
    publish(dir, "hwinfo", &text);
}

/// Replace `dir/name` in one step, so readers never see half a file.
fn publish(dir: &std::path::Path, name: &str, text: &str) {
    let tmp = dir.join(format!(".{name}.tmp"));
    if std::fs::write(&tmp, text).is_ok() {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644));
        let _ = std::fs::rename(&tmp, dir.join(name));
    }
}

fn open_energy() -> Option<rapl::Rapl> {
    rapl::Rapl::open(std::path::Path::new("/sys/class/powercap"))
}

fn main() {
    let mut dir = PathBuf::from("/run/linuxtm");
    let mut once = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--dir" => dir = args.next().map(PathBuf::from).unwrap_or_else(|| usage()),
            "--once" => once = true,
            _ => usage(),
        }
    }
    let _ = std::fs::create_dir_all(&dir);
    if !once {
        write_hwinfo(&dir);
    }
    let tracker = netbpf::Tracker::open(&dir.join("tracefs"));
    match &tracker {
        Ok(t) => eprintln!("linuxtm-netd: counting per-process network bytes using {}", t.mode),
        Err(e) => eprintln!("linuxtm-netd: cannot start per-process network counting: {e}"),
    }
    let disks = netbpf::disk::DiskTracker::open(&dir.join("tracefs"));
    match &disks {
        Ok(_) => eprintln!("linuxtm-netd: measuring per-process disk time"),
        Err(e) => eprintln!("linuxtm-netd: cannot start per-process disk timing: {e}"),
    }
    let started = Instant::now();
    let mut energy = open_energy();
    match &energy {
        Some(_) => eprintln!("linuxtm-netd: reading processor energy"),
        None => eprintln!("linuxtm-netd: no processor energy meter found so far"),
    }
    let disk_text = |times: &[netbpf::disk::DiskTime]| netbpf::disk::render(started.elapsed().as_millis(), times, &std::fs::read_to_string("/proc/diskstats").unwrap_or_default());
    if once {
        std::thread::sleep(Duration::from_secs(1));
        if let Ok(t) = &tracker {
            print!("{}", netbpf::render(&t.read()));
        }
        if let Ok(d) = &disks {
            print!("{}", disk_text(&d.read()));
        }
        if let Some(j) = energy.as_mut().and_then(|e| e.joules()) {
            print!("{}", rapl::render(started.elapsed().as_millis(), j));
        }
        std::process::exit(if tracker.is_err() { 1 } else { 0 });
    }
    let mut tick = 0u64;
    loop {
        tick += 1;
        let prune = tick % 10 == 0;
        if energy.is_none() && prune {
            // The powercap driver may be loaded after this service has started.
            energy = open_energy();
        }
        if let Ok(t) = &tracker {
            let counts = t.read();
            publish(&dir, "netstats", &netbpf::render(&counts));
            if prune {
                t.prune(&counts, &alive_pids());
            }
        }
        if let Ok(d) = &disks {
            let times = d.read();
            publish(&dir, "diskstats", &disk_text(&times));
            if prune {
                d.prune(&times, &alive_pids());
            }
        }
        if let Some(j) = energy.as_mut().and_then(|e| e.joules()) {
            publish(&dir, "power", &rapl::render(started.elapsed().as_millis(), j));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}
