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

//! The background jobs a restart stopped, kept until each owner's turn
//! read them: one JSON line a member, its name and its jobs' names. A
//! collab that dies before that turn's end tells them again.

use super::App;
use crate::runtime::hub::{RunningJob, job_name};

/// The file under `.collab/` that keeps them.
const FILE: &str = "stopped_jobs";

impl App {
    /// Tells the hub which jobs run: called as they change, or their
    /// owner's name does.
    pub(super) fn tell_jobs(&self) {
        let running = self.agents.iter().filter(|a| !a.removed).flat_map(|a| {
            a.jobs.iter().map(|j| RunningJob {
                owner: a.name.clone(),
                id: j.id.clone(),
                name: job_name(&j.what),
                since: j.since,
                lock: j.source.as_ref().and_then(|s| s.lock.clone()),
            })
        });
        self.hub.set_jobs(running.collect());
    }

    /// The restart stops the members' jobs now: keeps their names.
    pub(super) fn keep_stopped_jobs(&mut self) {
        for a in self.agents.iter().filter(|a| !a.removed && !a.jobs.is_empty()) {
            let names = a.jobs.iter().map(|j| job_name(&j.what));
            match self.stopped_jobs.iter_mut().find(|(n, _)| *n == a.name) {
                Some((_, kept)) => kept.extend(names),
                None => self.stopped_jobs.push((a.name.clone(), names.collect())),
            }
        }
        self.write_stopped_jobs();
    }

    /// Reads the jobs the last restart stopped. The file stays: `jobs_told`
    /// takes a member out of it.
    pub(super) fn load_stopped_jobs(&mut self) {
        let text = std::fs::read_to_string(self.paths.data.join(FILE)).unwrap_or_default();
        self.stopped_jobs = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        self.stopped_jobs.retain(|(n, _)| self.agents.iter().any(|a| !a.removed && a.name == *n));
    }

    /// What member `name` reads of its jobs the restart stopped.
    pub(super) fn stopped_jobs_text(&self, name: &str) -> Option<String> {
        let (_, jobs) = self.stopped_jobs.iter().find(|(n, _)| n == name)?;
        let list: String = jobs.iter().map(|j| format!("\n- {j}")).collect();
        Some(format!("The restart stopped your background jobs:{list}\nRun each one again if you still need it."))
    }

    /// Member `name` ended a turn: it read them.
    pub(super) fn jobs_told(&mut self, name: &str) {
        let before = self.stopped_jobs.len();
        self.stopped_jobs.retain(|(n, _)| n != name);
        if self.stopped_jobs.len() != before {
            self.write_stopped_jobs();
        }
    }

    pub(super) fn rename_stopped_jobs(&mut self, old: &str, new: &str) {
        if let Some((n, _)) = self.stopped_jobs.iter_mut().find(|(n, _)| n == old) {
            new.clone_into(n);
            self.write_stopped_jobs();
        }
    }

