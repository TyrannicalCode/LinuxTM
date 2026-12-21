use super::history::Ring;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

#[derive(Clone, Debug)]
pub struct GpuDevice {
    pub card: String,
    pub device_dir: PathBuf,
    pub vendor: GpuVendor,
    pub name: String,
    pub driver: String,
    pub pci_slot: String,
}

#[derive(Clone, Debug)]
pub struct GpuState {
    pub index: usize,
    pub name: String,
    pub vendor: GpuVendor,
    pub driver: String,
    pub driver_version: String,
    pub util: Ring,
    pub mem: Ring,
    pub mem_used: u64,
    pub mem_total: u64,
    pub shared_used: Option<u64>,
    pub temp_c: Option<f32>,
    pub pci_slot: String,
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
}

/// `nvidia-smi --query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,driver_version,pci.bus_id --format=csv,noheader,nounits`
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
            })
        })
        .collect()
}

fn rd(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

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
        let name = crate::util::run_capture("lspci", &["-mm", "-s", &pci_slot])
            .and_then(|s| {
                let q: Vec<&str> = s.split('"').collect();
                // "slot" "class" "vendor" "device" ...
                Some(format!("{} {}", q.get(5)?, q.get(7)?))
            })
            .unwrap_or_else(|| {
                match vendor {
                    GpuVendor::Nvidia => "NVIDIA GPU",
                    GpuVendor::Amd => "AMD GPU",
                    GpuVendor::Intel => "Intel Graphics",
                    GpuVendor::Other => "GPU",
                }
                .to_string()
            });
        out.push(GpuDevice { card, device_dir: dev, vendor, name, driver, pci_slot });
    }
    out
}

impl GpuState {
    pub fn new(index: usize, d: &GpuDevice) -> GpuState {
        let driver_version = rd(format!("/sys/module/{}/version", d.driver));
        GpuState {
            index,
            name: d.name.clone(),
            vendor: d.vendor,
            driver: d.driver.clone(),
            driver_version,
            util: Ring::default(),
            mem: Ring::default(),
            mem_used: 0,
            mem_total: 0,
            shared_used: None,
            temp_c: None,
            pci_slot: d.pci_slot.clone(),
        }
    }

    /// Update from sysfs (AMD), nvidia-smi rows (NVIDIA) or the fdinfo sum fallback.
    pub fn update(&mut self, d: &GpuDevice, nv: &[NvidiaRow], fdinfo_util: Option<f32>) {
        let dev = &d.device_dir;
        let mut util = None;
        if let Some(r) = nv.iter().find(|r| r.bus_id.ends_with(&self.pci_slot.to_lowercase()) || nv.len() == 1) {
            util = Some(r.util);
            self.mem_used = r.mem_used;
            self.mem_total = r.mem_total;
            self.temp_c = r.temp;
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
            if let Ok(h) = std::fs::read_dir(dev.join("hwmon")) {
                for e in h.flatten() {
                    if let Ok(t) = rd(e.path().join("temp1_input")).parse::<f32>() {
                        self.temp_c = Some(t / 1000.0);
                    }
                }
            }
        }
        self.util.push(util.or(fdinfo_util).unwrap_or(0.0).clamp(0.0, 100.0));
        let mp = if self.mem_total > 0 { self.mem_used as f32 / self.mem_total as f32 * 100.0 } else { 0.0 };
        self.mem.push(mp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn detect_empty() {
        let d = tempfile::tempdir().unwrap();
        assert!(detect_gpus(d.path()).is_empty());
    }
}
