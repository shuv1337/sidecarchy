//! Bounded discovery. Advertisements provide routes, never credentials.
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use tokio::io::AsyncReadExt;

pub const SERVICE_TYPE: &str = "_sidecarchy._tcp.local.";
const PAIR_TYPE: &str = "_sidecarchy-pair._tcp.local.";
const MAX_SERVICES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub name: String,
    pub id: String,
    pub port: u16,
    pub addresses: Vec<IpAddr>,
}

impl Peer {
    pub fn socket_addrs(&self) -> impl Iterator<Item = SocketAddr> + '_ {
        self.addresses
            .iter()
            .map(|ip| SocketAddr::new(*ip, self.port))
    }
}

#[derive(Clone, Copy)]
enum Profile<'a> {
    Streaming,
    Pairing(&'a str),
}

impl Profile<'_> {
    fn service(self) -> &'static str {
        match self {
            Self::Streaming => SERVICE_TYPE,
            Self::Pairing(_) => PAIR_TYPE,
        }
    }
    fn peer<'a>(
        self,
        name: &str,
        port: u16,
        txt: impl Iterator<Item = (&'a str, &'a str)>,
        mut addresses: Vec<IpAddr>,
    ) -> Option<Peer> {
        if name.is_empty()
            || name.len() > 63
            || name.chars().any(char::is_control)
            || name.contains(char::REPLACEMENT_CHARACTER)
            || port == 0
            || addresses.is_empty()
            || addresses.len() > 8
        {
            return None;
        }
        let mut props = BTreeMap::new();
        for (key, val) in txt {
            if props.len() == 16
                || key.is_empty()
                || key.len() > 64
                || val.len() > 256
                || !key
                    .bytes()
                    .chain(val.bytes())
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                || props.insert(key, val).is_some()
            {
                return None;
            }
        }
        if props.get("v") != Some(&"1") {
            return None;
        }
        let id = match self {
            Self::Pairing(tag) if props.get("pair") == Some(&tag) => "",
            Self::Streaming if props.get("tls") == Some(&"1") && props.get("pv") == Some(&"3") => {
                *props
                    .get("id")
                    .filter(|id| !id.is_empty() && id.len() <= 128)?
            }
            _ => return None,
        };
        addresses.sort();
        Some(Peer {
            name: name.into(),
            id: id.into(),
            port,
            addresses,
        })
    }
}

struct Browser(ServiceDaemon);
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

async fn discover(profile: Profile<'_>, duration: Duration) -> Result<Vec<Peer>> {
    let daemon = Browser(ServiceDaemon::new()?);
    let rx = daemon.0.browse(profile.service())?;
    let mut peers = BTreeMap::new();
    let deadline = tokio::time::Instant::now() + duration;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout_at(deadline, rx.recv_async()).await {
            Ok(Ok(ServiceEvent::ServiceResolved(info))) if info.ty_domain == profile.service() => {
                if info.txt_properties.len() > 16 {
                    continue;
                }
                let Some(name) = info
                    .fullname
                    .strip_suffix(profile.service())
                    .and_then(|s| s.strip_suffix('.'))
                else {
                    continue;
                };
                let props: Option<Vec<_>> = info
                    .txt_properties
                    .iter()
                    .map(|p| Some((p.key(), std::str::from_utf8(p.val()?).ok()?)))
                    .collect();
                if let Some(props) = props
                    && (peers.len() < MAX_SERVICES || peers.contains_key(name))
                    && let Some(peer) = profile.peer(
                        name,
                        info.port,
                        props.into_iter(),
                        info.addresses
                            .iter()
                            .take(8)
                            .map(|a| a.to_ip_addr())
                            .collect(),
                    )
                {
                    peers.insert(name.to_owned(), peer);
                }
            }
            Ok(Ok(ServiceEvent::ServiceRemoved(_, full))) => {
                if let Some(name) = full.strip_suffix(profile.service()) {
                    peers.remove(name.trim_end_matches('.'));
                }
            }
            Ok(Ok(_)) => {}
            _ => break,
        }
    }
    Ok(peers.into_values().collect())
}

async fn with_fallback(profile: Profile<'_>, duration: Duration) -> Result<Vec<Peer>> {
    let primary = discover(profile, duration).await;
    if matches!(&primary, Ok(peers) if !peers.is_empty()) {
        return primary;
    }
    let service = profile.service().trim_end_matches(".local.");
    let mut child = match tokio::process::Command::new("avahi-browse")
        .args(["-rpt", service])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return primary,
        Err(err) => return Err(err.into()),
    };
    tokio::time::timeout(duration, async {
        const MAX_OUTPUT: u64 = 1024 * 1024;
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .context("missing avahi stdout")?
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(
            bytes.len() as u64 <= MAX_OUTPUT && child.wait().await?.success(),
            "invalid avahi response"
        );
        Ok(parse_avahi(std::str::from_utf8(&bytes)?, profile))
    })
    .await?
}

