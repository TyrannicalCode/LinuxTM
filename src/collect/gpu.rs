use std::collections::HashMap;
use super::history::Ring;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

#[derive(Clone, Debug)]
pub struct GpuDevice {
    pub device_dir: PathBuf,
    pub vendor: GpuVendor,
    pub name: String,
    pub driver: String,
    pub pci_slot: String,
    /// The GPU was asleep at detection, so `name` is generic until it wakes (lspci would wake it).
    pub name_pending: bool,
}

#[derive(Clone, Debug)]
pub struct GpuState {
    pub name: String,
    /// `name` is generic; `lspci` is asked once the GPU is awake.
    pub name_pending: bool,
    pub vendor: GpuVendor,
    pub driver: String,
    pub driver_version: String,
    pub util: Ring,
    pub mem: Ring,
    pub mem_used: u64,
    pub mem_total: u64,
    pub shared_used: Option<u64>,
    pub temp_c: Option<f32>,
    /// Power draw of a graphics card. None for built-in graphics (part of the CPU's power) and when not reported.
    pub watts: Option<f32>,
    /// Last energy reading (µJ), for drivers that report energy instead of power.
    energy: Option<(u64, Instant)>,
    pub pci_slot: String,
    /// Engine utilisation history (label, ring). 3D, Copy, Video Encode and Video Decode always
    /// exist; other engines appear when a process uses them.
    pub engines: Vec<(&'static str, Ring)>,
    pub shared_ring: Ring,
    pub shared_total: Option<u64>,
    pub driver_date: Option<String>,
    pub gl_version: Option<String>,
    pub vulkan_version: Option<String>,
}

pub const DEFAULT_ENGINES: [&str; 4] = ["3D", "Copy", "Video Encode", "Video Decode"];

/// Build date at the end of /proc/driver/nvidia/version's first line, e.g.
/// "... Kernel Module  550.120  Fri Sep 13 10:10:01 UTC 2024" -> "13 Sep 2024".
pub fn parse_nvidia_driver_date(s: &str) -> Option<String> {
    let l = s.lines().next()?;
    let t: Vec<&str> = l.split_whitespace().collect();
    if t.len() < 6 {
        return None;
    }
    let year = t[t.len() - 1];
    let mon = t[t.len() - 5];
    let day = t[t.len() - 4];
    (year.len() == 4 && year.chars().all(|c| c.is_ascii_digit()) && day.chars().all(|c| c.is_ascii_digit())).then(|| format!("{day} {mon} {year}"))
}

/// Driver date: NVIDIA's build date, else the date the kernel module file was installed.
pub fn driver_date(driver: &str) -> Option<String> {
    if driver == "nvidia" {
        if let Some(d) = std::fs::read_to_string("/proc/driver/nvidia/version").ok().and_then(|s| parse_nvidia_driver_date(&s)) {
            return Some(d);
        }
    }
    let file = crate::util::run_capture("modinfo", &["-n", driver])?;
    let m = std::fs::metadata(file.trim()).ok()?.modified().ok()?;
    let secs = m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some(crate::util::fmt_unix_local(secs).split(' ').next()?.to_string())
}

/// "OpenGL core profile version string: 4.6 (Core Profile) Mesa 24.0.5" (preferred) or
/// "OpenGL version string: ..." from `glxinfo -B`.
pub fn parse_glxinfo_version(s: &str) -> Option<String> {
    let find = |k: &str| s.lines().find_map(|l| l.trim().strip_prefix(k).map(|v| v.trim().to_string()));
    find("OpenGL core profile version string:").or_else(|| find("OpenGL version string:"))
}

/// `vulkaninfo --summary`: first "apiVersion = 1.3.280" (some versions print "apiVersion  = 4206847 (1.3.255)").
pub fn parse_vulkan_version(s: &str) -> Option<String> {
    s.lines().find_map(|l| {
        let v = l.trim().strip_prefix("apiVersion")?.trim().strip_prefix('=')?.trim();
        Some(match v.split_once('(') {
            Some((_, inner)) => inner.trim_end_matches(')').to_string(),
            None => v.to_string(),
        })
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct NvidiaRow {
    pub name: String,
    pub util: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub temp: Option<f32>,
    pub driver: String,
    pub bus_id: String,
    /// Power draw of the whole card; None when it reports none.
    pub watts: Option<f32>,
}

/// `nvidia-smi --query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,driver_version,pci.bus_id,power.draw --format=csv,noheader,nounits`
pub fn parse_nvidia_smi(s: &str) -> Vec<NvidiaRow> {
    s.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(',').map(str::trim).collect();
            if f.len() < 6 {
                return None;
            }
            let mib = |v: &str| v.parse::<u64>().unwrap_or(0) * 1024 * 1024;
            Some(NvidiaRow {
                name: f[0].to_string(),
                util: f[1].parse().unwrap_or(0.0),
                mem_used: mib(f[2]),
                mem_total: mib(f[3]),
                temp: f[4].parse().ok(),
                driver: f[5].to_string(),
                bus_id: f.get(6).map(|s| s.to_lowercase()).unwrap_or_default(),
                watts: f.get(7).and_then(|v| v.parse().ok()),
            })
        })
        .collect()
}

/// Map a DRM engine name to the label the GPU columns and graphs show.
pub fn engine_label(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    let n = n.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_' || c == '-');
    match n {
        "gfx" | "render" | "graphics" | "rcs" | "3d" => "3D",
        "compute" | "ccs" | "comp" => "Compute",
        "video-enhance" | "vecs" | "vpe" => "Video Processing",
        "copy" | "dma" | "sdma" | "blt" | "bcs" => "Copy",
        "jpeg" | "jpg" => "JPEG",
        _ if n.starts_with("enc") || n == "vcn_enc" => "Video Encode",
        _ if n.starts_with("dec") || n == "video" || n == "vcs" || n.starts_with("vcn") || n.starts_with("uvd") => "Video Decode",
        _ => "Other",
    }
}

/// One process in `nvidia-smi pmon -c 1 -s um` output.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PmonRow {
    pub sm: f32,
    pub enc: f32,
    pub dec: f32,
    /// Frame buffer (dedicated) memory in bytes.
    pub fb: u64,
}

/// Parse `nvidia-smi pmon` output, summing a process's graphics and compute contexts and all
/// GPUs. Returns None when the output has no pmon header (no process monitoring).
pub fn parse_nvidia_pmon(s: &str) -> Option<HashMap<i32, PmonRow>> {
    let mut cols: Option<Vec<String>> = None;
    let mut out: HashMap<i32, PmonRow> = HashMap::new();
    for l in s.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.first() == Some(&"#") {
            if cols.is_none() && f.contains(&"pid") {
                cols = Some(f.iter().skip(1).map(|c| c.to_string()).collect());
            }
            continue;
        }
        let Some(c) = &cols else { continue };
        let get = |name: &str| c.iter().position(|x| x == name).and_then(|i| f.get(i)).copied();
        let Some(pid) = get("pid").and_then(|v| v.parse::<i32>().ok()) else { continue };
        let num = |name: &str| get(name).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        let e = out.entry(pid).or_default();
        e.sm = (e.sm + num("sm")).min(100.0);
        e.enc = (e.enc + num("enc")).min(100.0);
        e.dec = (e.dec + num("dec")).min(100.0);
        e.fb += (num("fb") as u64) * 1024 * 1024;
    }
    cols.map(|_| out)
}

