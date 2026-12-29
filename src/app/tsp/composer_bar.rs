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

//! The composer as drawn: its field, its chips, and the bar with the
//! group's facts, Stop and send.

use super::*;
use crate::app::{NO_MEMBER, VISIBLE_SUGGESTIONS, suggestion_label, suggestion_placeholder};

impl App {
    pub(super) fn dock_composer(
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
