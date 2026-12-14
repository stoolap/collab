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
pub mod chat;
pub mod compatible;
pub mod failures;
pub mod group;
pub mod image;
pub mod limits;
pub mod member;
pub mod models;
pub mod oauth;
pub mod patch;
pub mod permit;
pub mod pricing;
pub mod responses;
pub mod rollout;
pub mod shell;
pub mod skills;
pub mod turn;

/// OpenAI's ChatGPT plan usage page (SIWC UI guidelines).
pub const MANAGE_USAGE: &str = "https://chatgpt.com/settings/usage";
pub const MANAGE_USAGE_LABEL: &str = "Manage ChatGPT usage";
const CYBER_REFUSAL_REASON: &str = "OpenAI blocked this request under its cybersecurity policy.";

use std::sync::atomic::AtomicBool;

use serde_json::Value;

/// The code of the refusal that says the plan's usage limit is reached:
/// collab sends no new request until the person chooses Retry.
pub const USAGE_LIMIT: &str = "subscription_sharing_usage_limit_exceeded";

/// The code of the refusal that says the plan's usage is not available now.
pub const USAGE_UNAVAILABLE: &str = "subscription_sharing_usage_unavailable";

/// The services (their urls) that refused a request of this process with
/// USAGE_LIMIT or USAGE_UNAVAILABLE: the plan's usage is low, and their
/// members make no suggestion until collab starts again.
static LOW: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Marks `url`'s plan usage as low when `code` says so.
pub(crate) fn mark_low(url: &str, code: Option<&str>) {
    if matches!(code, Some(USAGE_LIMIT | USAGE_UNAVAILABLE)) {
        let mut low = LOW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !low.iter().any(|u| u == url) {
            low.push(url.to_owned());
        }
    }
}

/// The most of the plan a guess may take: at or over it in any window, the
/// service's members make no suggestion.
const GUESS_UP_TO: f64 = 0.8;

/// Each service's plan usage as its answers told it: the sign-in they came
/// under (`sign_in` of Login), and each window's last value by its name.
static USED: std::sync::Mutex<Vec<Used>> = std::sync::Mutex::new(Vec::new());

struct Used {
    url: String,
    sign_in: Option<String>,
    windows: Vec<(String, f64)>,
}

/// Keeps what `url`'s answer under `sign_in` told of the plan's usage, each
/// window apart: a window it did not tell keeps its last value. Another
/// sign-in's values go.
pub(crate) fn mark_used(url: &str, sign_in: Option<String>, limits: &[crate::runtime::agents::Limit]) {
    let mut used = USED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let i = match used.iter().position(|u| u.url == url) {
        Some(i) => i,
        None => {
            used.push(Used { url: url.to_owned(), sign_in: sign_in.clone(), windows: Vec::new() });
            used.len() - 1
        }
    };
    let u = &mut used[i];
    if u.sign_in != sign_in {
        (u.sign_in, u.windows) = (sign_in, Vec::new());
    }
    for l in limits {
        match u.windows.iter_mut().find(|(n, _)| *n == l.name) {
            Some((_, v)) => *v = l.used,
            None => u.windows.push((l.name.clone(), l.used)),
        }
    }
}

/// Whether a request to `url` found the plan's usage low in this process,
/// or a window's last value under `sign_in` is GUESS_UP_TO or over.
pub(crate) fn low(url: &str, sign_in: Option<&str>) -> bool {
    LOW.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().any(|u| u == url)
        || USED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|u| u.url == url && u.sign_in.as_deref() == sign_in && u.windows.iter().any(|&(_, v)| v >= GUESS_UP_TO))
}

/// A call the model made to one of collab's own tools (post, read, task …).
pub struct Call<'a> {
    /// The member's session: a call is known again by it and `id`.
    pub session: &'a str,
    /// The model's id for the call: the same call delivered again has it.
    pub id: &'a str,
    pub name: &'a str,
    pub args: &'a Value,
}

/// What a tool call gives the model back.
#[derive(Debug, PartialEq, Eq)]
pub struct Output {
    pub text: String,
    pub is_error: bool,
}

/// collab's tools as an OpenAI member calls them, in its own process: the
/// call blocks its loop until the answer is there (a `wait` until it is
/// woken), or `stop` is set by /stop or its end, which it then answers.
pub trait Tools: Send {
    fn call(&mut self, call: &Call, stop: &AtomicBool) -> Output;

    /// The store kept the result of the last call, or could not: what the
    /// call read is read only once its result is kept.
    fn kept(&mut self, _kept: bool) {}
}
