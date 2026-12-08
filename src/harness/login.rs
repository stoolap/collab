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

use std::sync::{Arc, atomic::AtomicBool, mpsc::Receiver};

use super::native;
pub use native::models::Model;

/// Progress from the sign-in worker. No return address or tokens leave it.
pub enum SignInEvent<'a> {
    Address { url: &'a str, port: u16 },
    InvalidAddress(BadAddress),
}

/// Why the sign-in window opens: the window says it (astra, task 1006).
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

/// Why a pasted return address was refused (semih #10462).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BadAddress {
    /// It does not start with this attempt's return address.
    Start,
    /// Its state is another attempt's.
    Attempt,
    Long,
}

impl BadAddress {
    /// What the user is told, for the attempt that returns to `port`.
    pub fn says(self, port: u16) -> String {
        match self {
            Self::Start => format!("This is not the return address. It must start with http://127.0.0.1:{port}/auth/callback?"),
            Self::Attempt => "This return address is from another sign-in attempt. Sign in again with the link above, then paste the new address.".into(),
            Self::Long => "This address is too long for a return address. Copy the full address from the browser again.".into(),
        }
    }
}

/// A pasted return address as the browser sends it: one with no scheme,
/// or with localhost, which a browser's address bar can show, is the
/// same address (semih #10462).
pub fn return_address(text: &str) -> String {
    let text = text.trim();
    let text = text.strip_prefix("http://").unwrap_or(text);
    let text = text.strip_prefix("localhost:").map_or_else(|| text.to_owned(), |rest| format!("127.0.0.1:{rest}"));
    format!("http://{text}")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    Codex,
}

impl Provider {
    pub const ALL: [Self; 1] = [Self::Codex];

    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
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
        (super::Kind::of(Some(model)) == super::Kind::Native).then_some(Self::Codex)
    }

    /// A late paste must not send a sign-in return address to a member.
    pub fn is_return_address(text: &str) -> bool {
        let text = return_address(text);
        let Some((host, path)) = text.strip_prefix("http://127.0.0.1:").and_then(|s| s.split_once('/')) else { return false };
        host.parse::<u16>().is_ok() && path.starts_with("auth/callback?")
    }

    pub fn in_error(error: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| match p {
            Self::Codex => error.contains("`collab login codex`"),
        })
    }

    /// Read local state only. This does not refresh the sign-in.
    pub fn ready(self) -> Result<bool, String> {
        match self {
            Self::Codex => native::login::plan_allowed(),
        }
    }

    /// The person signed out, and did not sign in since: its members wait,
    /// and no wake opens a sign-in window (task 1007). Reads local state.
    pub fn signed_out(self) -> bool {
        match self {
            Self::Codex => native::login::signed_out().unwrap_or(false),
        }
    }

    /// Whether it keeps a token that `sign_out` revokes: also one without
    /// the plan's scope, which `ready` does not count. Reads local state.
    pub fn has_token(self) -> Result<bool, String> {
        match self {
            Self::Codex => native::login::has_token(),
        }
    }

    /// When its kept sign-in last changed, and its size: `signed_out`
    /// reads it again only then. None when it keeps none.
    pub fn changed_at(self) -> Option<(std::time::SystemTime, u64)> {
        match self {
            Self::Codex => native::login::changed_at(),
        }
    }

    /// Signs out, as `collab logout <id>` does; what came of it. Run off
    /// the UI thread: it asks the provider to end the sign-in, until stop.
    pub fn sign_out(self, stop: &AtomicBool) -> Result<String, String> {
        match self {
            Self::Codex => native::login::sign_out_here(stop).map(str::to_owned),
        }
    }

    pub fn models(self) -> Arc<[Model]> {
        match self {
            Self::Codex => native::models::kept(),
        }
    }

    /// Read and keep the models for the current sign-in. The caller owns
    /// cancellation and starts this only after an explicit user action.
    pub fn refresh_models(self, stop: &AtomicBool) -> Result<Arc<[Model]>, String> {
        match self {
            Self::Codex => {
                let (url, mut login) = native::auth::login()?;
                native::models::refresh(&url, &mut *login, stop)
            }
        }
    }

    /// Run off the UI thread. The UI owns the paste channel and sets stop
    /// when the user cancels. Open only the URL from `SignInEvent::Address`.
    pub fn sign_in(self, paste: &Receiver<String>, stop: &AtomicBool, fetch_models: bool, show: impl FnMut(SignInEvent<'_>)) -> Result<String, String> {
        match self {
            Self::Codex => native::login::interactive(paste, stop, fetch_models, show),
        }
    }

    /// Open the provider's sign-in address off the UI thread.
    pub fn open(self, url: &str, stop: &AtomicBool) -> bool {
        match self {
            Self::Codex => native::login::open(url, stop),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_return_address_with_no_scheme_or_localhost_is_the_same_address() {
        let want = "http://127.0.0.1:1455/auth/callback?code=c&state=s";
        for pasted in [
            want,
            " http://127.0.0.1:1455/auth/callback?code=c&state=s\n",
            "127.0.0.1:1455/auth/callback?code=c&state=s",
            "localhost:1455/auth/callback?code=c&state=s",
            "http://localhost:1455/auth/callback?code=c&state=s",
        ] {
            assert_eq!(return_address(pasted), want, "{pasted:?}");
            assert!(Provider::is_return_address(pasted), "{pasted:?}");
        }
        // another host, scheme or path is no return address
        for other in ["https://127.0.0.1:1455/auth/callback?code=c", "http://example.test:1455/auth/callback?x", "http://127.0.0.1:1455/other?x", "hello"] {
            assert!(!Provider::is_return_address(other), "{other:?}");
        }
    }
}
