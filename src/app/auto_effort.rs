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

//! `/effort @name auto`: a member works at the effort of the task it holds.
//! The store says which task that is, so a restart finds the same effort.

use super::model_picker::MODEL_UNKNOWN;
use super::*;
use crate::harness::EffortChange;

#[cfg(test)]
mod tests;

/// What `auto` does, beside the choices that have it.
pub(crate) const AUTO_HINT: &str = "auto: its task's effort, else the model's default";

/// The choice member `a` is on.
pub(crate) fn effort_on(a: &Agent) -> &str {
    if a.auto_effort { "auto" } else { a.effort.as_deref().unwrap_or("default") }
}

/// Its effort in words: "high", or "auto · high · #12" with the task that
/// sets it; "auto" alone when no task does.
pub(crate) fn effort_said(a: &Agent) -> String {
    match (a.effort_task, a.effort.as_deref()) {
        (Some(task), Some(effort)) if a.auto_effort => format!("auto · {effort} · #{task}"),
        _ => effort_on(a).to_owned(),
    }
}

impl App {
    /// The effort choices of member `i`, least first, then its default, then
    /// `auto` where it can go on or is on.
    pub(crate) fn efforts_of(&self, i: usize) -> Vec<&'static str> {
        let auto = (self.agents[i].auto_effort || self.takes_auto_effort(i).is_ok()).then_some("auto");
        efforts_for(self.agents[i].harness).iter().copied().chain(auto).collect()
    }

    /// The steps of Tern's Members effort control: `auto` and the default
    /// first, then least to most.
    pub(super) fn effort_steps(&self, i: usize) -> Vec<&'static str> {
        let mut steps = self.efforts_of(i);
        let levels = efforts_for(self.agents[i].harness).len() - 1;
        steps[levels..].reverse();
        steps.rotate_left(levels);
        steps
    }

    /// What choice `e` of member `i` says beside its name in the /effort picker.
    pub(crate) fn effort_detail(&self, i: usize, e: &str) -> String {
        match e {
            "default" => members_effort_label(self.agents[i].harness, e, "Claude Code's own").to_owned(),
            "auto" => AUTO_HINT.trim_start_matches("auto: ").to_owned(),
            _ => String::new(),
        }
    }

    /// Member `i` goes on choice `e` of `efforts_of`.
    pub(super) fn pick_effort(&mut self, i: usize, e: &str) {
        if e == "auto" { self.set_auto_effort(i) } else { self.set_effort(i, e) }
    }

    /// What an effort change does on member `i`'s model; none: that model is
    /// not known yet.
    fn effort_change(&self, i: usize) -> Option<EffortChange> {
        let a = &self.agents[i];
        let Some(change) = a.harness.features().effort_change else { return Some(EffortChange::LosesCache) };
        Some(change(self.runs_on(a)?, self.uses_api(a)))
    }

    /// The line under the title of member `i`'s /effort picker: the prompt
    /// cache stays only where its model is known to keep it.
    pub(crate) fn effort_subtitle(&self, i: usize) -> &'static str {
        match self.effort_change(i) {
            Some(EffortChange::KeepsCache) => "How hard it thinks: more is slower and costs more; its prompt cache stays",
            _ => "How hard it thinks: more is slower and costs more",
        }
    }

    /// Whether member `i` can go on `auto`, or why not.
    pub(super) fn takes_auto_effort(&self, i: usize) -> Result<(), String> {
        match self.effort_change(i) {
            Some(EffortChange::KeepsCache | EffortChange::MayLoseCache) => Ok(()),
            None => Err(MODEL_UNKNOWN.into()),
            Some(EffortChange::LosesCache) => Err(format!(
                "An effort change makes {} read its whole context again without the prompt cache. Set one level, or switch to another model with /model first.",
                self.model_of(i)
            )),
        }
    }

    /// Member `i` works at its task's effort from now, until a level is
    /// picked for it.
    pub(super) fn set_auto_effort(&mut self, i: usize) {
        let name = self.agents[i].name.clone();
        if self.agents[i].auto_effort {
            return self.command_reply(format!("@{name}: effort auto is already on"));
        }
        if let Err(why) = self.takes_auto_effort(i) {
            return self.command_reply(format!("@{name}: effort auto does not go on. {why}"));
        }
        self.agents[i].auto_effort = true;
        self.sync_efforts();
        self.keep_picks();
        if let Err(e) = self.hub.auto_effort_on(&name) {
            crate::log!("collab: telling the advisors of @{name}'s effort: {e}");
        }
        let now = self.agents[i].effort.as_deref().unwrap_or("default");
        self.command_reply(format!(
            "@{name}: effort auto is on. It works at the effort of the task it holds, and at the model's default when that task has none. Now: {now}."
        ));
    }

    /// Sets the effort of each member on `auto` by the task it holds, and
    /// tells the hub who they are. One on a model without `auto` works at its
    /// default until the model changes back.
    pub(super) fn sync_efforts(&mut self) {
        let on = |a: &Agent| a.auto_effort && !a.removed;
        self.hub.set_auto_effort(self.agents.iter().filter(|a| on(a)).map(|a| a.name.clone()).collect());
        for i in 0..self.agents.len() {
            if !on(&self.agents[i]) {
                continue;
            }
            let (task, effort) = if self.effort_change(i) == Some(EffortChange::LosesCache) {
                (None, None)
            } else {
                match self.hub.read(|s| s.member_effort(&self.agents[i].name)) {
                    Ok(set) => set.unzip(),
                    Err(e) => {
                        crate::log!("collab: reading the effort of @{}'s task: {e}", self.agents[i].name);
                        continue;
                    }
                }
            };
            let a = &mut self.agents[i];
            a.effort_task = task;
            if a.effort.as_deref() != effort
                && let Err(e) = a.set_effort(effort.map(str::to_owned))
            {
                crate::log!("collab: could not switch @{}'s effort: {e}", a.name);
                // its program ended: the next one starts on it
                a.effort = effort.map(str::to_owned);
            }
        }
    }

    /// A member on `auto` claimed a task and waits for the reply: its turn
    /// goes on at the task's effort. The drop of `claimed` lets the reply go.
    /// One read after that turn or its program ended tells no one.
    pub(super) fn effort_claimed(&mut self, claimed: hub::Claimed) {
        self.sync_efforts();
        if !claimed.over()
            && let Some(i) = agents::find(&self.agents, &claimed.member).filter(|&i| self.agents[i].auto_effort)
            && let Err(e) = self.agents[i].work_at_effort(claimed.task)
        {
            crate::log!("collab: could not tell @{} the effort of task {}: {e}", claimed.member, claimed.task);
        }
        let _ = claimed.told.send(());
    }
}
