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

use std::borrow::Cow;

use super::*;
use crate::store::{effort_change, take_effort, task_criteria, task_effort, with_effort};

pub(crate) enum PersonTaskChange<'a> {
    Edit { title: Option<&'a str>, accept: Option<&'a str> },
    Drop(&'a str),
    Reopen(&'a str),
}

pub(crate) fn person_task_actions(status: &str) -> &'static [&'static str] {
    match status {
        "open" => &["edit", "drop"],
        "claimed" => &["edit", "drop", "reopen"],
        "dropped" => &["reopen"],
        _ => &[],
    }
}

pub(super) fn keep_source<'a>(title: &'a str, before: &str) -> Result<Cow<'a, str>, &'static str> {
    // Older titles can name the source anywhere.
    fn sources(title: &str) -> impl Iterator<Item = &str> {
        title.match_indices("(from #").filter_map(|(at, prefix)| {
            let (id, _) = title[at + prefix.len()..].split_once(')')?;
            id.parse::<i64>().ok().map(|_| &title[at..at + prefix.len() + id.len() + 1])
        })
    }
    let from = sources(before).last();
    if sources(title).any(|given| Some(given) != from) {
        return Err("Do not change the task's source message. Use only the new title.");
    }
    Ok(match from.filter(|from| !title.contains(from)) {
        Some(from) => Cow::Owned(format!("{title} {from}")),
        None => Cow::Borrowed(title),
    })
}

/// Adds only the changed criteria to the notice: every member reads it.
pub(super) fn criteria_change(body: &mut String, before: &str, after: &str) {
    let listed = |list: &str, line: &str| list.lines().any(|l| l == line);
    let start = body.len();
    for (label, list, other) in [("Removed", before, after), ("Added", after, before)] {
        let mut lines = list.lines().filter(|line| !listed(other, line)).peekable();
        if lines.peek().is_some() {
            let _ = write!(body, "\n{label}:");
        }
        for line in lines {
            let _ = write!(body, "\n- {line}");
        }
    }
    if body.len() == start {
        body.push_str("\nOrder changed.");
        return;
    }
    let kept = after.lines().filter(|line| listed(before, line)).count();
    if kept > 0 {
        let _ = write!(body, "\nUnchanged: {kept}.");
    }
}

impl Hub {
    /// One change and one notice, under the same writer lock and transaction.
    pub(crate) fn person_task_change(&self, id: i64, person: &str, change: PersonTaskChange<'_>) -> stoolap::Result<Result<String, String>> {
        self.person_task_change_from(id, person, change, (None, None))
    }

