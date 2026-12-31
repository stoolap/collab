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

use super::*;
use crate::app::commands::task_criteria;
use crate::runtime::{
    hub::{PersonTaskChange, Posted, person_task_actions},
    worktree,
};
use crate::store::{PanelTask, PanelTaskDetail, PanelTaskEvent, PanelTaskStage as Stage, PanelTasks, PrWaits, changed_effort, task_effort};
use crate::text::secrets::{mask, mask_lines};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;

pub(in crate::app) mod search;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    List,
    Detail(i64),
    Back,
    New,
    Assign(i64),
    Member(i64, String),
    Review(i64, bool),
    Export(i64),
    Copy(i64),
    Tape(i64),
    Change(Change),
    SearchFocus,
    SearchEdit(usize, usize, String, usize),
    SearchClear,
    Ignore,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub(crate) struct Change {
    id: i64,
    request: String,
    #[serde(flatten)]
    mode: ChangeMode,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(tag = "mode", rename_all = "lowercase")]
enum ChangeMode {
    Edit { title: Option<Field>, accept: Option<Field> },
    Drop { reason: String },
    Reopen { reason: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
struct Field {
    base: String,
    value: String,
}

#[derive(Default)]
pub(in crate::app) struct Cache {
    list: Option<List>,
    detail: Option<(PanelTaskDetail, Value)>,
    detail_board: String,
    changes: VecDeque<(i64, String, Value)>,
    search: search::Search,
}

struct List {
    board: String,
    rows: Vec<Value>,
    finished: Vec<Value>,
    finished_today: i64,
}

fn history_verb(key: &str) -> Option<&'static str> {
    Some(match key {
        "task" => "added the task",
        "claim" => "claimed the task",
        "assign" | "assign.busy" => "was assigned the task",
        "done" => "finished the work",
        "done.review" => "sent it for review",
        "done.check" => "sent it for checks",
        "done.alone" => "finished it without a review",
        "done.refused" => "could not finish it",
        "check" => "reported a check",
        "check.pass" => "reported that the checks passed",
        "check.alone" => "passed the checks and approved it",
        "check.carry" => "kept the approval after a rebase",
        "check.fail" => "failed the checks",
        "check.back" => "sent it back after a failed check",
        "check.retry" => "started the checks again",
        "review" => "sent a review notice",
        "review.approve" => "approved it",
        "review.back" => "sent it back",
        "review.diff" => "updated the change for review",
        "review.hand" => "handed off the review",
        "merge" | "merge.ok" => "merged it",
        "merge.fail" => "could not merge it",
        "rebase.left" => "stopped the rebase",
        "task.edit" => "edited the title and acceptance criteria",
        "task.rename" => "edited the title",
        "task.accept" => "edited the acceptance criteria",
        "task.effort" => "changed the effort",
        "task.due" => "opened the scheduled task",
        "task.idle.wake" => "offered the task to idle members",
        "task.idle.advisor" => "asked the advisor about the idle task",
        "task.quick.taken" => "assigned it as a quick task",
        "task.quick.ordinary" => "sent it to ordinary review",
        "task.wait.set" => "set a wait",
        "task.wait.pr" => "updated the pull request wait",
        "task.wait.reply" => "recorded a reply and kept the wait",
        "task.wait.release" => "ended the wait",
        "parts.done" => "reported that all parts finished",
        "drop" | "drop.drop" | crate::store::DROP_QUICK => "dropped it",
        "drop.give" => "gave it back",
        "drop.reopen" => "reopened it",
        "plan" | "plan.review" | "plan.user" => "posted a plan",
        "plan.delegate" => "delegated plan approval",
        "plan.revoke" => "revoked plan approval",
        "plan.member" | "plan.approved" => "approved the plan",
        "plan.back" => "sent the plan back",
        "plan.cancelled" => "cancelled the plan",
        "metric" => "recorded a measurement",
        "budget" => "exceeded the task budget",
        "scratch" => "recorded the scratch directory",
        _ => return None,
    })
}

/// What an effort change did, and its level or levels: "default" is no level
/// of a task, so a first level and a removed one stand alone.
fn effort_words(change: &str) -> (&'static str, &str) {
    match change.split_once(" → ") {
        Some(("default", to)) => ("set", to),
        Some((from, "default")) => ("removed", from),
        _ => ("changed", change),
    }
}

fn history_row(event: &PanelTaskEvent, task: &PanelTaskDetail, human: &str) -> Value {
    let step = event.step.as_deref().unwrap_or(&event.kind);
    let mut row = json!({"id":event.id,"at":event.at,"actor":event.actor,"step":step});
    // A plan's step changes with its verdict, but its actor is still the author.
    let key = if event.kind == "plan" { "plan" } else { step };
    let actor = match event.kind.as_str() {
        "check" | "merge" | "scratch" => "collab",
        _ => event.actor.as_deref().unwrap_or("collab"),
    };
    let effort = event.body.as_deref().and_then(changed_effort).map(effort_words);
    if let (Some((did, levels)), "task.effort") = (effort, key) {
        row["sentence"] = json!(mask(&format!("{actor} {did} the effort")));
        row["detail"] = json!(levels);
    } else if let Some(verb) = history_verb(key) {
        let from = if key == "task" && task.source.is_some() { " from" } else { "" };
        row["sentence"] = json!(mask(&format!("{actor} {verb}{from}")));
    }
    let reference = match key {
        "task" => task.source.map(|id| format!("#{id}")),
        "plan" => Some(format!("#{}", event.id)),
        _ => event.sha.as_deref().filter(|sha| sha.bytes().all(|b| b.is_ascii_hexdigit())).map(|sha| sha[..sha.len().min(7)].to_owned()),
    };
    if let Some(reference) = reference {
        row["ref"] = json!(reference);
    }
    if let Some(body) = event.body.as_deref() {
        let own = event.actor.as_deref() == Some(human);
        let detail = match key {
            "task.edit" | "task.rename" | "task.accept" => {
                // a member's other words are in the stream; an effort change
                // is the first line of the rest
                let effort = effort.map(|(did, levels)| format!("Effort {did}: {levels}"));
                let before = 1 + usize::from(effort.is_some());
                let rest = body.splitn(before + 1, '\n').nth(before).filter(|_| own);
                let lines: Vec<&str> = effort.as_deref().into_iter().chain(rest).collect();
                (!lines.is_empty()).then(|| lines.join("\n"))
            }
            "drop.drop" | "drop.reopen" if own => {
                let verb = if key == "drop.drop" { "dropped" } else { "reopened" };
                body.lines().next().and_then(|line| line.strip_prefix(&format!("@{human} {verb} task {} ", task.task.id))).map(str::to_owned)
            }
            _ => None,
        };
        if let Some(detail) = detail {
            row["detail"] = json!(mask(&detail));
        }
    }
    row
}

impl Cache {
    pub(in crate::app) fn posted(&mut self, post: &Posted) {
        let task_changed = matches!(post.kind.as_str(), "task" | "claim" | "assign" | "done" | "check" | "review" | "merge" | "drop" | "leave");
        if self.detail.as_ref().is_some_and(|(detail, _)| {
            let Some(id) = post.about.task else { return false };
            id == detail.task.id || task_changed && (detail.parts.iter().any(|part| part.id == id) || added_part_of(post, id) == Some(detail.task.id))
        }) {
            self.detail = None;
        }
        if task_changed || matches!(post.kind.as_str(), "poll" | "plan" | "metric") {
            self.list = None;
        }
    }

