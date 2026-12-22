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

//! A member's context: how full it is, in words, and when it is compacted.

use super::*;

/// How full a member's context is: a share of the window once the model's
/// size is known ("41%"), else the tokens.
pub(crate) fn context_share(tokens: u64, window: u64) -> Option<(String, u64)> {
    if tokens == 0 {
        return None;
    }
    if window == 0 {
        return Some((format!("{}K", tokens / 1000), 0));
    }
    let pct = tokens * 100 / window;
    Some((format!("{pct}%"), pct))
}

/// A member's context as its terminal card says it, "context 48% (97K of
/// 200K tokens)"; its tokens alone while they are not known.
pub(super) fn context_words(a: &Agent) -> String {
    let tokens = of_window(a);
    match context_share(a.context, a.window) {
        Some((share, _)) => format!("context {share} ({tokens} tokens)"),
        None => format!("{tokens} tokens"),
    }
}

/// Whether an OpenAI member's context is unknown because it compacted: its
/// size comes with its next request.
pub(crate) fn compacted(a: &Agent) -> bool {
    a.harness.features().records_requests && a.context == 0 && a.last_compact
}

/// A member's tokens of its window, "97K of 200K"; "? of 200K" from a
/// compaction until its next reply counts them (its context is 0),
/// "compacted · 200K" when the OpenAI member's last request was one.
pub(crate) fn of_window(a: &Agent) -> String {
    let window = k(a.window);
    match a.context {
        0 if compacted(a) => format!("compacted · {window}"),
        0 => format!("? of {window}"),
        t => format!("{} of {window}", k(t)),
    }
}

/// What the Context panel shows in place of a category table.
pub(crate) fn context_wait(a: &Agent, saved: bool) -> Option<String> {
    if let Some(reason) = a.harness.features().context_total_only {
        return Some(if a.window > 0 {
            format!("{} tokens. {reason}", of_window(a))
        } else if a.context > 0 {
            format!("{} tokens. {reason}", k(a.context))
        } else {
            reason.to_owned()
        });
    }
    match a.status {
        // An OpenAI member's context belongs to its session and survives a restart.
        Status::NotStarted | Status::Exited if !a.harness.features().records_requests => Some(format!("@{} is not running: it has no context", a.name)),
        _ if saved => None,
        _ if a.harness.features().records_requests => Some(unmeasured(a)),
        _ if a.window > 0 => Some(format!("{} tokens; its table by category comes once @{}'s turn ends", of_window(a), a.name)),
        _ => Some(format!("its table by category comes once @{}'s turn ends", a.name)),
    }
}

/// Whether a member is compacted: its context is past `at`, or past half
/// a smaller window. Every call reads the whole context, and with a 1M
/// window half of it would be 500k, which a member's context rarely
/// reaches: it would run on at 200k and more. A window not known yet (0,
/// before the first turn's end after a start) is taken as the smallest,
/// 200k, so a merge in that turn compacts too.
pub(super) fn compacts(context: u64, window: u64, at: u64) -> bool {
    let window = if window == 0 { 200_000 } else { window };
    context >= at.min(window / 2)
}

/// How far above its floor (`Agent::floor`) a member's context must be for
/// collab to compact it on its own. From `turns` since 2026-12-20 12:00:
/// a compaction cost $0.11 (claude, opus) to $0.31 (fable, short summary),
/// with 49 to 77 requests to the next one, and a cached read cost about
/// $0.5 per million tokens. 20k fewer tokens on each of 49 requests save
/// $0.49, more than the dearest compaction.
pub(super) const FLOOR_MARGIN: u64 = 20_000;

/// Whether a compaction collab asks for itself makes `context` smaller by
/// FLOOR_MARGIN; with no floor known, it is taken to.
pub(super) fn above_floor(context: u64, floor: Option<u64>) -> bool {
    floor.is_none_or(|f| context >= f + FLOOR_MARGIN)
}

/// The context past which a member whose branch just merged is compacted.
pub(crate) const COMPACT_AT: u64 = 100_000;

/// The context past which a member whose turn ended with no task under way
/// is compacted: such turns are many, and at 150k they compact half as
/// often as at 100k for more saved.
pub(super) const TURN_COMPACT_AT: u64 = 150_000;

/// The context past which a member with a task under way is compacted at
/// its turn's end. Not half a smaller window: there its program's own
/// limit comes first, and its work goes on whole until then. A replay of
/// five OpenAI writers' requests from 2026-12-19 to 2026-12-22 saved 12%
/// of their input with 67 more compactions; 250k saved 7%.
pub(super) const TASK_COMPACT_AT: u64 = 200_000;

/// What Spend says for context histories collab does not compact automatically.
pub(super) const NO_AUTO_COMPACT: &str = "collab does not auto-compact";

/// What Spend's context chart says, and whether it marks the merge
/// threshold: the thresholds only while a charted member is one collab
/// compacts, the members it does not compact named.
pub(crate) fn contexts_summary(charted: &[&Agent]) -> (String, bool) {
    let manual: Vec<String> = charted.iter().filter(|a| !a.harness.features().auto_compact).map(|a| format!("@{}", a.name)).collect();
    let marked = manual.len() < charted.len();
    let mut summary = "context at each turn's end".to_owned();
    if marked {
        summary.push_str(&format!(
            "; a merge compacts past {}K, a turn past {}K ({}K with a task); each only {}K above the size after a compaction",
            COMPACT_AT / 1000,
            TURN_COMPACT_AT / 1000,
            TASK_COMPACT_AT / 1000,
            FLOOR_MARGIN / 1000
        ));
    }
    if !manual.is_empty() {
        summary.push_str(&format!("; {NO_AUTO_COMPACT} {}", manual.join(", ")));
    }
    (summary, marked)
}

/// The context past which a member idle until shortly before its prompt
/// cache ends is compacted: a summary of ~28k written then costs less than
/// all of it written again after.
pub(super) const IDLE_COMPACT_AT: u64 = 50_000;

/// How long before its prompt cache ends an idle member is compacted.
pub(super) const IDLE_MARGIN: Duration = Duration::from_secs(600);
