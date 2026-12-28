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
use crate::app::decision::{Decision, DecisionFrame};
use crate::app::help::deny_shortcut;
use crate::app::{AGY_COMMAND_WARNING, Entry, NO_MEMBER, RULE_ANSWERS, VISIBLE_SUGGESTIONS, suggestion_label, suggestion_placeholder};

pub(super) const INVITE_SHEET: &str = "\
[data-role='collab.web.code'] { margin-block-start: 8px; font-size: 22px; line-height: 28px; font-variant-numeric: tabular-nums; letter-spacing: 0.04em; }
[data-role='collab.web.address'] .sf-t-code { padding: 0; font-size: 13px; color: inherit; background: none; box-shadow: none; }
[data-role='collab.web.step'] { gap: 0; margin-block-start: 14px !important; }
[data-role='collab.web.step'] > :first-child { flex: none; width: 28px; color: var(--t2); font-size: 13px; line-height: 22px; font-weight: 600; }
[data-role='collab.web.step'] > :last-child { flex: 1; min-width: 0; gap: 8px; align-items: stretch; }
[data-role='collab.web.step'] [data-role='collab.web.code'] { margin-block-start: 0; }
[data-role='collab.web.expiry'] { color: var(--t2); font-size: 13px; line-height: 18px; }";

fn panel_stream(key: &str) -> ui::Scroll<Msg> {
    ui::scroll().key(key).stick(ui::Stick::End).gap(ui::Gap::Sm).prop("grow", true)
}

fn match_spans(hit: &crate::app::history::inbox::search::Snippet) -> Vec<ui::Span> {
    vec![
        ui::span(hit.text[..hit.matched.start].to_owned()),
        ui::span(hit.text[hit.matched.clone()].to_owned()).style(ui::Token::Accent),
        ui::span(hit.text[hit.matched.end..].to_owned()),
    ]
}

fn inbox_detail(panel: ui::Overlay<Msg>, web: bool, portrait: Option<ui::Avatar<Msg>>) -> ui::Overlay<Msg> {
    let back = ui::button("")
        .key("back")
        .size(ui::ButtonSize::Sm)
        .variant(ui::ButtonVariant::Quiet)
        .icon("arrow-left")
        .prop("title", "Back")
        .prop("aria", "Back")
        .on_click(Msg::Read(None));
    let close = close_x(false).key("x");
    if web {
        let mut start = buttons_row("head-start").prop("align", "center").child(back);
        if let Some(portrait) = portrait {
            start = start.child(ui::html::el("span").key("portrait").attr("aria-hidden", true).child(portrait));
        }
        panel.prop("headStart", "head-start").child(start).end(buttons_row("nav").child(close))
    } else {
        panel.end(buttons_row("nav").child(back).child(close))
    }
}

