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

//! A task's effort: one `effort: LEVEL` line, kept first in its criteria.
//! It is not a criterion, so nothing checks the work against it.

const LINES: [&str; 4] = ["effort: low", "effort: medium", "effort: high", "effort: xhigh"];
pub(crate) const EFFORT_PREFIX: &str = "effort:";

/// `None` is the member's default.
pub(crate) type TaskEffort = Option<&'static str>;

fn level(line: &'static str) -> &'static str {
    line[EFFORT_PREFIX.len()..].trim_start()
}

/// The effort in a task's stored lines.
pub(crate) fn task_effort(accept: &str) -> TaskEffort {
    accept.lines().find_map(|line| LINES.into_iter().find(|l| *l == line)).map(level)
}

/// A task's stored lines without its effort.
pub(crate) fn task_criteria(accept: &str) -> impl Iterator<Item = &str> {
    accept.lines().filter(|line| !LINES.contains(line))
}

/// Takes the effort line out of the lines given for a task. The outer `None`:
/// they have no such line.
pub(crate) fn take_effort(lines: &mut Vec<&str>) -> Result<Option<TaskEffort>, String> {
    let mut given = lines.iter().filter_map(|line| line.strip_prefix(EFFORT_PREFIX)).map(str::trim);
    let Some(value) = given.next() else { return Ok(None) };
    if given.next().is_some() {
        return Err("Use one `effort:` line in a task.".into());
    }
    let effort = match LINES.into_iter().map(level).find(|l| *l == value) {
        None if value != "default" => {
            return Err("A task's effort is `low`, `medium`, `high` or `xhigh`. Use `effort: default` to remove it. \
                        Only the user can give a member `max`, with /effort."
                .into());
        }
        effort => effort,
    };
    lines.retain(|line| !line.starts_with(EFFORT_PREFIX));
    Ok(Some(effort))
}

/// The lines to store.
pub(crate) fn with_effort(criteria: &[&str], effort: TaskEffort) -> String {
    let line = effort.and_then(|e| LINES.into_iter().find(|l| level(l) == e));
    line.iter().chain(criteria).copied().collect::<Vec<_>>().join("\n")
}

pub(crate) fn effort_name(effort: TaskEffort) -> &'static str {
    effort.unwrap_or("default")
}

pub(crate) fn effort_refused(effort: TaskEffort) -> String {
    format!("Only an advisor or the user can set a task's effort. Remove the line `effort: {}`.", effort_name(effort))
}

/// Always a notice's second line, so no title or criterion is taken for it.
pub(crate) fn effort_change(before: TaskEffort, after: TaskEffort) -> String {
    format!("Effort: {} → {}", effort_name(before), effort_name(after))
}
