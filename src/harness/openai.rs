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

//! A member collab runs itself, with no program of its own: its model is
//! called from here and its tools are collab's functions. The commands it runs are its only processes.

// a panic here ends a member's turn: production code returns errors
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod api_key;
pub mod auth;
pub mod failures;
pub mod limits;
pub mod member;
pub mod models;
pub mod oauth;
pub use crate::openai_accounting::pricing;
pub mod responses;
pub mod rollout;
pub mod turn;

use super::native::{Output, Tools, skills};

/// OpenAI's ChatGPT plan usage page (SIWC UI guidelines).
pub const MANAGE_USAGE: &str = "https://chatgpt.com/settings/usage";
pub const MANAGE_USAGE_LABEL: &str = "Manage ChatGPT usage";
const CYBER_REFUSAL_REASON: &str = "OpenAI blocked this request under its cybersecurity policy.";

/// The code of the refusal that says the plan's usage limit is reached:
/// collab sends no new request until the person chooses Retry.
pub const USAGE_LIMIT: &str = "subscription_sharing_usage_limit_exceeded";

/// The code of the refusal that says the plan's usage is not available now.
pub const USAGE_UNAVAILABLE: &str = "subscription_sharing_usage_unavailable";

/// The most of the plan a guess may take: at or over it in any window, the
/// service's members make no suggestion.
const GUESS_UP_TO: f64 = 0.8;

/// The sign-in that owns a plan quota observation. Do not keep its token.
#[derive(PartialEq, Eq)]
pub enum QuotaId {
    Signed { account: String, generation: String },
    Token([u8; 32]),
}

impl QuotaId {
    fn of_token(token: &str) -> Option<Self> {
        ring::digest::digest(&ring::digest::SHA256, token.as_bytes()).as_ref().try_into().ok().map(Self::Token)
    }
}

/// Share a quota only for one service, account and sign-in generation.
static QUOTAS: std::sync::Mutex<Vec<Quota>> = std::sync::Mutex::new(Vec::new());

struct Quota {
    url: String,
    id: QuotaId,
    refused: bool,
    windows: Vec<(String, f64)>,
}

/// Keep an observation under the credential that sent the request. A
/// late reply must not replace observations for a different sign-in.
pub(crate) fn observe(url: &str, login: &dyn auth::Login, code: Option<&str>, limits: &[crate::runtime::agents::Limit]) {
    let refused = matches!(code, Some(USAGE_LIMIT | USAGE_UNAVAILABLE));
    if !refused && limits.is_empty() {
        return;
    }
    let Some(id) = login.quota_id() else { return };
    let mut quotas = QUOTAS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let i = match quotas.iter().position(|q| q.url == url && q.id == id) {
        Some(i) => i,
        None => {
            quotas.push(Quota { url: url.to_owned(), id, refused: false, windows: Vec::new() });
            quotas.len() - 1
        }
    };
    let quota = &mut quotas[i];
    quota.refused |= refused;
    for l in limits {
        match quota.windows.iter_mut().find(|(n, _)| *n == l.name) {
            Some((_, v)) => *v = l.used,
            None => quota.windows.push((l.name.clone(), l.used)),
        }
    }
}

/// A refusal or high usage under this sign-in suppresses suggestions.
pub(crate) fn low(url: &str, login: &dyn auth::Login) -> bool {
    let Some(id) = login.quota_id() else { return false };
    QUOTAS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|q| q.url == url && q.id == id && (q.refused || q.windows.iter().any(|&(_, v)| v >= GUESS_UP_TO)))
}
