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
    InvalidAddress,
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
        let Some((host, path)) = text.trim().strip_prefix("http://127.0.0.1:").and_then(|s| s.split_once('/')) else { return false };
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

    pub fn models(self) -> Arc<[Model]> {
        match self {
            Self::Codex => native::models::kept(),
        }
    }

    /// Run off the UI thread. The UI owns the paste channel and sets stop
    /// when the user cancels. Open only the URL from `SignInEvent::Address`.
    pub fn sign_in(self, paste: &Receiver<String>, stop: &AtomicBool, show: impl FnMut(SignInEvent<'_>)) -> Result<String, String> {
        match self {
            Self::Codex => native::login::interactive(paste, stop, show),
        }
    }

    /// Open the provider's sign-in address off the UI thread.
    pub fn open(self, url: &str, stop: &AtomicBool) -> bool {
        match self {
            Self::Codex => native::login::open(url, stop),
        }
    }
}
