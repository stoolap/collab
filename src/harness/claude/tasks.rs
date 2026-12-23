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

//! Finds the Agent call of a background subagent whose end does not name it.

use serde_json::Value;

use crate::runtime::member::AgentEvent;

/// One run of a subagent. A resumed one keeps its task id and gets a new
/// run id. Older Claude Code versions send no run id.
struct Run {
    task: String,
    run: Option<String>,
    call: String,
    /// The next list of running tasks must name it, or it has ended.
    listed: bool,
}

/// The subagents one process started, oldest first. Ended ones stay: with
/// no run id, they show that a task id names more than one run.
#[derive(Default)]
pub(super) struct Tasks(Vec<Run>);

impl Tasks {
    /// Reads the system line `m`. Puts the call's id in an end without one.
    /// Gives the subagents that the list of running tasks left out: Claude
    /// Code can drop a task from it with no other word of its end.
    pub(super) fn read(&mut self, m: &mut Value) -> Vec<AgentEvent> {
        let (task, run) = (m["task_id"].as_str(), m["run_id"].as_str());
        match (m["subtype"].as_str(), task) {
            (Some("task_started"), Some(task)) if m["task_type"] == "local_agent" => {
                if let Some(call) = m["tool_use_id"].as_str() {
                    // the list names only a task's latest run
                    self.0.iter_mut().filter(|r| r.task == task).for_each(|r| r.listed = true);
                    self.0.push(Run { task: task.to_owned(), run: run.map(str::to_owned), call: call.to_owned(), listed: false });
                }
            }
            (Some("task_notification"), Some(task)) if !m["tool_use_id"].is_string() => {
                // with no run id to match, a task started twice can be either run
                let one = || self.0.iter().filter(|r| r.task == task).count() == 1;
                if let Some(ix) = self.exact(task, run).or_else(|| self.latest(task, run).filter(|_| one())) {
                    m["tool_use_id"] = self.0[ix].call.clone().into();
                }
            }
            // a paused one leaves the list and has not ended
            (Some("task_updated"), Some(task)) if m["patch"]["status"] == "paused" => {
                if let Some(ix) = self.exact(task, run).or_else(|| self.latest(task, run)) {
                    self.0[ix].listed = false;
                }
            }
            (Some("background_tasks_changed"), _) => {
                let mut now = vec![false; self.0.len()];
                for t in m["tasks"].as_array().into_iter().flatten() {
                    let (Some(task), run) = (t["task_id"].as_str(), t["run_id"].as_str()) else { continue };
                    if let Some(ix) = self.exact(task, run).or_else(|| self.latest(task, run)) {
                        now[ix] = true;
                    }
                }
                let changed = self.0.iter_mut().zip(now).filter_map(|(r, now)| (std::mem::replace(&mut r.listed, now) && !now).then(|| r.call.clone()));
                return changed.map(AgentEvent::SubAgentLost).collect();
            }
            _ => {}
        }
        Vec::new()
    }

    /// The run of `task` with the run id `run`.
    fn exact(&self, task: &str, run: Option<&str>) -> Option<usize> {
        run.and_then(|run| self.0.iter().rposition(|r| r.task == task && r.run.as_deref() == Some(run)))
    }

    /// The latest run of `task` that can be `run`: one side has no run id.
    fn latest(&self, task: &str, run: Option<&str>) -> Option<usize> {
        self.0.iter().rposition(|r| r.task == task && (run.is_none() || r.run.is_none()))
    }
}
