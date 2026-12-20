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

//! The board in tern: the task queue, the checklist and the polls.

use super::*;
use crate::tui::render::TASK_USAGE_METRICS;

impl App {
    /// The board's tasks as a checklist: a task with parts is a phase (its
    /// ring counts the parts already done), the tasks without parts one
    /// untitled phase.
    pub(super) fn checklist(&self, board: &str, mode: &str) -> Option<Node<Msg>> {
        let phases = self.checklist_phases(board).clone()?;
        Some(ui::node("checklist").key(format!("tasks.{mode}")).prop("mode", mode).prop("phases", phases))
    }

    pub(super) fn tasks_panel_list(&self, board: &str) -> Option<Node<Msg>> {
        let Some(target) = self.surface.web_tape.task_target.filter(|_| self.surface.browser) else {
            return self.checklist(board, "full");
        };
        let id = target.to_string();
        let mut phases = self.checklist_phases(board).as_ref().and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
        if !phases.iter().any(|p| p["id"] == id || p["items"].as_array().is_some_and(|items| items.iter().any(|item| item["id"] == id))) {
            let (state, owner, title, parent) = self.hub.read(|s| s.task(target)).ok().flatten()?;
            let status = match state.as_str() {
                "open" => "pending",
                "claimed" | "review" => "active",
                "done" => "done",
                _ => "dropped",
            };
            let mut item = serde_json::json!({ "id": id, "text": format!("{id} · {title}"), "status": status });
            if let Some(owner) = owner {
                item["note"] = format!("@{owner}").into();
            }
            let (group, title) = parent.map_or_else(
                || if status == "dropped" || status == "done" { ("finished".into(), "finished".into()) } else { ("tasks".into(), "other tasks".into()) },
                |parent| (parent.to_string(), format!("task {parent}")),
            );
            if let Some(items) = phases.iter_mut().find(|p| p["id"] == group).and_then(|p| p["items"].as_array_mut()) {
                items.push(item);
            } else {
                phases.push(serde_json::json!({ "id": group, "title": title, "items": [item] }));
            }
        }
        if let Some(phase) = phases.iter_mut().find(|p| p["id"] == id || p["items"].as_array().is_some_and(|items| items.iter().any(|item| item["id"] == id))) {
            phase["target"] = id.into();
        }
        Some(ui::node("checklist").key("tasks.full").prop("mode", "full").prop("phases", phases))
    }

