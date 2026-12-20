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
    day: std::cell::RefCell<Day>,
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
}

impl History {
    pub(super) fn set_midnight(&mut self, at: i64) {
        let now = chrono::Utc::now().timestamp_millis();
        let midnight = valid_midnight(at, now);
        if self.midnight != midnight {
            self.midnight = midnight;
            self.selected = None;
            *self.day.get_mut() = Day::default();
        }
    }

    pub(super) fn select(&mut self, id: i64) {
        self.selected = self.day.get_mut().tasks.get(&id).and_then(|task| task.start.map(|_| id));
    }

    pub(super) fn clear_range(&mut self) {
        *self = Self::default();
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
    pub(super) fn web_task_tape(&self) -> Node<Msg> {
        let number = |a: &tern_sdk::wire::Action| a.value.as_ref().and_then(serde_json::Value::as_i64).unwrap_or_default();
        let members = ui::col().key("members").children(self.agents.iter().filter(|a| !a.removed).map(|a| self.member_avatar(&a.name).key(&a.name)));
        let tape = ui::col()
            .key("tape")
            .role("collab.view.tape")
            .prop("detail", "task-timeline")
            .child(self.web_tape_history(chrono::Utc::now().timestamp_millis()))
            .child(members)
            .on_action_with("range", move |a| Msg::TapeMidnight(number(a)))
            .on_action_with("story", move |a| Msg::TapeStory(number(a)))
            .on_action("fleet.tape", Msg::Tape(false));
        ui::overlay().key("tape").role("collab.view.overlay.tape").size(ui::OverlaySize::Full).prop("modal", true).child(tape).into()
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
        {
            node = node.prop(
                "detail",
                Story {
                    task: id,
                    stages: &task.stages,
                    marks: &task.marks,
                    active_stage: task.active.map(|(stage, _)| stage.index()),
                    stage_since: task.active.map(|(_, since)| since),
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
