/// A host as the person types it for `ssh`: a name of their ssh settings,
/// `user@host` or `ssh://user@host:port`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host(String);

const LENGTH: usize = 255;
const CHARACTERS: &str = "Type a host as for `ssh`: a name, user@host or ssh://user@host:port.";

impl Host {
    /// The text becomes one argument of `ssh`, so only the characters of a
    /// host may be in it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err(CHARACTERS.into());
        }
        if text.len() > LENGTH {
            return Err(format!("A host has at most {LENGTH} characters."));
        }
        let (url, rest) = text.strip_prefix("ssh://").map_or((false, text), |rest| (true, rest));
        let (user, host) = rest.rsplit_once('@').map_or((None, rest), |(user, host)| (Some(user), host));
        let (host, port) = if url { split_port(host) } else { (host, None) };
        if !url && host.matches(':').count() == 1 {
            return Err("Type a port as ssh://user@host:port.".into());
        }
        let part = |text: &str, more: &str| {
            text.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | ':'))
                && text.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c))
        };
        let address = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).filter(|_| url);
        let host = address.map_or_else(|| part(host, if url { "._-" } else { "._-:" }), |address| part(address, ".:"));
        let port = port.is_none_or(|port| port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|port| port != 0));
        if user.is_none_or(|user| part(user, "._-+")) && host && port { Ok(Self(text.to_owned())) } else { Err(CHARACTERS.into()) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An IPv6 address of a URL is in brackets.
fn split_port(host: &str) -> (&str, Option<&str>) {
    match host.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => (host, Some(port)),
        _ => (host, None),
    }
}

#[cfg(test)]
#[test]
fn a_host_has_only_the_characters_of_a_host() {
    for host in [
        "ultra",
        "ultra.example.com",
        "robin@ultra",
        "robin.b-1@10.0.0.7",
        "my_host",
        "::1",
        "robin@fe80::1",
        "ssh://ultra",
        "ssh://robin@ultra:2222",
        "ssh://[::1]:22",
    ] {
        assert_eq!(Host::parse(host).as_ref().map(Host::as_str), Ok(host));
    }
    assert_eq!(Host::parse(" ultra\n").unwrap().as_str(), "ultra");
    for host in [
        "",
        "-oProxyCommand=touch /tmp/x",
        "-oProxyCommand=x",
        "-v",
        "robin@-oProxyCommand=x",
        "-l@ultra",
        "ssh://-oProxyCommand=x",
        "ssh://robin@-x",
        "ul tra",
        "ul\ttra",
        "ul\ntra",
        "ul\0tra",
        "ultra;id",
        "$(id)",
        "`id`",
        "ultra|id",
        "ultra&",
        "ultra>x",
        "a'b",
        "a\"b",
        "a\\b",
        "a*",
        "%h",
        "a/b",
        "ültra",
        "a@b@c",
        "@ultra",
        "robin@",
        "ultra:22",
        "ssh://ultra:0",
        "ssh://ultra:70000",
        "ssh://ultra:+22",
        "ssh://ultra:",
        "ssh://ultra/path",
        "[::1]",
    ] {
        assert!(Host::parse(host).is_err(), "{host:?}");
    }
    assert!(Host::parse(&"a".repeat(LENGTH)).is_ok());
    assert!(Host::parse(&"a".repeat(LENGTH + 1)).is_err());
}
