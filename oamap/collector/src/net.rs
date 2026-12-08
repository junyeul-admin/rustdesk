use std::{
    collections::HashMap,
    fs,
    net::{Ipv4Addr, UdpSocket},
};

/// Hosts of one subnet are scanned only up to this prefix; a wider LAN is cut to the /22
/// around our own address so one run stays within a few minutes on a small router.
pub const WIDEST_PREFIX: u8 = 22;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subnet {
    pub network: Ipv4Addr,
    pub prefix: u8,
}

impl Subnet {
    pub fn parse(s: &str) -> Option<Subnet> {
        let (ip, prefix) = s.trim().split_once('/')?;
        let ip: Ipv4Addr = ip.parse().ok()?;
        let prefix: u8 = prefix.parse().ok()?;
        if prefix > 32 {
            return None;
        }
        Some(Subnet::containing(ip, prefix))
    }

    pub fn containing(ip: Ipv4Addr, prefix: u8) -> Subnet {
        let mask = mask(prefix);
        Subnet {
            network: Ipv4Addr::from(u32::from(ip) & mask),
            prefix,
        }
    }

    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & mask(self.prefix) == u32::from(self.network)
    }

    /// Usable host addresses (network and broadcast left out below /31).
    pub fn hosts(&self) -> Vec<Ipv4Addr> {
        let base = u32::from(self.network);
        let size = 1u64 << (32 - self.prefix as u32);
        if size <= 2 {
            return (0..size as u32).map(|i| Ipv4Addr::from(base + i)).collect();
        }
        (1..size as u32 - 1)
            .map(|i| Ipv4Addr::from(base + i))
            .collect()
    }

    /// The same LAN, cut down to `WIDEST_PREFIX` around `own` when it is wider.
    pub fn limited_around(&self, own: Ipv4Addr) -> Subnet {
        if self.prefix >= WIDEST_PREFIX {
            *self
        } else {
            Subnet::containing(own, WIDEST_PREFIX)
        }
    }
}

impl std::fmt::Display for Subnet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

fn mask(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix as u32)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub iface: String,
    pub dest: Ipv4Addr,
    pub gateway: Ipv4Addr,
    pub prefix: u8,
}

/// `/proc/net/route` keeps addresses as little-endian hex.
fn proc_hex_ip(s: &str) -> Option<Ipv4Addr> {
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Ipv4Addr::from(v.swap_bytes()))
}

pub fn parse_routes(text: &str) -> Vec<Route> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 8 {
            continue;
        }
        let (Some(dest), Some(gateway), Some(mask)) =
            (proc_hex_ip(f[1]), proc_hex_ip(f[2]), proc_hex_ip(f[7]))
        else {
            continue;
        };
        let m = u32::from(mask);
        if m.leading_ones() + m.trailing_zeros() != 32 {
            continue;
        }
        out.push(Route {
            iface: f[0].to_string(),
            dest,
            gateway,
            prefix: m.leading_ones() as u8,
        });
    }
    out
}

/// Our address on the way out: a UDP "connect" sends nothing but makes the kernel pick
/// the source address of the default route.
pub fn outbound_ip() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:9").ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

pub struct Lan {
    pub own_ip: Ipv4Addr,
    pub iface: String,
    pub gateway: Option<Ipv4Addr>,
    pub subnet: Subnet,
}

/// The network the collector was plugged into: the subnet of the default route's
/// interface (on a router that is the WAN side, i.e. the customer's LAN).
pub fn detect_lan_from(routes: &[Route], own_ip: Ipv4Addr) -> Option<Lan> {
    let default = routes.iter().find(|r| r.prefix == 0);
    let iface = default.map(|r| r.iface.as_str());
    let connected = routes
        .iter()
        .filter(|r| r.prefix > 0 && r.gateway.is_unspecified())
        .filter(|r| Subnet::containing(r.dest, r.prefix).contains(own_ip))
        .filter(|r| iface.map_or(true, |i| r.iface == i))
        .max_by_key(|r| r.prefix)?;
    Some(Lan {
        own_ip,
        iface: connected.iface.clone(),
        gateway: default.map(|r| r.gateway).filter(|g| !g.is_unspecified()),
        subnet: Subnet::containing(connected.dest, connected.prefix),
    })
}

pub fn detect_lan() -> Option<Lan> {
    let routes = parse_routes(&fs::read_to_string("/proc/net/route").ok()?);
    detect_lan_from(&routes, outbound_ip()?)
}

/// IP -> MAC for complete entries of `/proc/net/arp`.
pub fn parse_arp(text: &str) -> HashMap<Ipv4Addr, String> {
    let mut out = HashMap::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 4 {
            continue;
        }
        let complete = u32::from_str_radix(f[2].trim_start_matches("0x"), 16)
            .map_or(false, |flags| flags & 0x2 != 0);
        if !complete || f[3] == "00:00:00:00:00:00" {
            continue;
        }
        if let Ok(ip) = f[0].parse() {
            out.insert(ip, f[3].to_ascii_lowercase());
        }
    }
    out
}

pub fn read_arp() -> HashMap<Ipv4Addr, String> {
    fs::read_to_string("/proc/net/arp")
        .map(|t| parse_arp(&t))
        .unwrap_or_default()
}

/// Phones and laptops on Wi-Fi often use a random MAC per network; the "locally
/// administered" bit tells the receiver not to treat it as a stable identity.
pub fn mac_is_random(mac: &str) -> bool {
    mac.get(0..2)
        .and_then(|b| u8::from_str_radix(b, 16).ok())
        .map_or(false, |b| b & 0x02 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTE: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
eth1\t00000000\t0101A8C0\t0003\t0\t0\t0\t00000000\t0\t0\t0
br-lan\t0008A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0
eth1\t0001A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0
";

    #[test]
    fn lan_is_the_default_route_side() {
        let routes = parse_routes(ROUTE);
        let lan = detect_lan_from(&routes, "192.168.1.57".parse().unwrap()).unwrap();
        assert_eq!(lan.iface, "eth1");
        assert_eq!(lan.subnet.to_string(), "192.168.1.0/24");
        assert_eq!(lan.gateway, Some("192.168.1.1".parse().unwrap()));
    }

    #[test]
    fn hosts_and_limit() {
        let s = Subnet::parse("10.0.0.0/24").unwrap();
        let h = s.hosts();
        assert_eq!(h.len(), 254);
        assert_eq!(h[0].to_string(), "10.0.0.1");
        let wide = Subnet::parse("10.0.0.0/16").unwrap();
        let cut = wide.limited_around("10.0.9.5".parse().unwrap());
        assert_eq!(cut.to_string(), "10.0.8.0/22");
        assert_eq!(cut.hosts().len(), 1022);
    }

    #[test]
    fn arp_complete_only() {
        let t = "IP address       HW type     Flags       HW address            Mask     Device
192.168.1.1      0x1         0x2         AA:bb:cc:00:11:22     *        eth1
192.168.1.9      0x1         0x0         00:00:00:00:00:00     *        eth1
";
        let m = parse_arp(t);
        assert_eq!(m.len(), 1);
        assert_eq!(m[&"192.168.1.1".parse().unwrap()], "aa:bb:cc:00:11:22");
        assert!(mac_is_random("da:00:00:00:00:01"));
        assert!(!mac_is_random("00:1b:63:00:00:01"));
    }
}
