//! Watts per process: the measured power of the processor and of the graphics cards, split by use.
//!
//! A process gets the processor's watts times its share of all processor time. What is left over while
//! processors are idle belongs to nobody, so an idle program is not charged for the PC being on.
//! Graphics cards are split the same way, by the share of time a process keeps them busy.

use super::gpu::{GpuState, GpuVendor, PmonRow};
use super::process::ProcessInfo;
use crate::rapl::Rapl;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Power {
    pub cpu: f32,
    /// None when it uses a graphics card that does not report its power.
    pub gpu: Option<f32>,
}

impl Power {
    pub fn total(&self) -> f32 {
        self.cpu + self.gpu.unwrap_or(0.0)
    }
    pub fn add(self, o: Power) -> Power {
        Power { cpu: self.cpu + o.cpu, gpu: self.gpu.zip(o.gpu).map(|(a, b)| a + b) }
    }
}

/// The helper's file: `t` ms since it started, `cpu` joules the processor used since then.
pub fn parse(s: &str) -> Option<(u64, f64)> {
    let get = |k: &str| s.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(' '));
    Some((get("t")?.parse().ok()?, get("cpu")?.parse().ok()?))
}

/// The trend's average fades with this time constant.
const TREND_SECS: f32 = 120.0;

/// The processor's energy meter, read by the app itself where the PC lets everyone read it.
#[derive(Default)]
struct OwnMeter {
    open: Option<(Rapl, Instant)>,
    read: Option<Instant>,
}

impl OwnMeter {
    /// Like the helper's file: ms and joules since the meter was opened.
    fn read(&mut self, dir: &Path) -> Option<(u64, f64)> {
        // After a long pause the counter may have started again more than once.
        if self.read.is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
            self.open = None;
        }
        self.read = Some(Instant::now());
        if self.open.is_none() {
            self.open = Some((Rapl::open(dir)?, Instant::now()));
            return None;
        }
        let (rapl, started) = self.open.as_mut()?;
        let Some(joules) = rapl.joules() else {
            self.open = None;
            return None;
        };
        Some((started.elapsed().as_millis() as u64, joules))
    }
}

#[derive(Default)]
pub struct PowerTracker {
    own: OwnMeter,
    /// Whether `prev` is from our own meter; the two count from different starts.
    prev_own: bool,
    prev: Option<(u64, f64)>,
    pub cpu_watts: Option<f32>,
    /// Per process: faded sums of watts × weight and of the weights. Dividing by the weights makes a new
    /// average the plain mean so far, instead of clinging to its first reading.
    averages: HashMap<(i32, u64), (f32, f32)>,
    averaged: Option<Instant>,
}

impl PowerTracker {
    /// Fill in the watts of every process. `watching` is off while per-process GPU use is not read;
    /// the averages then stay as they are.
    pub fn update(&mut self, path: &Path, meter: &Path, processes: &mut [ProcessInfo], gpus: &[GpuState], pmon: Option<&HashMap<i32, PmonRow>>, watching: bool) {
        // The helper has stopped when the file is old.
        let fresh = std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|m| m.elapsed().map_or(true, |a| a.as_secs() <= 5));
        let helper = fresh.then(|| std::fs::read_to_string(path).ok()).flatten().and_then(|s| parse(&s));
        let own = helper.is_none();
        let now = if own { self.own.read(meter) } else { helper };
        if own != self.prev_own {
            (self.prev, self.prev_own) = (None, own);
        }
        self.add(now);
        split(processes, self.cpu_watts, gpus, pmon);
        let secs = self.averaged.map_or(0.0, |t| t.elapsed().as_secs_f32());
        if watching {
            self.averaged = Some(Instant::now());
        }
        self.average(processes, if watching { secs } else { 0.0 });
    }

    fn add(&mut self, now: Option<(u64, f64)>) {
        match (self.prev, now) {
            // Not written again since the last look: the last result stands.
            (Some(a), Some(b)) if a.0 == b.0 => return,
            (Some(a), Some(b)) if a.0 < b.0 => self.cpu_watts = Some(((b.1 - a.1).max(0.0) * 1000.0 / (b.0 - a.0) as f64) as f32),
            _ => self.cpu_watts = None,
        }
        self.prev = now;
    }

    fn average(&mut self, processes: &mut [ProcessInfo], secs: f32) {
        let part = 1.0 - (-secs / TREND_SECS).exp();
        let mut next = HashMap::with_capacity(processes.len());
        for p in processes {
            let Some(w) = p.power.map(|w| w.total()) else { continue };
            // The first reading counts for one second.
            let (sum, weight) = self.averages.get(&p.sample.key()).map_or((w / TREND_SECS, 1.0 / TREND_SECS), |(sum, weight)| (sum + (w - sum) * part, weight + (1.0 - weight) * part));
            p.power_avg = Some(sum / weight);
            next.insert(p.sample.key(), (sum, weight));
        }
        self.averages = next;
    }
}

