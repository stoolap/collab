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

use std::path::Path;
use std::time::Duration;

pub(crate) const CLAIM_START: &str = "claim.task_context";
pub(crate) const END_TURN: &str = "\nEnd your turn. Your next turn starts in a new conversation with this task record.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Setting {
    Off,
    On,
    Conflict,
}

pub(crate) fn setting(data: &Path, member: &str) -> Setting {
    let vars = super::worktree::vars_in(data, member);
    let on = |name| vars.iter().rfind(|(k, _)| k == name).is_some_and(|(_, v)| v == "1");
    if !on("COLLAB_TASK_CONTEXT") {
        Setting::Off
    } else if on("COLLAB_CLAUDE_SEARCH") {
        Setting::Conflict
    } else {
        Setting::On
    }
}

/// A dirty or unavailable worktree cannot prove that it is safe to leave
/// this conversation. Bound both Git reads and stop their process groups.
pub(crate) fn clean_head(dir: &Path, stop: impl Fn() -> bool) -> Option<String> {
    const WAIT: Duration = Duration::from_secs(1);
    let git = |args: &[&str]| super::hub::git_out_within(dir, args, WAIT, &stop);
    let head = git(&["rev-parse", "--verify", "HEAD"])?;
    let status = git(&["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain=v1", "--untracked-files=normal"])?;
    (status.is_empty() && !head.is_empty()).then_some(head)
}
