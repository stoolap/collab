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

//! The wakes after a start: members go on with what they held, and the
//! wakes and answers kept over the restart reach them once.

use super::*;

impl App {
    /// Wakes the members that hold tasks from an earlier run of collab, to
    /// go on with them. After a restart (`asked`: who asked for it, empty
    /// for the person) of the rest as many are woken as there are open
    /// tasks to take, one at least, to go on with the work rather than wait
    /// for the person; but not those `waking` already for what they were
    /// told while it waited, nor, with no open task, one that nobody has
    /// said anything to since its read. Each member whose background jobs
    /// the restart stopped is told so, in the same wake or in one for it.
    ///
    /// First, what members that are not in the group any more held goes
    /// back: their tasks reopen, their reviews go to others (woken then).
    pub(in crate::app) fn resume_held(&mut self, asked: Option<&str>, waking: &[&str]) {
        let (mut held, mut waits) = (Vec::new(), Vec::new());
        if let Err(e) = self.hub.write(|s| s.held(&mut held).and_then(|()| s.scheduled_for(&mut waits))) {
            return self.error(format!("database error: {e}"));
        }
        let member = |n: &str| self.agents.iter().any(|a| !a.removed && a.name == n);
        let mut gone: Vec<(String, bool)> = Vec::new();
        // a scheduled task held for one that left is no one's either
        let whose = held.iter().map(|h| if h.review { (h.reviewer.clone(), true) } else { (Some(h.owner.clone()), false) });
        for (who, review) in whose.chain(waits.into_iter().map(|w| (Some(w), false))) {
            if let Some(w) = who.filter(|w| !member(w))
                && !gone.contains(&(w.clone(), review))
            {
                gone.push((w, review));
            }
        }
        let mut handed = Vec::new();
        for (name, review) in gone {
            let result = if review {
                crate::runtime::server::hand_over_reviews(&self.hub, &name).map(|ids| handed.extend(ids))
            } else {
                let mut ids = Vec::new();
                self.hub.write(|s| s.release(&name, &mut ids)).and_then(|()| {
                    if ids.is_empty() {
                        return Ok(());
                    }
                    let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
                    self.hub.post(SYSTEM, "leave", &format!("@{name} is not a member; reopened task {}", ids.join(", "))).map(drop)
                })
            };
            if let Err(e) = result {
                self.error(format!("database error: {e}"));
            }
        }
        held.clear();
        let (waiting, task_wakes) = match self.hub.read(|s| {
            s.held(&mut held)?;
            let wakes: Vec<_> = s.question_deliveries()?.into_iter().filter(|d| d.author == SYSTEM).map(|d| d.member).collect();
            Ok::<_, stoolap::Error>((s.waiting_holders()?, wakes))
        }) {
            Ok(state) => state,
            Err(e) => return self.error(format!("database error: {e}")),
        };
        // of those holding nothing, as many go on as there are open tasks to
        // take, one at least to find the next: not each for nothing
        let open = self.hub.write(|s| s.open_leaves()).unwrap_or(0);
        let mut idle = open.max(1);
        // what the person keeps gives one with nothing its direction (poll 18)
        let mut kept = Vec::new();
        if let Err(e) = self.hub.read(|s| s.kept(&mut kept)) {
            crate::log!("collab: reading the kept decisions: {e}");
        }
        let next = if kept.is_empty() {
            "take open work".to_owned()
        } else {
            let list: String = kept.iter().map(|m| format!("\n- #{}: {}", m.id, m.body.lines().next().unwrap_or_default())).collect();
            format!(
                "take open work; else, if one of these the user keeps is a goal, open a task for its next step and invent no other work:{list}\n\nWith no goal among them (a rule is not one), there is nothing"
            )
        };
        for i in 0..self.agents.len() {
            let name = self.agents[i].name.clone();
            let mut lines = String::new();
            // a review whose check runs again wakes its reviewer by its pass, once
            let mut checked = false;
            let mut review_due = false;
            let mut waiting_owner = false;
            for h in &held {
                if !h.review && h.owner == name {
                    if waiting.contains(&h.id) {
                        waiting_owner = true;
                    } else {
                        lines.push_str(&format!("\n- task {} is yours: {}", h.id, h.title));
                    }
                } else if h.review && h.reviewer.as_deref() == Some(&name) && !handed.contains(&h.id) {
                    if self.hub.checking(h.id) {
                        checked = true;
                    } else {
                        review_due = true;
                        lines.push_str(&format!("\n- you review task {} by @{}: {}", h.id, h.owner, h.title));
                    }
                }
            }
            let jobs = self.stopped_jobs_text(&name);
            if !lines.is_empty() && !task_wakes.contains(&name) {
                let review = if review_due && self.hold_for_task_context(i) { wake::TASK_CONTEXT_REVIEW } else { "" };
                let mut text = format!("[collab] collab started again; what you held is still yours{review}:{lines}\n\nGo on where you left off.");
                if let Some(jobs) = jobs {
                    text.push_str("\n\n");
                    text.push_str(&jobs);
                }
                // with its read, as a message's wake
                self.agents[i].read_due = true;
                self.tell(i, 0, text);
            } else if let Some(jobs) = jobs {
                self.agents[i].read_due = true;
                self.tell(i, 0, format!("[collab] collab started again. {jobs}"));
            } else if let Some(who) = asked.filter(|_| !waiting_owner && !checked && !waking.contains(&name.as_str()) && !self.agents[i].removed && idle > 0)
                // an empty board, and no goal kept or nothing said since its read: a wake would find nothing
                && (open > 0 || (!kept.is_empty() && self.said_since_read(&name)))
            {
                idle -= 1;
                let by = if who.is_empty() { String::new() } else { format!(" (@{who} asked for it)") };
                let text = format!(
                    "[collab] collab restarted{by} and runs what was merged since. Nothing on the board is yours.\n\nGo on: {next}. If there is nothing, end your turn."
                );
                self.agents[i].read_due = true;
                self.tell(i, 0, text);
            }
        }
    }