pub async fn browse_with_fallback(duration: Duration) -> Result<Vec<Peer>> {
    with_fallback(Profile::Streaming, duration).await
}
pub async fn browse_pairing(tag: &str, duration: Duration) -> Result<Vec<Peer>> {
    // Keep manual input responsive even when neither discovery backend starts.
    let next = tokio::time::Instant::now() + duration;
    let result = with_fallback(Profile::Pairing(tag), duration).await;
    if !matches!(&result, Ok(peers) if !peers.is_empty()) {
        tokio::time::sleep_until(next).await;
    }
    result
}

fn unescape_name(raw: &str) -> Option<String> {
    let mut bytes = raw.bytes();
    let mut out = Vec::new();
    while let Some(b) = bytes.next() {
        if out.len() >= 63 {
            return None;
        }
        out.push(if b == b'\\' {
            let digits = [bytes.next()?, bytes.next()?, bytes.next()?];
            std::str::from_utf8(&digits).ok()?.parse::<u8>().ok()?
        } else {
            b
        });
    }
    String::from_utf8(out).ok()
}

fn parse_avahi(stdout: &str, profile: Profile<'_>) -> Vec<Peer> {
    let mut peers = BTreeMap::<String, Peer>::new();
    for line in stdout.lines().filter(|l| l.len() <= 8192) {
        let fields = line.splitn(10, ';').collect::<Vec<_>>();
        let ["=", _, _, raw, ty, "local", _, ip, port, txt] = fields.as_slice() else {
            continue;
        };
        if *ty != profile.service().trim_end_matches(".local.") {
            continue;
        }
        let (Some(name), Ok(ip), Ok(port)) = (unescape_name(raw), ip.parse(), port.parse()) else {
            continue;
        };
        let props: Option<Vec<_>> = txt
            .split_ascii_whitespace()
            .take(17)
            .map(|s| s.strip_prefix('"')?.strip_suffix('"')?.split_once('='))
            .collect();
        let Some(peer) = props.and_then(|p| profile.peer(&name, port, p.into_iter(), vec![ip]))
        else {
            continue;
        };
        if let Some(old) = peers.get_mut(&name) {
            if old.id == peer.id
                && old.port == port
                && old.addresses.len() < 8
                && !old.addresses.contains(&ip)
            {
                old.addresses.push(ip);
            }
        } else if peers.len() < MAX_SERVICES {
            peers.insert(name, peer);
        }
    }
    peers.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caps_service_address_and_txt_counts() {
        let record = |name: usize, ip: usize| {
            format!(
                "=;eth0;IPv4;Tablet{name};_sidecarchy._tcp;local;p.local;192.0.2.{ip};9443;\"v=1\" \"pv=3\" \"tls=1\" \"id=test{name}\""
            )
        };
        let mut lines = (0..80).map(|name| record(name, 1)).collect::<Vec<_>>();
        lines.extend((2..=12).map(|ip| record(0, ip)));
        let peers = parse_avahi(&lines.join("\n"), Profile::Streaming);
        assert_eq!(peers.len(), 64);
        assert_eq!(
            peers
                .iter()
                .find(|p| p.name == "Tablet0")
                .unwrap()
                .addresses
                .len(),
            8
        );
        let mut fields = record(0, 1);
        for i in 0..13 {
            fields.push_str(&format!(" \"k{i}=ok\""));
        }
        assert!(parse_avahi(&fields, Profile::Streaming).is_empty());
    }
    #[test]
    fn avahi_requires_exact_service_and_encrypted_profile() {
        let line = r#"=;eth0;IPv4;Studio\032iPad;_sidecarchy._tcp;local;p.local;192.0.2.4;9443;"id=test" "v=1" "pv=3" "tls=1""#;
        assert_eq!(parse_avahi(line, Profile::Streaming)[0].name, "Studio iPad");
        for bad in [
            line.replace("tls=1", "tls=0"),
            line.replace("_sidecarchy", "_opensidecar"),
            line.replace("id=test", &format!("id={}", "x".repeat(257))),
            line.replace("id=test", "id=bad\\010"),
        ] {
            assert!(parse_avahi(&bad, Profile::Streaming).is_empty());
        }
    }
}
