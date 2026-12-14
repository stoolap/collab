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

//! The tern screen as a whole: its surface and layout, the first screen
//! and the composer.

use super::*;
use crate::tui::{AGY_COMMAND_ANSWERS, AGY_COMMAND_WARNING, MCP_ANSWERS, RULE_ANSWERS, VISIBLE_SUGGESTIONS, suggestion_label};

impl App {
    /// The terminal summarizes runs in their last row. Tern folds the
    /// original steps, so it also needs the calls that row stands for.
    pub(super) fn tern_visible(&self, e: &super::super::Entry, all: bool) -> bool {
        if all || self.filter == Filter::All {
            return !matches!(e.kind, Kind::Ask(_))
                && e.under.is_empty()
                && e.attempt != super::super::AttemptLine::Discarded
                && (!e.hidden || e.is_tool_step());
        }
        self.visible(e)
    }

    /// The same window for the transcript and actions that point into it.
    pub(super) fn tern_drawn(&self, all: bool) -> impl Iterator<Item = usize> + '_ {
        (0..self.entries.len()).rev().filter(move |&i| self.tern_visible(&self.entries[i], all)).take(SHOWN)
    }

    /// The same boundaries as Tern: work, quiet notices, then any reply,
    /// prompt, turn receipt or actionable notice ends the run.
    fn joins_work(&self, e: &super::super::Entry) -> bool {
        match e.kind {
            Kind::Thinking | Kind::Tool(_) => true,
            Kind::Notice => !self.boxed(e),
            Kind::Info => {
                !e.topic.starts_with("receipt")
                    && !matches!(
                        e.topic.as_str(),
                        "limit" | "failed" | "retried" | "btw failed" | "btw retried" | "report failed" | "warned" | "member notice" | "spawn models"
                    )
            }
            _ => false,
        }
    }

    /// A task that waits for the person's review: its done notice can be
    /// out of view, so a row over the activity keeps the way to its Diff.
    pub(super) fn review_row(&self, board: &str) -> Option<Node<Msg>> {
        // most frames have no review waiting: no board scan
        if self.panel.is_some() || self.reviews.is_empty() {
            return None;
        }
        let mine = |state: &str| state.strip_suffix(self.opts.human.as_str()).is_some_and(|s| s.ends_with("in review by @"));
        let mut row = None;
        for (id, ..) in board.lines().filter_map(board_item).filter(|(_, state, _)| mine(state)) {
            let Ok(id) = id.parse::<i64>() else { continue };
            if self.reviews.iter().any(|r| r.0 == id) {
                let review = ui::button(format!("Review task {id}")).key(format!("review{id}")).size(ui::ButtonSize::Sm).variant(ui::ButtonVariant::Primary);
                let reviews = row.take().unwrap_or_else(|| buttons_row("reviews").role("collab.reviews").prop("justify", "end"));
                row = Some(reviews.child(review.title(format!("Task {id} waits for your review: open its Diff")).on_click(Msg::Diff(id))));
            }
        }
        row.map(Into::into)
    }

    /// The transcript in `main`; the permission ask, the composer and the
    /// members' state in `dock`.
    pub(super) fn view(&self) -> View<Msg> {
        // Leave room for the icon and Tab hint. The composer stops growing
        // before a wide pane does.
        let suggestion_width = if self.surface.cols == 0 { 64 } else { self.surface.cols.saturating_sub(12).min(72) as usize };
        if self.close_screen.confirming {
            return self.close_prompt();
        }
        let mut shown: Vec<usize> = self.tern_drawn(false).collect();
        // a message right after another of the same author's continues it
        let said = |i: usize| matches!(self.entries[i].kind, Kind::Mine | Kind::Post { .. } | Kind::Text);
        // the latest reply keeps its actions up
        let latest = shown.iter().copied().find(|&i| matches!(self.entries[i].kind, Kind::Post { .. } | Kind::Text));
        let mut prev: Option<usize> = None;
        let mut main: Vec<Node<Msg>> = Vec::new();
        let mut notices: Vec<usize> = Vec::new();
        let mut run = None;
        let name_mixed = self.agents.len() > 1 && self.filter == Filter::All;
        shown.reverse();
        for (pos, &i) in shown.iter().enumerate() {
            let e = &self.entries[i];
            // a notice of collab's is a work step as a tool call's, a task
            // added or claimed and a review alike; one that asks the person
            // for something stays a card
            if self.entries[i].kind == Kind::Notice && !self.boxed(&self.entries[i]) {
                notices.push(i);
                if self.entries.get(i + 1).is_none_or(|n| n.kind != Kind::Notice || self.boxed(n) || !self.tern_visible(n, false)) {
                    main.extend(self.notice_steps(&notices));
                    notices.clear();
                }
                prev = Some(i);
                continue;
            }
            // a post of another kind than the one before it heads its own,
            // so its kind shows: a design after a plan
            let kind = |j: usize| {
                let e = &self.entries[j];
                matches!(e.kind, Kind::Post { .. }).then(|| e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map(|k| k.0)).flatten()
            };
            let continued = said(i)
                && prev
                    .is_some_and(|p| said(p) && self.entries[p].who == self.entries[i].who && (kind(p).is_none() || kind(i).is_none() || kind(p) == kind(i)));
            prev = Some(i);
            let mut named = false;
            if name_mixed {
                if matches!(e.kind, Kind::Thinking | Kind::Tool(_)) {
                    // Tern folds adjacent steps across owners. A run of more
                    // than one owner names each step; a run of one owner
                    // names its last step, which a closed fold shows too.
                    let (many, last) = *run.get_or_insert_with(|| {
                        let (mut many, mut last) = (false, i);
                        for &j in shown[pos + 1..].iter().take_while(|&&j| self.joins_work(&self.entries[j])) {
                            let next = &self.entries[j];
                            if matches!(next.kind, Kind::Thinking | Kind::Tool(_)) {
                                many |= next.who != e.who;
                                last = j;
                            }
                        }
                        (many, last)
                    });
                    named = many || i == last;
                } else if !self.joins_work(e) {
                    run = None;
                }
            }
            main.push(self.transcript_node(i, continued, Some(i) == latest, named));
        }
        let mut dock: Vec<Node<Msg>> = Vec::new();
        if let Some((i, head, sub, tone)) = self.toast() {
            dock.push(ui::node("toast").key(format!("toast{i}")).prop("text", head).prop("sub", sub).prop("tone", tone));
        }
        // what /copy put on the clipboard, its first line
        if let Some((n, text)) = &self.surface.copied {
            let line = cut(text.lines().next().unwrap_or_default(), 60);
            dock.push(ui::node("toast").key(format!("copied{n}")).prop("text", "Copied").prop("sub", line).prop("tone", "success"));
        }
        if let Some((n, text, _)) = &self.surface.tray_notice {
            dock.push(ui::node("toast").key(format!("tray.notice{n}")).prop("text", "Tray action unavailable").prop("sub", text.clone()).prop("tone", "info"));
        }
        if let Some(&i) = self.asks.front() {
            let e = &self.entries[i];
            // the asks behind it are counted, as the ratatui bar does
            let more = match self.asks.len() {
                0 | 1 => String::new(),
                n => format!("+{} more · ", n - 1),
            };
            let mut ask = approval_card(&e.who, &e.text, "ask");
            if let Some(body) = e.detail.strip_prefix(&format!("{}\n\n", e.text)) {
                if e.ask.as_ref().is_some_and(|a| a.mcp) {
                    let mut literal = ui::col().key("body");
                    for (n, row) in body.lines().enumerate() {
                        literal = literal.child(ui::text(row.to_owned()).key(format!("line{n}")));
                    }
                    ask = ask.child(literal);
                } else {
                    ask = ask.child(ui::md(body.to_owned()).key("body"));
                }
            }
            if e.ask.as_ref().is_some_and(|a| a.group_commands) {
                ask = ask
                    .prop("ask", serde_json::json!({ "text": AGY_COMMAND_WARNING, "allow": "Allow once", "deny": "Deny", "always": AGY_COMMAND_ANSWERS[1].0 }))
                    .prop("note", format!("{more}Ctrl+A saves approval"));
            } else if e.ask.as_ref().is_some_and(|a| a.mcp) {
                ask = ask
                    .prop("ask", serde_json::json!({ "allow": MCP_ANSWERS[0].0, "always": MCP_ANSWERS[1].0, "deny": MCP_ANSWERS[2].0 }))
                    .prop("note", format!("{more}Ctrl+Y allow once · Ctrl+A saves approval · Ctrl+N deny"));
            } else if self.answers().len() == RULE_ANSWERS.len() {
                ask = ask
                    .prop("ask", serde_json::json!({ "allow": "Allow once", "deny": "Deny", "always": false }))
                    .prop("note", format!("{more}Ctrl+Y allow once · Ctrl+N deny"));
            } else {
                ask = ask.prop("note", format!("{more}Ctrl+Y allow · Ctrl+A always, every member · Ctrl+N deny"));
            }
            dock.push(
                ask.key("ask")
                    .on_action("allow", Msg::Answer(i, true, false))
                    .on_action("always", Msg::Answer(i, true, true))
                    .on_action("deny", Msg::Answer(i, false, false)),
            );
        } else if let Some(card) = self.question_card() {
            dock.push(card);
        }
        // a poll the person has not voted on is over the composer, as
        // omp's ask, so the stream does not lose it; one at
        // a time, the oldest first, the rest in the footer bar; as wide as
        // the stream; a popup as omp's ask: one
        // raised box, its "Poll" tag, the options, the why, then Later and
        // Vote under a hairline
        let mut why_shown = false;
        if let Some((id, card, none)) = self.ballots().into_iter().find(|(id, ..)| !self.put_off.contains(id)) {
            let later = ui::button("Later").key("later").prop("title", "Put it off: its seg in the bar brings it back").on_click(Msg::Later(id));
            // under the options the why, in a field of its own, and Vote:
            // the composer's text after "/vote N n ", as the
            // reply's is (tern sends the keys, not which field has them)
            let text = self.input.text();
            let picked = self.voting().filter(|(v, _)| *v == id).map(|(_, b)| b);
            why_shown = picked.is_some();
            let (why, cursor) = match picked {
                Some(b) => (&text[b..], text[b..self.input.cursor().max(b)].encode_utf16().count()),
                None => ("", 0),
            };
            let field = ui::editor()
                .key("why")
                .role("collab.ballot.why")
                .text(why.to_owned())
                .cursor(cursor)
                // only None of these needs a why
                .placeholder(match picked {
                    None => "Pick an option first",
                    Some(_) if none => "Why none fits (needed)",
                    Some(_) => "Why (optional)",
                })
                .variant(ui::InputVariant::Field)
                .max_lines(4u32)
                .readonly(picked.is_none())
                .sendable(true)
                .on_send(|_| Msg::Cast)
                .on_edit(|e| Msg::WhyEdit(e.from, e.to, e.text.clone(), e.cursor, e.len));
            // Enter sends the composer's "/vote N n why", as Vote does
            let vote = ui::button("Vote").key("vote").variant(ui::ButtonVariant::Primary).disabled(picked.is_none()).keys(["enter"]).on_click(Msg::Cast);
            let foot = buttons_row("foot").child(later).child(vote);
            dock.push(choice_card("ballot", "Poll").child(card).child(field).child(foot).into());
        }
        // the Ctrl+T or Ctrl+O panel: a sheet at the right of the stream,
        // which stays in sight; a click outside it closes it, as Esc does.
        // The person's messages at the left, by their seg.
        let mut layer: Vec<Node<Msg>> = Vec::new();
        let sheet = |key: &str, head: &str, rows: Vec<Node<Msg>>| -> Node<Msg> {
            ui::overlay()
                .key(key.to_owned())
                .head(head.to_owned())
                .side(ui::OverlaySide::Right)
                .size(ui::OverlaySize::Md)
                .prop("actions", serde_json::json!({"outside": "close"}))
                .on_action("close", Msg::ClosePanel)
                .children(rows)
                // after the rows: a slot is a last child
                .end(close_x(true))
                .into()
        };
        match self.panel {
            Some((Panel::Tasks, _)) => {
                let mut board = String::new();
                let _ = self.hub.board(&mut board);
                let mut rows: Vec<Node<Msg>> = Vec::new();
                if let Some(list) = self.checklist(&board, "full") {
                    rows.push(list);
                }
                rows.extend(
                    board
                        .lines()
                        .filter_map(poll_item)
                        .map(|(id, voted, question)| ui::md(format!("**poll {id}** · {voted} voted  \n{question}")).key(format!("poll{id}")).into()),
                );
                rows.extend(self.plan_approval(&board));
                if rows.is_empty() {
                    rows.push(ui::text("no open tasks").key("none").into());
                }
                layer.push(sheet("board", "Tasks", rows));
            }
            Some((Panel::Members, _)) => layer.push(self.members_picker()),
            // one member: its row, then what it said and ran, following the
            // newest as it comes
            Some((Panel::Member(m), _)) => {
                let mut board = String::new();
                let _ = self.hub.board(&mut board);
                let a = &self.agents[m];
                let mut its: Vec<usize> = (0..self.entries.len())
                    .rev()
                    .filter(|&i| {
                        let e = &self.entries[i];
                        (e.agent == Some(m) || e.who == a.name) && !matches!(e.kind, Kind::Ask(_)) && e.under.is_empty()
                    })
                    .take(MEMBER_SHOWN)
                    .collect();
                its.reverse();
                let stream = ui::scroll().key("stream").prop("stick", "end").prop("grow", true).children(its.into_iter().map(|i| self.node(i, false, false)));
                let mut parts = vec![self.agent_row(a, &board)];
                parts.extend(a.init.as_ref().map(cards::session_row));
                parts.push(stream.into());
                layer.push(sheet("member", &format!("@{}", a.name), parts));
            }
            // A failure is not a post to answer. Open its existing card even
            // if it has scrolled out of the transcript's rendered window.
            Some((Panel::Inbox, row)) => layer.push(self.inbox_node(row, None, suggestion_width)),
            Some((Panel::Keys, _)) => layer.push(keys_panel(
                self.paths.data.join(crate::rules::FILE).display().to_string(),
                self.paths.data.join(crate::runtime::agents::ALLOWED).display().to_string(),
            )),
            Some((Panel::Diff, _)) => layer.extend(self.diff_panel()),
            Some((Panel::Branch, _)) => layer.push(self.branch_picker()),
            Some((Panel::Copy, _)) => layer.push(self.copy_picker()),
            Some((Panel::Rewind(i), _)) => layer.push(self.rewind_picker(i)),
            Some((Panel::Plan, _)) => layer.extend(self.plan_panel()),
            Some((Panel::Model(i), _)) => layer.push(self.model_picker(i)),
            Some((Panel::Effort(i), _)) => layer.push(self.effort_picker(i)),
            // a window of its own in the middle, as the Branch picker is,
            // not a sheet at the stream's side
            Some((Panel::Spend, _)) => layer.push(
                ui::overlay()
                    .key("spend")
                    .head("Spend")
                    .size(ui::OverlaySize::Lg)
                    .modal(true)
                    .prop("actions", serde_json::json!({"outside": "close"}))
                    .on_action("close", Msg::ClosePanel)
                    .children(self.spend())
                    .end(close_x(true))
                    .into(),
            ),
            // a subagent's steps, following the newest as they come; its
            // head the Agent call's: whose, which kind, what it was asked
            Some((Panel::Steps, _)) => {
                let mut its: Vec<usize> = (0..self.entries.len()).rev().filter(|&i| self.entries[i].under == self.steps).take(MEMBER_SHOWN).collect();
                its.reverse();
                let head = match self.entries.iter().rfind(|e| e.call == self.steps) {
                    Some(e) => {
                        let kind = e.sub.as_ref().map_or("", |(k, _)| k.as_str());
                        [format!("@{}", e.who), kind.to_owned(), tool_line(&e.text).target.to_owned()]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ")
                    }
                    None => "Subagent".to_owned(),
                };
                let stream = ui::scroll().key("stream").prop("stick", "end").prop("grow", true).children(its.into_iter().map(|i| self.node(i, false, false)));
                layer.push(sheet("steps", &head, vec![stream.into()]));
            }
            Some((Panel::Context, _)) => layer.push(self.context_picker()),
            None => {}
        }
        // tern's composer, as omp builds it: the box is the col's role, the
        // / or @ list rises from the caret in it, the picked item selected
        // as ↑↓ move it
        let mut composer = ui::col().key("line").role("omp.editor");
        let list = self.list();
        if !list.is_empty() {
            let picked = format!("{LIST}.{}", self.pick.min(list.len() - 1));
            // Ctrl+R's words marked in each message it found, each on its
            // own: tern's filter marks the query as one run
            let words: Vec<&str> = if self.searching.is_some() { self.input.text().split_whitespace().collect() } else { Vec::new() };
            let items = list.into_iter().enumerate().map(|(n, (a, b))| ui::item(marked(&a, &words)).key(n).detail(b));
            let list = ui::list()
                .key("list")
                .selected(picked)
                .max_lines(LIST_LINES)
                .children(items)
                .on_select(|id| Msg::Pick(id.rsplit('.').next().and_then(|n| n.parse().ok()).unwrap_or(0)));
            layer.push(
                ui::overlay()
                    .key("ac")
                    .role("omp.autocomplete")
                    .prop("anchor", serde_json::json!({"caret": EDITOR}))
                    .prop("size", "md")
                    .child(ui::col().key("sel").role("omp.select").child(list))
                    .into(),
            );
        }
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        // omp's activity row over the tray: while members work, a spinner,
        // the time since the first of them started, how many work and who
        // waits for the person, by name, as a card can be out of view (what
        // each does is on its card); the board's pill at its
        // right (the task in work and how many are done; a click opens the
        // whole list)
        let mut activity = ui::row().key("activity").role("omp.hud.activity");
        let busy: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking)).collect();
        if let Some(since) = busy.iter().filter_map(|a| a.since).min() {
            let working = busy.iter().filter(|a| a.status == Status::Working).count();
            let asking: Vec<String> = busy.iter().filter(|a| a.status == Status::Asking).map(|a| format!("@{}", a.name)).collect();
            let mut label = Vec::new();
            if working > 0 {
                label.push(format!("{working} working"));
            }
            if !asking.is_empty() {
                label.push(format!("{} {} for you", asking.join(", "), if asking.len() == 1 { "waits" } else { "wait" }));
            }
            let label = label.join(" · ");
            // the spinner is collab's bloom in pixels; tern's ring
            // until the blob is there
            let spin: Node<Msg> = match &self.surface.spin {
                Some(blob) => ui::image().blob(blob.clone()).w(18.0).h(18.0).alt("working").key("spin").role("collab.spin").into(),
                None => ui::spinner().key("spin").style(ui::SpinnerStyle::Orbit).into(),
            };
            let working = ui::row()
                .key("working")
                .role("omp.working")
                .child(spin)
                .child(ui::node("elapsed").key("time").prop("age", since.elapsed().as_millis() as u64))
                .child(ui::text("|").key("sep").role("omp.working.sep"))
                .child(ui::text(label).key("label").role("omp.working.label"));
            activity = activity.child(ui::col().key("status").role("omp.hud.status").child(working));
        }
        // only while a task waits on the board (open, held, in review or
        // scheduled): with all done, it would say "All done" for good
        let waits = || board.lines().any(|l| board_item(l).is_some());
        if let Some(hud) = self.checklist(&board, "hud").filter(|_| self.panel.is_none() && waits()) {
            activity = activity.child(hud.role("omp.hud.todo"));
        }
        // omp's progress rows over the activity: each check collab runs, and
        // for how long, where it was silent until it passed or failed
        let checks = self.hub.checks();
        if !checks.is_empty() {
            let rows = checks.into_iter().map(|(id, at)| -> Node<Msg> {
                ui::row()
                    .key(format!("c{id}"))
                    .role("omp.hud.progress")
                    .prop("justify", "end")
                    .prop("gap", "sm")
                    .prop("align", "center")
                    .child(ui::text(ui::span(format!("check · task {id}")).style(ui::Token::Dim)).key("label").prop("wrap", "none"))
                    .child(ui::progress().key("bar").prop("value", serde_json::Value::Null).prop("max", serde_json::json!({"w": "18ch"})))
                    .child(ui::node("elapsed").key("time").prop("age", at.elapsed().as_millis() as u64).prop("format", "short"))
                    .into()
            });
            dock.push(ui::col().key("checks").role("collab.checks").children(rows).into());
        }
        if let Some(reviews) = self.review_row(&board) {
            dock.push(reviews);
        }
        // the members as tern's tray joined to the composer, under its
        // status row
        dock.push(activity.into());
        // omp's queue: the person's posts a member has not got yet (busy,
        // or held for a restart), and whom each waits on
        let queued = self.queued();
        if !queued.is_empty() {
            // the one Alt+↑ takes back says so, as omp's queue does
            let editable = queued.iter().rev().map(|q| q.0).find(|&id| self.cancellable(id));
            let items = queued.into_iter().map(|(id, body, who)| -> Node<Msg> {
                let cancel = self.cancellable(id) && Some(id) != editable;
                let edit = (Some(id) == editable).then(|| {
                    ui::row().key("edit").prop("align", "center").prop("gap", "xs").child(ui::kbd(["alt", "up"]).key("keys")).child(
                        ui::button("Edit")
                            .variant(ui::ButtonVariant::Quiet)
                            .key("btn")
                            .size(ui::ButtonSize::Sm)
                            .prop("title", "Take it back to mend; no member has it yet")
                            .on_click(Msg::CancelQueued(id)),
                    )
                });
                ui::row()
                    .key(format!("q{id}"))
                    .role("omp.queue.item")
                    .prop("align", "center")
                    .prop("gap", "sm")
                    .child(ui::icon("corner-down-right").key("icon"))
                    .child(ui::text(body.lines().next().unwrap_or_default().to_owned()).key("text"))
                    .child(ui::text(format!("waits for {}", who.join(" "))).key("count").role("omp.queue.count"))
                    // quiet icons, their names as tooltips: buttons were too
                    // loud on the row
                    .child(
                        ui::button("")
                            .icon("send")
                            .variant(ui::ButtonVariant::Quiet)
                            .key("steer")
                            .size(ui::ButtonSize::Sm)
                            .prop("title", "Steer: stop their turns, so it reaches them now")
                            .on_click(Msg::SteerQueued(who.iter().map(|w| w.trim_start_matches('@').to_owned()).collect())),
                    )
                    // only while no member has it
                    .children(cancel.then(|| {
                        ui::button("")
                            .icon("x")
                            .variant(ui::ButtonVariant::Quiet)
                            .key("cancel")
                            .size(ui::ButtonSize::Sm)
                            .prop("title", "Cancel: take it back to mend; no member has it yet")
                            .on_click(Msg::CancelQueued(id))
                    }))
                    .children(edit)
                    .into()
            });
            dock.push(ui::col().key("queue").role("omp.queue").children(items).into());
        }
        // nothing said yet: collab's welcome in place of its intro; any
        // other line, as /help's answer, ends it. It names the members, so
        // their tray waits.
        let fresh = self.first_screen();
        // what each member thinks the person writes next, newest first: a
        // click puts it in the empty composer, to edit before it goes
        if self.input.is_empty() && self.replying().is_none() && !why_shown && !self.ghosts.is_empty() {
            const TAB_HINT: &str = "⇥ Tab  ";
            let items: Vec<_> = self
                .ghosts
                .iter()
                .rev()
                .take(VISIBLE_SUGGESTIONS)
                .enumerate()
                .map(|(i, g)| {
                    let label = if i == 0 && self.searching.is_none() {
                        let width = suggestion_width.saturating_sub(unicode_width::UnicodeWidthStr::width(TAB_HINT));
                        format!("{TAB_HINT}{}", suggestion_label(g, width))
                    } else {
                        suggestion_label(g, suggestion_width)
                    };
                    next_chip(format!("next{i}"), ui::Suggestion::new(label).id(g.clone()).icon("sparkles"), g)
                })
                .collect();
            dock.push(ui::row().key("next").role("collab.next").children(items).into());
        }
        if !fresh && !self.surface.no_tray {
            dock.push(self.tray(&board));
        }
        // a reply being written shows in its box only, not here too
        // and a vote's why in its card's field
        let (text, cursor) = if self.replying().is_some() || why_shown { ("", 0) } else { (self.input.text(), self.input.cursor()) };
        let cursor: usize = text[..cursor].chars().map(char::len_utf16).sum();
        let mut ed = ui::editor()
            .key("ed")
            .text(text.to_owned())
            .cursor(cursor)
            .placeholder(if self.searching.is_some() {
                "Search what you sent (Esc: your draft back)"
            } else {
                "Message the group (@name for one member; / for commands)"
            })
            .sendable(true)
            .on_send(|t| Msg::Send(t.to_owned()))
            .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len))
            .on_focus(Msg::Focus);
        if self.tern_question_editing() {
            ed = ed.readonly(true);
        }
        if self.input.all() && !text.is_empty() {
            ed = ed.anchor(0usize);
        }
        // the rest of a message sent before, for Tab or →
        if !why_shown && let Some(g) = self.history_ghost() {
            // only its line's rest, cut: a long paste sent before is not
            // drawn whole past the box (Tab still takes all of it)
            let mut shown: String = g.lines().next().unwrap_or_default().chars().take(60).collect();
            if shown.len() < g.len() {
                shown.push('…');
            }
            ed = ed.ghost(shown);
        }
        // a picked reference stands out in its kind's colour
        let decor = self.ref_decor(text);
        if !decor.is_empty() {
            ed = ed.decor(decor);
        }
        let address = self.draft_address();
        if let Some((name, member, _)) = address {
            composer = composer.child(Self::address_chip(name, member));
        } else if self.sign_in.is_none() {
            // Tern 0.9.54 adds a blank lead when the editor is the first child of omp.editor.
            composer = composer.child(ui::col().key("lead").hidden(true));
        }
        if self.sign_in.is_none() {
            composer = composer.child(ed);
        }
        composer = composer.child(self.composer_bar(address.is_none()));
        dock.push(composer.into());
        let mut bar = ui::status().key("bar").prop("transparent", true);
        if self.surface.wide {
            bar = bar.role("collab.beside");
        }
        // a narrowed stream says so, or what is not shown seems gone
        let only = match self.filter {
            Filter::All => None,
            Filter::Group => Some("group only".to_owned()),
            Filter::Agent(i) => Some(format!("@{} only", self.agents[i].name)),
        };
        if let Some(only) = only {
            bar = bar.child(
                ui::seg(format!("{only} · click for all")).key("filter").tone(Tone::Accent).prop("icon", "funnel-x").prop("priority", 2).on_click(Msg::ShowAll),
            );
        }
        // an open poll, so it is not forgotten; one the person has not voted
        // on waits in the warning tone, and a click makes its card the one
        // over the composer and shows the post that opened it
        let mut options = Vec::new();
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            let Ok(n) = id.parse::<i64>() else { continue };
            let seg = if self.hub.ballot(n, &self.opts.human, &mut options).unwrap_or(false) {
                ui::seg(format!("poll {id} · vote · {}", cut(question, 28))).tone(Tone::Warning).on_click(Msg::Ballot(n))
            } else {
                ui::seg(format!("poll {id} {voted} {}", cut(question, 28))).tone(Tone::Info)
            };
            bar = bar.child(seg.key(format!("poll{id}")).side(Side::Right).prop("icon", "list-checks"));
        }
        // a pause stands out until a click on it, or /resume, ends it
        if self.paused {
            let n = self.held.len();
            let label = if n == 0 { "Paused".to_owned() } else { format!("Paused · {n} waiting") };
            bar = bar.child(
                ui::seg(label)
                    .key("paused")
                    .side(Side::Right)
                    .tone(Tone::Warning)
                    .prop("icon", "pause")
                    .prop("title", "Resume: send the members what waits")
                    .on_click(Msg::Resume),
            );
        }
        // the restart stands out, green as a go: a new build waits on it,
        // and a click runs it; it takes the Keys seg's place
        if let Some((r, _)) = self.restart_label() {
            let mut seg = ui::seg(r.trim_start_matches("⟳ ").to_owned()).key("restart").side(Side::Right).tone(Tone::Success).prop("icon", "repeat");
            if !self.building && !self.waiting {
                seg = seg.on_click(Msg::Restart);
            }
            bar = bar.child(seg);
        } else if !fresh {
            // the keys and commands, a click away, so none has to be known first
            bar = bar.child(ui::seg("Help").key("keys").side(Side::Right).prop("icon", "keyboard").on_click(Msg::Keys));
        }
        bar = bar.child(ui::seg("Exit").key("exit").side(Side::Right).prop("title", "Close Collab · Ctrl+D").on_click(Msg::Exit));
        dock.push(bar.into());
        if self.tape {
            layer.push(self.tape());
        }
        if let Some(group) = &self.sign_in {
            layer.push(group.window.tern(&self.sign_in_waiting(), Msg::SignInAction));
        }
        if fresh {
            // a release's notes stay, under it, centred with it as one block
            let mut news = (0..self.entries.len()).filter(|&i| super::super::is_update(&self.entries[i])).map(|i| self.node(i, false, false)).peekable();
            let mut welcome = self.welcome();
            if news.peek().is_some() {
                welcome = welcome.child(ui::col().key("news").role("collab.news").children(news));
            }
            main = vec![welcome.into()];
        }
        let view = View::new().main(ui::col().children(main)).dock(dock);
        if layer.is_empty() { view } else { view.layer(ui::col().children(layer)) }
    }

    /// The person's posts that wait for a member: queued for its turn's end
    /// or held for a restart; each once, oldest first, with whom it waits for.
    pub(in crate::tui) fn queued(&self) -> Vec<(i64, String, Vec<String>)> {
        let from = format!("@{} wrote to ", self.opts.human);
        // one the member already read in the group (read, a refused post)
        // is not waiting any more: its turn's end drops it
        let waiting = self.agents.iter().filter(|a| !a.removed && !a.queue.is_empty()).flat_map(|a| {
            let seen = self.hub.seen(&a.name);
            a.queue.iter().filter(move |(id, _)| *id > seen).map(move |(_, t)| (a.name.as_str(), t.as_str()))
        });
        let held = self.held.iter().map(|(n, _, t)| (n.as_str(), t.as_str()));
        let mut out: Vec<(i64, String, Vec<String>)> = Vec::new();
        for (name, text) in waiting.chain(held) {
            let Some((id, rest)) = text.strip_prefix("[collab] #").and_then(|t| t.split_once(' ')) else { continue };
            let (Ok(id), Some(body)) = (id.parse::<i64>(), rest.strip_prefix(from.as_str()).and_then(|r| r.split_once(":\n")).map(|(_, b)| b)) else {
                continue;
            };
            let body = body.rsplit_once("\n\nCall `read`").map_or(body, |(b, _)| b);
            match out.iter_mut().find(|q| q.0 == id) {
                Some(q) => q.2.push(format!("@{name}")),
                None => out.push((id, body.to_owned(), vec![format!("@{name}")])),
            }
        }
        out.sort_by_key(|q| q.0);
        out
    }

    /// The first screen, collab's own: its logo, the
    /// bloom, the name and version, the members, a tip.
    fn welcome(&self) -> ui::Col<Msg> {
        let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| format!("@{}", a.name)).collect();
        brand(ui::col().key("welcome").role("collab.welcome"), self.logo.as_ref())
            .child(ui::text(names.join("  ")).key("members").role("collab.members"))
            .child(ui::text(format!("{} · /help", self.wakes())).key("tip").role("collab.tip"))
    }

    /// The composer's bar, as omp's: where the group works at the left
    /// (tern puts the folder in it, collab the branch); at the right Stop
    /// while a member works, else the send key.
    fn address_chip(name: &str, member: Option<&Agent>) -> Node<Msg> {
        let mut row = ui::row()
            .key("address")
            .role("omp.composer.to")
            .prop("ref", name)
            .prop("align", "center")
            .prop("gap", "xs")
            .child(ui::text(format!("@{name}")).key("name").role("omp.composer.to.name").prop("wrap", "none"));
        if let Some(member) = member {
            let (status, text) = match member.status {
                Status::Idle => ("done", "Idle"),
                Status::Working => ("running", "Working"),
                Status::Asking => ("running", "Waiting for approval"),
                Status::NotStarted | Status::Exited => ("stopped", "Off"),
            };
            row = row.prop("status", status).child(ui::text(text).key("state").role("omp.composer.to.doing").prop("wrap", "none").prop("truncate", "end"));
        }
        row.child(
            ui::button("Clear address")
                .key("clear")
                .size(ui::ButtonSize::Sm)
                .variant(ui::ButtonVariant::Quiet)
                .keys(["escape"])
                .prop("title", "Clear the address (Esc)")
                .prop("actions", serde_json::json!({"click": "composer.to.clear"}))
                .on_click(Msg::ClearAddress(name.to_owned())),
        )
        .into()
    }

    pub(super) fn composer_bar(&self, show_recipients: bool) -> Node<Msg> {
        let mut place = ui::status().key("extras").role("omp.composer.extras").prop("transparent", true).prop("grow", 1);
        // the person's inbox, first under the prompt, as the ratatui rule
        // has it: what is unread in the warning tone (it shows
        // on the icon); a click opens the posts to the person. An envelope:
        // tern's icon set has none, so its Nerd Font glyph, which tern draws
        // as an icon in the text; with no icon slot the tone shows on the
        // text, as its span's color. Its key in its hover tip and in
        // /help, not on the bar.
        let n = self.unread.len() + self.unseen_failures().count();
        let inbox = if n == 0 {
            ui::seg(format!("{ENVELOPE}messages"))
        } else {
            ui::seg(ui::span(format!("{ENVELOPE}messages · {n} new")).style(ui::Token::Warning)).tone(Tone::Warning)
        };
        // on the welcome there is nothing in it, and the keys are in its tip's /help
        if !self.first_screen() || n > 0 {
            place = place.child(inbox.key("unread").prop("title", "My Messages  Ctrl+P").on_click(Msg::Inbox));
        }
        if !self.head.is_empty() {
            place = place.child(
                ui::seg(self.head.clone())
                    .key("head")
                    .prop("icon", "git-branch")
                    .prop("title", "Recent commits and the members' branches")
                    .on_click(Msg::Branch),
            );
        }
        // who the message goes to, as the ratatui rule says it: a name that
        // is no member's stands out before it is sent; not for
        // a reply, which goes to its post's writer, nor a vote's
        // why, which is a /vote and so goes to no one
        if show_recipients
            && !self.input.is_empty()
            && self.replying().is_none()
            && let Some(to) = self.recipients()
        {
            // the bar draws a seg's text, not its tone: the color is the span's
            let text = if to.starts_with("→ no one") {
                ui::span(to).style(ui::Token::Warning).into()
            } else if to.starts_with("interrupts") {
                ui::span(to).style(ui::Token::Accent).into()
            } else {
                ui::Text::from(to)
            };
            place = place.child(ui::seg(text).key("to"));
        }
        // each reference picked, by its icon, in its colour: it was taken
        // and, hovered, what it is: its title and where it stands
        let gh = self.gh_refs.borrow();
        let picked = super::super::refs::tokens(self.input.text());
        let mut board = String::new();
        if !picked.is_empty() {
            let _ = self.hub.board(&mut board);
        }
        let tasks = super::super::refs::board_tasks(&board);
        let now = chrono::Utc::now().timestamp();
        for (i, (_, _, scheme, n)) in picked.into_iter().enumerate() {
            let (icon, name) = super::super::refs::chip(scheme, n);
            let text = ui::span(name).style(super::super::refs::style(scheme, n, &gh.refs));
            let mut seg = ui::seg(text).key(format!("ref.{i}")).prop("icon", icon);
            let task = || self.hub.read(|s| s.task(n as i64)).ok().flatten().map(|(status, owner, title, _)| (status, owner, title));
            let message = || {
                let e = self.entries.iter().find(|e| e.post == n as i64)?;
                let body = e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or(e.text.as_str(), |(_, b)| b);
                Some((e.who.clone(), body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_owned()))
            };
            if let Some((title, line)) = super::super::refs::card(scheme, n, &tasks, task, &gh.refs, message, now) {
                let card: ui::Col<Msg> =
                    ui::col().child(ui::text(ui::span(title).style(ui::Token::Strong))).child(ui::text(ui::span(line).style(ui::Token::Muted)));
                seg = seg.hovercard(card);
            }
            place = place.child(seg);
        }
        drop(gh);
        // a context near its compaction, while the tray is folded and its
        // cards' meters do not show: as the ratatui status line,
        // from 70%, in the error tone from 90%
        if self.quiet() {
            for a in self.agents.iter().filter(|a| !a.removed && a.window > 0) {
                let share = a.context * 100 / a.window;
                if share >= 70 {
                    let tone = if share >= 90 { ui::Token::Error } else { ui::Token::Warning };
                    let text = ui::span(format!("@{} context {share}%", a.name)).style(tone);
                    place = place.child(ui::seg(text).key(format!("context.{}", a.name)));
                }
            }
        }
        // the group's spend at a glance, as the ratatui status line has it;
        // each member's own is on its tray card
        // before it, the members' window, where each one's model and effort
        // switch
        let members = self.agents.iter().filter(|a| !a.removed).count();
        if members > 0 {
            place = place.child(
                ui::seg(if members == 1 { "1 member".to_owned() } else { format!("{members} members") })
                    .key("crew")
                    .prop("icon", "users")
                    .prop("title", "Each member's model and effort  Ctrl+O")
                    .on_click(Msg::Members),
            );
        }
        let usage = self.group_usage(self.agents.iter().filter(|a| !a.removed)).compact();
        if !usage.is_empty() {
            place = place.child(ui::seg(usage).key("spend").tone(Tone::Muted).prop("title", "Reported USD and recorded tokens").on_click(Msg::Spend));
        }
        let working = self.agents.iter().any(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking));
        let end: Node<Msg> = if working {
            ui::text("").key("stop").role("omp.composer.stop").prop("title", "Stop every member at work").on_click(Msg::StopAll).into()
        } else {
            ui::node("kbd").key("send").role("omp.composer.send").prop("keys", serde_json::json!(["enter"])).prop("title", "Send  ⏎").on_click(Msg::Submit)
        };
        ui::row().key("bar").role("omp.composer.bar").prop("align", "center").prop("gap", "sm").child(place).child(end).into()
    }

    /// The references in the composer's `text` as tern's styled ranges
    /// (UTF-16): a pull request or issue by its state, a task, a message.
    fn ref_decor(&self, text: &str) -> Vec<ui::Decor> {
        let gh = self.gh_refs.borrow();
        let u16_at = |b: usize| text[..b].encode_utf16().count();
        super::super::refs::tokens(text)
            .into_iter()
            .map(|(s, e, scheme, n)| ui::Decor { from: u16_at(s), to: u16_at(e), s: super::super::refs::style(scheme, n, &gh.refs).into(), fx: None })
            .collect()
    }
}

