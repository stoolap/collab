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

use std::io;
use std::sync::{Arc, atomic::AtomicBool, mpsc::Receiver};
use std::time::Duration;

use super::openai;
use crate::runtime::agents::Limit;
pub use openai::models::Model;
pub use openai::pricing::Estimate;
#[cfg(test)]
pub(crate) use openai::pricing::Total;
pub use openai::responses::ApiLimits;

/// Progress from the sign-in worker. No return address or tokens leave it.
pub enum SignInEvent<'a> {
    Address { url: &'a str, port: u16 },
    InvalidAddress(BadAddress),
}

/// Why the sign-in window opens: the window says it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Need {
    /// The user asked for it: /login or a model choice.
    Asked,
    /// No sign-in is kept.
    Missing,
    /// The kept sign-in can no longer be used: its refresh was refused,
    /// or it does not allow the plan's use.
    Ended,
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

pub(super) const CALLBACK: &str = "/auth/callback";
pub(super) const AUTHORIZE: &str = "/api/accounts/authorize";
pub(crate) const CLOSED_ADDRESS: &str = "This sign-in attempt is closed. Run /login codex to start a new attempt.";

/// A paste is not an HTTP request. An HTTPS spelling does not change the listener or redirect URI.
pub(crate) struct PastedAddress<'a> {
    scheme: &'static str,
    authority: &'a str,
    path: &'a str,
    pub(super) query: Option<&'a str>,
}

impl<'a> PastedAddress<'a> {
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    Codex,
}

impl Provider {
    pub const ALL: [Self; 1] = [Self::Codex];

    pub fn named(id: &str) -> Option<Self> {
        if id == "openai" { Some(Self::Codex) } else { Self::ALL.into_iter().find(|p| p.id() == id) }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Codex => "ChatGPT plan",
        }
    }

    /// The account's name in the sign-in window's words.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Codex => "ChatGPT",
        }
    }

    pub const fn button(self) -> &'static str {
        match self {
            Self::Codex => "Continue with ChatGPT",
        }
    }

    pub fn for_model(model: &str) -> Option<Self> {
        (super::Kind::of(Some(&super::openai_of(model))) == super::Kind::OpenAi).then_some(Self::Codex)
    }

    /// A late paste must not send a sign-in return address to a member.
    pub fn is_return_address(text: &str) -> bool {
        text.contains('?') && PastedAddress::callback_start(text).is_some()
    }

    pub fn in_error(error: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| match p {
            Self::Codex => error.contains("`collab login codex`") || error.contains("`collab login openai`"),
        })
    }

    /// Whether a turn's error is a plan's usage limit: the member sends
    /// nothing until the person chooses Retry.
    pub fn usage_limited(error: &str) -> bool {
        Self::ALL.into_iter().any(|p| match p {
            Self::Codex => error.contains(openai::USAGE_LIMIT),
        })
    }

    /// The plan's usage page: its label and its address.
    pub const fn manage_usage(self) -> (&'static str, &'static str) {
        match self {
            Self::Codex => (openai::MANAGE_USAGE_LABEL, openai::MANAGE_USAGE),
        }
    }

    /// The window of a usage limit its members' answers said, as
    /// "five_hour": None when `name` is not one of its limits.
    pub fn usage_window(self, name: &str) -> Option<&str> {
        match self {
            Self::Codex => name.strip_prefix(openai::responses::LIMIT),
        }
    }

    /// The plan's limits now, for /spend, asked of `program` until `wait`.
    /// Run off the UI thread.
    pub fn read_limits(self, program: &str, wait: Duration) -> io::Result<Vec<Limit>> {
        match self {
            Self::Codex => openai::limits::read_limits(program, wait),
        }
    }

    /// Read local state only. This does not refresh the sign-in.
    pub fn ready(self) -> Result<bool, String> {
        match self {
            Self::Codex if openai::auth::token_given() => Ok(true),
            Self::Codex => openai::oauth::plan_allowed(),
        }
    }

    /// The person signed out, and did not sign in since, or never signed
    /// in: its members wait, and no wake opens a sign-in window.
    /// Reads local state.
    pub fn signed_out(self) -> bool {
        match self {
            Self::Codex => !openai::auth::token_given() && openai::oauth::signed_out().unwrap_or(false),
        }
    }

    /// Whether it keeps a token that `sign_out` revokes: also one without
    /// the plan's scope, which `ready` does not count. Reads local state.
    pub fn has_token(self) -> Result<bool, String> {
        match self {
            Self::Codex => openai::oauth::has_token(),
        }
    }

    /// Whose its kept sign-in is, the same across a refresh; None when it
    /// keeps none. Reads local state.
    pub fn account(self) -> Option<String> {
        match self {
            Self::Codex => openai::oauth::account(),
        }
    }

    /// When its kept sign-in last changed, and its size: `signed_out`
    /// reads it again only then. None when it keeps none.
    pub fn changed_at(self) -> Option<(std::time::SystemTime, u64)> {
        match self {
            Self::Codex => openai::oauth::changed_at(),
        }
    }

    /// Signs out, as `collab logout <id>` does; what came of it. Run off
    /// the UI thread: it asks the provider to end the sign-in, until stop.
    pub fn sign_out(self, stop: &AtomicBool) -> Result<String, String> {
        match self {
            Self::Codex => openai::oauth::sign_out_here(stop).map(str::to_owned),
        }
    }

    pub fn models(self) -> Arc<[Model]> {
        match self {
            Self::Codex => openai::models::kept(),
        }
    }

    /// The plan's default of `list`, one of its `models`: the first start
    /// offers it, and a member moved off a model the plan has no more goes
    /// on it. None: the list does not say it.
    pub fn default_of(self, list: &[Model]) -> Option<&Model> {
        match self {
            Self::Codex => openai::models::default_of(list),
        }
    }

    /// Read and keep the models for the current sign-in. The caller owns
    /// cancellation and starts this only after an explicit user action.
    pub fn refresh_models(self, stop: &AtomicBool) -> Result<Arc<[Model]>, String> {
        match self {
            Self::Codex => {
                let (url, mut login) = openai::auth::login()?;
                openai::models::refresh(&url, &mut *login, stop)
            }
        }
    }

    /// Run off the UI thread. The UI owns the paste channel and sets stop
    /// when the user cancels. Open only the URL from `SignInEvent::Address`.
    pub fn sign_in(self, paste: &Receiver<String>, stop: &AtomicBool, fetch_models: bool, show: impl FnMut(SignInEvent<'_>)) -> Result<String, String> {
        match self {
            Self::Codex => openai::oauth::interactive(paste, stop, fetch_models, show),
        }
    }

    /// Open the provider's sign-in address off the UI thread.
    pub fn open(self, url: &str, stop: &AtomicBool) -> bool {
        match self {
            Self::Codex => openai::oauth::open(url, stop),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