    pub(in crate::app) fn clear(&mut self) {
        self.list = None;
        self.detail = None;
    }
}

// The built-in add_task notice places the parent before the title. Read it
// only for a new task, so no per-notice database lookup is needed.
fn added_part_of(post: &Posted, id: i64) -> Option<i64> {
    if post.kind != "task" || post.author != crate::runtime::hub::SYSTEM || !matches!(post.about.step.as_deref(), None | Some(crate::store::QUICK_TAKEN)) {
        return None;
    }
    let (_, rest) = post.body.split_once(' ')?;
    let rest = rest.strip_prefix("added task ").or_else(|| rest.strip_prefix("got quick task "))?;
    let (task, rest) = rest.split_once(" (part of ")?;
    (task.parse().ok() == Some(id)).then_some(())?;
    rest.split_once(')')?.0.parse().ok()
}

fn action_id(action: &tern_sdk::wire::Action) -> i64 {
    action.value.as_ref().and_then(Value::as_i64).unwrap_or_default()
}

impl App {
    pub(in crate::app) fn web_tasks_panel(&self, board: &str) -> Node<Msg> {
        let screen = &self.surface.screen;
        let mut cache = self.surface.web_tasks.borrow_mut();
        let mut body = ui::col()
            .key("tasks")
            .role("collab.view.tasks")
            .on_action_with("detail", |a| Msg::WebTask(Action::Detail(action_id(a))))
            .on_action("back", Msg::WebTask(Action::Back))
            .on_action("close", Msg::ClosePanel)
            .on_action("new", Msg::WebTask(Action::New))
            .on_action_with("assign", |a| Msg::WebTask(Action::Assign(action_id(a))))
            .on_action_with("approve", |a| Msg::WebTask(Action::Review(action_id(a), true)))
            .on_action_with("send-back", |a| Msg::WebTask(Action::Review(action_id(a), false)))
            .on_action_with("export", |a| Msg::WebTask(Action::Export(action_id(a))))
            .on_action_with("copy", |a| Msg::WebTask(Action::Copy(action_id(a))))
            .on_action_with("tape", |a| Msg::WebTask(Action::Tape(action_id(a))))
            .on_action("search-focus", Msg::WebTask(Action::SearchFocus))
            .on_action_with("change", |a| Msg::WebTask(a.value.as_ref().and_then(|v| Change::deserialize(v).ok()).map_or(Action::Ignore, Action::Change)));
        if let Some(id) = screen.task_detail {
            let pr_mode = self.hub.pr_main_flow();
            if cache.detail.as_ref().is_none_or(|(d, _)| d.task.id != id) || (pr_mode && cache.detail_board != board) {
                cache.detail = self
                    .hub
                    .try_read_board(|s, waits| (s.panel_task_detail(id, crate::rules::command_words).ok().flatten(), waits.clone()))
                    .and_then(|(detail, waits)| {
                        let detail = detail?;
                        let value = self.web_task_detail(&detail, &waits);
                        Some((detail, value))
                    });
                if pr_mode && cache.detail.is_some() {
                    board.clone_into(&mut cache.detail_board);
                }
            }
            body = body.prop("selected", id);
            if let Some((_, _, result)) = cache.changes.back().filter(|(task, _, _)| *task == id) {
                body = body.prop("changeResult", result);
            }
            if let Some((detail, value)) = cache.detail.as_ref() {
                let mut value = value.clone();
                if detail.task.status == "claimed" {
                    value["now"] = json!(self.task_now(&detail.task, &detail.measurements, board));
                }
                body = body.prop("detail", value);
                if screen.task_assign {
                    body = body.child(self.task_assign_picker(id));
                } else if let Some(plan) = self.waiting_task_plan(&detail.task)
                    && let Some(i) = self.entries.iter().rposition(|entry| entry.post == plan)
                {
                    body = body.child(self.task_plan_button(i));
                }
            }
        } else if let Some(state) = cache.search.props() {
            body = body.child(cache.search.field()).prop("searchState", state).prop("searchRows", &cache.search.rows);
            if cache.search.first {
                body = body.prop("searchFirst", true);
            }
        } else {
            body = body.child(cache.search.field());
            if cache.list.as_ref().is_none_or(|list| list.board != board)
                && let Some((Ok(list), waits)) = self.hub.try_read_board(|s, waits| (s.panel_tasks(FINISHED), waits.clone()))
            {
                cache.list = self
                    .hub
                    .measured(|metrics| {
                        let row = |task: &PanelTask| self.web_task_row(task, Some(&list), metrics, &waits);
                        List {
                            board: board.to_owned(),
                            rows: list.rows.iter().map(row).collect(),
                            finished: list.finished.iter().map(row).collect(),
                            finished_today: list.finished_today,
                        }
                    })
                    .ok();
            }
            if let Some(list) = cache.list.as_ref() {
                body = body.prop("rows", &list.rows).prop("finished", &list.finished).prop("finishedToday", list.finished_today);
            }
            let _ = self.open_task_rows(board); // plan_approval uses the same phase order as Tern.
            body = body
                .prop(
                    "polls",
                    board.lines().filter_map(poll_item).map(|(id, voted, question)| json!({"id":id,"voted":voted,"question":question})).collect::<Vec<_>>(),
                )
                .children(self.task_question_links(board))
                .children(self.plan_approval(board));
            body = body.children(
                self.entries
                    .iter()
                    .enumerate()
                    .filter(|(i, entry)| {
                        self.plan_waiting(*i) && !cache.list.as_ref().is_some_and(|list| list.rows.iter().any(|row| row["plan"].as_i64() == Some(entry.post)))
                    })
                    .map(|(i, _)| self.task_plan_button(i)),
            );
        }
        ui::overlay()
            .key("board")
            .side(ui::OverlaySide::Right)
            .size(ui::OverlaySize::Md)
            .prop("aria", "Tasks")
            .prop("actions", json!({"outside": "close"}))
            .on_action("close", Msg::ClosePanel)
            .child(body)
            .into()
    }

