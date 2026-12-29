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

//! What opens over the stream: the panels, the browser invite and the
//! composer's completion list.

use super::*;
use crate::app::suggestion_placeholder;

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

pub(super) fn browser_invite(invite: &crate::app::browser_link::Window) -> Node<Msg> {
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
    pub(super) fn panel_overlays(&self, layer: &mut Vec<Node<Msg>>, suggestion_width: usize, board: &str, web: bool, member_detail: Option<serde_json::Value>) {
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

    pub(super) fn autocomplete_overlay(&self, layer: &mut Vec<Node<Msg>>) {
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
}
