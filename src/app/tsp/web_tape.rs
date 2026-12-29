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
    pub(super) question_target: Option<i64>,
    day: std::cell::RefCell<Day>,
    clock: std::cell::OnceCell<(Instant, i64)>,
    post_times: std::cell::RefCell<BTreeMap<i64, Option<i64>>>,
    activity: activity::Activity,
}

#[derive(Default)]
pub(super) struct Selection {
    detail: Option<Selected>,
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

    pub(super) fn has_range(&self) -> bool {
        self.midnight.is_some()
    }

    pub(super) fn clear_range(&mut self) {
        self.midnight = None;
        *self.day.get_mut() = Day::default();
    }
}

impl State {
    pub(in crate::app) fn tape_turn_ended(&mut self, who: &str, from: Instant, to: Instant) {
        let history = &mut self.web_tape;
        history.activity.ended(who, history.timestamp(from), history.timestamp(to));
    }

    pub(in crate::app) fn tape_restored_through(&mut self, serial: u64) {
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
            ("drop", "drop.drop" | crate::store::DROP_QUICK) => task.finish(at, "dropped"),
            ("drop", "drop.give" | "drop.reopen") => task.finish(at, "released"),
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
            "drop.drop" | crate::store::DROP_QUICK => "dropped",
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
                && let Some((author, _, _)) = self.hub.try_read(|s| s.message_at(post)).and_then(Result::ok).flatten()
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

    pub(super) fn task_now(&self, task: &crate::store::PanelTask, measurements: &[crate::store::Measured], board: &str) -> Option<serde_json::Value> {
        let owner = task.owner.as_deref()?;
        let from = task.state_since? * 1000;
        let only_task = board.lines().filter_map(board_item).filter(|(_, state, _)| state.strip_prefix('@') == Some(owner)).take(2).count() == 1;
        let history = &self.surface.web_tape;
        let mut steps = 0;
        let mut last = None;
        for entry in self.entries.iter().rev() {
            if entry.who != owner || !entry.about.task.map_or(only_task, |id| task.id == id) {
                continue;
            }
            let Some(at) = history.step_time(entry).filter(|at| *at >= from) else { continue };
            steps += 1;
            if last.is_none_or(|(_, time)| at > time) {
                last = Some((entry.text.lines().next().unwrap_or_default(), at));
            }
        }
        let total = |name| measurements.iter().find(|m| m.name == name).map(|m| m.values.iter().sum::<f64>() as u64);
        Some(serde_json::json!({"label":last.map(|(label, _)| super::super::secrets::mask(label)), "at":last.map(|(_, at)| at / 1000),
            "steps":steps,"requests":total("requests"),"input":total("tokens_input"),"output":total("tokens_output")}))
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
                "meta": self.usage_words(agent, super::super::MemberUsage::compact),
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
                    },
                )
                .child(
                    ui::col()
                        .key("task-steps")
                        .children(groups.iter().enumerate().filter(|(_, rows)| !rows.is_empty()).map(|(index, rows)| step_group(index, rows, selection))),
                );
        }
        node.into()
    }
}

#[cfg(test)]
mod tests;
