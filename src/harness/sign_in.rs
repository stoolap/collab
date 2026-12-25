// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The sign-in choices shown by the app. Each provider owns its sign-in.

use super::openai;
pub use openai::models::Model;
pub use openai::oauth::returns::DesktopReturn;
pub(crate) use openai::oauth::returns::{Listening, WAIT};

/// Progress from the sign-in worker. No return address or tokens leave it.
pub enum SignInEvent<'a> {
    Address {
        url: &'a str,
        port: u16,
    },
    InvalidAddress(BadAddress),
    /// Whether Collab Desktop listens for the return on the browser's computer.
    DesktopListens(bool),
}
/// Why a pasted return address was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BadAddress {
    Blank,
    Lines,
    Other(String),
    SignInLink(String),
    Port(String),
    /// Its state is another attempt's.
    Attempt,
    Long,
}

impl BadAddress {
    /// What the user is told, for the attempt that returns to `port`.
    pub fn says(&self, port: u16) -> String {
        match self {
            Self::Blank => "The return address is empty. Paste the address from the browser.".into(),
            Self::Lines => "The paste has more than one line. Paste only the return address.".into(),
            Self::Other(summary) => format!("This is not the return address: {summary}. Paste the address from the browser."),
            Self::SignInLink(summary) => format!("You pasted the sign-in link: {summary}. Paste the address the browser shows after sign-in."),
            Self::Port(summary) => format!("The return address {summary} uses the wrong port. This attempt uses port {port}."),
            Self::Attempt => "This address does not match this attempt. Paste the address for this attempt.".into(),
            Self::Long => "This return address is too long. Copy the address from the browser again.".into(),
        }
    }
}

pub(crate) const CALLBACK: &str = "/auth/callback";
pub(super) const AUTHORIZE: &str = "/api/accounts/authorize";
pub(crate) const CLOSED_ADDRESS: &str = "This sign-in attempt is closed. Run /login openai to start a new attempt.";

/// A paste is not an HTTP request. An HTTPS spelling does not change the listener or redirect URI.
pub(crate) struct PastedAddress<'a> {
    scheme: &'static str,
    authority: &'a str,
    path: &'a str,
    pub(super) query: Option<&'a str>,
}

impl<'a> PastedAddress<'a> {
    /// A prefix that might become a loopback callback as more input arrives.
    pub(crate) fn callback_prefix(text: &str) -> bool {
        let text = unwrapped(text).trim_start_matches(['"', '\'', '<']).trim_start();
        let bare = text.strip_prefix("http://").or_else(|| text.strip_prefix("https://"));
        if bare.is_none() && ["http://", "https://"].iter().any(|scheme| scheme.starts_with(text)) {
            return true;
        }
        let text = bare.unwrap_or(text);
        ["127.0.0.1:", "localhost:"].iter().any(|host| {
            if host.starts_with(text) {
                return true;
            }
            let Some(rest) = text.strip_prefix(host) else { return false };
            let (port, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) && port.parse::<u16>().is_ok() && CALLBACK.starts_with(path)
        })
    }

    /// Recognize a return address even before its query has finished arriving.
    pub(crate) fn callback_start(text: &'a str) -> Option<Self> {
        let start = unwrapped(text).split('?').next().unwrap_or_default();
        if !start.contains(CALLBACK) {
            return None;
        }
        Self::parse(start).ok().filter(|a| a.callback_port().is_some())
    }

