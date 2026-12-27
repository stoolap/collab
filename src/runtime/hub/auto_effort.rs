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

//! The members on `/effort @name auto`: what an advisor reads of them, and
//! the wait of a claim's reply for its task's effort.

use super::*;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::mpsc::{RecvTimeoutError, channel};

/// The kind of the message that says a member went on `auto`. An advisor
/// alone reads it, and the stream does not show it.
pub(crate) const AUTO_EFFORT: &str = "effort";

/// How long a claim's reply waits for the member's program to be told.
const CLAIM_WAIT: Duration = Duration::from_secs(2);

/// Task `task` was claimed in a turn of `member`: `told` gets a word, or is
/// dropped, once its program knows the effort.
pub(crate) struct Claimed {
    pub member: String,
    pub task: i64,
    pub told: Sender<()>,
    /// Set once the claim waits no more.
    over: Arc<AtomicBool>,
    program: Option<Arc<AtomicBool>>,
}

impl Claimed {
    /// Whether the turn that claimed it no longer waits: its member may run
    /// another turn, or another program, by now.
    pub(crate) fn over(&self) -> bool {
        self.over.load(Ordering::Acquire) || self.program.as_ref().is_some_and(|gone| gone.load(Ordering::Acquire))
    }
}

#[derive(Default)]
pub(crate) struct State {
    members: Mutex<Vec<String>>,
    claims: OnceLock<Sender<Claimed>>,
    /// The program each member runs outside collab's process: set once it
    /// is gone.
    programs: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl State {
    fn members(&self) -> MutexGuard<'_, Vec<String>> {
        self.members.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What an advisor reads once of the members that went on `auto`.
pub(crate) fn auto_news(names: &[&str]) -> String {
    let (last, others) = names.split_last().expect("a member went on auto");
    let (who, work) = match others {
        [] => (format!("@{last} is"), "it works"),
        _ => (format!("@{} and @{last} are", others.join(", @")), "each works"),
    };
    format!(
        "{who} now on `auto`: {work} at the effort of the task it holds. Add the accept line `effort: LEVEL` to a new task, \
         or send `task_accept` with only that line to set it on any open task. LEVEL is `low`, `medium`, `high` or `xhigh`; \
         `default` removes it. Use `low` for routine work and `high` or `xhigh` for hard work. Without the line the member \
         works at its default. If you are not sure, do not set it."
    )
}

impl Hub {
    /// Sets the members on `auto`.
    pub(crate) fn set_auto_effort(&self, names: Vec<String>) {
        *self.auto_effort.members() = names;
    }

    /// The app gets each claim of a member on `auto` on `tx`.
    pub(crate) fn set_effort_claims(&self, tx: Sender<Claimed>) {
        let _ = self.auto_effort.claims.set(tx);
    }

    /// Member `name` runs a new program; `gone` is set once it ended.
    pub(crate) fn set_program(&self, name: &str, gone: Arc<AtomicBool>) {
        self.auto_effort.programs.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_owned(), gone);
    }

    /// Whether member `name`'s program is gone, for its connection to keep.
    pub(crate) fn program(&self, name: &str) -> Option<Arc<AtomicBool>> {
        self.auto_effort.programs.lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned()
    }

    /// The members on `auto`, when `reader` is an advisor.
    pub(crate) fn autos_for(&self, reader: &str) -> Option<Vec<String>> {
        (self.role(reader) == Some(Role::Advisor)).then(|| self.auto_effort.members().clone())
    }

    /// Check the store for news before holding a write. A read with no
    /// news gives the last checked id, but does not move the read position.
    pub(crate) fn news_before_write(
        self: &Arc<Self>,
        slot: usize,
        stop: impl Fn() -> bool,
        read: impl FnOnce(&Session, Option<&[String]>, &[String]) -> stoolap::Result<Option<i64>>,
    ) -> stoolap::Result<Option<(i64, Option<ReadMark>)>> {
        let Some(autos) = self.lock_until(&self.auto_effort.members, &stop).map(|names| names.clone()) else { return Ok(None) };
        let Some(mut st) = self.marks_until(&stop) else { return Ok(None) };
        let member = &st.agents[slot].name;
        let advisor = (role_of(&st.roles, member) == Some(Role::Advisor)).then_some(autos.as_slice());
        let last = read(&st.session, advisor, &voters(&st))?;
        if stop() || self.is_stopping() {
            return Ok(None);
        }
        let mark = last.map(|id| self.mark_read_locked(&mut st, slot, 0, id, true));
        Ok(Some((st.next_msg - 1, mark)))
    }

    /// Tells the advisors, in their next read, that `name` went on `auto`.
    /// It wakes no one. With no advisor it writes nothing.
    pub(crate) fn auto_effort_on(&self, name: &str) -> stoolap::Result<()> {
        let mut st = self.lock();
        if !voters(&st).iter().any(|m| role_of(&st.roles, m) == Some(Role::Advisor)) {
            return Ok(());
        }
        let about = About { step: Some("effort.auto".into()), ..About::default() };
        st.session.post(st.next_msg, SYSTEM, AUTO_EFFORT, &format!("@{name} is now on `auto`."), &about)?;
        st.next_msg += 1;
        Ok(())
    }

    /// The members on `auto` and how to set a task's effort, for an advisor.
    pub(crate) fn write_auto_effort(&self, reader: &str, out: &mut String) {
        let names = self.auto_effort.members();
        if names.is_empty() || self.role(reader) != Some(Role::Advisor) {
            return;
        }
        let _ = writeln!(
            out,
            "\nMembers on `auto`: @{}. Set a task's effort with the accept line `effort: LEVEL` (`low`, `medium`, `high`, `xhigh`; `default` removes it).",
            names.join(", @")
        );
    }

    /// Ends the line of each task in `board` that has an effort with it, for
    /// an advisor of members on `auto`.
    pub(super) fn mark_efforts(&self, reader: Option<Role>, board: &mut String) -> stoolap::Result<()> {
        if reader != Some(Role::Advisor) || self.auto_effort.members().is_empty() {
            return Ok(());
        }
        let efforts = self.lock().session.board_efforts()?;
        if efforts.is_empty() {
            return Ok(());
        }
        let mut marked = String::with_capacity(board.len() + efforts.len() * 16);
        for line in board.lines() {
            marked.push_str(line);
            let task = line.strip_prefix("task ").and_then(|l| l.split(' ').next()).and_then(|id| id.parse().ok());
            if let Some(effort) = task.and_then(|id: i64| efforts.get(&id)) {
                let _ = write!(marked, " · effort {effort}");
            }
            marked.push('\n');
        }
        *board = marked;
        Ok(())
    }

    /// Waits until the program of `member`, on `auto`, knows the effort of
    /// `task`, which it claimed: the request after the reply runs at it. No
    /// lock is held. /stop, the end of `program`, which called, and collab's
    /// end stop it.
    pub(crate) fn await_effort(self: &Arc<Self>, member: &str, task: i64, program: Option<&Arc<AtomicBool>>, stop: Option<&AtomicBool>) {
        let Some(claims) = self.auto_effort.claims.get() else { return };
        if !self.auto_effort.members().iter().any(|m| m == member) {
            return;
        }
        let call = self.question_call(member);
        let set = |flag: &AtomicBool| flag.load(Ordering::Acquire);
        let stopped = || self.is_stopping() || set(&call.stop) || stop.is_some_and(set) || program.is_some_and(|gone| set(gone));
        let (told, wait) = channel();
        if stopped() || claims.send(Claimed { member: member.to_owned(), task, told, over: call.stop.clone(), program: program.cloned() }).is_err() {
            return;
        }
        let from = Instant::now();
        while !stopped() {
            match wait.recv_timeout(Duration::from_millis(10)) {
                Err(RecvTimeoutError::Timeout) if from.elapsed() < CLAIM_WAIT => {}
                Err(RecvTimeoutError::Timeout) => {
                    crate::log!("collab: @{member} was not told the effort of task {task} in time: its next turn runs at it");
                    break;
                }
                _ => return,
            }
        }
        // the app may still have the claim to read
        call.stop.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests;
