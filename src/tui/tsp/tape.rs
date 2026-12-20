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

//! The Work Tape: its lanes and spans, a member's tool calls and a task's
//! steps.

use super::*;

/// A lane of the Work Tape: its ref (a member's name, "task N"), the name
/// it shows, whether a member's, its state as tern's lanes have it, what
/// its row says beside the name, and its spans, oldest first.
pub(in crate::tui) struct TapeLane {
    pub(in crate::tui) key: String,
    pub(in crate::tui) name: String,
    pub(in crate::tui) member: bool,
    pub(in crate::tui) status: &'static str,
    pub(in crate::tui) meta: String,
    pub(in crate::tui) spans: Vec<TapeSpan>,
}

/// A span of a lane: from `t0` to `t1` (ms since the epoch; open while it
/// runs), "run", "ok" or "err", its label; a call's tool and the file it
/// read or edited.
pub(in crate::tui) struct TapeSpan {
    pub(in crate::tui) key: usize,
    pub(in crate::tui) t0: u64,
    pub(in crate::tui) t1: Option<u64>,
    pub(in crate::tui) state: &'static str,
    pub(in crate::tui) label: String,
    pub(in crate::tui) tool: Option<String>,
    pub(in crate::tui) file: Option<String>,
}

/// A task's way to the main checkout on the Tape: its owner, its stages
/// (label, start, end once over, failed), and how it ended.
#[derive(Debug, Default, PartialEq)]
pub(in crate::tui) struct TaskLane {
    pub(super) id: i64,
    pub(super) owner: String,
    pub(super) stages: Vec<(String, i64, Option<i64>, bool)>,
    pub(super) merged: bool,
    dropped: bool,
}

impl TaskLane {
    /// Ends the stage it is in, named again when `label` says how it went.
    fn end(&mut self, at: i64, failed: bool, label: Option<String>) {
        if let Some(s) = self.stages.last_mut().filter(|s| s.2.is_none()) {
            s.2 = Some(at);
            s.3 = failed;
            if let Some(l) = label {
                s.0 = l;
            }
        }
    }

    fn begin(&mut self, label: String, at: i64) {
        self.stages.push((label, at, None, false));
    }
}