    fn task_plan_button(&self, i: usize) -> Node<Msg> {
        let entry = &self.entries[i];
        ui::button(format!("Review plan #{} · {}", entry.post, entry.who)).key(format!("plan-{}", entry.post)).on_click(Msg::Plan(i)).into()
    }

    fn waiting_task_plan(&self, task: &PanelTask) -> Option<i64> {
        self.entries
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, entry)| ((entry.about.task == Some(task.id) || task.waiting_plan == Some(entry.post)) && self.plan_waiting(i)).then_some(entry.post))
    }

    fn web_task_row(&self, task: &PanelTask, list: Option<&PanelTasks>, metrics: &[crate::store::Measured], waits: &PrWaits) -> Value {
        let assignee = |name: &str| json!({"name": name, "mark": self.member_mark(name)});
        let waiting_plan = self.waiting_task_plan(task);
        let needs_review = self.web_task_needs_review(task);
        let state = match task.status.as_str() {
            "claimed" => "work",
            "review" | "done" if task.checking => "check",
            "review" => "review",
            "done" if task.stages.contains_key(&Stage::Merged) => "merged",
            "done" if task.stages.contains_key(&Stage::Approved) => "approved",
            other => other,
        };
        let progress = list.and_then(|list| {
            let mut parts = list.rows.iter().filter(|part| part.parent == Some(task.id));
            let (done, total) = parts.by_ref().fold((0, 0), |(done, total), part| (done + usize::from(part.status == "done"), total + 1));
            (total != 0).then_some([done, total])
        });
        let note = crate::store::measured_of(metrics, task.id).iter().filter(|m| visible_metric(&m.name)).map(measure).collect::<Vec<_>>().join(" · ");
        let question = if task.held_reply.is_none() { task.question } else { None };
        let mut row = json!({ "id":task.id, "title":mask(&task.title), "parent":task.parent,
            "state":state, "since":task.state_since, "owner":task.owner.as_deref().map(assignee), "reviewer":task.reviewer.as_deref().map(assignee),
            "wait":task.waits_for, "question":question, "plan":waiting_plan, "needsYou":needs_review || waiting_plan.is_some() || question.is_some(),
            "sentBack":task.sent_back, "findings":task.findings, "progress":progress, "note":note, "effort":task.effort });
        if let Some(reply) = task.held_reply {
            row["heldReply"] = json!(reply);
            if let Some(author) = task.release_author.as_deref().filter(|name| self.agents.iter().any(|a| !a.removed && a.name == *name)) {
                row["releaseBy"] = json!(author);
            }
        }
        if let Some(wait) = waits.get(&task.id) {
            row["prWait"] = json!(wait.label);
        }
        row
    }

    fn web_task_detail(&self, detail: &PanelTaskDetail, waits: &PrWaits) -> Value {
        let task = &detail.task;
        let label = |stage| match stage {
            Stage::Added => "Added",
            Stage::InWork => "In work",
            Stage::Check => "Check",
            Stage::Review => "Review",
            Stage::Approved => "Approved",
            Stage::Merged => "Merged",
            Stage::Dropped => "Dropped",
        };
        let last = if task.status == "dropped" {
            Stage::Dropped
        } else if task.no_commit {
            Stage::Approved
        } else {
            Stage::Merged
        };
        let stages = [Stage::Added, Stage::InWork, Stage::Check, Stage::Review, last]
            .into_iter()
            .map(|stage| json!({"label":label(stage),"at":task.stages.get(&stage)}))
            .collect::<Vec<_>>();
        let mut actions = vec!["export", "copy"];
        if task.status == "open" && task.waits_for.is_none() && task.question.is_none() {
            actions.push("assign");
        }
        if self.web_task_needs_review(task) {
            actions.extend(["approve", "send-back"]);
        }
        actions.extend(person_task_actions(&task.status));
        let edit = actions.contains(&"edit");
        let edit_title = edit.then(|| mask(&task.title)).filter(|safe| safe == &task.title);
        let mut masked_lines = detail.accept.lines().map(str::to_owned).collect::<Vec<_>>();
        mask_lines(masked_lines.iter_mut());
        let edit_accept = (edit && detail.accept.lines().eq(masked_lines.iter().map(String::as_str))).then_some(detail.accept.as_str());
        let criteria = detail
            .accept
            .lines()
            .zip(masked_lines)
            // its effort has its own line
            .filter(|(line, _)| task_effort(line).is_none())
            .map(|(line, safe)| json!({"line":safe,"passed":detail.passed_commands.iter().any(|passed| passed == line)}))
            .collect::<Vec<_>>();
        let history = detail.history.iter().map(|event| history_row(event, detail, &self.opts.human)).collect::<Vec<_>>();
        let parts = detail.parts.iter().map(|part| self.web_task_row(part, None, &[], waits)).collect::<Vec<_>>();
        let measurements = detail.measurements.iter().filter(|m| visible_metric(&m.name)).map(measure).collect::<Vec<_>>();
        let branch =
            task.owner.as_ref().and_then(|owner| self.branches.get(owner).map(|(ahead, _)| json!({"name":worktree::branch(owner).to_string(),"ahead":ahead})));
        let owner_role = task.owner.as_deref().and_then(|owner| self.hub.role(owner)).map(|role| role.name());
        let mut value = json!({ "row":self.web_task_row(task,None,&detail.measurements,waits), "author":detail.author, "role":owner_role, "effortBy":detail.effort_by, "source":detail.source, "pr":detail.pr, "branch":branch,
            "commit":detail.commit, "note":detail.note.as_deref().map(mask), "handoff":detail.handoff.as_deref().map(mask),
            "added":task.stages.get(&Stage::Added), "stages":stages,"accept":criteria,"parts":parts,"history":history,
            "earlier":detail.earlier,"measurements":measurements,"actions":actions,"editTitle":edit_title,"editAccept":edit_accept });
        if let Some(wait) = waits.get(&task.id) {
            let url = self.pr(&wait.pr.to_string()).and_then(|pr| crate::app::screen_data::pr_url(&pr[2]));
            value["prWait"] = json!({"number":wait.pr,"url":url,"release":wait.closed || wait.commits.is_some(),"commits":wait.commits});
        }
        value
    }

    fn web_task_needs_review(&self, task: &PanelTask) -> bool {
        task.status == "review" && !task.checking && task.reviewer.as_deref().is_none_or(|name| name == self.opts.human)
    }

    fn task_assign_picker(&self, id: i64) -> Node<Msg> {
        let picks = self
            .agents
            .iter()
            .filter(|a| !a.removed)
            .map(|a| {
                let mut item = ui::PickerItem::new(&a.name, format!("@{}", a.name));
                item.mark = Some(self.member_mark(&a.name));
                item
            })
            .collect::<Vec<_>>();
        ui::picker()
            .key("assign")
            .title("Assign task")
            .noun("members")
            .preview(ui::PickerPreview::None)
            .items(picks)
            .on_select(move |name| Msg::WebTask(Action::Member(id, name.to_owned())))
            .on_action("close", Msg::WebTask(Action::Back))
            .into()
    }

    pub(super) fn web_task_action(&mut self, action: Action, fx: &mut Effect, focus_editor: &mut bool) {
        if !self.surface.browser {
            return;
        }
        let selected = self.surface.task_detail;
        let open = matches!(self.panel, Some((Panel::Tasks, _)));
        match action {
            Action::SearchFocus if open && selected.is_none() => {
                let search = &mut self.surface.web_tasks.get_mut().search;
                search.keys = true;
                search.first = false;
                fx.caret = Some(search::FIELD);
            }
            Action::SearchEdit(from, to, text, cursor) if open && selected.is_none() => {
                let search = &mut self.surface.web_tasks.get_mut().search;
                search.keys = true;
                search.first = false;
                let old = search.edit.text().to_owned();
                search.edit.edit(from, to, &text.replace(['\n', '\r', '\t'], " "), cursor);
                if old != search.edit.text() {
                    self.start_task_search();
                }
            }
            Action::SearchClear if open && selected.is_none() => {
                let search = &mut self.surface.web_tasks.get_mut().search;
                search.keys = true;
                search.first = false;
                search.edit.clear();
                self.start_task_search();
                fx.caret = Some(search::FIELD);
            }
            Action::List => {
                self.tape = false;
                self.surface.task_detail = None;
                self.surface.task_assign = false;
                self.panel = Some((Panel::Tasks, 0));
            }
            Action::Detail(id) if id > 0 && self.hub.try_read(|s| s.task(id).is_ok_and(|r| r.is_some())) == Some(true) => {
                let search = &mut self.surface.web_tasks.get_mut().search;
                search.keys = false;
                search.first = false;
                self.tape = false;
                self.surface.task_detail = Some(id);
                self.surface.task_assign = false;
                self.panel = Some((Panel::Tasks, 0));
            }
            Action::Back if open => {
                if self.surface.task_assign {
                    self.surface.task_assign = false;
                } else {
                    self.surface.task_detail = None;
                }
            }
            Action::New if open && selected.is_none() && !self.secret_window() => {
                self.panel = None;
                if !self.input.text().starts_with("/task ") {
                    self.input.set(format!("/task {}", self.input.text()));
                }
                *focus_editor = true;
            }
            _ if !open || selected.is_none() => {}
            Action::Assign(id) if selected == Some(id) => self.surface.task_assign = true,
            Action::Member(id, name) if selected == Some(id) && self.surface.task_assign && self.agents.iter().any(|a| a.name == name && !a.removed) => {
                self.surface.task_assign = false;
                self.assign(&format!("{id} @{name}"));
            }
            Action::Review(id, ok) if selected == Some(id) => {
                let allowed = self.surface.web_tasks.borrow().detail.as_ref().is_some_and(|(d, _)| self.web_task_needs_review(&d.task));
                if allowed {
                    self.start_task_verdict(id, if ok { "ok" } else { "back" });
                    *focus_editor = true;
                }
            }
            Action::Export(id) if selected == Some(id) => self.submit(&format!("/export {id}")),
            Action::Copy(id) if selected == Some(id) => fx.copy = Some(self.copy(id.to_string())),
            Action::Tape(id) if selected == Some(id) => {
                self.panel = None;
                self.tape = true;
                self.surface.tape_story.task(selected);
            }
            Action::Change(change) if selected == Some(change.id) => self.web_task_change(change),
            _ => {}
        }
    }

    fn web_task_change(&mut self, change: Change) {
        let Change { id, request, mode } = change;
        if request.is_empty() || request.len() > 64 {
            return;
        }
        let changes = &mut self.surface.web_tasks.get_mut().changes;
        if let Some(index) = changes.iter().position(|(task, req, _)| *task == id && req == &request)
            && let Some(receipt) = changes.remove(index)
        {
            changes.push_back(receipt);
            return;
        }
        let result = match &mode {
            ChangeMode::Edit { title, accept } => {
                let criteria = accept.as_ref().map(|field| task_criteria(&field.value));
                let edit = PersonTaskChange::Edit { title: title.as_ref().map(|field| field.value.trim()), accept: criteria.as_deref() };
                self.apply_person_task_change(id, edit, (title.as_ref().map(|f| f.base.as_str()), accept.as_ref().map(|f| f.base.as_str())))
            }
            ChangeMode::Drop { reason } => self.apply_person_task_change(id, PersonTaskChange::Drop(reason), (None, None)),
            ChangeMode::Reopen { reason } => self.apply_person_task_change(id, PersonTaskChange::Reopen(reason), (None, None)),
        };
        let (ok, text) = match result {
            Ok(Ok(text)) => (true, text),
            Ok(Err(text)) => (false, text),
            Err(e) => (false, format!("Could not change task {id}: {e}")),
        };
        let cache = self.surface.web_tasks.get_mut();
        if ok {
            cache.clear();
        }
        if cache.changes.len() == 16 {
            cache.changes.pop_front();
        }
        cache.changes.push_back((id, request.clone(), json!({"id":id,"request":request,"ok":ok,"text":mask(&text)})));
    }

    pub(in crate::app) fn web_tasks_back(&mut self) -> bool {
        if self.surface.browser && matches!(self.panel, Some((Panel::Tasks, _))) && self.surface.task_detail.is_some() {
            if self.surface.task_assign {
                self.surface.task_assign = false;
            } else {
                self.surface.task_detail = None;
            }
            return true;
        }
        false
    }
}