fn browser_invite(invite: &crate::app::browser_link::Window) -> Node<Msg> {
    use crate::app::browser_link::Window;

    let (next, detail);
    let mut parts = StartDialog {
        title: "Open in browser",
        context: Some(ui::text("This project, in a browser on your own computer.").key("about").into()),
        notice: None,
        content: Vec::new(),
        main: None,
        danger: false,
        secondary: Vec::new(),
        exit: ui::button("Close").key("close").keys(["esc"]).on_click(Msg::CloseBrowserInvite),
        foot: None,
        wide: false,
    };
    match invite {
        Window::Building => parts.content.push(ui::text("Building the web page…").key("building").into()),
        Window::Note(note) => parts.content.push(ui::text(note.as_str()).key("note").into()),
        Window::Failed(cause) => {
            (next, detail) = (cause.next(), cause.detail());
            parts.notice = Some(StartNotice { title: cause.title(), next: &next, detail: Some(&detail) });
            parts.main = cause.again().then(|| ui::button("Try again").key("again").on_click(Msg::OpenBrowser));
        }
        Window::Invite { address, code, forwarding } => {
            let address = vec![ui::span("Open "), ui::span(address.as_str()).style(ui::Token::Code), ui::span(" and enter this code:")];
            let open: [Node<Msg>; 2] = [
                ui::text(address).key("address").role("collab.web.address").into(),
                ui::text(ui::span(code.as_str()).style(ui::Token::Strong)).key("code").role("collab.web.code").into(),
            ];
            if let Some(command) = forwarding {
                let step = |number: &str, body: [Node<Msg>; 2]| {
                    let body = ui::col().key("body").children(body);
                    ui::row()
                        .key(format!("step{number}"))
                        .role("collab.web.step")
                        .prop("align", "start")
                        .child(ui::text(number).key("number"))
                        .child(body)
                        .into()
                };
                let run = [ui::text("On your own computer, run:").key("ssh-label").into(), ui::code(command.as_str()).wrap(true).key("ssh").into()];
                parts.content.extend([step("1", run), step("2", open)]);
            } else {
                parts.content.extend(open);
            }
            parts.content.push(ui::text("It works once and expires in 2 minutes.").key("expiry").role("collab.web.expiry").into());
            parts.secondary.push(ui::button("New code").key("new").on_click(Msg::NewBrowserCode));
        }
    }
    StartScreen::overlay("browser", parts, Msg::CloseBrowserInvite, false).prop("actions", serde_json::json!({"outside": "close"}))
}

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

    fn dock_toasts(&self, dock: &mut Vec<Node<Msg>>, browser_warning: bool) {
        if self.surface.browser {
            const WEB_TOAST_LIMIT: usize = 8;
            let local = usize::from(self.surface.copied.is_some()) + usize::from(self.surface.notice.is_some()) + usize::from(browser_warning);
            let start = dock.len();
            dock.extend(self.web_notices(WEB_TOAST_LIMIT - local));
            dock[start..].reverse();
        } else if let Some((i, head, sub, tone, message)) = self.toast() {
            // keyed by the entry's serial: a cut of the stream is no new toast
            let serial = self.entries[i].serial;
            let mut toast = ui::node("toast").key(format!("toast{serial}")).prop("text", head).prop("sub", sub).prop("tone", tone);
            // a message's Open: My messages on its conversation
            if message && self.can_open() {
                toast = toast.prop("action", "open").prop("label", "Open").on_action("open", Msg::Entry(serial, EntryAction::Open));
            }
            dock.push(toast);
        }
        // what /copy put on the clipboard, its first line
        if let Some((n, text)) = &self.surface.copied {
            let line = cut(text.lines().next().unwrap_or_default(), 60);
            let mut copied = ui::node("toast").key(format!("copied{n}")).prop("text", "Copied").prop("sub", line).prop("tone", "success");
            if self.surface.browser {
                copied = copied.prop("signal", super::inbox::NoticeSignal::Copy);
            }
            dock.push(copied);
        }
        if let Some(notice) = &self.surface.notice {
            dock.push(
                ui::node("toast")
                    .key(format!("screen.notice{}", notice.serial))
                    .prop("text", notice.title)
                    .prop("sub", notice.body.clone())
                    .prop("tone", "info"),
            );
        }
    }

    fn web_permission_card(&self, e: &Entry) -> Node<Msg> {
        use std::borrow::Cow;

        let (title, target) = e.text.split_once('\n').unwrap_or((&e.text, ""));
        let body = e.detail.strip_prefix(&e.text).and_then(|s| s.strip_prefix("\n\n")).unwrap_or_default();
        let answers = self.answers();
        let mut detail = String::new();
        let (request, literal) = if e.ask.as_ref().is_some_and(|a| a.browser) {
            detail.push_str(body);
            ("wants to open a site".into(), Cow::Borrowed(target))
        } else if e.ask.as_ref().is_some_and(|a| a.outside) {
            ("wants to post to another project".into(), Cow::Owned(format!("{target}\n\n{body}")))
        } else if e.ask.as_ref().is_some_and(|a| a.mcp) {
            let (explanation, args) = body.rsplit_once("\nArguments: ").unwrap_or((body, ""));
            // Keep the pinned destination above the arguments, even when they fill the scroll pane.
            let (destination, explanation) = explanation.split_once('\n').unwrap_or((explanation, ""));
            detail.push_str(explanation);
            (format!("wants to call {title}"), Cow::Owned(format!("{destination}\n{args}")))
        } else {
            let line = tool_line(&e.text);
            let command = e.tool_style.unwrap_or_else(|| ToolStyle::from_heading(line.name, &e.text)).target_kind() == "command";
            let literal = if command && target.is_empty() { line.target } else { target };
            if answers.len() != RULE_ANSWERS.len() {
                if e.ask.as_ref().is_some_and(|a| a.group_commands) {
                    detail.push_str(answers[1].0);
                    detail.push('\n');
                    detail.push_str(AGY_COMMAND_WARNING);
                } else {
                    detail.push_str("Always allow applies to every member.");
                }
            }
            if !body.is_empty() {
                if !detail.is_empty() {
                    detail.push('\n');
                }
                detail.push_str(body);
            }
            (if command { "wants to run a command".into() } else { format!("wants to use {title}") }, Cow::Borrowed(literal))
        };
        ui::node("tool")
            .key(format!("ask{}", e.serial))
            .prop("status", "ask")
            .prop("permission", serde_json::json!({ "member": e.who, "request": request, "more": self.asks.len() - 1, "literal": literal, "detail": detail }))
            .prop("ask", serde_json::json!({ "always": answers.len() != RULE_ANSWERS.len() }))
            .child(self.member_avatar(&e.who).key("avatar"))
            .on_action("allow", Msg::Answer(e.serial, true, false))
            .on_action("always", Msg::Answer(e.serial, true, true))
            .on_action("deny", Msg::Answer(e.serial, false, false))
    }

    fn decision_cards(&self, dock: &mut Vec<Node<Msg>>) -> (bool, Option<Decision>) {
        if let Some(&i) = self.asks.front().filter(|_| self.surface.browser) {
            dock.push(self.web_permission_card(&self.entries[i]));
        } else if let Some(&i) = self.asks.front() {
            let e = &self.entries[i];
            // the asks behind it are counted, as the ratatui bar does
            let more = match self.asks.len() {
                0 | 1 => String::new(),
                n => format!("+{} more · ", n - 1),
            };
            let mut ask = approval_card(Some(&e.who), &e.text, e.tool_style, "ask");
            let browser = e.ask.as_ref().is_some_and(|a| a.browser);
            let outside = e.ask.as_ref().is_some_and(|a| a.outside);
            if !(browser || outside)
                && let Some(body) = e.detail.strip_prefix(&format!("{}\n\n", e.text))
            {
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
            let answers = self.answers();
            let mut panel = serde_json::json!({ "allow": answers[0].0, "deny": answers[answers.len() - 1].0, "always": false });
            let once_only = answers.len() == RULE_ANSWERS.len();
            if !once_only {
                panel["always"] = answers[1].0.into();
            }
            let keys = if e.ask.as_ref().is_some_and(|a| a.group_commands) {
                panel["text"] = AGY_COMMAND_WARNING.into();
                "Ctrl+A saves approval"
            } else if browser || e.ask.as_ref().is_some_and(|a| a.mcp) {
                deny_shortcut!("Ctrl+Y allow once · Ctrl+A saves approval · ", " deny")
            } else if once_only {
                deny_shortcut!("Ctrl+Y allow once · ", " deny")
            } else {
                deny_shortcut!("Ctrl+Y allow · Ctrl+A always · ", " deny")
            };
            // Give the origin, message or command its own row above the choices. In the tool
            // head the shortcut hint and approval chip can squeeze it to one glyph.
            if browser || outside {
                panel["text"] = e.detail.split_once('\n').map_or("", |(_, body)| body).into();
                ask = ask.prop("target", "").role("collab.ask.command");
            } else if ask.props()["targetKind"] == "command"
                && let Some(command) = ask.props()["target"].as_str().filter(|s| !s.is_empty())
            {
                panel["text"] = match panel["text"].as_str() {
                    Some(warning) => format!("{command}\n\n{warning}"),
                    None => command.to_owned(),
                }
                .into();
                let command = command.to_owned();
                ask = ask.prop("target", "").prop("command", command).role("collab.ask.command");
            }
            dock.push(
                ask.key(format!("ask{}", e.serial))
                    .prop("ask", panel)
                    .prop("note", format!("{more}{keys}"))
                    .on_action("allow", Msg::Answer(e.serial, true, false))
                    .on_action("always", Msg::Answer(e.serial, true, true))
                    .on_action("deny", Msg::Answer(e.serial, false, false)),
            );
        } else if let Some(card) = self.question_card() {
            dock.push(card);
        }
        if self.surface.browser
            && !self.asks.is_empty()
            && self.questions.first().is_some_and(|q| Some(q.id) == self.surface.web_tape.question_target)
            && let Some(card) = self.question_card()
        {
            dock.push(card);
        }
        // Keep the oldest pending poll above the composer. The other polls
        // stay in the footer bar.
        let mut why_shown = false;
        let mut shown_poll = None;
        if let Some((id, card, none, progress)) = self.ballots().into_iter().find(|(id, ..)| !self.put_off.contains(id)) {
            let web = self.surface.browser;
            let shell = if web {
                let counts = progress.split_once('/').and_then(|(v, t)| Some((v.parse::<usize>().ok()?, t.parse::<usize>().ok()?)));
                // A member can close the poll after the board snapshot.
                let (Some((voted, total)), Some(author)) = (counts, self.hub.open_poll_author(id)) else { return (false, None) };
                ui::col()
                    .key("ballot")
                    .role("collab.view.poll")
                    .prop("poll", serde_json::json!({ "id": id, "voted": voted, "total": total }))
                    .child(self.member_avatar(&author).key("avatar"))
            } else {
                choice_card("ballot", "Poll")
            };
            shown_poll = Some(Decision::Poll(id));
            let later = ui::button("Later").key("later").prop("title", "Put it off: its seg in the bar brings it back").on_click(Msg::Later(id));
            let later = if web { later.variant(ui::ButtonVariant::Quiet) } else { later };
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
                .key(format!("why{id}"))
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
                .on_send(move |_| Msg::Cast(id))
                .on_focus(Msg::FocusField(WHY))
                .on_edit(|e| Msg::WhyEdit(e.from, e.to, e.text.clone(), e.cursor, e.len))
                .on_undo(Msg::Undo(self.draft_field()));
            // Enter sends the composer's "/vote N n why", as Vote does
            let vote = ui::button("Vote")
                .key(format!("vote{id}"))
                .variant(ui::ButtonVariant::Primary)
                .disabled(picked.is_none() || web && none && why.trim().is_empty())
                .keys(["enter"])
                .on_click(Msg::Cast(id));
            let vote = if web { vote.prop("aria", "Vote") } else { vote };
            let foot = choice_footer().child(later).child(vote);
            dock.push(shell.child(card).child(field).child(foot).into());
        }
        (why_shown, shown_poll)
    }

    fn panel_overlays(&self, layer: &mut Vec<Node<Msg>>, suggestion_width: usize, board: &str, web: bool, member_detail: Option<serde_json::Value>) {
        // the Ctrl+T or Ctrl+O panel: a sheet at the right of the stream,
        // which stays in sight; a click outside it closes it, as Esc does.
        // The person's messages at the left, by their seg.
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
        // My messages: a sheet beside the stream, with the reply below the
        // scrolling thread and the controls in the head. Not modal, as the
        // Tasks sheet: a modal one pauses every animation in the stream
        // beside it (Tern's .sf-covered), so new posts stay hidden.
        let inbox = |head: String, body: Node<Msg>| {
            ui::overlay()
                .key("inbox")
                .head(head)
                .role("collab.inbox")
                .side(ui::OverlaySide::Right)
                .prop("actions", serde_json::json!({"outside": "close"}))
                .on_action("close", Msg::ClosePanel)
                .size(ui::OverlaySize::Md)
                .child(body)
        };
        match self.panel {
            Some((Panel::Tasks, _)) if web => layer.push(self.web_tasks_panel(board)),
            Some((Panel::Tasks, _)) => {
                let mut rows: Vec<Node<Msg>> = Vec::new();
                if let Some(list) = self.checklist(board, "full") {
                    rows.push(list);
                }
                rows.extend(self.task_question_links(board));
                rows.extend(
                    board
                        .lines()
                        .filter_map(poll_item)
                        .map(|(id, voted, question)| ui::md(format!("**poll {id}** · {voted} voted  \n{question}")).key(format!("poll{id}")).into()),
                );
                rows.extend(self.plan_approval(board));
                if rows.is_empty() {
                    rows.push(ui::text(crate::app::empty::TASKS).key("none").into());
                }
                layer.push(sheet("board", "Tasks", rows));
            }
            Some((Panel::Members, _)) => layer.push(self.members_picker()),
            // one member: its row, then what it said and ran, following the
            // newest as it comes
            Some((Panel::Member(m), _)) => {
                let a = &self.agents[m];
                let mut its: Vec<usize> = (0..self.entries.len())
                    .rev()
                    .filter(|&i| {
                        let e = &self.entries[i];
                        !e.inbox_only && (e.agent == Some(m) || e.who == a.name) && !matches!(e.kind, Kind::Ask(_)) && e.under.is_empty()
                    })
                    .take(MEMBER_SHOWN)
                    .collect();
                its.reverse();
                let stream = panel_stream("stream").children(its.into_iter().map(|i| self.node(i, false, false)));
                if let Some(detail) = member_detail {
                    let (steer, stop) = (a.name.clone(), a.name.clone());
                    let details = ui::col()
                        .key("details")
                        .role(screen_role!(true, "member-details"))
                        .prop("memberCard", format!("layer.member-bar.{}", a.name))
                        .prop("detail", detail)
                        .on_action("steer", Msg::Steer(steer))
                        .on_action("stop", Msg::Stop(stop))
                        .on_action("close", Msg::ClosePanel)
                        .children(a.init.as_ref().map(|init| cards::session_row(init, false)))
                        .child(stream);
                    layer.push(
                        ui::overlay()
                            .key("member")
                            .side(ui::OverlaySide::Right)
                            .size(ui::OverlaySize::Md)
                            .prop("aria", format!("@{}", a.name))
                            .prop("actions", serde_json::json!({"outside": "close"}))
                            .on_action("close", Msg::ClosePanel)
                            .child(details)
                            .into(),
                    );
                } else {
                    let mut member_board = String::new();
                    let _ = self.hub.board(&mut member_board);
                    let mut parts = vec![self.agent_row(a, &member_board)];
                    parts.extend(a.init.as_ref().map(|init| cards::session_row(init, true)));
                    parts.push(stream.into());
                    layer.push(sheet("member", &format!("@{}", a.name), parts));
                }
            }
            // A failure is not a post to answer. Open its existing card even
            // if it has scrolled out of the transcript's rendered window.
            Some((Panel::Inbox, _)) if let Some(i) = self.reply_index().filter(|&i| self.inbox_failure(i)) => {
                layer.push(inbox_detail(inbox("My messages".into(), self.node(i, false, false)), self.surface.browser, None).into());
            }
            // A post read whole in the sheet. Escape returns to the list.
            Some((Panel::Inbox, _)) if let Some(i) = self.reply_index() => {
                // its whole conversation, oldest first: what it answers and
                // the answers to it, the person's own at the other side
                let narrow = self.surface.cols != 0 && super::transcript::phone(self.surface.cols);
                let from_search = self.surface.inbox_search.opened.is_some();
                let posts = self.conversation(i).into_iter().map(|(j, time, body)| {
                    let e = &self.entries[j];
                    let m = ui::message().key(e.serial).prop("time", time).prop("chatPart", "reply");
                    let m = match e.kind {
                        Kind::Mine => m.prop("author", "you").prop("side", "end"),
                        _ => super::transcript::with_copy(m)
                            .prop("author", format!("@{}", e.who))
                            .prop("side", "start")
                            .variant(if web { super::transcript::member_variant(e, narrow, || &body) } else { ui::MessageVariant::Auto })
                            .avatar(self.member_avatar(&e.who)),
                    };
                    let matched = from_search.then(|| self.inbox_search_snippet(j, &body)).flatten();
                    let m =
                        if let Some((hit, _)) = &matched { m.child(ui::text(match_spans(hit)).key("match").role(screen_role!(web, "inbox.match"))) } else { m };
                    let md = ui::md(body).key("t");
                    let md =
                        if web && matched.is_some_and(|(_, body)| body) { md.prop("inboxMatch", self.surface.inbox_search.edit.text().trim()) } else { md };
                    let m = m.child(md);
                    // a plan is reviewed from here too, as from its card in
                    // the stream
                    let m = if let Some(p) = self.plan_review_at(j) { self.with_plan_buttons(m, p) } else { m };
                    // and a task that waits for their review
                    match self.review_for_me(e).then(|| done_task(e)).flatten() {
                        Some(id) => m.child(self.review_buttons(id)),
                        None => m,
                    }
                });
                let posts = if from_search { ui::scroll().key("thread").gap(ui::Gap::Sm).prop("grow", true) } else { panel_stream("thread") }.children(posts);
                let waiting = self.conversation_waits(i, board).map(|(id, title)| {
                    ui::text(format!("Task {id} · {}", super::super::task_title_wait(title).1.unwrap_or_default())).key(format!("wait-{id}"))
                });
                let waiting: Vec<Node<Msg>> = waiting.map(Into::into).collect();
                // the reply answers its newest post not the person's
                let e = self.replying().unwrap_or(&self.entries[i]);
                // under it the reply, written in the composer's text: tern
                // sends the keys, not which field has them
                let text = self.input.text();
                let cursor: usize = text[..self.input.cursor()].chars().map(char::len_utf16).sum();
                let placeholder = if text.is_empty()
                    && self.searching.is_none()
                    && let Some(g) = self.ghosts.iter().find_map(|g| g.for_member(&e.who))
                {
                    suggestion_placeholder(g, suggestion_width)
                } else if crate::names::is_foreign(&e.who) {
                    // its writer does not get it
                    "Reply in this group".to_owned()
                } else {
                    format!("Reply to @{}", e.who)
                };
                let mut reply = ui::editor()
                    .text(text.to_owned())
                    .cursor(cursor)
                    .placeholder(placeholder)
                    .variant(ui::InputVariant::Field)
                    .max_lines(8u32)
                    .sendable(true)
                    .on_send(|t| Msg::Send(t.to_owned()))
                    .on_focus(Msg::FocusField(REPLY))
                    .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len))
                    .on_undo(Msg::Undo(self.draft_field()));
                if self.surface.browser {
                    reply = reply.prop("ref", format!("reply:{}", e.post));
                }
                let body = if waiting.is_empty() && !from_search { posts.into() } else { ui::col().key("conversation").children(waiting).child(posts).into() };
                let portrait = self.surface.browser.then(|| self.member_avatar(&e.who));
                layer.push(inbox_detail(inbox(format!("@{}", e.who), body), self.surface.browser, portrait).foot(reply).into());
            }
            Some((Panel::Inbox, row)) => {
                let state = &self.surface.inbox_search;
                let query = state.edit.text();
                let mut search = ui::input()
                    .key("search")
                    .role(screen_role!(web, "inbox.search"))
                    .icon("search")
                    .variant(ui::InputVariant::Field)
                    .text(query.to_owned())
                    .cursor(query[..state.edit.cursor()].encode_utf16().count())
                    .placeholder("Search messages")
                    .prop("aria", "Search messages")
                    .clear(true)
                    .on_action("clear", Msg::InboxSearchClear)
                    .on_focus(Msg::InboxSearchFocus)
                    .on_edit(|e| Msg::InboxSearchEdit(e.from, e.to, e.text.clone(), e.cursor));
                if state.edit.all() {
                    search = search.anchor(0usize);
                }
                if !query.trim().is_empty() {
                    let body = self.inbox_search_results(web);
                    layer.push(inbox("My messages".into(), search.into()).child(body).end(buttons_row("nav").child(close_x(true).key("x"))).into());
                    return;
                }
                // A click or Enter opens the conversation on the picked row.
                let rows = self.inbox_rows();
                let picked =
                    rows.get(inbox::picked(row, rows.len())).map(|r| format!("layer.inbox.posts.{}", self.entries[r.entry].serial)).unwrap_or_default();
                let mine: Vec<Node<Msg>> = rows
                    .into_iter()
                    .map(|row| {
                        let e = &self.entries[row.entry];
                        let clock;
                        let at = if let Some(age) = &row.age {
                            age
                        } else {
                            clock = self.surface.clock(&e.at);
                            &clock
                        };
                        let serial = e.serial;
                        if web {
                            return ui::node("item")
                                .key(serial)
                                .prop("inboxRow", row.web_props(at))
                                .prop("mark", self.member_mark(row.name))
                                .prop("detail", ui::Text::from(row.first))
                                .on_select(move |_| Msg::Entry(serial, EntryAction::Read));
                        }
                        // unread with a dot, in bold and "new" in the seg's
                        // color, as a mail list's; read ones quiet; a
                        // decision says what it waits for until it is made
                        let when = match (row.waits(), row.unread) {
                            (Some(w), _) => vec![ui::span(w).style(ui::Token::Warning), ui::span(format!(" · {at}"))],
                            (None, true) => vec![ui::span("new").style(ui::Token::Warning), ui::span(format!(" · {at}"))],
                            (None, false) => vec![ui::span(at.as_str())],
                        };
                        let who = match row.unread {
                            true => vec![ui::span("● ").style(ui::Token::Accent), ui::span(row.label()).style(ui::Token::Strong)],
                            false => vec![ui::span(row.label()).style(ui::Token::Muted)],
                        };
                        ui::item(who).key(serial).detail(row.first).value(when).on_select(move |_| Msg::Entry(serial, EntryAction::Read)).into()
                    })
                    .collect();
                let body: Node<Msg> = if mine.is_empty() {
                    let empty = ui::empty(crate::app::empty::MESSAGES).key("none").prop("icon", "inbox");
                    if web { empty.into() } else { empty.text("Posts that mention you show here.").into() }
                } else {
                    let list = ui::list().key("posts").selected(picked).children(mine);
                    if web { list.into() } else { list.max_fraction(0.7).into() }
                };
                layer.push(inbox("My messages".into(), search.into()).child(body).end(buttons_row("nav").child(close_x(true).key("x"))).into());
            }
            Some((Panel::Keys, selected)) => layer.push(keys_panel(
                self.paths.data.join(crate::rules::FILE).display().to_string(),
                self.paths.data.join(crate::runtime::member::permissions::ALLOWED).display().to_string(),
                web,
                selected,
            )),
            Some((Panel::Diff, _)) => layer.extend(self.diff_panel()),
            Some((Panel::Branch, _)) => layer.push(self.branch_picker()),
            Some((Panel::Copy, _)) => layer.push(self.copy_picker()),
            Some((Panel::Rewind(i), _)) => layer.push(self.rewind_picker(i)),
            Some((Panel::Sessions, at)) => layer.extend(self.sessions_picker(at)),
            Some((Panel::Plan, _)) => layer.extend(self.plan_panel()),
            Some((Panel::Model(i), _)) => layer.push(self.model_picker(i)),
            Some((Panel::Effort(i), _)) => layer.push(self.effort_picker(i)),
            // a window of its own in the middle, as the Branch picker is,
            // not a sheet at the stream's side
            Some((Panel::Spend, _)) => {
                let window = ui::overlay()
                    .key("spend")
                    .head("Usage")
                    .size(ui::OverlaySize::Lg)
                    .modal(true)
                    .prop("actions", serde_json::json!({"outside": "close"}))
                    .on_action("close", Msg::ClosePanel)
                    .children(self.spend())
                    .end(close_x(true));
                let window = if self.surface.browser {
                    window
                        .prop("usageLayout", true)
                        .on_action_with("usage-performance", |a| Msg::WebPerformance(web_performance::Action::read(a.value.as_ref())))
                        .child(self.surface.performance.node(self))
                } else {
                    window
                };
                let window = if self.surface.browser && self.surface.performance_first { window.prop("initialTab", "Performance") } else { window };
                layer.push(window.into());
            }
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
            Some((Panel::MemberCommand, _)) | None => {}
        }
    }

    fn inbox_search_results(&self, web: bool) -> Node<Msg> {
        let state = &self.surface.inbox_search;
        if state.hits.is_empty() {
            if state.searching() {
                let label = if state.pending(Instant::now()).is_none() { "Searching…" } else { "" };
                return ui::text(label).key("search-pending").into();
            }
            let (label, detail) = if state.failed {
                ("Could not search messages", "")
            } else if state.stopped {
                ("Search stopped", "")
            } else {
                ("No messages match", state.edit.text())
            };
            return ui::empty(label).key("search-state").text(detail).into();
        }
        let key = state.list_key();
        let revision = state.list_revision;
        let selected = state.selected.and_then(|i| state.hits.get(i)).map(|hit| format!("layer.inbox.{key}.{}", hit.root)).unwrap_or_default();
        let rows = state.hits.iter().map(|hit| -> Node<Msg> {
            let root = hit.root;
            let detail = match_spans(&hit.snippet);
            let count = format!("{} {}", hit.count, if hit.count == 1 { "match" } else { "matches" });
            let at = hit.at.map(|at| self.surface.clock(&at.with_timezone(&chrono::Local).format("%H:%M").to_string())).unwrap_or_default();
            let item = ui::item(format!("@{} · {}", hit.author, hit.kind))
                .key(root)
                .detail(detail)
                .value(count)
                .on_select(move |_| Msg::InboxSearchOpen(revision, root));
            if web {
                let unread = self.inbox_history.unread.contains(&hit.anchor) || self.unread.iter().any(|&i| self.entries[i].post == hit.anchor);
                item.prop("inboxRow", serde_json::json!({"name": hit.author, "kind": hit.kind, "time": at, "unread": unread}))
                    .prop("mark", self.member_mark(&hit.author))
                    .into()
            } else {
                item.into()
            }
        });
        let list = ui::list().key(key).role(screen_role!(web, "inbox.matches")).prop("grow", true).selected(selected).children(rows);
        if web { list.into() } else { list.max_fraction(0.7).into() }
    }

    fn autocomplete_overlay(&self, layer: &mut Vec<Node<Msg>>) {
        // tern's composer, as omp builds it: the box is the col's role, the
        // / or @ list rises from the caret in it, the picked item selected
        // as ↑↓ move it
        let history = self.searching.is_some().then(|| self.found());
        let list = history.as_ref().map_or_else(|| self.list(), |found| found.iter().map(|&i| self.history_item(i)).collect());
        if !list.is_empty() {
            let picked = format!("{LIST}.{}", self.pick.min(list.len() - 1));
            // Ctrl+R's words marked in each message it found, each on its
            // own: tern's filter marks the query as one run
            let words: Vec<&str> = if self.searching.is_some() { self.input.text().split_whitespace().collect() } else { Vec::new() };
            let targets: Vec<_> = if let Some(found) = history {
                found.into_iter().map(|i| PickTarget::History(self.sent[i].clone())).collect()
            } else {
                list.iter().map(|(item, _)| PickTarget::Completion(item.clone())).collect()
            };
            let gh = (self.searching.is_none() && self.input.word().starts_with('#')).then(|| self.gh_refs.borrow());
            let member_marks = self.surface.browser && self.searching.is_none();
            let items = list.into_iter().enumerate().map(|(n, (a, b))| {
                let item = if let Some((icon, name, tone)) = gh.as_ref().and_then(|gh| super::super::refs::picker(&a, &gh.refs)) {
                    let item = ui::item(name).prop("icon", icon);
                    if let Some(tone) = tone { item.prop("tone", tone) } else { item }
                } else {
                    ui::item(marked(&a, &words))
                };
                let item = if member_marks
                    && let Some(name) = a.strip_prefix('@').filter(|&name| name != "all")
                    && self.agents.iter().any(|a| !a.removed && a.name == name)
                {
                    item.prop("mark", self.member_mark(name))
                } else {
                    item
                };
                item.key(n).detail(b)
            });
            let list = ui::list().key("list").selected(picked).max_lines(LIST_LINES).children(items).on_select(move |id| {
                id.rsplit('.').next().and_then(|n| n.parse::<usize>().ok()).and_then(|n| targets.get(n)).cloned().map_or(Msg::Ignore, Msg::PickTarget)
            });
            layer.push(
                ui::overlay()
                    .key("ac")
                    .role(screen_role!(self.surface.browser, "autocomplete"))
                    .prop("anchor", serde_json::json!({"caret": EDITOR}))
                    .prop("size", "md")
                    .child(ui::col().key("sel").role(screen_role!(self.surface.browser, "select")).child(list))
                    .into(),
            );
        }
    }

    fn dock_status(&self, dock: &mut Vec<Node<Msg>>, board: &str, stream_end: Option<&mut Vec<Node<Msg>>>) {
        // omp's activity row over the tray: while members work, a spinner,
        // the time since the first of them started, how many work and who
        // waits for the person, by name, as a card can be out of view (what
        // each does is on its card); the board's pill at its
        // right (the task in work and how many are done; a click opens the
        // whole list)
        let web = stream_end.is_some();
        let browser = self.surface.browser || web;
        let mut activity = if web {
            ui::row().key("stream-activity").role(screen_role!(true, "stream.activity"))
        } else {
            ui::row().key("activity").role(screen_role!(browser, "hud.activity"))
        };
        let busy: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking)).collect();
        let working_since = busy.iter().filter_map(|a| a.since).min();
        if let Some(since) = working_since {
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
            let spin: Node<Msg> = if web {
                ui::col().key("spin").role(screen_role!(true, "working.mark")).prop("quiet", working == 0).into()
            } else {
                // Tern's ring stays until the pixel bloom is available.
                match &self.surface.spin {
                    Some(blob) => ui::image().blob(blob.clone()).w(18.0).h(18.0).alt("working").key("spin").role("collab.spin").into(),
                    None => ui::spinner().key("spin").style(ui::SpinnerStyle::Orbit).into(),
                }
            };
            let working = ui::row()
                .key("working")
                .role(screen_role!(browser, "working"))
                .child(spin)
                .child(ui::node("elapsed").key("time").prop("age", since.elapsed().as_millis() as u64))
                .child(ui::text("|").key("sep").role(screen_role!(browser, "working.sep")))
                .child(
                    ui::shimmer(label).key("label").role(screen_role!(browser, "working.label")).mode(ui::ShimmerMode::Classic).palette(ui::ShimmerPalette {
                        low: Some("dim".into()),
                        mid: Some("muted".into()),
                        high: Some("accent".into()),
                    }),
                );
            activity = activity.child(ui::col().key("status").role(screen_role!(browser, "hud.status")).child(working));
        }
        // only while a task waits on the board (open, held, in review or
        // scheduled): with all done, it would say "All done" for good
        let waits = || board.lines().any(|l| board_item(l).is_some());
        if !web && let Some(hud) = self.checklist(board, "hud").filter(|_| self.panel.is_none() && waits()) {
            activity = activity.child(hud.role(screen_role!(browser, "hud.todo")));
        }
        // omp's progress rows over the activity: each check collab runs, and
        // for how long, where it was silent until it passed or failed; its
        // nextest run's place fills the bar
        let checks = self.hub.checks();
        let checks = (!checks.is_empty()).then(|| {
            let rows = checks.into_iter().map(|(id, at, progress)| -> Node<Msg> {
                let mut label = vec![ui::span(format!("check · task {id}")).style(ui::Token::Dim)];
                let mut value = serde_json::Value::Null;
                if let Some(p) = progress {
                    label.push(ui::span(format!(" · {}/{}", p.done, p.total)).style(ui::Token::Dim));
                    if p.failed > 0 {
                        label.push(ui::span(format!(" · {} failed", p.failed)).style(ui::Token::Error));
                    }
                    value = serde_json::json!(f64::from(p.done) / f64::from(p.total.max(1)));
                }
                ui::row()
                    .key(format!("c{id}"))
                    .role(screen_role!(browser, "hud.progress"))
                    .prop("justify", "end")
                    .prop("gap", "sm")
                    .prop("align", "center")
                    .child(ui::text(label).key("label").prop("wrap", "none"))
                    .child(ui::progress().key("bar").prop("value", value).prop("max", serde_json::json!({"w": "18ch"})))
                    .child(ui::node("elapsed").key("time").prop("age", at.elapsed().as_millis() as u64).prop("format", "short"))
                    .into()
            });
            ui::col().key("checks").role("collab.checks").children(rows).into()
        });
        let reviews = self.review_row(board);
        if let Some(stream_end) = stream_end {
            stream_end.extend(reviews);
            let background = self.web_background_jobs();
            if working_since.is_some() || background.is_some() || checks.is_some() {
                stream_end.push(activity.children(background).children(checks).into());
            }
        } else {
            dock.extend(checks);
            dock.extend(reviews);
            // The members as Tern's tray, under its status row.
            dock.push(activity.into());
            dock.extend(self.job_hud(working_since.is_some()));
        }
        // omp's queue: the person's posts a member has not got yet (busy,
        // or held for a restart), and whom each waits on
        let queued = self.queued();
        if !queued.is_empty() {
            // The newest message that no member has is the one Alt+↑ takes back.
            let editable = queued.iter().rev().map(|q| q.0).find(|&id| self.cancellable(id));
            let items = queued.into_iter().map(|(id, body, who)| -> Node<Msg> {
                let line = || body.lines().next().unwrap_or_default();
                let count_role = screen_role!(self.surface.browser || web, "queue.count");
                let row = ui::row()
                    .key(format!("q{id}"))
                    .role(screen_role!(self.surface.browser || web, "queue.item"))
                    .prop("align", "center")
                    .prop("gap", "sm")
                    .child(ui::icon(if web { "clock" } else { "corner-down-right" }).key("icon"));
                let steer = ui::button("")
                    .icon(if web { "steer" } else { "send" })
                    .variant(ui::ButtonVariant::Quiet)
                    .key("steer")
                    .size(ui::ButtonSize::Sm)
                    .prop("title", self.steer_title(&who))
                    .on_click(Msg::SteerQueued(id, who.iter().map(|w| w.trim_start_matches('@').to_owned()).collect()));
                let cancellable = self.cancellable(id);
                if web {
                    let names = who.join(" ");
                    let fallback = format!("Waits for {names}");
                    let preview = super::text::reply_parts(&body).and_then(|(_, _, reply)| reply.lines().next()).unwrap_or_else(line);
                    return row
                        .child(
                            ui::text(vec![ui::span("Waits for ").style(ui::Token::Muted), ui::span(names)])
                                .prop("text", fallback)
                                .key("count")
                                .role(count_role),
                        )
                        .child(ui::text(preview.to_owned()).key("text"))
                        .child(steer.prop("aria", "Steer"))
                        .children(cancellable.then(|| {
                            ui::button("")
                                .icon("pencil-edit")
                                .variant(ui::ButtonVariant::Quiet)
                                .key("edit")
                                .size(ui::ButtonSize::Sm)
                                .prop("aria", "Edit")
                                .prop(
                                    "title",
                                    if Some(id) == editable { "Edit: take it back to the composer (Alt+Up)" } else { "Edit: take it back to the composer" },
                                )
                                .on_click(Msg::CancelQueued(id))
                        }))
                        .into();
                }
                let cancel = cancellable && Some(id) != editable;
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
                row.child(ui::text(line().to_owned()).key("text"))
                    .child(ui::text(format!("waits for {}", who.join(" "))).key("count").role(count_role))
                    .child(steer)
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
            dock.push(ui::col().key("queue").role(screen_role!(self.surface.browser || web, "queue")).children(items).into());
        }
    }

    pub(super) fn shell_dock(&self, now: Instant, web: bool) -> Option<Node<Msg>> {
        let result = self.personal_shell_result(now)?;
        let serial = result.serial;
        if self.surface.shell_dismissed == Some(serial) {
            return None;
        }
        let browser = self.surface.browser || web;
        let mut head = ui::row()
            .key("head")
            .gap(ui::Gap::Sm)
            .align(ui::Align::Center)
            .child(ui::text(result.command.into_owned()).key("command").grow(1.).wrap(ui::Wrap::None).truncate(ui::Truncate::End));
        let mut status = ui::row().key("status").gap(ui::Gap::Sm);
        if result.running {
            status = status.child(ui::text("Running").key("text")).child(ui::node("elapsed").key("time").prop("age", result.elapsed.as_millis() as u64));
            head = head.child(status);
            head = head.child(ui::button("Stop").key("stop").on_click(Msg::StopPersonalShell(serial)));
        } else {
            let end = ui::span(result.status.into_owned());
            let end = if result.failed { end.style(ui::Token::Error) } else { end };
            head = head.child(status.child(ui::text(end).key("text").wrap(ui::Wrap::None)));
        }
        head = head.child(ui::button("Close").key("close").on_click(Msg::ClosePersonalShell(serial)));
        let mut card = ui::col().key(format!("shell{serial}")).role(screen_role!(browser, "shell.result")).child(head);
        card = card.children(result.seen.map(|seen| ui::text(ui::span(seen).style(ui::Token::Muted)).key("seen")));
        if !result.output.is_empty() {
            let text = ui::text(result.output.to_owned()).key("text").role(screen_role!(browser, "shell.result.output"));
            card = card.child(ui::scroll().key("output").max(ui::Bound::h(ui::Extent::Lines(7.))).stick(ui::Stick::End).child(text));
        }
        Some(card.into())
    }

    fn dock_composer(
        &self,
        dock: &mut Vec<Node<Msg>>,
        board: &str,
        why_shown: bool,
        suggestion_width: usize,
        folder: Option<&[Node<Msg>]>,
        shell_result: Option<Node<Msg>>,
    ) -> bool {
        let mut composer = ui::col().key("line").role(screen_role!(self.surface.browser || folder.is_some(), "editor"));
        // nothing said yet: collab's welcome in place of its intro; any
        // other line, as /help's answer, ends it. It names the members, so
        // their tray waits.
        let fresh = self.first_screen();
        let secret_window = self.secret_window();
        let replying = self.replying().is_some();
        composer = composer.children(shell_result);
        let suggest = !secret_window && self.input.is_empty() && !replying && !why_shown && self.searching.is_none();
        if !fresh && !self.surface.no_tray && folder.is_none() {
            dock.push(self.dock_tray(board));
        }
        // a reply being written shows in its box only, not here too
        // and a vote's why in its card's field
        let reviewing = self.inbox_review_open();
        let question_editing = self.tern_question_editing();
        let readonly = reviewing || replying || question_editing;
        let shell = !secret_window && self.searching.is_none() && !question_editing && !self.task_verdict_open();
        let (text, cursor) = if reviewing || replying || why_shown { ("", 0) } else { (self.input.text(), self.input.cursor()) };
        let cursor: usize = text[..cursor].chars().map(char::len_utf16).sum();
        let ed = ui::editor()
            .key("ed")
            .text(text.to_owned())
            .cursor(cursor)
            .max_lines(12u32)
            .sendable(true)
            .on_send({
                let watched = self.watched().map(str::to_owned);
                move |t| Msg::ComposerSend(t.to_owned(), watched.clone())
            })
            .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len))
            .on_undo(Msg::Undo(self.draft_field()))
            .on_focus(Msg::Focus);
        let mut ed = if suggest && let Some(g) = self.ghosts.last() {
            ed.placeholder(suggestion_placeholder(&g.text, suggestion_width))
        } else if self.searching.is_some() {
            ed.placeholder("Search what you sent (Esc: your draft back)")
        } else if let Filter::Agent(i) = self.filter {
            ed.placeholder(format!("@{} · / commands · $ shell", self.agents[i].name))
        } else {
            ed.placeholder("@name · / menu · $ shell")
        };
        if readonly {
            ed = ed.readonly(true);
        }
        if self.surface.browser && self.searching.is_none() {
            ed = ed.prop("ref", self.watched().unwrap_or("main"));
        }
        if self.surface.browser && shell && !readonly && !why_shown {
            ed = ed.prop("shellPrefix", super::super::commands::SHELL_PREFIX);
        }
        if self.surface.kept_sends > 0 {
            ed = ed.prop("kept", self.surface.kept_sends);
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
        let browser = self.surface.browser || folder.is_some();
        let mut chip = shell
            .then(|| self.shell_draft_hint(text))
            .flatten()
            .map(|hint| Self::shell_chip(hint, browser))
            .or_else(|| self.draft_address().map(|(name, member, _)| Self::address_chip(name, member, browser)));
        let has_chip = chip.is_some();
        let web_filter = self.surface.browser && self.filter != Filter::All;
        // a watched member, as omp's viewing header: tern marks its card
        // and lights the tray's MAIN bar, which runs the exit's click
        if web_filter {
            composer = composer.child(
                ui::row()
                    .key("filters")
                    .role("collab.view.composer.filters")
                    .prop("align", "center")
                    .prop("gap", "sm")
                    .child(self.web_filter_pill())
                    .children(chip.take()),
            );
        } else if let Filter::Agent(i) = self.filter {
            let name = &self.agents[i].name;
            composer = composer.child(
                ui::row()
                    .key("focus")
                    .role(screen_role!(self.surface.browser || folder.is_some(), "composer.focus"))
                    .prop("align", "center")
                    .prop("gap", "xs")
                    .prop("title", format!("Viewing @{name}: what you send goes to it"))
                    .child(ui::icon("eye").key("icon"))
                    .child(ui::text("Viewing").key("label").prop("wrap", "none"))
                    .child(
                        ui::text(name.clone()).key("agent").role(screen_role!(self.surface.browser || folder.is_some(), "composer.agent")).prop("wrap", "none"),
                    )
                    .child(
                        ui::row()
                            .key("exit")
                            .role(screen_role!(self.surface.browser || folder.is_some(), "composer.exit"))
                            .prop("align", "center")
                            .prop("gap", "xs")
                            .prop("title", "Back to the group")
                            .child(ui::text("Group").key("label").prop("wrap", "none"))
                            .on_click(Msg::ShowAll),
                    ),
            );
        }
        if !secret_window
            && !text.is_empty()
            && let Some(hint) = self.review_hint()
        {
            composer = composer.child(ui::text(ui::span(hint).style(ui::Token::Muted)).key("review-hint"));
        }
        if let Some(chip) = chip {
            composer = composer.child(chip);
        } else if !has_chip && !secret_window {
            // Tern 0.9.54 adds a blank lead when the editor is the first child of omp.editor.
            composer = composer.child(ui::col().key("lead").hidden(true));
        }
        if !secret_window {
            composer = composer.child(ed);
        }
        // Tab takes the placeholder. Web puts the older choices in the bar; Tern keeps its own row.
        let mut in_bar = None;
        if suggest && self.ghosts.len() > 1 {
            let web = self.surface.browser;
            let items = self.ghosts.iter().rev().take(VISIBLE_SUGGESTIONS).skip(1).map(|g| {
                if web {
                    ui::Suggestion::new(g.text.clone()).icon("sparkles")
                } else {
                    ui::Suggestion::new(suggestion_label(&g.text, suggestion_width)).id(g.text.clone()).icon("sparkles")
                }
            });
            let chips = ui::suggestions().key("chips").items(items.collect::<Vec<_>>()).on_activate(|g| Msg::Suggest(g.to_owned()));
            if web {
                in_bar = Some(chips.role("collab.view.composer.suggestions").into());
            } else {
                dock.push(ui::col().key("next").prop("align", "center").child(chips).into());
            }
        }
        composer = composer.child(self.composer_bar(!has_chip, self.composer_facts(board, fresh, folder.is_some()), folder, in_bar));
        if let Some(check) = self.project_check_card() {
            dock.push(check);
        }
        dock.push(composer.into());
        fresh
    }

    fn composer_facts(&self, board: &str, fresh: bool, web: bool) -> Vec<Node<Msg>> {
        // the group's own facts go in the composer's bar after its own, as
        // omp puts its status line there: no row of their own, and tern
        // drops the lowest priority first when the bar runs out of room
        let mut facts: Vec<Node<Msg>> = Vec::new();
        let count = self.open_task_rows(board);
        if web || count > 0 {
            let label = if web { ui::Text::from("Tasks") } else { format!("Tasks · {count}").into() };
            let tasks = ui::seg(label).key("tasks").prop("icon", "list-checks").title("Tasks  Ctrl+T").on_click(Msg::Tasks);
            facts.push(if web && count > 0 { tasks.prop("count", count) } else { tasks }.into());
        }
        // a narrowed stream says so, or what is not shown seems gone
        let only = match self.filter {
            Filter::All => None,
            Filter::Group => Some("group only".to_owned()),
            // the viewing header and the tray's MAIN bar say it
            Filter::Agent(_) => None,
        };
        if let Some(only) = only.filter(|_| !self.surface.browser) {
            facts.push(
                ui::seg(format!("{only} · click for all"))
                    .key("filter")
                    .tone(Tone::Accent)
                    .prop("icon", "funnel-x")
                    .prop("priority", 2)
                    .on_click(Msg::ShowAll)
                    .into(),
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
            facts.push(seg.key(format!("poll{id}")).side(Side::Right).prop("icon", "list-checks").prop("priority", 2).into());
        }
        // a pause stands out until a click on it, or /resume, ends it
        if self.paused {
            let n = self.held.len();
            let label = if n == 0 { "Paused".to_owned() } else { format!("Paused · {n} waiting") };
            facts.push(
                ui::seg(label)
                    .key("paused")
                    .side(Side::Right)
                    .tone(Tone::Warning)
                    .prop("icon", "pause")
                    .prop("priority", 2)
                    .prop("title", "Resume: send the members what waits")
                    .on_click(Msg::Resume)
                    .into(),
            );
        }
        // the restart stands out, green as a go: a new build waits on it,
        // and a click runs it; in Tern it takes the Keys seg's place, and the
        // browser's rail has room for both
        let restart = self.restart_label();
        if let Some(r) = &restart {
            let mut seg =
                ui::seg(r.trim_start_matches("⟳ ").to_owned()).key("restart").side(Side::Right).tone(Tone::Success).prop("icon", "repeat").prop("priority", 2);
            if !self.building && !self.waiting {
                seg = seg.on_click(Msg::Restart);
            }
            facts.push(seg.into());
        }
        if web || (!fresh && (restart.is_none() || self.surface.browser)) {
            // the keys and commands, a click away, so none has to be known first
            facts.push(ui::seg("Help").key("keys").side(Side::Right).prop("icon", "help").on_click(Msg::Keys).into());
        }
        facts
    }

    /// The person's posts that wait for a member: queued for its turn's end
    /// or held for a restart; each once, oldest first, with whom it waits for.
    pub(crate) fn queued(&self) -> Vec<(i64, String, Vec<String>)> {
        let from = format!("@{}", self.opts.human);
        // one the member already read in the group (read, a refused post)
        // is not waiting any more: its turn's end drops it
        let waiting = self.agents.iter().filter(|a| !a.removed && !a.queue.is_empty()).flat_map(|a| {
            let seen = self.hub.seen(&a.name);
            a.queue.iter().filter(move |(id, _)| *id > seen && !a.steering.contains(id)).map(move |(_, t)| (a.name.as_str(), t.as_str()))
        });
        let held = self.held.iter().map(|(n, _, t)| (n.as_str(), t.as_str()));
        let mut out: Vec<(i64, String, Vec<String>)> = Vec::new();
        for (name, text) in waiting.chain(held) {
            let Some((id, rest)) = text.strip_prefix("[collab] #").and_then(|t| t.split_once(' ')) else { continue };
            let (Ok(id), Some(tail)) = (id.parse::<i64>(), rest.strip_prefix(from.as_str())) else { continue };
            use crate::runtime::wake::{SKILL_HINT_END, SKILL_HINT_START};
            let tail = tail.strip_prefix(SKILL_HINT_START).and_then(|t| t.split_once(SKILL_HINT_END)).map_or(tail, |(_, after)| after);
            let Some((_, body)) = tail.strip_prefix(" wrote to ").and_then(|r| r.split_once(":\n")) else {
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

    fn steer_title(&self, who: &[String]) -> String {
        let unsupported: Vec<&str> = who
            .iter()
            .map(String::as_str)
            .filter(|name| !self.agents.iter().any(|a| !a.removed && name.strip_prefix('@') == Some(a.name.as_str()) && a.harness.features().steer_jobs))
            .collect();
        if unsupported.is_empty() {
            "Steer: deliver this now. A running command continues in the background.".into()
        } else if unsupported.len() == who.len() {
            "Steer: interrupt the turn and deliver this now. A running command stops.".into()
        } else {
            format!("Steer: deliver this now. A running command stops for {}.", unsupported.join(", "))
        }
    }

    /// The first screen, collab's own: its logo, the
    /// bloom, the name and version, the members, a tip.
    fn welcome(&self) -> ui::Col<Msg> {
        let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| format!("@{}", a.name)).collect();
        brand(ui::col().key("welcome").role("collab.welcome"), self.surface.logo.as_ref())
            .child(ui::text(names.join("  ")).key("members").role("collab.members"))
            .child(ui::text(format!("{} · /help", self.wakes())).key("tip").role("collab.tip"))
    }

    fn web_filter_pill(&self) -> Node<Msg> {
        let mut pill =
            ui::row().key("watch").role("collab.view.composer.watch").prop("align", "center").prop("gap", "xs").child(ui::icon("funnel").key("icon"));
        let label = if let Filter::Agent(i) = self.filter {
            let name = &self.agents[i].name;
            pill = pill
                .prop("ref", name)
                .prop("title", format!("Only @{name} is shown. Your message goes to @{name}."))
                .child(self.member_avatar(name).key("avatar").size(ui::AvatarSize::Xs));
            format!("@{name}")
        } else {
            "Group only".into()
        };
        pill.child(ui::text(label).key("label").prop("wrap", "none").prop("truncate", "end"))
            .child(
                ui::button("")
                    .key("exit")
                    .icon("x")
                    .size(ui::ButtonSize::Sm)
                    .variant(ui::ButtonVariant::Quiet)
                    .prop("aria", "Show everyone")
                    .prop("title", "Show everyone  Esc")
                    .on_click(Msg::ShowAll),
            )
            .into()
    }

    fn shell_chip(hint: String, browser: bool) -> Node<Msg> {
        ui::row()
            .key("address")
            .role(screen_role!(browser, "composer.to"))
            .prop("align", "center")
            .prop("gap", "xs")
            .child(ui::icon("terminal").key("icon"))
            .child(ui::text("Shell").key("name").role(screen_role!(browser, "composer.to.name")).prop("wrap", "none").prop("shrink", 0))
            .child(ui::text(ui::span(hint).style(ui::Token::Muted)).key("state").role(screen_role!(browser, "composer.to.doing")))
            .into()
    }

    fn address_chip(name: &str, member: Option<&Agent>, browser: bool) -> Node<Msg> {
        let mut row = ui::row()
            .key("address")
            .role(screen_role!(browser, "composer.to"))
            .prop("ref", name)
            .prop("align", "center")
            .prop("gap", "xs")
            .child(ui::text(format!("@{name}")).key("name").role(screen_role!(browser, "composer.to.name")).prop("wrap", "none"));
        if let Some(member) = member {
            let (status, text) = match member.status {
                Status::Idle => ("done", "Idle"),
                Status::Working => ("running", "Working"),
                Status::Asking => ("running", "Waiting for approval"),
                Status::NotStarted | Status::Exited => ("stopped", "Off"),
            };
            row = row
                .prop("status", status)
                .child(ui::text(text).key("state").role(screen_role!(browser, "composer.to.doing")).prop("wrap", "none").prop("truncate", "end"));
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

    /// The composer's bar, as omp's: where the group works at the left
    /// (Tern inserts its folder; Collab supplies the browser's); at the right Stop
    /// while a member works, else the send key.
    pub(super) fn composer_bar(&self, show_recipients: bool, facts: Vec<Node<Msg>>, folder: Option<&[Node<Msg>]>, suggestions: Option<Node<Msg>>) -> Node<Msg> {
        let mut place = ui::status()
            .key("extras")
            .role(screen_role!(self.surface.browser || folder.is_some(), "composer.extras"))
            .prop("transparent", true)
            .prop("grow", 1)
            .children(folder.into_iter().flatten().cloned());
        // the person's inbox follows the folder, as the ratatui rule
        // has it: what is unread in the warning tone (it shows on the
        // text, as its span's color; tern 0.9.55 leaves the icon gray in
        // the composer bar, and collab's sheet does not restyle it); a click opens
        // the posts to the person. tern's `inbox` icon in the icon slot, as
        // the other segs have theirs, so its gap is theirs. Its key in its
        // hover tip and in /help, not on the bar.
        let n = self.inbox_unread_count() + self.unseen_failures().count();
        let inbox = if n == 0 { ui::seg("messages") } else { ui::seg(ui::span(format!("messages · {n} new")).style(ui::Token::Warning)).tone(Tone::Warning) }
            .prop("icon", "inbox");
        // Leave space in Tern's welcome bar. The Web rail keeps its doors in place.
        if folder.is_some() || n > 0 || !self.first_screen() {
            place = place.child(inbox.key("unread").prop("title", "My Messages  Ctrl+P").on_click(Msg::Inbox));
        }
        if folder.is_some() || !self.head.is_empty() {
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
            let text = if to.contains(NO_MEMBER) {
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
                Some((e.who.clone(), e.first_line().to_owned()))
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
        // Keep the Members action when a narrow bar drops its default-priority segments.
        let members = self.agents.iter().filter(|a| !a.removed).count();
        if folder.is_some() || members > 0 {
            place = place.child(
                ui::seg(match members {
                    0 => "Members".to_owned(),
                    1 => "1 member".to_owned(),
                    _ => format!("{members} members"),
                })
                .key("crew")
                .prop("icon", "users")
                .prop("priority", 1)
                .prop("title", "Each member's model and effort  Ctrl+O")
                .on_click(Msg::Members),
            );
        }
        place = place.child(ui::seg("usage").key("spend").tone(Tone::Muted).prop("icon", "gauge").on_click(Msg::Spend)).children(facts);
        if folder.is_some() {
            place = place.child(ui::seg("Tape").key("tape").prop("icon", "activity").title("Tape").on_click(Msg::Tape(true)));
        }
        let end: Option<Node<Msg>> = if self.stop_button_visible() {
            Some(
                ui::text("")
                    .key("stop")
                    .role(screen_role!(self.surface.browser || folder.is_some(), "composer.stop"))
                    .prop("title", "Stop every member at work")
                    .on_click(Msg::StopAll)
                    .into(),
            )
        } else if self.replying().is_none() {
            Some(
                ui::node("kbd")
                    .key("send")
                    .role(screen_role!(self.surface.browser || folder.is_some(), "composer.send"))
                    .prop("keys", serde_json::json!(["enter"]))
                    .prop("title", "Send  ⏎")
                    .on_click(Msg::Submit(self.watched().map(str::to_owned))),
            )
        } else {
            None
        };
        ui::row()
            .key("bar")
            .role(screen_role!(self.surface.browser || folder.is_some(), "composer.bar"))
            .prop("align", "center")
            .prop("gap", "sm")
            .children(suggestions)
            .child(place)
            .children(end)
            .into()
    }

    pub(super) fn stop_button_visible(&self) -> bool {
        !self.close_screen.confirming && self.agents.iter().any(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking))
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
