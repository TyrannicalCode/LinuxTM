//! Memory hardware details. The DMI and /proc/iomem parts are read by the root helper
//! (linuxtm-netd), which publishes the result in /run/linuxtm/hwinfo as `key=value` lines.
//! Shared between the app and the helper; pure functions only.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemHw {
    pub installed: u64,
    pub usable: u64,
    pub slots_total: u32,
    pub slots_used: u32,
    pub speed_mts: Option<u32>,
    pub form_factor: Option<String>,
    pub mem_type: Option<String>,
}

impl MemHw {
    /// Installed memory the OS cannot use (firmware, integrated graphics, ...).
    pub fn hardware_reserved(&self) -> Option<u64> {
        (self.installed > 0 && self.usable > 0).then(|| self.installed.saturating_sub(self.usable))
    }
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(o)?, *b.get(o + 1)?]))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*b.get(o)?, *b.get(o + 1)?, *b.get(o + 2)?, *b.get(o + 3)?]))
}

/// One SMBIOS type 17 (Memory Device) structure, raw bytes as in
/// /sys/firmware/dmi/entries/17-N/raw. Returns (size bytes, speed MT/s, form factor, type).
/// (size bytes, speed MT/s, form factor, memory type)
pub type DmiDevice = (u64, Option<u32>, Option<&'static str>, Option<&'static str>);

pub fn parse_dmi_memory_device(raw: &[u8]) -> Option<DmiDevice> {
    if raw.first() != Some(&17) {
        return None;
    }
    let len = *raw.get(1)? as usize;
    let b = &raw[..len.min(raw.len())];
    let size = match u16_at(b, 0x0C)? {
        0 | 0xFFFF => 0,
        0x7FFF => u32_at(b, 0x1C).map(|v| (v & 0x7FFF_FFFF) as u64 * 1024 * 1024).unwrap_or(0),
        v if v & 0x8000 != 0 => (v & 0x7FFF) as u64 * 1024,
        v => v as u64 * 1024 * 1024,
    };
    let form = match b.get(0x0E).copied() {
        Some(0x03) => Some("SIMM"),
        Some(0x09) => Some("DIMM"),
        Some(0x0B) => Some("Row of chips"),
        Some(0x0C) => Some("RIMM"),
        Some(0x0D) => Some("SODIMM"),
        Some(0x0F) => Some("FB-DIMM"),
        Some(0x10) => Some("Die"),
        _ => None,
    };
    let mtype = match b.get(0x12).copied() {
        Some(0x12) => Some("DDR"),
        Some(0x13) => Some("DDR2"),
        Some(0x18) => Some("DDR3"),
        Some(0x1A) => Some("DDR4"),
        Some(0x1B) => Some("LPDDR"),
        Some(0x1C) => Some("LPDDR2"),
        Some(0x1D) => Some("LPDDR3"),
        Some(0x1E) => Some("LPDDR4"),
        Some(0x22) => Some("DDR5"),
        Some(0x23) => Some("LPDDR5"),
        _ => None,
    };
    let speed_of = |o: usize, ext: usize| match u16_at(b, o) {
        Some(0) | None => None,
        Some(0xFFFF) => u32_at(b, ext).filter(|v| *v > 0),
        Some(v) => Some(v as u32),
    };
    // Configured speed (what the memory runs at) first, rated speed second.
    let speed = speed_of(0x20, 0x58).or_else(|| speed_of(0x15, 0x54));
    Some((size, speed, form, mtype))
}

/// Sum of top-level "System RAM" ranges in /proc/iomem (needs root: addresses read as 0 otherwise).
pub fn parse_iomem_system_ram(s: &str) -> u64 {
    s.lines()
        .filter(|l| !l.starts_with(' '))
        .filter_map(|l| {
            let (range, name) = l.split_once(" : ")?;
            if name.trim() != "System RAM" {
                return None;
            }
            let (a, b) = range.split_once('-')?;
            let a = u64::from_str_radix(a.trim(), 16).ok()?;
            let b = u64::from_str_radix(b.trim(), 16).ok()?;
            (b > a).then(|| b - a + 1)
        })
        .sum()
}

