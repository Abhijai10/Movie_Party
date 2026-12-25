//! Destination policy shared by every place Movie Party decides whether a
//! remotely suggested or user-entered address may be opened or shared.
//!
//! Hostname shape alone is never treated as sufficient: callers that open a
//! remotely supplied address also verify the resolved addresses and re-check
//! the final document destination after navigation.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs};

use url::Host;

use crate::providers::generic_source::GenericSourceError;

pub fn is_public_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(v4: Ipv4Addr) -> bool {
    let octets = v4.octets();
    let carrier_grade_nat = octets[0] == 100 && (64..=127).contains(&octets[1]);
    let this_network = octets[0] == 0;
    let ietf_protocol_assignments = octets[0] == 192 && octets[1] == 0 && octets[2] == 0;
    let benchmarking = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
    let relay_assignment = octets[0] == 192 && octets[1] == 88 && octets[2] == 99;
    let reserved = octets[0] >= 240;
    !(v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_multicast()
        || carrier_grade_nat
        || this_network
        || ietf_protocol_assignments
        || benchmarking
        || relay_assignment
        || reserved)
}

fn is_public_ipv6(v6: Ipv6Addr) -> bool {
    // Covers IPv4-mapped (`::ffff:a.b.c.d`) and IPv4-compatible (`::a.b.c.d`).
    if let Some(v4) = v6.to_ipv4() {
        return is_public_ipv4(v4);
    }
    let segments = v6.segments();
    if segments[0] == 0x0064 && segments[1] == 0xff9b {
        let well_known_prefix = segments[2..6].iter().all(|&segment| segment == 0);
        if !well_known_prefix {
            return false;
        }
        let v4 = Ipv4Addr::new(
            (segments[6] >> 8) as u8,
            segments[6] as u8,
            (segments[7] >> 8) as u8,
            segments[7] as u8,
        );
        return is_public_ipv4(v4);
    }
    if segments[0] == 0x2002 {
        let v4 = Ipv4Addr::new(
            (segments[1] >> 8) as u8,
            segments[1] as u8,
            (segments[2] >> 8) as u8,
            segments[2] as u8,
        );
        return is_public_ipv4(v4);
    }
    let unique_local = segments[0] & 0xfe00 == 0xfc00;
    let link_local = segments[0] & 0xffc0 == 0xfe80;
    let site_local = segments[0] & 0xffc0 == 0xfec0;
    let documentation = segments[0] == 0x2001 && segments[1] == 0x0db8;
    let benchmarking = segments[0] == 0x2001 && segments[1] == 0x0002;
    let discard_only = segments[0] == 0x0100 && segments[1..4].iter().all(|&s| s == 0);
    let teredo = segments[0] == 0x2001 && segments[1] == 0x0000;
    let orchid = segments[0] == 0x2001 && matches!(segments[1], 0x0010 | 0x0020);
    let documentation_v2 = segments[0] & 0xfff0 == 0x3ff0;
    !(v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        || unique_local
        || link_local
        || site_local
        || documentation
        || benchmarking
        || discard_only
        || teredo
        || orchid
        || documentation_v2)
}

pub fn is_public_domain(name: &str) -> bool {
    let trimmed = name.trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > 253 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
    {
        return false;
    }
    let labels: Vec<&str> = lower.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && label.as_bytes()[0] != b'-'
            && label.as_bytes()[label.len() - 1] != b'-'
    })
}

/// Public policy for a host string produced by the URL parser.
pub fn is_public_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(address) = bare.parse::<IpAddr>() {
        return is_public_ip(address);
    }
    match Host::parse(bare) {
        Ok(Host::Ipv4(v4)) => is_public_ipv4(v4),
        Ok(Host::Ipv6(v6)) => is_public_ipv6(v6),
        Ok(Host::Domain(domain)) => is_public_domain(&domain),
        Err(_) => false,
    }
}

pub fn resolve_destination_addresses(host: &str, port: u16) -> Vec<IpAddr> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(address) = bare.parse::<IpAddr>() {
        return vec![address];
    }
    (bare, port)
        .to_socket_addrs()
        .map(|addresses| addresses.map(|address| address.ip()).collect())
        .unwrap_or_default()
}

/// Verify a remotely suggested destination with an injected resolver.
///
/// Every resolved address must be public; unresolved names fail closed. A
/// single lookup at approval time is not the whole protection: callers also
/// re-check the final document destination after navigation.
pub fn remote_destination_is_public(
    url: &url::Url,
    resolve: &dyn Fn(&str, u16) -> Vec<IpAddr>,
) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host() else {
        return false;
    };
    let host_is_public = match host {
        Host::Ipv4(v4) => is_public_ipv4(v4),
        Host::Ipv6(v6) => is_public_ipv6(v6),
        Host::Domain(domain) => is_public_domain(domain),
    };
    if !host_is_public {
        return false;
    }
    if let (Host::Domain(_), Some(name)) = (host, url.host_str()) {
        let port = url
            .port_or_known_default()
            .unwrap_or(if url.scheme() == "https" { 443 } else { 80 });
        let resolved = resolve(name, port);
        if resolved.is_empty() || !resolved.iter().all(|address| is_public_ip(*address)) {
            return false;
        }
    }
    true
}

pub fn verify_remote_url(raw: &str) -> Result<url::Url, GenericSourceError> {
    let parsed = url::Url::parse(raw.trim()).map_err(|_| GenericSourceError::NotAWebPage)?;
    if super::link_capability::origin_kind(&parsed) == super::link_capability::OriginKind::Blocked {
        return Err(GenericSourceError::UnsafeDestination);
    }
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(GenericSourceError::NotAWebPage);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(GenericSourceError::UnsafeDestination);
    }
    if !remote_destination_is_public(&parsed, &resolve_destination_addresses) {
        return Err(GenericSourceError::UnsafeDestination);
    }
    Ok(parsed)
}
