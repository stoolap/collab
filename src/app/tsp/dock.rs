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

//! The dock's rows above the composer: toasts, the cards that wait for a
//! decision, the group's activity, queued posts and a shell's result.

use super::*;
use crate::app::decision::Decision;
use crate::app::help::deny_shortcut;
use crate::app::{AGY_COMMAND_WARNING, Entry, RULE_ANSWERS};

impl App {
    pub(super) fn dock_toasts(&self, dock: &mut Vec<Node<Msg>>, browser_warning: bool) {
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

    pub(super) fn decision_cards(&self, dock: &mut Vec<Node<Msg>>) -> (bool, Option<Decision>) {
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

    pub(super) fn dock_status(&self, dock: &mut Vec<Node<Msg>>, board: &str, stream_end: Option<&mut Vec<Node<Msg>>>) {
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
}
