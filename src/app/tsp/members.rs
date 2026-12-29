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

//! The members in tern: the tray, a member's card and closer look, and
//! the model, effort, members and rewind pickers.

use super::web_screen::{StartNotice, StartScreen};
use super::*;
use crate::app::job_output::{Completed, Place, Readout};
use crate::runtime::{member::JobOutcome, wake::COMPACTING, worktree};

#[derive(Default)]
pub(super) struct Background {
    pub(super) peek: Option<String>,
    pub(super) open: bool,
    /// Failures this browser has seen. Keep the rows until it closes the card.
    seen: std::collections::HashMap<String, Completed>,
}

impl Background {
    pub(super) fn close(&mut self) {
        self.open = false;
        self.peek = None;
        self.seen.clear();
    }
}

const BACKGROUND_ROWS: usize = 10;

fn place_spans(place: Place) -> Vec<ui::Span> {
    let failures = place.failures.map(|text| ui::span(text).style(ui::Token::Error));
    std::iter::once(ui::span(place.text).style(ui::Token::Dim)).chain(failures).collect()
}

struct BackgroundRow<'a> {
    key: String,
    owner: &'a Agent,
    name: &'a str,
    since: Instant,
    completed: Option<&'a Completed>,
    shell: bool,
}

impl BackgroundRow<'_> {
    fn state(&self) -> &'static str {
        match self.completed.map(|job| job.0) {
            Some(JobOutcome::Failed) => "failed",
            Some(JobOutcome::Passed) => "passed",
            None => "running",
        }
    }

    fn priority(&self) -> u8 {
        match self.completed.map(|job| job.0) {
            None => 0,
            Some(JobOutcome::Failed) => 1,
            Some(JobOutcome::Passed) => 2,
        }
    }
}

/// A model row's mark in the /model and Members pickers: the provider's
/// logo, or for a model on one of the user's endpoints the endpoint
/// name's initials, its hue from that name.
pub(super) fn model_mark(m: &str) -> serde_json::Value {
    // the rows' ids were checked when the endpoint was saved
    match m.strip_prefix(crate::harness::others::endpoint::PREFIX).and_then(|rest| rest.split_once('/')) {
        Some((name, _)) => serde_json::json!({ "text": name, "seed": name }),
        None => serde_json::json!({ "text": m, "icon": crate::harness::Kind::of(Some(m)).features().icon }),
    }
}

impl App {
    pub(super) fn set_background_open(&mut self, open: bool) {
        let background = &mut self.surface.background;
        if open {
            background.open = true;
        } else {
            background.close();
        }
    }

    pub(super) fn note_background_rows(&mut self, view: &View<Msg>) {
        if !self.surface.background.open {
            return;
        }
        let footer = view.regions()[0]
            .and_then(|main| main.child_nodes().last())
            .filter(|row| row.props().get("role").is_some_and(|role| role == screen_role!(true, "stream.activity")));
        let Some(card) = footer.and_then(|row| row.child_nodes().iter().find(|node| node.kind() == "background-jobs")) else {
            // A vanished mark cannot send the close action.
            self.set_background_open(false);
            return;
        };
        for row in card.child_nodes() {
            if row.props().get("status").is_some_and(|state| state == "failed")
                && let Some(key) = row.props().get("key").and_then(serde_json::Value::as_str)
                && let Some((key, job)) = self.completed_jobs.remove_entry(key)
            {
                self.surface.background.seen.insert(key, job);
            }
        }
    }

    pub(super) fn web_background_jobs(&self) -> Option<Node<Msg>> {
        let background = &self.surface.background;
        let shells = self.agents.iter().filter(|a| !a.removed).flat_map(|a| a.job_rows().map(move |job| (a, job)));
        let subs = self.subs();
        // a run of a member's own call is no background work
        let mut runs = 0;
        let mut running = 0;
        let mut passed = 0;
        let mut failed = 0;
        let mut rows = Vec::new();
        for (a, job) in shells {
            *if job.run { &mut runs } else { &mut running } += 1;
            if background.open {
                rows.push(BackgroundRow { key: job_ref(a, job), owner: a, name: &job.what, since: job.since, completed: None, shell: true });
            }
        }
        for (id, entry) in subs {
            running += 1;
            if background.open {
                let owner = &self.agents[entry.agent.unwrap_or_default()];
                let key = format!("{}/{id}", owner.name);
                rows.push(BackgroundRow { key, owner, name: tool_line(&entry.text).target, since: entry.since, completed: None, shell: false });
            }
        }
        for (key, completed) in self.completed_jobs.iter().chain(&background.seen) {
            match completed.0 {
                JobOutcome::Failed => failed += 1,
                JobOutcome::Passed if running > 0 || background.open => passed += 1,
                JobOutcome::Passed => continue,
            }
            if background.open {
                let (_, job, _, _, _, owner) = completed;
                let owner = &self.agents[*owner];
                rows.push(BackgroundRow { key: key.clone(), owner, name: &job.what, since: job.since, completed: Some(completed), shell: true });
            }
        }
        if runs + running + passed + failed == 0 {
            return None;
        }
        let states = "p".repeat(passed) + &"r".repeat(running) + &"f".repeat(failed);
        let mut node = ui::node("background-jobs")
            .key("background")
            .prop("states", states)
            .prop("open", background.open)
            .on_action_with("background.open", |a| Msg::BackgroundOpen(a.value.as_ref().and_then(serde_json::Value::as_bool).unwrap_or(false)));
        if runs > 0 {
            node = node.prop("runs", runs);
        }
        if background.open {
            if let Some(row) = background.peek.as_ref().and_then(|key| rows.iter().find(|row| row.shell && row.key == *key)) {
                let detail = row.completed.map(|c| &c.1).or_else(|| row.owner.job_rows().find(|j| job_ref(row.owner, j) == row.key));
                if let Some(job) = detail {
                    let run = match row.completed.and_then(|c| c.3.as_ref()) {
                        Some(Readout::Ci(run)) => Some(run.as_slice()),
                        None if row.completed.is_none() => self.job_ci(&row.key),
                        _ => None,
                    };
                    return Some(node.child(web_job_detail(row.owner, job, run, self.run_place(&row.key), row.completed)));
                }
            }
            rows.sort_unstable_by(|a, b| (a.priority(), &a.key).cmp(&(b.priority(), &b.key)));
            let extra = rows.len().saturating_sub(BACKGROUND_ROWS);
            node = node.children(rows.into_iter().take(BACKGROUND_ROWS).map(|row| self.background_row(row)));
            if extra > 0 {
                node = node.child(ui::text(format!("+{extra} more")).key("more").role(screen_role!(true, "background.more")));
            }
        }
        Some(node)
    }

