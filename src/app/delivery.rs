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

//! The group's posts: what each one shows and whom it wakes. The wakes,
//! the plans, the claims and their cost are in the submodules.

mod claims;
mod cost;
mod plans;
mod reports;
mod resume;
mod tell;

use super::*;
use crate::runtime::hub::MemberState;
pub(super) use plans::waiting_plan_post;
use plans::{PLAN_CANCEL_HINT, PLAN_LEFT};

/// What delivery keeps between posts: each task's claims and spend, and
/// what each member works on.
pub(crate) struct State {
    pub(super) agent_tx: Sender<(usize, AgentEvent)>,
    pub(super) task_context: super::task_context::State,
    pub(super) tool_moves: super::tool_moves::State,
    /// Skill requests approved by the composer, until their posts reach delivery.
    pub(super) skill_wakes: HashMap<i64, String>,
    pub(super) steer_wakes: HashMap<i64, Vec<String>>,
    /// Posts already delivered to an idle member. Cancel cannot take them back.
    pub(super) reached: HashSet<i64>,
    /// Pending /assign notices: member, task, and the end of its turn once known.
    pub(super) assigned: Vec<(String, i64, Option<store::TurnEnd>)>,
    /// The latest notice of each task or branch a notice waits on.
    waits: HashMap<String, i64>,
    /// When each task was first claimed, and what its owners spent on it:
    /// the done notice gets how long it took and what it cost.
    pub(super) claims: HashMap<i64, Claim>,
    #[cfg(test)]
    pub(super) receipt_at: Option<Instant>,
    /// Dones whose cost waits on their owner's turn end: the owner, the
    /// task, the done's card and its post.
    unpriced: Vec<(String, i64, usize, i64)>,
    /// Parts given back whose member's turn has not ended, when their
    /// spend is known: the task and the part.
    pub(super) given: Vec<(i64, Part)>,
    /// Dones priced but for a part in `given`: the task, the done's card
    /// and post, its owner's part and how it was paid (none: no price),
    /// and its owner's spans.
    pub(super) due: Vec<Due>,
    /// Each member's way to pay at its last look and how many times it
    /// changed (App::paid_now).
    pub(super) paying: HashMap<String, (Paid, u32)>,
    /// Counts the times a part became its member's work (Part::order).
    works: u64,
    /// Members whose turn has a done or a give-back: what they work on
    /// next starts at that turn's end (App::work_on).
    pub(super) leaving: Vec<String>,
    /// Each member's last turn end in this run.
    pub(super) ended: HashMap<String, store::At>,
}

impl State {
    pub(super) fn new(agent_tx: Sender<(usize, AgentEvent)>) -> Self {
        Self {
            agent_tx,
            task_context: super::task_context::State::default(),
            tool_moves: super::tool_moves::State::default(),
            skill_wakes: HashMap::new(),
            steer_wakes: HashMap::new(),
            reached: HashSet::new(),
            assigned: Vec::new(),
            waits: HashMap::new(),
            claims: HashMap::new(),
            #[cfg(test)]
            receipt_at: None,
            unpriced: Vec::new(),
            given: Vec::new(),
            due: Vec::new(),
            paying: HashMap::new(),
            works: 0,
            leaving: Vec::new(),
            ended: HashMap::new(),
        }
    }
}

impl App {
    /// Read the delivery this verdict answers, not a later one for the same task.
    pub(super) fn read_task_verdict(&mut self, task: i64, verdict: i64) {
        if self.unread.is_empty() {
            return;
        }
        let Some(done) = self.entries.iter().rposition(|e| e.post < verdict && e.topic == "done" && tsp::done_task(e) == Some(task)) else { return };
        self.unread.retain(|&i| {
            let e = &self.entries[i];
            i != done && !(i > done && e.post < verdict && e.about.task == Some(task) && e.about.step.as_deref() == Some("check.pass"))
        });
    }

    /// Settles the notice an earlier one of the same task or branch waited
    /// on; a restart asked or a poll closed waits on no one.
    pub(super) fn answered(&mut self, ix: usize) {
        let e = &self.entries[ix];
        match tsp::subject(&e.topic, &e.text, &e.about) {
            Some(s) => {
                if let Some(before) = self.delivery.waits.insert(s, e.post) {
                    self.settled.insert(before);
                }
            }
            None if e.topic == "restart" || e.topic == "poll" => {
                self.settled.insert(e.post);
            }
            None => {}
        }
    }

