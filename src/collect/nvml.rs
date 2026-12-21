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
}

/// Load NVML; None without the NVIDIA driver or when init fails.
pub fn open() -> Option<NvmlSource> {
    let nvml = Nvml::builder().lib_path(OsStr::new("libnvidia-ml.so.1")).init().or_else(|_| Nvml::init()).ok()?;
    let n = nvml.device_count().ok()? as usize;
    Some(NvmlSource { nvml, last_seen: vec![0; n] })
}

impl NvmlSource {
    /// One row per device.
    pub fn rows(&self) -> Vec<NvidiaRow> {
        let driver = self.nvml.sys_driver_version().unwrap_or_default();
        (0..self.last_seen.len() as u32)
            .filter_map(|i| {
                let d = self.nvml.device_by_index(i).ok()?;
                let mem = d.memory_info().ok();
                Some(NvidiaRow {
                    name: d.name().unwrap_or_default(),
                    util: d.utilization_rates().map(|u| u.gpu as f32).unwrap_or(0.0),
                    mem_used: mem.as_ref().map_or(0, |m| m.used),
                    mem_total: mem.as_ref().map_or(0, |m| m.total),
                    temp: d.temperature(TemperatureSensor::Gpu).ok().map(|t| t as f32),
                    driver: driver.clone(),
                    bus_id: d.pci_info().map(|p| p.bus_id.to_lowercase()).unwrap_or_default(),
                })
            })
            .collect()
    }

    /// Per-process GPU use summed over all devices.
    pub fn processes(&mut self) -> HashMap<i32, PmonRow> {
        let mut samples = Vec::new();
        let mut mem = Vec::new();
        for (i, last) in self.last_seen.iter_mut().enumerate() {
            let Ok(d) = self.nvml.device_by_index(i as u32) else { continue };
            // NotFound means no new samples since `last`; any error counts as none.
            for s in d.process_utilization_stats(*last).unwrap_or_default() {
                *last = (*last).max(s.timestamp);
                samples.push((s.pid, s.timestamp, s.sm_util, s.enc_util, s.dec_util));
            }
            for p in d.running_graphics_processes().unwrap_or_default().into_iter().chain(d.running_compute_processes().unwrap_or_default()) {
                if let UsedGpuMemory::Used(b) = p.used_gpu_memory {
                    mem.push((p.pid, b));
                }
            }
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