/// Percent of the time `p` keeps a DRM graphics card computing or drawing (its video engines use little power).
fn engine_share(p: &ProcessInfo) -> f32 {
    p.gpu_engines.iter().filter(|e| matches!(e.0, "3D" | "Compute")).map(|e| e.1).fold(0.0, f32::max)
}

fn split(processes: &mut [ProcessInfo], cpu_watts: Option<f32>, gpus: &[GpuState], pmon: Option<&HashMap<i32, PmonRow>>) {
    let Some(cpu_watts) = cpu_watts else { return };
    // NVIDIA's per-process numbers do not say which card, so they can be used only when there is one.
    let mut nvidia = gpus.iter().enumerate().filter(|(_, g)| g.vendor == GpuVendor::Nvidia);
    let nvidia = nvidia.next().filter(|_| nvidia.next().is_none()).map(|(i, _)| i);
    // Per process: (card, percent), and whether a card it uses has no known power.
    let uses = |p: &ProcessInfo| {
        let mut v: Vec<(usize, f32)> = Vec::new();
        let mut unknown = false;
        let nv = pmon.and_then(|m| m.get(&p.pid())).map_or(0.0, |r| r.sm);
        if nv > 0.0 {
            match nvidia {
                Some(i) => v.push((i, nv)),
                None => unknown = true,
            }
        }
        let card = p.gpu_pdev.as_deref().and_then(|d| gpus.iter().position(|g| g.vendor != GpuVendor::Nvidia && d.eq_ignore_ascii_case(&g.pci_slot)));
        if let Some(i) = card {
            v.push((i, engine_share(p)));
        }
        unknown |= v.iter().any(|(i, share)| *share > 0.0 && gpus[*i].watts.is_none());
        (v, unknown)
    };
    let used: Vec<_> = processes.iter().map(uses).collect();
    let mut busy = vec![0.0f32; gpus.len()];
    for (i, share) in used.iter().flat_map(|u| &u.0) {
        busy[*i] += share;
    }
    for (p, (v, unknown)) in processes.iter_mut().zip(used) {
        // Programs that share a card's time can add up to more than all of it.
        let watts = v.iter().map(|(i, share)| gpus[*i].watts.unwrap_or(0.0) * share / busy[*i].max(100.0)).sum::<f32>();
        p.power = Some(Power { cpu: cpu_watts * p.cycle_pct.unwrap_or(p.cpu_pct) / 100.0, gpu: (!unknown).then_some(watts) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::gpu::GpuDevice;
    use crate::collect::process::{ProcessTracker, SampleOpts};

    fn gpu(vendor: GpuVendor, slot: &str, watts: Option<f32>) -> GpuState {
        let d = GpuDevice { device_dir: "/nonexistent".into(), vendor, name: "g".into(), driver: String::new(), pci_slot: slot.into(), name_pending: false };
        let mut g = GpuState::new(0, &d);
        g.watts = watts;
        g
    }

    /// Two real processes (this one and init) with made-up use.
    fn two(a: f32, b: f32) -> Vec<ProcessInfo> {
        let mut t = ProcessTracker::default();
        let mut s = t.sample_all(Path::new("/proc"), SampleOpts::default());
        s.retain(|s| s.pid == 1 || s.pid == std::process::id() as i32);
        let mut p = t.update(s, Instant::now(), None, 1);
        p.sort_by_key(|p| p.pid());
        assert_eq!(p.len(), 2);
        (p[0].cycle_pct, p[1].cycle_pct) = (Some(a), Some(b));
        p
    }

    #[test]
    fn processor_watts_from_the_helper() {
        assert_eq!(parse("# linuxtm-netd power 1\nt 1500\ncpu 12.5\n"), Some((1500, 12.5)));
        assert_eq!(parse("t 1500\n"), None);
        let mut t = PowerTracker::default();
        t.add(Some((1000, 50.0)));
        assert_eq!(t.cpu_watts, None, "one reading says nothing");
        t.add(Some((3000, 130.0)));
        assert_eq!(t.cpu_watts, Some(40.0));
        t.add(Some((3000, 130.0)));
        assert_eq!(t.cpu_watts, Some(40.0));
        t.add(Some((10, 0.0)));
        assert_eq!(t.cpu_watts, None, "helper restarted");
        t.add(None);
        assert_eq!((t.cpu_watts, t.prev), (None, None));
    }

    #[test]
    fn reads_an_open_meter_without_the_helper() {
        let d = tempfile::tempdir().unwrap();
        let (file, zone) = (d.path().join("power"), d.path().join("intel-rapl:0"));
        std::fs::create_dir(&zone).unwrap();
        std::fs::write(zone.join("name"), "package-0\n").unwrap();
        std::fs::write(zone.join("max_energy_range_uj"), "65532610987\n").unwrap();
        let mut t = PowerTracker::default();
        let mut look = |uj: u64| {
            std::fs::write(zone.join("energy_uj"), uj.to_string()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            t.update(&file, d.path(), &mut [], &[], None, true);
            t.cpu_watts
        };
        assert_eq!((look(0), look(1_000_000)), (None, None), "one reading says nothing");
        // 1 J in 20 ms or a little more.
        assert!(look(2_000_000).is_some_and(|w| w > 1.0 && w <= 50.0));
        std::fs::write(&file, "t 1000\ncpu 50.0\n").unwrap();
        assert_eq!(look(3_000_000), None, "the helper counts from another start");
        std::fs::write(&file, "t 3000\ncpu 130.0\n").unwrap();
        assert_eq!(look(4_000_000), Some(40.0));
    }

    #[test]
    fn splits_by_use() {
        let mut p = two(50.0, 10.0);
        split(&mut p, None, &[], None);
        assert!(p.iter().all(|p| p.power.is_none()), "no guess without a measurement");

        let nv = gpu(GpuVendor::Nvidia, "0000:01:00.0", Some(200.0));
        let amd = gpu(GpuVendor::Amd, "0000:03:00.0", Some(80.0));
        let pmon = HashMap::from([(p[0].pid(), PmonRow { sm: 25.0, ..Default::default() })]);
        p[1].gpu_pdev = Some("0000:03:00.0".into());
        p[1].gpu_engines = vec![("Video Decode", 90.0), ("3D", 50.0)];
        split(&mut p, Some(60.0), &[nv.clone(), amd.clone()], Some(&pmon));
        assert_eq!(p[0].power, Some(Power { cpu: 30.0, gpu: Some(50.0) }));
        assert_eq!(p[1].power, Some(Power { cpu: 6.0, gpu: Some(40.0) }));

        // Two cards: NVIDIA does not say which one a process uses.
        split(&mut p, Some(60.0), &[nv.clone(), nv, amd], Some(&pmon));
        assert_eq!(p[0].power, Some(Power { cpu: 30.0, gpu: None }));
        assert_eq!(p[0].power.unwrap().add(p[1].power.unwrap()).total(), 36.0);
    }

    #[test]
    fn a_shared_card_is_not_charged_twice() {
        let mut p = two(0.0, 0.0);
        let pmon = p.iter().map(|p| (p.pid(), PmonRow { sm: 100.0, ..Default::default() })).collect();
        split(&mut p, Some(60.0), &[gpu(GpuVendor::Nvidia, "0000:01:00.0", Some(200.0))], Some(&pmon));
        assert_eq!(p.iter().map(|p| p.power.unwrap().total()).sum::<f32>(), 200.0);
    }

    #[test]
    fn average_follows_slowly() {
        let mut t = PowerTracker::default();
        let mut p = two(0.0, 0.0);
        let mut run = |watts: f32, secs: f32| {
            p[0].power = Some(Power { cpu: watts, gpu: Some(0.0) });
            t.average(&mut p, secs);
            p[0].power_avg.unwrap()
        };
        assert_eq!(run(10.0, 0.0), 10.0);
        assert_eq!(run(50.0, 0.0), 10.0, "not watching");
        assert!(run(0.0, 9.0) < 1.1, "a first spike does not stay");
        for _ in 0..600 {
            run(20.0, 1.0);
        }
        assert!((run(20.0, 1.0) - 20.0).abs() < 0.2);
        assert!((run(0.0, 120.0) - 7.36).abs() < 0.1, "then it follows slowly");
    }
}
