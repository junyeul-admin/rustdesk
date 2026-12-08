mod net;
mod probe;

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    net::Ipv4Addr,
    process::{Command, ExitCode, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_CONFIG: &str = "/etc/oamap-collector/collector.conf";
const THREADS: usize = 48;
const TCP_TIMEOUT: Duration = Duration::from_millis(300);
const UDP_TIMEOUT: Duration = Duration::from_millis(700);

struct Config {
    collector_id: String,
    client_name: String,
    upload_url: String,
    upload_token: String,
    snmp_community: String,
    extra_subnets: Vec<net::Subnet>,
    state_dir: String,
}

fn parse_config(text: &str) -> Result<Config, String> {
    let mut kv = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("bad config line: {line}"));
        };
        let v = v.trim().trim_matches('"').trim_matches('\'');
        kv.insert(k.trim().to_string(), v.to_string());
    }
    let get = |k: &str| kv.get(k).cloned().unwrap_or_default();
    let mut extra_subnets = Vec::new();
    for s in get("EXTRA_SUBNETS").split([' ', ',']).filter(|s| !s.is_empty()) {
        extra_subnets.push(net::Subnet::parse(s).ok_or(format!("bad subnet in EXTRA_SUBNETS: {s}"))?);
    }
    let cfg = Config {
        collector_id: get("COLLECTOR_ID"),
        client_name: get("CLIENT_NAME"),
        upload_url: get("UPLOAD_URL"),
        upload_token: get("UPLOAD_TOKEN"),
        snmp_community: kv.get("SNMP_COMMUNITY").cloned().unwrap_or_else(|| "public".into()),
        extra_subnets,
        state_dir: kv
            .get("STATE_DIR")
            .cloned()
            .unwrap_or_else(|| "/tmp/oamap-collector".into()),
    };
    if cfg.collector_id.is_empty() || !cfg.collector_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("COLLECTOR_ID missing or not [A-Za-z0-9-]".into());
    }
    if !cfg.upload_token.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("UPLOAD_TOKEN must be hex".into());
    }
    if !cfg.upload_url.is_empty() && !cfg.upload_url.starts_with("https://") {
        return Err("UPLOAD_URL must start with https://".into());
    }
    Ok(cfg)
}

struct Device {
    ip: Ipv4Addr,
    mac: String,
    open_ports: Vec<u16>,
    netbios: Option<probe::NetBios>,
    dns_name: Option<String>,
    snmp: Option<probe::Snmp>,
    http: Option<probe::Http>,
}

impl Device {
    fn has(&self, p: u16) -> bool {
        self.open_ports.contains(&p)
    }

    fn kind(&self) -> &'static str {
        let descr = self.snmp.as_ref().map(|s| s.descr.to_ascii_lowercase()).unwrap_or_default();
        let title = self.http.as_ref().map(|h| h.title.to_ascii_lowercase()).unwrap_or_default();
        if self.has(9100) || self.has(515) || self.has(631) || descr.contains("printer") || descr.contains("laserjet") {
            "printer"
        } else if self.has(554) || title.contains("camera") || title.contains("nvr") || title.contains("dvr") {
            "camera"
        } else if self.has(3389) || self.has(135) || self.netbios.is_some() && self.has(445) {
            "pc-windows"
        } else if self.has(445) || self.has(139) {
            "file-share"
        } else if self.netbios.is_some() {
            "pc-windows"
        } else if self.snmp.is_some() {
            "network"
        } else if self.has(22) {
            "linux"
        } else {
            "unknown"
        }
    }
}

