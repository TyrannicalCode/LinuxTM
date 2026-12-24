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
    /// Wi-Fi signal strength, 0-100.
    pub signal: Option<u8>,
    /// Connection-specific DNS suffix.
    pub dns_name: Option<String>,
    pub send: Ring,
    pub recv: Ring,
    pub total_sent: u64,
    pub total_recv: u64,
}

fn rd(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Data from slower sources (nmcli, resolv.conf), gathered off the collector thread.
#[derive(Clone, Debug, Default)]
pub struct NetExtra {
    /// The network each Wi-Fi card is connected to: (SSID, signal %).
    pub wifi: HashMap<String, (String, u8)>,
    /// Per-device DNS domain from NetworkManager.
    pub domains: HashMap<String, String>,
    /// `search`/`domain` from /etc/resolv.conf.
    pub resolv_domain: Option<String>,
}

/// `nmcli -t -f active,device,ssid,signal dev wifi`: the active lines, by device. nmcli puts a backslash before
/// a colon or a backslash in a name.
pub fn parse_nmcli_wifi(s: &str) -> HashMap<String, (String, u8)> {
    let active = |l: &str| {
        let (dev, rest) = l.strip_prefix("yes:")?.split_once(':')?;
        let (ssid, signal) = rest.rsplit_once(':')?;
        let mut escaped = false;
        let plain = |c: &char| {
            escaped = *c == '\\' && !escaped;
            !escaped
        };
        Some((dev.to_string(), (ssid.chars().filter(plain).collect(), signal.trim().parse().unwrap_or(0))))
    };
    s.lines().filter_map(active).collect()
}

/// `nmcli -t -f GENERAL.DEVICE,IP4.DOMAIN dev show`
pub fn parse_nmcli_domains(s: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut dev = None;
    for l in s.lines() {
        if let Some(d) = l.strip_prefix("GENERAL.DEVICE:") {
            dev = Some(d.to_string());
        } else if let Some(v) = l.split_once(':').filter(|(k, _)| k.starts_with("IP4.DOMAIN")).map(|(_, v)| v) {
            if let (Some(d), false) = (&dev, v.is_empty()) {
                out.entry(d.clone()).or_insert_with(|| v.to_string());
            }
        }
    }
    out
}

/// The first `domain` or `search` entry of resolv.conf.
pub fn parse_resolv_domain(s: &str) -> Option<String> {
    s.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        match it.next() {
            Some("domain") | Some("search") => it.next().filter(|d| *d != ".").map(str::to_string),
            _ => None,
        }
    })
}

#[derive(Default)]
pub struct NetTracker {
    prev: HashMap<String, NetDev>,
    pub nets: Vec<NetState>,
    age: u32,
}

impl NetTracker {
    pub fn update(&mut self, dev: &str, dt: Duration, extra: &NetExtra) {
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
                signal: None,
                dns_name: None,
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
                (st.ssid, st.signal) = extra.wifi.get(&c.name).cloned().unzip();
            }
            st.dns_name = extra.domains.get(&c.name).cloned().or_else(|| extra.resolv_domain.clone()).filter(|_| up);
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

#[cfg(test)]
mod extra_tests {
    use super::*;
    #[test]
    fn nmcli_and_resolv() {
        let w = parse_nmcli_wifi("no:wlan0:Other:40\nyes:wlan0:Home\\:5G:78\nyes:wlan1:back\\\\slash:9\nno:wlan1:Home:70\n");
        assert_eq!(w, [("wlan0".into(), ("Home:5G".into(), 78)), ("wlan1".into(), ("back\\slash".into(), 9))].into());
        assert!(parse_nmcli_wifi("no:wlan0:x:1\n").is_empty());
        let d = parse_nmcli_domains("GENERAL.DEVICE:wlp2s0\nIP4.DOMAIN[1]:lan\nGENERAL.DEVICE:lo\n");
        assert_eq!(d.get("wlp2s0").map(String::as_str), Some("lan"));
        assert_eq!(parse_resolv_domain("nameserver 127.0.0.53\noptions edns0\nsearch home.arpa lan\n").as_deref(), Some("home.arpa"));
        assert_eq!(parse_resolv_domain("nameserver 1.1.1.1\n"), None);
    }
}
