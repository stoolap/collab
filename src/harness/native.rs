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

//! The tools of a member that collab runs in its own process, for any
//! provider: a command, a patch, an image, the person's skills and the
//! permission rules. A provider's harness sends their results to its own
//! service in its own format.

// a panic here ends a member's turn: production code returns errors
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod jobs;
pub mod patch;
pub mod plan;
pub mod prompt;
pub mod run;
pub mod shell;
pub mod skills;
pub mod thread;

use std::sync::atomic::AtomicBool;

use serde_json::Value;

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

/// collab's tools as a native member calls them, in its own process: the
/// call blocks its loop until the answer is there (a `wait` until it is
/// woken), or `stop` is set by /stop or its end, which it then answers.
pub trait Tools: Send {
    fn call(&mut self, call: &Call, stop: &AtomicBool) -> Output;

    fn browser(&self, _call: &Call, _stop: &AtomicBool, _sites: bool) -> (Output, Option<run::Images>) {
        (run::error("Browser refused: this session has no browser. No step ran.".into()), None)
    }

    fn compare_shots(
        &self,
        _args: &Value,
        _dir: &std::path::Path,
        _mode: &str,
        _provider: &str,
        _stop: &AtomicBool,
    ) -> Result<crate::runtime::media::shots::Comparison, String> {
        Err("Collab's screenshot tool is not here.".into())
    }

    /// The session saved a replacement tool list at compaction.
    fn keep_capabilities(&mut self, _questions: bool, _task_edits: bool) {}

    /// Send any definition changes found by a tool offer to the group.
    fn report_mcp_changes(&mut self, _offer: &mut crate::mcp_tools::Offer) {}

    /// The store kept the result of the last call, or could not: what the
    /// call read is read only once its result is kept.
    fn kept(&mut self, _kept: bool) {}
}
