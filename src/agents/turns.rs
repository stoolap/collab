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

//! A member's turns: what starts one (a message, its queue, a job's end, a
//! compaction, a /context), what it used, and its end.

use std::sync::mpsc::Sender;

use super::*;
use crate::runtime::hub::{QuestionWake, ReadMark};
use crate::runtime::member::AgentEvent;
use crate::runtime::wake::{COMPACTING, READ_FIRST, is_question_reply, woken};

impl Agent {
    pub(crate) fn offer_advisor_quick(&self, text: &mut String) {
        crate::runtime::wake::offer_advisor_quick(text, || self.proc.as_ref().is_some_and(|proc| proc.quick_tasks()));
    }

    /// Sends `text` as the member's next message: now if it is idle (starting
    /// its process if need be), else when its turn ends. A message's wake
    /// that starts the process waits for its collab server (`joining`).
    pub fn tell(&mut self, about: i64, text: String, paths: &Paths, opts: &Options, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<()> {
        self.tell_wake(about, text, paths, opts, ix, tx, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tell_wake(
        &mut self,
        about: i64,
        text: String,
        paths: &Paths,
        opts: &Options,
        ix: usize,
        tx: &Sender<(usize, AgentEvent)>,
        wake: Option<QuestionWake>,
        read: Option<ReadMark>,
    ) -> io::Result<()> {
        // a wake queued here is not written: `read`, dropped, leaves its
        // messages unread
        match self.status {
            _ if self.ending => {
                self.queue.push((about, text));
                Ok(())
            }
            Status::Working | Status::Asking => {
                self.queue.push((about, text));
                Ok(())
            }
            Status::Idle if self.joining.is_some() || self.limited => {
                self.queue.push((about, text));
                Ok(())
            }
            Status::NotStarted | Status::Exited => {
                self.start(paths, opts, ix, tx)?;
                if about > 0 || self.read_due {
                    self.joining = Some(Instant::now());
                }
                if self.joining.is_some() || self.limited {
                    self.queue.push((about, text));
                    return Ok(());
                }
                if self.resuming {
                    self.first = Some(text.clone());
                }
                let suggest = self.asker(|id| id == about, 0);
                self.send_user(&text, suggest)
            }
            Status::Idle => {
                self.remember_antigravity_plan(paths);
                let suggest = self.asker(|id| id == about, 0);
                self.send_user_inner(&text, suggest, wake, read)
            }
        }
    }

    /// Runs it on `proc`, a test's.
    #[cfg(test)]
    pub(crate) fn run_on(&mut self, proc: Box<dyn Harness>) {
        self.proc = Some(proc);
    }

    /// The person whose post it sends now, if any: one `going` names
    /// after `seen`. Every post `going` names leaves `asked`; one up to
    /// `seen` the member read in its turn, and asks for no guess.
    fn asker(&mut self, going: impl Fn(i64) -> bool, seen: i64) -> Option<String> {
        let mut who = None;
        self.asked.retain(|(id, human)| {
            let gone = going(*id);
            if gone && *id > seen {
                who = Some(human.clone());
            }
            !gone
        });
        who
    }

    /// After a turn: sends what was queued meanwhile, as one message,
    /// leaving out what the member already read in the group (up to `seen`)
    /// during that turn: a turn about it would only say there is nothing new.
    /// A message's wake goes with the member's read (`read`, None when it
    /// cannot be had), as `woken` makes it.
    pub fn flush(&mut self, seen: i64, read: impl FnOnce() -> Option<(String, ReadMark)>) -> io::Result<()> {
        self.flush_wakes(seen, read, None)
    }

    pub(crate) fn flush_wakes(&mut self, seen: i64, read: impl FnOnce() -> Option<(String, ReadMark)>, hub: Option<&Arc<Hub>>) -> io::Result<()> {
        if self.status != Status::Idle || self.ending || self.joining.is_some() || self.limited {
            return Ok(());
        }
        // the compaction first; what was queued goes after its turn
        if std::mem::take(&mut self.compact_due) {
            return self.request_compaction();
        }
        if let Some(who) = self.context_due.take() {
            return self.ask_context(who);
        }
        let mut fresh = std::mem::take(&mut self.queue);
        let suggest = self.asker(|id| fresh.iter().any(|(q, _)| *q == id), seen);
        // 0: collab's own word, about no message, always goes
        fresh.retain(|(id, text)| *id == 0 || *id > seen || is_question_reply(*id, text));
        if let Some(hub) = hub {
            // A user's earlier wake can already have delivered a queued release.
            fresh.retain(|(id, text)| {
                crate::runtime::wake::saved_task_step(text) != Some(crate::store::WAIT_RELEASE)
                    || hub.read(|s| s.pending_task_delivery(*id, &self.name, crate::store::WAIT_RELEASE)).unwrap_or(true)
            });
        }
        if fresh.is_empty() {
            return Ok(());
        }
        let wake = hub.and_then(|hub| {
            let ids: Vec<_> = fresh.iter().filter(|(id, text)| is_question_reply(*id, text)).map(|(id, _)| *id).collect();
            (!ids.is_empty()).then(|| QuestionWake::new(hub, &self.name, ids))
        });
        let quick = fresh.iter().all(|(_, text)| crate::runtime::wake::is_quick(text));
        let due = !quick && std::mem::take(&mut self.read_due);
        if !quick {
            for (_, text) in &mut fresh {
                self.offer_advisor_quick(text);
            }
        }
        let (text, mark) = match (!quick && (due || fresh.iter().any(|(id, _)| *id > 0))).then(read).flatten() {
            Some((r, mark)) => (woken(&fresh, &r), Some(mark)),
            None => (fresh.into_iter().map(|(_, t)| t).collect::<Vec<_>>().join("\n\n") + if due { READ_FIRST } else { "" }, None),
        };
        if let Some(hub) = hub {
            self.allow_next_plan_turn(hub);
        }
        self.send_user_inner(&text, suggest, wake, mark)
    }

    /// Starts a turn for its background jobs' ends if one is due and it is
    /// idle; else the end goes with its next request, or this runs again
    /// at its turn's end.
    pub fn wake_jobs(&mut self) -> io::Result<()> {
        if !self.jobs_due || self.status != Status::Idle || self.ending || self.joining.is_some() || self.limited {
            return Ok(());
        }
        let turn = harness::Turn { model: self.model.as_deref(), effort: self.effort.as_deref(), planning: self.planning, suggest: None };
        running(&mut self.proc)?.wake_jobs(&turn)?;
        self.jobs_due = false;
        self.works();
        (self.doing, self.doing_since) = (None, None);
        self.begin_turn();
        Ok(())
    }

    pub(crate) fn allow_next_plan_turn(&mut self, hub: &Hub) {
        if let Some(turn) = self.cancelled_plan_turn.take() {
            hub.next_plan_turn(&self.name, turn);
        }
    }

    /// When what it shows it does began: a compaction's start, else its
    /// turn's.
    pub fn doing_for(&self) -> Option<Instant> {
        self.doing_since.or(self.since)
    }

    /// Compacts its context, keeping what its work goes on from: now if it
    /// is idle, else once its turn ends. A member not running has nothing to
    /// compact, and one compacting now nothing more: a second would only
    /// summarize the summary.
    pub fn compact(&mut self) -> io::Result<()> {
        self.compact_auto = false;
        self.request_compaction()
    }

    /// A compaction collab asks for itself, after a merge or at a work
    /// boundary, of a member whose program takes one; one the person asked
    /// for stays theirs.
    pub fn compact_automatically(&mut self) -> io::Result<()> {
        if !self.harness.features().auto_compact {
            return Ok(());
        }
        if !self.compact_due && !self.compacting {
            self.compact_auto = true;
        }
        self.request_compaction()
    }

    fn request_compaction(&mut self) -> io::Result<()> {
        if self.compacting {
            return Ok(());
        }
        match self.status {
            // a compaction is a request too: past the usage limit it waits
            Status::Working | Status::Asking => {
                self.compact_due = true;
                Ok(())
            }
            Status::Idle if self.limited => {
                self.compact_due = true;
                Ok(())
            }
            Status::Idle => {
                running(&mut self.proc)?.compact()?;
                self.works();
                self.compacting = true;
                self.begin_turn();
                // its turn is the compaction: said so, from any program
                (self.doing, self.doing_since) = (Some(COMPACTING.into()), Some(Instant::now()));
                self.doing_tool = None;
                Ok(())
            }
            Status::NotStarted | Status::Exited => Ok(()),
        }
    }

    pub fn skip_compaction(&mut self) {
        self.compacting = false;
        self.since = None;
        self.status = Status::Idle;
        self.stopped = false;
        (self.doing, self.doing_since) = (None, None);
    }

    /// Whether a /context it was asked waits for its reply.
    pub fn context_waits(&self) -> bool {
        self.context_due.is_some() || self.context_asked
    }

    /// Asks Claude Code what fills its context: now if it is idle, else once
    /// its turn ends (not again when that turn is the /context). A member
    /// not running has no context. One the person asks for too is theirs.
    pub fn ask_context(&mut self, who: ContextFor) -> io::Result<()> {
        if !self.harness.features().context && self.proc.is_some() {
            return Err(io::Error::other("this member's program does not support /context"));
        }
        match self.status {
            Status::Working | Status::Asking => {
                let waiting = if self.context_asked { self.context_replies.back_mut() } else { Some(self.context_due.get_or_insert(who)) };
                if let (Some(asked), ContextFor::Person) = (waiting, who) {
                    *asked = who;
                }
                Ok(())
            }
            Status::Idle => {
                running(&mut self.proc)?.ask_context()?;
                self.works();
                self.context_asked = true;
                self.context_replies.push_back(who);
                self.begin_turn();
                Ok(())
            }
            Status::NotStarted | Status::Exited => Ok(()),
        }
    }

    /// Runs `then` once what was sent to its program is written (true) or
    /// failed (false); none running: false now.
    pub fn written(&mut self, then: Box<dyn FnOnce(bool) + Send>) {
        match self.proc.as_mut() {
            Some(p) => p.written(then),
            None => then(false),
        }
    }

    /// Sends `text` as its next turn; `suggest`, the person whose post it
    /// carries, makes that turn end with a guess at their next message.
    pub(super) fn send_user(&mut self, text: &str, suggest: Option<String>) -> io::Result<()> {
        self.send_user_inner(text, suggest, None, None)
    }

    fn send_user_inner(&mut self, text: &str, suggest: Option<String>, wake: Option<QuestionWake>, read: Option<ReadMark>) -> io::Result<()> {
        let briefed;
        let text = if self.brief_due {
            briefed = format!("{}\n\n{text}", self.brief_note);
            &briefed
        } else {
            text
        };
        let turn = harness::Turn { model: self.model.as_deref(), effort: self.effort.as_deref(), planning: self.planning, suggest: suggest.as_deref() };
        let proc = running(&mut self.proc)?;
        match (wake, read) {
            (wake, Some(read)) => proc.send_read(text, &turn, wake, read)?,
            (Some(wake), None) => proc.send_question(text, &turn, wake)?,
            (None, None) => proc.send(text, &turn)?,
        }
        self.brief_due = false;
        self.works();
        (self.doing, self.doing_since) = (None, None);
        self.begin_turn();
        Ok(())
    }

    /// Its turn begins, unless one is under way: when, and its spend and
    /// last request counted then. A status an earlier turn left unread goes.
    pub fn begin_turn(&mut self) {
        if self.since.is_none() {
            self.fail_status = None;
            self.turn_effort.clone_from(&self.effort);
            self.since = Some(Instant::now());
            self.turn_from = (self.cost(), self.tokens_to.as_ref().map_or(0, |t| t.1));
        }
    }

    /// What its turn that ends used: the tokens it read uncached and wrote,
    /// then its spend, each none when not known. `requests`: the input,
    /// cached and output tokens of its turn's requests (`turn_requests`),
    /// for a member that records them; none takes `used`. Read after its
    /// end's cost is in (`on_turn_end`), before `used` is kept.
    pub fn turn_used(&self, dollars: bool, requests: Option<[u64; 3]>) -> (Option<u64>, Option<f64>) {
        let [_, i, c, o] = self.used;
        let [input, cached, output] = requests.unwrap_or([i, c, o]);
        let tokens = Some(input.saturating_sub(cached) + output).filter(|&n| n > 0);
        let spent = self.cost() - self.turn_from.0;
        (tokens, Some(spent).filter(|&s| dollars && s >= 0.0))
    }

    /// Ends the turn and returns newly reported USD for the merge counter.
    pub fn on_turn_end(&mut self, cost: Option<f64>, window: u64) -> f64 {
        let mut reported = 0.0;
        if let Some(cost) = cost {
            let change = cost - self.cost_now;
            if self.price_unknown() {
                // the session's count goes on and the totals stay, so a
                // turn back at Anthropic's address adds its own dollars alone
                self.cost_before -= change;
                self.reported_usd.get_or_insert(0.0);
                self.base_unknown = false;
            } else {
                self.reported_usd = Some(self.reported_usd.map_or(cost, |total| (total + change).max(0.0)));
                // Its session's spend before, counted again: this one turn's
                // historical delta is unknown.
                if std::mem::take(&mut self.base_unknown) {
                    self.cost_before -= cost;
                    self.turn_from.0 = f64::INFINITY;
                } else {
                    reported = change;
                }
            }
            self.cost_now = cost;
        }
        self.context_asked = false;
        self.compacting = false;
        self.speed_due = false;
        if window > 0 && self.told_window == 0 {
            self.window = window;
        }
        if self.context > 0 {
            if self.contexts.len() == CONTEXTS {
                self.contexts.remove(0);
            }
            self.contexts.push(self.context);
        }
        self.since = None;
        self.request_state = None;
        // a stopped process's last turn leaves no process to be idle
        if self.status != Status::Exited && !self.ending {
            self.status = Status::Idle;
        }
        (self.doing, self.doing_since) = (None, None);
        // a call cut off with its turn gets no result
        self.calls.clear();
        self.stopped = false;
        reported
    }
}
