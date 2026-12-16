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

use super::*;
use crate::store::PLAN_MEMBER;
use std::{io, path::Path};

pub(crate) const PLAN_CANCELLED: &str = "plan.cancelled";
pub(crate) const PLAN_TURN_CANCELLED: &str = "The user cancelled the plan. Do not submit a revised plan.";

pub(crate) enum MemberPlanVerdict {
    Approved,
    UserDecides,
    Stopped,
}

/// Never infer a plan's task from its author's claims or a mention in its text.
pub(crate) fn named_plan_task(plan: &str) -> Option<i64> {
    let task = plan.lines().next()?.strip_prefix("Task: ")?.trim_end();
    if !task.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    task.parse().ok().filter(|&n| n > 0)
}

impl Hub {
    pub(crate) fn cancel_plan(&self, post: i64, data: &Path, active_turn: impl FnOnce(&str) -> Option<Instant>) -> Result<(String, Option<Instant>), String> {
        let mut st = self.lock();
        let Some(plan) = st.session.parsed_plan(post).map_err(|e| e.to_string())? else { return Err(format!("No plan #{post}.")) };
        if !plan.step.can_cancel() {
            return Err(plan.step.closed_message().unwrap_or_else(|| format!("Plan #{post} cannot be cancelled now.")));
        }
        let author = plan.author;
        let turn = active_turn(&author);
        let marker = crate::platform::paths::planning_file(data, &author);
        // If a stop comes before the commit, the saved plan still waits.
        if let Err(e) = std::fs::remove_file(marker)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(format!("Could not remove its plan mode marker: {e}"));
        }
        let text = format!("The user cancelled plan #{post}. Do not start this work. Do not submit a revised plan.");
        let about = About { step: Some(PLAN_CANCELLED.into()), whom: Some(author.clone()), ..About::default() };
        if !st.session.post_plan_verdict(st.next_msg, post, &plan.raw, &text, &about).map_err(|e| e.to_string())? {
            return Err(format!("Plan #{post} changed. Read it again."));
        }
        if let Some(turn) = turn {
            st.cancelled_plan_turns.push((author.clone(), turn));
        }
        self.publish_locked(st, SYSTEM, "review", &text, None, Some(&author), &about, false);
        Ok((author, turn))
    }

    pub(crate) fn plan_turn_cancelled(&self, name: &str) -> bool {
        self.lock().cancelled_plan_turns.iter().any(|(member, _)| member == name)
    }

    pub(crate) fn next_plan_turn(&self, name: &str, previous: Instant) {
        self.lock().cancelled_plan_turns.retain(|(member, turn)| member != name || *turn != previous);
    }

    pub(crate) fn keep_plan_mode(&self, name: &str, file: &Path) -> Result<bool, String> {
        let st = self.lock();
        if st.cancelled_plan_turns.iter().any(|(member, _)| member == name) {
            return Err(PLAN_TURN_CANCELLED.into());
        }
        if file.exists() {
            return Ok(false);
        }
        file.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(file, ""))
            .map_err(|e| format!("plan_mode refused: collab cannot keep the plan mode: {e}"))?;
        Ok(true)
    }

    /// The two user controls share this path. No member tool can grant access.
    pub(crate) fn change_plan_delegation(&self, root: i64, revoke: bool) -> stoolap::Result<bool> {
        let Some(st) = self.lock_until(&self.state, || self.is_stopping()) else { return Ok(false) };
        let Some(person) = st.person.as_deref() else { return Ok(false) };
        let body = if revoke {
            format!("@{person} revoked plan approval for task {root}.")
        } else {
            format!("@{person} delegated plan approval for task {root}. Put Task: N on the first line of a plan to name a task you hold in this tree.")
        };
        let step = if revoke { "plan.revoke" } else { "plan.delegate" };
        let about = About::of(person, Some(root), Some(step));
        let through = (!revoke).then_some(st.next_task - 1);
        if !st.session.post_plan_delegation(st.next_msg, root, through, &body, &about)? {
            return Ok(false);
        }
        self.publish_locked(st, SYSTEM, "task", &body, None, None, &about, false);
        Ok(true)
    }

    /// Recheck the grant and task ownership under the writer lock. A revoke
    /// or give-back that gets this lock first leaves the decision to the user.
    pub(crate) fn approve_member_plan(&self, id: i64, reviewer: &str, detail: &str, stop: impl Fn() -> bool) -> stoolap::Result<MemberPlanVerdict> {
        use MemberPlanVerdict::*;
        let Some(st) = self.lock_until(&self.state, || self.is_stopping() || stop()) else { return Ok(Stopped) };
        let s = &st.session;
        let Some(crate::store::PlanState { author, step, reviewer: assigned, .. }) = s.parsed_plan(id)? else { return Ok(UserDecides) };
        if step != crate::store::PlanStep::Review || author == reviewer || assigned.as_deref() != Some(reviewer) {
            return Ok(UserDecides);
        }
        let Some((root, body)) = s.scoped_plan(id)? else { return Ok(UserDecides) };
        let Some(task) = named_plan_task(&body) else { return Ok(UserDecides) };
        let Some(scope) = s.plan_scope(task, &author)?.filter(|scope| scope.root == root) else { return Ok(UserDecides) };
        if s.has_later_plan(&author, id)? {
            return Ok(UserDecides);
        }
        let mut verdict = format!("@{reviewer} approved plan #{id} by @{author} under the delegation for task {root}");
        if let Some(by) = scope.added_late_by {
            let _ = write!(verdict, "; task {task} was added after it by @{by}");
        }
        verdict.push_str(detail);
        let about = About { whom: Some(author.clone()), ..About::of(reviewer, Some(root), Some(PLAN_MEMBER)) };
        if self.is_stopping() || stop() {
            return Ok(Stopped);
        }
        if !s.post_plan_verdict(st.next_msg, id, "plan.review", &verdict, &about)? {
            return Ok(UserDecides);
        }
        self.publish_locked(st, SYSTEM, "review", &verdict, None, Some(&author), &about, false);
        Ok(Approved)
    }
}

