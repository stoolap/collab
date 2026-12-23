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

//! OpenAI request accounting shared by the harness and the store.

use std::time::Duration;

use serde::Deserialize;

pub mod pricing;

/// The effective API identity for one run. Keep only its fingerprint.
#[derive(Default)]
pub(crate) struct Selection {
    pub(crate) api: Option<([u8; 32], u64)>,
    pub(crate) warned: bool,
    #[cfg(test)]
    pub(crate) test_api: Option<TestApi>,
}

#[cfg(test)]
pub(crate) struct TestApi {
    pub(crate) url: String,
    pub(crate) home: std::path::PathBuf,
    pub(crate) env: Option<String>,
}

/// The tokens a response took.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Usage {
    #[serde(rename = "input_tokens")]
    pub input: u64,
    #[serde(rename = "output_tokens")]
    pub output: u64,
    #[serde(rename = "input_tokens_details", default, deserialize_with = "cached")]
    pub cached: u64,
    #[serde(rename = "output_tokens_details", default, deserialize_with = "reasoning")]
    pub reasoning: u64,
    /// The speed the service served the response at, which sets its price:
    /// from the response, not from its usage. None: it did not say.
    #[serde(skip)]
    pub tier: Option<Tier>,
}

/// A request's processing tier, as its `service_tier` names it. A fast
/// request can come back standard, and is then billed standard
/// (developers.openai.com/api/docs/guides/priority-processing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Standard,
    Fast,
    /// Ultrafast at its first price, through February 28, 2027 Pacific.
    UltrafastIntro,
    /// Ultrafast at its price from March 1, 2027 Pacific.
    Ultrafast,
    /// One this collab does not know: no price.
    Other,
}

impl Tier {
    /// A `service_tier` by its name; `sent_at` gives it the price of its day.
    pub fn named(name: &str) -> Self {
        match name {
            "default" => Self::Standard,
            "priority" => Self::Fast,
            "ultrafast" => Self::Ultrafast,
            _ => Self::Other,
        }
    }

    /// The tier of a request sent at `at`, not of one answered then.
    pub fn sent_at(self, at: chrono::DateTime<chrono::Utc>) -> Self {
        match self {
            // March 1, 2027 00:00 PST
            Self::Ultrafast if at.timestamp() < 1_803_888_000 => Self::UltrafastIntro,
            tier => tier,
        }
    }

    /// The `tier` column's word; none: standard, and every row from before
    /// the column.
    pub fn kept(self) -> Option<&'static str> {
        match self {
            Self::Standard => None,
            Self::Fast => Some("fast"),
            Self::UltrafastIntro => Some("ultrafast_intro"),
            Self::Ultrafast => Some("ultrafast"),
            Self::Other => Some("other"),
        }
    }

    pub fn of_kept(word: Option<&str>) -> Self {
        match word {
            None => Self::Standard,
            Some("fast") => Self::Fast,
            Some("ultrafast_intro") => Self::UltrafastIntro,
            Some("ultrafast") => Self::Ultrafast,
            Some(_) => Self::Other,
        }
    }
}

fn cached<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    struct Details {
        #[serde(default)]
        cached_tokens: u64,
    }
    Ok(Option::<Details>::deserialize(d)?.map_or(0, |x| x.cached_tokens))
}

fn reasoning<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    struct Details {
        #[serde(default)]
        reasoning_tokens: u64,
    }
    Ok(Option::<Details>::deserialize(d)?.map_or(0, |x| x.reasoning_tokens))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApiLimits {
    pub requests: ApiLimit,
    pub tokens: ApiLimit,
    pub project_tokens: ApiLimit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApiLimit {
    pub limit: Option<u64>,
    pub remaining: Option<u64>,
    pub reset: Option<Duration>,
}

/// The authentication and response policy for one request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    Plan,
    Api,
}
