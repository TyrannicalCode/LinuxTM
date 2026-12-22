//! Neural processing units from the kernel's compute-accelerator subsystem (/sys/class/accel).
//! intel_vpu exposes a cumulative busy time we turn into a utilisation graph; other drivers
//! (amdxdna, habanalabs, ...) are listed with their details only. Use per process comes from DRM fdinfo
//! (`process::NpuSample`): amdxdna gives time and memory, intel_vpu memory only.

use super::history::Ring;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct NpuState {
    pub name: String,
    pub driver: String,
    pub pci_slot: String,
    pub device_dir: PathBuf,
    /// None when the driver does not report busy time.
    pub util: Option<Ring>,
    last_busy_us: Option<u64>,
}

fn rd(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn display_name(driver: &str) -> String {
    match driver {
        "intel_vpu" => "Intel NPU".into(),
        "amdxdna" => "AMD NPU".into(),
        "habanalabs" => "Habana accelerator".into(),
        "qaic" => "Qualcomm AI accelerator".into(),
        d => format!("NPU ({d})"),
    }
}

pub fn detect_npus(sys_root: &Path) -> Vec<NpuState> {
    let Ok(rdir) = std::fs::read_dir(sys_root.join("class/accel")) else { return vec![] };
    let mut v: Vec<NpuState> = rdir
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("accel"))
        .filter_map(|e| {
            let dev = std::fs::canonicalize(e.path().join("device")).ok()?;
            let driver = std::fs::read_link(dev.join("driver")).ok()?.file_name()?.to_string_lossy().into_owned();
            let pci_slot = dev.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let has_busy = dev.join("npu_busy_time_us").exists();
            Some(NpuState { name: display_name(&driver), driver, pci_slot, device_dir: dev, util: has_busy.then(Ring::default), last_busy_us: None })
        })
        .collect();
    v.sort_by(|a, b| a.pci_slot.cmp(&b.pci_slot));
    v
}

/// Whether this PC has an NPU. Looked up once: they are part of the processor or a fixed card.
pub fn present() -> bool {
    static PRESENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PRESENT.get_or_init(|| !detect_npus(Path::new("/sys")).is_empty())
}

/// Utilisation % from two cumulative busy-time readings.
pub fn busy_pct(prev_us: u64, cur_us: u64, dt: Duration) -> f32 {
    let wall = dt.as_micros().max(1) as f64;
    (cur_us.saturating_sub(prev_us) as f64 / wall * 100.0).clamp(0.0, 100.0) as f32
}

impl NpuState {
    pub fn update(&mut self, dt: Duration) {
        let Some(ring) = self.util.as_mut() else { return };
        let Ok(cur) = rd(self.device_dir.join("npu_busy_time_us")).parse::<u64>() else { return };
        ring.push(self.last_busy_us.map(|p| busy_pct(p, cur, dt)).unwrap_or(0.0));
        self.last_busy_us = Some(cur);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn busy_time_to_percent() {
        assert_eq!(busy_pct(1_000, 501_000, Duration::from_secs(1)), 50.0);
        assert_eq!(busy_pct(9, 3, Duration::from_secs(1)), 0.0);
    }
    #[test]
    fn no_accel_class_means_no_npus() {
        let t = tempfile::tempdir().unwrap();
        assert!(detect_npus(t.path()).is_empty());
    }
}
