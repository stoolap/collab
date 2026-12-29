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

use super::{Session, int, text};
use std::collections::HashMap;

const LINES: [&str; 4] = ["effort: low", "effort: medium", "effort: high", "effort: xhigh"];
const EFFORT_PREFIX: &str = "effort:";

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

/// A task effort line's value, with an ASCII case-insensitive prefix.
pub(crate) fn effort_value(line: &str) -> Option<&str> {
    let (prefix, value) = line.split_at_checked(EFFORT_PREFIX.len())?;
    prefix.eq_ignore_ascii_case(EFFORT_PREFIX).then_some(value.trim())
}

/// Takes the effort line out of the lines given for a task. The outer `None`:
/// they have no such line.
pub(crate) fn take_effort(lines: &mut Vec<&str>) -> Result<Option<TaskEffort>, String> {
    let mut given = lines.iter().filter_map(|line| effort_value(line));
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
    lines.retain(|line| effort_value(line).is_none());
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

/// The claimed task that came to a member last, by a claim, a due time or a
/// return. The owner is the task's row, not a name in the notice: a failed
/// check's return names no `whom`.
const LAST_CLAIMED: &str = "SELECT t.id, t.accept, t.quick FROM tasks t LEFT JOIN messages m ON m.task = t.id \
    AND (m.kind IN ('claim', 'assign') OR m.step IN ('review.back', 'check.back', 'task.due')) \
    WHERE t.owner = $1 AND t.status = 'claimed' ORDER BY COALESCE(m.id, 0) DESC, t.id DESC LIMIT 1";

/// Always a notice's second line, so no title or criterion is taken for it.
pub(crate) fn effort_change(before: TaskEffort, after: TaskEffort) -> String {
    format!("Effort: {} → {}", effort_name(before), effort_name(after))
}

/// The change that a task's notice tells, "low → high".
pub(crate) fn changed_effort(notice: &str) -> Option<&str> {
    notice.lines().nth(1)?.strip_prefix("Effort: ")
}

impl Session {
    /// Who changed task `id`'s effort last; none: it came with the task.
    pub(super) fn effort_setter(&self, id: i64) -> stoolap::Result<Option<String>> {
        let mut rows = self.db.query(
            "SELECT actor, body FROM messages WHERE task = $1 AND step IN ('task.effort', 'task.accept', 'task.edit', 'task.rename') ORDER BY id DESC",
            (id,),
        )?;
        while rows.advance() {
            let row = rows.current_row();
            if changed_effort(text(row, 1)).is_some() {
                return Ok(Some(text(row, 0).to_owned()));
            }
        }
        rows.error().map_or(Ok(None), Err)
    }

    /// The task that sets the effort of member `name`, and the effort: of its
    /// claimed tasks, the one that came to it last, by a claim, a due time or
    /// a return. `None`: it holds none, or that task has no effort.
    pub(crate) fn member_effort(&self, name: &str) -> stoolap::Result<Option<(i64, &'static str)>> {
        let mut rows = self.db.query(LAST_CLAIMED, (name,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let row = rows.current_row();
        Ok(effective_effort(text(row, 1), quick(row, 2)).map(|effort| (int(row, 0), effort)))
    }

    /// Of the claimed tasks of member `name`, the one that came to it last.
    pub(crate) fn last_claimed(&self, name: &str) -> stoolap::Result<Option<i64>> {
        let mut rows = self.db.query(LAST_CLAIMED, (name,))?;
        let task = rows.advance().then(|| int(rows.current_row(), 0));
        rows.error().map_or(Ok(task), Err)
    }

    /// The effort of each task on the board that has one.
    pub(crate) fn board_efforts(&self) -> stoolap::Result<HashMap<i64, &'static str>> {
        let mut rows = self.db.query(
            "SELECT id, accept, quick FROM tasks WHERE status IN ('open', 'claimed', 'review', 'scheduled') AND (accept LIKE 'effort: %' OR quick = TRUE)",
            (),
        )?;
        let mut efforts = HashMap::new();
        while rows.advance() {
            let row = rows.current_row();
            efforts.extend(effective_effort(text(row, 1), quick(row, 2)).map(|effort| (int(row, 0), effort)));
        }
        rows.error().map_or(Ok(efforts), Err)
    }
}

fn quick(row: &stoolap::Row, at: usize) -> bool {
    row.get(at).and_then(stoolap::Value::as_boolean).unwrap_or(false)
}

fn effective_effort(accept: &str, quick: bool) -> TaskEffort {
    task_effort(accept).or(quick.then_some("low"))
}
