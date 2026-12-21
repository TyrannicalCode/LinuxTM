use super::history::Ring;
use crate::parse::proc::MemInfo;

#[derive(Clone, Debug, Default)]
pub struct MemState {
    pub info: MemInfo,
    pub used: Ring,
    pub swap_used: Ring,
}

impl MemState {
    pub fn in_use(&self) -> u64 {
        self.info.total.saturating_sub(self.info.available)
    }
    pub fn standby(&self) -> u64 {
        // Page cache that could be reclaimed.
        (self.info.cached + self.info.buffers + self.info.slab_reclaimable)
            .saturating_sub(self.info.dirty + self.info.shmem)
            .min(self.info.available.saturating_sub(self.info.free))
    }
    pub fn modified(&self) -> u64 {
        self.info.dirty + self.info.writeback
    }
    pub fn swap_in_use(&self) -> u64 {
        self.info.swap_total.saturating_sub(self.info.swap_free)
    }
    pub fn update(&mut self, info: MemInfo) {
        let pct = |a: u64, b: u64| if b == 0 { 0.0 } else { (a as f64 / b as f64 * 100.0) as f32 };
        self.info = info;
        self.used.push(pct(self.in_use(), self.info.total));
        self.swap_used.push(pct(self.swap_in_use(), self.info.swap_total));
    }
}
