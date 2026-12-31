// SPDX-License-Identifier: GPL-3.0-or-later
//! Wake-on-LAN magic packet construction (`6x 0xFF + 16x MAC`, UDP ports 9 & 7).

#![forbid(unsafe_code)]

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WolError {
    #[error("invalid MAC address: {0}")]
    InvalidMac(String),
}

/// MAC, last known IPv4, and optional subnet broadcast address of a PC.
pub type WolTarget = ([u8; 6], Option<std::net::Ipv4Addr>);

/// Computes the directed IPv4 subnet broadcast address (`ip | !netmask`) for non-trivial masks.
/// Returns `None` for `0.0.0.0` or `255.255.255.255`.
pub fn directed_broadcast(
    ip: std::net::Ipv4Addr,
    netmask: std::net::Ipv4Addr,
) -> Option<std::net::Ipv4Addr> {
    let ip_u = u32::from(ip);
    let mask_u = u32::from(netmask);
    if mask_u == 0 || mask_u == u32::MAX {
        return None;
    }
    Some(std::net::Ipv4Addr::from(ip_u | !mask_u))
}

/// Audit text of a wake-up: PCs without a known MAC get no packet.
pub fn wake_note(unknown: usize, total: usize) -> String {
    if unknown == 0 { "ok".into() } else { format!("{unknown}/{total} bilgisayarın MAC adresi bilinmiyor") }
}

pub fn parse_mac(mac: &str) -> Result<[u8; 6], WolError> {
    let parts: Vec<&str> = mac.trim().split([':', '-']).collect();
    if parts.len() != 6 {
        return Err(WolError::InvalidMac(mac.to_owned()));
    }
    let mut out = [0u8; 6];
    for (i, p) in parts.iter().enumerate() {
        if p.len() != 2 {
            return Err(WolError::InvalidMac(mac.to_owned()));
        }
        out[i] = u8::from_str_radix(p, 16).map_err(|_| WolError::InvalidMac(mac.to_owned()))?;
    }
    Ok(out)
}

/// Builds a standard 102-byte Wake-on-LAN magic packet.
pub fn build_magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut pkt = [0xFFu8; 102];
    for i in 0..16 {
        let start = 6 + i * 6;
        pkt[start..start + 6].copy_from_slice(&mac);
    }
    pkt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_102_byte_magic_packet() {
        let mac = parse_mac("AA:BB:CC:11:22:33").unwrap();
        let pkt = build_magic_packet(mac);
        assert_eq!(&pkt[0..6], &[0xFF; 6]);
        assert_eq!(&pkt[6..12], &mac);
        assert_eq!(&pkt[96..102], &mac);
        assert!(parse_mac("not-a-mac").is_err());
    }

    #[test]
    fn computes_directed_broadcast_for_slash_21() {
        let ip = std::net::Ipv4Addr::new(192, 168, 16, 133);
        let mask = std::net::Ipv4Addr::new(255, 255, 248, 0);
        assert_eq!(
            directed_broadcast(ip, mask),
            Some(std::net::Ipv4Addr::new(192, 168, 23, 255))
        );
        assert_eq!(directed_broadcast(ip, std::net::Ipv4Addr::new(255, 255, 255, 255)), None);
        assert_eq!(directed_broadcast(ip, std::net::Ipv4Addr::new(0, 0, 0, 0)), None);
    }
}