fn scan_hosts(hosts: &[Ipv4Addr]) -> BTreeMap<Ipv4Addr, Vec<u16>> {
    let next = AtomicUsize::new(0);
    let found = Mutex::new(BTreeMap::new());
    thread::scope(|s| {
        for _ in 0..THREADS.min(hosts.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(&ip) = hosts.get(i) else { break };
                let mut alive = false;
                let mut open = Vec::new();
                for &port in probe::PORTS {
                    match probe::tcp(ip, port, TCP_TIMEOUT) {
                        probe::Tcp::Open => {
                            alive = true;
                            open.push(port);
                        }
                        probe::Tcp::Refused => alive = true,
                        probe::Tcp::Silent => {}
                    }
                }
                if alive {
                    if let Ok(mut f) = found.lock() {
                        f.insert(ip, open);
                    }
                }
            });
        }
    });
    found.into_inner().unwrap_or_default()
}

fn enrich(devices: &mut [Device], dns: Option<Ipv4Addr>, community: &str) {
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<&mut Device>> = devices.iter_mut().map(Mutex::new).collect();
    thread::scope(|s| {
        for _ in 0..THREADS.min(slots.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(slot) = slots.get(i) else { break };
                let Ok(mut d) = slot.lock() else { continue };
                d.netbios = probe::netbios(d.ip, UDP_TIMEOUT);
                d.dns_name = probe::reverse_name(d.ip, dns, UDP_TIMEOUT);
                d.snmp = probe::snmp(d.ip, community, UDP_TIMEOUT);
                if let Some(&port) = [80u16, 8080, 8000].iter().find(|p| d.has(**p)) {
                    d.http = probe::http(d.ip, port, Duration::from_secs(2));
                }
            });
        }
    });
}

fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn scan(cfg: &Config) -> Result<String, String> {
    let started = now();
    let lan = net::detect_lan().ok_or("no network: default route or its subnet not found")?;
    let mut subnets = vec![lan.subnet.limited_around(lan.own_ip)];
    for s in &cfg.extra_subnets {
        let s = s.limited_around(s.network);
        if !subnets.contains(&s) {
            subnets.push(s);
        }
    }
    let hosts: Vec<Ipv4Addr> = subnets
        .iter()
        .flat_map(|s| s.hosts())
        .filter(|ip| *ip != lan.own_ip)
        .collect();
    let mut alive = scan_hosts(&hosts);
    // A firewalled PC answers no port, but the connect attempts made us ARP for it.
    thread::sleep(Duration::from_secs(1));
    let arp = net::read_arp();
    for (ip, _) in arp.iter().filter(|(ip, _)| subnets.iter().any(|s| s.contains(**ip))) {
        alive.entry(*ip).or_default();
    }
    alive.remove(&lan.own_ip);
    let mut devices: Vec<Device> = alive
        .into_iter()
        .map(|(ip, open_ports)| Device {
            ip,
            mac: arp.get(&ip).cloned().unwrap_or_default(),
            open_ports,
            netbios: None,
            dns_name: None,
            snmp: None,
            http: None,
        })
        .collect();
    enrich(&mut devices, lan.gateway, &cfg.snmp_community);

    let mut o = String::new();
    o.push_str(&format!(
        "{{\"schema\":1,\"collector_id\":{},\"client_name\":{},\"version\":{},\"started\":{},\"finished\":{},",
        json_str(&cfg.collector_id),
        json_str(&cfg.client_name),
        json_str(VERSION),
        started,
        now()
    ));
    o.push_str(&format!(
        "\"lan\":{{\"iface\":{},\"own_ip\":{},\"gateway\":{},\"subnets\":[{}]}},\"devices\":[",
        json_str(&lan.iface),
        json_str(&lan.own_ip.to_string()),
        lan.gateway.map_or("null".into(), |g| json_str(&g.to_string())),
        subnets.iter().map(|s| json_str(&s.to_string())).collect::<Vec<_>>().join(",")
    ));
    for (i, d) in devices.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        let opt = |v: Option<&str>| v.filter(|s| !s.is_empty()).map_or("null".into(), json_str);
        o.push_str(&format!(
            "{{\"ip\":{},\"mac\":{},\"mac_random\":{},\"kind\":{},\"open_ports\":[{}],\"netbios_name\":{},\"workgroup\":{},\"dns_name\":{},\"snmp_name\":{},\"snmp_descr\":{},\"http_server\":{},\"http_title\":{},\"rustdesk\":{}}}",
            json_str(&d.ip.to_string()),
            opt(Some(&d.mac)),
            net::mac_is_random(&d.mac),
            json_str(d.kind()),
            d.open_ports.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(","),
            opt(d.netbios.as_ref().map(|n| n.name.as_str())),
            opt(d.netbios.as_ref().map(|n| n.workgroup.as_str())),
            opt(d.dns_name.as_deref()),
            opt(d.snmp.as_ref().map(|s| s.name.as_str())),
            opt(d.snmp.as_ref().map(|s| s.descr.as_str())),
            opt(d.http.as_ref().map(|h| h.server.as_str())),
            opt(d.http.as_ref().map(|h| h.title.as_str())),
            d.has(21118),
        ));
    }
    o.push_str("]}");
    Ok(o)
}

