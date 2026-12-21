//! linuxtm-netd: root helper that counts network bytes per process with eBPF and publishes
//! the totals for LinuxTM in /run/linuxtm/netstats (world-readable, one line per process:
//! `tgid tx_bytes rx_bytes`). It reads nothing from users and accepts no input.

#[path = "../netbpf/mod.rs"]
mod netbpf;
#[path = "../parse/hwinfo.rs"]
#[allow(dead_code)]
mod hwinfo;

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

fn usage() -> ! {
    println!("linuxtm-netd {}\nCounts network bytes per process for LinuxTM.\n\nUsage: linuxtm-netd [--dir DIR] [--once]\n  --dir DIR  output directory (default /run/linuxtm)\n  --once     print one sample to stdout after 1 s and exit", env!("CARGO_PKG_VERSION"));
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
    let tmp = dir.join(".hwinfo.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644));
        let _ = std::fs::rename(&tmp, dir.join("hwinfo"));
    }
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
    let tracker = match netbpf::Tracker::open(&dir.join("tracefs")) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("linuxtm-netd: cannot start per-process network counting: {e}");
            if once {
                std::process::exit(1);
            }
            // Keep serving hwinfo; the app shows "—" for network.
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
    };
    eprintln!("linuxtm-netd: counting per-process network bytes using {}", tracker.mode);
    if once {
        std::thread::sleep(Duration::from_secs(1));
        print!("{}", netbpf::render(&tracker.read()));
        return;
    }
    let out = dir.join("netstats");
    let tmp = dir.join(".netstats.tmp");
    let mut tick = 0u64;
    loop {
        let counts = tracker.read();
        let text = netbpf::render(&counts);
        if std::fs::write(&tmp, text).is_ok() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644));
            let _ = std::fs::rename(&tmp, &out);
        }
        tick += 1;
        if tick % 10 == 0 {
            tracker.prune(&counts, &alive_pids());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}
