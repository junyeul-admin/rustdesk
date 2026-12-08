use std::{
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket},
    time::Duration,
};

/// Ports that tell what a device is. A refused port still proves the host is up.
pub const PORTS: &[u16] = &[
    22, 23, 80, 135, 139, 443, 445, 515, 554, 631, 3389, 5900, 8000, 8080, 8443, 9100, 21118,
];

pub enum Tcp {
    Open,
    Refused,
    Silent,
}

pub fn tcp(ip: Ipv4Addr, port: u16, timeout: Duration) -> Tcp {
    match TcpStream::connect_timeout(&SocketAddr::from((ip, port)), timeout) {
        Ok(_) => Tcp::Open,
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => Tcp::Refused,
        Err(_) => Tcp::Silent,
    }
}

fn udp_ask(ip: Ipv4Addr, port: u16, req: &[u8], timeout: Duration) -> Option<Vec<u8>> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.set_read_timeout(Some(timeout)).ok()?;
    sock.send_to(req, (ip, port)).ok()?;
    let mut buf = [0u8; 2048];
    loop {
        let (n, from) = sock.recv_from(&mut buf).ok()?;
        if from.ip() == std::net::IpAddr::V4(ip) {
            return Some(buf[..n].to_vec());
        }
    }
}

// ---- NetBIOS node status (Windows PCs, NAS, many printers) ----

#[derive(Debug, Default, PartialEq, Eq)]
pub struct NetBios {
    pub name: String,
    pub workgroup: String,
}

pub fn netbios_request(id: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(50);
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    p.push(0x20);
    // "*" padded with NULs, first-level encoded: '*'=0x2A -> "CK", 0x00 -> "AA".
    p.extend_from_slice(b"CK");
    p.extend_from_slice(&[b'A'; 30]);
    p.push(0);
    p.extend_from_slice(&[0x00, 0x21, 0x00, 0x01]);
    p
}

fn skip_dns_name(buf: &[u8], mut pos: usize) -> Option<usize> {
    loop {
        let len = *buf.get(pos)? as usize;
        if len == 0 {
            return Some(pos + 1);
        }
        if len & 0xC0 == 0xC0 {
            return Some(pos + 2);
        }
        pos += 1 + len;
    }
}

pub fn parse_netbios(buf: &[u8]) -> Option<NetBios> {
    if buf.len() < 12 || u16::from_be_bytes([buf[6], buf[7]]) == 0 {
        return None;
    }
    // Answer: name, type(2), class(2), ttl(4), rdlength(2), then the name table.
    let pos = skip_dns_name(buf, 12)? + 10;
    let count = *buf.get(pos)? as usize;
    let mut out = NetBios::default();
    for i in 0..count {
        let e = buf.get(pos + 1 + i * 18..pos + 1 + (i + 1) * 18)?;
        let name = String::from_utf8_lossy(&e[..15]).trim_end().to_string();
        let suffix = e[15];
        let group = e[16] & 0x80 != 0;
        if suffix == 0x00 && !group && out.name.is_empty() {
            out.name = name;
        } else if suffix == 0x00 && group && out.workgroup.is_empty() {
            out.workgroup = name;
        }
    }
    (!out.name.is_empty()).then_some(out)
}

pub fn netbios(ip: Ipv4Addr, timeout: Duration) -> Option<NetBios> {
    parse_netbios(&udp_ask(ip, 137, &netbios_request(0x4f41), timeout)?)
}

// ---- DNS / mDNS reverse lookup ----

pub fn ptr_request(id: u16, ip: Ipv4Addr, recursion: bool) -> Vec<u8> {
    let mut p = Vec::with_capacity(48);
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(if recursion { &[1, 0] } else { &[0, 0] });
    p.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
    let o = ip.octets();
    for label in [
        o[3].to_string(),
        o[2].to_string(),
        o[1].to_string(),
        o[0].to_string(),
        "in-addr".into(),
        "arpa".into(),
    ] {
        p.push(label.len() as u8);
        p.extend_from_slice(label.as_bytes());
    }
    p.push(0);
    p.extend_from_slice(&[0, 12, 0, 1]);
    p
}

fn read_dns_name(buf: &[u8], mut pos: usize) -> Option<String> {
    let mut labels: Vec<String> = Vec::new();
    for _ in 0..64 {
        let len = *buf.get(pos)? as usize;
        if len == 0 {
            return Some(labels.join("."));
        }
        if len & 0xC0 == 0xC0 {
            pos = ((len & 0x3F) << 8) | *buf.get(pos + 1)? as usize;
            continue;
        }
        labels.push(String::from_utf8_lossy(buf.get(pos + 1..pos + 1 + len)?).into_owned());
        pos += 1 + len;
    }
    None
}

