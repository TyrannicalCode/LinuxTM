//! Formatting helpers and XDG paths.

use std::path::PathBuf;
use std::time::Duration;

const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];

/// Human-readable size using 1024 steps ("1.5 KB", "5.0 GB").
pub fn fmt_bytes(b: u64) -> String {
    if b < 1024 {
        return format!("{b} B");
    }
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

/// Rate in MB/s like the Windows Processes page ("0 MB/s", "1.5 MB/s", "0.1 MB/s").
pub fn fmt_rate(bps: f64) -> String {
    let mb = bps / (1024.0 * 1024.0);
    if mb < 0.05 {
        "0 MB/s".into()
    } else {
        format!("{mb:.1} MB/s")
    }
}

/// Auto-scaled rate for graphs and stats ("120 Kbps"-style but in bytes: "120 KB/s").
pub fn fmt_rate_auto(bps: f64) -> String {
    if bps < 1024.0 {
        return format!("{:.0} B/s", bps.max(0.0));
    }
    let mut v = bps;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}/s", UNITS[i])
}

/// Network rate in bits per second ("8.0 Kbps", "1.2 Mbps").
pub fn fmt_bits(bytes_per_s: f64) -> String {
    let bits = bytes_per_s * 8.0;
    if bits < 1000.0 {
        return format!("{:.0} Kbps", bits / 1000.0);
    }
    let units = ["bps", "Kbps", "Mbps", "Gbps"];
    let mut v = bits;
    let mut i = 0;
    while v >= 1000.0 && i < units.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    format!("{v:.1} {}", units[i])
}

/// "d:hh:mm:ss" like the Up time field.
pub fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    format!(
        "{}:{:02}:{:02}:{:02}",
        s / 86400,
        (s % 86400) / 3600,
        (s % 3600) / 60,
        s % 60
    )
}

/// "h:mm:ss" for CPU time columns.
pub fn fmt_hms(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home().join(fallback),
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn config_home() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}

pub fn config_dir() -> PathBuf {
    config_home().join("linuxtm")
}

pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("linuxtm")
}

/// Is a program available on PATH?
pub fn which(prog: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(prog))
        .find(|p| p.is_file())
}

/// Quote a path for the shell if it needs it.
pub fn shell_quote(p: &str) -> String {
    if !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c)) {
        p.to_string()
    } else {
        format!("'{}'", p.replace('\'', "'\\''"))
    }
}

/// LinuxTM's own program file: the AppImage when it runs from one.
pub fn own_exe() -> Option<String> {
    if let Ok(a) = std::env::var("APPIMAGE") {
        return Some(a);
    }
    let exe = std::env::current_exe().ok()?.to_str()?.to_string();
    // The kernel adds this once the file was replaced by an update.
    Some(exe.trim_end_matches(" (deleted)").to_string())
}

/// `own_exe` as a shell command.
pub fn own_command() -> Option<String> {
    own_exe().map(|e| shell_quote(&e))
}

/// Run a command and return stdout if it exited successfully.
pub fn run_capture(prog: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(prog)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        None
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Format a unix timestamp as a local "YYYY-MM-DD HH:MM" string.
pub fn fmt_unix_local(ts: u64) -> String {
    let t = ts as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: localtime_r writes into tm, both pointers valid.
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if !ok {
        return ts.to_string();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(1536), "1.5 KB");
        assert_eq!(fmt_bytes(5 * 1024 * 1024 * 1024), "5.0 GB");
    }

    #[test]
    fn rates() {
        assert_eq!(fmt_rate(0.0), "0 MB/s");
        assert_eq!(fmt_rate(1_572_864.0), "1.5 MB/s");
        assert_eq!(fmt_bits(1000.0), "8.0 Kbps");
    }

    #[test]
    fn durations() {
        assert_eq!(fmt_duration(Duration::from_secs(90061)), "1:01:01:01");
        assert_eq!(fmt_hms(Duration::from_secs(3725)), "1:02:05");
    }
}

/// Per-process network rate the way the Processes table shows it: always in Mbps.
pub fn fmt_mbps(bytes_per_s: f64) -> String {
    let m = bytes_per_s * 8.0 / 1e6;
    if m <= 0.0 {
        "0 Mbps".into()
    } else if m < 0.1 {
        "0.1 Mbps".into()
    } else {
        format!("{m:.1} Mbps")
    }
}

#[cfg(test)]
mod mbps_tests {
    #[test]
    fn mbps() {
        assert_eq!(super::fmt_mbps(0.0), "0 Mbps");
        assert_eq!(super::fmt_mbps(10.0), "0.1 Mbps");
        assert_eq!(super::fmt_mbps(1_250_000.0), "10.0 Mbps");
    }
}