/// The tasks' lanes from collab's notices, oldest first: the owner works
/// (claim, or a send-back, to done), the check runs (done to its result),
/// the reviewer reads (check to approval), the branch waits (approval to
/// its merge). A failed check or a send-back fails its stage. Whose, which
/// task and which step each is, is read from what it is about; from its
/// text when it is from before collab kept that.
pub(super) fn task_lanes(flow: &[(String, String, i64, crate::runtime::hub::About)]) -> Vec<TaskLane> {
    let mut lanes: Vec<TaskLane> = Vec::new();
    let first = |body: &str, about: &crate::runtime::hub::About| {
        about.actor.clone().unwrap_or_else(|| body.split_whitespace().next().unwrap_or_default().trim_start_matches('@').to_owned())
    };
    for (kind, body, at, about) in flow {
        let at = *at;
        let step = about.step.as_deref().unwrap_or_else(|| step_said(kind, body));
        if kind == "merge" {
            // the owner's approved tasks are what its branch brought; a merge
            // that failed brought none
            if step != "merge.ok" {
                continue;
            }
            let Some(owner) = about.actor.as_deref().or_else(|| body.strip_prefix("merged collab/").and_then(|r| r.split(' ').next())) else { continue };
            for l in lanes.iter_mut().filter(|l| l.owner == owner && l.stages.last().is_some_and(|s| s.2.is_none() && s.0 == "waits for merge")) {
                l.end(at, false, Some("merged".into()));
                l.merged = true;
            }
            continue;
        }
        let Some(id) = about.task.or_else(|| {
            body.lines()
                .next()
                .and_then(|l| l.split_once(" task "))
                .and_then(|(_, r)| r[..r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len())].parse().ok())
        }) else {
            continue;
        };
        let ix = match lanes.iter().position(|l| l.id == id) {
            Some(ix) => ix,
            None => {
                lanes.push(TaskLane { id, ..Default::default() });
                lanes.len() - 1
            }
        };
        let l = &mut lanes[ix];
        match step {
            "claim" => {
                l.owner = first(body, about);
                l.begin(format!("@{} works on it", l.owner), at);
            }
            // a check runs first; with none its reviewer reads it now; alone,
            // it is approved
            "done.check" | "done.review" | "done.alone" => {
                l.owner = first(body, about);
                l.end(at, false, None);
                l.begin(
                    if step == "done.check" {
                        "check"
                    } else if step == "done.review" {
                        "review"
                    } else {
                        "waits for merge"
                    }
                    .into(),
                    at,
                );
            }
            // a rebase's check: the approval holds
            "check.carry" => {
                l.end(at, false, None);
                l.begin("waits for merge".into(), at);
            }
            // its reviewer reads it now; alone, it is approved. A check whose
            // stage is over (an alone done from before steps) changes none
            "check.pass" | "check.alone" => {
                if l.stages.last().is_some_and(|s| s.2.is_none() && s.0 == "check") {
                    l.end(at, false, None);
                    l.begin(if step == "check.pass" { "review" } else { "waits for merge" }.into(), at);
                }
            }
            "check.fail" | "check.back" => {
                l.end(at, true, Some("check failed".into()));
                l.begin(format!("@{} fixes it", l.owner), at);
            }
            "review.approve" => {
                l.end(at, false, Some(format!("@{} approved it", first(body, about))));
                l.begin("waits for merge".into(), at);
            }
            "review.back" => {
                // collab sends back a failed check
                let by = first(body, about);
                let label = if by == crate::runtime::hub::SYSTEM { "check failed".to_owned() } else { format!("@{by} sent it back") };
                l.end(at, true, Some(label));
                l.begin(format!("@{} fixes it", l.owner), at);
            }
            "drop.drop" | "drop.give" => {
                l.end(at, true, None);
                l.dropped = step == "drop.drop";
            }
            // a review handed to another member is still in review
            _ => {}
        }
    }
    lanes
}

/// A flow notice's step from its text, for one from before collab kept it.
fn step_said(kind: &str, body: &str) -> &'static str {
    match kind {
        "claim" => "claim",
        "merge" if body.starts_with("merged ") => "merge.ok",
        "merge" => "merge.fail",
        "done" => {
            // What collab says comes after the member's note, "(…); @bob
            // reviews it", which may itself say "@x reviews it"; with no
            // note its first "; " is collab's, as one done again goes on
            // "(it was approved at x; only …)"
            let said = body.split("\n- accept:").next().unwrap_or_default();
            let said = said.rsplit_once("); ").or_else(|| said.split_once("; ")).map_or("", |(_, s)| s);
            match said {
                s if s.starts_with('@') && s.contains(" reviews it once its check passes") => "done.check",
                s if s.starts_with('@') && s.contains(" reviews it") => "done.review",
                _ => "done.alone",
            }
        }
        "check" if body.starts_with('✓') && body.contains("approval carries over") => "check.carry",
        "check" if body.starts_with('✓') => "check.pass",
        "check" => "check.fail",
        "review" if body.contains(" approved task ") => "review.approve",
        "review" => "review.back",
        _ if body.contains(" dropped task ") => "drop.drop",
        _ => "drop.give",
    }
}

