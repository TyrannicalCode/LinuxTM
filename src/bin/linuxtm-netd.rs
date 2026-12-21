//! linuxtm-netd: root helper that counts network bytes per process with eBPF and publishes
//! the totals for LinuxTM in /run/linuxtm/netstats (world-readable, one line per process:
//! `tgid tx_bytes rx_bytes`). It reads nothing from users and accepts no input.

#[path = "../netbpf/mod.rs"]
mod netbpf;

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
    let tracker = match netbpf::Tracker::open(&dir.join("tracefs")) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("linuxtm-netd: cannot start per-process network counting: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("linuxtm-netd: counting per-process network bytes using {}", tracker.mode);
    if once {
        std::thread::sleep(Duration::from_secs(1));
        print!("{}", netbpf::render(&tracker.read()));
        return;
    }
    let _ = std::fs::create_dir_all(&dir);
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