pub fn parse_ptr(buf: &[u8]) -> Option<String> {
    if buf.len() < 12 {
        return None;
    }
    let qd = u16::from_be_bytes([buf[4], buf[5]]);
    let an = u16::from_be_bytes([buf[6], buf[7]]);
    let mut pos = 12;
    for _ in 0..qd {
        pos = skip_dns_name(buf, pos)? + 4;
    }
    for _ in 0..an {
        pos = skip_dns_name(buf, pos)?;
        let typ = u16::from_be_bytes([*buf.get(pos)?, *buf.get(pos + 1)?]);
        let rdlen = u16::from_be_bytes([*buf.get(pos + 8)?, *buf.get(pos + 9)?]) as usize;
        let rdata = pos + 10;
        if typ == 12 {
            let name = read_dns_name(buf, rdata)?;
            return Some(name.trim_end_matches(".local").to_string()).filter(|n| !n.is_empty());
        }
        pos = rdata + rdlen;
    }
    None
}

/// Name for `ip`: first the host's own mDNS responder (Apple, Linux, printers), then the
/// LAN's DNS server (the customer's router usually knows the DHCP host names).
pub fn reverse_name(ip: Ipv4Addr, dns: Option<Ipv4Addr>, timeout: Duration) -> Option<String> {
    if let Some(n) = udp_ask(ip, 5353, &ptr_request(0, ip, false), timeout).and_then(|b| parse_ptr(&b)) {
        return Some(n);
    }
    let dns = dns?;
    udp_ask(dns, 53, &ptr_request(0x4f41, ip, true), timeout).and_then(|b| parse_ptr(&b))
}

// ---- SNMP v2c: sysDescr.0 and sysName.0 (printers, switches, NAS, UPS) ----

const SYS_DESCR: &[u8] = &[0x2B, 6, 1, 2, 1, 1, 1, 0];
const SYS_NAME: &[u8] = &[0x2B, 6, 1, 2, 1, 1, 5, 0];

fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    let n = body.len();
    if n < 0x80 {
        v.push(n as u8);
    } else if n < 0x100 {
        v.extend_from_slice(&[0x81, n as u8]);
    } else {
        v.extend_from_slice(&[0x82, (n >> 8) as u8, n as u8]);
    }
    v.extend_from_slice(body);
    v
}

pub fn snmp_request(community: &str, req_id: u8) -> Vec<u8> {
    let varbind = |oid: &[u8]| tlv(0x30, &[tlv(0x06, oid), vec![0x05, 0x00]].concat());
    let list = tlv(0x30, &[varbind(SYS_DESCR), varbind(SYS_NAME)].concat());
    let pdu = tlv(
        0xA0,
        &[tlv(0x02, &[req_id]), tlv(0x02, &[0]), tlv(0x02, &[0]), list].concat(),
    );
    tlv(
        0x30,
        &[tlv(0x02, &[1]), tlv(0x04, community.as_bytes()), pdu].concat(),
    )
}

/// (tag, content, rest)
fn read_tlv(buf: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *buf.first()?;
    let first = *buf.get(1)? as usize;
    let (len, hdr) = if first < 0x80 {
        (first, 2)
    } else {
        let n = first & 0x7F;
        if n == 0 || n > 2 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | *buf.get(2 + i)? as usize;
        }
        (len, 2 + n)
    };
    let content = buf.get(hdr..hdr + len)?;
    Some((tag, content, &buf[hdr + len..]))
}

