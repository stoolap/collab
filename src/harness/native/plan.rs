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

//! Plan mode as a native member writes it: the plan between a
//! `<proposed_plan>` line and a `</proposed_plan>` line, which goes on its
//! card and not in the stream.

/// The id an Ask carries for a plan from plan mode: no call waits on it,
/// so its answer goes to the model as the user's next words.
pub const PLAN_ASK: &str = "plan:";

/// The plan in `text`: what stands between its last `<proposed_plan>` line
/// and the `</proposed_plan>` line after it, or the text's end, as codex-rs's
/// utils/stream-parser/src/proposed_plan.rs reads it; none if empty.
pub fn proposed(text: &str) -> Option<&str> {
    // the last block: each one opened puts the one before aside, as
    // extract_proposed_plan_text there does
    let (mut open, mut start, mut last) = (false, 0, None);
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let was = open;
        plan_line(&mut open, line);
        match (was, open) {
            (false, true) => start = at + line.len(),
            (true, false) => last = Some(&text[start..at]),
            _ => {}
        }
        at += line.len();
    }
    open.then(|| &text[start..]).or(last).map(str::trim).filter(|p| !p.is_empty())
}

/// Reads one line of a message: a tag line opens or closes a plan block.
/// True if the line shows in the stream: not a tag line, not in a block.
pub fn plan_line(open: &mut bool, line: &str) -> bool {
    let tag = line.trim();
    if *open {
        *open = tag != "</proposed_plan>";
        false
    } else {
        *open = tag == "<proposed_plan>";
        !*open
    }
}

/// `text` without its plan blocks and their tag lines: the plan shows on
/// its card only.
pub fn unplanned(text: &str) -> String {
    let mut open = false;
    text.split_inclusive('\n').filter(|line| plan_line(&mut open, line)).collect()
}
