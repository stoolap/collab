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

//! The wakes collab sends to an idle group: the advisor's report and the
//! notice of open tasks, when each may go and how its turn ended.

use super::*;

impl App {
    pub(in crate::app) fn reports_enabled(&self) -> bool {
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
    pub(in crate::app) fn wake_waits(&self) -> bool {
        self.held_wake() || self.agents.iter().any(|a| !a.queue.is_empty() && idle::takes_wakes(a))
    }

    pub(in crate::app) fn idle_advisor_ended(&mut self, name: &str, unavailable: bool) {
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

    pub(in crate::app) fn send_idle_tasks(&mut self, ticket: u64) {
        if let Err(e) = self.hub.dispatch_idle_tasks(ticket, &self.agents, self.idle_tasks_enabled()) {
            self.error(format!("could not notify members of open tasks: {e}"));
        }
    }

    pub(in crate::app) fn send_report(&mut self, wake: hub::ReportWake) {
        match self.hub.dispatch_report(&wake, &self.agents, self.reports_enabled()) {
            Ok(Some(i)) => {
                self.tell_inner(i, 0, wake.text, true, &[]);
                if !matches!(self.agents[i].status, Status::Working | Status::Asking) {
                    self.report_turn_ended(&self.agents[i].name.clone(), false);
                }
            }
            Ok(None) => {}
            Err(e) => self.error(format!("could not start the advisor report: {e}")),
        }
    }

    pub(in crate::app) fn report_turn_ended(&mut self, name: &str, normal: bool) -> bool {
        match self.hub.report_turn_ended(name, normal) {
            Ok(was_report) => was_report,
            Err(e) => {
                self.error(format!("could not save the advisor report: {e}"));
                true
            }
        }
    }
}