fn visible_metric(name: &str) -> bool {
    name != "group cost" && !crate::app::screen_data::TASK_USAGE_METRICS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{SYSTEM, tests};
    use crate::store::About;

    #[test]
    fn quick_assignment_keeps_the_parent_in_task_history() {
        let post = Posted {
            id: 1,
            author: SYSTEM.into(),
            kind: "task".into(),
            body: "@cedar got quick task 9 (part of 3): Add a label".into(),
            mentions: vec!["cedar".into()],
            about: About::of("maple", Some(9), Some(crate::store::QUICK_TAKEN)),
        };
        assert_eq!(added_part_of(&post, 9), Some(3));
    }

    /// `(part of N)`, `(follows N)` and `(from #N)` in one task: each reader
    /// of the notice and the board finds the parent and the title.
    #[test]
    fn the_readers_know_a_part_that_follows_a_task() {
        use crate::app::screen_data::part_of;
        use crate::app::tsp::text::task_named;
        let app = tests::app();
        let (tx, posts) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        let add = |title: &str, parent, follows| {
            let id = app.hub.add_task_wait(title, "alice", parent, follows, &[], i64::MAX, None, None, &mut String::new(), None, || false);
            (id.unwrap().unwrap().unwrap(), posts.try_recv().unwrap())
        };
        let (parent, _) = add("Parser", None, None);
        let (both, post) = add("Lexer (from #40)", Some(parent), Some(parent));
        let (only, alone) = add("Docs (from #41)", None, Some(both));
        assert_eq!((task_named(&post.body), added_part_of(&post, both)), (Some((both, "Lexer (from #40)")), Some(parent)));
        assert_eq!((task_named(&alone.body), added_part_of(&alone, only)), (Some((only, "Docs (from #41)")), None));

        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        let p = parent.to_string();
        let rows: Vec<_> = crate::app::refs::board_task_rows(&board).map(|(id, _, parent, title)| (id, parent, title)).collect();
        let (part, alone) = (format!("[follows {parent}] Lexer (from #40)"), format!("[follows {both}] Docs (from #41)"));
        assert_eq!(rows, [(parent, None, "Parser"), (both, Some(&*p), &*part), (only, None, &*alone)]);
        let titles: Vec<_> = board.lines().filter_map(crate::app::screen_data::board_item).map(|(_, _, title)| part_of(title)).collect();
        assert_eq!(titles, [(None, "Parser"), (Some(&*p), &*part), (None, &*alone)]);
    }

    #[test]
    fn task_notice_steps_have_a_history_sentence() {
        // Read the step names where notices are made, not from a second list of steps.
        let producers = [
            include_str!("../../runtime/hub/idle_tasks.rs"),
            include_str!("../../runtime/hub/plan_delegation.rs"),
            include_str!("../../runtime/hub/posts.rs"),
            include_str!("../../runtime/hub/task_edit.rs"),
            include_str!("../../runtime/hub/task_waits.rs"),
            include_str!("../../runtime/hub/tasks.rs"),
            include_str!("../../runtime/server/checks.rs"),
            include_str!("../../runtime/server/checks/rebase.rs"),
            include_str!("../../runtime/server/checks/run.rs"),
            include_str!("../../runtime/server/merge.rs"),
            include_str!("../../runtime/server/review.rs"),
            include_str!("../../runtime/server/tools.rs"),
            include_str!("../../runtime/server/tools/task_delivery.rs"),
            include_str!("../../store/plan_delegation.rs"),
            include_str!("../../store/tasks.rs"),
            include_str!("../../store/tasks/delivery.rs"),
            include_str!("../../store/tasks/plans.rs"),
            include_str!("../../store/tasks/waits.rs"),
            include_str!("../commands.rs"),
        ];
        let steps: std::collections::BTreeSet<_> = producers
            .iter()
            .flat_map(|source| source.split('"').skip(1).step_by(2))
            .filter(|key| {
                key.split_once('.').is_some_and(|(prefix, suffix)| {
                    matches!(prefix, "assign" | "check" | "done" | "drop" | "merge" | "parts" | "plan" | "rebase" | "review" | "task")
                        && !suffix.is_empty()
                        && suffix.bytes().all(|b| b.is_ascii_lowercase() || matches!(b, b'.' | b'_'))
                })
            })
            .collect();
        assert!(steps.contains("task.wait.release") && steps.contains("merge.ok"));
        let missing: Vec<_> = steps.into_iter().filter(|step| history_verb(step).is_none()).collect();
        assert!(missing.is_empty(), "Task notice steps without a history sentence: {missing:?}");
    }

    #[test]
    fn web_tasks_history_uses_the_source_and_each_notices_own_commit() {
        let mut app = tests::app();
        app.surface.browser = true;
        let source = app.hub.post_about("maple", "say", "Read the report", &About::default()).unwrap();
        app.submit(&format!("/task Read the report (from #{source})"));
        let add = |kind, actor, step, sha: Option<&str>| {
            app.hub.post_about(SYSTEM, kind, "History", &About { sha: sha.map(str::to_owned), ..About::of(actor, Some(1), step) }).unwrap()
        };
        add("claim", "cedar", None, None);
        add("review", "aspen", Some("review.back"), Some("123456789abcdef"));
        add("merge", "cedar", Some("merge.ok"), Some("fedcba987654321"));
        add("task", "maple", Some("old.unrecognized"), None);
        app.on_msg(Msg::WebTask(Action::Detail(1)));
        let props = app.web_tasks_panel("").to_json();
        let history = props["c"][0]["p"]["detail"]["history"].as_array().unwrap();
        assert_eq!(history[0]["step"], "old.unrecognized");
        assert_eq!(history[0]["actor"], "maple");
        assert!(history[0]["sentence"].is_null());
        assert_eq!(history[1]["sentence"], "collab merged it");
        assert_eq!(history[1]["ref"], "fedcba9");
        assert_eq!(history[2]["sentence"], "aspen sent it back");
        assert_eq!(history[2]["ref"], "1234567");
        assert_eq!(history[3]["sentence"], "cedar claimed the task");
        assert_eq!(history[4]["ref"], format!("#{source}"));
    }

    #[test]
    fn web_tasks_history_keeps_the_plan_author_separate_from_the_reviewer() {
        let mut app = tests::app();
        app.surface.browser = true;
        app.submit("/task Read the report");
        let plan = app
            .hub
            .post_about("alice", "plan", "Task: 1\nRead the report", &About { task: Some(1), step: Some("plan.review".into()), ..About::default() })
            .unwrap();
        let verdict = About::of("bob", Some(1), Some(crate::store::PLAN_MEMBER));
        app.hub.write(|s| assert!(s.post_plan_verdict(plan + 1, plan, "plan.review", "Bob approved Alice's plan", &verdict).unwrap()));
        app.on_msg(Msg::WebTask(Action::Detail(1)));
        let props = app.web_tasks_panel("").to_json();
        let history = props["c"][0]["p"]["detail"]["history"].as_array().unwrap();
        assert_eq!(history[0]["step"], "plan.member");
        assert_eq!(history[0]["sentence"], "bob approved the plan");
        assert!(history[0]["ref"].is_null());
        assert_eq!(history[1]["step"], "plan.member");
        assert_eq!(history[1]["sentence"], "alice posted a plan");
        assert_eq!(history[1]["ref"], format!("#{plan}"));
    }

    #[test]
    fn web_tasks_change_checks_the_target_base_and_request_before_writing() {
        let mut app = tests::app();
        app.surface.browser = true;
        app.submit("/task Read the report");
        app.on_msg(Msg::WebTask(Action::Detail(1)));
        let props = |app: &App| app.web_tasks_panel("").to_json()["c"][0]["p"].clone();
        let apply = |app: &mut App, value: Value| {
            app.on_msg(Msg::WebTask(Action::Change(Change::deserialize(&value).unwrap())));
            props(app)
        };
        let title = |request: &str, id, base: &str| json!({"id":id,"request":request,"mode":"edit","title":{"base":base,"value":"New title"}});
        assert!(apply(&mut app, title("other", 2, "Read the report"))["changeResult"].is_null());
        assert_eq!(props(&app)["detail"]["editTitle"], "Read the report");
        app.submit("/task-edit 1 Another title");
        let stale = apply(&mut app, title("stale", 1, "Read the report"));
        assert_eq!(stale["changeResult"]["ok"], false);
        assert!(stale["changeResult"]["text"].as_str().unwrap().contains("changed while you edited"));
        let saved = apply(&mut app, title("edit", 1, "Another title"));
        assert_eq!(saved["changeResult"]["ok"], true);
        assert_eq!(saved["detail"]["row"]["title"], "New title");
        assert!(saved["detail"]["history"][0]["detail"].as_str().unwrap().contains("Title before: Another title\nTitle after: New title"));
        let drop = json!({"id":1,"request":"drop","mode":"drop","reason":"not needed"});
        let dropped = apply(&mut app, drop.clone());
        assert_eq!(dropped["detail"]["row"]["state"], "dropped");
        assert_eq!(dropped["detail"]["actions"], json!(["export", "copy", "reopen"]));
        assert_eq!(apply(&mut app, drop.clone())["changeResult"], dropped["changeResult"]);
        let reopened = apply(&mut app, json!({"id":1,"request":"reopen","mode":"reopen","reason":"test the reader"}));
        assert_eq!(reopened["detail"]["row"]["state"], "open");
        assert_eq!(reopened["detail"]["handoff"], "test the reader");
        let replayed = apply(&mut app, drop);
        assert_eq!(replayed["changeResult"], dropped["changeResult"]);
        assert_eq!(replayed["detail"]["row"]["state"], "open");
    }

    #[test]
    fn web_tasks_change_does_not_send_hidden_fields_or_history() {
        let mut app = tests::app();
        app.surface.browser = true;
        let hidden = "sk-ant-testsecret1234567890";
        app.submit(&format!("/task Title {hidden}"));
        app.submit(&format!("/task-edit 1\n--\nCheck the key {hidden}"));
        app.on_msg(Msg::WebTask(Action::Detail(1)));
        let props = app.web_tasks_panel("").to_json()["c"][0]["p"].clone();
        assert!(props["detail"]["editTitle"].is_null());
        assert!(props["detail"]["editAccept"].is_null());
        assert!(!props.to_string().contains(hidden));
        assert!(props["detail"]["history"][0]["detail"].as_str().unwrap().contains("[secret]"));
    }

    #[test]
    fn web_tasks_actions_keep_the_target_and_reuse_the_list() {
        let mut app = tests::app();
        let id = app.hub.add_task("Read the report", "alice", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        app.surface.browser = true;
        app.on_msg(Msg::WebTask(Action::List));
        assert_eq!(app.web_tasks_panel(&board).to_json()["c"][0]["p"]["rows"][0]["id"], id);
        app.on_msg(Msg::WebTask(Action::Detail(id)));
        assert_eq!(app.web_tasks_panel(&board).to_json()["c"][0]["p"]["selected"], id);
        app.on_msg(Msg::WebTask(Action::Assign(id + 1)));
        assert!(!app.surface.task_assign);
        app.on_msg(Msg::WebTask(Action::Assign(id)));
        app.on_msg(Msg::WebTask(Action::Member(id, "alice".into())));
        assert_eq!(app.hub.read(|s| s.task(id)).unwrap().unwrap().0, "claimed");
        let posted = |task| Posted {
            id: 100,
            author: "collab".into(),
            kind: "claim".into(),
            body: String::new(),
            mentions: Vec::new(),
            about: About::of("alice", Some(task), None),
        };
        app.surface.web_tasks.get_mut().posted(&posted(id + 1));
        assert!(app.surface.web_tasks.get_mut().detail.is_some());
        app.surface.web_tasks.get_mut().posted(&posted(id));
        assert!(app.surface.web_tasks.get_mut().detail.is_none());
        assert_eq!(app.web_tasks_panel(&board).to_json()["c"][0]["p"]["detail"]["row"]["state"], "work");
        app.submit("/clear");
        let panel = app.web_tasks_panel(&board).to_json();
        assert_eq!(panel["c"][0]["p"]["selected"], id);
        assert_eq!(panel["c"][0]["p"]["detail"]["row"]["state"], "dropped");
        app.tern_key(KeyCode::Esc.into());
        assert!(matches!(app.panel, Some((Panel::Tasks, _))));
        assert_eq!(app.surface.task_detail, None);
        app.tern_key(KeyCode::Esc.into());
        assert!(app.panel.is_none());
    }

    #[test]
    fn web_tasks_review_and_export_run_the_existing_commands() {
        for (approve, expected) in [(true, "done"), (false, "claimed")] {
            let mut app = tests::core_app();
            app.surface.browser = true;
            app.tern = true;
            let human = app.opts.human.clone();
            app.submit("/task Read the report");
            app.hub
                .write(|s| {
                    s.claim(1, "alice", &mut String::new())?;
                    s.done_as(1, "alice", Some("Measured"), Some(&human), true, None, &mut String::new())
                })
                .unwrap();
            app.on_msg(Msg::WebTask(Action::Detail(1)));
            let _ = app.web_tasks_panel("");
            app.on_msg(Msg::WebTask(Action::Export(9)));
            assert!(!app.paths.data.join("exports").exists());
            app.on_msg(Msg::WebTask(Action::Export(1)));
            let name = std::fs::read_dir(app.paths.data.join("exports")).unwrap().next().unwrap().unwrap().path();
            assert!(std::fs::read_to_string(name).unwrap().contains("Read the report"));
            app.on_msg(Msg::WebTask(Action::Review(1, approve)));
            let draft = app.input.text();
            assert_eq!(draft, if approve { "/review task:1 ok " } else { "/review task:1 back " });
            app.on_msg(Msg::Send(format!("{draft}Read the result.")));
            assert_eq!(app.hub.read(|s| s.task(1)).unwrap().unwrap().0, expected);
        }
    }

    #[test]
    fn web_tasks_refresh_open_parent_for_its_parts_only() {
        let mut app = tests::app();
        app.surface.browser = true;
        let mut body = String::new();
        let parent = app.hub.add_task("Parent", "alice", None, &[], i64::MAX, &mut body).unwrap().unwrap();
        app.on_msg(Msg::WebTask(Action::Detail(parent)));
        let read = |app: &App| app.web_tasks_panel("").to_json()["c"][0]["p"]["detail"]["parts"].clone();
        assert_eq!(read(&app), json!([]));
        let post = |app: &mut App, kind: &str, id, body: &str| {
            app.surface.web_tasks.get_mut().posted(&Posted {
                id: 100,
                author: crate::runtime::hub::SYSTEM.into(),
                kind: kind.into(),
                body: body.into(),
                mentions: Vec::new(),
                about: About::of("alice", Some(id), None),
            });
        };
        let other = app.hub.add_task("Unrelated (part of 1)", "alice", None, &[], i64::MAX, &mut body).unwrap().unwrap();
        post(&mut app, "task", other, &body);
        assert!(app.surface.web_tasks.get_mut().detail.is_some());
        let part = app.hub.add_task("Part", "alice", Some(parent), &[], i64::MAX, &mut body).unwrap().unwrap();
        post(&mut app, "task", part, &body);
        assert!(app.surface.web_tasks.get_mut().detail.is_none());
        assert_eq!(read(&app)[0]["state"], "open");
        app.hub.write(|s| s.claim(part, "alice", &mut body)).unwrap();
        post(&mut app, "claim", part, &body);
        let parts = read(&app);
        assert_eq!(parts[0]["state"], "work");
        assert_eq!(parts[0]["owner"]["name"], "alice");
        app.hub.write(|s| s.done(part, "alice", None, None, &mut body)).unwrap();
        post(&mut app, "done", part, &body);
        assert_eq!(read(&app)[0]["state"], "done");
        assert_eq!(app.surface.task_detail, Some(parent));
    }
}
