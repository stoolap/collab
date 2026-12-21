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
