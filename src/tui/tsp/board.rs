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

impl App {
    /// The board's tasks as a checklist: a task with parts is a phase (its
    /// ring counts the parts already done), the tasks without parts one
    /// untitled phase.
    pub(super) fn checklist(&self, board: &str, mode: &str) -> Option<Node<Msg>> {
        let mut cache = self.phases.borrow_mut();
        if cache.0 != board {
            *cache = (board.to_owned(), self.board_phases(board));
        }
        cache.1.as_ref().map(|p| ui::node("checklist").key(format!("tasks.{mode}")).prop("mode", mode).prop("phases", p.clone()))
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
        // the last tasks done, which left the board (semih #6883)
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
            // newest first, as the person reads it
            parts.sort_by_key(|p| std::cmp::Reverse(number(&p["id"])));
            let title = match head {
                Some((state, title)) => format!("task {id} · {} · {title}", super::super::short_state(state)),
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
                let said: Vec<String> = crate::store::measured_of(all, id).iter().map(measure).collect();
                if said.is_empty() {
                    continue;
                }
                let note = item["note"].as_str().into_iter().map(str::to_owned).chain(said).collect::<Vec<_>>().join(" · ");
                item["note"] = note.into();
            }
        });
        Some(phases.into())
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
        let all = !self.visible(&self.entries[post]);
        let seen = |e: &super::super::Entry| if all { !e.hidden && !matches!(e.kind, Kind::Ask(_)) } else { self.visible(e) };
        let drawn = (0..self.entries.len()).rev().filter(|&i| seen(&self.entries[i])).take(SHOWN).any(|i| i == post);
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

    /// A card for each open poll the person has not voted on, with its id:
    /// a box as omp's ask, its options a list, the one picked
    /// in the composer marked, and whether that is None of these; Vote
    /// votes it.
    pub(super) fn ballots(&self) -> Vec<(i64, Node<Msg>, bool)> {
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
            let mut card = ui::questions()
                .key(format!("poll{id}"))
                // one question: no "1 of 1" bar and no foot, the why field
                // and Vote under it instead (SHEET)
                .role("collab.poll")
                .prop(
                    "items",
                    serde_json::json!([{
                        "id": id.to_string(), "prompt": question, "choices": choices, "required": true,
                        "description": format!("poll {id} · {voted} voted"),
                    }]),
                )
                .on_change(move |c| Msg::Vote(id, c.value.as_str().unwrap_or_default().to_owned()));
            if let Some(n) = picked {
                card = card.prop("answers", serde_json::json!({ id.to_string(): n }));
            }
            let none =
                picked.and_then(|n| n.parse::<usize>().ok()).and_then(|n| options.get(n.wrapping_sub(1))).is_some_and(|o| o == crate::runtime::hub::NONE);
            cards.push((id, card.into(), none));
        }
        cards
    }
}
