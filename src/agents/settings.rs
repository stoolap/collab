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

//! What a member runs with: its model, effort, speed and permission mode,
//! changed on its running process or kept for its next start.

use super::*;
use crate::platform::paths::Pick;

impl Agent {
    /// Its own model from now (none: collab's `default`, else Claude
    /// Code's): a running process switches at once, its next turn on it;
    /// a stopped one starts on it.
    pub fn set_model(&mut self, model: Option<String>, default: Option<&str>) -> io::Result<()> {
        // another company's model runs in another program: its conversation
        // cannot go with it, so the member starts a new one there
        // so too for one not running: the other program cannot go on with
        // the session it kept. Another endpoint is another server: the same.
        let to = Kind::of(model.as_deref().or(default));
        let moves = crate::harness::new_conversation(self.model.as_deref().or(default), model.as_deref().or(default));
        if moves && matches!(self.status, Status::Working | Status::Asking) {
            return Err(io::Error::other(format!("@{} is at work: move it to another company's model once its turn ends", self.name)));
        }
        // one that does not take it leaves the pick as it was: a refused
        // model is not the next start's
        if !moves && let Some(p) = &mut self.proc {
            let mut model = model.as_deref().or(default);
            if to.features().bare_model {
                model = model.and_then(|m| m.strip_prefix(to.features().prefix));
            }
            p.set_model(model)?;
        }
        let changed = self.model.as_deref().or(default) != model.as_deref().or(default);
        self.model = model;
        // a new model reads none of the old one's cache
        self.cache = None;
        // a codex thread goes on from the wrapper to OpenAI
        let thread = moves && self.thread_moves(to);
        if moves {
            if self.proc.is_some() {
                self.kill();
                // its next message starts the other program
                self.status = Status::Exited;
            }
            if !thread {
                self.session = None;
            }
            // its tokens were the session's
            (self.tokens, self.tokens_to) = ([0; 4], None);
            // nor does it go back to the conversation it joined from: a
            // move back would fork that one again, from before the group
            if !thread {
                self.origin = None;
            }
            self.rewind_at = None;
            self.harness = to;
            self.reported_usd = None;
            // the old conversation's points to rewind to went with it
            self.turns.clear();
            self.last_reply.clear();
        }
        // the model its last turn or process ran on is not its next one's
        if (changed || self.proc.is_none())
            && let Some(init) = &mut self.init
        {
            init.model.clear();
        }
        Ok(())
    }

    /// Whether its session, a codex thread, goes on when it moves to `to`:
    /// the wrapper's to OpenAI, which reads it once from its rollout.
    /// An OpenAI session begun here is no codex thread.
    pub fn thread_moves(&self, to: Kind) -> bool {
        self.harness.keeps_session_on(to, self.session.as_deref())
    }

    /// Its own effort from now (none: Claude Code's default): a running
    /// process switches at once, a stopped one starts on it. Its cache
    /// stays: the model is the same. Not taken, the pick stays too.
    pub fn set_effort(&mut self, effort: Option<String>) -> io::Result<()> {
        if let Some(p) = &mut self.proc {
            p.set_effort(effort.as_deref())?;
        }
        self.effort = effort;
        Ok(())
    }

    /// Its turn goes on at its effort now, set for `task`, which it claimed
    /// in it: a program that waits for a message gets one line. None when
    /// the turn runs at that effort.
    pub fn work_at_effort(&mut self, task: i64) -> io::Result<()> {
        if self.stopped || self.turn_effort == self.effort || !matches!(self.status, Status::Working | Status::Asking) {
            return Ok(());
        }
        let line = format!("[collab] Task {task} runs at {} effort. Go on.", self.effort.as_deref().unwrap_or("default"));
        if running(&mut self.proc)?.note(&line)? {
            self.turn_effort.clone_from(&self.effort);
        }
        Ok(())
    }

    /// Its speed mode from its next turn (none: the standard speed). A mode
    /// its process does not take leaves the pick as it was; off is off for
    /// its next start even then, as a mode costs more.
    pub fn set_speed(&mut self, speed: Option<harness::Speed>) -> io::Result<()> {
        let told = self.proc.as_mut().map_or(Ok(()), |p| p.set_speed(speed));
        if told.is_ok() || speed.is_none() {
            self.speed = speed;
            self.speed_due = matches!(self.status, Status::Working | Status::Asking);
        }
        told
    }

    /// What the person picked for it, as the next start finds it, kept
    /// under `name`.
    pub fn pick<'a>(&'a self, name: &'a str) -> Pick<'a> {
        Pick {
            name,
            model: self.model.as_deref(),
            effort: self.effort.as_deref().filter(|_| !self.auto_effort),
            speed: self.speed.map(harness::Speed::name),
            auto: self.auto_effort,
        }
    }

    /// Its permission mode: plan while its plan waits, else auto, where
    /// Claude Code's classifier allows what is safe and the user answers
    /// only the rest, or the one collab was started with.
    pub(crate) fn mode<'a>(&self, opts: &'a Options) -> &'a str {
        let mode = if self.planning { "plan" } else { base_mode(opts) };
        self.harness.features().mode.map_or(mode, |named| named(mode))
    }

    /// A successful Antigravity MCP call keeps its plan marker. ACP tool
    /// reports do not decide whether it entered plan mode.
    pub(crate) fn remember_antigravity_plan(&mut self, paths: &Paths) -> bool {
        if self.harness.features().plan_marker.is_some() && !self.planning && crate::platform::paths::planning_file(&paths.data, &self.name).is_file() {
            self.planning = true;
            return true;
        }
        false
    }

    /// Its plan approved: out of plan mode, a running process at once.
    pub fn leave_plan(&mut self, opts: &Options) -> io::Result<()> {
        self.planning = false;
        let mode = self.mode(opts);
        match &mut self.proc {
            Some(p) => p.set_mode(mode),
            None => Ok(()),
        }
    }
}
