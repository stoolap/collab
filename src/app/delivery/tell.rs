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

//! One wake to one member: whether it goes now, waits or starts the
//! member, with its read, and the wait for a started member to join.

use super::*;

impl App {
    /// Retry on a member's failed turn: it is told to go on where it
    /// stopped, once.
    pub(in crate::app) fn retry(&mut self, ix: usize) {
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

    /// After advisor `i`'s turn: each design that woke it and that no
    /// advisor answered is told to it once, after the turn. One still in
    /// its queue waits; the warning itself waits for nothing.
    pub(in crate::app) fn unanswered_designs(&mut self, i: usize) {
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

    pub(in crate::app) fn tell(&mut self, i: usize, about: i64, text: String) {
        self.tell_inner(i, about, text, false, &[]);
    }

    pub(super) fn make_quick_wake(&mut self, id: i64, task: i64, member: &str) -> Option<String> {
        match self.hub.read(|s| Ok::<_, stoolap::Error>((s.quick_request(task, member)?, s.follows_line(task)?))) {
            Ok((Some(r), follows)) => Some(wake::quick(id, task, &r.title, r.accept.as_deref(), r.source.as_deref(), &follows)),
            Ok((None, _)) => None,
            Err(e) => {
                self.error(format!("could not read quick task {task}: {e}"));
                None
            }
        }
    }

    pub(super) fn tell_inner(&mut self, i: usize, about: i64, mut text: String, report: bool, releases: &[(String, i64, String)]) {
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
        if self.queue_for_tool_move(i) {
            self.agents[i].queue.push((about, text));
            self.flush_member(i);
            return;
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
        let read = || server::read_for(&self.hub, &a.name, a.harness.features().diff_by_command);
        let (text, mark, wake) = if now && !releases.is_empty() && releases.iter().any(|(member, ..)| *member == a.name) {
            let (text, mark, wake) = reply_with_releases(&self.hub, &a.name, about, text, releases, read());
            (text, mark, Some(wake))
        } else {
            let wake = (now && wake::is_question_reply(about, &text)).then(|| hub::QuestionWake::new(&self.hub, &a.name, vec![about]));
            let (text, mark) = match (!quick && (about > 0 || a.read_due) && now).then(read).flatten() {
                Some((read, mark)) => (wake::woken(&[(about, text)], &read), Some(mark)),
                None if !quick && now && std::mem::take(&mut a.read_due) => (text + wake::READ_FIRST, None),
                None => (text, None),
            };
            (text, mark, wake)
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

    pub(in crate::app) fn wait_for_member_join(&self, i: usize, started: Instant, hub: Arc<Hub>, name: String, tx: Sender<Ev>) {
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

    pub(in crate::app) fn project_settings(&mut self, i: usize, blocked: Option<crate::trust::Blocked>) {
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
    pub(in crate::app) fn joined(&mut self, i: usize, started: Instant) {
        if self.agents[i].joining != Some(started) {
            return;
        }
        self.agents[i].joining = None;
        self.flush_member(i);
    }
}

/// A reply can carry this member's saved notices across the same write boundary.
fn reply_with_releases(
    hub: &Arc<hub::Hub>,
    member: &str,
    reply: i64,
    text: String,
    releases: &[(String, i64, String)],
    read: Option<(String, hub::ReadMark)>,
) -> (String, Option<hub::ReadMark>, hub::QuestionWake) {
    let mut items = vec![(reply, text)];
    let mut ids = Vec::new();
    for (_, id, body) in releases.iter().filter(|(name, ..)| name == member) {
        ids.push(*id);
        items.push((*id, format!("[collab] #{id} @{SYSTEM}{}:\n{body}{}", wake::TASK_WAIT_ENDED, wake::READ_FIRST)));
    }
    let wake = hub::QuestionWake::new(hub, member, ids);
    match read {
        Some((read, mark)) => (wake::woken(&items, &read), Some(mark), wake),
        None => {
            let mut text = String::new();
            for (_, item) in items {
                text.push_str(item.strip_suffix(wake::READ_FIRST).unwrap_or(&item));
                text.push_str("\n\n");
            }
            text.push_str(wake::READ_FIRST.trim_start());
            (text, None, wake)
        }
    }
}