    pub(super) fn posted(&mut self, p: Posted) {
        self.refresh_open_questions();
        if matches!(p.about.step.as_deref(), Some("merge.ok" | "review.back")) {
            self.surface.day_history.post(&p, chrono::Utc::now().timestamp_millis());
        }
        self.surface.web_tasks.get_mut().posted(&p);
        // a claim, a return, a done or a new effort: before a wake below
        // starts a turn
        if p.about.task.is_some() || p.kind == "leave" {
            self.sync_efforts();
        }
        if matches!(
            p.about.step.as_deref(),
            Some("merge.ok" | "review.approve" | "review.back" | "drop.drop" | "drop.give" | "drop.reopen" | crate::store::DROP_QUICK)
        ) || p.about.step.as_deref().is_some_and(|step| {
            matches!(step, "done.alone" | "check.alone") && crate::store::finished_without_commit(step, p.about.sha.as_deref().unwrap_or_default(), &p.body)
        }) {
            self.surface.performance_revision = p.id as u64;
        }
        let skill = if self.delivery.skill_wakes.is_empty() { None } else { self.delivery.skill_wakes.remove(&p.id) };
        let steer = if self.delivery.steer_wakes.is_empty() { None } else { self.delivery.steer_wakes.remove(&p.id) };
        if p.kind == "ask" {
            self.refresh_questions();
        }
        // a measurement or an effort changes no board line: the Tasks panel's
        // lines again
        if p.kind == "metric" || p.about.step.as_deref().is_some_and(|step| matches!(step, "task.effort" | "task.accept" | "task.edit" | "task.rename")) {
            self.phases.borrow_mut().0.clear();
        }
        let human = self.opts.human.clone();
        let releases = if p.author == human && p.kind == "say" && hub::reply_target(&p.body).is_some_and(|question| question < p.id) {
            // A socket post can reach the screen before its caller settles the waits.
            match server::wait_answered(&self.hub, &human, p.id, &p.body).and_then(|()| server::reply_release_wakes(&self.hub, p.id)) {
                Ok(releases) => releases,
                Err(e) => {
                    self.error(format!("could not combine task wait wakes: {e}"));
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        let kind = if p.author == human {
            Kind::Mine
        } else if p.author == SYSTEM {
            Kind::Notice
        } else {
            let to_me = p.mentions.iter().any(|m| *m == human || m == "all") || self.answers_mine(&p.author, &p.body);
            if to_me {
                self.bell();
            }
            Kind::Post { to_me }
        };
        let body = if kind == Kind::Mine { std::borrow::Cow::Borrowed(p.body.as_str()) } else { crate::text::citations::strip(&p.body) };
        let text = match kind {
            Kind::Post { .. } => format!("[{}] {body}", p.kind),
            _ => body.to_string(),
        };
        let ix = self.entry(&p.author, None, kind, text, body.into_owned());
        self.entries[ix].post = p.id;
        if p.kind == "plan" && p.about.step.is_some() {
            if p.about.step.as_deref().is_some_and(|s| crate::store::PlanStep::parse(s).can_cancel()) && !self.review.closed_plans.contains_key(&p.id) {
                self.review.cancellable_plans.insert(p.id);
            }
            match self.hub.read(|s| s.replaced_plans(p.id)) {
                Ok(old) => {
                    for id in old {
                        self.show_closed_plan(id, crate::store::PlanStep::Replaced(p.id));
                    }
                }
                Err(e) => self.error(format!("Could not read plans replaced by #{}: {e}", p.id)),
            }
        }
        if kind == Kind::Mine {
            self.entries[ix].to = self.addressed(&p.body);
        }
        if p.author == SYSTEM {
            self.entries[ix].topic.clone_from(&p.kind);
            self.entries[ix].about = p.about.clone();
            if p.about.step.as_deref() == Some(crate::runtime::hub::PLAN_CANCELLED)
                && let Some(plan) = waiting_plan_post(&p.body)
            {
                self.show_closed_plan(plan, crate::store::PlanStep::Cancelled);
            } else if p.kind == "review"
                && p.body.contains(" sent back plan #")
                && waiting_plan_post(&p.body).is_some_and(|id| self.review.cancellable_plans.contains(&id))
            {
                self.entries[ix].text.push('\n');
                self.entries[ix].text.push_str(PLAN_CANCEL_HINT);
            }
            self.receipt(ix, &p);
            self.answered(ix);
            if p.kind == "merge" {
                self.refresh_branch();
            }
            if (p.kind == "task" || p.kind == "claim")
                && let Some((id, title)) = tsp::task_named(&p.body)
            {
                self.titles.insert(id, title.to_owned());
            }
        } else if p.kind == "assign" {
            // the user's /assign: its member's part opens as with a claim
            self.receipt(ix, &p);
        }
        if p.about.step.as_deref() == Some(crate::runtime::task_context::CLAIM_START)
            && let Some(i) = p.about.actor.as_deref().and_then(|name| agents::find(&self.agents, name))
        {
            self.claim_noticed(i);
        }
        if kind == (Kind::Post { to_me: true }) {
            self.unread.push(ix);
            // a local desktop project lists its questions and polls itself
            if matches!(p.kind.as_str(), "ask" | "poll") {
                self.arrived(ix);
            } else {
                self.arrived_unlisted(ix);
            }
            // one in the conversation open in My messages is read as it comes
            self.read_open();
        }
        if p.author == SYSTEM
            && let Some(plan) = self.plan_waits(&p.body, &p.about)
        {
            self.bell();
            self.unread.push(plan);
            self.arrived(plan);
        }
        // a task the person reviews, as no member can, is theirs once its
        // reviewer would be woken: its done notice, unread in My messages
        if p.author == SYSTEM
            && p.about.whom.as_deref() == Some(human.as_str())
            && matches!(p.about.step.as_deref(), Some("done.review" | "check.pass"))
            && let Some(done) = self.entries.iter().rposition(|e| e.topic == "done" && tsp::done_task(e) == p.about.task)
        {
            self.bell();
            self.unread.push(done);
            self.arrived_unlisted(done);
        }
        if kind == Kind::Mine
            && p.kind == "say"
            && let Some(plan) = tsp::answers(&p.body)
            && self.review.formal_plans.get(&plan) == Some(&true)
            && let Ok(Some(step @ (crate::store::PlanStep::Approved | crate::store::PlanStep::Back))) = self.hub.read(|s| s.plan_step(plan))
        {
            // The reply may come from another window after it saved the verdict.
            self.review.plan_verdicts.insert(plan, step == crate::store::PlanStep::Approved);
            self.read_plan_verdict(plan);
        }
        if let Some(i) = self.agents.iter().position(|a| a.name == p.author) {
            // only what the member says after its post repeats it
            self.turns[i] = (true, None);
            self.runs[i] = None;
        }
        // a task went into review or out of it: the review cards follow now
        if p.kind == "done" || p.kind == "review" {
            self.checked = None;
            if let Some(task) = p.about.task {
                self.review_target_changed(task);
            }
            if p.author == SYSTEM
                && matches!(p.about.step.as_deref(), Some("review.approve" | "review.back"))
                && let Some(task) = p.about.task
            {
                self.read_task_verdict(task, p.id);
            }
        }
        // a branch marked ready (its work approved) is merged at once, at
        // the commit its notice marked
        if p.author == SYSTEM
            && p.kind == "ready"
            && let Some(who) = actor(&p)
        {
            self.merge(&format!("@{who}"), Some(p.about.sha.as_deref().unwrap_or_default()));
        }
        // an ask, not the notice of a failed build or a wait given up, also kind restart
        if p.author == SYSTEM
            && p.kind == "restart"
            && let Some(who) = actor(&p)
            && p.about
                .step
                .as_deref()
                .map_or_else(|| p.body.get(1 + who.len()..).is_some_and(|r| r.starts_with(" asks collab to restart")), |s| s == "restart.ask")
        {
            self.restart_asked(who);
        }
        // its author's task ended: the author's designs wait for no answer
        if p.author == SYSTEM
            && matches!(p.kind.as_str(), "done" | "drop")
            && let Some(who) = actor(&p)
        {
            for a in &mut self.agents {
                a.designs.retain(|(_, by)| by != who);
            }
        }
        // collab's notices wake only the member they are for (a reviewer, an owner)
        if p.author == SYSTEM && p.mentions.is_empty() {
            return;
        }
        if p.author == SYSTEM && p.about.step.as_deref() == Some(crate::store::QUICK_TAKEN) {
            if let Some((name, task)) = p.about.whom.as_deref().zip(p.about.task)
                && let Some(i) = agents::find(&self.agents, name)
                && let Some(text) = self.make_quick_wake(p.id, task, name)
            {
                if self.hub.quick_blocked(name) {
                    self.held.push((name.to_owned(), p.id, text));
                } else {
                    self.tell(i, p.id, text);
                }
            }
            return;
        }
        // A review posted before cancellation can reach the screen after it.
        // Do not wake the author with instructions for the closed plan.
        if p.author == SYSTEM
            && p.kind == "review"
            && (p.about.step.as_deref() == Some(crate::runtime::server::PLAN_WAITS) || p.body.contains(" sent back plan #"))
            && waiting_plan_post(&p.body).is_some_and(|post| self.review.closed_plans.contains_key(&post))
        {
            return;
        }
        let member_plan = p.author == SYSTEM && p.about.step.as_deref() == Some(crate::store::PLAN_MEMBER);
        if member_plan && !p.about.whom.as_deref().zip(waiting_plan_post(&p.body)).is_some_and(|(author, plan)| self.apply_member_plan(author, plan)) {
            return;
        }
        // wake the members mentioned, other than the author; the user's
        // message that mentions no one is for everyone, and wakes the
        // advisors first when one runs: they plan it and add its tasks, the
        // others read it in their next read.
        // The hub names such a message "all" for the waits (hub.rs post),
        // as it names one that says @all: only the latter's body addresses
        // someone; one with no @ is read no further
        let to_all = |p: &Posted| p.mentions.iter().any(|m| m == "all") && (!p.body.contains('@') || !self.hub.addresses(&p.body));
        let foreign = p.kind == crate::store::FOREIGN;
        let all = if foreign {
            // An outside message with no local recipient goes to the advisors.
            // @all does not override a named recipient.
            !p.mentions.iter().any(|m| *m == human || self.agents.iter().any(|a| !a.removed && a.name == *m))
        } else {
            p.author == human && p.kind != "ask" && (p.mentions.is_empty() || to_all(&p))
        };
        // a member's design that mentions no one is for the advisors
        // alone: it wakes no one when none runs, nor when its author is
        // one, whose design is for the others to read
        let design = p.kind == "design" && p.author != human && p.mentions.is_empty();
        let mut targets: Vec<usize> = if all || design { (0..self.agents.len()).collect() } else { Vec::new() };
        targets.retain(|&i| !self.agents[i].removed);
        let advisors: Vec<usize> = if design && self.hub.role(&p.author) == Some(Role::Advisor) {
            Vec::new()
        } else {
            targets.iter().copied().filter(|&i| self.plans(&self.agents[i])).collect()
        };
        let for_advisor = all && !advisors.is_empty();
        if for_advisor || design {
            targets = advisors;
        }
        for m in p.mentions.iter().filter(|m| !all && (!foreign || *m != "all")) {
            for (i, a) in self.agents.iter().enumerate() {
                if !a.removed && a.name != p.author && (m == "all" || *m == a.name) && !targets.contains(&i) {
                    targets.push(i);
                }
            }
        }
        if targets.is_empty() && matches!(p.about.step.as_deref(), Some(crate::store::IDLE_TASK_WAKE | crate::store::IDLE_TASK_ADVISOR)) {
            if let Err(e) = self.hub.accept_idle_task_post(p.id, None) {
                self.error(format!("could not cancel open task notice: {e}"));
            }
            return;
        }
        // a post an idle member got at once cannot be taken back; one that
        // waits (a turn under way, a restart) the dock's queue row shows
        let got = !self.waiting && !self.paused && targets.iter().any(|&i| !matches!(self.agents[i].status, Status::Working | Status::Asking));
        if p.author == human && (got || p.kind == "ask") {
            self.delivery.reached.insert(p.id);
        }
        let whom = if for_advisor && !foreign {
            wake::FOR_ADVISOR
        } else if all || (!foreign && p.mentions.iter().any(|m| m == "all")) {
            "everyone"
        } else {
            "you"
        };
        let origin = if foreign { wake::FOREIGN } else { "" };
        let handling = if foreign && for_advisor { wake::FOREIGN_ADVISOR } else { "" };
        let authority = if foreign { wake::FOREIGN_AUTHORITY } else { "" };
        let instruction = match (for_advisor, foreign) {
            (true, true) => wake::FOREIGN_ADVISOR_ACTION,
            (true, false) => wake::ADVISOR_ACTION,
            _ => "",
        };
        // a member's design waits for an answer from each advisor it wakes;
        // a newer one of the same author's takes its place
        if p.kind == "design" && p.author != human && self.hub.role(&p.author) != Some(Role::Advisor) {
            for &i in &targets {
                if self.plans(&self.agents[i]) {
                    let designs = &mut self.agents[i].designs;
                    designs.retain(|(_, by)| *by != p.author);
                    designs.push((p.id, p.author.clone()));
                }
            }
        }
        for i in targets {
            // sized once: the text is built in one allocation
            use std::fmt::Write as _;
            let mut text = String::with_capacity(
                64 + p.author.len() + p.body.len() + origin.len() + handling.len() + authority.len() + instruction.len() + wake::READ_FIRST.len(),
            );
            // no @ before a name of another project: here it is another member's
            let _ = write!(text, "[collab] #{} {}{}", p.id, if foreign { "" } else { "@" }, p.author);
            if let Some(skill) = skill.as_deref().filter(|_| p.author == human && p.kind == "say") {
                // The read can replace the body of a wake, but keeps its header.
                let _ = write!(text, "{}{skill}{}", wake::SKILL_HINT_START, wake::SKILL_HINT_END);
            }
            let step = p.about.step.as_deref();
            let returned = if step == Some("review.back") && self.task_context_enabled(i) {
                p.about.task.and_then(|task| self.hub.read(|s| s.returned_task_context(task, &p.body)).ok().flatten())
            } else {
                None
            };
            if let Some(marker) = match step {
                Some(crate::store::questions::ANSWER) => Some(wake::QUESTION_REPLY),
                Some(crate::store::WAIT_RELEASE) => Some(wake::TASK_WAIT_ENDED),
                Some(crate::store::WAIT_REPLY) => Some(wake::TASK_WAIT_ANSWERED),
                Some(crate::store::PR_WAIT_CHANGE) => Some(wake::PR_WAIT_UPDATED),
                Some(crate::store::DROP_QUICK) => Some(wake::QUICK_RETURN),
                Some(crate::store::IDLE_TASK_WAKE | crate::store::IDLE_TASK_ADVISOR) => Some(wake::OPEN_TASKS),
                _ if returned.is_some() => Some(wake::TASK_CONTEXT_RETURNED),
                Some("review.back" | "done.review" | "check.pass" | "plan.review") if self.task_context_enabled(i) => Some(wake::TASK_CONTEXT_REVIEW),
                _ => None,
            } {
                let _ = writeln!(text, "{marker}:");
            } else {
                let _ = writeln!(text, " wrote to {whom}{origin}{handling}{authority}:");
            }
            text.push_str(returned.as_deref().unwrap_or(&p.body));
            if member_plan {
                let _ = write!(text, "\n\n{PLAN_LEFT}");
            }
            text.push_str(instruction);
            text.push_str(wake::READ_FIRST);
            // the person's own post: a turn they may want a next message
            // after; collab's wakes cost a guess for no one
            if p.author == human {
                forget_suggestion(&mut self.ghosts, &self.agents[i].name);
                self.agents[i].asked.push((p.id, human.clone()));
            }
            self.tell_inner(i, p.id, text, false, &releases);
        }
        if let Some(names) = steer {
            self.steer_post(p.id, &names);
        }
    }

    pub(super) fn steer_post(&mut self, post: i64, names: &[String]) {
        let all = names.iter().any(|name| name == "all");
        let mut stop = Vec::new();
        for a in &mut self.agents {
            if a.removed || a.stopped || !matches!(a.status, Status::Working | Status::Asking) || (!all && !names.contains(&a.name)) {
                continue;
            }
            let Some((_, text)) = a.queue.iter().find(|(id, _)| *id == post) else { continue };
            let text = text.clone();
            match a.steer(post, &text) {
                Ok(true) => {
                    self.delivery.reached.insert(post);
                }
                Ok(false) | Err(_) => stop.push(a.name.clone()),
            }
        }
        if !stop.is_empty() {
            self.interrupt(&stop);
        }
    }

    /// Tells the hub who the members are, for picking reviewers, and keeps
    /// them for the next start.
    pub(super) fn sync_roster(&mut self) {
        let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| a.name.clone()).collect();
        match self.hub.write(|s| s.sync_member_palette(&names)) {
            Ok(palette) => self.member_palette = palette,
            Err(e) => crate::log!("collab: could not keep member colours: {e}"),
        }
        // a convenience: without it `collab` alone starts the first three
        let _ = self.paths.keep_members(&names);
        self.hub.set_roster(names);
        self.refresh_open_questions();
        self.restore_open_questions();
        self.surface.web_tasks.get_mut().clear();
        self.tell_pays();
        self.tell_jobs();
        self.sync_efforts();
    }

    /// Tells the hub how each member's turns are paid, for picking: called
    /// when the members, a model, an init or a login change, not each
    /// frame.
    pub(super) fn tell_pays(&self) {
        self.hub.set_pays(self.agents.iter().filter(|a| !a.removed).map(|a| (a.name.clone(), spend::pays(a))).collect());
    }

    pub(super) fn refresh_questions(&mut self) {
        match self.hub.read(|s| s.pending_questions()) {
            Ok(questions) => {
                self.question_drafts.retain(&questions);
                self.questions = questions;
            }
            Err(e) => self.error(format!("could not read saved questions: {e}")),
        }
    }
}