    fn checklist_phases(&self, board: &str) -> std::cell::Ref<'_, Option<serde_json::Value>> {
        let mut cache = self.phases.borrow_mut();
        if cache.0 != board {
            *cache = (board.to_owned(), self.board_phases(board));
        }
        drop(cache);
        std::cell::Ref::map(self.phases.borrow(), |cache| &cache.1)
    }

    /// Count only unfinished task rows. Phase headings and history do not count.
    pub(super) fn open_task_rows(&self, board: &str) -> usize {
        self.checklist_phases(board)
            .as_ref()
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|phase| phase["items"].as_array().into_iter().flatten())
            .filter(|item| matches!(item["status"].as_str(), Some("pending" | "active")))
            .count()
    }

    pub(in crate::tui) fn board_phases(&self, board: &str) -> Option<serde_json::Value> {
        let mut tops: Vec<Top> = Vec::new();
        for (id, state, title) in board.lines().filter_map(board_item) {
            let (of, title) = part_of(title);
            match of {
                None => tops.push((id, Some((state, title)), Vec::new())),
                Some(p) => {
                    if tops.last().is_none_or(|t| t.0 != p) {
                        tops.push((p, None, Vec::new()));
                    }
                    tops.last_mut().unwrap().2.push(check_item(id, state, title));
                }
            }
        }
        // the last tasks done, which left the board
        let mut finished = Vec::new();
        let _ = self.hub.finished(FINISHED, &mut finished);
        if tops.is_empty() && finished.is_empty() {
            return None;
        }
        let mut phases = Vec::new();
        let mut lone = Vec::new();
        let mut settled = Vec::new();
        for (id, head, mut parts) in tops {
            settled.clear();
            if let Ok(n) = id.parse::<i64>() {
                let _ = self.hub.settled_parts(n, &mut settled);
            }
            for (n, status, title) in &settled {
                let status = if status == "done" { "done" } else { "dropped" };
                parts.push(serde_json::json!({ "id": n.to_string(), "text": format!("{n} · {title}"), "status": status }));
            }
            if parts.is_empty() {
                if let Some((state, title)) = head {
                    lone.push(check_item(id, state, title));
                }
                continue;
            }
            // Open parts first, newest first within each group.
            parts.sort_by_key(|p| (matches!(p["status"].as_str(), Some("done" | "dropped")), std::cmp::Reverse(number(&p["id"]))));
            let title = match head {
                Some((state, title)) => {
                    let (title, reason) = super::super::task_title_wait(title);
                    let state = if state == "open" && reason.is_some() { "unclaimed".to_owned() } else { super::super::short_state(state) };
                    match reason {
                        Some(reason) => format!("task {id} · {state} · {title} · {reason}"),
                        None => format!("task {id} · {state} · {title}"),
                    }
                }
                None => format!("task {id}"),
            };
            phases.push(serde_json::json!({ "id": id, "title": title, "items": parts }));
        }
        phases.sort_by_key(|p| std::cmp::Reverse(number(&p["id"])));
        lone.sort_by_key(|p| std::cmp::Reverse(number(&p["id"])));
        if !lone.is_empty() {
            // alone, an untitled phase draws no row of its own
            let title = if phases.is_empty() && finished.is_empty() { None } else { Some("other tasks") };
            phases.push(serde_json::json!({ "id": "tasks", "title": title, "items": lone }));
        }
        if !finished.is_empty() {
            let items: Vec<serde_json::Value> = finished
                .iter()
                .map(|(n, title, owner)| {
                    let mut item = serde_json::json!({ "id": n.to_string(), "text": format!("{n} · {title}"), "status": "done" });
                    if let Some(o) = owner {
                        item["note"] = format!("@{o}").into();
                    }
                    item
                })
                .collect();
            phases.push(serde_json::json!({ "id": "finished", "title": "finished", "items": items }));
        }
        // a task's measurements in its line's note: "q6 12.5 → 7.25 ms (3)"
        // (poll 11)
        let _ = self.hub.measured(|all| {
            for item in phases.iter_mut().flat_map(|p| p["items"].as_array_mut().into_iter().flatten()) {
                let Some(id) = number(&item["id"]) else { continue };
                let said: Vec<String> = crate::store::measured_of(all, id)
                    .iter()
                    .filter(|m| m.name != "group cost" && !TASK_USAGE_METRICS.contains(&m.name.as_str()))
                    .map(measure)
                    .collect();
                if said.is_empty() {
                    continue;
                }
                let note = item["note"].as_str().into_iter().map(str::to_owned).chain(said).collect::<Vec<_>>().join(" · ");
                item["note"] = note.into();
            }
        });
        Some(phases.into())
    }

    pub(super) fn task_question_links<'a>(&self, board: &'a str) -> impl Iterator<Item = Node<Msg>> + 'a {
        board.lines().filter_map(board_item).filter_map(|(id, _, title)| {
            let question = super::super::task_wait_question(title)?;
            let id = id.parse().ok()?;
            Some(
                ui::button(format!("Open question #{question}"))
                    .key(format!("wait-{id}"))
                    .size(ui::ButtonSize::Sm)
                    .on_click(Msg::OpenTaskQuestion(id, question))
                    .into(),
            )
        })
    }

    /// The Tasks sheet's plan approval, after the checklist: each root task
    /// on the board, in the checklist's order, with its delegation and the
    /// button that changes it. None with no root task.
    pub(super) fn plan_approval(&self, board: &str) -> Option<Node<Msg>> {
        // a scheduled task is not on the board yet; a part is no root
        let titles: std::collections::HashMap<&str, &str> = board
            .lines()
            .filter_map(board_item)
            .filter(|(_, state, title)| !state.starts_with("scheduled") && part_of(title).0.is_none())
            .map(|(id, _, title)| (id, super::super::task_title_wait(title).0))
            .collect();
        if titles.is_empty() {
            return None;
        }
        let order: Vec<(i64, &str)> = {
            let cache = self.phases.borrow();
            let phases = cache.1.as_ref().and_then(|p| p.as_array()).map_or(&[][..], Vec::as_slice);
            phases
                .iter()
                .filter(|p| p["id"] != "finished")
                .flat_map(|p| if p["id"] == "tasks" { p["items"].as_array().map_or(&[][..], Vec::as_slice).iter().collect() } else { vec![p] })
                .filter_map(|v| v["id"].as_str())
                .filter_map(|id| Some((id.parse().ok()?, *titles.get(id)?)))
                .collect()
        };
        let head: Node<Msg> = ui::md("**Plan approval**").key("head").into();
        let plans = |rows: Vec<Node<Msg>>| -> Node<Msg> { ui::col().key("plans").role("collab.plans").gap(ui::Gap::Xs).children(rows).into() };
        // one read per board, not per root nor per frame; a failed read is
        // not kept, so the next frame reads again
        let delegated = {
            let mut cache = self.delegated.borrow_mut();
            if cache.0 != board {
                match self.hub.read(|s| s.plan_delegations()) {
                    Ok(roots) => *cache = (board.to_owned(), roots),
                    Err(e) => {
                        return Some(plans(vec![
                            head,
                            ui::text(ui::span(format!("Could not read plan approval: {e}")).style(ui::Token::Dim)).key("error").into(),
                        ]));
                    }
                }
            }
            cache.1.clone()
        };
        let alone = self.alone();
        let mut rows: Vec<Node<Msg>> = vec![head];
        if alone {
            rows.push(ui::text(ui::span(super::super::commands::ONE_MEMBER).style(ui::Token::Dim)).key("alone").into());
        }
        for (id, title) in order {
            let name = ui::text(format!("task {id} · {title}")).key("t");
            let mut row = ui::row().key(format!("plan{id}")).gap(ui::Gap::Sm).child(name);
            let button = |label: &str, revoke: bool| {
                ui::button(label.to_owned()).key("b").size(ui::ButtonSize::Sm).prop("shrink", 0).on_click(Msg::PlanDelegation(id, revoke))
            };
            if delegated.contains(&id) {
                let on = ui::text(ui::span("members approve plans").style(ui::Token::Dim)).key("on").prop("shrink", 0);
                row = row.child(on).child(button("Revoke", true));
            } else if !alone {
                row = row.child(button("Delegate", false));
            }
            rows.push(row.into());
        }
        Some(plans(rows))
    }

    /// A poll's seg clicked: its card is the one over the composer, the
    /// others put off till theirs is clicked; where its post is.
    pub(super) fn bring(&mut self, id: i64) -> usize {
        let others: Vec<i64> = self.ballots().into_iter().map(|(b, ..)| b).filter(|&b| b != id).collect();
        self.put_off.extend(others);
        self.put_off.remove(&id);
        self.poll_at(id)
    }

    /// Where poll `id` is in the stream: the post that opened it, or
    /// the stream's end when that post is not drawn, as view() leaves it
    /// out past the last SHOWN entries. A post the filter hides
    /// is counted as everything shows, as goto then shows everything.
    pub(super) fn poll_at(&self, id: i64) -> usize {
        let end = self.entries.len().saturating_sub(1);
        let Some(post) = (0..self.entries.len()).rev().find(|&i| opened(&self.entries[i].text) == Some(id)) else { return end };
        let all = !self.tern_visible(&self.entries[post], false);
        let drawn = self.tern_drawn(all).any(|i| i == post);
        if drawn { post } else { end }
    }

    /// A poll card's Vote: the pick in the composer is the vote, now, with
    /// the why written after it if any (tern needs no /vote;
    /// the TUI's still asks the why), true; with no pick, false.
    pub(in crate::tui) fn cast(&mut self) -> bool {
        let text = self.input.text();
        let mut it = text.strip_prefix("/vote ").unwrap_or_default().splitn(3, ' ');
        let (Some(Ok(id)), Some(pick)) = (it.next().map(str::parse::<i64>), it.next().filter(|p| !p.is_empty())) else {
            return false;
        };
        let (pick, why) = (pick.to_owned(), self.unmarked(it.next().unwrap_or_default().trim().to_owned()));
        let mut out = String::new();
        match self.hub.vote(id, &self.opts.human, &pick, &why, &mut out) {
            Ok(voted) => {
                // refused (closed meanwhile, or a why it needs), the pick
                // and the why stay to mend
                // voted, the cards a seg click put aside come back
                if voted {
                    self.input.set(String::new());
                    self.pasted.clear();
                    self.put_off.clear();
                }
                self.info(out);
            }
            Err(e) => self.error(format!("database error: {e}")),
        }
        true
    }

    /// Whether the composer's text is the why in the card over it.
    pub(super) fn why_open(&self) -> bool {
        let shown = self.ballots().into_iter().map(|(id, ..)| id).find(|id| !self.put_off.contains(id));
        self.voting().is_some_and(|(id, _)| shown == Some(id))
    }

    /// The pick being voted in the composer, "/vote N n ": the poll and the
    /// prefix's length in bytes, the why after it.
    pub(in crate::tui) fn voting(&self) -> Option<(i64, usize)> {
        let text = self.input.text();
        let (n, rest) = text.strip_prefix("/vote ")?.split_once(' ')?;
        let (pick, _) = rest.split_once(' ')?;
        let id = n.parse().ok().filter(|_| !pick.is_empty())?;
        Some((id, "/vote ".len() + n.len() + pick.len() + 2))
    }

    /// Each open poll the person has not voted on: its id, options with the
    /// current pick marked, whether that is None of these, and vote progress.
    pub(super) fn ballots(&self) -> Vec<(i64, Node<Msg>, bool, String)> {
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut cards = Vec::new();
        let mut options = Vec::new();
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            let Ok(id) = id.parse::<i64>() else { continue };
            options.clear();
            if !self.hub.ballot(id, &self.opts.human, &mut options).unwrap_or(false) {
                continue;
            }
            let choices: Vec<serde_json::Value> =
                options.iter().enumerate().map(|(n, o)| serde_json::json!({ "value": (n + 1).to_string(), "label": o })).collect();
            let prefix = format!("/vote {id} ");
            let picked = self.input.text().strip_prefix(&prefix).and_then(|r| r.split(' ').next()).filter(|n| !n.is_empty());
            let card = ui::questions().key(format!("poll{id}")).variant(ui::QuestionsVariant::Inline);
            let card = if self.surface.browser { card } else { card.hint(format!("poll {id} · {voted} voted")) };
            let mut card = card
                .prop(
                    "items",
                    serde_json::json!([{
                        "id": id.to_string(), "prompt": question, "choices": choices, "required": true,
                    }]),
                )
                .on_change(move |c| Msg::Vote(id, c.value.as_str().unwrap_or_default().to_owned()));
            if let Some(n) = picked {
                card = card.prop("answers", serde_json::json!({ id.to_string(): n }));
            }
            let none =
                picked.and_then(|n| n.parse::<usize>().ok()).and_then(|n| options.get(n.wrapping_sub(1))).is_some_and(|o| o == crate::runtime::hub::NONE);
            cards.push((id, card.into(), none, voted));
        }
        cards
    }
}