impl App {
    /// tern's Work Tape over the whole view, its lanes `tape_lanes`'.
    pub(super) fn tape(&self) -> Node<Msg> {
        let (start, now, lanes) = self.tape_lanes();
        let lanes = lanes.into_iter().map(|l| -> Node<Msg> {
            let spans = l.spans.into_iter().map(|s| -> Node<Msg> {
                let mut span =
                    ui::row().key(s.key).role(screen_role!(self.surface.browser, "tape.span")).prop("t0", s.t0).prop("state", s.state).prop("label", s.label);
                // the tool colors its category; a file it read or edited is a door
                if let Some(tool) = s.tool {
                    span = span.prop("tool", tool);
                }
                if let Some(file) = s.file {
                    span = span.prop("target", serde_json::json!({ "kind": "file", "value": file }));
                }
                if let Some(t1) = s.t1 {
                    span = span.prop("t1", t1);
                }
                span.into()
            });
            let mut lane = ui::col()
                .key(l.key.clone())
                .role(screen_role!(self.surface.browser, "tape.lane"))
                .prop("ref", l.key)
                .prop("name", l.name)
                .prop("kind", if l.member { "agent" } else { "job" })
                .prop("status", l.status);
            if !l.meta.is_empty() {
                lane = lane.prop("meta", l.meta);
            }
            lane.children(spans).into()
        });
        let value = |a: &tern_sdk::wire::Action| a.value.as_ref().and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let mut tape = ui::col()
            .key("tape")
            .role(screen_role!(self.surface.browser, "tape"))
            .prop("start", start)
            .prop("now", now)
            .prop("follow", true)
            .children(lanes)
            .on_action_with("fleet.tape", move |a| Msg::Tape(value(a) == "on"))
            .on_action_with("tray.thread", move |a| Msg::Thread(value(a)))
            .on_action_with("tray.retry", move |a| Msg::TrayAction(TrayAction::Retry, value(a)));
        if self.surface.browser {
            let number = |a: &tern_sdk::wire::Action| a.value.as_ref().and_then(serde_json::Value::as_i64).unwrap_or_default();
            tape = tape.on_action_with("range", move |a| Msg::TapeMidnight(number(a))).on_action_with("story", move |a| Msg::TapeStory(number(a)));
            // The old Web renderer does not read task history. Do not build both payloads for it.
            if self.surface.web_tape.requested {
                tape = tape.child(self.web_tape_history(now as i64));
            }
        }
        ui::overlay().key("tape").role(screen_role!(self.surface.browser, "overlay.tape")).size(ui::OverlaySize::Full).prop("modal", true).child(tape).into()
    }