    pub(crate) fn person_task_change_from(
        &self,
        id: i64,
        person: &str,
        change: PersonTaskChange<'_>,
        base: (Option<&str>, Option<&str>),
    ) -> stoolap::Result<Result<String, String>> {
        use PersonTaskChange::*;
        let stopped = || Ok(Err("The task change was stopped before it was saved.".into()));
        let Some(mut st) = self.lock_until(&self.state, || self.is_stopping()) else { return stopped() };
        let Some((status, owner, before, _)) = st.session.task(id)? else { return Ok(Err(format!("There is no task {id}."))) };
        let verb = match change {
            Edit { .. } => "edit",
            Drop(_) => "drop",
            Reopen(_) => "reopen",
        };
        let refused = || Ok(Err(format!("Cannot {verb} task {id}: it is {status}.")));
        let allowed = person_task_actions(&status).contains(&verb);
        if !allowed && !(status == "review" && matches!(change, Edit { accept: Some(_), .. })) {
            return refused();
        }
        let notice = |step| About { whom: owner.clone(), ..About::of(person, Some(id), Some(step)) };
        let (kind, body, about, reply) = match change {
            Edit { title, accept } => {
                let old = st.session.accept(id)?;
                if base.0.is_some_and(|s| s != before) || base.1.is_some_and(|s| s != old) {
                    return Ok(Err("The task changed while you edited it. Copy your draft before you close the form.".into()));
                }
                if title.is_some_and(|s| s.trim().is_empty() || s.contains(['\r', '\n'])) {
                    return Ok(Err("Enter a title on one line.".into()));
                }
                let title = match title.map(|title| keep_source(title, &before)).transpose() {
                    Ok(title) => title.unwrap_or(Cow::Borrowed(&before)),
                    Err(reason) => return Ok(Err(reason.into())),
                };
                let old_effort = task_effort(&old);
                let old_criteria: Vec<&str> = task_criteria(&old).collect();
                let (criteria, effort) = match accept {
                    None => (old_criteria.clone(), old_effort),
                    Some(accept) => {
                        let mut lines = accept.lines().collect();
                        let given = match take_effort(&mut lines) {
                            Ok(given) => given,
                            Err(why) => return Ok(Err(why)),
                        };
                        // the form shows the line, so there its absence removes it
                        let effort = given.unwrap_or(if base.1.is_some() { None } else { old_effort });
                        let effort_only = given.is_some() && lines.is_empty() && base.1.is_none();
                        (if effort_only { old_criteria.clone() } else { lines }, effort)
                    }
                };
                let required = st.session.review_accept(id, &old)?;
                if let Some(line) = required.lines().find(|line| !criteria.contains(line)) {
                    return Ok(Err(format!("Keep the review command in task {id}: {line}")));
                }
                let (step, field) = match (title != before, criteria != old_criteria) {
                    (true, true) => ("task.edit", "title and acceptance criteria"),
                    (true, false) => ("task.rename", "title"),
                    (false, true) => ("task.accept", "acceptance criteria"),
                    (false, false) if effort != old_effort => ("task.effort", "effort"),
                    (false, false) => return Ok(Ok(format!("Task {id} is unchanged."))),
                };
                if !allowed && step != "task.effort" {
                    return refused();
                }
                let mut body = format!("@{person} edited the {field} of task {id}");
                if title == before {
                    body.push('.');
                } else {
                    let _ = write!(body, ": {title}");
                }
                let mut reply = format!("Edited task {id}.");
                if effort != old_effort {
                    let change = effort_change(old_effort, effort);
                    let _ = write!(body, "\n{change}");
                    let _ = write!(reply, " {change}.");
                }
                if let Some(owner) = &owner {
                    let _ = write!(body, "\nOwner: @{owner}.");
                }
                if title != before {
                    let _ = write!(body, "\nTitle before: {before}\nTitle after: {title}");
                }
                if criteria != old_criteria {
                    let _ = write!(body, "\nCriteria before:\n{}\nCriteria after:\n{}", empty(&old_criteria.join("\n")), empty(&criteria.join("\n")));
                }
                // an effort wakes nobody: the owner's work stays as it is
                let about = if step == "task.effort" { About::of(person, Some(id), Some(step)) } else { notice(step) };
                if self.is_stopping() {
                    return stopped();
                }
                st.session.post_task_edit(&title, &with_effort(&criteria, effort), &required, st.next_msg, &body, &about)?;
                ("task", body, about, reply)
            }
            Drop(reason) | Reopen(reason) => {
                let reason = reason.trim();
                if reason.is_empty() || reason.lines().count() != 1 {
                    return Ok(Err("Enter a reason on one line.".into()));
                }
                let reopen = matches!(change, Reopen(_));
                let (step, past) = if reopen { ("drop.reopen", "reopened") } else { ("drop.drop", "dropped") };
                let about = notice(step);
                let mut body = format!("@{person} {past} task {id} ({before}): {reason}");
                if let Some(owner) = &owner {
                    let _ = write!(body, "\nPrevious owner: @{owner}.");
                }
                let mut reply = format!("Task {id} {past}.");
                if !reopen {
                    let mut parts = Vec::new();
                    st.session.parts(id, &mut parts)?;
                    if !parts.is_empty() {
                        let n = parts.len();
                        let _ = write!(reply, " {n} unfinished {} left as-is.", if n == 1 { "part" } else { "parts" });
                    }
                }
                if self.is_stopping() {
                    return stopped();
                }
                st.session.post_task_close_or_reopen(reopen, reason, st.next_msg, &body, &about)?;
                st.changes.retain(|c| c.0 != id);
                if reopen {
                    st.done_at.retain(|(task, _)| *task != id);
                }
                ("drop", body, about, reply)
            }
        };
        st.board_ok = false;
        self.publish_locked(st, SYSTEM, kind, &body, Some(person), about.whom.as_deref().filter(|o| *o != person), &about, false);
        Ok(Ok(reply))
    }
}

fn empty(text: &str) -> &str {
    if text.is_empty() { "(none)" } else { text }
}
