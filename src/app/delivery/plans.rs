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

//! A plan's way to its verdict: the wait for the person, the approval or
//! the return, the cancel, and its author's way out of plan mode.

use super::*;

pub(in crate::app) fn waiting_plan_post(body: &str) -> Option<i64> {
    body.split_once("plan #")?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

pub(super) const PLAN_LEFT: &str = "Collab took you out of plan mode.";
pub(super) const PLAN_CANCEL_HINT: &str = "To cancel, open the plan in the stream.";

impl App {
    /// collab's notice that a plan now waits for the person: the plan post
    /// itself is for them from now, in My messages with its Approve, as no
    /// member posts them a second message for it. Its entry.
    pub(in crate::app) fn plan_waits(&mut self, body: &str, about: &crate::store::About) -> Option<usize> {
        if about.step.as_deref() != Some(crate::runtime::server::PLAN_WAITS) {
            return None;
        }
        let n = waiting_plan_post(body)?;
        if self.review.formal_plans.get(&n) == Some(&false) {
            return None;
        }
        let ix = self.entries.iter().rposition(|e| e.post == n && is_plan(e))?;
        self.entries[ix].kind = Kind::Post { to_me: true };
        self.review_target_changed(n);
        self.surface.web_tasks.get_mut().clear();
        // A verdict can arrive before its earlier notice is drawn.
        self.review.formal_plans.entry(n).or_insert(true).then_some(ix)
    }

    pub(crate) fn closed_plan(&self, post: i64) -> Option<String> {
        self.review.closed_plans.get(&post).and_then(|step| step.closed_message())
    }

    pub(in crate::app) fn show_closed_plan(&mut self, post: i64, step: crate::store::PlanStep) {
        self.review.closed_plans.insert(post, step);
        self.review.cancellable_plans.remove(&post);
        if self.review.cancel_plan == Some(post) {
            self.review.cancel_plan = None;
        }
        if let Some(e) = self.entries.iter_mut().rev().find(|e| e.post == post) {
            e.kind = Kind::Post { to_me: false };
        }
        self.read_plan_verdict(post);
    }

    pub(in crate::app) fn read_plan_verdict(&mut self, post: i64) {
        self.review.formal_plans.insert(post, false);
        self.surface.web_tasks.get_mut().clear();
        self.review_target_changed(post);
        // the verdict answers the plan Tern's window holds, even from the
        // Plan panel over it: the window may go back
        if self.surface.held.and_then(|s| self.entry_index(s)).is_some_and(|h| self.thread(h).iter().any(|&j| self.entries[j].post == post)) {
            self.surface.held = None;
        }
        if self.plan.as_ref().is_some_and(|(i, _)| self.entries[*i].post == post) && self.noting.as_ref().is_some_and(|n| n.0 == Self::PLAN_BACK) {
            self.drop_note();
        }
        self.unread.retain(|&i| {
            let e = &self.entries[i];
            e.post != post
                && !(e.about.step.as_deref() == Some(crate::runtime::server::PLAN_WAITS) && waiting_plan_post(&e.detail) == Some(post))
                && !(e.text.starts_with("[review] ") && tsp::answers(&e.detail) == Some(post))
        });
    }

    /// A saved verdict can survive a stop before the screen applies it. Use
    /// the same exit path as a user approval, but only for the latest plan.
    pub(super) fn apply_member_plan(&mut self, author: &str, post: i64) -> bool {
        let pending = self.hub.read(|s| {
            let member = s.parsed_plan(post)?.is_some_and(|p| p.author == author && p.step == crate::store::PlanStep::Member);
            Ok::<_, stoolap::Error>(member && !s.has_later_plan(author, post)?)
        });
        match pending {
            Ok(true) => self.plan_settled(post, true) == Some(true),
            Ok(false) => false,
            Err(e) => {
                self.error(format!("could not read the saved verdict for plan #{post}: {e}"));
                false
            }
        }
    }

    pub(in crate::app) fn recover_member_plans(&mut self, told: &mut Vec<(String, i64, String)>) {
        let pending = match self.hub.read(|s| s.pending_member_plans()) {
            Ok(pending) => pending,
            Err(e) => return self.error(format!("could not read saved plan verdicts: {e}")),
        };
        for (post, name) in pending {
            if agents::find(&self.agents, &name).is_some() && self.apply_member_plan(&name, post) {
                told.push((name, 0, format!("[collab] {PLAN_LEFT} Read the verdict for plan #{post}.")));
            }
        }
    }

    /// The verdict on message `post`: when it is a plan from plan
    /// mode not yet approved, approved its author leaves plan mode, sent back
    /// it stays. Some(ok) then; None for any other message.
    pub(in crate::app) fn plan_settled(&mut self, post: i64, ok: bool) -> Option<bool> {
        let settled = self.hub.write(|s| -> Result<_, String> {
            let Some(crate::store::PlanState { author, step, raw, .. }) = s.parsed_plan(post).map_err(|e| e.to_string())? else { return Ok(None) };
            if let Some(message) = step.closed_message() {
                return Err(message);
            }
            if !step.active() {
                return Ok(None);
            }
            // Remove the marker first. If a stop intervenes, the saved plan still waits.
            if ok
                && let Err(e) = std::fs::remove_file(crate::platform::paths::planning_file(&self.paths.data, &author))
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(format!("Its plan mode marker: {e}"));
            }
            let changed = s.transition_plan(post, &raw, if ok { "plan.approved" } else { "plan.back" }).map_err(|e| e.to_string())?;
            Ok(changed.then_some(author))
        });
        let author = match settled {
            Ok(Some(author)) => author,
            Ok(_) => return None,
            Err(e) => {
                self.error(format!("could not settle plan #{post}: {e}"));
                return None;
            }
        };
        self.review.plan_verdicts.insert(post, ok);
        self.read_plan_verdict(post);
        if ok {
            self.review.cancellable_plans.remove(&post);
        } else {
            self.info(PLAN_CANCEL_HINT.into());
        }
        if ok
            && let Some(a) = self.agents.iter_mut().find(|a| a.name == author)
            && let Err(e) = a.leave_plan(&self.opts)
        {
            self.error(format!("could not take @{author} out of plan mode: {e}"));
        }
        Some(ok)
    }

    pub(in crate::app) fn cancel_plan(&mut self, post: i64) {
        let active_turn = |name: &str| {
            self.agents.iter().find(|a| a.name == name && matches!(a.status, Status::Working | Status::Asking)).and_then(|a| {
                let planning =
                    a.planning || (a.harness.features().plan_marker.is_some() && crate::platform::paths::planning_file(&self.paths.data, name).is_file());
                if planning { a.since } else { None }
            })
        };
        let (author, turn) = match self.hub.cancel_plan(post, &self.paths.data, active_turn) {
            Ok(cancelled) => cancelled,
            Err(e) => return self.info(e),
        };
        self.show_closed_plan(post, crate::store::PlanStep::Cancelled);
        if let Some(i) = agents::find(&self.agents, &author) {
            if let Some(turn) = turn {
                self.agents[i].cancelled_plan_turn = Some(turn);
                self.interrupt(std::slice::from_ref(&author));
            }
            self.agents[i].plan_call = None;
            if let Err(e) = self.agents[i].leave_plan(&self.opts) {
                self.error(format!("Could not take @{author} out of plan mode: {e}"));
            }
        }
    }

    pub(in crate::app) fn plan_followup(&mut self, post: i64, ok: bool, text: &mut String) -> bool {
        let planning =
            !ok && self.hub.read(|s| s.plan(post)).is_ok_and(|p| p.is_some_and(|(name, _, _)| self.agents.iter().any(|a| a.name == name && a.planning)));
        match self.plan_settled(post, ok) {
            Some(true) => text.push_str("\n\ncollab took you out of plan mode: go on with it."),
            Some(false) if planning => text.push_str("\n\nYou stay in plan mode. Submit the revised plan."),
            Some(false) => {}
            None => return false,
        }
        true
    }

    /// The plan a "plan #N waits for your approval" notice names: its
    /// entry, so the notice opens it as the plan's own card does.
    pub(in crate::app) fn approval_plan(&self, e: &Entry) -> Option<usize> {
        let (n, tail) = e.text.split_once("'s plan #")?.1.split_once(' ')?;
        let n: i64 = n.parse().ok().filter(|_| tail.starts_with("waits for your approval"))?;
        self.entries.iter().rposition(|p| p.post == n && p.text.starts_with("[plan] "))
    }
}