    /// The Work Tape's lanes, from its start to now (ms since the epoch):
    /// a lane per member, a span per tool call it made, from when it began
    /// to when it ended (open while it runs), with its line as the label;
    /// under them a lane per task the group moved, its stages from
    /// collab's notices.
    pub(in crate::tui) fn tape_lanes(&self) -> (u64, u64, Vec<TapeLane>) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        let ms = |since: Instant| now.saturating_sub(since.elapsed().as_millis() as u64);
        let mut start = now;
        // each member's calls, and the permissions it waited on, in one pass
        // over the stream, its latest only
        let mut calls: Vec<Vec<usize>> = vec![Vec::new(); self.agents.len()];
        for (n, e) in self.entries.iter().enumerate().rev() {
            if let (Kind::Tool(_) | Kind::Ask(_), Some(i)) = (e.kind, e.agent)
                && calls.get(i).is_some_and(|c| c.len() < TAPE_SPANS)
            {
                calls[i].push(n);
            }
        }
        let mut lanes: Vec<TapeLane> = Vec::new();
        for (i, a, failure) in self.urgent_members() {
            let mut spans: Vec<TapeSpan> = Vec::new();
            for &n in calls[i].iter().rev() {
                let e = &self.entries[n];
                let t0 = ms(e.remote_start.unwrap_or(e.since));
                start = start.min(t0);
                // a permission it waited on: open while it waits, red once denied
                let state = match e.kind {
                    Kind::Tool(ToolState::Running) | Kind::Ask(AskState::Pending) => "run",
                    Kind::Tool(ToolState::Failed) | Kind::Ask(AskState::Denied | AskState::Withdrawn) => "err",
                    _ => "ok",
                };
                let line = tool_line(&e.text);
                let ask = matches!(e.kind, Kind::Ask(_));
                let (label, tool) = if ask {
                    let mut label = cut(e.text.trim_end_matches('\n'), 74);
                    if let Some(i) = label.find('\n') {
                        label.replace_range(i..i + 1, ": ");
                    }
                    (format!("asks: {label}"), "ask".to_owned())
                } else if e.kind == Kind::Tool(ToolState::Interrupted) {
                    // Tape has no cancelled state; use a closed span without adding a failure.
                    (format!("{} · interrupted", cut(&e.text, 66)), line.name.to_lowercase())
                } else {
                    (cut(&e.text, 80), line.name.to_lowercase())
                };
                let file = (!ask && matches!(line.name, "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit") && !line.target.is_empty())
                    .then(|| line.target.to_owned());
                // Tern treats an end equal to the start as open. Give a
                // finished span at least one millisecond of display width.
                let t1 = if state == "run" { None } else { Some(t0 + e.took.map_or(1, |took| (took.as_millis() as u64).max(1))) };
                spans.push(TapeSpan { key: n, t0, t1, state, label, tool: Some(tool), file });
            }
            // its spend beside its name, as omp's lanes have it
            let meta = self.member_usage(a).map_or_else(String::new, super::super::MemberUsage::compact);
            lanes.push(TapeLane { key: a.name.clone(), name: format!("@{}", a.name), member: true, status: tray_status(a, failure.is_some()).0, meta, spans });
        }
        // a lane per task the group moved since the stream began: where its
        // time went, at work, in its check, in review, waiting for its merge
        let began = self.entries.first().map_or(now, |e| ms(e.since)) as i64;
        // read again only when a message was written since
        let mut kept = self.surface.flow_lanes.borrow_mut();
        let next = self.hub.next_msg();
        if kept.0 != next {
            let mut flow = Vec::new();
            if self.hub.flow(TAPE_FLOW, &mut flow).is_ok() {
                kept.1 = task_lanes(&flow);
                kept.1.sort_by_key(|l| l.id);
                kept.0 = next;
            }
        }
        let tasks: Vec<&TaskLane> = kept.1.iter().filter(|l| l.stages.iter().any(|s| s.2.is_none_or(|t1| t1 >= began))).collect();
        for l in &tasks[tasks.len().saturating_sub(TAPE_TASKS)..] {
            let mut spans: Vec<TapeSpan> = Vec::new();
            // what began before the stream is drawn from its start, so an old
            // claim does not squeeze every lane; what ended before is not
            for (n, (label, t0, t1, failed)) in l.stages.iter().enumerate().filter(|(_, (_, _, t1, _))| t1.is_none_or(|t1| t1 >= began)) {
                let t0 = (*t0).max(began);
                start = start.min(t0 as u64);
                let state = match (t1, failed) {
                    (None, _) => "run",
                    (_, true) => "err",
                    _ => "ok",
                };
                spans.push(TapeSpan { key: n, t0: t0 as u64, t1: t1.map(|t| t as u64), state, label: label.clone(), tool: None, file: None });
            }
            let status = match l.stages.last() {
                Some((_, _, None, _)) => "running",
                _ if l.merged => "done",
                _ if l.dropped => "stopped",
                _ => "queued",
            };
            // a lane whose claim is older than the notices read has no owner yet
            let owner = if l.owner.is_empty() { String::new() } else { format!("@{} · ", l.owner) };
            let meta = format!("{owner}{}", self.titles.get(&l.id).map_or(String::new(), |t| cut(t, 48)));
            let key = format!("task {}", l.id);
            lanes.push(TapeLane { key: key.clone(), name: key, member: false, status, meta: meta.trim_end_matches(" · ").to_owned(), spans });
        }
        (start, now, lanes)
    }
}
