//! Browse `_opensidecar._tcp` (PROTOCOL.md §2.1).
//!
//! Primary path is in-process `mdns-sd` (plan D8). If that yields nothing or
//! cannot bind alongside avahi-daemon, fall back to parsing
//! `avahi-browse -rpt _opensidecar._tcp`. TXT `id`/`pv` may be absent.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use mdns_sd::{ServiceDaemon, ServiceEvent};
use thiserror::Error;

/// DNS-SD type including the `.local.` suffix `mdns-sd` requires.
pub const SERVICE_TYPE: &str = "_opensidecar._tcp.local.";
/// Bare type `avahi-browse` wants.
pub const AVAHI_TYPE: &str = "_opensidecar._tcp";

#[derive(Debug, Error)]
pub enum MdnsError {
    #[error("mDNS browse failed: {0}")]
    Mdns(String),
    #[error("avahi-browse failed: {0}")]
    Avahi(String),
    #[error("avahi-browse not installed")]
    AvahiMissing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// Human-readable instance name. Display only — never an identity.
    pub name: String,
    pub fullname: String,
    pub port: u16,
    pub addresses: Vec<IpAddr>,
    /// TXT `id`: stable per-install UUID. Absent on pre-pv-2 receivers.
    pub id: Option<String>,
    /// TXT `pv`. Absent means protocol 1.
    pub pv: Option<u32>,
}

impl Peer {
    pub fn socket_addrs(&self) -> Vec<SocketAddr> {
        let mut addrs: Vec<SocketAddr> = self
            .addresses
            .iter()
            .copied()
            .map(|ip| SocketAddr::new(ip, self.port))
            .collect();
        addrs.sort_by_key(|a| a.is_ipv6());
        addrs
    }

    pub fn protocol_version(&self) -> u32 {
        self.pv.unwrap_or(crate::wire::ASSUMED_WHEN_ABSENT)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowseEvent {
    Found(Peer),
    Removed { fullname: String },
}

fn instance_name(fullname: &str) -> String {
    fullname
        .strip_suffix(SERVICE_TYPE)
        .or_else(|| fullname.strip_suffix("._opensidecar._tcp.local."))
        .or_else(|| fullname.strip_suffix("._opensidecar._tcp.local"))
        .unwrap_or(fullname)
        .trim_end_matches('.')
        .to_string()
}

fn peer_from_resolved(info: &mdns_sd::ResolvedService) -> Peer {
    let props = info.get_properties();
    let id = props
        .get_property_val_str("id")
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let pv = props
        .get_property_val_str("pv")
        .and_then(|s| s.parse().ok());
    let mut addresses: Vec<IpAddr> = info
        .get_addresses()
        .iter()
        .map(|a| a.to_ip_addr())
        .collect();
    addresses.sort();
    addresses.dedup();
    Peer {
        name: instance_name(&info.fullname),
        fullname: info.fullname.clone(),
        port: info.port,
        addresses,
        id,
        pv,
    }
}

/// Browse with `mdns-sd` until `timeout`, collecting resolved peers.
pub async fn browse(timeout: Duration) -> Result<Vec<Peer>, MdnsError> {
    let mdns = ServiceDaemon::new().map_err(|e| MdnsError::Mdns(e.to_string()))?;
    let rx = mdns
        .browse(SERVICE_TYPE)
        .map_err(|e| MdnsError::Mdns(e.to_string()))?;
    let mut peers: BTreeMap<String, Peer> = BTreeMap::new();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, rx.recv_async()).await {
            Ok(Ok(ServiceEvent::ServiceResolved(info))) => {
                let peer = peer_from_resolved(&info);
                tracing::debug!(
                    name = %peer.name,
                    id = ?peer.id,
                    pv = ?peer.pv,
                    addrs = ?peer.addresses,
                    "mDNS resolved _opensidecar._tcp"
                );
                peers.insert(peer.fullname.clone(), peer);
            }
            Ok(Ok(ServiceEvent::ServiceRemoved(_, fullname))) => {
                peers.remove(&fullname);
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                tracing::debug!(error = %e, "mDNS browse channel closed");
                break;
            }
            Err(_) => break,
        }
    }
    let _ = mdns.shutdown();
    Ok(peers.into_values().collect())
}

/// Try `mdns-sd`; if it errors or finds nothing, parse `avahi-browse`.
pub async fn browse_with_fallback(timeout: Duration) -> Result<Vec<Peer>, MdnsError> {
    match browse(timeout).await {
        Ok(peers) if !peers.is_empty() => Ok(peers),
        Ok(_) => {
            tracing::info!("mDNS browse found no _opensidecar._tcp peers; trying avahi-browse");
            browse_avahi(timeout).await
        }
        Err(e) => {
            tracing::info!(error = %e, "mDNS browse failed; trying avahi-browse");
            match browse_avahi(timeout).await {
                Ok(peers) => Ok(peers),
                Err(MdnsError::AvahiMissing) => Err(e),
                Err(other) => Err(other),
            }
        }
    }
}