/// Per pid, the (sm, enc, dec) % of its newest sample. Input: (pid, timestamp in µs, sm, enc, dec).
pub fn latest_per_pid(samples: &[(u32, u64, u32, u32, u32)]) -> HashMap<u32, (u32, u32, u32)> {
    let mut best: HashMap<u32, (u64, (u32, u32, u32))> = HashMap::new();
    for &(pid, ts, sm, enc, dec) in samples {
        let e = best.entry(pid).or_insert((ts, (sm, enc, dec)));
        if ts > e.0 {
            *e = (ts, (sm, enc, dec));
        }
    }
    best.into_iter().map(|(pid, (_, v))| (pid, v)).collect()
}

/// Combine NVML per-process utilization with per-process memory (bytes, summed per pid).
pub fn merge_nv_processes(util: &HashMap<u32, (u32, u32, u32)>, mem: &[(u32, u64)]) -> HashMap<i32, PmonRow> {
    let mut out: HashMap<i32, PmonRow> = HashMap::new();
    for (&pid, &(sm, enc, dec)) in util {
        let e = out.entry(pid as i32).or_default();
        e.sm = sm.min(100) as f32;
        e.enc = enc.min(100) as f32;
        e.dec = dec.min(100) as f32;
    }
    for &(pid, b) in mem {
        out.entry(pid as i32).or_default().fb += b;
    }
    out
}