    fn background_row(&self, row: BackgroundRow<'_>) -> Node<Msg> {
        let elapsed = ui::node("elapsed").key("time").prop("format", "short");
        let elapsed = match row.completed {
            Some(completed) => elapsed.prop("stopped", completed.2.as_millis() as u64),
            None => elapsed.prop("age", row.since.elapsed().as_millis() as u64),
        };
        let progress = match row.completed {
            Some(completed) => completed.3.as_ref().and_then(Readout::progress).map(Place::from),
            None if row.shell => self.job_progress(&row.key),
            None => None,
        };
        let counts = progress.map(|place| ui::text(place_spans(place)).key("progress").prop("wrap", "none"));
        let state = row.state();
        let label = format!("{} · @{} · {state}", row.name, row.owner.name);
        ui::row()
            .key(row.key.clone())
            .role(screen_role!(true, "background.row"))
            .prop("status", state)
            .prop("title", label)
            .child(self.member_avatar(&row.owner.name).key("face"))
            .child(ui::text(row.owner.name.as_str()).key("owner").role(screen_role!(true, "background.owner")))
            .child(ui::text(row.name).key("name").prop("wrap", "none").prop("truncate", "end"))
            .children(counts)
            .child(elapsed)
            .on_click(if row.shell { Msg::BackgroundPeek(row.key) } else { Msg::Watch(row.key) })
            .into()
    }

    pub(super) fn job_hud(&self, hangs: bool) -> Option<Node<Msg>> {
        let jobs = self.progress_jobs();
        if jobs.is_empty() {
            return None;
        }
        let more = jobs.len().saturating_sub(super::super::job_output::SHOWN_JOBS);
        let mut list = ui::col().key("jobs").role("omp.hud.jobs");
        let hook = || ui::text("").key("hook").role("omp.hud.job.hook");
        let hidden = (more > 0).then(|| jobs[0].key.clone());
        for entry in jobs.into_iter().skip(more) {
            let label = entry.label();
            let tail = entry.progress.map(place_spans).unwrap_or_default();
            let mut row = ui::row()
                .key(entry.key.clone())
                .role("omp.hud.job")
                .prop("gap", "xs")
                .prop("align", "center")
                .prop("min", serde_json::json!({"w": 1}))
                .prop("status", "running");
            if hangs {
                row = row.child(hook());
            }
            list = list.child(
                row.child(ui::text("").key("dot").role("omp.hud.job.dot"))
                    .child(ui::text(label).key("name").role("omp.hud.job.name").prop("wrap", "none").prop("truncate", "end").prop("shrink", 1))
                    .child(ui::text(tail).key("tail").role("omp.hud.job.tail").prop("wrap", "none").prop("grow", 1).prop("shrink", 0))
                    .child(
                        ui::node("elapsed")
                            .key("time")
                            .role("omp.hud.job.time")
                            .prop("age", entry.job.since.elapsed().as_millis() as u64)
                            .prop("format", "short"),
                    )
                    .on_click(Msg::Peek(entry.key)),
            );
        }
        if let Some(key) = hidden {
            let mut row = ui::row().key("more").role("omp.hud.job.more").prop("gap", "xs").prop("align", "center");
            if hangs {
                row = row.child(hook());
            }
            list = list.child(row.child(ui::text(vec![ui::span(format!("+{more} more")).style(ui::Token::Dim)])).on_click(Msg::Peek(key)));
        }
        Some(list.into())
    }

