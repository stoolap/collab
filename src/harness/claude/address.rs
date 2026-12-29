//! The API address a member's Claude Code uses. Claude Code prices every
//! answer as Claude's, so at another address its dollars mean nothing.

use std::ffi::OsStr;
use std::process::Command;

use crate::platform::paths::Paths;
use crate::platform::run::env_key;

const VAR: &str = "ANTHROPIC_BASE_URL";

/// Whether member `name`'s next process uses an address that is not
/// Anthropic's: the one in its own environment, else in collab's.
pub(crate) fn member_other(paths: &Paths, name: &str) -> bool {
    match crate::harness::own_vars(paths, name).into_iter().rfind(|(k, _)| env_key(k, VAR)) {
        Some((_, address)) => other(&address),
        None => inherited_other(),
    }
}

/// The same for `cmd`, a process collab is to start.
pub(super) fn command_other(cmd: &Command) -> bool {
    match cmd.get_envs().filter(|(k, _)| k.to_str().is_some_and(|k| env_key(k, VAR))).last() {
        Some((_, address)) => address.is_some_and(other_os),
        None => inherited_other(),
    }
}

fn inherited_other() -> bool {
    std::env::var_os(VAR).is_some_and(|address| other_os(&address))
}

fn other_os(address: &OsStr) -> bool {
    address.to_str().is_none_or(other)
}

/// Whether `address` is not Anthropic's own. An empty one is no address.
/// One that cannot be read is another's.
fn other(address: &str) -> bool {
    let address = address.trim().to_ascii_lowercase();
    let own = |host: &str| host == "anthropic.com" || host.ends_with(".anthropic.com");
    // The host ends at a query, a fragment or a `\` too, as in a browser;
    // `http::split` ends it only at a `/`.
    let host = address.find("://").map_or(0, |i| i + 3);
    let end = address[host..].find(['/', '?', '#', '\\']).map_or(address.len(), |i| host + i);
    !address.is_empty() && !crate::http::split(&address[..end]).is_ok_and(|(_, _, host, ..)| own(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_anthropics_own_host_has_a_known_price() {
        for own in [
            "",
            "  ",
            "https://api.anthropic.com",
            "https://api.anthropic.com:443/",
            "https://anthropic.com/v1",
            "HTTPS://API.Anthropic.COM",
            "https://api.anthropic.com?next=api.site.test",
            "https://api.anthropic.com:443#api.site.test",
            "https://api.anthropic.com/v1?next=https://api.site.test",
        ] {
            assert!(!other(own), "{own}");
        }
        for not in [
            "https://api.site.test?next=.anthropic.com",
            "https://api.site.test#x.anthropic.com",
            "https://api.site.test\\.anthropic.com",
            "https://api.site.test/x.anthropic.com",
            "https:///api.anthropic.com",
            "https://api.site.test",
            "https://anthropicxcom.site.test",
            "https://anthropic.com.site.test",
            "https://notanthropic.com",
            "https://api.anthropic.com@api.site.test/",
            "http://127.0.0.1:9",
            "api.anthropic.com",
            "https://[",
        ] {
            assert!(other(not), "{not}");
        }
    }

    /// The last line of the member's own file wins, an empty one too.
    #[test]
    fn a_members_own_address_is_the_one_its_process_gets() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("unused.sock"));
        std::fs::create_dir_all(paths.data.join("env")).unwrap();
        for (text, want) in [
            ("ANTHROPIC_BASE_URL=https://api.site.test\n", true),
            ("export ANTHROPIC_BASE_URL = https://api.site.test\n", true),
            ("ANTHROPIC_BASE_URL=https://api.site.test\nANTHROPIC_BASE_URL=https://api.anthropic.com\n", false),
            ("ANTHROPIC_BASE_URL=\n", false),
            ("ANTHROPIC_BASE_URL_NOTE=https://api.site.test\nANTHROPIC_BASE_URL=\n", false),
        ] {
            std::fs::write(paths.data.join("env/kite"), text).unwrap();
            assert_eq!(member_other(&paths, "kite"), want, "{text}");
            let mut cmd = Command::new("true");
            crate::harness::own_env(&mut cmd, &paths, "kite");
            assert_eq!(command_other(&cmd), want, "{text}");
        }
    }
}
