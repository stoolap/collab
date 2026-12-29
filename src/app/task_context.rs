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
use crate::harness::claude::{FirstDelivery, FirstTurn};
use crate::rules::task_gate;
use crate::runtime::forward;
use crate::runtime::hub::MemberState;
use crate::runtime::task_context as trial;
use crate::store::task_context::{EarlierTasks, StartIds, StartOutcome, TaskStart};

mod earlier;

#[derive(Default)]
pub(super) struct State {
    starts: HashMap<usize, Start>,
    replaying_wakes: bool,
}

struct Start {
    record: TaskStart,
    /// What the first message says after the record, of earlier tasks.
    earlier: String,
    phase: Phase,
}

enum Phase {
    Armed,
    Checking(Arc<AtomicBool>),
    Ready,
    Clearing,
    Launched,
}

impl App {
    pub(super) fn task_context_enabled(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.harness == harness::Kind::Claude && trial::enabled(&self.paths.data, &a.name)
    }

    pub(super) fn recover_task_contexts(&mut self) {
        self.delivery.task_context.replaying_wakes = true;
        task_gate::open_all(&self.paths.data);
        for i in 0..self.agents.len() {
            if self.agents[i].harness == harness::Kind::Claude {
                self.arm_task_context(i);
            }
        }
    }

    pub(super) fn flush_task_contexts(&mut self) {
        self.delivery.task_context.replaying_wakes = false;
        let pending: Vec<_> = self.delivery.task_context.starts.keys().copied().collect();
        for i in pending {
            self.flush_member(i);
        }
    }

    pub(super) fn arm_task_context(&mut self, i: usize) {
        if self.delivery.task_context.starts.contains_key(&i) {
            return;
        }
        let name = self.agents[i].name.clone();
        match self.hub.read(|s| s.pending_task_context(&name)) {
            Ok(Some(record)) if record.writing => self.recover_task_context(i, record),
            Ok(Some(record)) => {
                self.delivery.task_context.starts.insert(i, Start { record, earlier: String::new(), phase: Phase::Armed });
            }
            Ok(None) => {}
            Err(e) => self.error(format!("Could not read @{name}'s task start: {e}")),
        }
    }

    pub(super) fn hold_for_task_context(&self, i: usize) -> bool {
        self.delivery.task_context.starts.get(&i).is_some_and(|s| !matches!(s.phase, Phase::Launched))
    }

    /// Ends the turn that claimed the task, once Claude Code has the claim's
    /// `reply`, as /stop does but with the start kept. The member's own word
    /// is not enough: most went on in the same turn.
    pub(super) fn end_claim_turn(&mut self, i: usize, reply: &str) {
        // `claim`, or `task` with claim set
        if !(reply.starts_with("claimed task ") || reply.starts_with("added task ")) || !reply.contains(trial::END_TURN) {
            return;
        }
        // the claim's notice comes on another channel, maybe after this
        self.arm_claim(i);
        if self.claim_armed(i)
            && let Err(e) = self.agents[i].interrupt()
        {
            self.error(format!("Could not end @{}'s turn: {e}", self.agents[i].name));
        }
    }

    pub(super) fn claim_noticed(&mut self, i: usize) {
        self.arm_claim(i);
        if self.hold_for_task_context(i) && !self.agents[i].is_busy() {
            // that turn ended before the notice came
            self.claim_turn_ended(i);
            self.flush_member(i);
        }
    }

    /// Takes up the start of a claim made in a turn. One the person stopped
    /// while the claim ran starts nothing.
    fn arm_claim(&mut self, i: usize) {
        if !self.hold_for_task_context(i) {
            self.arm_task_context(i);
            if self.agents[i].stopped {
                self.stop_task_context(i);
            }
        }
    }

    fn claim_armed(&self, i: usize) -> bool {
        self.delivery.task_context.starts.get(&i).is_some_and(|s| s.record.head.is_some() && matches!(s.phase, Phase::Armed))
    }

    /// Its turn is over, so its next one may use tools. True when that turn
    /// ended for a task that starts next.
    pub(super) fn claim_turn_ended(&mut self, i: usize) -> bool {
        task_gate::open(&self.paths.data, &self.agents[i].name);
        self.claim_armed(i)
    }

