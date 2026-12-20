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

use super::*;
use crate::store::TapeNotice;
use std::collections::BTreeMap;

const HOUR: i64 = 3_600_000;

#[derive(Default)]
pub(super) struct History {
    midnight: Option<i64>,
    selected: Option<i64>,
    steps: bool,
    pub(super) task_target: Option<i64>,
    pub(super) question_target: Option<i64>,
    day: std::cell::RefCell<Day>,
    clock: std::cell::OnceCell<(Instant, i64)>,
    post_times: std::cell::RefCell<BTreeMap<i64, Option<i64>>>,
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

#[derive(Clone, Copy, PartialEq)]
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
    marks: &'a [Mark],
    #[serde(skip_serializing_if = "Option::is_none")]
    active_stage: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stage_since: Option<i64>,
    parts: Vec<i64>,
    step_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    steps: Vec<(&'a str, &'a str)>,
}

impl History {
    fn timestamp(&self, at: Instant) -> i64 {
        // Keep the conversion stable across frames; sampling the two clocks
        // separately on each draw would change a settled node by a millisecond.
        let &(base, utc) = self.clock.get_or_init(|| (Instant::now(), chrono::Utc::now().timestamp_millis()));
        utc + at.saturating_duration_since(base).as_millis() as i64 - base.saturating_duration_since(at).as_millis() as i64
    }

    pub(super) fn set_midnight(&mut self, at: i64) {
        let now = chrono::Utc::now().timestamp_millis();
        let midnight = valid_midnight(at, now);
        if self.midnight != midnight {
            self.midnight = midnight;
            self.selected = None;
            self.steps = false;
            *self.day.get_mut() = Day::default();
        }
    }

    pub(super) fn select(&mut self, id: i64) {
        self.selected = self.day.get_mut().tasks.get(&id).and_then(|task| task.start.map(|_| id));
        self.steps = false;
    }

    pub(super) fn show_steps(&mut self, id: i64) {
        if self.selected == Some(id) {
            self.steps = !self.steps;
        }
    }

    pub(super) fn clear_range(&mut self) {
        self.midnight = None;
        self.selected = None;
        self.steps = false;
        *self.day.get_mut() = Day::default();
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
        let kind = match notice.step.as_str() {
            "done.check" | "done.review" | "done.alone" => "done",
            "check.back" | "check.fail" => "check-back",
            "review.back" => "review-back",
            "review.approve" => "approved",
            "merge.ok" => "merged",
            "drop.drop" => "dropped",
            _ => return,
        };
        let finding = if kind == "review-back" {
            super::super::secrets::mask(
                notice
                    .body
                    .lines()
                    .find_map(|line| line.strip_prefix("- ").filter(|s| !s.starts_with("checked:") && !s.starts_with("nit:")))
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
        }
        if let Some(stage) = to {
            self.stages[stage.index()].count += 1;
            self.active = Some((stage, at));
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
            .on_action_with("story", move |a| Msg::TapeStory(number(a)))
            .on_action_with("steps", move |a| Msg::TapeSteps(number(a)))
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
        if let Some(id) = history.selected
            && let Some(task) = day.tasks.get(&id)
            && let Some(from) = task.start
        {
            let mut parts = Vec::new();
            if task.has_parts {
                self.hub.try_read(|s| s.all_parts(id, &mut parts));
            }
            let mut step_count = 0;
            let mut steps = Vec::new();
            for e in self.entries.iter().filter(|e| e.who == task.owner && matches!(e.kind, Kind::Tool(_))) {
                let at = now.saturating_sub(e.remote_start.unwrap_or(e.since).elapsed().as_millis() as i64);
                if (from..=task.end.unwrap_or(now)).contains(&at) {
                    step_count += 1;
                    if history.steps {
                        steps.push((e.at.as_str(), e.text.lines().next().unwrap_or_default()));
                    }
                }
            }
            node = node.prop(
                "detail",
                Story {
                    task: id,
                    stages: &task.stages,
                    marks: &task.marks,
                    active_stage: task.active.map(|(stage, _)| stage.index()),
                    stage_since: task.active.map(|(_, since)| since),
                    parts: parts.into_iter().map(|part| part.id).collect(),
                    step_count,
                    steps,
                },
            );
        }
        node.into()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::hub::{About, SYSTEM};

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
        assert_eq!(story(&app)["stepCount"], 0);
        assert!(story(&app).get("steps").is_none());
        app.entry("bob", None, Kind::Tool(ToolState::Ok), "Not Alice's step".into(), String::new());
        app.entry("alice", Some(0), Kind::Tool(ToolState::Failed), "Read report".into(), String::new());
        assert_eq!(story(&app)["stepCount"], 1);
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
        app.surface.web_tape.select(7);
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
        assert!(a.marks.iter().any(|m| m.at == 30 && m.kind == "check-back"));
        assert!(a.marks.iter().any(|m| m.at == 50 && m.actor == "bob" && m.kind == "review-back" && m.finding == "First finding"));
        assert_eq!(day.tasks[&2].outcome, Some("approved"));
        assert_eq!(day.tasks[&3].outcome, Some("dropped"));
        assert_eq!((day.tasks[&4].end, day.tasks[&4].outcome), (Some(90), Some("merged")));
    }
}