/// One member's next-message chip and its close button at the right:
/// a click on the chip takes it, a click on the button drops it. Tern's
/// `suggestions` has no close action, so each chip is its own node beside
/// its own button.
fn next_chip(key: String, chip: ui::Suggestion, id: &str) -> Node<Msg> {
    ui::row()
        .key(key)
        .role("collab.next.chip")
        .child(ui::suggestions().key("chip").items(vec![chip]).on_activate(|g| Msg::Suggest(g.to_owned())))
        .child(
            ui::button("")
                .icon("x")
                .variant(ui::ButtonVariant::Quiet)
                .key("close")
                .role("collab.next.close")
                .size(ui::ButtonSize::Sm)
                .prop("title", "Close this suggestion")
                .on_click(Msg::Unsuggest(id.to_owned())),
        )
        .into()
}
impl App {
    pub(super) fn inbox_node(&self, row: u16, side_key: Option<&str>, suggestion_width: usize) -> Node<Msg> {
        let key = side_key.unwrap_or("inbox");
        let inbox = |rows: Vec<Node<Msg>>, end: Node<Msg>| -> Node<Msg> {
            ui::overlay()
                .key(key)
                .head("My messages")
                // one size, Branch's (collab.css), whether a list or a post
                .role("collab.inbox")
                .size(ui::OverlaySize::Lg)
                .modal(true)
                .prop("actions", serde_json::json!({"outside": "close"}))
                .on_action("close", Msg::ClosePanel)
                .children(rows)
                .end(end)
                .into()
        };
        let split = || {
            ui::button("")
                .key("beside")
                .icon(ui::Icon::Split)
                .variant(ui::ButtonVariant::Quiet)
                .size(ui::ButtonSize::Sm)
                .title("Open beside collab")
                .aria("Open beside collab")
                .disabled(self.surface.inbox_opening)
                .on_click(Msg::InboxBeside)
        };
        let offer = side_key.is_none() && self.surface.inbox_offer;
        let header = |nav: ui::Row<Msg>, esc: bool| -> Node<Msg> {
            let nav = if offer { nav.child(split()) } else { nav };
            nav.child(close_x(esc).key("x")).into()
        };
        match self.reply_index() {
            Some(i) if self.inbox_failure(i) => {
                let nav = buttons_row("nav").child(ui::button("← Back").key("back").size(ui::ButtonSize::Sm).keys(["esc"]).on_click(Msg::Read(None)));
                inbox(vec![self.node(i, false, false)], header(nav, false))
            }
            // a post read whole in the sheet: back to the list,
            // or to where it is in the stream
            Some(i) => {
                // its whole conversation, oldest first: what it answers and
                // the answers to it, the person's own at the other side
                let posts = self.conversation(i).into_iter().map(|(j, time, body)| {
                    let e = &self.entries[j];
                    let m = ui::message().key(j).prop("time", time).prop("chatPart", "reply").child(ui::md(body).key("t"));
                    // a plan is reviewed from here too, as from its card in
                    // the stream
                    let m = if let Some(p) = self.plan_review_at(j) { m.child(self.plan_buttons(p)) } else { m };
                    // and a task that waits for their review
                    let m = match self.review_for_me(e).then(|| done_task(e)).flatten() {
                        Some(id) => m.child(self.review_buttons(id)),
                        None => m,
                    };
                    match e.kind {
                        Kind::Mine => m.prop("author", "you").prop("side", "end"),
                        _ => super::transcript::with_copy(m)
                            .prop("author", format!("@{}", e.who))
                            .prop("side", "start")
                            .variant(ui::MessageVariant::Bubble)
                            .avatar(ui::avatar(e.who.clone()).seed(e.who.clone()).size(ui::AvatarSize::Sm)),
                    }
                });
                let posts = ui::scroll().key("thread").prop("stick", "end").prop("grow", true).children(posts);
                // the reply answers its newest post not the person's
                let e = self.replying().unwrap_or(&self.entries[i]);
                // in the head, so a long post needs no scroll back up to them
                let nav = buttons_row("nav")
                    // Esc goes back here, so the × draws no keycap
                    .child(ui::button("← Back").key("back").size(ui::ButtonSize::Sm).keys(["esc"]).on_click(Msg::Read(None)))
                    .child(ui::button("Show in stream").key("goto").size(ui::ButtonSize::Sm).on_click(Msg::Goto(i)));
                // under it the reply, written in the composer's text: tern
                // sends the keys, not which field has them
                let text = self.input.text();
                let cursor: usize = text[..self.input.cursor()].chars().map(char::len_utf16).sum();
                let reply = ui::editor()
                    .key(if side_key.is_some() { format!("reply-{}", e.post) } else { "reply".into() })
                    .text(text.to_owned())
                    .cursor(cursor)
                    .placeholder(format!("Reply to @{}", e.who))
                    .variant(ui::InputVariant::Field)
                    .max_lines(8u32)
                    .sendable(true)
                    .on_send(|t| Msg::Send(t.to_owned()))
                    .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len));
                let mut parts = vec![posts.into()];
                // what that member thinks the person answers, a chip to take
                let theirs = format!("@{} ", e.who);
                if let Some(g) = self.ghosts.iter().find(|g| g.starts_with(&theirs))
                    && text.is_empty()
                {
                    let chip = ui::Suggestion::new(suggestion_label(&g[theirs.len()..], suggestion_width)).id(g.clone()).icon("sparkles");
                    parts.push(next_chip("next".into(), chip, g));
                }
                parts.push(reply.into());
                inbox(parts, header(nav, false))
            }
            None => {
                // the posts to the person as a mail list: a row a post, newest first, who
                // and its kind, its first line, its time and "new" while
                // unread; a click shows it whole here, as Enter on the row
                // ↑↓ pick
                let rows = self.inbox();
                let picked = rows.get(row as usize).or(rows.last()).map(|r| format!("layer.{key}.posts.{}", r.0)).unwrap_or_default();
                let mine: Vec<Node<Msg>> = rows
                    .into_iter()
                    .map(|(i, who, first, unread)| {
                        let e = &self.entries[i];
                        // unread with a dot, in bold and "new" in the seg's
                        // color, as a mail list's; read ones quiet
                        let (who, when) = match unread {
                            true => (
                                vec![ui::span("● ").style(ui::Token::Accent), ui::span(who).style(ui::Token::Strong)],
                                vec![ui::span("new").style(ui::Token::Warning), ui::span(format!(" · {}", self.surface.clock(&e.at)))],
                            ),
                            false => (vec![ui::span(who).style(ui::Token::Muted)], vec![ui::span(self.surface.clock(&e.at))]),
                        };
                        ui::item(who).key(i).detail(first).value(when).into()
                    })
                    .collect();
                let body: Node<Msg> = if mine.is_empty() {
                    ui::empty("Nothing for you yet").key("none").prop("icon", "inbox").text("Posts that mention you show here.").into()
                } else {
                    ui::list().key("posts").selected(picked).children(mine).on_select(|id| Msg::Read(id.rsplit('.').next().and_then(|n| n.parse().ok()))).into()
                };
                let end = if offer { header(buttons_row("nav"), true) } else { close_x(true).into() };
                inbox(vec![body], end)
            }
        }
    }
}