    /// A single task in the group's ordinary writer wake. The rendered title
    /// is one line, so it cannot supply a second task or its own instruction.
    pub(super) fn offer_task_context(&mut self, i: usize, text: &str) -> bool {
        let Some(task) = single_task(text) else { return false };
        if !self.task_context_enabled(i) || self.agents[i].is_busy() || self.agents[i].has_jobs() {
            return false;
        }
        let name = self.agents[i].name.clone();
        let Ok(first) = FirstTurn::generate() else { return false };
        let ids = StartIds { session: first.session_id(), message: first.message_id() };
        match self.hub.write(|s| s.offer_task_context(task, &name, ids)) {
            Ok(true) => self.arm_task_context(i),
            Ok(false) => {}
            Err(e) => self.error(format!("Could not keep @{name}'s task offer: {e}")),
        }
        self.delivery.task_context.starts.get(&i).is_some_and(|s| s.record.offer && s.record.task == task)
    }

    /// True when a reset owns the next turn. The ordinary flush still runs
    /// on the new process, to put today's read after the saved first record.
    pub(super) fn task_context_boundary(&mut self, i: usize) -> bool {
        let Some(start) = self.delivery.task_context.starts.get(&i) else { return false };
        let a = &self.agents[i];
        match start.phase {
            Phase::Clearing => return true,
            Phase::Launched => return false,
            _ => {}
        }
        if self.delivery.task_context.replaying_wakes {
            return true;
        }
        if self.paused || self.waiting || self.quit || a.is_busy() || a.stopped || a.limited || a.ending {
            return false;
        }
        let urgent = a.queue.iter().any(|(_, text)| wake::task_context_priority(text));
        if urgent || self.hub.read(|s| s.pending_question_id(&a.name)).ok().flatten().is_some() {
            self.defer_task_context(i);
            return false;
        }
        if a.removed {
            self.stop_task_context(i);
            return false;
        }
        let blocked = [
            (!self.task_context_enabled(i), "the task context setting is off"),
            (a.has_jobs(), "a background job still runs"),
            (a.planning, "you are in plan mode"),
        ];
        if let Some((_, why)) = blocked.iter().find(|(is, _)| *is) {
            // told to end its turn, it waits for a word to go on
            if start.record.head.is_some() {
                self.fall_back_to_task_context(i, Some(why));
            } else {
                self.stop_task_context(i);
            }
            return false;
        }
        match start.phase {
            Phase::Armed => self.prepare_task_context(i),
            Phase::Ready => self.begin_task_context(i),
            Phase::Checking(_) => true,
            Phase::Clearing | Phase::Launched => false,
        }
    }

    pub(super) fn defer_task_context(&mut self, i: usize) {
        if let Some(start) = self.delivery.task_context.starts.get_mut(&i)
            && matches!(start.phase, Phase::Ready | Phase::Checking(_))
        {
            if let Phase::Checking(stop) = &start.phase {
                stop.store(true, Ordering::Release);
            }
            start.phase = Phase::Armed;
        }
    }

    /// Runs the Git reads that the start needs on a worker: whether a claim
    /// made in a turn left the worktree as it was, and what the earlier
    /// tasks changed. A start that needs neither begins at once.
    fn prepare_task_context(&mut self, i: usize) -> bool {
        let Some(start) = self.delivery.task_context.starts.get_mut(&i) else { return false };
        let tasks = self.hub.read(|s| s.earlier_tasks(start.record.task)).unwrap_or_else(|e| {
            crate::log!("collab: could not read the earlier tasks of task {}: {e}", start.record.task);
            EarlierTasks::default()
        });
        let (head, record) = (start.record.head.clone(), start.record.record.len());
        if head.is_none() && tasks == EarlierTasks::default() {
            return self.begin_task_context(i);
        }
        let Some(tx) = self.tx.clone() else { return false };
        let (dir, root) = (self.agents[i].dir.clone(), self.paths.root.clone());
        let stop = Arc::new(AtomicBool::new(false));
        start.phase = Phase::Checking(stop.clone());
        if let Err(e) = self.event_workers.spawn("task context", move |close| {
            let cancelled = || stop.load(Ordering::Acquire) || close.load(Ordering::Acquire);
            let same = head.is_none() || trial::clean_head(&dir, cancelled) == head;
            let earlier = same.then(|| earlier::render(&root, record, &tasks, &cancelled));
            if !cancelled() {
                let _ = tx.send(Ev::TaskContextReady(i, stop, earlier));
            }
        }) {
            self.error(format!("Could not check the task worktree: {e}"));
            self.stop_task_context(i);
            return false;
        }
        true
    }

