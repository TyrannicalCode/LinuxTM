use super::history::Ring;
use crate::parse::sys::{self as ps, NetDev};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetKind {
    Ethernet,
    WiFi,
    Other,
}

impl NetKind {
    pub fn label(self) -> &'static str {
        match self {
            NetKind::Ethernet => "Ethernet",
            NetKind::WiFi => "Wi-Fi",
            NetKind::Other => "Network",
        }
    }
}

#[derive(Clone, Debug)]
pub struct NetState {
    pub name: String,
    pub kind: NetKind,
    pub driver: String,
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
    pub link_mbps: Option<u32>,
    pub up: bool,
    pub ssid: Option<String>,
    pub send: Ring,
    pub recv: Ring,
    pub total_sent: u64,
    pub total_recv: u64,
}

fn rd(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

#[derive(Default)]
pub struct NetTracker {
    prev: HashMap<String, NetDev>,
    pub nets: Vec<NetState>,
    age: u32,
}

impl NetTracker {
    pub fn update(&mut self, dev: &str, dt: Duration, ssid: Option<&str>) {
        let cur: Vec<NetDev> = ps::parse_net_dev(dev);
        let refresh = self.age == 0;
        self.age = (self.age + 1) % 5;
        let addrs = if refresh { crate::sys::interface_addresses() } else { Vec::new() };
        let secs = dt.as_secs_f64().max(1e-3) as f32;
        let mut next = Vec::new();
        for c in &cur {
            if c.name == "lo" {
                continue;
            }
            let sys = Path::new("/sys/class/net").join(&c.name);
            let physical = sys.join("device").exists();
            let up = rd(sys.join("operstate")) == "up";
            if !physical && !(up && c.rx_bytes + c.tx_bytes > 0) {
                continue;
            }
            let kind = if sys.join("wireless").exists() || sys.join("phy80211").exists() {
                NetKind::WiFi
            } else if rd(sys.join("type")) == "1" && physical {
                NetKind::Ethernet
            } else {
                NetKind::Other
            };
            let mut st = self.nets.iter().find(|n| n.name == c.name).cloned().unwrap_or(NetState {
                name: c.name.clone(),
                kind,
                driver: String::new(),
                ipv4: vec![],
                ipv6: vec![],
                link_mbps: None,
                up,
                ssid: None,
                send: Ring::default(),
                recv: Ring::default(),
                total_sent: 0,
                total_recv: 0,
            });
            st.kind = kind;
            st.up = up;
            if refresh {
                st.ipv4 = addrs.iter().filter(|a| a.0 == c.name && !a.2).map(|a| a.1.clone()).collect();
                st.ipv6 = addrs.iter().filter(|a| a.0 == c.name && a.2).map(|a| a.1.clone()).collect();
                st.link_mbps = rd(sys.join("speed")).parse::<i64>().ok().filter(|v| *v > 0).map(|v| v as u32);
                st.driver = std::fs::read_link(sys.join("device/driver"))
                    .ok()
                    .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
                    .unwrap_or_default();
            }
            if kind == NetKind::WiFi {
                st.ssid = ssid.map(str::to_string);
            }
            if let Some(p) = self.prev.get(&c.name) {
                st.send.push(c.tx_bytes.saturating_sub(p.tx_bytes) as f32 / secs);
                st.recv.push(c.rx_bytes.saturating_sub(p.rx_bytes) as f32 / secs);
            }
            st.total_sent = c.tx_bytes;
            st.total_recv = c.rx_bytes;
            next.push(st);
        }
        self.nets = next;
        self.prev = cur.into_iter().map(|d| (d.name.clone(), d)).collect();
    }
}
