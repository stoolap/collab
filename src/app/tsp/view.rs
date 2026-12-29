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

//! The tern screen as a whole: its surface and layout, the stream's rows
//! and the first screen.

use super::overlays::browser_invite;
use super::*;
use crate::app::decision::{Decision, DecisionFrame};

impl App {
    /// The terminal summarizes runs in their last row. Tern folds the
    /// original steps, so it also needs the calls that row stands for.
    pub(super) fn tern_visible(&self, e: &super::super::Entry, all: bool) -> bool {
        if all || self.filter == Filter::All {
            return !e.inbox_only
                && !matches!(e.kind, Kind::Ask(_))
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

    /// Whether an entry after `row` that Tern draws ends its work fold.
    pub(in crate::app) fn closes_tern_work_after(&self, row: usize) -> bool {
        self.entries[row + 1..].iter().any(|e| self.tern_visible(e, true) && !self.joins_work(e))
    }

    /// The same boundaries as Tern: work, quiet notices, then any reply,
    /// prompt, turn receipt or actionable notice ends the run.
    fn joins_work(&self, e: &super::super::Entry) -> bool {
        match e.kind {
            Kind::Thinking => true,
            Kind::Tool(_) => !self.is_personal_shell(e),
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
            if self.task_review(id).is_some() {
                let review = ui::button(format!("Review task {id}")).key(format!("review{id}")).size(ui::ButtonSize::Sm).variant(ui::ButtonVariant::Primary);
                let reviews = row.take().unwrap_or_else(|| buttons_row("reviews").role("collab.reviews").prop("justify", "end"));
                row = Some(reviews.child(review.title(format!("Task {id} waits for your review: open its Diff")).on_click(Msg::Diff(id))));
            }
        }
        row.map(Into::into)
    }

    /// The transcript in `main`; the permission ask, the composer and the
    /// members' state in `dock`.
    #[cfg(test)]
    pub(in crate::app) fn view(&self) -> View<Msg> {
        self.view_at(Instant::now())
    }

    #[cfg(test)]
    pub(super) fn view_at(&self, now: Instant) -> View<Msg> {
        self.view_for_frame(DecisionFrame::Drawn(now))
    }

    pub(super) fn view_for_tern(&self, before: Option<super::frames::Seen>, now: Instant) -> View<Msg> {
        self.screen_view(before, now, None, None)
    }

    pub(super) fn view_for_web(&self, before: Option<super::frames::Seen>, now: Instant, folder: &[Node<Msg>]) -> View<Msg> {
        self.screen_view(before, now, None, Some(folder))
    }

    pub(in crate::app) fn local_tern_view(&self, before: Option<super::frames::Seen>, now: Instant) -> View<Msg> {
        self.screen_view(before, now, self.commands.web.as_ref(), None)
    }

    fn screen_view(
        &self,
        before: Option<super::frames::Seen>,
        now: Instant,
        link: Option<&super::super::browser_link::Link>,
        folder: Option<&[Node<Msg>]>,
    ) -> View<Msg> {
        // The SDK puts the pending view into the next frame, even if it
        // cannot send that frame until an ack releases credit.
        let written = before.map(|seen| seen.written).or_else(|| self.surface.wire.tracking().then_some(0));
        self.screen(written.map_or(DecisionFrame::Drawn(now), |s| DecisionFrame::AwaitingAck(s + 1)), now, link, folder)
    }

    /// The hidden frame borrows the selection until the person sees it.
    /// Unlike read(), this leaves the draft, unread list and hold alone.
    pub(super) fn hidden_view(&mut self, question: Option<usize>, before: Option<super::frames::Seen>, now: Instant) -> View<Msg> {
        let (panel, reading) = (self.panel, self.reading);
        if let Some(i) = question {
            self.panel = Some((Panel::Inbox, 0));
            self.reading = Some(i);
        }
        let view = self.view_for_tern(before, now);
        (self.panel, self.reading) = (panel, reading);
        self.show_decisions([None; 3], now);
        view
    }

    #[cfg(test)]
    pub(super) fn view_for_frame(&self, frame: DecisionFrame) -> View<Msg> {
        let now = match frame {
            DecisionFrame::Drawn(now) => now,
            DecisionFrame::AwaitingAck(_) => Instant::now(),
        };
        self.screen(frame, now, None, None)
    }

    fn screen(&self, frame: DecisionFrame, now: Instant, link: Option<&super::super::browser_link::Link>, folder: Option<&[Node<Msg>]>) -> View<Msg> {
        #[cfg(test)]
        // Some test scenes mix browser details with a Tern layout.
        let role_target = (folder.is_some() == self.surface.browser).then_some(self.surface.browser);
        self.front_drawn(frame);
        // Leave room for the icon and Tab hint. The composer stops growing
        // before a wide pane does.
        let suggestion_width = if self.surface.cols == 0 { 64 } else { self.surface.cols.saturating_sub(12).min(72) as usize };
        let mut main = self.transcript();
        let mut dock: Vec<Node<Msg>> = Vec::new();
        let warning_link = if self.surface.browser { self.commands.web.as_ref() } else { link };
        let warning = warning_link.and_then(|link| link.warning.as_deref());
        self.dock_toasts(&mut dock, warning.is_some());
        if let Some(warning) = warning {
            dock.push(
                ui::node("toast").key("browser-update").prop("text", super::super::browser_link::UPDATE_FAILED).prop("sub", warning).prop("tone", "info"),
            );
        }
        let (why_shown, shown_poll) = self.decision_cards(&mut dock);
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let web = folder.is_some();
        let mut layer = Vec::new();
        let member_detail = match self.panel {
            Some((Panel::Member(i), _)) if web && !self.agents[i].removed => Some((i, self.member_detail(&self.agents[i], &board))),
            _ => None,
        };
        if web {
            layer.push(self.member_bar(&board, member_detail.as_ref().map(|(i, detail)| (*i, detail))));
        }
        self.panel_overlays(&mut layer, suggestion_width, &board, web, member_detail.map(|(_, detail)| detail));
        self.autocomplete_overlay(&mut layer);
        let mut stream_end = Vec::new();
        self.dock_status(&mut dock, &board, web.then_some(&mut stream_end));
        let shell_result = self.shell_dock(now, web);
        let fresh = self.dock_composer(&mut dock, &board, why_shown, suggestion_width, folder, shell_result);
        if self.tape {
            layer.push(if self.surface.browser { self.web_task_tape(&board) } else { self.tape() });
        }
        if let Some(group) = &self.sign_in {
            layer.push(group.window.tern(&self.sign_in_waiting(), Msg::SignInAction, web));
        }
        if let Some(window) = &self.other_endpoints {
            layer.push(window.tern(web));
        }
        layer.extend(self.askpass_tern(Msg::AskpassAction, web));
        let invite = link.and_then(|link| link.window.as_ref());
        if let Some(invite) = invite {
            layer.push(browser_invite(invite));
        }
        if self.close_screen.confirming {
            layer.push(self.close_question(web));
        }
        if fresh {
            // a release's notes stay, under it, centred with it as one block
            let mut news = (0..self.entries.len()).filter(|&i| super::super::is_update(&self.entries[i])).map(|i| self.node(i, false, false)).peekable();
            let mut welcome = self.welcome();
            if news.peek().is_some() {
                welcome = welcome.child(ui::col().key("news").role("collab.news").gap(ui::Gap::Sm).children(news));
            }
            // Tern centers both, so a card would cut the logo and the lines under it
            if !web && layer.iter().any(|node| node.props().get("role").is_some_and(|role| role == StartScreen::OVERLAY)) {
                welcome = welcome.prop("hidden", true);
            }
            main = vec![welcome.into()];
        }
        main.extend(stream_end);
        let shown = if self.secret_window() || self.tape || self.tern_question_editing() {
            [None; 3]
        } else {
            let plan = self.panel.filter(|(panel, _)| *panel == Panel::Plan).and_then(|_| self.plan_decision());
            [self.ask_serial().map(Decision::Ask), shown_poll, plan]
        };
        self.record_decisions(shown, frame);
        let dock = if web { self.surface.typed.on(dock) } else { dock.into() };
        let view = View::new().main(ui::col().children(main)).dock(dock);
        let view = if layer.is_empty() { view } else { view.layer(ui::col().children(layer)) };
        #[cfg(test)]
        if invite.is_none() {
            super::web_registry::check(&view, role_target);
        }
        view
    }

    fn transcript(&self) -> Vec<Node<Msg>> {
        let mut shown: Vec<usize> = self.tern_drawn(false).collect();
        // a message right after another of the same author's continues it
        // a closing note names its member in itself: it neither continues
        // a message nor is continued
        let said = |i: usize| matches!(self.entries[i].kind, Kind::Mine | Kind::Post { .. } | Kind::Text) && !self.closing_note(i);
        // the latest reply keeps its actions up
        let latest = shown.iter().copied().find(|&i| matches!(self.entries[i].kind, Kind::Post { .. } | Kind::Text));
        let mut prev: Option<usize> = None;
        let mut main: Vec<Node<Msg>> = Vec::new();
        let mut notices: Vec<usize> = Vec::new();
        let mut run = None;
        let mut reads = None::<super::reads::ReadGroups<'_>>;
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
            let kind = |j: usize| Some(self.entries[j].post_kind().0).filter(|k| !k.is_empty());
            let continued = said(i)
                && prev
                    .is_some_and(|p| said(p) && self.entries[p].who == self.entries[i].who && (kind(p).is_none() || kind(i).is_none() || kind(p) == kind(i)));
            prev = Some(i);
            if self.is_personal_shell(e) {
                run = None;
                if let Some(groups) = reads.as_mut() {
                    groups.boundary(e, false);
                }
                // A top-level tool is a step to both renderers. Keep the
                // tool's actions inside an ordinary row, outside the fold.
                main.push(
                    ui::col()
                        .key(e.serial)
                        .role(screen_role!(self.surface.browser, "shell.history"))
                        .child(self.transcript_node(i, false, Some(i) == latest, true))
                        .into(),
                );
                continue;
            }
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
            if matches!(e.kind, Kind::Tool(_)) {
                let dir = e.agent.map_or(std::path::Path::new(""), |a| self.agents[a].dir.as_path());
                if let Some(read) = super::reads::FileRead::of(e, dir)
                    && !self.browser_tool_waits_for_permission(i)
                {
                    reads.get_or_insert_with(Default::default).push(&e.who, &mut main, i, read, named);
                    continue;
                }
            }
            if let Some(groups) = reads.as_mut() {
                groups.boundary(e, self.joins_work(e));
            }
            main.push(self.transcript_node(i, continued, Some(i) == latest, named));
        }
        if let Some(groups) = reads {
            groups.finish(self, &mut main);
        }
        main
    }

    /// The first screen, collab's own: its logo, the
    /// bloom, the name and version, the members, a tip.
    fn welcome(&self) -> ui::Col<Msg> {
        let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| format!("@{}", a.name)).collect();
        brand(ui::col().key("welcome").role("collab.welcome"), self.surface.logo.as_ref())
            .child(ui::text(names.join("  ")).key("members").role("collab.members"))
            .child(ui::text(format!("{} · /help", self.wakes())).key("tip").role("collab.tip"))
    }
}