    /// `earlier` is the text of the earlier tasks; None when the worktree
    /// changed after the claim.
    pub(super) fn task_context_prepared(&mut self, i: usize, check: &Arc<AtomicBool>, earlier: Option<String>) {
        let Some(start) = self.delivery.task_context.starts.get_mut(&i).filter(|s| matches!(&s.phase, Phase::Checking(current) if Arc::ptr_eq(current, check)))
        else {
            return;
        };
        match earlier {
            Some(earlier) if !self.agents[i].is_busy() => {
                start.earlier = earlier;
                start.phase = Phase::Ready;
            }
            Some(_) => {
                // A question or review took the old conversation first. Check
                // the worktree again when that turn is over.
                start.phase = Phase::Armed;
                return;
            }
            None => self.fall_back_to_task_context(i, Some("your worktree changed after the claim")),
        }
        self.flush_member(i);
    }

    fn begin_task_context(&mut self, i: usize) -> bool {
        let name = self.agents[i].name.clone();
        let message = &self.delivery.task_context.starts[&i].record.message;
        match self.hub.read(|s| s.can_start_task_context(&name, message)) {
            Ok(true) => {}
            Ok(false) => {
                self.fall_back_to_task_context(i, None);
                return false;
            }
            Err(e) => {
                self.error(format!("Could not check @{name}'s task start: {e}"));
                self.stop_task_context(i);
                return false;
            }
        }
        if let Err(e) = self.hub.write(|s| s.forget_session(&name)) {
            self.error(format!("Could not leave @{name}'s old conversation: {e}"));
            self.stop_task_context(i);
            return false;
        }
        self.hub.rewind(&name, REREAD);
        self.usages.remove(&name);
        let _ = std::fs::remove_file(context_file(&self.paths, &name));
        self.mcp_cut.remove(&name);
        forward::end_member(&self.hub.personal_mcp, &name);
        self.agents[i].clear();
        if self.agents[i].ending {
            if let Some(start) = self.delivery.task_context.starts.get_mut(&i) {
                start.phase = Phase::Clearing;
            }
            true
        } else {
            self.launch_task_context(i)
        }
    }

    fn launch_task_context(&mut self, i: usize) -> bool {
        if self.agents[i].removed || !self.task_context_enabled(i) {
            self.stop_task_context(i);
            return false;
        }
        let Some(start) = self.delivery.task_context.starts.get_mut(&i) else { return false };
        let first = match first_turn(&start.record) {
            Ok(first) => first,
            Err(e) => {
                self.error(format!("Could not read the task conversation identities: {e}"));
                self.stop_task_context(i);
                return false;
            }
        };
        let (record, message) = (format!("{}{}", start.record.record, start.earlier), start.record.message.clone());
        let hub = self.hub.clone();
        let name = self.agents[i].name.clone();
        let member = name.clone();
        let before_write = Box::new(move |text: &str| {
            if hub.is_stopping() || !hub.write(|s| s.writing_task_context(&member, &message)).map_err(io::Error::other)? {
                return Err(io::Error::other("The task start was stopped or is no longer current."));
            }
            Ok(format!("{record}\n\n{text}"))
        });
        start.phase = Phase::Launched;
        let a = &mut self.agents[i];
        if let Err(e) = a.start_task_conversation(&self.paths, &self.opts, i, &self.delivery.agent_tx, &first, before_write) {
            self.error(format!("Could not start @{name}'s task conversation: {e}"));
            self.stop_task_context(i);
            return false;
        }
        a.read_due = true;
        let seen = self.hub.seen(&name);
        if !a.queue.iter().any(|(id, text)| *id == 0 || *id > seen || wake::is_question_reply(*id, text)) {
            a.queue.push((0, String::new()));
        }
        if let Some(started) = a.joining {
            if let Some(tx) = self.tx.clone() {
                self.wait_for_member_join(i, started, self.hub.clone(), name, tx);
            } else {
                self.joined(i, started);
            }
        } else {
            self.flush_member(i);
        }
        true
    }

    pub(super) fn task_context_exited(&mut self, i: usize) -> bool {
        match self.delivery.task_context.starts.get_mut(&i).map(|s| &mut s.phase) {
            Some(phase @ Phase::Clearing) if self.paused || self.waiting || self.quit => {
                *phase = Phase::Ready;
                true
            }
            Some(Phase::Clearing) => self.launch_task_context(i),
            Some(Phase::Launched) => {
                self.stop_task_context(i);
                false
            }
            _ => false,
        }
    }

    pub(super) fn task_context_send_failed(&mut self, i: usize) {
        if self.delivery.task_context.starts.get(&i).is_some_and(|s| matches!(s.phase, Phase::Launched)) {
            self.stop_task_context(i);
        }
    }