fn upload(cfg: &Config, file: &str) -> Result<(), String> {
    if cfg.upload_url.is_empty() {
        return Err("UPLOAD_URL not set".into());
    }
    // The token goes to curl on stdin, so it never shows in the process list.
    let mut child = Command::new("curl")
        .args(["-fsS", "--max-time", "60", "--retry", "3", "-K", "-", "-H", "Content-Type: application/json", "--data-binary"])
        .arg(format!("@{file}"))
        .arg(&cfg.upload_url)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| format!("curl: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(format!("header = \"Authorization: Bearer {}\"\n", cfg.upload_token).as_bytes())
            .map_err(|e| format!("curl stdin: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("curl: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("upload failed: curl {status}"))
    }
}

fn load_config(args: &[String]) -> Result<Config, String> {
    let path = args
        .iter()
        .position(|a| a == "--config")
        .and_then(|i| args.get(i + 1))
        .map_or(DEFAULT_CONFIG, |s| s.as_str());
    let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    parse_config(&text)
}

fn run(args: &[String]) -> Result<(), String> {
    match args.first().map(|s| s.as_str()) {
        Some("version") | Some("--version") => {
            println!("{VERSION}");
            Ok(())
        }
        Some("self-test") => {
            let cfg = load_config(&args[1..])?;
            let lan = net::detect_lan().ok_or("no network")?;
            println!("ok {} {} {} {}", VERSION, cfg.collector_id, lan.iface, lan.subnet);
            Ok(())
        }
        Some("scan") => {
            let cfg = load_config(&args[1..])?;
            println!("{}", scan(&cfg)?);
            Ok(())
        }
        Some("run") => {
            let cfg = load_config(&args[1..])?;
            let json = scan(&cfg)?;
            fs::create_dir_all(&cfg.state_dir).map_err(|e| format!("{}: {e}", cfg.state_dir))?;
            let file = format!("{}/last.json", cfg.state_dir);
            fs::write(&file, &json).map_err(|e| format!("{file}: {e}"))?;
            upload(&cfg, &file)
        }
        _ => Err("usage: oamap-collector version | self-test | scan | run [--config FILE]".into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("oamap-collector: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_checks() {
        let ok = parse_config("COLLECTOR_ID=c-1a2b\nCLIENT_NAME=\"한빛상사\"\nUPLOAD_TOKEN=abcd12\nUPLOAD_URL=https://x.example/upload\nEXTRA_SUBNETS=10.1.0.0/24\n").unwrap();
        assert_eq!(ok.client_name, "한빛상사");
        assert_eq!(ok.extra_subnets.len(), 1);
        assert!(parse_config("COLLECTOR_ID=c-1\nUPLOAD_TOKEN=x\"y").is_err());
        assert!(parse_config("COLLECTOR_ID=c-1\nUPLOAD_URL=http://plain").is_err());
    }

    #[test]
    fn json_escapes() {
        assert_eq!(json_str("a\"b\\\n"), "\"a\\\"b\\\\\\n\"");
    }
}