/// The PCI device is runtime-suspended (reading its sensors would wake it up).
pub fn runtime_suspended(pci_dev_dir: &Path) -> bool {
    std::fs::read_to_string(pci_dev_dir.join("power/runtime_status")).is_ok_and(|s| s.trim() == "suspended")
}

fn rd(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// "Vendor Device" from `lspci -mm` for a PCI slot.
pub fn lspci_name(slot: &str) -> Option<String> {
    let s = crate::util::run_capture("lspci", &["-mm", "-s", slot])?;
    let q: Vec<&str> = s.split('"').collect();
    // "slot" "class" "vendor" "device" ...
    Some(format!("{} {}", q.get(5)?, q.get(7)?))
}

/// Detect the GPUs. A runtime-suspended one is not named by `lspci` (reading its config space
/// resumes a D3cold device): it gets a generic name with `name_pending`.
pub fn detect_gpus(sys_root: &Path) -> Vec<GpuDevice> {
    let drm = sys_root.join("class/drm");
    let Ok(rdir) = std::fs::read_dir(&drm) else { return vec![] };
    let mut cards: Vec<String> = rdir
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("card") && n[4..].chars().all(|c| c.is_ascii_digit()) && n.len() > 4)
        .collect();
    cards.sort();
    let mut out = Vec::new();
    for card in cards {
        let dev = drm.join(&card).join("device");
        let vendor = match rd(dev.join("vendor")).as_str() {
            "0x10de" => GpuVendor::Nvidia,
            "0x1002" => GpuVendor::Amd,
            "0x8086" => GpuVendor::Intel,
            "" => continue,
            _ => GpuVendor::Other,
        };
        let driver = std::fs::read_link(dev.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let pci_slot = std::fs::canonicalize(&dev)
            .ok()
            .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let name_pending = runtime_suspended(&dev);
        let name = (!name_pending)
            .then(|| lspci_name(&pci_slot))
            .flatten()
            .unwrap_or_else(|| {
                match vendor {
                    GpuVendor::Nvidia => "NVIDIA GPU",
                    GpuVendor::Amd => "AMD GPU",
                    GpuVendor::Intel => "Intel Graphics",
                    GpuVendor::Other => "GPU",
                }
                .to_string()
            });
        out.push(GpuDevice { device_dir: dev, vendor, name, driver, pci_slot, name_pending });
    }
    out
}

/// Power draw of a graphics card from its hwmon directory: amdgpu reports power (µW), i915 and xe energy (µJ).
/// Built-in AMD graphics report the power of the whole processor there; they have no power limit
/// (`power1_cap`), or one labelled "slowPPT", and are left out.
fn hwmon_watts(dir: &Path, last: &mut Option<(u64, Instant)>) -> Option<f32> {
    let num = |n: &str| rd(dir.join(n)).parse::<u64>().ok();
    if let Some(uw) = num("power1_average").or_else(|| num("power1_input")) {
        let card = dir.join("power1_cap").exists() && rd(dir.join("power1_label")) != "slowPPT";
        return card.then_some(uw as f32 / 1e6);
    }
    let now = (num("energy1_input").or_else(|| num("energy2_input"))?, Instant::now());
    let (uj, at) = last.replace(now)?;
    let secs = (now.1 - at).as_secs_f64();
    (now.0 >= uj && secs > 0.0).then(|| ((now.0 - uj) as f64 / 1e6 / secs) as f32)
}

impl GpuState {
    pub fn new(index: usize, d: &GpuDevice) -> GpuState {
        let driver_version = rd(format!("/sys/module/{}/version", d.driver));
        let _ = index;
        GpuState {
            name: d.name.clone(),
            name_pending: d.name_pending,
            vendor: d.vendor,
            driver: d.driver.clone(),
            driver_version,
            util: Ring::default(),
            mem: Ring::default(),
            mem_used: 0,
            mem_total: 0,
            shared_used: None,
            temp_c: None,
            watts: None,
            energy: None,
            pci_slot: d.pci_slot.clone(),
            engines: DEFAULT_ENGINES.iter().map(|e| (*e, Ring::default())).collect(),
            shared_ring: Ring::default(),
            shared_total: None,
            driver_date: driver_date(&d.driver),
            gl_version: None,
            vulkan_version: None,
        }
    }

    /// Update from sysfs (AMD), NVML or nvidia-smi rows (NVIDIA) or the fdinfo sum fallback.
    /// `fdinfo_shared` (summed over the processes on this GPU) is used when the driver has no total.
    /// A runtime-suspended GPU is left asleep and shows 0%.
    pub fn update(&mut self, d: &GpuDevice, nv: &[NvidiaRow], fdinfo_util: Option<f32>, fdinfo_shared: Option<u64>) {
        let dev = &d.device_dir;
        let mut util = None;
        let slot = self.pci_slot.to_lowercase();
        // A lone NVIDIA row whose bus id does not match still belongs to the lone NVIDIA GPU, never to another vendor's.
        let row = || nv.iter().find(|r| r.bus_id.ends_with(&slot) || (d.vendor == GpuVendor::Nvidia && nv.len() == 1));
        let asleep = runtime_suspended(dev);
        if self.name_pending && !asleep {
            self.name_pending = false;
            if let Some(n) = lspci_name(&self.pci_slot) {
                self.name = n;
            }
        }
        // Not reported unless a source below says otherwise.
        self.shared_used = self.shared_used.filter(|_| asleep).map(|_| 0);
        if asleep {
            util = Some(0.0);
            self.watts = Some(0.0);
        } else if let Some(r) = row() {
            util = Some(r.util);
            self.mem_used = r.mem_used;
            self.mem_total = r.mem_total;
            self.temp_c = r.temp;
            self.watts = r.watts;
            self.driver_version = r.driver.clone();
            if self.name.ends_with("GPU") || self.name.is_empty() {
                self.name = r.name.clone();
            }
        } else {
            if let Ok(v) = rd(dev.join("gpu_busy_percent")).parse::<f32>() {
                util = Some(v);
            }
            if let Ok(v) = rd(dev.join("mem_info_vram_used")).parse() {
                self.mem_used = v;
            }
            if let Ok(v) = rd(dev.join("mem_info_vram_total")).parse() {
                self.mem_total = v;
            }
            self.shared_used = rd(dev.join("mem_info_gtt_used")).parse().ok();
            self.watts = None;
            if let Ok(h) = std::fs::read_dir(dev.join("hwmon")) {
                for e in h.flatten() {
                    self.watts = self.watts.or_else(|| hwmon_watts(&e.path(), &mut self.energy));
                    if let Ok(t) = rd(e.path().join("temp1_input")).parse::<f32>() {
                        self.temp_c = Some(t / 1000.0);
                    }
                }
            }
        }
        self.util.push(util.or(fdinfo_util).unwrap_or(0.0).clamp(0.0, 100.0));
        self.shared_used = self.shared_used.or(fdinfo_shared);
        let mp = if self.mem_total > 0 { self.mem_used as f32 / self.mem_total as f32 * 100.0 } else { 0.0 };
        self.mem.push(mp);
        if self.shared_total.is_none() {
            // Shared GPU memory can use up to half of system RAM (same rule as the classic tool).
            let mi = crate::parse::proc::parse_meminfo(&std::fs::read_to_string("/proc/meminfo").unwrap_or_default());
            self.shared_total = Some(mi.total / 2);
        }
        let st = self.shared_total.unwrap_or(0).max(1) as f32;
        self.shared_ring.push(self.shared_used.unwrap_or(0) as f32 / st * 100.0);
    }

    /// Push one sample per engine; engines absent from `vals` get 0.
    pub fn update_engines(&mut self, vals: &[(&'static str, f32)]) {
        for (label, _) in vals {
            if !self.engines.iter().any(|(l, _)| l == label) {
                self.engines.push((label, Ring::default()));
            }
        }
        for (label, ring) in &mut self.engines {
            // An empty f32 sum is -0.0, which would show as "-0%".
            let v = vals.iter().filter(|(l, _)| l == label).fold(0.0, |a, x| a + x.1).min(100.0);
            ring.push(v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_power_from_hwmon() {
        let d = tempfile::tempdir().unwrap();
        let put = |n: &str, v: &str| std::fs::write(d.path().join(n), v).unwrap();
        let mut last = None;
        assert_eq!(hwmon_watts(d.path(), &mut last), None);
        put("energy1_input", "1000000\n");
        assert_eq!(hwmon_watts(d.path(), &mut last), None, "one reading says nothing");
        let t = Instant::now().checked_sub(std::time::Duration::from_secs(2)).unwrap();
        last = Some((1_000_000, t));
        put("energy1_input", "61000000\n");
        assert!((hwmon_watts(d.path(), &mut last).unwrap() - 30.0).abs() < 0.5);
        put("power1_average", "45000000\n");
        assert_eq!(hwmon_watts(d.path(), &mut last), None, "built-in graphics");
        put("power1_cap", "200000000\n");
        assert_eq!(hwmon_watts(d.path(), &mut last), Some(45.0));
        put("power1_label", "slowPPT\n");
        assert_eq!(hwmon_watts(d.path(), &mut last), None, "built-in graphics with a limit");
    }

    #[test]
    fn latest_sample_wins() {
        let m = latest_per_pid(&[(7, 10, 5, 0, 0), (7, 20, 40, 1, 2), (8, 5, 3, 0, 0)]);
        assert_eq!(m[&7], (40, 1, 2));
        assert_eq!(m[&8], (3, 0, 0));
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn merge_sums_memory_and_caps() {
        let util = HashMap::from([(7, (150, 0, 0))]);
        let m = merge_nv_processes(&util, &[(7, 100), (7, 50), (9, 10)]);
        assert_eq!(m[&7].sm, 100.0);
        assert_eq!(m[&7].fb, 150);
        assert_eq!(m[&9].sm, 0.0);
        assert_eq!(m[&9].fb, 10);
    }

    #[test]
    fn runtime_status_suspended() {
        let d = tempfile::tempdir().unwrap();
        assert!(!runtime_suspended(d.path()));
        std::fs::create_dir(d.path().join("power")).unwrap();
        std::fs::write(d.path().join("power/runtime_status"), "suspended\n").unwrap();
        assert!(runtime_suspended(d.path()));
        std::fs::write(d.path().join("power/runtime_status"), "active\n").unwrap();
        assert!(!runtime_suspended(d.path()));
    }

    #[test]
    fn driver_info_parsers() {
        assert_eq!(
            parse_nvidia_driver_date("NVRM version: NVIDIA UNIX x86_64 Kernel Module  550.120  Fri Sep 13 10:10:01 UTC 2024\nGCC version: gcc 12\n").as_deref(),
            Some("13 Sep 2024")
        );
        assert_eq!(parse_nvidia_driver_date("garbage"), None);
        assert_eq!(parse_glxinfo_version("name of display: :0\nOpenGL version string: 4.6.0 NVIDIA 550.120\n").as_deref(), Some("4.6.0 NVIDIA 550.120"));
        assert_eq!(
            parse_glxinfo_version("OpenGL core profile version string: 4.6 (Core Profile) Mesa 24.0.5\nOpenGL version string: 4.6 (Compatibility Profile) Mesa 24.0.5\n").as_deref(),
            Some("4.6 (Core Profile) Mesa 24.0.5")
        );
        assert_eq!(parse_vulkan_version("Devices:\n\tapiVersion         = 1.3.280\n").as_deref(), Some("1.3.280"));
        assert_eq!(parse_vulkan_version("\tapiVersion  = 4206847 (1.3.255)\n").as_deref(), Some("1.3.255"));
    }

    #[test]
    fn shared_memory_from_fdinfo_or_unreported() {
        let dir = tempfile::tempdir().unwrap();
        let d = GpuDevice {
            device_dir: dir.path().to_path_buf(),
            vendor: GpuVendor::Intel,
            name: "Intel".into(),
            driver: "i915".into(),
            pci_slot: "0000:00:02.0".into(),
            name_pending: false,
        };
        let mut g = GpuState::new(0, &d);
        g.update(&d, &[], None, None);
        assert_eq!(g.shared_used, None);
        g.update(&d, &[], None, Some(1 << 30));
        assert_eq!(g.shared_used, Some(1 << 30));
        assert!(g.shared_ring.last() > 0.0);
        // The driver's own total (amdgpu) wins over the sum.
        std::fs::write(dir.path().join("mem_info_gtt_used"), "4096\n").unwrap();
        g.update(&d, &[], None, Some(1 << 30));
        assert_eq!(g.shared_used, Some(4096));
    }

    #[test]
    fn nvidia_row_only_for_awake_nvidia_gpu() {
        let dir = tempfile::tempdir().unwrap();
        let dev = |vendor, slot: &str| GpuDevice { device_dir: dir.path().join(slot), vendor, name: "x".into(), driver: "none".into(), pci_slot: slot.into(), name_pending: false };
        let row = NvidiaRow { name: "n".into(), util: 77.0, mem_used: 1, mem_total: 2, temp: None, driver: String::new(), bus_id: "00000000:99:00.0".into(), watts: Some(50.0) };
        let (intel, nvidia) = (dev(GpuVendor::Intel, "0000:00:02.0"), dev(GpuVendor::Nvidia, "0000:01:00.0"));
        let mut g = GpuState::new(0, &intel);
        g.update(&intel, std::slice::from_ref(&row), None, None);
        assert_eq!(g.util.last(), 0.0, "an NVIDIA row never fills another vendor's GPU");
        let mut g = GpuState::new(1, &nvidia);
        g.update(&nvidia, std::slice::from_ref(&row), None, None);
        assert_eq!(g.util.last(), 77.0, "a lone row belongs to the lone NVIDIA GPU");
        std::fs::create_dir_all(nvidia.device_dir.join("power")).unwrap();
        std::fs::write(nvidia.device_dir.join("power/runtime_status"), "suspended\n").unwrap();
        g.update(&nvidia, std::slice::from_ref(&row), None, None);
        assert_eq!(g.util.last(), 0.0, "a sleeping GPU shows 0%");
    }

    #[test]
    fn engine_rings_keep_defaults() {
        let d = GpuDevice { device_dir: PathBuf::new(), vendor: GpuVendor::Other, name: "x".into(), driver: "none".into(), pci_slot: String::new(), name_pending: false };
        let mut g = GpuState::new(0, &d);
        g.update_engines(&[("3D", 40.0), ("Compute", 5.0)]);
        assert_eq!(g.engines.len(), 5);
        assert_eq!(g.engines[0].1.last(), 40.0);
        assert_eq!(g.engines.iter().find(|e| e.0 == "Copy").unwrap().1.last(), 0.0);
    }

    #[test]
    fn engine_labels() {
        assert_eq!(engine_label("gfx"), "3D");
        assert_eq!(engine_label("render"), "3D");
        assert_eq!(engine_label("video-enhance"), "Video Processing");
        assert_eq!(engine_label("enc_1"), "Video Encode");
        assert_eq!(engine_label("dec"), "Video Decode");
        assert_eq!(engine_label("video"), "Video Decode");
        assert_eq!(engine_label("copy"), "Copy");
        assert_eq!(engine_label("compute"), "Compute");
    }

    #[test]
    fn parses_pmon() {
        let out = "# gpu         pid   type     sm    mem    enc    dec    jpg    ofa    command \n# Idx           #    C/G      %      %      %      %      %      %    name \n    0       1834     G     21      7      -      -      -      -    Xorg           \n    0       2950     G      -      -      -      -      -      -    cinnamon       \n    0       1834     C      5      1      -      -      -      -    Xorg           \n";
        let m = parse_nvidia_pmon(out).unwrap();
        assert_eq!(m[&1834].sm, 26.0);
        assert_eq!(m[&2950].sm, 0.0);
        // older driver: fewer columns, same order
        let old = "# gpu        pid  type    sm   mem   enc   dec   command\n# Idx          #   C/G     %     %     %     %   name\n    0       4321     G    12     3     -     -   Xorg\n";
        assert_eq!(parse_nvidia_pmon(old).unwrap()[&4321].sm, 12.0);
        let um = "# gpu         pid   type     sm    mem    enc    dec    jpg    ofa     fb   ccpm    command \n# Idx           #    C/G      %      %      %      %      %      %     MB     MB    name \n    0       1834     G     10      3      4      7      -      -    250      0    Xorg \n";
        let r = parse_nvidia_pmon(um).unwrap()[&1834];
        assert_eq!((r.sm, r.enc, r.dec, r.fb), (10.0, 4.0, 7.0, 250 * 1024 * 1024));
        // no processes running on the GPU: header only
        assert!(parse_nvidia_pmon("# gpu pid type sm mem\n# Idx # C/G % %\n    0          -     -     -     -   -\n").unwrap().is_empty());
        assert!(parse_nvidia_pmon("Failed to initialize NVML").is_none());
    }

    #[test]
    fn nvidia_smi() {
        let r = parse_nvidia_smi("NVIDIA GeForce RTX 3070, 12, 1024, 8192, 45, 560.35.03, 00000000:01:00.0\n");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].util, 12.0);
        assert_eq!(r[0].mem_used, 1024 * 1024 * 1024);
        assert_eq!(r[0].temp, Some(45.0));
        assert!(parse_nvidia_smi("").is_empty());
    }

    #[test]
    fn suspended_gpu_gets_generic_name_first() {
        let d = tempfile::tempdir().unwrap();
        let dev = d.path().join("class/drm/card0/device");
        std::fs::create_dir_all(dev.join("power")).unwrap();
        std::fs::write(dev.join("vendor"), "0x10de\n").unwrap();
        std::fs::write(dev.join("power/runtime_status"), "suspended\n").unwrap();
        let devs = detect_gpus(d.path());
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].name, "NVIDIA GPU");
        assert!(devs[0].name_pending);
        let mut g = GpuState::new(0, &devs[0]);
        assert!(g.name_pending);
        std::fs::write(dev.join("power/runtime_status"), "active\n").unwrap();
        g.update(&devs[0], &[], None, None);
        assert!(!g.name_pending);
    }

    #[test]
    fn detect_empty() {
        let d = tempfile::tempdir().unwrap();
        assert!(detect_gpus(d.path()).is_empty());
    }
}
