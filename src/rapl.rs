//! Energy used by the processor packages, from the kernel's powercap interface (Intel and AMD "RAPL").
//! The kernel lets only root read it, so `linuxtm-netd` does and publishes a total once a second, rounded
//! to 0.1 J: fast, exact readings can give away what other programs compute (the PLATYPUS attack).
//! Some PCs have a rule that opens the meter to everyone; there the app reads it without the helper.

use std::path::{Path, PathBuf};
use std::time::Instant;

struct Package {
    energy: PathBuf,
    /// The counter starts again after this value (µJ).
    max: u64,
    last: u64,
}

pub struct Rapl {
    packages: Vec<Package>,
    total_uj: u64,
    /// The last reading: seconds since the PC started, sleep included, and a clock that stops in sleep.
    read_at: (f64, Instant),
}

fn num(p: &Path) -> Option<u64> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

fn clocks() -> (f64, Instant) {
    let up = std::fs::read_to_string("/proc/uptime").ok().and_then(|s| s.split_whitespace().next()?.parse().ok());
    (up.unwrap_or(0.0), Instant::now())
}

impl Rapl {
    /// `dir` is /sys/class/powercap. None when no processor package reports its energy.
    pub fn open(dir: &Path) -> Option<Rapl> {
        let mut packages = Vec::new();
        for e in std::fs::read_dir(dir).ok()?.flatten() {
            // "intel-rapl:0" is a package (on AMD too), "intel-rapl:0:0" a part of one, "intel-rapl-mmio:0"
            // the same package once more, and "psys" the whole laptop.
            let name = e.file_name().to_string_lossy().into_owned();
            let top = name.strip_prefix("intel-rapl:").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
            if !top || !std::fs::read_to_string(e.path().join("name")).is_ok_and(|n| n.starts_with("package")) {
                continue;
            }
            let energy = e.path().join("energy_uj");
            // A package that can't be read would make the total too low.
            packages.push(Package { last: num(&energy)?, max: num(&e.path().join("max_energy_range_uj"))?, energy });
        }
        (!packages.is_empty()).then_some(Rapl { packages, total_uj: 0, read_at: clocks() })
    }

    /// Joules used since `open`, without the time the PC slept. Call it at least once a minute: the
    /// counters start again.
    pub fn joules(&mut self) -> Option<f64> {
        let now = clocks();
        // Sleep resets the counter of some processors, which looks like a full round of it, and on others it
        // adds up hours. Either way the difference is not what was used in the second between two readings.
        let slept = now.0 - self.read_at.0 > (now.1 - self.read_at.1).as_secs_f64() + 1.0;
        self.read_at = now;
        for p in &mut self.packages {
            let now = num(&p.energy)?;
            if !slept {
                self.total_uj += if now >= p.last { now - p.last } else { (p.max + now).saturating_sub(p.last) };
            }
            p.last = now;
        }
        Some(self.total_uj as f64 / 1e6)
    }
}

/// The power file the app reads: `t` milliseconds since the helper started, `cpu` joules used since then.
pub fn render(ms: u128, joules: f64) -> String {
    format!("# linuxtm-netd power 1\nt {ms}\ncpu {joules:.1}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_up_packages_and_wraps() {
        let d = tempfile::tempdir().unwrap();
        assert!(Rapl::open(d.path()).is_none());
        let zone = |dir: &str, name: &str, uj: &str| {
            let z = d.path().join(dir);
            std::fs::create_dir_all(&z).unwrap();
            std::fs::write(z.join("name"), name).unwrap();
            std::fs::write(z.join("max_energy_range_uj"), "1000000000\n").unwrap();
            std::fs::write(z.join("energy_uj"), uj).unwrap();
        };
        zone("intel-rapl:0", "package-0\n", "5000000\n");
        zone("intel-rapl:1", "package-1\n", "999000000\n");
        for (dir, name) in [("intel-rapl:0:0", "core\n"), ("intel-rapl:2", "psys\n"), ("intel-rapl-mmio:0", "package-0\n"), ("dtpm", "x\n")] {
            zone(dir, name, "7\n");
        }
        let mut r = Rapl::open(d.path()).unwrap();
        assert_eq!(r.joules(), Some(0.0));
        zone("intel-rapl:0", "package-0\n", "15000000\n");
        zone("intel-rapl:1", "package-1\n", "4000000\n");
        assert_eq!(r.joules(), Some(15.0));
        // An hour of sleep, with the counter reset.
        r.read_at.0 -= 3600.0;
        zone("intel-rapl:0", "package-0\n", "9000000\n");
        assert_eq!(r.joules(), Some(15.0));
        zone("intel-rapl:0", "package-0\n", "12000000\n");
        assert_eq!(r.joules(), Some(18.0));
        assert_eq!(render(1500, 15.04), "# linuxtm-netd power 1\nt 1500\ncpu 15.0\n");
        std::fs::remove_file(d.path().join("intel-rapl:1/energy_uj")).unwrap();
        assert_eq!(r.joules(), None);
    }
}