/// Combine all type 17 entries.
pub fn mem_hw(devices: &[Vec<u8>], iomem: &str) -> MemHw {
    let mut o = MemHw { usable: parse_iomem_system_ram(iomem), ..Default::default() };
    for d in devices {
        let Some((size, speed, form, mtype)) = parse_dmi_memory_device(d) else { continue };
        o.slots_total += 1;
        if size > 0 {
            o.slots_used += 1;
            o.installed += size;
            if o.speed_mts.is_none() {
                o.speed_mts = speed;
            }
            if o.form_factor.is_none() {
                o.form_factor = form.map(str::to_string);
            }
            if o.mem_type.is_none() {
                o.mem_type = mtype.map(str::to_string);
            }
        }
    }
    o
}

pub fn render(m: &MemHw) -> String {
    let mut s = String::from("# linuxtm hwinfo 1\n");
    s += &format!("mem_installed={}\nmem_usable={}\nmem_slots_total={}\nmem_slots_used={}\n", m.installed, m.usable, m.slots_total, m.slots_used);
    if let Some(v) = m.speed_mts {
        s += &format!("mem_speed_mts={v}\n");
    }
    if let Some(v) = &m.form_factor {
        s += &format!("mem_form_factor={v}\n");
    }
    if let Some(v) = &m.mem_type {
        s += &format!("mem_type={v}\n");
    }
    s
}

pub fn parse(s: &str) -> MemHw {
    let mut m = MemHw::default();
    for l in s.lines() {
        let Some((k, v)) = l.split_once('=') else { continue };
        match k {
            "mem_installed" => m.installed = v.parse().unwrap_or(0),
            "mem_usable" => m.usable = v.parse().unwrap_or(0),
            "mem_slots_total" => m.slots_total = v.parse().unwrap_or(0),
            "mem_slots_used" => m.slots_used = v.parse().unwrap_or(0),
            "mem_speed_mts" => m.speed_mts = v.parse().ok(),
            "mem_form_factor" => m.form_factor = Some(v.to_string()),
            "mem_type" => m.mem_type = Some(v.to_string()),
            _ => {}
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dimm(size_mb: u16, form: u8, speed: u16, conf: u16, len: u8) -> Vec<u8> {
        let mut b = vec![0u8; 0x5C];
        b[0] = 17;
        b[1] = len;
        b[0x0C..0x0E].copy_from_slice(&size_mb.to_le_bytes());
        b[0x0E] = form;
        b[0x12] = 0x1A;
        b[0x15..0x17].copy_from_slice(&speed.to_le_bytes());
        b[0x20..0x22].copy_from_slice(&conf.to_le_bytes());
        b.truncate(len as usize);
        b
    }

    #[test]
    fn dmi_smbios3_and_empty_slot() {
        let a = dimm(8192, 0x0D, 3200, 2933, 0x54);
        let (size, speed, form, t) = parse_dmi_memory_device(&a).unwrap();
        assert_eq!(size, 8 << 30);
        assert_eq!(speed, Some(2933));
        assert_eq!(form, Some("SODIMM"));
        assert_eq!(t, Some("DDR4"));
        let empty = dimm(0, 0x0D, 0, 0, 0x54);
        let m = mem_hw(&[a, empty], "00001000-0009ffff : System RAM\n00100000-1fffffff : System RAM\n  01000000-01ffffff : Kernel code\n");
        assert_eq!((m.slots_used, m.slots_total), (1, 2));
        assert_eq!(m.usable, 0x9f000 + 0x1ff00000);
        assert_eq!(m.hardware_reserved(), Some((8u64 << 30) - m.usable));
    }

    #[test]
    fn dmi_short_smbios2_entry() {
        // SMBIOS 2.3: 0x1B bytes, no configured speed / extended size
        let a = dimm(4096, 0x09, 1333, 0, 0x1B);
        let (size, speed, form, _) = parse_dmi_memory_device(&a).unwrap();
        assert_eq!(size, 4 << 30);
        assert_eq!(speed, Some(1333));
        assert_eq!(form, Some("DIMM"));
        assert!(parse_dmi_memory_device(&[16, 0x20]).is_none());
    }

    #[test]
    fn round_trip() {
        let m = MemHw { installed: 1, usable: 2, slots_total: 4, slots_used: 2, speed_mts: Some(3200), form_factor: Some("DIMM".into()), mem_type: Some("DDR4".into()) };
        assert_eq!(parse(&render(&m)), m);
    }
}
