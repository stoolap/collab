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

//! Task history for the Web Work Tape. Tern keeps its own lanes.

use super::super::Entry;
use super::*;
use crate::store::TapeNotice;
use std::collections::BTreeMap;

mod activity;

const HOUR: i64 = 3_600_000;

#[derive(Default)]
pub(super) struct History {
    midnight: Option<i64>,
    pub(super) task_target: Option<i64>,
    pub(super) question_target: Option<i64>,
    day: std::cell::RefCell<Day>,
    clock: std::cell::OnceCell<(Instant, i64)>,
    post_times: std::cell::RefCell<BTreeMap<i64, Option<i64>>>,
    activity: activity::Activity,
}

#[derive(Default)]
pub(super) struct Selection {
    detail: Option<Selected>,
    legacy_steps: bool,
    expanded: Vec<usize>,
}

enum Selected {
    Task(i64),
    Activity(String, i64),
}

impl Selection {
    pub(super) fn task(&mut self, id: Option<i64>) {
        *self = Self { detail: id.map(Selected::Task), ..Self::default() };
    }

    pub(super) fn legacy_steps(&mut self, id: i64) {
        if matches!(self.detail, Some(Selected::Task(task)) if task == id) {
            self.legacy_steps = !self.legacy_steps;
        }
    }

    pub(super) fn expand(&mut self, index: usize, history: &History) {
        let valid = match self.detail {
            Some(Selected::Task(id)) => history.day.borrow().tasks.get(&id).is_some_and(|task| index < task.periods.len()),
            Some(Selected::Activity(..)) => index == 0,
            None => false,
        };
        if valid && !self.expanded.contains(&index) {
            self.expanded.push(index);
        }
    }
}

#[derive(Clone, Copy)]
enum Door {
    Plan(i64),
    Question(i64),
    Reply(i64, i64),
    Permission(u64),
    Poll(i64),
}

impl Door {
    fn link(self) -> (&'static str, String) {
        match self {
            Self::Plan(id) => ("Review plan", format!("plan:{id}")),
            Self::Question(id) => ("Answer", format!("question:{id}")),
            Self::Reply(task, id) => ("Answer", format!("reply:{task}:{id}")),
            Self::Permission(id) => ("Allow", format!("permission:{id}")),
            Self::Poll(id) => ("Vote", format!("poll:{id}")),
        }
    }

    fn read(value: &str) -> Option<Self> {
        let (kind, id) = value.split_once(':')?;
        Some(match kind {
            "plan" => Self::Plan(id.parse().ok()?),
            "question" => Self::Question(id.parse().ok()?),
            "reply" => {
                let (task, post) = id.split_once(':')?;
                Self::Reply(task.parse().ok()?, post.parse().ok()?)
            }
            "permission" => Self::Permission(id.parse().ok()?),
            "poll" => Self::Poll(id.parse().ok()?),
            _ => return None,
        })
    }
}

#[derive(Default)]
struct Day {
    start: i64,
    through: Option<i64>,
    tasks: BTreeMap<i64, Task>,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Stage {
    Work,
    Check,
    Review,
    Merge,
}

impl Stage {
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Default, serde::Serialize)]
struct StageTotal {
    count: u32,
    millis: i64,
}

#[derive(serde::Serialize)]
struct Period {
    stage: Stage,
    from: i64,
    to: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    actor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'static str>,
}

#[derive(serde::Serialize)]
struct Mark {
    at: i64,
    kind: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    actor: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    finding: String,
}

#[derive(Default)]
struct Task {
    title: String,
    parent: Option<i64>,
    has_parts: bool,
    owner: String,
    start: Option<i64>,
    end: Option<i64>,
    outcome: Option<&'static str>,
    active: Option<(Stage, i64)>,
    stages: [StageTotal; 4],
    periods: Vec<Period>,
    marks: Vec<Mark>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskSummary<'a> {
    task: i64,
    title: &'a str,
    owner: &'a str,
    from: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<i64>,
    parent: Option<i64>,
    has_parts: bool,
    ticks: Vec<(i64, &'static str, &'a str)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<&'static str>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Story<'a> {
    task: i64,
    stages: &'a [StageTotal; 4],
    periods: &'a [Period],
    marks: &'a [Mark],
    #[serde(skip_serializing_if = "Option::is_none")]
    active_stage: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stage_since: Option<i64>,
    parts: Vec<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    steps: Vec<(&'a str, &'a str)>,
}

#[derive(serde::Serialize)]
struct Step<'a> {
    at: i64,
    tool: &'a str,
    target: &'a str,
    label: &'a str,
    state: &'static str,
    millis: Option<u128>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    file: bool,
}

type TimedStep<'a> = (&'a Entry, i64);

fn step_row(entry: &Entry, at: i64) -> Node<Msg> {
    let label = entry.text.lines().next().unwrap_or_default();
    let line = tool_line(label);
    let (tool, target, state) = match entry.kind {
        Kind::Tool(ToolState::Running) => (line.name, line.target, "running"),
        Kind::Tool(ToolState::Failed) => (line.name, line.target, "failed"),
        Kind::Tool(ToolState::Interrupted) => (line.name, line.target, "interrupted"),
        Kind::Ask(state) => (
            "Permission",
            label,
            match state {
                AskState::Pending => "running",
                AskState::Denied | AskState::Withdrawn => "failed",
                AskState::Allowed => "done",
            },
        ),
        _ => (line.name, line.target, "done"),
    };
    let file = matches!(tool, "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit") && !target.is_empty();
    ui::col().key(entry.serial).prop("detail", Step { at, tool, target, label, state, millis: entry.took.map(|took| took.as_millis()), file }).into()
}

