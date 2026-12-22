//! NVIDIA GPUs through NVML (`libnvidia-ml`, loaded at runtime), instead of spawning `nvidia-smi`.

use super::gpu::{self, NvidiaRow, PmonRow};
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::enums::device::UsedGpuMemory;
use nvml_wrapper::Nvml;
use std::collections::HashMap;
use std::ffi::OsStr;

pub struct NvmlSource {
    nvml: Nvml,
    /// Newest process-utilization timestamp seen per device (µs), so each call returns only new samples.
    last_seen: Vec<u64>,
    /// PCI bus id per device (lowercase), read once so asleep GPUs can be skipped without touching them.
    bus_ids: Vec<String>,
}

/// Load NVML; None without the NVIDIA driver or when init fails.
pub fn open() -> Option<NvmlSource> {
    let nvml = Nvml::builder().lib_path(OsStr::new("libnvidia-ml.so.1")).init().or_else(|_| Nvml::init()).ok()?;
    let n = nvml.device_count().ok()?;
    let bus_ids = (0..n).map(|i| nvml.device_by_index(i).and_then(|d| d.pci_info()).map(|p| p.bus_id.to_lowercase()).unwrap_or_default()).collect();
    Some(NvmlSource { nvml, last_seen: vec![0; n as usize], bus_ids })
}

impl NvmlSource {
    /// One row per device whose bus id passes `awake`.
    pub fn rows(&self, awake: impl Fn(&str) -> bool) -> Vec<NvidiaRow> {
        let driver = self.nvml.sys_driver_version().unwrap_or_default();
        (0..self.bus_ids.len())
            .filter(|&i| awake(&self.bus_ids[i]))
            .filter_map(|i| {
                let d = self.nvml.device_by_index(i as u32).ok()?;
                let mem = d.memory_info().ok();
                Some(NvidiaRow {
                    name: d.name().unwrap_or_default(),
                    util: d.utilization_rates().map(|u| u.gpu as f32).unwrap_or(0.0),
                    mem_used: mem.as_ref().map_or(0, |m| m.used),
                    mem_total: mem.as_ref().map_or(0, |m| m.total),
                    temp: d.temperature(TemperatureSensor::Gpu).ok().map(|t| t as f32),
                    driver: driver.clone(),
                    bus_id: self.bus_ids[i].clone(),
                    watts: d.power_usage().ok().map(|mw| mw as f32 / 1000.0),
                })
            })
            .collect()
    }

    /// Per-process GPU use summed over the devices whose bus id passes `awake`.
    pub fn processes(&mut self, awake: impl Fn(&str) -> bool) -> HashMap<i32, PmonRow> {
        let mut samples = Vec::new();
        let mut mem = Vec::new();
        for (i, last) in self.last_seen.iter_mut().enumerate() {
            if !awake(&self.bus_ids[i]) {
                continue;
            }
            let Ok(d) = self.nvml.device_by_index(i as u32) else { continue };
            // NotFound means no new samples since `last`; any error counts as none.
            for s in d.process_utilization_stats(*last).unwrap_or_default() {
                *last = (*last).max(s.timestamp);
                samples.push((s.pid, s.timestamp, s.sm_util, s.enc_util, s.dec_util));
            }
            // A process with both a graphics and a compute context is listed twice with the same memory.
            let mut dev_mem: HashMap<u32, u64> = HashMap::new();
            for p in d.running_graphics_processes().unwrap_or_default().into_iter().chain(d.running_compute_processes().unwrap_or_default()) {
                if let UsedGpuMemory::Used(b) = p.used_gpu_memory {
                    let e = dev_mem.entry(p.pid).or_default();
                    *e = (*e).max(b);
                }
            }
            mem.extend(dev_mem);
        }
        gpu::merge_nv_processes(&gpu::latest_per_pid(&samples), &mem)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn nvml_absent_is_none() {
        if std::path::Path::new("/proc/driver/nvidia").exists() {
            return;
        }
        assert!(super::open().is_none());
    }
}