    pub(crate) fn parse(text: &'a str) -> Result<Self, BadAddress> {
        let invalid = || BadAddress::Other(format!("{} characters", text.chars().count()));
        let text = unwrapped(text);
        if text.is_empty() {
            return Err(BadAddress::Blank);
        }
        if text.contains(['\n', '\r']) {
            return Err(BadAddress::Lines);
        }
        let (scheme, rest) = match text.split_once("://") {
            Some(("http", rest)) => ("http", rest),
            Some(("https", rest)) => ("https", rest),
            _ => ("http", text),
        };
        if rest.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(invalid());
        }
        let rest = rest.split('#').next().unwrap_or_default();
        let (base, query) = rest.split_once('?').map_or((rest, None), |(base, q)| (base, Some(q)));
        let (authority, path) = base.find('/').map_or((base, ""), |i| base.split_at(i));
        let addr = Self { scheme, authority, path, query };
        if !authority.is_empty() && (text.starts_with("http://") || text.starts_with("https://") || addr.loopback_port().is_some()) {
            Ok(addr)
        } else {
            Err(invalid())
        }
    }

    fn loopback_port(&self) -> Option<u16> {
        let (host, port) = self.authority.split_once(':')?;
        if matches!(host, "127.0.0.1" | "localhost") && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) { port.parse().ok() } else { None }
    }

    pub(crate) fn callback_port(&self) -> Option<u16> {
        (matches!(self.path, CALLBACK | "/auth/callback/")).then(|| self.loopback_port()).flatten()
    }

    pub(super) fn is_sign_in_link(&self) -> bool {
        self.path == AUTHORIZE && (self.authority == "auth.openai.com" || self.loopback_port().is_some())
    }

    /// Format only allowlisted components. Arbitrary hosts and paths may contain a code.
    pub(crate) fn summary(&self, suffix: &str) -> String {
        let path = match self.path {
            CALLBACK | "/auth/callback/" | AUTHORIZE | "/" | "" => self.path,
            _ => "/[hidden path]",
        };
        let scheme = self.scheme;
        if let Some(port) = self.loopback_port() {
            format!("{scheme}://127.0.0.1:{port}{path}{suffix}")
        } else {
            let host = if self.authority == "auth.openai.com" { "auth.openai.com" } else { "[hidden host]" };
            format!("{scheme}://{host}{path}{suffix}")
        }
    }
}

pub(crate) fn unwrapped(text: &str) -> &str {
    let text = text.trim();
    let text = text.strip_prefix("\x1b[200~").unwrap_or(text);
    let text = text.strip_suffix("\x1b[201~").unwrap_or(text).trim();
    [("\"", '"'), ("'", '\''), ("<", '>')].iter().find_map(|&(front, back)| text.strip_prefix(front)?.strip_suffix(back)).unwrap_or(text).trim()
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::member::sign_in::Provider;

    #[test]
    fn a_failure_naming_the_new_or_the_old_login_command_offers_the_sign_in() {
        // an older collab's failure line can come back from the kept stream
        for error in ["OpenAI: sign-in stopped; run `collab login openai`", "OpenAI: sign-in stopped; run `collab login codex`"] {
            assert_eq!(Provider::in_error(error), Some(Provider::Codex), "{error}");
        }
        assert_eq!(Provider::in_error("OpenAI: rate limited"), None);
        assert_eq!(Provider::Codex.command(), "openai");
        assert_eq!(Provider::Codex.id(), "codex");
        assert_eq!(Provider::typed("openai"), Some(Provider::Codex));
        assert_eq!(Provider::typed("codex"), None);
        assert_eq!(Provider::named("codex"), Some(Provider::Codex));
    }

    #[test]
    fn a_return_address_with_no_scheme_or_localhost_is_the_same_address() {
        for pasted in [
            "http://127.0.0.1:1455/auth/callback?code=c&state=s",
            " http://127.0.0.1:1455/auth/callback?code=c&state=s\n",
            "127.0.0.1:1455/auth/callback?code=c&state=s",
            "localhost:1455/auth/callback?code=c&state=s",
            "http://localhost:1455/auth/callback?code=c&state=s",
            "\x1b[200~<https://localhost:1455/auth/callback/?code=c&state=s>\x1b[201~",
        ] {
            let parsed = PastedAddress::parse(pasted).unwrap();
            assert_eq!(parsed.callback_port(), Some(1455));
            assert_eq!(parsed.query, Some("code=c&state=s"));
            assert!(Provider::is_return_address(pasted), "{pasted:?}");
        }
        for other in ["ftp://127.0.0.1:1455/auth/callback?code=c", "http://example.test:1455/auth/callback?x", "http://127.0.0.1:1455/other?x", "hello"] {
            assert!(!Provider::is_return_address(other), "{other:?}");
        }
    }
}
