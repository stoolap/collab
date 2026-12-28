//! The same origin key for approval and for the site proxy.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Origin {
    secure: bool,
    host: Host,
    port: u16,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Host {
    Address(IpAddr),
    Name(String),
}

#[allow(dead_code)] // The caller that offers site mode lands separately.
impl Origin {
    pub(crate) fn parse(url: &str) -> Result<Self, &'static str> {
        if url.bytes().any(|b| b.is_ascii_control() || matches!(b, b' ' | b'\\')) {
            return Err("Use an HTTP or HTTPS URL without spaces, control characters, or backslashes.");
        }
        let (scheme, rest) = url.split_once("://").ok_or("Use an HTTP or HTTPS URL.")?;
        let secure = match scheme {
            s if s.eq_ignore_ascii_case("http") => false,
            s if s.eq_ignore_ascii_case("https") => true,
            _ => return Err("Use an HTTP or HTTPS URL."),
        };
        Self::authority(rest.split(['/', '?', '#']).next().unwrap_or_default(), secure, false)
    }

    pub(super) fn authority(authority: &str, secure: bool, require_port: bool) -> Result<Self, &'static str> {
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            let (ip, end) = bracketed.split_once(']').ok_or("Use a bracketed IPv6 address.")?;
            let ip: Ipv6Addr = ip.parse().map_err(|_| "Use a bracketed IPv6 address.")?;
            let port = if end.is_empty() { None } else { Some(end.strip_prefix(':').ok_or("Use a valid port.")?) };
            (Host::Address(ip.into()), port)
        } else {
            let (name, port) = authority.split_once(':').map_or((authority, None), |(host, port)| (host, Some(port)));
            (parse_host(name)?, port)
        };
        let port = match port {
            Some(text) if text.bytes().all(|b| b.is_ascii_digit()) => text.parse::<u16>().ok().filter(|&port| port != 0),
            None if !require_port => Some(if secure { 443 } else { 80 }),
            _ => None,
        }
        .ok_or("Use a port from 1 to 65535.")?;
        Ok(Self { secure, host, port })
    }

    pub(crate) fn is_loopback(&self) -> bool {
        match &self.host {
            Host::Address(ip) => ip.is_loopback(),
            Host::Name(name) => name == "localhost",
        }
    }

    pub(crate) fn can_request_site(&self) -> bool {
        match &self.host {
            Host::Address(ip) => public_ip(*ip),
            Host::Name(name) => name != "localhost" && !name.ends_with(".localhost"),
        }
    }

    pub(super) fn ip(&self) -> Option<IpAddr> {
        match self.host {
            Host::Address(ip) => Some(ip),
            Host::Name(_) => None,
        }
    }

    pub(super) fn name(&self) -> Option<&str> {
        match &self.host {
            Host::Address(_) => None,
            Host::Name(name) => Some(name),
        }
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.secure { "https://" } else { "http://" })?;
        match &self.host {
            Host::Address(IpAddr::V6(ip)) => write!(f, "[{ip}]"),
            Host::Address(ip) => write!(f, "{ip}"),
            Host::Name(name) => f.write_str(name),
        }?;
        write!(f, ":{}", self.port)
    }
}

fn parse_host(name: &str) -> Result<Host, &'static str> {
    if let Ok(ip) = name.parse::<Ipv4Addr>() {
        return Ok(Host::Address(ip.into()));
    }
    if !name.is_ascii() {
        return Err("Use the ASCII xn-- form of an international host name.");
    }
    if name.len() > 253
        || !name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err("Use a valid host name without user information or a trailing dot.");
    }
    // Chromium treats a name ending in a number as an IPv4 address. Accept
    // only the canonical four-part form above, not shortened, octal or hex forms.
    let last = name.rsplit('.').next().unwrap_or_default();
    if last.bytes().all(|b| b.is_ascii_digit())
        || last.get(..2).is_some_and(|prefix| prefix.eq_ignore_ascii_case("0x")) && last[2..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Use a four-part decimal IPv4 address.");
    }
    Ok(Host::Name(name.to_ascii_lowercase()))
}

pub(super) fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => {
            // Allow only global unicast. Exclude special-use allocations and
            // 6to4, whose effective destination depends on its embedded IPv4.
            let [a, b, ..] = ip.segments();
            a & 0xe000 == 0x2000 && !matches!((a, b), (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_origin_has_one_key_for_each_scheme_host_and_port() {
        for (url, key) in [
            ("HTTPS://Site.Test/path?q#frag", "https://site.test:443"),
            ("http://site.test:080", "http://site.test:80"),
            ("http://site.test:443", "http://site.test:443"),
            ("https://xn--bcher-kva.test/", "https://xn--bcher-kva.test:443"),
            ("https://[2001:4860:0000:0000::8888]", "https://[2001:4860::8888]:443"),
        ] {
            let origin = Origin::parse(url).unwrap();
            assert_eq!(origin.to_string(), key);
            assert_eq!(Origin::parse(key), Ok(origin));
        }
        for url in [
            "https://site.test@evil.test/",
            "https://site.test%40evil.test/",
            "https://site.test./",
            "https://bücher.test/",
            "https:///evil.test/",
            "https://site.test\\evil.test",
            "https://site.test:0/",
            "https://site.test:65536/",
            "https://si\tte.test/",
            "https://[fe80::1%25eth0]/",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://0177.0.0.1/",
            "http://127.1/",
            "ws://site.test/",
        ] {
            assert!(Origin::parse(url).is_err(), "{url}");
        }
        let long = format!("https://{0}.{0}.{0}.{1}:65535", "a".repeat(63), "b".repeat(61));
        assert_eq!(Origin::parse(&long).unwrap().to_string(), long);
    }

    #[test]
    fn browser_origin_classifies_ip_literals_without_dns() {
        for (address, loopback) in [
            ("0.0.0.0", false),
            ("0.1.2.3", false),
            ("10.0.0.1", false),
            ("100.64.0.1", false),
            ("127.1.2.3", true),
            ("169.254.10.10", false),
            ("172.31.1.1", false),
            ("192.0.0.1", false),
            ("192.168.1.1", false),
            ("192.0.2.1", false),
            ("198.19.1.1", false),
            ("198.51.100.1", false),
            ("203.0.113.1", false),
            ("224.0.0.1", false),
            ("255.255.255.255", false),
            ("[::]", false),
            ("[::1]", true),
            ("[::ffff:127.0.0.1]", false),
            ("[64:ff9b::7f00:1]", false),
            ("[2001:db8::1]", false),
            ("[2002:0a00:1::]", false),
            ("[3fff::1]", false),
            ("[fc00::1]", false),
            ("[fe80::1]", false),
            ("[ff02::1]", false),
            ("localhost", true),
            ("app.localhost", false),
        ] {
            let origin = Origin::parse(&format!("http://{address}/")).unwrap();
            assert_eq!(origin.is_loopback(), loopback, "{address}");
            assert!(!origin.can_request_site(), "{address}");
        }
        for address in ["8.8.8.8", "[2001:4860::8888]", "example.test"] {
            assert!(Origin::parse(&format!("https://{address}/")).unwrap().can_request_site(), "{address}");
        }
    }
}