#[cfg(test)]
mod tests {
    use super::{MemberPlanVerdict::*, *};

    #[test]
    fn scope_uses_only_the_first_line() {
        assert_eq!(named_plan_task("Task: 12\r\n\r\nPlan."), Some(12));
        for plan in ["Plan.\nTask: 12", "Task: +12", "Task: 12 (part of 9)", "Task: 0", "Task: ", "Task: 9223372036854775808"] {
            assert_eq!(named_plan_task(plan), None, "{plan}");
        }
    }

    #[test]
    fn the_saved_member_verdict_has_exactly_one_notice() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        s.add_task(9, "Parser", "robin", None, None).unwrap();
        let hub = Hub::new(s).unwrap();
        hub.set_person("robin");
        assert!(hub.change_plan_delegation(9, false).unwrap());
        hub.write(|s| {
            s.add_task(12, "Lexer", "ann", Some(9), None).unwrap();
            assert!(s.claim(12, "alice", &mut String::new()).unwrap().is_none());
        });
        let about = About { task: Some(9), step: Some("plan.review".into()), whom: Some("bob".into()), ..About::default() };
        let plan = hub.post_about("alice", "plan", "Task: 12\n\nPlan.", &about).unwrap();
        assert!(matches!(hub.approve_member_plan(plan, "bob", ": Checks pass.", || true).unwrap(), Stopped));
        assert!(matches!(hub.approve_member_plan(plan, "ann", ": Checks pass.", || false).unwrap(), UserDecides));
        assert!(matches!(hub.approve_member_plan(plan, "bob", ": Checks pass.", || false).unwrap(), Approved));
        assert!(matches!(hub.approve_member_plan(plan, "bob", ": Checks pass.", || false).unwrap(), UserDecides));
        let mut notices = Vec::new();
        hub.read(|s| {
            assert_eq!(s.pending_member_plans().unwrap(), [(plan, "alice".to_owned())]);
            s.messages_after(plan, 10, &mut notices).unwrap();
        });
        assert_eq!(notices.len(), 1);
        assert!(notices[0].body.contains("delegation for task 9; task 12 was added after it by @ann"));
    }
}