    fn write_stopped_jobs(&self) {
        let path = self.paths.data.join(FILE);
        let kept = if self.stopped_jobs.is_empty() {
            std::fs::remove_file(&path).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
        } else {
            let lines: Vec<String> = self.stopped_jobs.iter().filter_map(|row| serde_json::to_string(row).ok()).collect();
            crate::platform::paths::whole(&path, &lines.join("\n"))
        };
        if let Err(e) = kept {
            crate::log!("collab: keeping the stopped background jobs: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Status;
    use crate::platform::paths::Paths;
    use crate::runtime::member::{AgentEvent, TurnRetry};

    fn group(dir: &std::path::Path) -> App {
        let mut app = App::offline(&["ann", "bob", "cat"]);
        app.paths = Paths::new(dir.to_path_buf(), dir.join("unused.sock"));
        std::fs::create_dir_all(&app.paths.data).unwrap();
        app
    }

    fn turn_end(is_error: bool) -> AgentEvent {
        AgentEvent::TurnEnd { is_error, cost: None, window: 0, error: String::new(), retry: TurnRetry::Never }
    }

    /// The members told, with what.
    fn told(app: &mut App, asked: Option<&str>) -> Vec<(String, String)> {
        app.waiting = true;
        app.held.clear();
        app.load_stopped_jobs();
        app.resume_held(asked, &[]);
        app.waiting = false;
        app.held.drain(..).map(|(n, _, text)| (n, text)).collect()
    }

    #[test]
    fn each_owner_is_told_once_after_a_restart_also_with_no_task() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = group(dir.path());
        app.agent_event(0, AgentEvent::Jobs(vec![("s1".into(), "Mac build".into()), ("s2".into(), "Idle CPU".into())]));
        app.agent_event(1, AgentEvent::Jobs(vec![("s3".into(), "Long measurement".into())]));
        // the asker's own jobs are named to it too
        app.keep_stopped_jobs();

        let mut next = group(dir.path());
        let mut title = String::new();
        next.hub.add_task("parser", "ann", None, &[], i64::MAX, &mut title).unwrap();
        next.hub.write(|s| s.claim(1, "ann", &mut title)).unwrap();
        let first = told(&mut next, Some("ann"));
        let jobs = "The restart stopped your background jobs:\n- Mac build\n- Idle CPU\nRun each one again if you still need it.";
        assert_eq!(first.len(), 2, "{first:?}");
        assert!(first[0].0 == "ann" && first[0].1.contains("task 1 is yours") && first[0].1.ends_with(jobs), "{first:?}");
        let bob = "[collab] collab started again. The restart stopped your background jobs:\n- Long measurement\nRun each one again if you still need it.";
        assert_eq!(first[1], ("bob".into(), bob.into()));

        // a collab that dies before their turns end tells both again
        assert_eq!(told(&mut group(dir.path()), None).len(), 2);
        // a failed turn does not count as read; one that ended does
        next.agents[1].status = Status::Working;
        next.agent_event(1, turn_end(true));
        assert!(told(&mut group(dir.path()), None).iter().any(|(n, _)| n == "bob"));
        next.agents[1].status = Status::Working;
        next.agent_event(1, turn_end(false));
        assert!(!told(&mut group(dir.path()), None).iter().any(|(n, _)| n == "bob"));
        next.agents[0].status = Status::Working;
        next.agent_event(0, turn_end(false));
        assert!(!next.paths.data.join(FILE).exists());
    }

    #[test]
    fn a_restart_given_up_or_not_built_keeps_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = group(dir.path());
        app.agent_event(0, AgentEvent::Jobs(vec![("s1".into(), "Mac build".into())]));
        app.asked = Some("bob".into());
        app.handle(super::super::Ev::Built(Err("error".into())));
        app.waiting = true;
        app.asked = Some("bob".into());
        app.agents[2].status = Status::Working;
        app.commands.waited = Some(std::time::Instant::now() - super::super::RESTART_WAIT - std::time::Duration::from_secs(1));
        app.restart_if_idle();
        assert!(!app.waiting && !app.restart && !app.paths.data.join(FILE).exists());
    }

    #[test]
    fn only_a_restart_s_close_keeps_the_jobs_it_stops() {
        for restart in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut app = group(dir.path());
            let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
            app.hub = hub;
            app.agent_event(0, AgentEvent::Jobs(vec![("s1".into(), "Mac build".into())]));
            app.restart = restart;
            app.begin_close(server).unwrap().wait().unwrap();
            let kept = std::fs::read_to_string(app.paths.data.join(FILE)).unwrap_or_default();
            assert_eq!(kept, if restart { r#"["ann",["Mac build"]]"# } else { "" });
        }
    }

    #[test]
    fn the_hub_knows_the_jobs_that_run_and_a_new_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = group(dir.path());
        let refused = |app: &App, who: &str| app.hub.restart_stops(who, std::time::Instant::now());
        app.agent_event(0, AgentEvent::Jobs(vec![("s1".into(), "Mac build".into())]));
        assert!(refused(&app, "bob").is_some_and(|t| t.contains("- @ann, 0s: Mac build")));
        app.agents[0].name = "amy".into();
        app.sync_roster();
        assert!(refused(&app, "cat").is_some_and(|t| t.contains("- @amy, 0s: Mac build")));
        app.agent_event(0, AgentEvent::Jobs(Vec::new()));
        assert_eq!(refused(&app, "bob"), None);
        app.agent_event(0, AgentEvent::Jobs(vec![("s2".into(), "Next".into())]));
        app.agent_event(0, AgentEvent::Exited);
        assert_eq!(refused(&app, "bob"), None);
    }
}