fn step_group(index: usize, steps: &[TimedStep<'_>], selection: &Selection) -> Node<Msg> {
    let take = if selection.expanded.contains(&index) { steps.len() } else { 20 };
    ui::col().key(index).prop("detail", steps.len()).children(steps.iter().take(take).map(|&(entry, at)| step_row(entry, at))).into()
}

impl Period {
    fn owns(&self, who: &str, at: i64) -> bool {
        self.actor == who && self.from <= at && self.to.is_none_or(|end| at < end)
    }
}

impl History {
    fn timestamp(&self, at: Instant) -> i64 {
        // Keep the conversion stable across frames; sampling the two clocks
        // separately on each draw would change a settled node by a millisecond.
        let &(base, utc) = self.clock.get_or_init(|| (Instant::now(), chrono::Utc::now().timestamp_millis()));
        utc + at.saturating_duration_since(base).as_millis() as i64 - base.saturating_duration_since(at).as_millis() as i64
    }

    pub(super) fn set_midnight(&mut self, at: i64) -> bool {
        let now = chrono::Utc::now().timestamp_millis();
        let midnight = valid_midnight(at, now);
        if self.midnight != midnight {
            self.midnight = midnight;
            *self.day.get_mut() = Day::default();
            true
        } else {
            false
        }
    }

    pub(super) fn task(&self, id: i64) -> Option<i64> {
        self.day.borrow().tasks.get(&id).and_then(|task| task.start.map(|_| id))
    }

    fn step_time(&self, entry: &super::super::Entry) -> Option<i64> {
        (self.activity.restored_through.is_none_or(|serial| entry.serial > serial)
            && entry.preparing.is_none()
            && entry.under.is_empty()
            && !entry.inbox_only
            && entry.attempt != super::super::AttemptLine::Discarded
            && (entry.is_tool_step() || matches!(entry.kind, Kind::Ask(_))))
        .then(|| self.timestamp(entry.remote_start.unwrap_or(entry.since)))
    }

    pub(super) fn stage_bucket(&self, at: i64) -> Option<i64> {
        let now = chrono::Utc::now().timestamp_millis();
        let day = valid_midnight(self.midnight?, now)?;
        ((day..=now).contains(&at) && (at - day) % HOUR == 0).then_some(at)
    }

    pub(super) fn clear_range(&mut self) {
        self.midnight = None;
        *self.day.get_mut() = Day::default();
    }
}

impl State {
    pub(in crate::tui) fn tape_turn_ended(&mut self, who: &str, from: Instant, to: Instant) {
        let history = &mut self.web_tape;
        history.activity.ended(who, history.timestamp(from), history.timestamp(to));
    }

    pub(in crate::tui) fn tape_restored_through(&mut self, serial: u64) {
        self.web_tape.activity.restored_through = Some(serial);
    }
}

fn valid_midnight(at: i64, now: i64) -> Option<i64> {
    (now.saturating_sub(25 * HOUR)..=now).contains(&at).then_some(at)
}

impl Day {
    fn fold(&mut self, notice: TapeNotice) {
        if notice.step == "merge.ok" {
            // One branch can bring several approved tasks. The notice names the last one.
            for (&id, task) in &mut self.tasks {
                if id != notice.task && task.owner == notice.actor && task.active.is_some_and(|(stage, _)| stage == Stage::Merge) {
                    task.finish(notice.at, "merged");
                    if let Some(period) = task.periods.last_mut() {
                        period.result = Some("merged");
                        period.actor.clone_from(&notice.actor);
                    }
                    task.marks.push(Mark { at: notice.at, kind: "merged", actor: notice.actor.clone(), finding: String::new() });
                }
            }
        }
        if let Some(parent) = notice.parent.and_then(|id| self.tasks.get_mut(&id)) {
            parent.has_parts = true;
        }
        let task = self.tasks.entry(notice.task).or_default();
        if task.title != notice.title {
            task.title = super::super::secrets::mask(&notice.title);
        }
        task.parent = notice.parent;
        task.has_parts = notice.has_parts;
        let at = notice.at;
        if notice.kind == "done" {
            task.end = None;
            task.outcome = None;
        }
        let closing = task.active.and_then(|_| task.periods.len().checked_sub(1));
        match (notice.kind.as_str(), notice.step.as_str()) {
            ("claim", _) => {
                task.start.get_or_insert(at);
                if notice.actor.is_empty() {
                    task.owner = notice.body.split_whitespace().next().unwrap_or_default().trim_start_matches('@').to_owned();
                } else {
                    task.owner = notice.actor;
                }
                task.end = None;
                task.outcome = None;
                task.advance(at, Some(Stage::Work));
                return;
            }
            ("done", "done.check") => task.advance(at, Some(Stage::Check)),
            ("done", "done.review") => task.advance(at, Some(Stage::Review)),
            ("done", "done.alone") | ("check", "check.alone") if notice.no_commit => task.finish(at, "approved"),
            ("done", "done.alone") | ("check", "check.alone") => task.advance(at, Some(Stage::Merge)),
            ("check", "check.pass") => task.advance(at, Some(Stage::Review)),
            ("check", "check.carry") => task.advance(at, Some(Stage::Merge)),
            ("check", "check.back" | "check.fail") | ("review", "review.back") => task.advance(at, Some(Stage::Work)),
            ("review", "review.approve") if notice.no_commit => task.finish(at, "approved"),
            ("review", "review.approve") => task.advance(at, Some(Stage::Merge)),
            ("merge", "merge.ok") => task.finish(at, "merged"),
            ("drop", "drop.drop") => task.finish(at, "dropped"),
            ("drop", "drop.give") => task.finish(at, "released"),
            _ => return,
        }
        if let Some(period) = task.periods.last_mut().filter(|p| p.stage == Stage::Review && p.to.is_none() && !notice.reviewer.is_empty()) {
            period.actor = notice.reviewer;
        }
        if let Some(period) = closing.and_then(|i| task.periods.get_mut(i)).filter(|p| p.to.is_some() && !notice.actor.is_empty())
            && matches!(period.stage, Stage::Review | Stage::Merge)
        {
            period.actor.clone_from(&notice.actor);
        }
        let kind = match notice.step.as_str() {
            "done.check" | "done.review" | "done.alone" => "done",
            "check.back" | "check.fail" => "check-back",
            "review.back" => "review-back",
            "review.approve" => "approved",
            "merge.ok" => "merged",
            "drop.drop" => "dropped",
            _ => return,
        };
        if let Some(period) = closing.and_then(|i| task.periods.get_mut(i)).filter(|period| period.to.is_some())
            && matches!(kind, "check-back" | "review-back" | "approved" | "merged" | "dropped")
        {
            period.result = Some(kind);
        }
        let finding = if matches!(kind, "review-back" | "check-back") {
            super::super::secrets::mask(
                notice
                    .body
                    .lines()
                    .find_map(|line| line.strip_prefix("- ").filter(|s| !s.starts_with("checked:") && !s.starts_with("nit:")))
                    .or_else(|| (kind == "check-back").then(|| notice.body.lines().next()).flatten())
                    .unwrap_or_default(),
            )
        } else {
            String::new()
        };
        task.marks.push(Mark { at, kind, actor: notice.actor, finding });
    }

    fn read(&mut self, session: &crate::store::Session, since: chrono::DateTime<chrono::Utc>, through: i64) -> stoolap::Result<()> {
        let mut notices = Vec::new();
        session.tape_notices(since, self.through, through, |event| notices.push(event))?;
        // A delivery can reopen work that ended before this day. Its old claim is
        // outside the cache. Rebuild only when the delta brings such a delivery.
        let reopen = self.through.is_some()
            && notices.iter().enumerate().any(|(i, n)| {
                n.kind == "done"
                    && self.tasks.get(&n.task).is_none_or(|task| task.start.is_none())
                    && !notices[..i].iter().any(|prior| prior.task == n.task && prior.kind == "claim")
            });
        if reopen {
            notices.clear();
            session.tape_notices(since, None, through, |event| notices.push(event))?;
            self.tasks.clear();
        }
        for notice in notices {
            self.fold(notice);
        }
        self.start = since.timestamp_millis();
        self.through = Some(through);
        Ok(())
    }
}

impl Task {
    fn advance(&mut self, at: i64, to: Option<Stage>) {
        if self.active.map(|(stage, _)| stage) == to {
            return;
        }
        if let Some((stage, since)) = self.active.take() {
            self.stages[stage.index()].millis += (at - since).max(0);
            if let Some(period) = self.periods.last_mut() {
                period.to = Some(at.max(since));
            }
        }
        if let Some(stage) = to {
            self.stages[stage.index()].count += 1;
            self.active = Some((stage, at));
            let actor = if stage == Stage::Work { self.owner.clone() } else { String::new() };
            self.periods.push(Period { stage, from: at, to: None, actor, result: None });
        }
    }

    fn finish(&mut self, at: i64, outcome: &'static str) {
        self.advance(at, None);
        self.end = Some(at);
        self.outcome = Some(outcome);
    }
}

impl App {
    pub(super) fn web_task_tape(&self, board: &str) -> Node<Msg> {
        let number = |a: &tern_sdk::wire::Action| a.value.as_ref().and_then(serde_json::Value::as_i64).unwrap_or_default();
        let value = |a: &tern_sdk::wire::Action| a.value.as_ref().and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
        let tape = ui::col()
            .key("tape")
            .role("collab.view.tape")
            .prop("detail", "task-timeline")
            .child(self.web_tape_history(chrono::Utc::now().timestamp_millis()))
            .child(self.web_tape_now(board))
            .on_action_with("range", move |a| Msg::TapeMidnight(number(a)))
            .on_action_with("stage-window", move |a| Msg::TapeStageWindow(number(a)))
            .on_action_with("story", move |a| Msg::TapeStory(number(a)))
            .on_action_with("steps", move |a| Msg::TapeSteps(number(a)))
            .on_action_with("activity-story", move |a| Msg::TapeActivityStory(value(a)))
            .on_action_with("show-all-steps", move |a| Msg::TapeExpandSteps(number(a)))
            .on_action_with("task", move |a| Msg::TapeTask(number(a)))
            .on_action_with("member", move |a| Msg::TapeMember(value(a)))
            .on_action_with("decision", move |a| Msg::TapeDecision(value(a)))
            .on_action("fleet.tape", Msg::Tape(false));
        ui::overlay().key("tape").role("collab.view.overlay.tape").size(ui::OverlaySize::Full).prop("modal", true).child(tape).into()
    }

    fn web_tape_now(&self, board: &str) -> Node<Msg> {
        let timestamp = |t| self.surface.web_tape.timestamp(t);
        let mut doors = BTreeMap::new();
        let mut permission_times = BTreeMap::new();
        for &i in &self.asks {
            let e = &self.entries[i];
            doors.entry(e.who.clone()).or_insert(Door::Permission(e.serial));
            permission_times.insert(e.serial, timestamp(e.since));
        }
        let mut latest = BTreeMap::new();
        let mut plans = BTreeMap::new();
        let mut polls = BTreeMap::new();
        for (i, e) in self.entries.iter().enumerate().rev() {
            if !e.inbox_only && !e.who.is_empty() && matches!(e.kind, Kind::Tool(_) | Kind::Text | Kind::Thinking | Kind::Post { .. } | Kind::Ask(_)) {
                latest.entry(e.who.as_str()).or_insert(e);
            }
            if self.plan_waiting(i) && self.closed_plan(e.post).is_none() {
                doors.entry(e.who.clone()).or_insert(Door::Plan(e.post));
            }
            if e.about.step.as_deref() == Some(crate::runtime::server::PLAN_WAITS)
                && let Some(plan) = super::super::delivery::waiting_plan_post(&e.text)
            {
                plans.entry(plan).or_insert(e.post);
            }
            if e.text.starts_with("[poll] ")
                && let Some(poll) = opened(&e.text)
            {
                polls.entry(poll).or_insert(e.post);
            }
        }
        for question in &self.questions {
            doors.entry(question.member.clone()).or_insert(Door::Question(question.id));
        }
        let mut held = BTreeMap::new();
        for (id, state, title) in board.lines().filter_map(board_item) {
            let Ok(task) = id.parse::<i64>() else { continue };
            if let Some(owner) = state.split([',', ' ']).next().and_then(|s| s.strip_prefix('@')) {
                held.entry(owner).and_modify(|id: &mut i64| *id = (*id).max(task)).or_insert(task);
            }
            if let Some(post) = super::super::task_wait_question(title)
                && let Some((author, _, _)) = self.hub.try_read(|s| s.wait_question(post)).and_then(Result::ok).flatten()
            {
                doors.entry(author).or_insert(Door::Reply(task, post));
            }
        }
        for (id, _, _) in board.lines().filter_map(poll_item) {
            if let Ok(id) = id.parse()
                && let Some(author) = self.hub.open_poll_author(id)
                && !doors.contains_key(&author)
                && self.hub.ballot(id, &self.opts.human, &mut Vec::new()).unwrap_or(false)
            {
                doors.insert(author, Door::Poll(id));
            }
        }
        let post = |door| match door {
            Door::Plan(id) => Some(plans.get(&id).copied().unwrap_or(id)),
            Door::Question(id) | Door::Reply(_, id) => Some(id),
            Door::Poll(id) => polls.get(&id).copied(),
            Door::Permission(_) => None,
        };
        let idle = |a: &Agent| !matches!(a.status, Status::Working | Status::Asking) && a.doing_since.is_none();
        let mut members: Vec<_> = self.agents.iter().filter(|a| !a.removed).collect();
        let mut posts: Vec<_> = doors.values().filter_map(|&door| post(door)).collect();
        posts.extend(
            members.iter().filter(|a| idle(a) && !doors.contains_key(&a.name)).filter_map(|a| latest.get(a.name.as_str()).map(|e| e.post).filter(|&id| id > 0)),
        );
        let mut times = self.surface.web_tape.post_times.borrow_mut();
        times.retain(|id, _| posts.contains(id));
        posts.retain(|id| !times.contains_key(id));
        if !posts.is_empty()
            && self
                .hub
                .try_read(|s| {
                    s.inbox_posts(&posts, |message| {
                        times.insert(message.id, message.at.map(|at| at.timestamp_millis()));
                        true
                    })
                })
                .is_some_and(|result| result.is_ok())
        {
            for id in posts {
                times.entry(id).or_insert(None);
            }
        }
        members.sort_by_key(|a| {
            (
                if doors.contains_key(&a.name) {
                    0
                } else if idle(a) {
                    2
                } else {
                    1
                },
                &a.name,
            )
        });
        let detail: BTreeMap<_, _> = members
            .iter()
            .map(|a| {
                let entry = latest.get(a.name.as_str());
                let door = doors.get(&a.name).copied();
                let waiting_task = match door {
                    Some(Door::Reply(task, _)) => Some(task),
                    _ => None,
                };
                let is_idle = idle(a);
                let action = if let Some(door) = door {
                    match door {
                        Door::Plan(_) => "Needs your approval",
                        Door::Permission(_) => "Needs your permission",
                        Door::Question(_) | Door::Reply(..) => "Asked a question",
                        Door::Poll(_) => "Opened a poll",
                    }
                    .to_owned()
                } else if is_idle {
                    match entry.map(|e| e.kind) {
                        Some(Kind::Tool(_)) => "Ran a tool",
                        Some(Kind::Post { .. }) => "Posted a message",
                        Some(Kind::Text | Kind::Thinking) => "Finished a turn",
                        _ => "Idle",
                    }
                    .to_owned()
                } else {
                    super::super::secrets::mask(&activity(a))
                };
                let since = match door {
                    Some(Door::Permission(id)) => permission_times.get(&id).copied(),
                    Some(door) => post(door).and_then(|id| times.get(&id).copied().flatten()),
                    None if is_idle => entry.map(|e| {
                        times.get(&e.post).copied().flatten().unwrap_or_else(|| timestamp(e.remote_start.unwrap_or(e.since) + e.took.unwrap_or_default()))
                    }),
                    None => a
                        .doing_since
                        .or_else(|| entry.filter(|e| e.kind == Kind::Tool(ToolState::Running)).map(|e| e.remote_start.unwrap_or(e.since)))
                        .or_else(|| a.doing_for())
                        .map(timestamp),
                };
                (
                    a.name.as_str(),
                    serde_json::json!({
                            "task": waiting_task.or_else(|| held.get(a.name.as_str()).copied()), "waitingTask": waiting_task,
                            "last": action, "since": since, "idle": is_idle, "decision": door.map(Door::link),
                    }),
                )
            })
            .collect();
        ui::col().key("members").prop("detail", detail).children(members.into_iter().map(|a| self.member_avatar(&a.name).key(&a.name))).into()
    }

    pub(super) fn web_tape_decision(&mut self, value: &str) {
        match Door::read(value) {
            Some(Door::Plan(id)) if self.closed_plan(id).is_none() => {
                let Some(i) = self.entries.iter().enumerate().rfind(|(i, e)| e.post == id && self.plan_waiting(*i)).map(|(i, _)| i) else { return };
                self.open_plan(i);
            }
            Some(Door::Reply(task, id)) => {
                if !self.open_task_question(task, id) {
                    return;
                }
            }
            Some(Door::Permission(id)) => {
                let Some(pos) = self.asks.iter().position(|&i| self.entries[i].serial == id) else { return };
                if let Some(i) = self.asks.remove(pos) {
                    self.asks.push_front(i);
                }
                self.web_tape_show_dock();
            }
            Some(Door::Question(id)) => {
                let Some(pos) = self.questions.iter().position(|q| q.id == id) else { return };
                let question = self.questions.remove(pos);
                self.questions.insert(0, question);
                self.surface.web_tape.question_target = Some(id);
                self.web_tape_show_dock();
            }
            Some(Door::Poll(id)) if self.hub.ballot(id, &self.opts.human, &mut Vec::new()).unwrap_or(false) => {
                self.bring(id);
                self.web_tape_show_dock();
            }
            _ => return,
        }
        self.tape = false;
    }

    fn web_tape_show_dock(&mut self) {
        if matches!(self.panel, Some((Panel::Plan | Panel::Diff, _))) {
            self.close_review_panel();
        }
        self.panel = None;
    }

    pub(super) fn web_tape_select_activity(&mut self, value: &str) {
        let history = &self.surface.web_tape;
        let selected = value.rsplit_once(':').and_then(|(who, at)| {
            let at = at.parse().ok()?;
            let day = history.day.borrow().start;
            let agent = self.agents.iter().find(|a| !a.removed && a.name == who)?;
            let spans = history.activity.spans(day, who, agent.since.map(|since| history.timestamp(since)));
            spans.iter().any(|span| span.from == at).then(|| Selected::Activity(who.to_owned(), at))
        });
        self.surface.screen.tape_story = Selection { detail: selected, ..Selection::default() };
    }

    fn web_tape_task_steps(&self, day: &Day, id: i64, task: &Task) -> Vec<Vec<TimedStep<'_>>> {
        let history = &self.surface.web_tape;
        let mut steps = vec![Vec::new(); task.periods.len()];
        for entry in &self.entries {
            let Some(at) = history.step_time(entry) else { continue };
            let Some(ix) = task.periods.iter().rposition(|period| period.owns(&entry.who, at)) else { continue };
            // A member can hold several tasks at once. A tool that does not
            // name its task stays in the member story if the periods overlap.
            let belongs = entry.about.task.map_or_else(
                || !day.tasks.iter().any(|(&other, task)| other != id && task.periods.iter().any(|period| period.owns(&entry.who, at))),
                |named| named == id,
            );
            if belongs {
                steps[ix].push((entry, at));
            }
        }
        for rows in &mut steps {
            rows.sort_unstable_by_key(|(entry, at)| (*at, entry.serial));
        }
        steps
    }

    fn web_tape_activity_story(&self, agent: &Agent, span: activity::Span, selection: &Selection) -> Node<Msg> {
        let history = &self.surface.web_tape;
        let mut steps = self
            .entries
            .iter()
            .filter(|entry| entry.who == agent.name)
            .filter_map(|entry| {
                let at = history.step_time(entry)?;
                (span.from <= at && span.to.is_none_or(|end| at <= end)).then_some((entry, at))
            })
            .collect::<Vec<_>>();
        steps.sort_unstable_by_key(|(entry, at)| (*at, entry.serial));
        let mut story = ui::col().key("activity-story").prop(
            "detail",
            serde_json::json!({
                "name": agent.name, "from": span.from, "to": span.to, "knownStart": span.known_start,
                "meta": self.member_usage(agent).map(|usage| usage.compact()),
            }),
        );
        if !steps.is_empty() {
            story = story.child(step_group(0, &steps, selection));
        }
        story.into()
    }

    fn web_tape_history(&self, now: i64) -> Node<Msg> {
        let history = &self.surface.web_tape;
        let mut day = history.day.borrow_mut();
        let start = history.midnight.unwrap_or_else(|| if day.start == 0 { now - 24 * HOUR } else { day.start });
        let through = self.hub.next_msg() - 1;
        if day.through != Some(through)
            && let Some(since) = chrono::DateTime::from_timestamp_millis(start)
        {
            self.hub.try_read(|s| day.read(s, since, through));
        }
        history.activity.read(self, start);
        let mut node = ui::col().key("history").prop("start", start).children(day.tasks.iter().filter_map(|(&id, task)| -> Option<Node<Msg>> {
            let from = task.start?;
            if task.end.is_some_and(|end| end < start) {
                return None;
            }
            let detail = TaskSummary {
                task: id,
                title: &task.title,
                owner: &task.owner,
                from,
                to: task.end,
                parent: task.parent,
                has_parts: task.has_parts,
                ticks: task
                    .marks
                    .iter()
                    .filter(|m| m.at >= start && matches!(m.kind, "check-back" | "review-back" | "approved"))
                    .map(|m| (m.at, m.kind, m.actor.as_str()))
                    .collect(),
                outcome: task.outcome,
            };
            Some(ui::col().key(id).prop("detail", detail).into())
        }));
        if let Some(bucket) = self.surface.screen.tape_stage_bucket.and_then(|at| history.stage_bucket(at)) {
            let from = (bucket - HOUR).max(start);
            let to = bucket + HOUR;
            let rows = day
                .tasks
                .iter()
                .filter_map(|(&id, task)| {
                    let periods = task.periods.iter().filter(|p| p.from < to && p.to.is_none_or(|end| end > from));
                    let periods = periods.map(|p| (p.from, p.to, p.stage == Stage::Work)).collect::<Vec<_>>();
                    (!periods.is_empty()).then_some((id, periods))
                })
                .collect::<Vec<_>>();
            node = node.child(ui::col().key("segments").prop("start", bucket).prop("detail", rows));
        }
        let selection = &self.surface.screen.tape_story;
        let mut activity_story = None;
        let activity = self
            .agents
            .iter()
            .filter(|agent| !agent.removed)
            .filter_map(|agent| {
                let spans = history.activity.spans(start, &agent.name, agent.since.map(|since| history.timestamp(since)));
                if let Some(Selected::Activity(who, at)) = &selection.detail
                    && who == &agent.name
                    && let Some(span) = spans.iter().find(|span| span.from == *at)
                {
                    activity_story = Some(self.web_tape_activity_story(agent, *span, selection));
                }
                (!spans.is_empty()).then(|| {
                    (
                        agent.name.as_str(),
                        spans
                            .iter()
                            .map(|span| {
                                let offset = span.from - start;
                                (offset, span.to.map(|to| to - start))
                            })
                            .collect::<Vec<_>>(),
                    )
                })
            })
            .collect::<BTreeMap<_, _>>();
        if !activity.is_empty() {
            node = node.child(ui::col().key("activity").prop("detail", activity));
        }
        if let Some(story) = activity_story {
            node = node.child(story);
        }
        if let Some(Selected::Task(id)) = selection.detail
            && let Some(task) = day.tasks.get(&id)
        {
            let mut parts = Vec::new();
            if task.has_parts {
                self.hub.try_read(|s| s.all_parts(id, &mut parts));
            }
            let groups = self.web_tape_task_steps(&day, id, task);
            let steps = if selection.legacy_steps {
                groups.iter().flatten().map(|(entry, _)| (entry.at.as_str(), entry.text.lines().next().unwrap_or_default())).collect()
            } else {
                Vec::new()
            };
            node = node
                .prop(
                    "detail",
                    Story {
                        task: id,
                        stages: &task.stages,
                        periods: &task.periods,
                        marks: &task.marks,
                        active_stage: task.active.map(|(stage, _)| stage.index()),
                        stage_since: task.active.map(|(_, since)| since),
                        parts: parts.into_iter().map(|part| part.id).collect(),
                        steps,
                    },
                )
                .child(
                    ui::col()
                        .key("task-steps")
                        .prop("detail", groups.iter().map(Vec::len).sum::<usize>())
                        .children(groups.iter().enumerate().filter(|(_, rows)| !rows.is_empty()).map(|(index, rows)| step_group(index, rows, selection))),
                );
        }
        node.into()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::hub::{About, SYSTEM};

    fn child<'a>(node: &'a serde_json::Value, key: &str) -> &'a serde_json::Value {
        node["c"].as_array().and_then(|children| children.iter().find(|node| node["p"]["key"] == key)).unwrap_or(&serde_json::Value::Null)
    }

    #[test]
    fn web_tape_shows_only_selected_steps_and_expands_one_period() {
        let mut app = App::offline(&["alice"]);
        app.tape = true;
        app.surface.browser = true;
        for id in [7, 8] {
            app.hub.write(|s| s.add_task(id, "Write the report", "alice", None, None)).unwrap();
            app.hub.post_about(SYSTEM, "claim", "Task claimed", &About::of("alice", Some(id), None)).unwrap();
        }
        for n in 1..=24 {
            let ix = app.entry("alice", Some(0), Kind::Tool(ToolState::Failed), format!("Read report-{n}.md"), String::new());
            let e = &mut app.entries[ix];
            e.about.task = Some(7);
            e.took = Some(Duration::from_millis(12));
        }
        app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Edit ambiguous.md".into(), String::new());
        let read = |app: &App| app.web_tape_history(chrono::Utc::now().timestamp_millis()).to_json();
        let grouped = |app: &App| child(&read(app), "task-steps")["c"][0].clone();
        assert!(!read(&app).to_string().contains("report-1.md"));
        app.on_msg(Msg::TapeStory(7));
        let limited = grouped(&app);
        assert_eq!(limited["p"]["detail"], 24);
        assert_eq!(limited["c"].as_array().unwrap().len(), 20);
        let first = &limited["c"][0]["p"]["detail"];
        assert_eq!((first["tool"].as_str(), first["target"].as_str(), first["state"].as_str()), (Some("Read"), Some("report-1.md"), Some("failed")));
        assert_eq!(first["millis"], 12);
        assert_eq!(first["file"], true);
        app.on_msg(Msg::TapeExpandSteps(1));
        assert_eq!(grouped(&app), limited);
        app.on_msg(Msg::TapeExpandSteps(0));
        let all = grouped(&app);
        assert_eq!(all["c"].as_array().unwrap().len(), 24);
        assert_eq!(all["c"][0], limited["c"][0]);
        assert!(!all.to_string().contains("ambiguous.md"));
        drop(app.view()); // Check the selected story's vocabulary.

        let previous = read(&app);
        let ix = app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Read new.md".into(), String::new());
        app.entries[ix].about.task = Some(7);
        let current = read(&app);
        assert_eq!(current["p"], previous["p"]);
        let group = grouped(&app);
        assert_eq!(group["p"]["detail"], 25);
        assert_eq!(&group["c"].as_array().unwrap()[..24], all["c"].as_array().unwrap());
        assert_eq!(group["c"][24]["p"]["detail"]["state"], "running");

        let prior = std::mem::take(&mut app.surface.screen);
        app.surface.browser = true;
        assert!(child(&read(&app), "task-steps").is_null());
        app.surface.screen = prior;
        assert_eq!(grouped(&app), group);

        app.on_msg(Msg::TapeSteps(7));
        let legacy = read(&app);
        assert_eq!(child(&legacy, "task-steps")["p"]["detail"], 25);
        assert_eq!(legacy["p"]["detail"]["steps"].as_array().unwrap().len(), 25);
        assert!(!legacy["p"]["detail"]["steps"].to_string().contains("ambiguous.md"));
        app.on_msg(Msg::TapeStory(8));
        app.on_msg(Msg::TapeSteps(8));
        let other = read(&app);
        assert_eq!(child(&other, "task-steps")["p"]["detail"], 0);
        assert!(other["p"]["detail"].get("steps").is_none());
        app.surface.tape_restored_through(app.entries[ix].serial);
        app.on_msg(Msg::TapeStory(7));
        app.on_msg(Msg::TapeSteps(7));
        let restored = read(&app);
        assert_eq!(child(&restored, "task-steps")["p"]["detail"], 0);
        assert!(restored["p"]["detail"].get("steps").is_none());
    }

    #[test]
    fn web_tape_reopens_without_the_previous_story_before_the_range_arrives() {
        let mut app = App::offline(&["alice"]);
        app.tape = true;
        app.surface.browser = true;
        let now = chrono::Utc::now().timestamp_millis();
        app.on_msg(Msg::TapeMidnight(now - HOUR));
        app.on_msg(Msg::TapeStageWindow(now));
        app.hub.write(|s| s.add_task(7, "Report", "alice", None, None)).unwrap();
        app.hub.post_about(SYSTEM, "claim", "Task claimed", &About::of("alice", Some(7), None)).unwrap();
        app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Read old-story.md".into(), String::new());
        let read = |app: &App| app.web_tape_history(now).to_json();
        read(&app);
        app.on_msg(Msg::TapeStory(7));
        assert!(child(&read(&app), "task-steps").to_string().contains("old-story.md"));
        assert!(!child(&read(&app), "segments").is_null());
        app.on_msg(Msg::TapeTask(7));
        assert!(!app.tape && matches!(app.panel, Some((Panel::Tasks, _))));
        app.on_msg(Msg::Tape(true));
        let reopened = read(&app);
        assert!(reopened["p"].get("detail").is_none());
        assert!(child(&reopened, "task-steps").is_null());
        assert!(child(&reopened, "segments").is_null());
    }

    #[test]
    fn web_tape_has_activity_without_tasks_and_keeps_archived_ends_honest() {
        let mut app = App::offline(&["alice", "bob"]);
        app.tape = true;
        app.surface.browser = true;
        let now = chrono::Utc::now();
        let archived = now - chrono::Duration::minutes(10);
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        db.execute("INSERT INTO turns (name, cost, context, at) VALUES ('bob', 0, 0, $1)", (archived,)).unwrap();
        app.hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
        let ended = Instant::now();
        let started = ended - Duration::from_secs(100);
        app.surface.tape_turn_ended("alice", started, ended - Duration::from_secs(90));
        app.surface.tape_turn_ended("alice", ended - Duration::from_secs(45), ended);
        let from = app.surface.web_tape.timestamp(started);
        let step = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Read no-task.txt".into(), String::new());
        app.entries[step].since = ended - Duration::from_secs(30);
        let read = |app: &App| app.web_tape_history(now.timestamp_millis()).to_json();
        let initial = read(&app);
        let pairs = &child(&initial, "activity")["p"]["detail"];
        assert_eq!(pairs["alice"].as_array().unwrap().len(), 1);
        assert_eq!(pairs["bob"][0][0], pairs["bob"][0][1]);
        assert!(!initial.to_string().contains("no-task.txt"));
        app.on_msg(Msg::TapeActivityStory(format!("alice:{from}")));
        assert!(child(&read(&app), "activity-story").to_string().contains("no-task.txt"));
        let serial = app.entries[step].serial;
        app.surface.tape_restored_through(serial);
        assert!(child(&read(&app), "activity-story")["c"].is_null());
        app.on_msg(Msg::TapeActivityStory(format!("bob:{}", archived.timestamp_millis())));
        let old = read(&app);
        let story = child(&old, "activity-story");
        assert_eq!(story["p"]["detail"]["knownStart"], false);
        assert_eq!(story["p"]["detail"]["to"], archived.timestamp_millis());
        assert!(story["c"].is_null());
        app.on_msg(Msg::TapeActivityStory("bob:0".into()));
        assert!(child(&read(&app), "activity-story").is_null());
    }

    #[test]
    fn web_tape_limits_stage_projection_to_the_requesting_screen_and_bucket() {
        let mut app = App::offline(&["alice"]);
        app.tape = true;
        app.surface.browser = true;
        let now = chrono::Utc::now().timestamp_millis();
        let day = now - 2 * HOUR;
        app.on_msg(Msg::TapeMidnight(day));
        app.hub.write(|s| s.add_task(7, "Report", "alice", None, None)).unwrap();
        app.hub.post_about(SYSTEM, "claim", "Claimed", &About::of("alice", Some(7), None)).unwrap();
        let read = |app: &App| app.web_tape_history(now).to_json();
        assert!(child(&read(&app), "segments").is_null());
        for bucket in [day - HOUR, day + 1, now + HOUR] {
            app.on_msg(Msg::TapeStageWindow(bucket));
            assert!(child(&read(&app), "segments").is_null());
        }
        app.on_msg(Msg::TapeStageWindow(now));
        let first = read(&app);
        let segments = child(&first, "segments");
        assert_eq!(segments["p"]["start"], now);
        assert_eq!(segments["p"]["detail"][0][0], 7);
        assert_eq!(segments["p"]["detail"][0][1][0][2], true);
        let prior = std::mem::take(&mut app.surface.screen);
        assert!(child(&read(&app), "segments").is_null());
        app.surface.screen = prior;
        app.hub.post_about(SYSTEM, "done", "Ready for checks", &About::of("alice", Some(7), Some("done.check"))).unwrap();
        let updated = read(&app);
        assert_eq!(child(&updated, "segments")["p"]["detail"][0][1][1][2], false);
        assert_eq!(read(&app), updated);
    }

    #[test]
    fn tape_now_marks_the_exact_waiting_task_and_uses_the_decision_time() {
        let mut app = App::offline(&["alice"]);
        let post = app.hub.post("alice", "question", "Should I keep the current heading?").unwrap();
        app.hub
            .write(|s| {
                for (id, title) in [(7, "Report"), (8, "Proofread")] {
                    s.add_task(id, title, "alice", None, None)?;
                    s.claim(id, "alice", &mut String::new())?;
                }
                s.set_task_wait(7, crate::store::TaskWait::Reply(post))?;
                Ok::<_, stoolap::Error>(())
            })
            .unwrap();
        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        let row = |app: &App| app.web_tape_now(&board).to_json()["p"]["detail"]["alice"].clone();
        let linked = row(&app);
        assert_eq!(linked["task"], 7);
        assert_eq!(linked["waitingTask"], 7);
        assert_eq!(linked["decision"], serde_json::json!(["Answer", format!("reply:7:{post}")]));
        assert!(linked["since"].as_i64().is_some());
        assert_eq!(row(&app), linked);

        let ask = app.entry("alice", Some(0), Kind::Ask(AskState::Pending), "Read report".into(), String::new());
        app.asks.push_back(ask);
        let unlinked = row(&app);
        assert_eq!(unlinked["task"], 8);
        assert!(unlinked["waitingTask"].is_null());
        assert_eq!(unlinked["decision"][0], "Allow");
        assert_eq!(unlinked["since"], app.surface.web_tape.timestamp(app.entries[ask].since));
    }

    #[test]
    fn tape_now_uses_the_active_action_start_and_the_idle_last_action_end() {
        let mut app = App::offline(&["alice", "bob"]);
        let start = Instant::now() - Duration::from_secs(20);
        let work = app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Read report".into(), String::new());
        app.entries[work].since = start;
        app.agents[0].status = Status::Working;
        app.agents[0].since = Some(start - Duration::from_secs(10));
        let end = Duration::from_secs(3);
        let done = app.entry("bob", Some(1), Kind::Tool(ToolState::Ok), "Read draft".into(), String::new());
        app.entries[done].since = start;
        app.entries[done].took = Some(end);
        let draw = || app.web_tape_now("").to_json();
        let now = draw();
        let rows = &now["p"]["detail"];
        let timestamp = |at| app.surface.web_tape.timestamp(at);
        assert_eq!(rows["alice"]["since"], timestamp(start));
        assert_eq!(rows["bob"]["since"], timestamp(start + end));
        assert_eq!(rows["bob"]["idle"], true);
        assert_eq!(draw(), now);
    }

    #[test]
    fn tape_doors_open_exact_decisions_without_answering_or_losing_the_draft() {
        use crate::tui::AgentEvent;
        use serde_json::{Value, json};

        let mut app = App::offline(&["alice", "bob"]);
        app.surface.browser = true;
        app.input.set("a draft".into());
        let click = |app: &mut App, door: Door| {
            app.tape = true;
            app.on_msg(Msg::TapeDecision(door.link().1));
            assert!(!app.tape);
            assert_eq!(app.input.text(), "a draft");
        };
        let dock = |app: &App| app.view_for_web(None, Instant::now(), &[]).regions()[1].unwrap().to_json().to_string();
        let plan = app.entry("alice", None, Kind::Post { to_me: true }, "[plan] Review this report".into(), "Review this report".into());
        app.entries[plan].post = 100;
        app.review.formal_plans.insert(100, true);
        click(&mut app, Door::Plan(100));
        assert!(matches!(app.panel, Some((Panel::Plan, 0))));
        assert!(app.plan_waiting(plan));
        app.on_msg(Msg::ClosePanel);

        for (i, name) in ["first", "second"].into_iter().enumerate() {
            app.agent_event(
                i,
                AgentEvent::Ask {
                    request_id: name.into(),
                    tool: "Bash".into(),
                    input: json!({"command": format!("echo {name}")}),
                    suggestions: Value::Null,
                    why: String::new(),
                },
            );
        }
        let serial = app.entries[app.asks[1]].serial;
        click(&mut app, Door::Permission(serial));
        assert_eq!(app.asks.len(), 2);
        assert_eq!(app.ask_serial(), Some(serial));
        assert!(dock(&app).contains("echo second"));
        assert!(!dock(&app).contains("echo first"));

        for (id, member) in [(101, "alice"), (102, "bob")] {
            let mut questions: Vec<crate::store::questions::Question> = serde_json::from_str(include_str!("../question-example.json")).unwrap();
            questions[0].question = format!("Question {id}");
            app.questions.push(crate::store::questions::PendingQuestion { id, member: member.into(), questions });
        }
        click(&mut app, Door::Question(102));
        assert_eq!(app.questions.len(), 2);
        assert!(dock(&app).contains("Question 102"));
        assert!(!dock(&app).contains("Question 101"));

        app.hub.set_person(&app.opts.human);
        app.hub.set_roster(vec!["alice".into(), "bob".into()]);
        for prompt in ["First ballot?", "Second ballot?"] {
            app.hub.open_poll("alice", prompt, &["yes", "no"], i64::MAX, &mut String::new()).unwrap();
        }
        click(&mut app, Door::Poll(2));
        assert!(app.hub.ballot(2, &app.opts.human, &mut Vec::new()).unwrap());
        let view = app.view_for_web(None, Instant::now(), &[]);
        let ballot = view.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "ballot").unwrap();
        assert_eq!(ballot.props()["poll"]["id"], 2);
        assert!(ballot.to_json().to_string().contains("Second ballot?"));

        for stale in [Door::Plan(99), Door::Permission(99), Door::Question(99), Door::Poll(99), Door::Reply(99, 100)] {
            app.tape = true;
            app.on_msg(Msg::TapeDecision(stale.link().1));
            assert!(app.tape);
            assert_eq!(app.input.text(), "a draft");
        }
    }

    #[test]
    fn tape_story_sends_held_step_text_only_on_request_and_omits_empty_steps() {
        let mut app = super::super::super::tests::app();
        app.tape = true;
        app.surface.browser = true;
        app.hub.write(|s| s.add_task(7, "Report", "alice", None, None)).unwrap();
        app.hub.write(|s| s.add_task(8, "Proofread", "alice", Some(7), None)).unwrap();
        app.hub.post_about(SYSTEM, "claim", "@alice claimed task 7", &About::of("alice", Some(7), None)).unwrap();
        let read = |app: &App| app.web_tape_history(chrono::Utc::now().timestamp_millis()).to_json();
        read(&app);
        app.on_msg(Msg::TapeStory(7));
        let story = |app: &App| read(app)["p"]["detail"].clone();
        assert_eq!(story(&app)["parts"], serde_json::json!([8]));
        assert_eq!(read(&app)["c"][1]["p"]["detail"], 0);
        assert!(story(&app).get("steps").is_none());
        app.entry("bob", None, Kind::Tool(ToolState::Ok), "Not Alice's step".into(), String::new());
        app.entry("alice", Some(0), Kind::Tool(ToolState::Failed), "Read report".into(), String::new());
        assert_eq!(read(&app)["c"][1]["p"]["detail"], 1);
        assert!(story(&app).get("steps").is_none());
        app.on_msg(Msg::TapeSteps(8));
        assert!(story(&app).get("steps").is_none());
        app.on_msg(Msg::TapeSteps(7));
        assert_eq!(story(&app)["steps"][0][1], "Read report");
        assert!(story(&app)["marks"].as_array().unwrap().is_empty());
        app.on_msg(Msg::TapeStory(0));
        assert!(read(&app)["p"].get("detail").is_none());
    }

    #[test]
    fn tape_task_target_expires_when_tasks_closes_and_help_is_web_only() {
        let mut app = super::super::super::tests::app();
        app.surface.browser = true;
        app.tape = true;
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let session = crate::store::Session::new(db.clone()).unwrap();
        for id in 1..=20 {
            session.add_task(id, &format!("Record {id}"), "alice", None, None).unwrap();
        }
        db.execute("UPDATE tasks SET status = 'done', done_at = NOW()", ()).unwrap();
        session.add_task(21, "Open task", "alice", None, None).unwrap();
        app.hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(session).unwrap());
        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        app.on_msg(Msg::TapeTask(1));
        assert!(!app.tape);
        assert!(matches!(app.panel, Some((Panel::Tasks, 0))));
        let list = app.tasks_panel_list(&board).unwrap().to_json();
        let finished = list["p"]["phases"].as_array().unwrap().iter().find(|p| p["id"] == "finished").unwrap();
        assert_eq!(finished["target"], "1");
        assert!(finished["items"].as_array().unwrap().iter().any(|item| item["id"] == "1" && item["status"] == "done"));
        app.on_msg(Msg::ClosePanel);
        app.on_msg(Msg::Tasks);
        let list = app.tasks_panel_list(&board).unwrap().to_json();
        let finished = list["p"]["phases"].as_array().unwrap().iter().find(|p| p["id"] == "finished").unwrap();
        assert!(finished.get("target").is_none());
        assert!(finished["items"].as_array().unwrap().iter().all(|item| item["id"] != "1"));
        let help = |web| (0..HELP_SECTIONS).map(|section| keys_panel(String::new(), String::new(), web, section).to_json().to_string()).collect::<String>();
        assert!(help(true).contains("Esc closes the story, then the Tape."));
        assert!(!help(true).contains("Select a member's name to open its stream."));
        assert!(help(false).contains("Select a member's name to open its stream."));
    }

    #[test]
    fn web_tape_reopens_yesterdays_task_and_updates_an_unclaimed_child() {
        let mut app = super::super::super::tests::app();
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let session = crate::store::Session::new(db.clone()).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let midnight = now - HOUR;
        let old = stoolap::Value::Timestamp(chrono::DateTime::from_timestamp_millis(midnight - HOUR).unwrap());
        for id in [7_i64, 8] {
            session.add_task(id, "Report", "ann", None, None).unwrap();
            db.execute("UPDATE tasks SET owner='ann', status=$1 WHERE id=$2", (if id == 7 { "done" } else { "claimed" }, id)).unwrap();
            db.execute("INSERT INTO messages (id, author, kind, body, at, task, actor) VALUES ($1, 'collab', 'claim', '', $2, $1, 'ann')", (id, old.clone()))
                .unwrap();
        }
        db.execute("INSERT INTO messages (id, author, kind, body, at, task, step, actor) VALUES (9, 'collab', 'merge', '', $1, 7, 'merge.ok', 'ann')", (old,))
            .unwrap();
        app.hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(session).unwrap());
        app.surface.web_tape.set_midnight(midnight);
        let rows = |app: &App| app.web_tape_history(now).to_json()["c"].as_array().unwrap().clone();
        let base = rows(&app);
        assert_eq!(base.len(), 1);
        assert_eq!(base[0]["p"]["detail"]["hasParts"], false);

        app.hub.write(|s| s.add_task(11, "Waiting child", "ann", Some(8), None)).unwrap();
        app.hub.post_about(SYSTEM, "task", "@ann added task 11", &About::of("ann", Some(11), None)).unwrap();
        let child_delta = rows(&app);
        assert_eq!(child_delta.len(), 1);
        assert_eq!(child_delta[0]["p"]["detail"]["hasParts"], true);
        assert_eq!(app.surface.web_tape.day.borrow().tasks[&11].parent, Some(8));

        app.hub.post_about(SYSTEM, "done", "@ann delivered task 7 again", &About::of("ann", Some(7), Some("done.check"))).unwrap();
        let reopened = rows(&app);
        let expected_start = midnight - HOUR;
        assert_eq!(reopened.len(), 2);
        assert_eq!(reopened[0]["p"]["detail"]["from"], expected_start);
        assert!(reopened[0]["p"]["detail"].get("to").is_none());
        app.surface.web_tape.clear_range();
        app.surface.web_tape.set_midnight(midnight);
        assert_eq!(rows(&app), reopened);
        assert_eq!(app.surface.web_tape.day.borrow().tasks[&11].parent, Some(8));

        for (kind, step) in [("check", "check.pass"), ("review", "review.approve"), ("merge", "merge.ok")] {
            app.hub.post_about(SYSTEM, kind, "Second delivery", &About::of("ann", Some(7), Some(step))).unwrap();
        }
        let closed = rows(&app);
        assert_eq!(closed[0]["p"]["detail"]["outcome"], "merged");
        assert!(closed[0]["p"]["detail"]["to"].as_i64().unwrap() >= now);
        app.surface.web_tape.clear_range();
        app.surface.web_tape.set_midnight(midnight);
        assert_eq!(rows(&app), closed);
    }

    #[test]
    fn web_tape_updates_only_its_own_history_after_a_notice() {
        let mut app = super::super::super::tests::app();
        app.hub.write(|s| s.add_task(7, "Report", "ann", None, None)).unwrap();
        app.hub.post_about(SYSTEM, "claim", "@ann claimed task 7", &About::of("ann", Some(7), None)).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let tern = app.tape().to_json();
        assert_eq!(app.surface.web_tape.day.borrow().through, None);
        app.surface.browser = true;
        app.tape = true;
        drop(app.view()); // Validate the history node in the Web frame's registry.
        let read = |app: &App| app.web_tape_history(now).to_json();
        let first = read(&app);
        let start = first["p"]["start"].as_i64().unwrap();
        assert!((now - 24 * HOUR..now - 24 * HOUR + 1_000).contains(&start));
        assert_eq!(first["c"][0]["p"]["detail"]["title"], "Report");
        assert!(first["p"].get("detail").is_none());
        assert_eq!(read(&app), first);
        app.on_msg(Msg::TapeStory(7));
        assert_eq!(read(&app)["p"]["detail"]["stages"][0]["count"], 1);
        app.hub.post_about(SYSTEM, "drop", "@ann dropped task 7", &About::of("ann", Some(7), Some("drop.drop"))).unwrap();
        let second = read(&app);
        assert_eq!(second["c"][0]["p"]["detail"]["outcome"], "dropped");
        assert_eq!(second["p"]["detail"]["stages"][0]["count"], 1);
        assert_eq!(read(&app), second);
        assert!(!tern.to_string().contains("history"));
    }

    #[test]
    fn web_tape_checks_browser_midnight_and_resets_on_day_change() {
        let now = chrono::Utc::now().timestamp_millis();
        assert_eq!(valid_midnight(now - 25 * HOUR, now), Some(now - 25 * HOUR));
        assert_eq!(valid_midnight(now - 30 * HOUR, now), None);
        assert_eq!(valid_midnight(now + 1, now), None);
        let mut history = History::default();
        assert_eq!(history.midnight, None);
        history.set_midnight(now - HOUR);
        assert_eq!(history.midnight, Some(now - HOUR));
        history.day.get_mut().through = Some(7);
        history.set_midnight(now - HOUR);
        assert_eq!(history.day.get_mut().through, Some(7));
        history.set_midnight(now - 30 * HOUR);
        assert_eq!(history.midnight, None);
        assert_eq!(history.day.get_mut().through, None);
    }

    #[test]
    fn web_tape_folds_returns_and_terminal_events_into_one_task() {
        let mut day = Day::default();
        let mut event = |task, at, kind: &str, step: &str, actor: &str, no_commit| {
            day.fold(TapeNotice {
                task,
                at,
                kind: kind.into(),
                step: step.into(),
                actor: actor.into(),
                no_commit,
                reviewer: String::new(),
                title: "Report".into(),
                parent: None,
                has_parts: false,
                body: "Verdict\n- checked: tests\n- First finding\n- Other finding".into(),
            })
        };
        event(1, 10, "claim", "", "ann", false);
        event(1, 20, "done", "done.check", "ann", false);
        event(1, 30, "check", "check.back", "ann", false);
        event(1, 40, "done", "done.review", "ann", false);
        event(1, 50, "review", "review.back", "bob", false);
        event(1, 70, "done", "done.review", "ann", false);
        event(1, 80, "review", "review.approve", "bob", false);
        event(4, 65, "claim", "", "ann", false);
        event(4, 70, "done", "done.review", "ann", false);
        event(4, 80, "review", "review.approve", "bob", false);
        event(1, 85, "check", "check.carry", "ann", false);
        event(1, 90, "merge", "merge.ok", "ann", false);
        event(2, 20, "claim", "", "bob", true);
        event(2, 30, "done", "done.review", "bob", true);
        event(2, 40, "review", "review.approve", "ann", true);
        event(3, 20, "claim", "", "ann", false);
        event(3, 30, "drop", "drop.drop", "ann", false);
        let a = &day.tasks[&1];
        assert_eq!((a.start, a.end, a.outcome), (Some(10), Some(90), Some("merged")));
        assert_eq!(a.stages.each_ref().map(|s| (s.count, s.millis)), [(3, 40), (1, 10), (2, 20), (1, 10)]);
        assert_eq!(
            a.periods.iter().map(|p| (p.from, p.to, p.result)).collect::<Vec<_>>(),
            [
                (10, Some(20), None),
                (20, Some(30), Some("check-back")),
                (30, Some(40), None),
                (40, Some(50), Some("review-back")),
                (50, Some(70), None),
                (70, Some(80), Some("approved")),
                (80, Some(90), Some("merged")),
            ],
        );
        assert!(a.marks.iter().any(|m| m.at == 30 && m.kind == "check-back"));
        assert!(a.marks.iter().any(|m| m.at == 50 && m.actor == "bob" && m.kind == "review-back" && m.finding == "First finding"));
        assert_eq!(day.tasks[&2].outcome, Some("approved"));
        assert_eq!(day.tasks[&3].outcome, Some("dropped"));
        assert_eq!((day.tasks[&4].end, day.tasks[&4].outcome), (Some(90), Some("merged")));
    }
}