pub async fn browse_avahi(timeout: Duration) -> Result<Vec<Peer>, MdnsError> {
    let mut cmd = tokio::process::Command::new("avahi-browse");
    cmd.args(["-rpt", AVAHI_TYPE]);
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(MdnsError::AvahiMissing);
        }
        Err(e) => return Err(MdnsError::Avahi(e.to_string())),
    };
    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return Err(MdnsError::Avahi(e.to_string())),
        Err(_) => return Err(MdnsError::Avahi("timed out".into())),
    };
    if !output.status.success() && output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(MdnsError::Avahi(stderr.trim().to_string()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_avahi_browse(&stdout))
}

/// Parse `avahi-browse -p` (semicolon-separated) resolved `=` lines.
///
/// Format:
/// `=;iface;protocol;name;type;domain;hostname;address;port;txt`
pub fn parse_avahi_browse(stdout: &str) -> Vec<Peer> {
    let mut by_name: BTreeMap<String, Peer> = BTreeMap::new();
    for line in stdout.lines() {
        if !line.starts_with('=') {
            continue;
        }
        let cols: Vec<&str> = line.splitn(10, ';').collect();
        if cols.len() < 10 {
            continue;
        }
        let name = unescape_avahi(cols[3]);
        let ty = cols[4];
        if !ty.contains("_opensidecar._tcp") {
            continue;
        }
        let domain = cols[5];
        let addr: IpAddr = match cols[7].parse() {
            Ok(a) => a,
            Err(_) => continue,
        };
        let port: u16 = match cols[8].parse() {
            Ok(p) => p,
            Err(_) => continue,
        };
        let (id, pv) = parse_txt(cols[9]);
        let fullname = format!("{name}.{ty}.{domain}.");
        let entry = by_name.entry(fullname.clone()).or_insert_with(|| Peer {
            name: name.clone(),
            fullname,
            port,
            addresses: Vec::new(),
            id: id.clone(),
            pv,
        });
        if !entry.addresses.contains(&addr) {
            entry.addresses.push(addr);
        }
        if entry.id.is_none() {
            entry.id = id;
        }
        if entry.pv.is_none() {
            entry.pv = pv;
        }
    }
    by_name.into_values().collect()
}

fn unescape_avahi(s: &str) -> String {
    // avahi-browse escapes spaces as `\032`.
    let mut out = String::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && let Ok(n) = std::str::from_utf8(&bytes[i + 1..i + 4])
                .unwrap_or("")
                .parse::<u8>()
        {
            out.push(n as char);
            i += 4;
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn parse_txt(field: &str) -> (Option<String>, Option<u32>) {
    let mut id = None;
    let mut pv = None;
    for token in field.split(|c: char| c == '"' || c.is_whitespace()) {
        if let Some(rest) = token.strip_prefix("id=") {
            if !rest.is_empty() {
                id = Some(rest.to_string());
            }
        } else if let Some(rest) = token.strip_prefix("pv=") {
            pv = rest.parse().ok();
        }
    }
    (id, pv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_avahi_resolved_line_with_txt() {
        let stdout = concat!(
            "+;wlan0;IPv4;Philip\\032iPad;_opensidecar._tcp;local\n",
            "=;wlan0;IPv4;Philip\\032iPad;_opensidecar._tcp;local;iPad.local;192.168.1.20;9000;\"id=abc-123\" \"pv=3\"\n",
            "=;wlan0;IPv6;Philip\\032iPad;_opensidecar._tcp;local;iPad.local;fe80::1;9000;\"id=abc-123\" \"pv=3\"\n",
        );
        let peers = parse_avahi_browse(stdout);
        assert_eq!(peers.len(), 1);
        let p = &peers[0];
        assert_eq!(p.name, "Philip iPad");
        assert_eq!(p.port, 9000);
        assert_eq!(p.id.as_deref(), Some("abc-123"));
        assert_eq!(p.pv, Some(3));
        assert!(p.addresses.contains(&"192.168.1.20".parse().unwrap()));
        assert!(p.addresses.contains(&"fe80::1".parse().unwrap()));
        assert_eq!(p.protocol_version(), 3);
    }

    #[test]
    fn absent_txt_is_tolerated() {
        let stdout = "=;eth0;IPv4;iPad;_opensidecar._tcp;local;iPad.local;10.0.0.5;9000;\n";
        let peers = parse_avahi_browse(stdout);
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].id, None);
        assert_eq!(peers[0].pv, None);
        assert_eq!(peers[0].protocol_version(), 1);
    }

    #[test]
    fn ignores_unrelated_services() {
        let stdout = "=;eth0;IPv4;printer;_ipp._tcp;local;p.local;10.0.0.9;631;\"foo=bar\"\n";
        assert!(parse_avahi_browse(stdout).is_empty());
    }
}