    pub(super) fn task_context_delivered(&mut self, i: usize, session: &str, message: &str) {
        if let Some(start) = self.delivery.task_context.starts.get(&i)
            && start.record.session == session
            && start.record.message == message
            && let Some(start) = self.delivery.task_context.starts.remove(&i)
        {
            self.settle_task_context(i, &start.record, StartOutcome::New);
        }
    }

    pub(super) fn stop_task_context(&mut self, i: usize) {
        let Some(start) = self.delivery.task_context.starts.remove(&i) else { return };
        if let Phase::Checking(stop) = start.phase {
            stop.store(true, Ordering::Release);
        }
        let name = &self.agents[i].name;
        match self.hub.read(|s| s.pending_task_context(name)) {
            Ok(Some(record)) if record.message == start.record.message && record.writing => self.recover_task_context(i, record),
            Ok(_) => self.settle_task_context(i, &start.record, StartOutcome::Old),
            Err(e) => self.error(format!("Could not read @{name}'s task start: {e}")),
        }
    }

    /// Keeps the old conversation and tells it why: `why`, unless the board
    /// changed under the task.
    fn fall_back_to_task_context(&mut self, i: usize, why: Option<&str>) {
        let task = self.delivery.task_context.starts[&i].record.task;
        self.stop_task_context(i);
        if why.is_none() && !self.task_context_enabled(i) {
            return;
        }
        let name = &self.agents[i].name;
        let reason = self.hub.read(|s| -> stoolap::Result<_> {
            let Some((status, owner, ..)) = s.task(task)? else { return Ok(None) };
            if matches!(status.as_str(), "review" | "done" | "dropped") {
                return Ok(None);
            }
            if let Some(other) = s.other_claim_for_task_context(name, task)? {
                return Ok(Some(format!("you also hold task {other}. Read the board.")));
            }
            if status == "claimed" && owner.as_deref() != Some(name) {
                return Ok(Some("another member claimed it. Read the board.".into()));
            }
            if status == "open" {
                let why = if s.task_wait(task)?.is_some() { "the task now waits" } else { "the task is open again" };
                return Ok(Some(format!("{why}. Read the board.")));
            }
            Ok(why.map(|why| format!("{why}. Go on with task {task} in this conversation.")))
        });
        if let Ok(Some(reason)) = reason {
            self.tell(i, 0, format!("[collab] Task {task} did not start a new conversation: {reason}"));
        }
    }

    fn recover_task_context(&mut self, i: usize, record: TaskStart) {
        let a = &mut self.agents[i];
        let delivered = first_turn(&record).and_then(|first| a.task_conversation_delivery(&self.paths, &first));
        let outcome = if matches!(delivered, Ok(FirstDelivery::Present)) {
            if a.session.as_deref() != Some(&record.session)
                && !matches!(a.status, Status::Working | Status::Asking)
                && self.hub.write(|s| s.save_session(&a.name, &record.session, None)).is_ok()
            {
                a.session = Some(record.session.clone());
            }
            StartOutcome::New
        } else {
            StartOutcome::Uncertain
        };
        self.settle_task_context(i, &record, outcome);
    }

    fn settle_task_context(&mut self, i: usize, record: &TaskStart, outcome: StartOutcome) {
        let name = &self.agents[i].name;
        let task = record.task;
        match self.hub.write(|s| s.settle_task_context(name, &record.message, outcome)) {
            Ok(true) => match outcome {
                StartOutcome::New => self.member_notice(i, format!("@{name} started task {task} in a new conversation."), "member notice"),
                StartOutcome::Uncertain => {
                    self.member_notice(i, format!("Cannot confirm @{name}'s first message for task {task}. Collab did not send it again."), "member notice")
                }
                StartOutcome::Old => {}
            },
            Ok(false) => {}
            Err(e) => self.error(format!("Could not keep @{name}'s task start: {e}")),
        }
    }
}

fn first_turn(record: &TaskStart) -> io::Result<FirstTurn> {
    FirstTurn::new(record.session.clone(), record.message.clone())
}

fn single_task(text: &str) -> Option<i64> {
    let (head, body) = text.split_once(":\nOpen tasks you can claim:\n")?;
    if !head.ends_with(wake::OPEN_TASKS) || !body.contains("\nClaim a task you can take.") {
        return None;
    }
    let (list, _) = body.split_once("\n\n")?;
    if list.contains('\n') {
        return None;
    }
    list.strip_prefix("- #")?.split_once(' ')?.0.parse().ok()
}

#[cfg(test)]
mod tests;
