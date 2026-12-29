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

//! The group's posts: what each one shows, wakes and delivers, a task's cost, and the plan's approval.

use super::*;
use crate::runtime::hub::MemberState;

pub(super) fn waiting_plan_post(body: &str) -> Option<i64> {
    body.split_once("plan #")?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

const PLAN_LEFT: &str = "Collab took you out of plan mode.";
const PLAN_CANCEL_HINT: &str = "To cancel, open the plan in the stream.";

/// What delivery keeps between posts: each task's claims and spend, and
/// what each member works on.
pub(crate) struct State {
    pub(super) agent_tx: Sender<(usize, AgentEvent)>,
    pub(super) task_context: super::task_context::State,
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
    /// collab's notice that a plan now waits for the person: the plan post
    /// itself is for them from now, in My messages with its Approve, as no
    /// member posts them a second message for it. Its entry.
    pub(super) fn plan_waits(&mut self, body: &str, about: &crate::store::About) -> Option<usize> {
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

    pub(super) fn show_closed_plan(&mut self, post: i64, step: crate::store::PlanStep) {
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

    pub(super) fn read_plan_verdict(&mut self, post: i64) {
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
            self.arm_task_context(i);
            if self.hold_for_task_context(i) && !self.agents[i].is_busy() {
                self.flush_member(i);
            }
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
        let all = p.author == human && p.kind != "ask" && (p.mentions.is_empty() || to_all(&p));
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
        for m in p.mentions.iter().filter(|_| !all) {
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
        let whom = if for_advisor {
            wake::FOR_ADVISOR
        } else if all || p.mentions.iter().any(|m| m == "all") {
            "everyone"
        } else {
            "you"
        };
        let instruction = if for_advisor { wake::ADVISOR_ACTION } else { "" };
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
            let mut text = String::with_capacity(64 + p.author.len() + p.body.len() + instruction.len() + wake::READ_FIRST.len());
            let foreign = p.kind == crate::store::FOREIGN;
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
                let _ = writeln!(text, " wrote to {whom}{}:", if foreign { wake::FOREIGN } else { "" });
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
            self.tell(i, p.id, text);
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

    /// A claim notice starts a task's clock; a done notice gets the size of
    /// its change, how long since and what its owner spent ("· +184 −41 ·
    /// 14m · $1.20").
    fn receipt(&mut self, ix: usize, p: &Posted) {
        use std::fmt::Write as _;
        if p.kind == "review" {
            if p.about.step.as_deref() == Some("review.back")
                && let (Some(owner), Some(id)) = (p.about.whom.as_deref(), p.about.task)
            {
                self.sent_back(owner, id);
            }
            return;
        }
        // a rebase's failed check gives the task back to its owner, as no
        // review sends it back; one that changed nothing (check.fail) is not
        if p.kind == "check" {
            if p.about.step.as_deref() == Some("check.back")
                && let (Some(owner), Some(id)) = (p.about.actor.as_deref(), p.about.task)
            {
                self.sent_back(owner, id);
            }
            return;
        }
        let drop_owner = matches!(p.about.step.as_deref(), Some("drop.drop" | "drop.reopen")).then_some(p.about.whom.as_deref()).flatten();
        let Some(who) = drop_owner.or_else(|| actor(p)) else { return };
        let verb = match p.kind.as_str() {
            "claim" | "assign" => "claimed task ",
            "done" => "finished task ",
            "drop" => "",
            _ => return,
        };
        // "@who finished task 7 at 1a2b3c4 …": read in a notice from before collab kept its task and sha
        let rest = p.body.get(1 + who.len()..).and_then(|r| r.strip_prefix(' ')).and_then(|r| r.strip_prefix(verb));
        let id = rest.and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse::<i64>().ok());
        let Some(id) = p.about.task.or(id) else { return };
        let Some(a) = self.agents.iter().find(|a| a.name == who) else { return };
        let (spent, on_plan, removed) = (a.cost(), a.harness.features().plan_price.is_some(), a.removed);
        let idle = !matches!(a.status, Status::Working | Status::Asking);
        if p.kind == "drop" {
            // given back: its owner's part ends with its turn, when its
            // spend is known
            if let Some(part) = self.delivery.claims.get_mut(&id).and_then(|c| c.owner.take_if(|o| o.who == who)) {
                self.delivery.given.push((id, part));
                // one removed left no turn end: its part is not known
                if idle {
                    self.end_parts(who, (!removed).then_some(spent), on_plan);
                    let end = self.turn_end(who, spent);
                    self.work_on(who, end);
                } else if !self.delivery.leaving.iter().any(|w| w == who) {
                    // its turn is the task's: what it works on next
                    // starts at its end
                    self.delivery.leaving.push(who.to_owned());
                }
            }
            return;
        }
        #[cfg(test)]
        let receipt_at = self.delivery.receipt_at;
        let now = || {
            #[cfg(test)]
            if let Some(at) = receipt_at {
                return at;
            }
            Instant::now()
        };
        if matches!(p.kind.as_str(), "claim" | "assign") {
            // a task sent back and claimed again keeps its first clock;
            // a new owner's spend counts from its own claim
            let paid = self.paid_now(who);
            self.delivery.works += 1;
            let order = self.delivery.works;
            let c = self.delivery.claims.entry(id).or_insert_with(|| Claim { at: Some(now()), ..Claim::default() });
            match c.owner.as_mut() {
                Some(o) if o.who == who => (o.order, o.done) = (order, false),
                _ => {
                    if let Some(before) = c.owner.replace(Part::new(who, spent, paid, order)) {
                        // a give-back not seen: its part ends with its turn
                        self.delivery.given.push((id, before));
                    }
                }
            }
            // a turn with a done or a give-back is theirs; one an /assign
            // came in is the task's it had, and the one assigned is next
            let busy = p.about.step.as_deref() == Some("assign.busy");
            // its turn may have ended before this notice: the one assigned
            // goes on from that end, as a start reads it
            let ended = busy
                .then(|| self.delivery.assigned.iter().position(|a| a.0 == who && a.1 == id))
                .flatten()
                .and_then(|k| self.delivery.assigned.swap_remove(k).2);
            if !self.delivery.leaving.iter().any(|w| w == who) {
                if let Some(end) = ended {
                    self.work_on(who, end);
                } else if busy {
                    self.delivery.leaving.push(who.to_owned());
                } else {
                    let end = self.turn_end(who, spent);
                    self.work_on(who, end);
                }
            }
            return;
        }
        // the turn it is done in is the task's, and what it works on next
        // starts at that turn's end
        if !self.delivery.leaving.iter().any(|w| w == who) {
            if let Some(o) = self.delivery.claims.get_mut(&id).and_then(|c| c.owner.as_mut()).filter(|o| o.who == who) {
                self.delivery.works += 1;
                o.order = self.delivery.works;
            }
            let end = self.turn_end(who, spent);
            self.work_on(who, end);
            self.delivery.leaving.push(who.to_owned());
        }
        // in review: it waits from that turn's end, unless sent back
        if let Some(o) = self.delivery.claims.get_mut(&id).and_then(|c| c.owner.as_mut()).filter(|o| o.who == who) {
            o.done = true;
        }
        let mut line = String::new();
        // the change from where it parts from the checkout
        let at = || rest?.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix(" at ")?.split([' ', ';']).next().filter(|s| !s.is_empty());
        if let Some(sha) = p.about.sha.as_deref().or_else(at)
            && let Some(size) = crate::runtime::server::git(&self.paths.root, &["diff", "--shortstat", &format!("HEAD...{sha}")]).and_then(|s| shortstat(&s))
        {
            let _ = write!(line, " · {size}");
        }
        if let Some(at) = self.delivery.claims.get(&id).and_then(|c| c.at) {
            let _ = write!(line, " · {}", elapsed(now().saturating_duration_since(at)));
        }
        if let Some(line) = line.strip_prefix(' ') {
            let _ = write!(self.entries[ix].text, "\n{line}");
        }
        // what it cost and used: Claude Code and Codex count a turn's only
        // at its end, so a done in a turn is costed when that turn ends; a
        // start rebuilds what the claims before it cost
        self.delivery.unpriced.push((who.to_owned(), id, ix, p.id));
        if idle {
            self.costed(who);
        }
    }

    /// The tasks held now, their clocks and their owners' parts as the
    /// claims, give-backs and kept parts before this start left them: a
    /// receipt keeps them live only in memory. A give-back with no part
    /// kept ended in the run before or never had a price: its task's cost
    /// is not known.
    pub(super) fn reclaim(&mut self) {
        let (held, parts) = match self.hub.read(|s| s.held_claims()) {
            Ok(held) => held,
            Err(e) => return crate::log!("collab: the claims before this start: {e}"),
        };
        let now = (Instant::now(), chrono::Utc::now());
        // each task's give-backs less its parts kept
        let mut open: HashMap<i64, i64> = HashMap::new();
        // as receipt does: a member whose turn had a done or a give-back
        // works on what is next from that turn's end, if one was kept
        let mut leaving: HashMap<String, Option<store::TurnEnd>> = HashMap::new();
        for h in held {
            // a member with no turn before had spent nothing
            let before = h.before.unwrap_or((0.0, h.at.unwrap_or(now.1)));
            if let Some(end) = leaving.get(&h.who).copied()
                && end.is_none_or(|e| e.1 <= before.1)
            {
                leaving.remove(&h.who);
                self.work_on(&h.who, end.unwrap_or(before));
            }
            let leaves = leaving.contains_key(&h.who);
            self.delivery.works += 1;
            let order = self.delivery.works;
            let c = self
                .delivery
                .claims
                .entry(h.task)
                .or_insert_with(|| Claim { at: h.at.and_then(|at| now.0.checked_sub((now.1 - at).to_std().ok()?)), ..Claim::default() });
            let mine = c.owner.as_mut().filter(|o| o.who == h.who);
            // a part given back ends with its turn: its tokens with it
            let mut gave = None;
            match h.kind {
                HeldKind::Claim | HeldKind::Busy => match mine {
                    Some(o) => (o.order, o.done) = (order, false),
                    // how it paid then is not kept; a give-back
                    // not seen ends at this claim
                    None => gave = c.owner.replace(Part::new(&h.who, before.0, (Paid::Unknown, 0), order)).zip(h.at),
                },
                HeldKind::Back => {
                    if let Some(o) = mine {
                        (o.order, o.done) = (order, false);
                    }
                }
                HeldKind::Done => {
                    if let Some(o) = mine
                        && !leaves
                    {
                        o.order = order;
                    }
                }
                // a turn not ended before this start: its part has no price
                HeldKind::Drop => gave = c.owner.take_if(|o| o.who == h.who).map(|p| (p, h.after.map_or(now.1, |e| e.1))),
            }
            if let Some((part, end)) = gave {
                c.spans.extend(part.spans_to(end));
                *open.entry(h.task).or_default() += 1;
            }
            // a give-back's turn goes on as it was until its end
            if !leaves && !matches!(h.kind, HeldKind::Drop | HeldKind::Busy) {
                self.work_on(&h.who, before);
            }
            if h.kind == HeldKind::Done
                && let Some(o) = self.delivery.claims.get_mut(&h.task).and_then(|c| c.owner.as_mut()).filter(|o| o.who == h.who)
            {
                o.done = true;
            }
            // an /assign in a turn: that turn stays with the task it had
            if matches!(h.kind, HeldKind::Done | HeldKind::Drop | HeldKind::Busy) && !leaves {
                leaving.insert(h.who, h.after);
            }
        }
        for (who, end) in leaving {
            match end {
                Some(end) => self.work_on(&who, end),
                // its turn ends in this run
                None => self.delivery.leaving.push(who),
            }
        }
        for (task, value, paid) in parts {
            if let Some(c) = self.delivery.claims.get_mut(&task) {
                c.earlier += value;
                c.paid = Some(c.paid.map_or(paid, |p| p.and(paid)));
                *open.entry(task).or_default() -= 1;
            }
        }
        for (task, n) in open {
            if let Some(c) = self.delivery.claims.get_mut(&task) {
                c.unknown = n > 0;
            }
        }
    }

    /// Member `who`'s turn ended at `spent` (none: it left or has no
    /// price): the parts it gave back end, each kept with its task as a
    /// COST_PART, and a done that waited for the last of its task's goes
    /// out.
    pub(super) fn end_parts(&mut self, who: &str, spent: Option<f64>, on_plan: bool) {
        // the common case: none given back
        if !self.delivery.given.iter().any(|g| g.1.who == who) {
            return;
        }
        let now = self.paid_now(who);
        // the turn end it ends at: its tokens to there
        let at = self.turn_end(who, 0.0).1;
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.delivery.given).into_iter().partition(|g| g.1.who == who);
        self.delivery.given = rest;
        for (id, given) in mine {
            let c = self.delivery.claims.entry(id).or_default();
            // its dollars are the turns' spend: a retention cut takes only
            // its tokens, which priced() reads from its spans
            match spent.and_then(|spent| part(&given, spent, on_plan)) {
                Some(part) => {
                    let paid = given.paid(now);
                    c.earlier += part;
                    c.paid = Some(c.paid.map_or(paid, |p| p.and(paid)));
                    c.spans.extend(given.spans_to(at));
                    let _ = self.hub.add_cost_part(id, part, paid);
                }
                None => c.unknown = true,
            }
            if !self.delivery.given.iter().any(|g| g.0 == id) {
                self.priced(id);
            }
        }
    }

    /// How member `who` pays now, and how many times that
    /// changed since collab started: a part that sees a change is Mixed.
    /// An OpenAI member by the key or the plan collab uses; a Claude
    /// member by its init's `apiKeySource` and its login, not
    /// known before them.
    pub(super) fn paid_now(&mut self, who: &str) -> (Paid, u32) {
        let Some(a) = self.agents.iter().find(|a| a.name == who) else { return (Paid::Unknown, 0) };
        let now = match a.harness.features().billing {
            harness::Billing::Collab if self.uses_api(a) => Paid::Api,
            harness::Billing::Collab => Paid::Plan,
            harness::Billing::Login => spend::claude_paid(a),
            harness::Billing::Unknown | harness::Billing::Quota => Paid::Unknown,
        };
        match self.delivery.paying.get_mut(who) {
            Some(seen) => {
                if seen.0 != now {
                    *seen = (now, seen.1 + 1);
                }
                *seen
            }
            None => *self.delivery.paying.entry(who.to_owned()).or_insert((now, 0)),
        }
    }

    /// Task `id`'s parts given back all ended: its dones that waited get
    /// their cost, or none when a part has no price.
    fn priced(&mut self, id: i64) {
        use std::fmt::Write as _;
        if !self.delivery.due.iter().any(|w| w.0 == id) {
            return;
        }
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.delivery.due).into_iter().partition(|w| w.0 == id);
        self.delivery.due = rest;
        let Some(c) = self.delivery.claims.get(&id).filter(|c| !c.unknown) else { return };
        for (_, ix, post, own, spans) in mine {
            // its tokens in the turns its owners worked on it, as its
            // dollars: an OpenAI member's requests and the turns of Claude
            // Code and Codex, as one sum when one moved between them; none
            // when a retention cut took requests a span reads
            let sum = self.hub.read(|s| {
                let mut sum = [0; 4];
                for (who, from, to) in c.spans.iter().chain(&spans) {
                    if !s.request_span_known(who, *from) {
                        return Ok(None);
                    }
                    let (openai, turns) = (s.requests_between(who, *from, *to)?, s.turns_between(who, *from, *to)?);
                    for k in 0..4 {
                        sum[k] += openai[k] + turns[k];
                    }
                }
                stoolap::Result::Ok(Some(sum))
            });
            let Ok(sum) = sum else { continue };
            if let Some(sum) = sum {
                let _ = used(&self.hub, id, sum);
            }
            let Some((own, paid)) = own else { continue };
            let (cost, paid) = (c.earlier + own, c.paid.map_or(paid, |p| p.and(paid)));
            // kept with the task too, to weigh a change to what members
            // spend, with how it was paid: a budget weighs a member's
            // spend by the tasks paid as it pays
            let _ = self.hub.add_metric(id, SYSTEM, "cost", cost, Some("$"), None, paid.note());
            // its card, unless dropped from the stream since; one paid
            // both ways in the words Spend uses
            if let Some(e) = self.entries.get_mut(ix).filter(|e| e.post == post) {
                let _ = write!(e.text, " · ${cost:.2}");
                if paid == Paid::Mixed {
                    e.text.push_str(" · plan + API");
                }
                if sum.is_none() {
                    e.text.push_str(" · tokens unknown");
                }
            }
        }
    }

    /// What task `id` has cost while member `who` holds it: the parts
    /// ended, the ones given back still running and its own; none when
    /// another holds it or a part is not known. With how its parts were
    /// paid as one.
    fn task_cost(&mut self, id: i64, who: &str) -> Option<Priced> {
        let mut gave = Vec::new();
        for (_, given) in self.delivery.given.iter().filter(|g| g.0 == id) {
            gave.push((given.who.clone(), given.spent(spent_by(&self.agents, &given.who)?), given.paid));
        }
        let now = self.paid_now(who);
        let c = self.delivery.claims.get(&id).filter(|c| !c.unknown)?;
        let owner = c.owner.as_ref().filter(|o| o.who == who)?;
        let mut cost = c.earlier + owner.spent(spent_by(&self.agents, who)?);
        let mut paid = c.paid.map_or(owner.paid(now), |p| p.and(owner.paid(now)));
        for (giver, spent, was) in gave {
            cost += spent;
            paid = paid.and(paid_as(was, self.paid_now(&giver)));
        }
        Some((cost, paid))
    }

    /// Member `who`'s last turn end in this run, at its spend in all
    /// `spent`: now, when none.
    fn turn_end(&self, who: &str, spent: f64) -> store::TurnEnd {
        (spent, self.delivery.ended.get(who).copied().unwrap_or_else(chrono::Utc::now))
    }

    /// Member `who` works on the part it holds not in review that it
    /// claimed or had sent back last, from the turn end `end`; its other
    /// parts wait from there.
    fn work_on(&mut self, who: &str, end: store::TurnEnd) {
        let mine = || self.delivery.claims.values().filter_map(|c| c.owner.as_ref()).filter(|o| o.who == who);
        let work = mine().filter(|o| !o.done).map(|o| o.order).max();
        for o in self.delivery.claims.values_mut().filter_map(|c| c.owner.as_mut()).filter(|o| o.who == who) {
            if Some(o.order) == work { o.go_on(end) } else { o.wait(end) }
        }
    }

    /// Task `id` sent back to its owner `who`: it works on it again, from
    /// its last turn end or, in a turn with a done or a give-back, from
    /// that turn's end.
    fn sent_back(&mut self, who: &str, id: i64) {
        let Some(o) = self.delivery.claims.get_mut(&id).and_then(|c| c.owner.as_mut()).filter(|o| o.who == who) else { return };
        self.delivery.works += 1;
        (o.order, o.done) = (self.delivery.works, false);
        if !self.delivery.leaving.iter().any(|w| w == who)
            && let Some(spent) = spent_by(&self.agents, who)
        {
            let end = self.turn_end(who, spent);
            self.work_on(who, end);
        }
    }

    /// A plan's member `i`: what openai_requests holds of its session, its
    /// card's tokens.
    pub(super) fn tokens(&mut self, i: usize) {
        let a = &self.agents[i];
        if a.harness.features().plan_price.is_none() {
            return;
        }
        let Some(session) = a.session.clone() else { return };
        let after = counted_to(a, &session);
        if let Ok((new, last)) = self.hub.write(|s| stoolap::Result::Ok((s.request_usage(&session, after)?, s.last_in(&session)?))) {
            let a = &mut self.agents[i];
            add_requests(a, &session, new);
            (a.last_compact, a.last, a.last_at) = (last.compact, last.tokens, last.at);
            if a.harness.features().records_requests {
                kept_prompt(a, &self.hub, &session);
            }
        }
    }

    /// Whether Claude member `i`'s turn that ends paid the API:
    /// only when it paid so as it started and now, with no change
    /// in it; none for another member. Read before its end can start its
    /// next turn.
    pub(super) fn turn_paid_api(&mut self, i: usize) -> Option<bool> {
        let a = &mut self.agents[i];
        if a.harness.features().billing != harness::Billing::Login {
            return None;
        }
        Some(a.paid_from.take() == Some(Paid::Api) && a.paid() == Paid::Api)
    }

    /// Member `who`'s turn ended (or it had none): each done of its that
    /// waits on its spend gets it, on the receipt and as the task's cost.
    /// Keeps member `i`'s turn as it ended, so a restart carries on from
    /// it: its spend, its context and what its requests used.
    /// Keeps member i's turn, and adds its spend to today's on the Spend
    /// sheet: the days are read in all only as collab starts.
    /// `api`: whether a Claude member's turn paid the API (turn_paid_api).
    pub(super) fn keep_turn(&mut self, i: usize, api: Option<bool>, reported: f64) {
        let a = &mut self.agents[i];
        let (spent, base, context, used) = (a.cost(), a.base(), a.context, std::mem::take(&mut a.used));
        let subagent = a.subagent_used.take();
        // an others member's endpoint as its turn started
        let provider = a.turn_provider.as_deref().or(a.harness.provider());
        let (name, keep_tokens) = (&a.name, a.harness.features().turn_tokens);
        let paid_api = api == Some(true);
        match self.hub.write(|s| s.add_turn_with_subagent(name, spent, base, context, used, api, provider, a.reported_usd, keep_tokens, subagent)) {
            Ok((turn, api, at)) => {
                let today = at.with_timezone(&chrono::Local).date_naive();
                self.spend.activity.record(today);
                self.spend.unmerged_usd += reported;
                if paid_api {
                    self.close_screen.claude_api += turn;
                }
                if let Some(api) = api {
                    self.agents[i].api_spent = api;
                }
                // its kept turns' sum, as its session's start read it
                if self.agents[i].harness.features().turns_usage {
                    for (sum, n) in self.agents[i].tokens.iter_mut().zip(used) {
                        *sum += n;
                    }
                }
                let name = &self.agents[i].name;
                // after the turn's own time: a task's tokens are the turns
                // after one of its member's turn ends
                let now = chrono::Utc::now();
                self.delivery.ended.insert(name.clone(), now);
                // the turn an /assign came in ended before its notice
                for a in self.delivery.assigned.iter_mut().filter(|a| a.0 == *name && a.2.is_none()) {
                    a.2 = Some((spent, now));
                }
                // a new day: the window moves on in memory, the days
                // skipped at $0
                if self.days.last().is_none_or(|&(day, _)| day != today) {
                    let old = std::mem::take(&mut self.days);
                    self.days = (0..DAYS)
                        .rev()
                        .map(|back| today - chrono::Days::new(back as u64))
                        .map(|day| (day, old.iter().find(|&&(d, _)| d == day).map_or(0.0, |&(_, v)| v)))
                        .collect();
                }
                if let Some((_, d)) = self.days.last_mut() {
                    *d += turn;
                }
            }
            Err(e) => crate::log!("collab: @{name}'s turn: {e}"),
        }
    }

    pub(super) fn costed(&mut self, who: &str) {
        let Some(a) = self.agents.iter().find(|a| a.name == who) else { return };
        let (spent, on_plan) = (a.cost(), a.harness.features().plan_price.is_some());
        // how it pays, at each turn end: a part over a change is Mixed
        let now = self.paid_now(who);
        // a part it gave back ends with this turn
        self.end_parts(who, Some(spent), on_plan);
        let (mine, rest) = std::mem::take(&mut self.delivery.unpriced).into_iter().partition(|u| u.0 == who);
        self.delivery.unpriced = rest;
        // now, read once and only when used, as most turn ends have no
        // done: a process that ended keeps no turn end
        let mut now_at = None;
        let mut at = || *now_at.get_or_insert_with(chrono::Utc::now);
        for (_, id, ix, post) in mine {
            // its own part, fixed now: what the owners before gave back
            // may end later; a claim before collab started has none known.
            // What one moved to a plan spent on the task before the move
            // is its part still.
            let Some(owner) = self.delivery.claims.get(&id).and_then(|c| c.owner.as_ref()).filter(|o| o.who == who) else { continue };
            // its turns on it so far: its tokens, kept with its dollars
            // once the parts given back end
            let spans = owner.spans_to(at()).collect();
            let own = part(owner, spent, on_plan).map(|own| (own, owner.paid(now)));
            self.delivery.due.push((id, ix, post, own, spans));
            if !self.delivery.given.iter().any(|g| g.0 == id) {
                self.priced(id);
            }
        }
        // a turn with a done or a give-back was its task's: what it works
        // on next starts at its end
        if let Some(k) = self.delivery.leaving.iter().position(|w| w == who) {
            self.delivery.leaving.swap_remove(k);
            self.work_on(who, (spent, at()));
        }
    }

    /// The task budget (omp's goal budget): a task member `i` holds whose
    /// spend since its claim passes BUDGET times the median cost of the
    /// finished tasks (once BUDGET_KNOWN of them have one) has its owner
    /// told, once, to wrap it up.
    pub(super) fn over_budget(&mut self, i: usize) {
        // weighed by the tasks paid as it pays now: a plan's estimates and
        // a key's dollars are not one scale; a mixed task, one from before
        // collab kept how it was paid and a member's own `cost` metric are
        // in no median
        let name = self.agents[i].name.clone();
        let paid = match self.paid_now(&name).0 {
            paid @ (Paid::Api | Paid::Plan) => paid,
            Paid::Mixed | Paid::Unknown => return,
        };
        let mut costs: Vec<f64> = self
            .hub
            .measured(|all| all.iter().filter(|m| m.name == "cost").filter_map(|m| m.paid.filter(|p| p.0 == paid).map(|p| p.1)).collect())
            .unwrap_or_default();
        if costs.len() < BUDGET_KNOWN {
            return;
        }
        let half = costs.len() / 2;
        let line = BUDGET * *costs.select_nth_unstable_by(half, f64::total_cmp).1;
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let me = format!("@{name}");
        // its own claim, not one in review
        let held: Vec<i64> = board.lines().filter_map(board_item).filter(|(_, state, _)| *state == me).filter_map(|(id, ..)| id.parse::<i64>().ok()).collect();
        // a task with a part paid another way is on no one scale
        let over: Vec<(i64, f64)> =
            held.into_iter().filter_map(|id| Some((id, self.task_cost(id, &name).filter(|c| c.1 == paid)?.0))).filter(|&(_, cost)| cost > line).collect();
        for &(id, cost) in &over {
            if self.agents[i].over.iter().any(|&(t, _)| t == id) {
                continue;
            }
            let body = format!(
                "@{name}: task {id} has cost ${cost:.2}, more than {BUDGET} times a finished task's median (${:.2}). Start nothing new on it: \
                 commit what works and done it, split what is left into tasks, or drop it with reopen and a handoff note",
                line / BUDGET
            );
            let _ = self.hub.notice_to("budget", &body, Some(&name), About::of(&name, Some(id), None));
        }
        self.agents[i].over = over;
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
    pub(super) fn resume_held(&mut self, asked: Option<&str>, waking: &[&str]) {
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
    pub(super) fn works_on(&self, name: &str) -> bool {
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
    pub(super) fn unread_wakes(&self, told: &mut Vec<(String, i64, String)>) {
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

    pub(super) fn refresh_questions(&mut self) {
        match self.hub.read(|s| s.pending_questions()) {
            Ok(questions) => {
                self.question_drafts.retain(&questions);
                self.questions = questions;
            }
            Err(e) => self.error(format!("could not read saved questions: {e}")),
        }
    }

    /// Retry on a member's failed turn: it is told to go on where it
    /// stopped, once.
    pub(super) fn retry(&mut self, ix: usize) {
        let Some(e) = self.entries.get_mut(ix).filter(|e| e.can_retry()) else { return };
        let Some(i) = e.agent.filter(|&i| !self.agents[i].removed) else { return };
        // a side question's: it is asked again aside, and the member's
        // conversation is told nothing
        if e.topic == "btw failed" {
            e.topic = "btw retried".into();
            let ask = format!("@{} {}", self.agents[i].name, e.text);
            self.agents[i].limited = false;
            return self.btw(&ask);
        }
        let report = e.topic == "report failed";
        e.topic = "retried".into();
        if self.surface.unseen_failures.get(&i).is_some_and(|&(entry, _)| entry == ix) {
            self.surface.unseen_failures.remove(&i);
        }
        // the person's Retry ends a usage limit's hold: what waited goes too
        self.agents[i].limited = false;
        if report {
            // Recheck the board instead of resuming the report as a user turn.
            self.hub.report_changed();
            if !self.waiting && !self.paused {
                self.flush_member(i);
            }
        } else {
            let text = format!("[collab] Your last turn failed ({}). Go on from where you stopped.", e.detail);
            self.tell(i, 0, text);
        }
    }

    /// A saved verdict can survive a stop before the screen applies it. Use
    /// the same exit path as a user approval, but only for the latest plan.
    fn apply_member_plan(&mut self, author: &str, post: i64) -> bool {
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

    pub(super) fn recover_member_plans(&mut self, told: &mut Vec<(String, i64, String)>) {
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
    pub(super) fn plan_settled(&mut self, post: i64, ok: bool) -> Option<bool> {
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

    pub(super) fn cancel_plan(&mut self, post: i64) {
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

    pub(super) fn plan_followup(&mut self, post: i64, ok: bool, text: &mut String) -> bool {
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
    pub(super) fn approval_plan(&self, e: &Entry) -> Option<usize> {
        let (n, tail) = e.text.split_once("'s plan #")?.1.split_once(' ')?;
        let n: i64 = n.parse().ok().filter(|_| tail.starts_with("waits for your approval"))?;
        self.entries.iter().rposition(|p| p.post == n && p.text.starts_with("[plan] "))
    }

    /// After advisor `i`'s turn: each design that woke it and that no
    /// advisor answered is told to it once, after the turn. One still in
    /// its queue waits; the warning itself waits for nothing.
    pub(super) fn unanswered_designs(&mut self, i: usize) {
        if self.agents[i].designs.is_empty() {
            return;
        }
        let advisors: Vec<&str> = self.agents.iter().filter(|a| self.plans(a)).map(|a| a.name.as_str()).collect();
        let a = &self.agents[i];
        // one it read in its turn leaves the queue unsent (`Agent::flush`)
        let seen = self.hub.seen(&a.name);
        let (mut kept, mut text) = (Vec::new(), String::new());
        for (id, author) in &a.designs {
            if *id > seen && a.queue.iter().any(|(about, _)| about == id) {
                kept.push((*id, author.clone()));
            } else if !self.hub.answered(*id, author, &advisors) {
                use std::fmt::Write as _;
                let _ = write!(
                    text,
                    "\n@{author}'s design #{id} waits for your answer. Your turn ended with no post to it. Text at the end of a \
                     turn wakes no one. Answer it with post and reply_to {id}."
                );
            }
        }
        let a = &mut self.agents[i];
        a.designs = kept;
        if !text.is_empty() {
            a.queue.push((0, format!("[collab]{text}")));
        }
    }

    pub(super) fn tell(&mut self, i: usize, about: i64, text: String) {
        self.tell_inner(i, about, text, false);
    }

    fn make_quick_wake(&mut self, id: i64, task: i64, member: &str) -> Option<String> {
        match self.hub.read(|s| Ok::<_, stoolap::Error>((s.quick_request(task, member)?, s.follows_line(task)?))) {
            Ok((Some(r), follows)) => Some(wake::quick(id, task, &r.title, r.accept.as_deref(), r.source.as_deref(), &follows)),
            Ok((None, _)) => None,
            Err(e) => {
                self.error(format!("could not read quick task {task}: {e}"));
                None
            }
        }
    }

    fn tell_inner(&mut self, i: usize, about: i64, mut text: String, report: bool) {
        if self.agents[i].removed {
            return;
        }
        let task_step = wake::saved_task_step(&text);
        let quick = task_step == Some(crate::store::QUICK_TAKEN);
        if let Some(step) = task_step {
            match self.hub.read(|s| s.pending_task_delivery(about, &self.agents[i].name, step)) {
                Ok(true) => {}
                Ok(false) => return,
                Err(e) => return self.error(format!("could not read task delivery #{about}: {e}")),
            }
        }
        // signed out on purpose, here or outside: it waits for the sign-in;
        // only the person's own message opens the window;
        // a sign-in outside sends what waits with the next message to one
        let provider = self.provider_of(i);
        if provider.is_some() {
            self.sign_state();
        }
        let open_tasks = about > 0 && text.starts_with("[collab] #") && text.split_once(":\n").is_some_and(|(head, _)| head.ends_with(wake::OPEN_TASKS));
        if open_tasks {
            match self.hub.accept_idle_task_post(about, Some(self.agents[i].activity())) {
                Ok(true) => {}
                Ok(false) => return,
                Err(e) => return self.error(format!("could not read open task notice: {e}")),
            }
        }
        if let Some(provider) = provider
            && self.signed_out
        {
            if report {
                return;
            }
            if about != 0 && self.agents[i].asked.iter().any(|(id, _)| *id == about) {
                self.open_sign_in(provider);
                if let Some(group) = self.sign_in.as_mut().filter(|g| g.window.provider == provider) {
                    group.window.need = member_types::sign_in::Need::Missing;
                }
            }
            self.held.push((self.agents[i].name.clone(), about, text));
            return;
        }
        // a waiting restart or a pause starts no new turn: it is told after
        if (self.waiting || self.paused) && !matches!(self.agents[i].status, Status::Working | Status::Asking) {
            if !report {
                self.held.push((self.agents[i].name.clone(), about, text));
            }
            return;
        }
        if open_tasks {
            self.offer_task_context(i, &text);
        }
        if self.hold_for_task_context(i) {
            if wake::task_context_priority(&text) {
                self.defer_task_context(i);
            } else {
                self.agents[i].queue.push((about, text));
                self.flush_member(i);
                return;
            }
        }
        let a = &mut self.agents[i];
        if matches!(a.status, Status::NotStarted | Status::Exited) && a.session.is_none() {
            // a new conversation has read none of the group
            self.hub.rewind(&a.name, REREAD);
        }
        // its new turn makes what it thought comes next past
        forget_suggestion(&mut self.ghosts, &a.name);
        // a point to rewind to: its conversation and its read just before
        // this, once it has a reply to fork at; one told mid-turn waits for
        // that turn's end, its last reply then (no uuid till its TurnEnd)
        if !a.last_reply.is_empty() {
            let uuid = if matches!(a.status, Status::Working | Status::Asking) { String::new() } else { a.last_reply.clone() };
            let turn = agents::Turn { text: text.clone(), at: now(), seen: self.hub.seen(&a.name), uuid };
            a.turns.push(turn);
        }
        // an idle member's wake goes now, with its read
        let now = a.status == Status::Idle && a.joining.is_none() && !a.limited;
        if now && !quick && about > 0 {
            a.offer_advisor_quick(&mut text);
        }
        let wake = (now && wake::is_question_reply(about, &text)).then(|| crate::runtime::hub::QuestionWake::new(&self.hub, &a.name, vec![about]));
        let (text, mark) =
            match (!quick && (about > 0 || a.read_due) && now).then(|| server::read_for(&self.hub, &a.name, a.harness.features().diff_by_command)).flatten() {
                Some((read, mark)) => (wake::woken(&[(about, text)], &read), Some(mark)),
                None if !quick && now && std::mem::take(&mut a.read_due) => (text + wake::READ_FIRST, None),
                None => (text, None),
            };
        if now && !quick {
            a.read_due = false;
        }
        let waited = a.joining;
        let starting = matches!(a.status, Status::NotStarted | Status::Exited);
        if now || starting {
            a.allow_next_plan_turn(&self.hub);
        }
        if let Err(e) = a.tell_wake(about, text, &self.paths, &self.opts, i, &self.delivery.agent_tx, wake, mark) {
            if let Some(&blocked) = e.get_ref().and_then(|e| e.downcast_ref::<crate::trust::Blocked>()) {
                self.project_settings(i, Some(blocked));
            } else {
                let name = a.name.clone();
                let launch_failed = self.tern && starting && matches!(a.status, Status::NotStarted | Status::Exited);
                let ix = self.entry("collab", launch_failed.then_some(i), Kind::Error, format!("could not reach @{name}: {e}"), String::new());
                if launch_failed {
                    self.surface.unseen_failures.insert(i, (ix, "The member did not start."));
                    self.arrived_unlisted(ix);
                }
            }
        }
        if self.agents[i].since.is_some() {
            self.surface.unseen_failures.remove(&i);
        }
        // just started for this wake: it goes once its collab server joins,
        // with its read, or after JOIN_WAIT without
        if let Some(started) = self.agents[i].joining.filter(|_| waited.is_none()) {
            let (hub, name) = (self.hub.clone(), self.agents[i].name.clone());
            match self.tx.clone() {
                Some(tx) => {
                    self.wait_for_member_join(i, started, hub, name, tx);
                }
                None => self.joined(i, started),
            }
        }
    }

    pub(super) fn wait_for_member_join(&self, i: usize, started: Instant, hub: Arc<Hub>, name: String, tx: Sender<Ev>) {
        let _ = self.event_workers.spawn("join", move |stop| {
            let start = Instant::now();
            while hub.online_slot(&name).is_none() && start.elapsed() < JOIN_WAIT {
                if !event_delay(&stop, Duration::from_millis(100)) {
                    return;
                }
            }
            if !stop.load(Ordering::Acquire) {
                let _ = tx.send(Ev::Joined(i, started));
            }
        });
    }

    pub(super) fn project_settings(&mut self, i: usize, blocked: Option<crate::trust::Blocked>) {
        let member = &mut self.agents[i];
        let next = blocked.map(|reason| (member.harness, reason));
        if std::mem::replace(&mut member.project_blocked, next) == next {
            return;
        }
        if let Some((provider, reason)) = next {
            let outcome = if provider.features().trust_blocks_start { "did not start Antigravity" } else { "started without Claude Code project settings" };
            let name = &member.name;
            let note = format!("@{name} {outcome}: {reason}. Restart collab to review repository trust.");
            self.info(note);
        }
    }

    /// Member `i`'s collab server joined, or waiting for it gave up: the
    /// wakes that waited go, with its read when it has one.
    pub(super) fn joined(&mut self, i: usize, started: Instant) {
        if self.agents[i].joining != Some(started) {
            return;
        }
        self.agents[i].joining = None;
        self.flush_member(i);
    }

    pub(super) fn reports_enabled(&self) -> bool {
        !self.quit && !self.waiting && !self.building && !self.paused && !self.close_screen.confirming && self.sign_in.is_none()
    }

    /// The main loops call only after startup or an event batch. Runtime
    /// decides whether this batch made a report due.
    pub(crate) fn prepare_report(&mut self) {
        let Some(tx) = self.tx.as_ref().filter(|_| self.reports_enabled()) else { return };
        match self.hub.prepare_report(&self.agents) {
            Ok(Some(job)) => {
                let tx = tx.clone();
                let root = self.paths.root.clone();
                let hub = self.hub.clone();
                let project = self.project_control.is_some();
                if let Err(e) = self.event_workers.spawn("report", move |_| {
                    let running = if project {
                        "from the Collab desktop package"
                    } else {
                        match stale_with(&root, |args| job.git(&hub, &root, args)) {
                            Some(Some(stale)) => stale,
                            Some(None) => "no newer code detected",
                            None => "unknown",
                        }
                    };
                    let wake = job.render(&hub, &root, running);
                    let _ = tx.send(Ev::Report(wake));
                }) {
                    self.hub.report_worker_failed();
                    self.error(format!("could not prepare the advisor report: {e}"));
                }
            }
            Ok(None) => {}
            Err(e) => self.error(format!("could not read tasks for the advisor report: {e}")),
        }
        if self.hub.idle_tasks_due() && self.idle_tasks_enabled() {
            match self.hub.prepare_idle_tasks(&self.agents) {
                Ok(Some(ticket)) => {
                    if let Some(tx) = &self.tx {
                        let _ = tx.send(Ev::IdleTasks(ticket));
                    }
                }
                Ok(None) => {}
                Err(e) => self.error(format!("could not read open tasks: {e}")),
            }
        }
    }

    fn idle_tasks_enabled(&self) -> bool {
        self.reports_enabled() && self.shells.is_empty() && self.commands.side_runs.is_empty() && !self.held_wake()
    }

    fn held_wake(&self) -> bool {
        self.held.iter().any(|(name, _, _)| self.agents.iter().any(|a| a.name == *name && idle::takes_wakes(a)))
    }

    /// Something waits that collab will send to a member.
    pub(super) fn wake_waits(&self) -> bool {
        self.held_wake() || self.agents.iter().any(|a| !a.queue.is_empty() && idle::takes_wakes(a))
    }

    pub(super) fn idle_advisor_ended(&mut self, name: &str, unavailable: bool) {
        match self.hub.idle_advisor_ended(name, unavailable) {
            Ok(Some(batch)) => {
                self.held.retain(|(_, id, _)| *id != batch);
                for a in &mut self.agents {
                    a.queue.retain(|(id, _)| *id != batch);
                }
            }
            Ok(None) => {}
            Err(e) => self.error(format!("could not hand off open tasks: {e}")),
        }
    }

    pub(super) fn send_idle_tasks(&mut self, ticket: u64) {
        if let Err(e) = self.hub.dispatch_idle_tasks(ticket, &self.agents, self.idle_tasks_enabled()) {
            self.error(format!("could not notify members of open tasks: {e}"));
        }
    }

    pub(super) fn send_report(&mut self, wake: hub::ReportWake) {
        match self.hub.dispatch_report(&wake, &self.agents, self.reports_enabled()) {
            Ok(Some(i)) => {
                self.tell_inner(i, 0, wake.text, true);
                if !matches!(self.agents[i].status, Status::Working | Status::Asking) {
                    self.report_turn_ended(&self.agents[i].name.clone(), false);
                }
            }
            Ok(None) => {}
            Err(e) => self.error(format!("could not start the advisor report: {e}")),
        }
    }

    pub(super) fn report_turn_ended(&mut self, name: &str, normal: bool) -> bool {
        match self.hub.report_turn_ended(name, normal) {
            Ok(was_report) => was_report,
            Err(e) => {
                self.error(format!("could not save the advisor report: {e}"));
                true
            }
        }
    }
}
