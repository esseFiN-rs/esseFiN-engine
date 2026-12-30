//! LAN server discovery: broadcast `Who is JellyfinServer?` on UDP 7359 and collect replies.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscoveredServer {
    #[serde(rename = "Id")]
    pub id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Address")]
    pub address: String,
    #[serde(rename = "EndpointAddress", default)]
    pub endpoint_address: Option<String>,
}

pub const DISCOVERY_PORT: u16 = 7359;
const PROBE: &[u8] = b"Who is JellyfinServer?";

/// Parse one discovery reply datagram.
pub fn parse_reply(data: &[u8]) -> Option<DiscoveredServer> {
    serde_json::from_slice(data).ok()
}

/// Broadcast a probe and gather replies for `timeout`. Duplicate server ids are merged.
pub async fn discover(timeout: Duration) -> std::io::Result<Vec<DiscoveredServer>> {
    let sock = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    sock.set_broadcast(true)?;
    let target = SocketAddr::from((Ipv4Addr::BROADCAST, DISCOVERY_PORT));
    sock.send_to(PROBE, target).await?;
    let mut found = BTreeMap::new();
    let mut buf = vec![0u8; 4096];
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, _from))) => {
                if let Some(s) = parse_reply(&buf[..n]) {
                    found.entry(s.id.clone()).or_insert(s);
                }
            }
            Ok(Err(e)) => return Err(e),
            Err(_) => break,
        }
    }
    Ok(found.into_values().collect())
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_reply() {
        let s = super::parse_reply(br#"{"Address":"http://192.168.1.5:8096","Id":"abc","Name":"Den","EndpointAddress":null}"#).unwrap();
        assert_eq!(s.name, "Den");
        assert_eq!(s.address, "http://192.168.1.5:8096");
    }
}
