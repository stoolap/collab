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

//! What the screen asks a provider, other than its sign-in: its models,
//! credential and API key, its usage, limits and prices, and its members'
//! windows. The screen names no provider's module.

use std::io;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;

use super::openai;
pub use super::sign_in::Provider;
use crate::runtime::agents::Limit;
use crate::runtime::hub::Hub;
pub use openai::auth::Route;
pub use openai::models::ApiModel;
pub use openai::pricing::Estimate;
#[cfg(test)]
pub(crate) use openai::pricing::Total;
pub use openai::responses::ApiLimits;

/// The credential a provider's members would use now.
pub enum Access {
    /// The plan's sign-in, which allows the plan's use.
    Plan,
    /// An API key, and the models it lists: None when it cannot list them.
    Api(Option<Vec<String>>),
    /// No sign-in and no API key.
    Missing,
    /// A credential that cannot be used.
    Unavailable,
}

impl Provider {
    /// The credential its members would use now. Reads local state.
    pub fn access(self) -> Access {
        match self {
            Self::Codex => match openai::auth::credential() {
                Ok(openai::auth::Credential::Plan(plan)) if plan.allows_plan() => Access::Plan,
                Ok(openai::auth::Credential::Api { models, .. }) => Access::Api(models),
                Err(error) if error.need() == super::sign_in::Need::Missing => Access::Missing,
                _ => Access::Unavailable,
            },
        }
    }

    /// The models its API key lists, known ones first: None when its members
    /// use the plan, or no API key.
    pub fn api_catalog(self) -> Option<Vec<String>> {
        match self {
            Self::Codex => openai::auth::api_catalog(),
        }
    }

    /// The API models `ids` offers, known ones first with their windows;
    /// with no `ids`, the models collab knows.
    pub fn api_models(self, ids: Option<&[String]>) -> Vec<ApiModel<'_>> {
        match self {
            Self::Codex => openai::models::api_models(ids),
        }
    }

    /// The member model that runs on its model `slug`.
    pub fn member_model(self, slug: &str) -> String {
        match self {
            Self::Codex => format!("{}{slug}", openai::member::FEATURES.prefix),
        }
    }

    /// Its model's slug in the member model `model`: None when `model` is
    /// not one of its own.
    pub fn model_slug(self, model: &str) -> Option<&str> {
        match self {
            Self::Codex => model.strip_prefix(openai::member::FEATURES.prefix),
        }
    }

    /// Whether collab does not know the context window of its API model in
    /// the member model `model`.
    pub fn api_window_unknown(self, model: &str) -> bool {
        self.model_slug(model).is_some_and(|slug| match self {
            Self::Codex => openai::models::api_model(slug).0.is_none(),
        })
    }

    /// Chooses its members' route from the kept credential, and tells `hub`.
    pub fn settle_route(self, hub: &Arc<Hub>) {
        match self {
            Self::Codex => {
                let _ = openai::auth::effective(Some(hub));
            }
        }
    }

    /// When its saved API key last changed, and its size: None with none.
    pub fn key_changed_at(self) -> Option<(std::time::SystemTime, u64)> {
        match self {
            Self::Codex => openai::api_key::changed_at(),
        }
    }

    /// Checks the API key `input` and saves it; what came of it. Run off the
    /// UI thread, until stop. No error includes `input`.
    pub fn save_key(self, input: String, stop: &AtomicBool) -> Result<String, String> {
        match self {
            Self::Codex => openai::api_key::save_here(input, stop),
        }
    }

    /// Removes its saved API key; what came of it.
    pub fn remove_key(self) -> Result<String, String> {
        match self {
            Self::Codex => openai::api_key::remove_here(),
        }
    }

    /// The source of the API key its members go on with after a sign-out:
    /// None when they stop.
    pub fn key_after_sign_out(self) -> Option<&'static str> {
        match self {
            Self::Codex => openai::auth::key_after_sign_out(),
        }
    }

    /// The context window of the member model `model` on `route`: 0 when
    /// unknown.
    pub fn window(self, model: &str, route: Route) -> u64 {
        match self {
            Self::Codex => openai::member::window(model, route),
        }
    }

    /// The tokens a context holds when it is compacted, for `window` on
    /// `route`.
    pub fn compact_at(self, window: Option<u64>, route: Route) -> u64 {
        match self {
            Self::Codex => openai::turn::compact_at(window, route),
        }
    }

    /// The tokens a session's kept prompt takes, estimated: its system
    /// prompt, AGENTS.md, skill list and tools.
    pub fn prompt_tokens(self, instructions: &str, tools: Option<String>) -> [u64; 4] {
        match self {
            Self::Codex => openai::member::prompt_tokens(instructions, tools),
        }
    }

    /// A new name for session `from`, unique to now, to put its rows aside.
    pub fn aside_session(self, from: &str) -> String {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        match self {
            Self::Codex => format!("{from}~{}{nanos:x}", openai::member::SESSION),
        }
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
}