    fn member_failure(&self, i: usize, a: &Agent) -> Option<&'static str> {
        if a.status != Status::Asking && self.waits_for_sign_in(&a.name) {
            return Some("Sign-in required");
        }
        match (a.status, self.surface.member_failures.get(&i)) {
            (Status::Idle, _) if a.limited => Some("Usage limit reached"),
            (Status::Idle, Some(MemberFailure::Turn)) => Some("Turn failed"),
            (Status::Exited, Some(MemberFailure::Launch)) => Some("Could not start"),
            (Status::Exited, Some(MemberFailure::Stopped)) => None,
            (Status::Exited, _) if a.crashed => Some("Process exited"),
            _ => None,
        }
    }

    /// Keep the group order among members with equal urgency. Do not use
    /// the time of a member's last activity as a tie breaker.
    pub(super) fn urgent_members(&self) -> Vec<(usize, &Agent, Option<&'static str>)> {
        let mut members: Vec<_> = self.agents.iter().enumerate().filter(|(_, a)| !a.removed).map(|(i, a)| (i, a, self.member_failure(i, a))).collect();
        members.sort_by_key(|(_, a, failure)| match a.status {
            Status::Asking => 0,
            _ if failure.is_some() => 1,
            Status::Working => 2,
            Status::Idle | Status::NotStarted | Status::Exited => 3,
        });
        members
    }

    /// The members in urgency order, then their background shells and
    /// subagents. Keep a failed member visible while it needs attention.
    #[cfg(test)]
    pub(super) fn tray(&self, board: &str) -> Node<Msg> {
        self.dock_tray(board)
    }

    pub(super) fn dock_tray(&self, board: &str) -> Node<Msg> {
        let jobs: Vec<(&Agent, &Job)> = self.agents.iter().filter(|a| !a.removed).flat_map(|a| a.job_rows().map(move |j| (a, j))).collect();
        let subs = self.subs();
        let members = self.urgent_members();
        let quiet = self.quiet();
        let value = |a: &tern_sdk::wire::Action| a.value.as_ref().and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let peek = self.peek.as_deref().and_then(|n| match members.iter().find(|(_, a, _)| a.name == n) {
            Some((_, a, failure)) => Some(self.peek_at(a, board, *failure)),
            None => jobs.iter().find(|(a, j)| job_ref(a, j) == n).map(|&(a, j)| job_peek(a, j, self.job_ci(n), self.run_place(n), self.job_tail(n))),
        });
        let mut tray = ui::col()
            .key("tray")
            .role("omp.tray")
            .hidden(members.is_empty())
            .prop("quiet", quiet)
            .children(members.into_iter().map(|(_, a, failure)| tray_card(a, self.hub.role(&a.name), board, failure, false)))
            .children(jobs.into_iter().map(|(a, j)| {
                let key = job_ref(a, j);
                let run = self.job_ci(&key);
                let tests = self.job_tests(&key);
                let tail = self.job_tail(&key);
                job_card(a, j, key, run, tests, tail)
            }))
            .children(subs.map(|(id, e)| sub_card(&self.agents[e.agent.unwrap_or_default()], id, e)));
        if let Some(peek) = peek {
            tray = tray.prop("peek", self.peek.clone()).child(peek);
        }
        tray.on_action_with("tray.peek", move |a| Msg::Peek(value(a)))
            .on_action_with("tray.open", move |a| Msg::Watch(value(a)))
            .on_action_with("tray.stop", move |a| Msg::Stop(value(a)))
            .on_action_with("tray.kill", move |a| Msg::TrayAction(TrayAction::Kill, value(a)))
            .on_action_with("tray.dismiss", move |a| Msg::TrayAction(TrayAction::Dismiss, value(a)))
            .on_action_with("agent.steer", move |a| Msg::Steer(value(a)))
            .on_action_with("fleet.tape", move |a| Msg::Tape(value(a) == "on"))
            .into()
    }

    /// The members that wait for the person's decision, as My messages
    /// lists them: the author of a plan that waits for approval, the owner
    /// of a task only the person reviews, and the author of a question a
    /// task waits on. A permission request is the member's own status.
    fn waits_for_person<'a>(&'a self, board: &'a str) -> Vec<&'a str> {
        let author = |post: i64, plan: bool| self.entries.iter().rfind(|e| e.post == post && (!plan || super::super::is_plan(e))).map(|e| e.who.as_str());
        let mut names: Vec<&str> = self.review.formal_plans.iter().filter(|&(_, &waits)| waits).filter_map(|(&post, _)| author(post, true)).collect();
        for (id, state, title) in board.lines().filter_map(board_item) {
            let mine = state.strip_suffix(self.opts.human.as_str()).is_some_and(|s| s.ends_with("in review by @"));
            if mine && id.parse::<i64>().is_ok_and(|id| self.task_review(id).is_some()) {
                names.extend(state.split([' ', ',']).next().and_then(|owner| owner.strip_prefix('@')));
            }
            names.extend(super::super::task_wait_question(title).and_then(|post| author(post, false)));
        }
        names
    }

    pub(super) fn member_bar(&self, board: &str, sheet: Option<(usize, &serde_json::Value)>) -> Node<Msg> {
        let members = self.agents.iter().enumerate().filter(|(_, a)| !a.removed);
        let chosen = self.surface.member_bar_peek.as_ref().and_then(|(name, show)| members.clone().find(|(_, a)| &a.name == name).map(|(i, a)| (i, a, *show)));
        let peek: Option<Node<Msg>> = chosen.map(|(i, a, _)| {
            let mut detail = sheet.filter(|(member, _)| *member == i).map_or_else(|| self.member_detail(a, board), |(_, detail)| detail.clone());
            let (calls, tail) = self.member_tool_tail(a);
            detail["calls"] = serde_json::json!(calls);
            ui::col().key("peek").role(screen_role!(true, "tray.peek")).prop("ref", &a.name).prop("detail", detail).children(tail).into()
        });
        let value = |a: &tern_sdk::wire::Action| a.value.as_ref().and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let waits = self.waits_for_person(board);
        let mut bar = ui::col()
            .key("member-bar")
            .role("collab.member-bar")
            .prop("peek", chosen.and_then(|(_, a, show)| show.then_some(&a.name)))
            .children(members.map(|(i, a)| {
                let card = tray_card(a, self.hub.role(&a.name), board, self.member_failure(i, a), true);
                let card = if a.doing.as_deref() == Some(COMPACTING) && a.doing_since.is_some() { card.prop("compacting", true) } else { card };
                let card = if waits.contains(&a.name.as_str()) { card.prop("waiting", true) } else { card };
                let card = if self.filter == Filter::Agent(i) { card.prop("watched", true) } else { card };
                card.child(self.member_avatar(&a.name).key("avatar"))
            }))
            .child(self.web_task_strip(board))
            .children(peek)
            .on_action_with("tray.peek", move |a| Msg::MemberBarPeek { name: value(a), show: false })
            .on_action_with("tray.open", move |a| Msg::ToggleWatch(value(a)))
            .on_action_with("tray.sheet", |a| match a.value.as_ref().and_then(|v| v.as_str()) {
                Some(name) if !name.is_empty() && !name.contains('/') => Msg::Open(name.to_owned()),
                _ => Msg::Ignore,
            })
            .on_action_with("tray.stop", move |a| Msg::Stop(value(a)))
            .on_action_with("agent.steer", move |a| Msg::Steer(value(a)))
            .on_action_with("performance-day", |a| Msg::PerformanceDay(a.value.clone().and_then(|v| serde_json::from_value(v).ok())))
            .on_action("open-performance", Msg::OpenPerformance);
        if self.surface.day_history.ready {
            let mut day = self.surface.member_day.borrow_mut();
            let winners = day.value(&self.surface.day_history, |name| {
                self.agents.iter().any(|a| !a.removed && a.name == name)
                    && !matches!(self.hub.role(name), Some(crate::runtime::hub::Role::Advisor | crate::runtime::hub::Role::Reviewer))
            });
            bar = bar.prop("memberOfDay", winners);
        }
        bar.into()
    }

    pub(super) fn tray_action(&mut self, action: TrayAction, reference: &str) {
        if reference.is_empty() {
            return;
        }
        let text = match action {
            TrayAction::Retry => {
                if !self.tape || !self.tape_lanes().2.iter().any(|lane| lane.key == reference) {
                    return;
                }
                "This Tape lane does not identify a failed turn. Use Retry on the failed turn in the conversation.".into()
            }
            TrayAction::Kill | TrayAction::Dismiss => {
                let Some(agent) = self.agents.iter().find(|a| !a.removed && a.name == reference) else { return };
                if self.surface.no_tray {
                    return;
                }
                match action {
                    TrayAction::Kill => format!("Collab does not kill members from the tray. Use /stop @{} to stop a turn.", agent.name),
                    _ => "Collab keeps member cards in the tray. There is no finished job card to dismiss.".into(),
                }
            }
        };
        self.surface.show_notice("Tray action unavailable", text);
    }

    /// A tray card's Stop: a member's ends its turn; a background shell's
    /// or subagent's (name/id) asks its member's Claude Code to stop it by
    /// its task id, a shell's card going with the list that then comes, a
    /// subagent's with its report.
    pub(super) fn stop(&mut self, r: String) {
        let Some((name, id)) = r.split_once('/') else { return self.interrupt(&[r]) };
        let Some(i) = crate::agents::find(&self.agents, name) else { return };
        let job = self.agents[i].jobs.iter().find(|j| j.id == id).map(|j| (j.id.clone(), j.what.clone()));
        let sub = || {
            let e = &self.entries[*self.tools.get(id)?];
            Some((e.bg.clone().filter(|t| !t.is_empty())?, tool_line(&e.text).target.to_owned()))
        };
        let Some((task, what)) = job.or_else(sub) else { return };
        match self.agents[i].stop_job(&task) {
            Ok(()) => self.info(format!("stopping @{name}'s {what}")),
            Err(err) => self.error(format!("could not stop @{name}'s {what}: {err}")),
        }
    }

    /// Fold to dots while no member works, asks, fails or runs a background job.
    pub(super) fn quiet(&self) -> bool {
        !self
            .agents
            .iter()
            .enumerate()
            .any(|(i, a)| !a.removed && (matches!(a.status, Status::Working | Status::Asking) || !a.jobs.is_empty() || self.member_failure(i, a).is_some()))
            && self.subs().next().is_none()
    }

    /// The subagents members sent to the background that still run, each
    /// with its Agent call's id, oldest first; none of a removed member.
    pub(crate) fn subs(&self) -> impl ExactSizeIterator<Item = (&String, &super::super::Entry)> {
        let mut subs: Vec<_> = self.running_subs().collect();
        subs.sort_by_key(|(_, e)| e.since);
        subs.into_iter()
    }

    pub(in crate::app) fn running_subs(&self) -> impl Iterator<Item = (&String, &super::super::Entry)> {
        self.tools.iter().map(|(id, &ix)| (id, &self.entries[ix])).filter(|(_, e)| e.bg.is_some() && e.agent.is_some_and(|i| !self.agents[i].removed))
    }

    /// The closer look at a member's card, inside the tray: its name, what
    /// it holds, its turn's time and its buttons, then the task it holds
    /// and its last tool calls, the running one timed live.
    fn peek_at(&self, a: &Agent, board: &str, failure: Option<&str>) -> Node<Msg> {
        let (status, _) = tray_status(a, failure.is_some());
        let working = matches!(a.status, Status::Working | Status::Asking);
        let me = format!("@{}", a.name);
        let mut meta = vec![failure.map_or_else(|| screen_activity(a), str::to_owned)];
        meta.extend(super::super::context_share(a.context, a.window).map(|(share, _)| format!("context {share}")));
        let mut meta = meta.join(" · ");
        with_cache_state(a, |cache| {
            if let Some((text, _)) = cache {
                meta.push_str(text);
            }
        });
        let mut head = ui::row()
            .key("head")
            .role("omp.tray.peek.head")
            .child(ui::text("").key("dot").role("omp.tray.dot").prop("status", status))
            .child(ui::text(me.clone()).key("name").role("omp.tray.name").prop("wrap", "none"))
            .child(
                ui::text(meta.replace('\n', " "))
                    .key("meta")
                    .role("omp.tray.peek.meta")
                    .prop("wrap", "none")
                    .prop("truncate", "end")
                    .prop("grow", 1)
                    .prop("shrink", 1),
            );
        if let Some(t) = a.doing_for().filter(|_| working || a.doing_since.is_some()) {
            head = head.child(ui::node("elapsed").key("time").role("omp.tray.time").prop("age", t.elapsed().as_millis() as u64));
        }
        head = head.child(ui::button("Open").key("open").keys(["enter"]).on_click(Msg::Open(a.name.clone())));
        if working {
            // a word into its turn: "!@name " in the composer cuts in
            head = head.child(ui::button("Steer").key("steer").on_click(Msg::Steer(a.name.clone())));
            head = head.child(ui::button("Stop turn").key("stop").on_click(Msg::Stop(a.name.clone())));
        }
        head = head.child(ui::button("×").key("close").on_click(Msg::Peek(String::new())));
        let mut peek = ui::col().key("peek").role("omp.tray.peek").prop("ref", a.name.clone()).child(head);
        let owned = board.lines().filter_map(board_item).find(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str()));
        if let Some((id, _, title)) = owned {
            peek = peek.child(
                ui::text(format!("task {id} · {}", part_of(title).1)).key("task").role("omp.tray.peek.task").prop("wrap", "none").prop("truncate", "end"),
            );
        }
        // its last calls, newest first: the one at work shows unscrolled
        let (count, tail) = self.member_tool_tail(a);
        // what it has cost so far, as an inspector would say it (poll 11):
        // its tokens of its window, its spend, its calls in the stream, its
        // branch against the main checkout
        let mut facts = Vec::new();
        if a.window > 0 {
            facts.push(super::super::context_words(a));
        }
        facts.extend(self.usage_words(a, super::super::MemberUsage::detail));
        facts.extend(super::super::requests(a));
        facts.extend(self.openai_limits(a).map(|text| self.surface.web_clock_suffix(text)));
        if count > 0 {
            facts.push(format!("{count} tool call{}", if count == 1 { "" } else { "s" }));
        }
        if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
            facts.push(format!("{} {}", worktree::branch(&a.name), super::super::ahead_behind(ahead, behind)));
        }
        if !facts.is_empty() {
            // dim as a span: tern draws no text's tone here
            let facts = ui::span(facts.join(" · ")).style(ui::Token::Dim);
            peek = peek.child(ui::text(facts).key("facts").prop("wrap", "none").prop("truncate", "end"));
        }
        peek.children(tail).into()
    }

    pub(super) fn member_detail(&self, a: &Agent, board: &str) -> serde_json::Value {
        let owner = format!("@{}", a.name);
        let task = board.lines().filter_map(board_item).find(|(_, state, _)| state.split([' ', ',']).next() == Some(owner.as_str())).map(|(id, _, title)| {
            let over = id.parse::<i64>().ok().and_then(|id| a.over.iter().find_map(|(task, cost)| (*task == id).then_some(cost)));
            serde_json::json!({"id": id, "title": part_of(title).1, "overBudget": over})
        });
        let cache = if a.harness.features().records_requests {
            let [input, cached, ..] = a.last;
            (a.last_at.is_some() && input > 0).then(|| serde_json::json!({"state": "cached", "share": cached.min(input) as f64 / input as f64}))
        } else {
            // The context is what the next wake re-sends once the cache is cold.
            match a.cache {
                Some((since, ttl)) => {
                    let elapsed = since.elapsed();
                    let expires_at = crate::harness::now_ms().saturating_sub(elapsed.as_millis() as i64).saturating_add(ttl.as_millis() as i64);
                    Some(serde_json::json!({"state": "warm", "expiresAt": expires_at / 1000, "ttlSeconds": ttl.as_secs(), "resend": a.context}))
                }
                None => (a.context > 0).then(|| serde_json::json!({"state": "cold", "resend": a.context})),
            }
        };
        let cost = self.member_usage(a).and_then(|usage| match usage {
            super::super::MemberUsage::Usd(usd) => Some(usd),
            super::super::MemberUsage::Tokens(_) => None,
        });
        let branch = self
            .branches
            .get(&a.name)
            .map(|&(ahead, behind)| serde_json::json!({"name": worktree::branch(&a.name).to_string(), "ahead": ahead, "behind": behind}));
        let mut detail = serde_json::json!({
            "task": task, "context": (a.context > 0).then(|| serde_json::json!({"used": a.context, "limit": a.window})),
            "cache": cache, "cost": cost, "branch": branch,
        });
        if a.price_unknown() {
            detail["usage"] = self.usage_words(a, super::super::MemberUsage::compact).into();
        }
        detail
    }

    fn member_tool_tail(&self, a: &Agent) -> (usize, Option<Node<Msg>>) {
        let i = crate::agents::find(&self.agents, &a.name);
        let calls = (0..self.entries.len()).rev().filter(|&n| self.entries[n].agent == i && matches!(self.entries[n].kind, Kind::Tool(_)));
        let mut count = 0;
        let rows = calls
            .filter(|_| {
                count += 1;
                count <= PEEK_CALLS
            })
            .collect::<Vec<_>>();
        let tail = (!rows.is_empty()).then(|| {
            let rows = rows.into_iter().map(|n| {
                let e = &self.entries[n];
                let Kind::Tool(state) = e.kind else { unreachable!() };
                let line = tool_line(&e.text);
                let time = ui::node("elapsed").key("time").role(screen_role!(self.surface.browser, "tray.time"));
                let (state, time) = match (state, e.took) {
                    (ToolState::Running, _) => ("run", time.prop("age", e.since.elapsed().as_millis() as u64)),
                    (ToolState::Failed, took) => ("err", time.prop("stopped", took.unwrap_or_default().as_millis() as u64)),
                    (ToolState::Interrupted, took) => ("cancelled", time.prop("stopped", took.unwrap_or_default().as_millis() as u64)),
                    (_, took) => ("ok", time.prop("stopped", took.unwrap_or_default().as_millis() as u64)),
                };
                ui::row()
                    .key(n)
                    .role(screen_role!(self.surface.browser, "tray.ev"))
                    .prop("state", state)
                    .child(ui::text(line.name.to_owned()).key("tool").role(screen_role!(self.surface.browser, "tray.ev.tool")).prop("wrap", "none"))
                    .child(
                        ui::text(line.target.replace('\n', " "))
                            .key("text")
                            .role(screen_role!(self.surface.browser, "tray.ev.text"))
                            .prop("wrap", "none")
                            .prop("truncate", "end")
                            .prop("grow", 1),
                    )
                    .child(time)
            });
            ui::col().key("tail").role(screen_role!(self.surface.browser, "tray.tail")).children(rows).into()
        });
        (count, tail)
    }

    /// A tray card's click: that member's sheet, or none when it already
    /// shows.
    pub(super) fn open(&mut self, name: &str) {
        // a background card's ref is its member's name, '/', its id: a
        // subagent's that took steps opens its steps
        let (name, id) = name.split_once('/').unwrap_or((name, ""));
        if !id.is_empty() && self.entries.iter().any(|e| e.under == id) {
            let open = self.panel.map(|(p, _)| p) == Some(Panel::Steps) && self.steps == id;
            self.steps = id.to_owned();
            self.panel = (!open).then_some((Panel::Steps, 0));
            return;
        }
        if let Some(i) = crate::agents::find(&self.agents, name) {
            self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Member(i))).then_some((Panel::Member(i), 0));
        }
    }

    /// A member as tern's `agent` row: its state, the task it holds, the
    /// tool it runs, its context, spend and turn time; its other tasks
    /// under it.
    pub(super) fn agent_row(&self, a: &Agent, board: &str) -> Node<Msg> {
        let status = match a.status {
            Status::Working => "running",
            Status::Asking | Status::NotStarted => "pending",
            Status::Idle => "idle",
            Status::Exited => "aborted",
        };
        let me = format!("@{}", a.name);
        let tasks = held(board, &me);
        // the task it holds; else its state, when no badge or tool line says it
        let task = match (tasks.first(), a.status) {
            (Some(t), _) => t.clone(),
            (None, Status::Working | Status::Asking) => String::new(),
            (None, _) => activity(a),
        };
        let mut badges = Vec::new();
        if self.waits_for_sign_in(&a.name) {
            badges.push(serde_json::json!({ "text": "waits for the user", "tone": "error" }));
        }
        if a.status == Status::Asking {
            badges.push(serde_json::json!({ "text": "asks you", "tone": "warning" }));
        }
        if a.looping() {
            badges.push(serde_json::json!({ "text": "loop", "tone": "warning" }));
        }
        let mut stats = serde_json::Map::new();
        if a.window > 0 {
            stats.insert("context".into(), (a.context as f64 / a.window as f64).into());
        } else if a.context > 0 {
            stats.insert("tokens".into(), a.context.into());
        }
        if let Some(usd) = a.known_usd() {
            stats.insert("cost".into(), usd.into());
        }
        if let Some(t) = a.doing_for() {
            stats.insert("age".into(), (t.elapsed().as_millis() as u64).into());
        }
        let mut row =
            ui::node("agent").key(a.name.clone()).prop("name", me).prop("status", status).prop("task", task).prop("badges", badges).prop("stats", stats);
        // its role as tern's agent type, dim after its name
        if let Some(r) = self.hub.role(&a.name) {
            row = row.prop("agent", r.name());
        }
        // what it runs now: "Bash cargo test" is the tool and its intent
        if a.status == Status::Working
            && let Some(doing) = &a.doing
        {
            let (tool, intent) = doing.split_once(' ').unwrap_or((doing, ""));
            let style = a.doing_tool.unwrap_or_else(|| ToolStyle::from_heading(tool, doing));
            let name = style.name(tool);
            let intent = if matches!(style, ToolStyle::Collab | ToolStyle::MoveLines) || (name == "mcp" && tool != "mcp") { doing } else { intent };
            row = row.prop("tool", serde_json::json!({ "name": name, "intent": intent }));
        }
        // under it, as the ratatui panel's facts: its tokens of its window
        // and its branch, even with the main checkout too; a line, not the
        // row's badge and meter label, which tern cuts or does not draw
        let mut facts = Vec::new();
        if a.window > 0 {
            facts.push(super::super::context_words(a));
        }
        if a.known_usd().is_none() {
            facts.extend(self.usage_words(a, super::super::MemberUsage::detail));
        }
        facts.extend(super::super::requests(a));
        facts.extend(self.openai_limits(a).map(|text| self.surface.web_clock_suffix(text)));
        if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
            facts.push(format!("{} {}", worktree::branch(&a.name), super::super::ahead_behind(ahead, behind)));
        }
        if !facts.is_empty() {
            // dim as a span: tern draws no text's tone here
            row = row.child(ui::text(ui::span(facts.join(" · ")).style(ui::Token::Dim)).key("facts"));
        }
        for (i, note) in self.other_model_facts(a).enumerate() {
            row = row.child(ui::text(note).key(format!("others-{i}")));
        }
        for (n, t) in tasks.iter().enumerate().skip(1) {
            row = row.child(ui::text(ui::span(t.clone()).style(ui::Token::Dim)).key(format!("t{n}")));
        }
        row
    }

    /// The /rewind panel, as omp's rewind selector: member `i`'s messages,
    /// newest first, each its time and first line; the picked one whole in
    /// the preview. Enter, or a click on a row, goes back to before it.
    /// A picker's row for model `m`: an alias by the version it runs on,
    /// "anthropic/claude-opus-5-5", as a member on it said,
    /// else as its program last did.
    pub(in crate::app) fn listed(&self, m: &str) -> String {
        let kind = crate::harness::Kind::of(Some(m));
        let f = kind.features();
        if m == "default" || !f.bare_aliases {
            return super::super::shown(m);
        }
        let Some(&(_, known)) = f.versions.iter().find(|(alias, _)| *alias == m) else { return super::super::shown(m) };
        // a member's own, run by the same program and of the same family
        // ("claude-opus-"): another company's model is not it
        let family = known.find(m).and_then(|at| known.get(..at + m.len() + 1));
        let seen = self
            .agents
            .iter()
            .filter(|a| a.harness == kind)
            .filter_map(|a| a.init.as_ref())
            .map(|x| x.model.as_str())
            .find(|v| family.is_some_and(|f| v.starts_with(f)));
        format!("{}{}", f.prefix, seen.unwrap_or(known))
    }

    fn model_row_detail(&self, i: usize, item: &mut ui::PickerItem, name: String, now: bool) {
        let name = if item.id == "default" { self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")) } else { name };
        let (mut detail, tail, warn) = match self.other_switch_note(i, &item.id) {
            Some(warning) => (warning, Some(name), true),
            None => (name, None, false),
        };
        for note in tail.as_deref().filter(|s| !s.is_empty()).into_iter().chain(now.then_some("now")) {
            if !detail.is_empty() {
                detail.push_str(" · ");
            }
            detail.push_str(note);
        }
        item.title = warn.then(|| detail.clone());
        item.detail = (!detail.is_empty()).then(|| detail.into());
    }

    /// Why the model pickers lack a provider's models. The page draws it
    /// over the rows, Tern in the preview.
    fn models_notice_card(&self) -> Option<Node<Msg>> {
        self.models_notice().map(|[title, next, detail]| StartScreen::notice(StartNotice { title, next, detail: Some(detail) }).into())
    }

    /// The /model picker: the models member `i` can switch to, the one it
    /// is on picked and marked.
    pub(super) fn model_picker(&self, i: usize) -> Node<Msg> {
        use ui::PickerItem;
        let a = &self.agents[i];
        let on = a.model.as_deref().unwrap_or("default");
        let items: Vec<PickerItem> = self
            .picker_models()
            .map(|(m, name)| {
                if m == super::super::model_picker::EXTERNAL_STATUS {
                    return PickerItem { disabled: Some(true.into()), ..PickerItem::new(&m, name) };
                }
                if super::super::sign_in_choice(&m).is_some() {
                    return PickerItem::new(&m, name);
                }
                let mut item = PickerItem::new(&m, self.listed(&m));
                self.model_row_detail(i, &mut item, name, m == on);
                item.icon = Some(if m == on { "check" } else { "cpu" }.into());
                if m != "default" {
                    item.mark = Some(model_mark(&m));
                }
                item
            })
            .collect();
        let picker = match self.models_notice_card() {
            Some(notice) if self.surface.browser => ui::picker().child(notice),
            Some(notice) => ui::picker().preview(ui::PickerPreview::Below).child(notice),
            None => ui::picker(),
        };
        picker
            .key("model")
            .size(ui::PickerSize::Md)
            .title(format!("Model · @{}", a.name))
            .subtitle(self.model_picker_hint(i))
            .icon("cpu")
            .noun("models")
            .items(items)
            .selected(on.to_owned())
            .on_activate(|id| Msg::Model(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .into()
    }

    /// The Members window, as omp's model selector:
    /// the members in the rail at the left, each by its avatar and a dot
    /// of its state; the picked one's models as rows, the one it runs on
    /// checked; in the preview its effort and role above its member row.
    /// A click switches at once.
    pub(in crate::app) fn members_picker(&self) -> Node<Msg> {
        use ui::{PickerItem, Scope};
        let members = self.urgent_members();
        let picked = members.iter().find(|(_, a, _)| Some(&a.name) == self.crew.as_ref()).or_else(|| members.iter().min_by_key(|(i, _, _)| i)).copied();
        let scopes: Vec<Scope> = members
            .iter()
            .map(|(_, a, failure)| {
                let dot = match a.status {
                    Status::Asking => ui::Tone::Warning,
                    _ if failure.is_some() => ui::Tone::Error,
                    Status::Working => ui::Tone::Success,
                    Status::Idle | Status::NotStarted | Status::Exited => ui::Tone::Muted,
                };
                Scope {
                    id: a.name.clone(),
                    label: format!("@{}", a.name),
                    mark: Some(if self.surface.browser { self.member_mark(&a.name) } else { serde_json::json!({ "text": a.name }) }),
                    dot: Some(dot),
                    ..Default::default()
                }
            })
            .collect();
        let mut picker = ui::picker()
            .key("members")
            .size(ui::PickerSize::Lg)
            .title("Members")
            .icon("users")
            .noun("models")
            .scopes(scopes)
            .on_action_with("scope", |a| Msg::Crew(a.value.as_ref().and_then(|v| v.as_str()).unwrap_or_default().to_owned()))
            .on_action("close", Msg::ClosePanel);
        let Some((i, a, _)) = picked else {
            return picker.preview(ui::PickerPreview::None).empty(crate::app::empty::MEMBERS).into();
        };
        let model = a.model.as_deref().unwrap_or("default");
        let effort = a.effort.as_deref().unwrap_or("default");
        let items: Vec<PickerItem> = self
            .picker_models()
            .map(|(m, name)| {
                if m == super::super::model_picker::EXTERNAL_STATUS {
                    return PickerItem { disabled: Some(true.into()), ..PickerItem::new(&m, name) };
                }
                if super::super::sign_in_choice(&m).is_some() {
                    return PickerItem::new(&m, name);
                }
                let mut item = PickerItem::new(&m, self.listed(&m));
                self.model_row_detail(i, &mut item, name, false);
                if m == "default" {
                    item.icon = Some("settings".into());
                } else {
                    item.mark = Some(model_mark(&m));
                }
                item
            })
            .collect();
        let own_effort = super::super::efforts_for(a.harness).len() < 2;
        let mut effort_head = vec![ui::span("Effort · ").style(ui::Token::Muted), ui::span(effort_said(a)).style(ui::Token::Strong)];
        if let Some(speed) = a.speed {
            effort_head.extend([ui::span(" · ").style(ui::Token::Muted), ui::span(speed.name()).style(ui::Token::Strong)]);
        }
        let effort_head = ui::text(effort_head);
        let mut efforts = ui::buttons().key("effort").variant(ui::ButtonsVariant::Joined).size(ui::ButtonSize::Sm).label("Effort");
        let (steps, on) = (self.effort_steps(i), effort_on(a));
        for &step in &steps {
            let tone = match step {
                "low" => ui::Tone::Info,
                "medium" => ui::Tone::Success,
                "high" => ui::Tone::Warning,
                "xhigh" => ui::Tone::Pending,
                "max" => ui::Tone::Error,
                _ => ui::Tone::Neutral,
            };
            let button =
                ui::button(step).key(step).role("collab.effort-step").variant(ui::ButtonVariant::Quiet).size(ui::ButtonSize::Sm).tone(tone).on(step == on);
            efforts = efforts.child(if own_effort { button.disabled(true) } else { button.on_click(Msg::SetEffort(i, step.to_owned())) });
        }
        let mut effort_group = ui::col().key("effort-group").child(effort_head).child(efforts);
        if own_effort || effort == "default" {
            let note = if own_effort {
                format!("{} picks its own effort", self.model_of(i))
            } else {
                let named = super::super::members_effort_label(a.harness, effort, "Claude Code's own");
                named.trim_start_matches("default · ").to_owned()
            };
            effort_group = effort_group.child(ui::text(vec![ui::span(note).style(ui::Token::Muted)]));
        }
        if steps.contains(&"auto") {
            effort_group = effort_group.child(ui::text(vec![ui::span(AUTO_HINT).style(ui::Token::Muted)]).key("auto-hint"));
        }
        let role = self.hub.role(&a.name);
        let roles = super::super::ROLES.into_iter().fold(
            ui::buttons().key("role").variant(ui::ButtonsVariant::Joined).size(ui::ButtonSize::Sm).label("Role"),
            |b, r| {
                let label = r.map_or("none", crate::runtime::hub::Role::name);
                b.child(ui::button(label).key(label).variant(ui::ButtonVariant::Quiet).size(ui::ButtonSize::Sm).on(r == role).on_click(Msg::SetRole(i, r)))
            },
        );
        let role_head = ui::text(vec![
            ui::span("Role · ").style(ui::Token::Muted),
            ui::span(role.map_or("none", crate::runtime::hub::Role::name)).style(ui::Token::Strong),
        ]);
        let role_group = ui::col().key("role-group").child(role_head).child(roles);
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let route = if a.harness.features().billing != crate::harness::Billing::Collab {
            ""
        } else if self.uses_api(a) {
            " · API billing"
        } else {
            " · plan billing"
        };
        let mut notice = self.models_notice_card();
        if self.surface.browser {
            picker = picker.children(notice.take());
        }
        picker = picker
            .scope(a.name.clone())
            .subtitle(format!("@{}{route}", a.name))
            .items(items)
            .current(vec![model.to_owned()])
            .selected(model.to_owned())
            .on_select(move |m| Msg::SetModel(i, m.to_owned()))
            .child(ui::col().key("member").gap(ui::Gap::Lg).children(notice).child(effort_group).child(role_group).child(self.agent_row(a, &board)));
        picker.into()
    }

    /// The /effort picker, as omp's thinking selector: the levels member
    /// `i` can think at, each with a bar of its depth (default none), the
    /// one it is at picked and marked.
    pub(super) fn effort_picker(&self, i: usize) -> Node<Msg> {
        use ui::{PickerColumn, PickerItem};
        let a = &self.agents[i];
        let on = effort_on(a);
        let levels = super::super::efforts_for(a.harness).len() - 1;
        let items: Vec<PickerItem> = self
            .efforts_of(i)
            .iter()
            .enumerate()
            .map(|(n, &e)| {
                let mut item = PickerItem::new(e, e);
                let mut detail = self.effort_detail(i, e);
                if e == on {
                    detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                }
                if !detail.is_empty() {
                    item.detail = Some(detail.into());
                }
                if n < levels {
                    item.facts.insert("depth".into(), ((n + 1) as f64 / levels as f64).into());
                }
                item.icon = Some(if e == on { "check" } else { "brain" }.into());
                item
            })
            .collect();
        ui::picker()
            .key("effort")
            .size(ui::PickerSize::Md)
            .title(format!("Effort · @{}", a.name))
            .subtitle(self.effort_subtitle(i).to_owned())
            .icon("brain")
            .noun("levels")
            .items(items)
            .columns(vec![PickerColumn { id: "depth".into(), format: Some(ui::ColumnFormat::Bar), ..Default::default() }])
            .selected(on.to_owned())
            .on_activate(|id| Msg::Effort(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .into()
    }

    /// The Claude Code sessions of the project's folder, newest first, the
    /// one at `at` picked.
    pub(super) fn sessions_picker(&self, at: u16) -> Option<Node<Msg>> {
        use super::super::claude_sessions::{changed, short};
        use ui::{PickerColumn, PickerItem};
        let pick = self.session_pick.as_ref()?;
        let rows = pick.rows.as_deref().unwrap_or_default();
        let items: Vec<PickerItem> = rows
            .iter()
            .map(|s| {
                let (label, id) = if s.title.is_empty() { (short(&s.id), "") } else { (s.title.as_str(), short(&s.id)) };
                let mut item = PickerItem::new(s.id.clone(), label.to_owned());
                item.facts = [("id".to_owned(), id.into()), ("changed".to_owned(), changed(s).into())].into();
                item.icon = Some("history".into());
                item
            })
            .collect();
        // a long title is cut before these
        let columns = vec![
            PickerColumn { id: "id".into(), format: Some(ui::ColumnFormat::Dim), priority: Some(1.0), min: Some(8), ..Default::default() },
            PickerColumn { id: "changed".into(), format: Some(ui::ColumnFormat::Dim), priority: Some(2.0), min: Some(7), ..Default::default() },
        ];
        // the page filters the rows it has: with any, no row left is a
        // search with no match
        let empty = match &pick.rows {
            None => "Reading…",
            Some(rows) if rows.is_empty() => crate::app::empty::SESSIONS,
            Some(_) => "No session has this text",
        };
        let picker = ui::picker()
            .key("sessions")
            .role("collab.sessions")
            .size(ui::PickerSize::Lg)
            .preview(ui::PickerPreview::None)
            .columns(columns)
            .empty(empty)
            .title(pick.title())
            .subtitle(pick.subtitle().to_owned())
            .icon("history")
            .noun("sessions")
            .items(items)
            .selected(rows.get(usize::from(at)).map(|s| s.id.clone()).unwrap_or_default())
            .on_select(|id| Msg::SessionPick(id.to_owned()))
            .on_activate(|id| Msg::Session(id.to_owned()))
            .on_action("close", Msg::ClosePanel);
        Some(picker.into())
    }

    pub(super) fn rewind_picker(&self, i: usize) -> Node<Msg> {
        use ui::PickerItem;
        let a = &self.agents[i];
        let items: Vec<PickerItem> = (0..a.turns.len())
            .rev()
            .map(|k| {
                let t = &a.turns[k];
                let mut item = PickerItem::new(k.to_string(), format!("{} · {}", self.surface.clock(&t.at), super::super::first_line(&t.text)));
                item.icon = Some("history".into());
                item
            })
            .collect();
        let picked = self.rewind_pick.parse::<usize>().ok().filter(|&k| k < a.turns.len()).or(a.turns.len().checked_sub(1));
        let mut picker = match picked {
            Some(k) => ui::picker()
                .preview(ui::PickerPreview::Side)
                .subtitle("Back to before a message; files stay as they are".to_owned())
                .child(ui::code(a.turns[k].text.clone()).key("text")),
            None => ui::picker().preview(ui::PickerPreview::None).empty(crate::app::empty::REWIND),
        };
        // a click picks a row, opening one asks: going back cuts the
        // conversation
        if let Some((k, _)) = self.rewind_ask {
            picker = picker
                .confirm(ui::Confirm { text: self.rewind_question(i, k), act: Some("rewind".into()), label: Some("Rewind".into()) })
                .on_action("rewind", Msg::Rewind(k.to_string()))
                .on_action("cancel", Msg::RewindPick(k.to_string()));
        }
        picker
            .key("rewind")
            .role("collab.rewind")
            .size(ui::PickerSize::Lg)
            .title(format!("Rewind @{}", a.name))
            .icon("history")
            .noun("messages")
            .items(items)
            .selected(picked.map(|k| k.to_string()).unwrap_or_default())
            .on_select(|id| Msg::RewindPick(id.to_owned()))
            .on_activate(|id| Msg::RewindAsk(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .into()
    }
}