    /// Whether `name` holds a claimed task: one in review is not under way.
    pub(in crate::app) fn works_on(&self, name: &str) -> bool {
        let mut held = Vec::new();
        match self.hub.read(|s| s.held(&mut held).and_then(|()| s.waiting_holders())) {
            Ok(waiting) => held.iter().any(|h| !h.review && h.owner == name && !waiting.contains(&h.id)),
            Err(e) => {
                crate::log!("collab: reading what @{name} holds: {e}");
                true
            }
        }
    }

    /// Whether anyone but collab and `name` itself posted after the last
    /// message `name` read.
    fn said_since_read(&self, name: &str) -> bool {
        let mut msgs = Vec::new();
        let read = self.hub.read(|s| {
            let seen = s.seen_of(name)?;
            s.messages_after(seen, 1000, &mut msgs)
        });
        read.is_ok() && msgs.iter().any(|m| m.author != SYSTEM && m.author != name && m.kind != crate::store::SHELL)
    }

    /// Of the wakes held over a restart, those about a message the member
    /// read while the restart waited go, as a turn's end flushes none it
    /// read: else an old review's wake comes for a task done long before.
    pub(in crate::app) fn unread_wakes(&self, told: &mut Vec<(String, i64, String)>) {
        told.retain(|(name, about, _)| *about == 0 || self.hub.write(|s| s.seen_of(name)).is_ok_and(|seen| *about > seen));
        for (_, about, text) in told {
            if *about > 0 {
                wake::refresh_saved_advisor_wake(text);
            }
        }
    }

    pub(crate) fn recover_question_answers(&mut self, told: &mut Vec<(String, i64, String)>) {
        // The saved delivery, not the restart's queue or read cursor, owns
        // this wake. In particular a held wake cannot replay an uncertain write.
        told.retain(|(_, id, text)| !wake::is_question_reply(*id, text));
        match self.hub.read(|s| s.question_deliveries()) {
            Ok(answers) => {
                for answer in answers {
                    let crate::store::QuestionDelivery { id, member, author, body, writing, step, task } = answer;
                    let step = step.as_deref();
                    let quick = task.filter(|_| matches!(step, Some(crate::store::QUICK_TAKEN | crate::store::DROP_QUICK)));
                    if writing {
                        if let Err(e) = self.hub.report_uncertain_question_delivery(id, &member, quick) {
                            self.error(format!("could not report delivery of wake #{id}: {e}"));
                        }
                    } else if let Some(task) = quick.filter(|_| step == Some(crate::store::QUICK_TAKEN)) {
                        if let Some(text) = self.make_quick_wake(id, task, &member) {
                            told.push((member, id, text));
                        }
                    } else {
                        let marker = match step {
                            Some(crate::store::IDLE_TASK_WAKE | crate::store::IDLE_TASK_ADVISOR) => wake::OPEN_TASKS,
                            Some(crate::store::WAIT_REPLY) => wake::TASK_WAIT_ANSWERED,
                            Some(crate::store::PR_WAIT_CHANGE) => wake::PR_WAIT_UPDATED,
                            Some(crate::store::DROP_QUICK) => wake::QUICK_RETURN,
                            _ if author == SYSTEM => wake::TASK_WAIT_ENDED,
                            _ => wake::QUESTION_REPLY,
                        };
                        told.push((member, id, format!("[collab] #{id} @{author}{marker}:\n{body}{}", wake::READ_FIRST)));
                    }
                }
            }
            Err(e) => self.error(format!("could not read saved question answers: {e}")),
        }
    }
}