fn children(mut buf: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut out = Vec::new();
    while !buf.is_empty() {
        let (tag, content, rest) = read_tlv(buf)?;
        out.push((tag, content));
        buf = rest;
    }
    Some(out)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Snmp {
    pub descr: String,
    pub name: String,
}

pub fn parse_snmp(buf: &[u8]) -> Option<Snmp> {
    let (_, msg, _) = read_tlv(buf)?;
    let msg = children(msg)?;
    let (tag, pdu) = *msg.get(2)?;
    if tag != 0xA2 {
        return None;
    }
    let pdu = children(pdu)?;
    let mut out = Snmp::default();
    for (_, vb) in children(pdu.get(3)?.1)? {
        let vb = children(vb)?;
        let (oid, (vtag, value)) = (vb.first()?.1, *vb.get(1)?);
        if vtag != 0x04 {
            continue;
        }
        let text = String::from_utf8_lossy(value).trim().to_string();
        if oid == SYS_DESCR {
            out.descr = text;
        } else if oid == SYS_NAME {
            out.name = text;
        }
    }
    (!out.descr.is_empty() || !out.name.is_empty()).then_some(out)
}

pub fn snmp(ip: Ipv4Addr, community: &str, timeout: Duration) -> Option<Snmp> {
    parse_snmp(&udp_ask(ip, 161, &snmp_request(community, 0x4f), timeout)?)
}

// ---- HTTP: Server header and page title (cameras, printers, NAS, switches) ----

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Http {
    pub server: String,
    pub title: String,
}

pub fn parse_http(resp: &str) -> Option<Http> {
    if !resp.starts_with("HTTP/") {
        return None;
    }
    let mut out = Http::default();
    for line in resp.lines().skip(1) {
        if line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("server") {
                out.server = v.trim().to_string();
            }
        }
    }
    let lower = resp.to_ascii_lowercase();
    if let Some(start) = lower.find("<title") {
        if let Some(gt) = lower[start..].find('>') {
            let from = start + gt + 1;
            if let Some(end) = lower[from..].find("</title") {
                out.title = resp[from..from + end]
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
            }
        }
    }
    Some(out)
}

pub fn http(ip: Ipv4Addr, port: u16, timeout: Duration) -> Option<Http> {
    let mut s = TcpStream::connect_timeout(&SocketAddr::from((ip, port)), timeout).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    s.set_write_timeout(Some(timeout)).ok()?;
    s.write_all(format!("GET / HTTP/1.0\r\nHost: {ip}\r\nUser-Agent: oamap-collector\r\n\r\n").as_bytes())
        .ok()?;
    let mut buf = Vec::new();
    let _ = s.take(16 * 1024).read_to_end(&mut buf);
    parse_http(&String::from_utf8_lossy(&buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netbios_reply() {
        let mut r = netbios_request(7);
        r[2] = 0x84; // response
        r[5] = 0; // qdcount 0
        r[7] = 1; // ancount 1
        r.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // ttl + rdlength (unused)
        r.push(2);
        let mut e = |name: &str, suffix: u8, flags: u8| {
            let mut n = format!("{name:<15}").into_bytes();
            n.push(suffix);
            n.extend_from_slice(&[flags, 0]);
            r.extend_from_slice(&n);
        };
        e("WORKGROUP", 0x00, 0x80);
        e("ACCOUNTING-PC", 0x00, 0x04);
        let nb = parse_netbios(&r).unwrap();
        assert_eq!(nb.name, "ACCOUNTING-PC");
        assert_eq!(nb.workgroup, "WORKGROUP");
    }

    #[test]
    fn ptr_reply_with_compression() {
        let ip: Ipv4Addr = "192.168.1.20".parse().unwrap();
        let mut r = ptr_request(1, ip, false);
        r[2] = 0x84;
        r[7] = 1;
        r.extend_from_slice(&[0xC0, 12, 0, 12, 0, 1, 0, 0, 0, 120]);
        let rdata = [&[11u8][..], b"Office-iMac", &[5], b"local", &[0]].concat();
        r.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        r.extend_from_slice(&rdata);
        assert_eq!(parse_ptr(&r).as_deref(), Some("Office-iMac"));
    }

    #[test]
    fn snmp_round_trip() {
        // A response is the request with tag 0xA2 and the NULs replaced by strings.
        let value = |oid: &[u8], s: &str| tlv(0x30, &[tlv(0x06, oid), tlv(0x04, s.as_bytes())].concat());
        let list = tlv(0x30, &[value(SYS_DESCR, "HP LaserJet M404"), value(SYS_NAME, "PRN-2F")].concat());
        let pdu = tlv(0xA2, &[tlv(0x02, &[1]), tlv(0x02, &[0]), tlv(0x02, &[0]), list].concat());
        let msg = tlv(0x30, &[tlv(0x02, &[1]), tlv(0x04, b"public"), pdu].concat());
        let s = parse_snmp(&msg).unwrap();
        assert_eq!(s.descr, "HP LaserJet M404");
        assert_eq!(s.name, "PRN-2F");
        assert!(parse_snmp(&snmp_request("public", 1)).is_none());
    }

    #[test]
    fn http_title() {
        let h = parse_http("HTTP/1.1 200 OK\r\nServer: Hikvision-Webs\r\n\r\n<html><TITLE>\n  IP Camera </title>").unwrap();
        assert_eq!(h.server, "Hikvision-Webs");
        assert_eq!(h.title, "IP Camera");
    }
}
