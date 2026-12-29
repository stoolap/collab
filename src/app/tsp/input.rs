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

//! What tern sends: the event loop, a button's message, the composer's
//! keys and its history.

use super::*;
use crate::app::VISIBLE_SUGGESTIONS;
use crate::app::decision::Decision;

const STOP_RETURN_GRACE: Duration = Duration::from_millis(400);

/// A draft that stayed after a send. Until the page has the frame that says
/// so, it measures its edits on an empty composer. Sizes are in UTF-16.
#[derive(Default)]
pub(super) struct KeptDraft {
    /// Where the page's text starts: the caret when the send ended.
    at: usize,
    /// The length of what the page typed there since.
    typed: usize,
    /// The draft with it. Any other text ends this state.
    text: String,
}

impl KeptDraft {
    /// Takes the text after an edit of what was typed.
    fn follow(self, text: &str) -> Option<Self> {
        let typed = (self.typed + utf16(text)).checked_sub(utf16(&self.text))?;
        Some(Self { typed, text: text.to_owned(), ..self })
    }

    /// Whether a send has only what the page typed since.
    fn typed_is(&self, sent: &str) -> bool {
        self.typed == utf16(sent) && self.text.encode_utf16().skip(self.at).take(self.typed).eq(sent.encode_utf16())
    }
}

fn utf16(text: &str) -> usize {
    text.encode_utf16().count()
}

impl App {
    pub(in crate::app) fn reply_index(&self) -> Option<usize> {
        self.reading.filter(|&i| matches!(self.panel, Some((Panel::Inbox, _))) && i < self.entries.len())
    }

    pub(super) fn inbox_failure(&self, i: usize) -> bool {
        self.entries.get(i).is_some_and(|e| matches!(e.kind, Kind::Error | Kind::Info) && e.agent.is_some())
    }

    fn reply_editor_open(&self) -> bool {
        self.reply_index().is_some_and(|i| !self.inbox_failure(i))
    }

    pub(in crate::app) fn editor_focus(&self) -> &'static str {
        if self.reply_editor_open() {
            REPLY
        } else if self.voting().is_some() && self.why_open() {
            WHY
        } else {
            EDITOR
        }
    }

    /// Whether the `/web` window is open. Only the local Tern screen shows it.
    pub(super) fn browser_window(&self) -> bool {
        !self.surface.browser && self.commands.web.as_ref().is_some_and(|link| link.window.is_some())
    }

    /// The field of an open sign-in or saved endpoints window that has
    /// the keys. A question that ends something has none: there it is the
    /// way out.
    pub(super) fn window_field(&self) -> Option<&'static str> {
        if self.close_screen.confirming {
            return Some(super::close::CANCEL_ID);
        }
        if matches!(self.panel, Some((Panel::Plan, _))) && self.review.cancel_plan.is_some() {
            return Some(super::review::KEEP_ID);
        }
        if let Some(group) = &self.sign_in {
            return group.window.shows_field().then_some(super::super::signin::FIELD_ID);
        }
        if self.askpass_shown() {
            return Some(super::super::askpass::FIELD_ID);
        }
        self.other_endpoints.as_ref().and_then(|window| window.focus())
    }

    /// Send from Tern's main editor, without giving Enter to the active panel.
    /// `watched` is the member watched in the frame it was sent from: a
    /// draft that names no one goes to that member, wherever the view has
    /// moved since.
    fn send_composer(&mut self, text: Option<String>, watched: Option<String>) {
        if self.inbox_review_open() {
            return;
        }
        // The page did not know yet that the draft before it stayed: both go, as the composer has them.
        let kept = self.surface.kept_draft.take().filter(|kept| kept.text == self.input.text());
        let text = text.map(|sent| kept.filter(|kept| kept.typed_is(&sent)).map_or(sent, |kept| kept.text));
        if text.as_deref().is_some_and(Provider::is_return_address) {
            self.error(crate::harness::sign_in::CLOSED_ADDRESS.into());
            return;
        }
        if self.reply_editor_open() || self.noting.is_some() || self.why_open() {
            // An editor in the panel owns `input`. A send from a previous
            // frame includes its group text; it must not replace that draft.
            if let Some(text) = text {
                use super::super::skill_commands::Submission;
                if let Some(skill) = self.submit_skill(&text, watched.as_deref(), false) {
                    let text = match skill {
                        Submission::Sent => return,
                        Submission::Keep => text,
                        Submission::Replace(retry) => retry,
                    };
                    // Keep the deferred group draft apart from the panel's editor.
                    if let Some(draft) = self.surface.draft.as_mut() {
                        *draft = text;
                    } else {
                        self.record_submission(&text);
                        self.info("Use Ctrl+R to recover your skill request.".into());
                    }
                    return;
                }
                let mut draft = super::super::Prompt::default();
                draft.set(text);
                draft.emoji_word();
                let text = self.prepare_input(draft.text());
                let text = watched.and_then(|name| self.address_to(&name, &text)).unwrap_or(text);
                self.submit_text(&text, false);
            }
            return;
        }
        if let Some(text) = text {
            self.input.set(text);
        }
        if self.complete(true) || self.searching.is_some() {
            return;
        }
        self.pick = 0;
        if !self.input.is_empty() {
            self.submit_input_to(false, watched);
        }
    }

    /// After a send from the Web composer: tells the page when a draft is still in it.
    fn note_kept_draft(&mut self) {
        let kept = !self.input.is_empty() && self.noting.is_none() && self.editor_focus() == EDITOR;
        self.surface.kept_draft =
            kept.then(|| KeptDraft { at: utf16(&self.input.text()[..self.input.cursor()]), typed: 0, text: self.input.text().to_owned() });
        self.surface.kept_sends += u32::from(kept);
    }

    /// Where in the draft an edit goes that the page measured on `len` units
    /// of text: at its own offsets, or in what was typed on a kept draft.
    /// None if the text has changed since.
    fn edit_offset(&mut self, len: usize) -> Option<usize> {
        if len == utf16(self.input.text()) {
            self.surface.kept_draft = None;
            return Some(0);
        }
        self.surface.kept_draft = self.surface.kept_draft.take().filter(|kept| kept.text == self.input.text());
        self.surface.kept_draft.as_ref().filter(|kept| kept.typed == len).map(|kept| kept.at)
    }

    /// The leading address, its member (none for @all), and the length to clear.
    pub(super) fn draft_address(&self) -> Option<(&str, Option<&Agent>, usize)> {
        let tail = self.input.text().strip_prefix('@')?;
        if !self.tern || self.panel.is_some() || self.searching.is_some() || self.secret_window() || self.tape || self.close_screen.confirming {
            return None;
        }
        let n = tail.bytes().take_while(|&b| crate::runtime::hub::is_name_byte(b)).count();
        let (name, rest) = tail.split_at(n);
        let member = if name == "all" {
            None
        } else {
            let member = self.agents.iter().find(|a| !a.removed && a.name == name)?;
            // Keep the existing summary if another recipient would be hidden.
            if rest.contains('@') {
                let mut other = false;
                crate::runtime::hub::for_each_addressed(rest, |to| {
                    other |= to == "all" || (to != name && self.agents.iter().any(|a| !a.removed && a.name == to));
                });
                if other {
                    return None;
                }
            }
            Some(member)
        };
        let rest = rest.trim_start_matches([' ', '\t']);
        Some((name, member, 1 + tail.len() - rest.len()))
    }

    pub(in crate::app) fn clear_address(&mut self, expected: Option<&str>) -> bool {
        let Some((name, _, end)) = self.draft_address() else { return false };
        if expected.is_some_and(|expected| name != expected) {
            return false;
        }
        // The removed prefix is ASCII. Keep the caret's position in the rest.
        let cursor = self.input.text()[end..self.input.cursor().max(end)].encode_utf16().count();
        self.input.edit(0, end, "", cursor);
        true
    }

    pub(crate) fn entry_index(&self, serial: u64) -> Option<usize> {
        self.entries.binary_search_by_key(&serial, |e| e.serial).ok()
    }

    pub(super) fn reveal_target(&self, serial: u64) -> Option<String> {
        self.entry_index(serial).map(|_| format!("main.{serial}"))
    }

    pub(super) fn inbox_search_reveal(&mut self) -> Option<String> {
        let (job, serial) = self.surface.inbox_search.opened?;
        if job == self.surface.inbox_search_revealed || self.reply_index().is_none_or(|i| self.entries[i].serial != serial) {
            return None;
        }
        self.surface.inbox_search_revealed = job;
        Some(format!("layer.inbox.conversation.thread.{serial}"))
    }

    /// The post that came to the open conversation while the person was away,
    /// or the one opened over another conversation.
    pub(super) fn conversation_reveal(&mut self) -> Option<String> {
        let serial = self.revealed_post(self.surface.browser)?;
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let above = self.surface.inbox_search.opened.is_some() || self.conversation_waits(self.reply_index()?, &board).next().is_some();
        Some(format!("layer.inbox.{}thread.{serial}", if above { "conversation." } else { "" }))
    }

    /// The board's tasks that wait for the reply to conversation `i`: id and title.
    pub(super) fn conversation_waits<'a>(&self, i: usize, board: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> + use<'a> {
        let question = self.surface.task_wait_reply.unwrap_or(self.entries[i].post);
        board
            .lines()
            .filter_map(board_item)
            .filter(move |(_, _, title)| super::super::task_wait_question(title) == Some(question))
            .map(|(id, _, title)| (id, title))
    }

    fn entry_action_index(&mut self, serial: u64, action: EntryAction) -> Option<usize> {
        let index = self.entry_index(serial);
        let target = index.filter(|&i| {
            let e = &self.entries[i];
            // what My messages lists
            let listed = || {
                e.kind == (Kind::Post { to_me: true })
                    || (e.kind == Kind::Notice && e.topic == "done" && e.about.whom.as_deref() == Some(self.opts.human.as_str()))
                    || e.agent.is_some_and(|a| self.surface.unseen_failures.get(&a).is_some_and(|&(j, _)| j == i))
            };
            match action {
                EntryAction::Read => matches!(self.panel, Some((Panel::Inbox, _))) && listed(),
                EntryAction::Open => self.can_open() && listed(),
                EntryAction::Retry => e.can_retry(),
                EntryAction::CopyError => e.is_retry_notice(),
                EntryAction::Unfold(_) => matches!(e.kind, Kind::Tool(_)) || e.compaction.is_some(),
            }
        });
        if target.is_none() {
            let label = match action {
                EntryAction::Read => "read",
                EntryAction::Open => "open",
                EntryAction::Retry => "retry",
                EntryAction::CopyError => "copy error",
                EntryAction::Unfold(_) => "unfold",
            };
            self.log_discarded_entry(label, serial, if index.is_some() { "not available" } else { "trimmed" });
        }
        target
    }

    /// Copies `text` to the clipboard: its OSC 52 sequence, and the Copied
    /// toast that shows it.
    pub(super) fn copy(&mut self, text: String) -> String {
        let osc = osc52(&text);
        self.surface.copied = Some((self.surface.copied.as_ref().map_or(1, |c| c.0 + 1), text));
        osc
    }

    fn log_discarded_entry(&mut self, label: &'static str, serial: u64, why: &str) {
        if serial < self.next_entry_serial && self.surface.discarded_entry_actions.insert((label, serial)) {
            crate::log!("Tern discarded stream action: {label} serial={serial} ({why})");
        }
    }

    /// The SDK found no current route. Identify the old action for the log only.
    pub(super) fn discarded_entry_event(&mut self, event: &Event) {
        let (label, serial) = match event {
            Event::Select(s) if s.id == "layer.inbox.posts" => ("read", s.item.strip_prefix("layer.inbox.posts.")),
            Event::Action(a) if a.act == "click" => match a.id.strip_prefix("layer.inbox.end.goto-") {
                Some(serial) => ("goto", Some(serial)),
                None => ("retry", a.id.strip_prefix("main.").or_else(|| a.id.strip_prefix("layer.inbox.")).and_then(|id| id.strip_suffix(".retry"))),
            },
            // a toast's Open clicked after a newer toast took its place
            Event::Action(a) if a.act == "open" => ("open", a.id.strip_prefix("dock.toast")),
            Event::Toggle(t) => {
                let Some(id) = t.id.strip_prefix("main.") else { return };
                let serial = match id.split_once('.') {
                    None => id,
                    Some((serial, "out")) => serial,
                    Some((serial, child)) if child.strip_prefix("out.").is_some_and(|s| s.parse::<u64>().is_ok()) => serial,
                    _ => return,
                };
                // A read group's Output and its calls share one diagnostic, keyed by the group.
                ("unfold", Some(serial))
            }
            _ => return,
        };
        let Some(serial) = serial.and_then(|s| s.parse().ok()) else { return };
        let index = self.entry_index(serial);
        // Notices also toggle, but they never send the tool's unfold action.
        if label == "unfold" && index.is_some_and(|i| !matches!(self.entries[i].kind, Kind::Tool(_))) {
            return;
        }
        self.log_discarded_entry(label, serial, if index.is_some() { "not drawn" } else { "trimmed" });
    }

    /// A button's message, from a tern click or a terminal one: the app's
    /// state changes, and what the screen must do comes back.
    pub(crate) fn on_msg(&mut self, m: Msg) -> Effect {
        self.on_msg_at(m, Instant::now())
    }

    pub(super) fn on_msg_at(&mut self, m: Msg, now: Instant) -> Effect {
        let mut fx = Effect::default();
        if self.close_screen.confirming {
            if let Msg::ExitDecision(confirm) = m {
                let (code, modifiers) = if confirm { (KeyCode::Char('d'), KeyModifiers::CONTROL) } else { (KeyCode::Esc, KeyModifiers::NONE) };
                self.close_key(KeyEvent::new(code, modifiers));
                if !confirm {
                    fx.caret = Some(self.editor_focus());
                }
            }
            return fx;
        }
        if self.secret_window()
            && matches!(
                &m,
                Msg::Edit(..) | Msg::WhyEdit(..) | Msg::Undo(_) | Msg::ComposerSend(..) | Msg::Send(_) | Msg::Focus | Msg::FocusField(_) | Msg::Submit(_)
            )
        {
            if let Msg::ComposerSend(text, _) | Msg::Send(text) = &m
                && (text == "/stop" || text.starts_with("/stop "))
            {
                if text.trim_start_matches("/stop").trim() == "$" {
                    self.stop_shells();
                    return fx;
                }
                let mut names = Vec::new();
                if text == "/stop" {
                    names.push("all".into());
                }
                super::super::for_each_mention(text, |n| names.push(n.to_owned()));
                self.stop_named(&names);
            }
            return fx;
        }
        let had_reply = self.tern && self.reply_index().is_some();
        if !matches!(self.panel, Some((Panel::Tasks, _))) {
            self.surface.task_detail = None;
            self.surface.task_assign = false;
        }
        let mut focus_editor = false;
        match m {
            Msg::Setup(_) | Msg::NoCommit(_) | Msg::GitIdentity(_) | Msg::Trust(_) | Msg::ExitDecision(_) => {}
            Msg::OpenBrowser if !self.surface.browser => self.request_browser(),
            Msg::NewBrowserCode if !self.surface.browser => self.renew_browser_code(),
            Msg::CloseBrowserInvite if !self.surface.browser => {
                if let Some(link) = &mut self.commands.web {
                    link.cancel();
                }
                focus_editor = true;
            }
            Msg::OpenBrowser | Msg::NewBrowserCode | Msg::CloseBrowserInvite => {}
            Msg::ProjectCheck(id, action) => {
                // Edit gives the command it shows the keys
                let focus = action == super::super::project_check::Action::Edit;
                self.project_check_action(id, action);
                if focus && self.check_field_shown() {
                    fx.caret = Some(CHECK_FIELD);
                }
            }
            Msg::SignIn(provider) => self.open_sign_in(provider),
            Msg::SignInAction(super::super::signin::Action::Cancel) => {
                self.cancel_sign_in();
                focus_editor = true;
            }
            Msg::SignInAction(action) => {
                if let Some(group) = &mut self.sign_in {
                    fx.copy = group.window.act(action).map(osc52);
                }
            }
            Msg::AskpassAction(action) => {
                if self.askpass_shown() {
                    self.askpass_action(action);
                    focus_editor = !self.secret_window();
                }
            }
            Msg::EndpointField(page, field, edit) => {
                if let Some(window) = &mut self.other_endpoints {
                    window.field_event(page, field, edit);
                }
            }
            Msg::EndpointAction(action) => {
                if self.other_endpoints.as_mut().is_some_and(|window| window.act(action)) {
                    self.other_endpoints = None;
                    focus_editor = true;
                }
            }
            Msg::Inbox => {
                self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Inbox)).then_some((Panel::Inbox, 0));
            }
            Msg::InboxSearchFocus if self.inbox_search_list() => {
                self.surface.inbox_search_keys = true;
                self.surface.inbox_search.selected = None;
                fx.caret = Some(INBOX_SEARCH);
            }
            Msg::InboxSearchEdit(from, to, text, cursor) if self.inbox_search_list() => {
                self.surface.inbox_search_keys = true;
                let state = &mut self.surface.inbox_search;
                let old = state.edit.text().to_owned();
                state.edit.edit(from, to, &text.replace(['\n', '\r', '\t'], " "), cursor);
                if let Some((cut, _)) = state.edit.text().char_indices().nth(256) {
                    state.edit.set(state.edit.text()[..cut].to_owned());
                }
                if old != state.edit.text() {
                    self.inbox_search_changed();
                }
            }
            Msg::InboxSearchClear if self.inbox_search_list() => {
                self.surface.inbox_search.edit.clear();
                self.inbox_search_changed();
                self.surface.inbox_search_keys = true;
                fx.caret = Some(INBOX_SEARCH);
            }
            Msg::InboxSearchOpen(revision, root) => self.inbox_search_open(revision, root),
            Msg::InboxSearchFocus | Msg::InboxSearchEdit(..) | Msg::InboxSearchClear => {}
            Msg::Tasks => {
                self.surface.task_detail = None;
                self.surface.task_assign = false;
                self.panel = (!matches!(self.panel, Some((Panel::Tasks, _)))).then_some((Panel::Tasks, 0));
            }
            Msg::WebTask(action) => self.web_task_action(action, &mut fx, &mut focus_editor),
            Msg::Members => {
                // the terminal's on the model the member runs on, as Ctrl+O
                self.panel = if matches!(self.panel, Some((Panel::Members, _))) { None } else { self.open_models() };
            }
            Msg::Keys => {
                self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Keys)).then_some((Panel::Keys, 0));
            }
            Msg::HelpSection(index) => {
                if matches!(self.panel, Some((Panel::Keys, _))) {
                    self.panel = Some((Panel::Keys, index.min(HELP_SECTIONS - 1)));
                }
            }
            Msg::Spend => {
                if matches!(self.panel, Some((Panel::Spend, _))) {
                    self.panel = None;
                    self.spend_detail = None;
                } else {
                    self.open_spend();
                }
            }
            Msg::WebPerformance(action) if self.surface.browser && matches!(self.panel, Some((Panel::Spend, _))) => {
                self.surface.performance.select(action);
            }
            Msg::WebPerformance(_) => {}
            Msg::OpenPerformance if self.surface.browser => {
                self.open_spend();
                self.surface.performance_first = true;
                self.surface.member_bar_peek = None;
            }
            Msg::PerformanceDay(bounds) if self.surface.browser => {
                self.surface.member_day.get_mut().set(bounds, chrono::Utc::now().timestamp_millis());
            }
            Msg::OpenPerformance | Msg::PerformanceDay(_) => {}
            Msg::SpendDetail(i) => self.toggle_spend_detail(i),
            Msg::SpendContext(i) => self.toggle_context_selection(i),
            Msg::SpendMember(name, context) => {
                if let Some(i) = self.agents.iter().position(|a| !a.removed && a.name == name) {
                    if context {
                        self.toggle_context_selection(i);
                    } else {
                        self.toggle_spend_detail(i);
                    }
                }
            }
            Msg::SpendMembers(open) => self.spend.context_menu = open,
            Msg::Goto(i) => {
                self.goto(i);
                fx.reveal = Some(self.entries[i].serial);
            }
            Msg::OpenTaskQuestion(task, question) => {
                if self.open_task_question(task, question) {
                    focus_editor = true;
                }
            }
            Msg::Entry(serial, action) => {
                if let Some(i) = self.entry_action_index(serial, action) {
                    match action {
                        EntryAction::Read => {
                            self.read(Some(i));
                            focus_editor = true;
                        }
                        EntryAction::Open => {
                            self.open_message(i);
                            focus_editor = true;
                        }
                        EntryAction::Retry => self.retry(i),
                        EntryAction::CopyError => fx.copy = Some(self.copy(self.entries[i].failure_text())),
                        EntryAction::Unfold(open) => {
                            if let Some(summary) = &mut self.entries[i].compaction {
                                summary.open = open;
                            } else if open && !self.opened.contains(&i) {
                                self.opened.push(i);
                            }
                        }
                    }
                }
            }
            // kept once opened: a run's toggle does not say which of its
            // lines closed, so another may still be open
            // the terminal draws the fold itself: its card closes again
            Msg::Unfold(i, open) => {
                if open && !self.opened.contains(&i) {
                    self.opened.push(i);
                } else if !open && !self.tern {
                    self.opened.retain(|&o| o != i);
                }
            }
            Msg::Later(id) => {
                self.put_off.insert(id);
            }
            Msg::Poll(id, n) => self.poll_pick(id, n),
            Msg::Question(id, n, action) => {
                use super::super::question::{Action, OTHER};

                if self.tern && matches!(action, Action::EditOther) {
                    fx.caret = Some(OTHER);
                }
                focus_editor = matches!(action, Action::Other(_) | Action::SaveOther | Action::BackOther);
                self.question_action(id, n, action);
            }
            Msg::Ballot(id) => {
                let i = self.bring(id);
                self.goto(i);
                fx.reveal = Some(self.entries[i].serial);
            }
            Msg::Read(i) => {
                self.read(i);
                if i.is_none() && !self.surface.inbox_search.edit.is_empty() {
                    self.drop_inbox_search_posts();
                    self.surface.inbox_search_keys = true;
                    fx.caret = Some(INBOX_SEARCH);
                }
                focus_editor = true;
            }
            // with a vote's why in its card, the composer shows none
            // and sending is Vote, not the TUI's /vote
            Msg::ComposerSend(..) | Msg::Send(_) | Msg::Submit(_) | Msg::Edit(..) | Msg::Undo(_) if self.tern_question_editing() => {}
            Msg::Submit(watched) if self.tern => self.send_composer(None, watched),
            Msg::Send(_) | Msg::Submit(_) if self.why_open() => {
                if self.voting().is_some_and(|(id, _)| self.decision_is_ready(Decision::Poll(id), now)) {
                    self.cast();
                    focus_editor = true;
                }
            }
            Msg::ComposerSend(text, watched) => self.send_composer(Some(text), watched),
            Msg::Send(text) => {
                if self.noting.as_ref().is_some_and(|n| n.0 == Self::PLAN_BACK)
                    && !self.plan_decision().is_some_and(|decision| self.decision_is_ready(decision, now))
                {
                    return fx;
                }
                if Provider::is_return_address(&text) {
                    self.error(crate::harness::sign_in::CLOSED_ADDRESS.into());
                    return fx;
                }
                self.input.set(text);
                self.key_at(KeyEvent::from(KeyCode::Enter), now);
            }
            // a click placing the caret, or a selection typed over; one
            // measured on text that has changed since is stale
            Msg::Edit(from, to, text, cursor, len) => {
                if Provider::is_return_address(&text) {
                    self.error(crate::harness::sign_in::CLOSED_ADDRESS.into());
                    return fx;
                }
                if let Some(at) = self.edit_offset(len) {
                    let (from, to, cursor) = (from + at, to + at, cursor + at);
                    if self.surface.browser && text.len() >= 33 && self.commands.is_attachment(std::path::Path::new(&text)) {
                        // A space after each mark keeps the next image apart from it.
                        let mark = self.mark_image(&text) + " ";
                        self.input.edit(from, to, &mark, from + utf16(&mark));
                    } else {
                        // a Backspace into a reference ("pr://1364") takes it whole
                        let (from, to, cursor) = match text.is_empty() {
                            true => {
                                let (f, t) = super::super::refs::whole(self.input.text(), from, to);
                                (f, t, f)
                            }
                            false => (from, to, cursor),
                        };
                        self.input.edit(from, to, &text, cursor);
                    }
                    self.surface.kept_draft = self.surface.kept_draft.take().and_then(|kept| kept.follow(self.input.text()));
                }
            }
            Msg::WhyEdit(from, to, text, cursor, len) => {
                if let Some((_, b)) = self.voting() {
                    let p = self.input.text()[..b].encode_utf16().count();
                    if len + p == self.input.text().encode_utf16().count() {
                        self.input.edit(from + p, to + p, &text, cursor + p);
                    }
                }
            }
            // of a field that has closed since, it is stale
            Msg::Undo(field) => {
                if field == self.draft_field() {
                    self.undo_draft(false);
                }
            }
            Msg::Focus => {
                self.surface.inbox_search_keys = false;
                self.surface.inbox_search.selected = None;
                focus_editor = true;
            }
            Msg::FocusField(id) => {
                self.surface.inbox_search_keys = false;
                fx.caret = Some(id);
            }
            // a click answers the ask it was drawn for, not one that took its place
            Msg::Answer(serial, allow, always) => {
                if self.ask_serial() == Some(serial) {
                    self.answer(allow, always);
                }
            }
            Msg::Open(name) => self.open(&name),
            Msg::Watch(ref name) | Msg::ToggleWatch(ref name) => match crate::agents::find(&self.agents, name) {
                Some(i) if !name.contains('/') && !self.agents[i].removed => {
                    self.filter = if matches!(m, Msg::ToggleWatch(_)) && self.filter == Filter::Agent(i) { Filter::All } else { Filter::Agent(i) };
                    self.peek = None;
                }
                _ if matches!(m, Msg::Watch(_)) => self.open(name),
                _ => {}
            },
            Msg::Stop(r) => self.stop(r),
            Msg::TrayAction(action, r) => self.tray_action(action, &r),
            Msg::SteerQueued(post, names) => self.steer_post(post, &names),
            Msg::CancelQueued(id) => self.unsend(id),
            Msg::Steer(name) => {
                self.input.set(format!("!@{name} "));
                focus_editor = true;
            }
            Msg::Suggest(g) => {
                if self.input.is_empty()
                    && self.searching.is_none()
                    && self.replying().is_none()
                    && !self.secret_window()
                    && let Some((i, offer)) = self.ghosts.iter().enumerate().rev().take(VISIBLE_SUGGESTIONS).skip(1).find(|(_, o)| o.text == g)
                    && offer.expires > Instant::now()
                {
                    self.input.set(self.ghosts.remove(i).text);
                    focus_editor = true;
                }
            }
            Msg::Tape(on) => {
                if on && !self.tape && self.surface.browser {
                    self.surface.web_tape.clear_range();
                }
                if self.surface.browser && (!on || !self.tape) {
                    self.surface.screen.tape_stage_bucket = None;
                    self.surface.screen.tape_story = Default::default();
                }
                self.tape = on;
            }
            Msg::TapeMidnight(at) => {
                let had_range = self.surface.web_tape.has_range();
                if self.tape && self.surface.browser && self.surface.web_tape.set_midnight(at) {
                    self.surface.screen.tape_stage_bucket = None;
                    if had_range {
                        self.surface.screen.tape_story = Default::default();
                    }
                }
            }
            Msg::TapeStageWindow(at) => {
                if self.tape && self.surface.browser {
                    self.surface.screen.tape_stage_bucket = self.surface.web_tape.stage_bucket(at);
                }
            }
            Msg::TapeStory(id) => {
                if self.tape && self.surface.browser {
                    self.surface.screen.tape_story.task(self.surface.web_tape.task(id));
                }
            }
            Msg::TapeActivityStory(value) if self.tape && self.surface.browser => self.web_tape_select_activity(&value),
            Msg::TapeExpandSteps(index) if self.tape && self.surface.browser => {
                if let Ok(index) = usize::try_from(index) {
                    self.surface.screen.tape_story.expand(index, &self.surface.web_tape);
                }
            }
            Msg::TapeTask(id) if self.tape && self.surface.browser => {
                self.web_task_action(super::web_tasks::Action::Detail(id), &mut fx, &mut focus_editor);
            }
            Msg::TapeMember(name) if self.tape && self.surface.browser => {
                if let Some(i) = crate::agents::find(&self.agents, &name).filter(|&i| !self.agents[i].removed) {
                    self.tape = false;
                    self.panel = Some((Panel::Member(i), 0));
                }
            }
            Msg::TapeDecision(value) if self.tape && self.surface.browser => self.web_tape_decision(&value),
            Msg::TapeActivityStory(_) | Msg::TapeExpandSteps(_) | Msg::TapeTask(_) | Msg::TapeMember(_) | Msg::TapeDecision(_) => {}
            Msg::Peek(name) => self.peek = Some(name).filter(|n| !n.is_empty()),
            Msg::BackgroundOpen(open) => self.set_background_open(open),
            Msg::BackgroundPeek(name) => self.surface.background.peek = Some(name).filter(|n| !n.is_empty()),
            Msg::MemberBarPeek { name, show } => self.surface.member_bar_peek = (!name.is_empty()).then_some((name, show)),
            Msg::Thread(name) => {
                self.tape = false;
                if let Some(i) = crate::agents::find(&self.agents, &name) {
                    self.filter = Filter::Agent(i);
                }
            }
            Msg::ClosePanel => {
                self.surface.task_detail = None;
                self.surface.task_assign = false;
                if self.review.cancel_plan.take().is_some() {
                    return fx;
                }
                self.cancel_model_choice(None);
                self.close_sessions();
                self.stop_branch_read();
                if matches!(self.panel, Some((Panel::Plan | Panel::Diff, _))) {
                    self.close_review_panel();
                } else {
                    self.panel = None;
                }
            }
            Msg::StopAll => self.stop_named(&["all".to_owned()]),
            Msg::StopPersonalShell(serial) => self.stop_personal_shell(serial),
            Msg::ClosePersonalShell(serial) => {
                focus_editor = self.dismiss_personal_shell(Some(serial));
            }
            // the terminal reads its queued clicks before it draws again: one
            // from a frame that watched another view sends nothing
            Msg::Submit(watched) => {
                if watched.as_deref() == self.watched() {
                    self.key(KeyEvent::from(KeyCode::Enter));
                }
            }
            Msg::ClearAddress(name) => focus_editor = self.clear_address(Some(&name)),
            Msg::ShowAll => {
                self.filter = Filter::All;
                focus_editor = self.surface.browser;
            }
            // a click takes the item, as Tab takes the picked one
            Msg::Pick(n) => {
                self.pick = n;
                self.key(KeyEvent::from(KeyCode::Tab));
                focus_editor = true;
            }
            Msg::PickTarget(target) => {
                let n = match target {
                    PickTarget::Completion(item) if self.searching.is_none() => self.list().iter().position(|(label, _)| *label == item),
                    PickTarget::History(item) if self.searching.is_some() => self.found().iter().position(|&i| self.sent[i] == item),
                    _ => None,
                };
                if let Some(n) = n {
                    self.pick = n;
                    focus_editor = self.complete(false);
                }
            }
            Msg::Ignore => return fx,
            Msg::Restart => self.restart(),
            Msg::Resume => self.pause(false),
            Msg::Retry(ix) => self.retry(ix),
            // the pick goes to the composer, where the person writes why
            Msg::Vote(id, n) => {
                // a why written already stays with the new pick
                let why = self.voting().map(|(_, b)| self.input.text()[b..].to_owned()).unwrap_or_default();
                self.input.set(format!("/vote {id} {n} {why}"));
                focus_editor = true;
            }
            // A refused vote keeps its field; a cast vote gives the keys back.
            Msg::Cast(id) => {
                if self.decision_is_shown(Decision::Poll(id)) && self.voting().is_some_and(|(picked, _)| picked == id) {
                    self.cast();
                    focus_editor = true;
                }
            }
            // as a vote: the person writes the note in the composer
            Msg::Review(id, verdict) => {
                self.start_task_verdict(id, &verdict);
                focus_editor = true;
            }
            Msg::PlanDelegation(task, revoke) => self.change_plan_delegation(task, revoke),
            Msg::Diff(id) => self.open_diff(id),
            Msg::DiffFile(n) => {
                self.drop_note();
                if let Some(d) = &mut self.diff {
                    d.3 = n;
                }
                // the terminal's from the file's first line, as ←→
                if let Some((Panel::Diff, row)) = &mut self.panel {
                    *row = 0;
                }
            }
            Msg::DiffPath(task, head, path) => {
                if matches!(self.panel, Some((Panel::Diff, _)))
                    && let Some((current, caption, files, _)) = self.diff.as_ref()
                    && *current == task
                    && *caption == head
                    && let Some(index) = files.iter().position(|(p, ..)| *p == path)
                {
                    return self.on_msg(Msg::DiffFile(index));
                }
            }
            Msg::DiffLine(target, row) => {
                if matches!(self.panel, Some((Panel::Diff, _)))
                    && let Some((Some(task), _, files, pick)) = self.diff.as_ref()
                    && *task == target.task
                    && files.get(*pick).is_some_and(|(path, patch, _)| *path == target.path && *patch == target.patch)
                {
                    self.note_on(row);
                    if self.noting.is_some() {
                        fx.caret = Some(NOTE);
                    }
                }
            }
            Msg::Model(m) => {
                if let Some(provider) = super::super::sign_in_choice(&m) {
                    self.open_sign_in(provider);
                    return fx;
                }
                if let Some((Panel::Model(i), _)) = self.panel
                    && self.knows_picker_model(&m)
                {
                    self.panel = None;
                    self.choose_model(i, &m);
                }
            }
            Msg::Effort(e) => {
                if let Some((Panel::Effort(i), _)) = self.panel
                    && self.efforts_of(i).contains(&e.as_str())
                {
                    self.panel = None;
                    self.pick_effort(i, &e);
                }
            }
            // the terminal's window on the member's model, as Tab
            Msg::Crew(name) => {
                self.crew = Some(name);
                let to = self.members_at();
                if let Some((Panel::Members, at)) = &mut self.panel {
                    *at = to;
                }
            }
            // a click on the one it is on already switches nothing
            Msg::SetModel(i, m) => {
                if let Some(provider) = super::super::sign_in_choice(&m) {
                    self.open_sign_in(provider);
                    return fx;
                }
                if i < self.agents.len() && self.knows_picker_model(&m) {
                    if self.agents[i].model.as_deref().unwrap_or("default") != m {
                        self.choose_model(i, &m);
                    } else {
                        self.cancel_model_choice(None);
                    }
                }
                if let (Some((Panel::Members, _)), false) = (&self.panel, self.tern) {
                    let at = self.picker_at(&m);
                    self.panel = self.panel.map(|(p, _)| (p, at));
                }
            }
            Msg::SetEffort(i, e) => {
                if i < self.agents.len() && self.efforts_of(i).contains(&e.as_str()) && effort_on(&self.agents[i]) != e {
                    self.pick_effort(i, &e);
                }
            }
            Msg::SetRole(i, role) => {
                if i < self.agents.len() && self.hub.role(&self.agents[i].name) != role {
                    self.set_role(i, role);
                }
            }
            Msg::Plan(i) => self.open_plan(i),
            // with any notes already written on it
            Msg::PlanApprove(serial) | Msg::PlanBack(serial) => {
                if let Ok(i) = self.entries.binary_search_by_key(&serial, |e| e.serial) {
                    if let Some(reason) = self.closed_plan(self.entries[i].post) {
                        self.info(reason);
                    } else if self.plan_waiting(i) {
                        let ok = matches!(m, Msg::PlanApprove(_));
                        self.open_plan(i);
                        self.plan_verdict(ok);
                        if !ok {
                            fx.caret = Some(PLAN_NOTE);
                        }
                    }
                }
            }
            Msg::PlanLine(row) => {
                self.note_at(row);
                fx.caret = Some(PLAN_NOTE);
            }
            Msg::PlanVerdict(id, ok) if self.panel.is_some_and(|(p, _)| p == Panel::Plan) && self.plan_decision() == Some(Decision::Plan(id)) => {
                self.plan_verdict(ok);
                // Send back's field opened: the keys go to it
                if self.noting.is_some() {
                    fx.caret = Some(PLAN_NOTE);
                }
            }
            Msg::PlanVerdict(id, _) => {
                if let Some(reason) = self.closed_plan(id) {
                    self.info(reason);
                }
            }
            Msg::PlanSendBack(id, why) => {
                if self.panel.is_some_and(|(p, _)| p == Panel::Plan)
                    && self.plan_decision() == Some(Decision::Plan(id))
                    && self.noting.as_ref().is_some_and(|n| n.0 == Self::PLAN_BACK)
                {
                    self.input.set(why);
                    self.plan_verdict(false);
                } else if let Some(reason) = self.closed_plan(id) {
                    self.info(reason);
                }
            }
            Msg::PlanNotes => self.send_plan_notes(),
            Msg::PlanCancel(id, confirm) => self.plan_cancel_action(id, confirm),
            Msg::Branch => self.open_branch(),
            // the terminal's change from its top, as ↑↓ leave it
            Msg::BranchPick(id) => {
                self.pick_branch_row(&id);
                if let Some((Panel::Branch, scroll)) = &mut self.panel {
                    *scroll = 0;
                }
            }
            Msg::CopyPick(id) => {
                self.copy_pick = id;
                if let Some((Panel::Copy, scroll)) = &mut self.panel {
                    *scroll = 0;
                }
            }
            Msg::ContextPick(name) => {
                let ask = !self.usages.contains_key(&name);
                self.pick_context(&name, ask);
            }
            Msg::ContextAsk(name) => self.pick_context(&name, true),
            Msg::SessionPick(id) => self.select_session(&id),
            Msg::Session(id) => self.take_session(&id),
            Msg::RewindPick(id) => {
                self.rewind_pick = id;
                self.rewind_ask = None;
            }
            Msg::RewindAsk(id) => {
                if let (Some((Panel::Rewind(i), _)), Ok(k)) = (self.panel, id.parse::<usize>())
                    && k < self.agents[i].turns.len()
                {
                    self.rewind_ask = Some((k, self.agents[i].turns.len()));
                }
                self.rewind_pick = id;
            }
            Msg::Rewind(id) => {
                if let (Some((Panel::Rewind(i), _)), Ok(k)) = (self.panel, id.parse::<usize>())
                    && k < self.agents[i].turns.len()
                {
                    // only what the question said: a message since asks again
                    if self.rewind_ask != Some((k, self.agents[i].turns.len())) {
                        return self.on_msg(Msg::RewindAsk(id));
                    }
                    self.rewind_ask = None;
                    self.panel = None;
                    self.rewind_to(i, k);
                }
            }
            Msg::Copy(id) => {
                if let Some(text) = self.copy_rows().into_iter().find(|r| r.0 == id).map(|r| r.3) {
                    fx.copy = Some(self.copy(text));
                    self.panel = None;
                }
            }
            Msg::CopyProjectPath => fx.copy = Some(self.copy(self.paths.root.display().to_string())),
            Msg::CopyCommit(full) => {
                if matches!(self.panel, Some((Panel::Branch, _))) && self.picked_commit().is_some_and(|commit| commit.full == full) {
                    fx.copy = Some(self.copy(full));
                }
            }
            Msg::BranchClearSearch => {
                if !self.review.branch_query.is_empty() && matches!(self.panel, Some((Panel::Branch, _))) {
                    self.review.branch_query.clear();
                    self.sync_branch_search();
                }
            }
            Msg::BranchMerge => {
                if let Some(name) = self.branch_pick.strip_prefix("m:").map(str::to_owned) {
                    self.merge(&format!("@{name}"), None);
                    self.panel = None;
                }
            }
        }
        self.settle_review_navigation();
        self.refresh_review_draft();
        self.clear_inbox_search_on_close();
        self.cancel_closed_task_search();
        if self.tern && fx.caret.is_none() && (focus_editor || had_reply != self.reply_index().is_some()) {
            fx.caret = Some(self.editor_focus());
        }
        fx
    }

    pub(crate) fn run_tsp(
        &mut self,
        tern: Session<Msg>,
        rx: Receiver<Ev>,
        server: &mut Option<crate::runtime::server::Server>,
        forced: &mut bool,
        resume: Option<&crate::app::ResumeToken>,
    ) -> io::Result<()> {
        self.run_tsp_screens(Some(tern), None, rx, server, forced, resume)
    }

    pub(in crate::app) fn run_tsp_screens(
        &mut self,
        tern: Option<Session<Msg>>,
        web: Option<WebScreenInbox>,
        rx: Receiver<Ev>,
        server: &mut Option<crate::runtime::server::Server>,
        forced: &mut bool,
        resume: Option<&crate::app::ResumeToken>,
    ) -> io::Result<()> {
        self.tern = true;
        let mut tern = if let Some(mut s) = tern {
            self.surface.no_tray = !s.caps().has_feature("tray");
            self.surface.hour12 = s.caps().hour12;
            self.surface.pace = s.caps().has_feature("pace");
            let opts = SurfaceOptions::inline().title(self.opts.name.clone().unwrap_or_else(|| "collab".into())).role("omp.session");
            let sf = s.open(opts).map_err(io::Error::other)?;
            Some((s, sf))
        } else {
            None
        };
        // the hub's and the members' events wake the wait for keys
        let waker = tern.as_ref().and_then(|(s, _)| s.waker());
        let (wake_main, main_wake) = mpsc::sync_channel(1);
        let headless_wake = if web.is_some() || tern.is_none() { Some(wake_main) } else { None };
        // and a quiet group's screen is drawn again each 30 s, for what
        // counts time on it (an idle member's cache)
        let wait = Some(if waker.is_some() || tern.is_none() { Duration::from_secs(30) } else { Duration::from_millis(200) });
        let notify: web_screen::Wake = std::sync::Arc::new(move || {
            if let Some(w) = &waker {
                w.wake();
            }
            if let Some(w) = &headless_wake {
                let _ = w.try_send(());
            }
        });
        let tern_hour12 = tern.as_ref().map(|_| self.surface.hour12);
        let mut web = web.map(|inbox| web_screen::Browser::new(inbox, notify.clone(), &self.paths.root, tern_hour12));
        let (tx, events) = mpsc::channel();
        self.event_workers.forward_and_wake(rx, tx, |ev| ev, move || notify())?;
        // the status strip is part of the screen: no band of its own, the
        // body's text size rather than the kit's 11.5 px
        let resume = if let Some((s, sf)) = &mut tern {
            s.stylesheet(*sf, "collab", Some(SHEET)).map_err(io::Error::other)?;
            if self.commands.web.as_ref().is_some_and(|link| !link.recording) {
                s.stylesheet(*sf, "browser-invite", Some(super::view::INVITE_SHEET)).map_err(io::Error::other)?;
            }
            let resume = resume
                .filter(|_| s.caps().term == "tern")
                // A failed roster write can leave a different group on disk.
                .filter(|_| {
                    let active = self.agents.iter().filter(|a| !a.removed).map(|a| a.name.as_str());
                    self.paths.last_members().is_some_and(|saved| saved.split(',').eq(active))
                })
                .filter(|token| match token.report(&self.paths.root) {
                    Ok(report) => s.write_raw(report.as_bytes()).is_ok(),
                    Err(reason) => {
                        crate::log!("collab: Tern resume not registered: {reason}");
                        false
                    }
                });
            self.retitle();
            self.surface.logo = logo_blob(s);
            self.surface.spin = s.blob(SPIN.as_bytes().to_vec(), Some("image/svg+xml")).ok();
            resume
        } else {
            self.surface.title = self.opts.name.clone().unwrap_or_else(|| "collab".into());
            None
        };
        let (mut reported, mut status, mut scratch) = (String::new(), String::new(), crate::app::startup::StatusMsg::default());
        // a message for the person to scroll to, once the frame holds it
        let mut reveal = None;
        // a field to have the keys once tern has it: after the render. The
        // editor's first one too, as Tern refuses a focus on a node it has
        // not drawn.
        let mut caret: Option<&str> = Some(self.editor_focus());
        // a window's field that has the keys, focused once it shows
        let mut field = None;
        // how many entries were looked at for a done's png
        let mut scanned = 0;
        let mut gone = false;
        let mut visible = tern.is_some();
        // when the person last pressed or typed in Tern: with Tern showing
        // the surface and its input the newest, the tab's notice keeps quiet
        let mut tern_pressed_at: Option<Instant> = None;
        let mut stop_return_until = None;
        let mut group_visible = visible;
        // Last preview submitted to the SDK, and the frame that carries it.
        let mut preview: Option<(u64, u64)> = None;
        let mut last_ack = 0;
        // a line in collab's log when Tern stops acking the frames
        let (mut watch, surface) = (super::frames::Watch::default(), tern.as_ref().map(|(s, sf)| s.surface_id(*sf).to_owned()).unwrap_or_default());
        // the last wake brought nothing the screen shows: wait on to the
        // same deadline, not draw the same frame again
        let (mut drawn_at, mut deadline, mut skip) = (Instant::now(), None, false);
        self.prepare_report();
        self.publish_status();
        while !self.quit {
            if let Some(link) = &mut self.commands.web {
                if link.interrupted() {
                    self.quit = true;
                    break;
                }
                match link.update(&self.paths.data, &self.paths.root, self.tx.as_ref()) {
                    Ok(false) => {}
                    Ok(true) => {
                        skip = false;
                        self.tell_code_given();
                    }
                    Err(error) if tern.is_none() && !link.listening() => return Err(error),
                    Err(error) => {
                        link.failed(&error);
                        skip = false;
                        self.tell_code_given();
                    }
                }
            }
            if let Some(web) = &mut web {
                if web.update(self) {
                    skip = false;
                    // A field opened by the browser must not take Tern's keys.
                    field = self.window_field();
                }
                if self.quit {
                    break;
                }
                let shown = visible || web.visible();
                let first_hidden = (group_visible && !shown).then_some(self.next_entry_serial);
                web.hidden_interval(shown, first_hidden);
                if !visible {
                    if shown {
                        self.surface.hidden_from = None;
                    } else if let Some(first) = first_hidden {
                        self.surface.hidden_from.get_or_insert(first);
                    }
                }
                group_visible = shown;
            }
            skip &= !self.seen_at(web_screen::seen(web.as_ref(), tern.is_some() && visible, tern_pressed_at));
            let was_signing_in = self.secret_window();
            self.poll_sign_in();
            self.poll_askpass();
            self.poll_endpoints();
            self.poll_project_check();
            self.tick_api_waits();
            if was_signing_in && !self.secret_window() {
                caret = Some(self.editor_focus());
            }
            let window_field = self.window_field();
            if window_field != field {
                field = window_field;
                caret = window_field.or(caret);
            }
            skip &= !self.tick_spend_history();
            self.publish();
            // the Diff sheet closed, however: its change is not kept;
            // the Branch picker's preview keeps its picked row's
            if !matches!(self.panel, Some((Panel::Diff | Panel::Branch, _))) {
                self.diff = None;
            }
            // a note half written goes with the Diff or Plan panel, the draft back
            if !matches!(self.panel, Some((Panel::Diff | Panel::Plan, _))) {
                self.drop_note();
            }
            if !matches!(self.panel, Some((Panel::Branch, _))) {
                self.log = None;
                self.stop_branch_preview(false);
                self.stop_branch_read();
            }
            // the pane's width in columns, kept up by tern's resize events
            if let Some((s, _)) = &tern {
                self.surface.cols = s.caps().cols;
            }
            // My messages opens on its list again
            if !self.keeps_inbox_open() && self.reading.take().is_some() {
                self.left_post();
            }
            self.clear_inbox_search_on_close();
            self.cancel_closed_task_search();
            // an armed recap wakes the loop when the group has been settled
            // long enough; one due now is written before this frame
            let now = Instant::now();
            let recap = self.recap_tick(now);
            let (expired, suggestion) = self.suggestion_tick(now);
            let replies_expired = self.surface.replies.tick(now);
            let (jobs_expired, job_expiry) = self.expire_completed_jobs(now, web.as_ref().is_some_and(web_screen::Browser::background_open));
            skip &= !expired && !replies_expired && !jobs_expired;
            // A recap can trim the stream and move the question's entry.
            let web_status = web.as_ref().is_some_and(web_screen::Browser::connected);
            let (idle, finished) = self.idle_tick(now, tern.is_some() || web_status);
            if tern.is_some() || web_status {
                self.program_status(&mut status, &mut scratch);
            }
            if let Some(web) = web.as_mut().filter(|_| web_status) {
                web.status(self, &status, web.quiet(tern.is_some() && visible, tern_pressed_at));
            }
            if let Some(text) = finished {
                let mut record = String::new();
                if let Some((s, _)) = &mut tern {
                    self.done_status(&text, false, &mut record);
                    let _ = s.write_raw(record.as_bytes());
                    // what waits shows again after it
                    reported.clear();
                }
                if let Some(web) = web.as_ref().filter(|_| web_status) {
                    self.done_status(&scratch.with_idle(text), true, &mut record);
                    web.once(&record, web.quiet(tern.is_some() && visible, tern_pressed_at));
                }
            }
            let hidden_question = if visible { None } else { self.hidden_question(scratch.question_entry()) };
            let hidden_serial = hidden_question.map(|i| self.entries[i].serial);
            let hidden_changed = !visible && hidden_serial != preview.map(|(serial, _)| serial);
            if let Some((s, sf)) = &mut tern
                && ((visible && !skip) || hidden_changed)
            {
                if visible {
                    drawn_at = now;
                    preview = None;
                    caret = self.open_returned(None).or(caret);
                    caret = self.check_caret(caret);
                }
                // a done's png goes to tern once, as the blob its card shows;
                // looked for only when entries came
                // the oldest half dropped (push): the last SHOWN again
                if self.entries.len() < scanned {
                    scanned = 0;
                }
                let new = self.entries.len() - scanned;
                scanned = self.entries.len();
                for e in self.entries.iter().rev().take(new.min(SHOWN)) {
                    if let Some(path) = shot_of(e)
                        && !self.surface.shots.contains_key(path)
                    {
                        let blob = std::fs::read(path).ok().and_then(|d| {
                            let (w, h) = png_size(&d)?;
                            let (w, h) = shot_preview_size(w, h);
                            Some((s.blob(d, Some("image/png")).ok()?, w, h))
                        });
                        self.surface.shots.insert(path.to_owned(), blob);
                    }
                }
                let before = self.surface.wire.seen(&surface);
                watch.rendering(before);
                let view = if visible { self.local_tern_view(before, now) } else { self.hidden_view(hidden_question, before, now) };
                super::frames::drawn(s.render(*sf, view))?;
                let after = self.surface.wire.seen(&surface);
                if visible {
                    // A render with no credits may still be in the SDK's queue.
                    let waiting = before.and_then(|b| {
                        (b.written.saturating_sub(b.acked) >= u64::from(s.caps().credits) && after.is_some_and(|a| a.written == b.written))
                            .then_some(b.written + 1)
                    });
                    self.surface.replies.submitted(Instant::now(), waiting);
                    if let Some(frame) = after {
                        self.surface.replies.written(frame.written, frame.written_at);
                    }
                }
                watch.rendered(after);
                #[cfg(test)]
                {
                    self.surface.frames += 1;
                }
                if hidden_changed {
                    // Even if all credits are in use, the SDK puts this
                    // view in the next frame unless another view replaces it.
                    preview = hidden_serial.map(|serial| (serial, before.map_or(1, |s| s.written + 1)));
                    scanned = 0;
                }
                let confirming = self.close_screen.confirming;
                if visible && (confirming || self.commands.web.as_ref().is_none_or(|link| link.window.is_none())) {
                    if !confirming {
                        let inbox = self.inbox_search_reveal();
                        if inbox.is_some() {
                            caret = Some(REPLY);
                        }
                        let conversation = self.conversation_reveal();
                        if let Some(target) = inbox.or(conversation).or_else(|| reveal.take().and_then(|serial| self.reveal_target(serial))) {
                            super::frames::drawn(s.reveal(*sf, &target, RevealAt::Start))?;
                        }
                    }
                    if let Some(id) = caret.take() {
                        self.surface.check_keys = id == CHECK_FIELD;
                        super::frames::drawn(s.focus(*sf, Some(&self.focus_node(id))))?;
                    }
                }
            } else if !visible {
                // The transcript can roll over while hidden. Rescan the visible window once it returns.
                scanned = 0;
            }
            // A question's hidden frame goes out before its notice can
            // bring the pane to the middle.
            if let Some((s, _)) = &mut tern
                && let Some(record) = self.tern_status(&status, &reported)
            {
                super::frames::notice(&status);
                let _ = s.write_raw(record.as_bytes());
                drop(record);
                std::mem::swap(&mut status, &mut reported);
            }
            if let Some(web) = &mut web
                && web.draw(self, !skip, now)
                && !visible
            {
                drawn_at = now;
            }
            let web_ticks = web.as_ref().is_some_and(web_screen::Browser::wants_ticks);
            if !skip || web_ticks {
                let mut timeout = if self.sign_in.is_some() || self.askpass_shown() || self.checking_endpoint() || self.spend_history_loading() {
                    Some(Duration::from_millis(100))
                } else {
                    wait
                };
                if (visible || web_ticks)
                    && let Some(redraw) = crate::app::wait_redraw(&self.agents, Instant::now(), drawn_at)
                {
                    timeout = Some(timeout.map_or(redraw, |t| t.min(redraw)));
                }
                deadline = timeout.map(|t| Instant::now() + t);
            }
            let reply = self.surface.replies.next().into_iter().chain(web.as_ref().and_then(web_screen::Browser::next)).min();
            let wake = deadline
                .into_iter()
                .chain(recap.into_iter().chain(idle).map(|left| now + left))
                .chain(suggestion)
                .chain(reply)
                .chain(self.surface.inbox_search.pending(now))
                .chain(job_expiry)
                .min();
            // and when the frames would stall, to say so: that wake draws nothing
            let stall = watch.due(self.surface.wire.seen(&surface), visible);
            let web_poll = self.commands.web.as_ref().filter(|link| link.should_poll()).map(|_| Instant::now() + Duration::from_millis(100));
            let timeout = wake.into_iter().chain(stall).chain(web_poll).min().map(|d| d.saturating_duration_since(Instant::now()));
            let input = if let Some((s, _)) = &mut tern {
                s.next(timeout)
            } else {
                let _ = main_wake.recv_timeout(timeout.unwrap_or(Duration::from_secs(30)));
                Ok(None)
            };
            // only a wake before the deadline, with events that change nothing drawn, skips the frame
            let mut drawn = !matches!(input, Ok(None)) || self.sign_in.is_some() || self.checking_endpoint() || wake.is_some_and(|d| Instant::now() >= d);
            // an ack the wait took ends a stall before this input counts
            let seen = self.surface.wire.seen(&surface);
            if let Some(frame) = seen {
                self.surface.replies.written(frame.written, frame.written_at);
            }
            if let Some(seen) = seen
                && seen.acked > last_ack
                && let Some(at) = seen.acked_at
            {
                last_ack = seen.acked;
                self.ack_decisions(seen.acked, at);
            }
            watch.check(seen, Instant::now(), visible);
            // a button of the person's, counted; typing and sending are not
            if let Ok(Some(Input::Msg(m, _))) = &input
                && let Some(name) = button(m)
            {
                self.used(&name);
            }
            let kind = match &input {
                Ok(Some(Input::Key(_))) => Some("key"),
                Ok(Some(Input::Msg(..))) => Some("msg"),
                Ok(Some(Input::Event(Event::Visible(_)))) => Some("event:visible"),
                Ok(Some(Input::Event(Event::Resize(_)))) => Some("event:resize"),
                Ok(Some(Input::Event(_))) => Some("event"),
                _ => None,
            };
            if let Some(kind) = kind {
                watch.input(kind, Instant::now(), visible);
            }
            // Tern said hidden and not shown again, yet the person pressed
            let was_visible = visible;
            // A stale Stop can be the very input that makes Tern visible again.
            // Consume the guard on the first click. Do not delay a second click or a key.
            let ignore_stop = matches!(&input, Ok(Some(Input::Msg(Msg::StopAll, Event::Action(a)))) if a.act == "click")
                && (stop_return_until.take().is_some_and(|until| Instant::now() < until) || !was_visible);
            if let Ok(Some(input)) = &input
                && (super::frames::shown_by(input)
                    || matches!(input, Input::Msg(Msg::Edit(..), Event::Edit(edit)) if edit.id == REPLY && (edit.from != edit.to || !edit.text.is_empty())))
            {
                tern_pressed_at = Some(Instant::now());
                if !visible {
                    if let Some((serial, _)) = preview.filter(|&(_, seq)| seen.is_some_and(|frames| frames.acked >= seq)) {
                        caret = self.open_returned(Some(serial)).or(caret);
                    } else {
                        // The person may still see the old frame. Do not
                        // turn its key or click into a conversation action.
                        self.surface.hidden_from = None;
                    }
                    self.surface.hidden = false;
                }
                super::frames::show(&mut visible, true, "input");
            }
            let disconnected = matches!(input, Err(tern_sdk::Error::InputClosed))
                || matches!(input, Ok(Some(Input::Event(Event::Gone(_))))) && tern.as_ref().is_some_and(|(s, sf)| !s.is_open(*sf));
            if disconnected {
                gone = true;
                if web.is_none() || self.commands.web.as_ref().is_some_and(|link| !link.listening()) {
                    break;
                }
                tern = None;
                visible = false;
                self.surface.screen = ScreenState::default();
                continue;
            }
            match input {
                Ok(Some(_)) if ignore_stop => {
                    if self.stop_button_visible() {
                        self.surface.show_notice("Stop was not pressed: this window had just come back.", "Click Stop again to stop everyone.".into());
                    }
                }
                Ok(Some(input)) => {
                    self.surface.input_acked = seen.map(|seen| seen.acked);
                    let fx = self.tsp_input(input, &surface, &mut visible);
                    // OSC 52, which tern puts on the clipboard as it lets programs
                    if let (Some(osc), Some((s, _))) = (&fx.copy, &mut tern) {
                        s.write_raw(osc.as_bytes()).map_err(io::Error::other)?;
                    }
                    if let (Some((target, by)), Some((s, sf))) = (fx.scroll, &mut tern) {
                        super::frames::drawn(s.scroll(*sf, &target, by))?;
                    }
                    reveal = fx.reveal.or(reveal);
                    caret = fx.caret.or(caret);
                }
                Ok(None) => {}
                Err(e) => return Err(io::Error::other(e)),
            }
            if visible && !was_visible {
                let resumed = Instant::now();
                watch.resumed(resumed);
                stop_return_until = (!ignore_stop).then_some(resumed + STOP_RETURN_GRACE);
            }
            drawn |= self.seen_at(web_screen::seen(web.as_ref(), tern.is_some() && visible, tern_pressed_at));
            while let Ok(ev) = events.try_recv() {
                drawn |= self.handle_drawn(ev);
            }
            self.restart_if_idle();
            self.prepare_report();
            self.publish_status();
            if self.checked.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) {
                self.announce_update();
                self.refresh_git();
                if tern.is_some() {
                    self.retitle();
                }
                self.check_rules();
                // kept as it goes too, so a crash loses no more than this
                let _ = self.keep();
                self.checked = Some(Instant::now());
                drawn = true;
            }
            skip = !drawn;
        }
        if gone && web.is_none() {
            self.restart = false;
        }
        if let Some(link) = &self.commands.web {
            link.group_closing(self.restart);
        }
        let closing = self.begin_close(server.take().ok_or_else(|| io::Error::other("missing server"))?)?;
        if let Some(web) = &mut web {
            web.closing(self, closing.stopping);
        }
        let closed = if let Some((mut s, sf)) = tern.filter(|_| !gone) {
            self.finish_tern(&mut s, sf, closing, forced, resume).and(s.close().map_err(io::Error::other))
        } else {
            self.wait_closed(closing)
        };
        if let Some(web) = web {
            web.close(self, &closed);
        }
        closed
    }

    fn finish_tern(
        &mut self,
        s: &mut Session<Msg>,
        sf: tern_sdk::Surface,
        closing: super::super::Closing,
        forced: &mut bool,
        resume: Option<&crate::app::ResumeToken>,
    ) -> io::Result<()> {
        let closed = self.close_tern(s, sf, closing, forced, resume);
        let _ = s.write_raw(b"\x1b]7501;state=idle:app=collab\x1b\\");
        // tern acks the last frames late over ssh, after close's 50 ms
        // drain, and the shell prints them: read them here
        if !*forced && s.is_open(sf) {
            let _ = s.pump(Duration::from_millis(300));
        }
        if !s.is_open(sf) {
            self.restart = false;
        }
        closed
    }

    pub(super) fn focus_node(&self, id: &'static str) -> std::borrow::Cow<'static, str> {
        let target = match id {
            WHY => self.voting().map(|(poll, _)| format!("{WHY}{poll}")),
            PLAN_NOTE => self.plan.as_ref().map(|(i, _)| format!("{PLAN_NOTE}{}", self.entries[*i].post)),
            INBOX_RESULTS => Some(format!("layer.inbox.{}", self.surface.inbox_search.list_key())),
            _ => None,
        };
        target.map_or(std::borrow::Cow::Borrowed(id), std::borrow::Cow::Owned)
    }

    pub(super) fn tsp_input(&mut self, input: Input<Msg>, surface: &str, visible: &mut bool) -> Effect {
        if matches!(input, Input::Key(_) | Input::Msg(..)) {
            self.recording(false, |app| app.once_shown(input, |app, input| app.take_input(input, surface, visible)))
        } else {
            self.take_input(input, surface, visible)
        }
    }

    fn take_input(&mut self, input: Input<Msg>, surface: &str, visible: &mut bool) -> Effect {
        let mut effect = Effect::default();
        self.surface.returned &= self.reply_editor_open();
        match input {
            // the tab's system notice clicked (collab's page, not Tern)
            Input::Event(Event::Unknown(raw)) if raw.get("ev").and_then(serde_json::Value::as_str) == Some("returned") => {
                let entry = raw.get("entry").and_then(serde_json::Value::as_u64);
                effect = self.return_to_status(raw.get("covered").and_then(serde_json::Value::as_bool).unwrap_or(false), entry);
            }
            Input::Event(event) => self.terminal_event(event, surface, visible),
            Input::Key(k) if self.close_screen.confirming => {
                if let Some(k) = key_event(&k) {
                    self.close_key(k);
                    if !self.close_screen.confirming && !self.quit {
                        effect.caret = Some(self.editor_focus());
                    }
                }
            }
            Input::Key(k) if self.browser_window() && key_event(&k).is_some_and(|k| k.code == KeyCode::Esc) => {
                effect = self.on_msg(Msg::CloseBrowserInvite);
            }
            // Cmd+A selects the composer's text: tern leaves selecting
            // to the app, as stoolap-tern does it; not the
            // reply's or a vote's why, which show only part of the text
            Input::Key(k) if self.secret_window() => {
                if k.name == "paste" {
                    self.handle(Ev::Paste(k.text.unwrap_or_default()));
                } else if let Some(k) = key_event(&k) {
                    self.key(k);
                    if !self.secret_window() {
                        effect.caret = Some(self.editor_focus());
                    }
                }
            }
            // Tern sends raw keys whichever field has the caret: the
            // command's go to it, not to the composer or a member
            Input::Key(k) if self.check_has_keys() => {
                if k.name == "paste" {
                    self.check_paste(&k.text.unwrap_or_default());
                } else if let Some(k) = if k.meta && k.name == "a" { Some(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)) } else { key_event(&k) }
                    && self.check_field_key(k)
                {
                    effect.caret = Some(self.editor_focus());
                }
            }
            Input::Key(k) if k.meta && k.name == "a" => {
                if self.inbox_search_list() && self.surface.inbox_search_keys {
                    self.surface.inbox_search.edit.select_all();
                } else if self.tern_question_editing() {
                    self.select_question_text();
                } else if self.replying().is_none() && !self.why_open() {
                    self.input.select_all();
                }
            }
            Input::Key(k) if k.name == "paste" => {
                if self.inbox_search_list() && self.surface.inbox_search_keys {
                    let input = &self.surface.inbox_search.edit;
                    let caret = input.text()[..input.cursor()].encode_utf16().count();
                    let from = if input.all() { 0 } else { caret };
                    let text = k.text.unwrap_or_default();
                    let end = from + text.encode_utf16().count();
                    effect = self.on_msg(Msg::InboxSearchEdit(from, caret, text, end));
                } else if matches!(self.panel, Some((Panel::Branch, _))) {
                    if let Some(text) = k.text.as_deref() {
                        let text = text.trim();
                        let query = &mut self.review.branch_query;
                        if !text.is_empty() && text.len() <= 64 - query.len() && text.bytes().all(|b| b.is_ascii_hexdigit()) {
                            query.push_str(&text.to_ascii_lowercase());
                            self.sync_branch_search();
                        }
                    }
                } else if self.tern_question_editing() {
                    self.paste_question(&k.text.unwrap_or_default());
                } else {
                    self.handle(Ev::Paste(k.text.unwrap_or_default()));
                }
            }
            Input::Key(k) => {
                if let Some(k) = key_event(&k) {
                    // Help uses the panel index for its section, not terminal scrolling.
                    if let Some((Panel::Keys, index)) = self.panel
                        && k.modifiers.is_empty()
                        && matches!(k.code, KeyCode::Up | KeyCode::Down | KeyCode::Esc)
                    {
                        let index = index.min(HELP_SECTIONS - 1);
                        effect = self.on_msg(match k.code {
                            KeyCode::Up => Msg::HelpSection(index.saturating_sub(1)),
                            KeyCode::Down => Msg::HelpSection(index + 1),
                            _ => Msg::ClosePanel,
                        });
                    } else if self.tern_question_editing() && self.question_edit_key(k) {
                        if !self.tern_question_editing() {
                            effect.caret = Some(self.editor_focus());
                        }
                    } else if !self.edit_queued(&k) && !self.recall(&k) {
                        effect = self.tern_key(k);
                    }
                }
            }
            // The SDK knows the latest field routes even before Tern
            // acks them. A stale reply must never go to the group.
            Input::Msg(Msg::Edit(..), Event::Edit(edit)) if edit.id == REPLY && !self.reply_editor_open() => {}
            Input::Msg(Msg::Send(_), Event::Send(send)) if send.id == REPLY && !self.reply_editor_open() => {}
            // Keys typed before Tern moved the caret to the reply that
            // opened itself: in the reply, in order; Enter sends nothing.
            // Since the main editor's last empty redraw, its text is the
            // reply's end: a usual edit, moved there.
            Input::Msg(Msg::Edit(from, to, text, cursor, len), Event::Edit(edit)) if edit.id == EDITOR && self.surface.returned && self.reply_editor_open() => {
                let all = self.input.text().encode_utf16().count();
                if let Some(at) = all.checked_sub(len) {
                    effect = self.on_msg(Msg::Edit(from + at, to + at, text, cursor + at, all));
                }
                effect.caret = Some(REPLY);
            }
            Input::Msg(Msg::ComposerSend(..), Event::Send(send)) if send.id == EDITOR && self.surface.returned && self.reply_editor_open() => {
                effect.caret = Some(REPLY);
            }
            Input::Msg(m, event) => {
                if matches!(&event, Event::Edit(e) if e.id == REPLY) || matches!(&event, Event::Send(s) if s.id == REPLY) {
                    self.surface.returned = false;
                }
                let sent = matches!(m, Msg::ComposerSend(..));
                effect = self.on_msg(m);
                if sent && self.surface.browser {
                    self.note_kept_draft();
                }
            }
            Input::Clipboard(_) => {}
        }
        self.cancel_closed_task_search();
        effect
    }

    pub(super) fn terminal_event(&mut self, event: Event, surface: &str, visible: &mut bool) {
        let was = *visible;
        match event {
            Event::Visible(v) if v.sf.as_deref().is_none_or(|sf| sf == surface) => super::frames::show(visible, v.visible, "visible"),
            Event::Resize(r) if r.sf.as_deref().is_none_or(|sf| sf == surface) => {
                if let Some(shown) = r.visible {
                    super::frames::show(visible, shown, "resize");
                }
            }
            Event::Unknown(raw) if raw.get("ev").and_then(serde_json::Value::as_str) == Some("features") => {
                if let Some(features) = raw.get("features").and_then(serde_json::Value::as_array)
                    && features.iter().all(serde_json::Value::is_string)
                {
                    self.surface.no_tray = !features.iter().any(|value| value.as_str() == Some("tray"));
                    self.surface.pace = features.iter().any(|value| value.as_str() == Some("pace"));
                    if self.surface.no_tray {
                        self.peek = None;
                        self.tape = false;
                    }
                }
            }
            Event::Error(error) => log_terminal_error(&error),
            event @ (Event::Select(_) | Event::Action(_) | Event::Toggle(_)) if event.sf().is_none_or(|sf| sf == surface) => {
                self.discarded_entry_event(&event);
            }
            _ => {}
        }
        self.surface.hidden = !*visible;
        // hidden by Tern: what comes from now on opens when it shows the
        // pane again; a hide that ends before a frame keeps the first mark
        if was && !*visible {
            self.surface.hidden_from.get_or_insert(self.next_entry_serial);
            self.surface.replies.clear();
            // left: the conversation no longer holds Tern's middle window
            self.surface.held = None;
        }
        if !*visible {
            self.show_decisions([None; 3], Instant::now());
        }
    }

    /// Alt+↑ in an empty composer: the newest of the person's posts no
    /// member has yet back in it, to mend and send again.
    pub(in crate::app) fn edit_queued(&mut self, k: &KeyEvent) -> bool {
        if (k.code, k.modifiers) != (KeyCode::Up, KeyModifiers::ALT) || !self.input.is_empty() || self.panel.is_some() {
            return false;
        }
        let Some(id) = self.queued().into_iter().rev().map(|q| q.0).find(|&id| self.cancellable(id)) else { return false };
        self.unsend(id);
        true
    }

    /// ↑ and ↓ in the composer: what the person sent before, newest
    /// first; ↓ past the newest brings the draft back. Not while a list or
    /// panel takes them, nor inside a draft of several lines, nor while an
    /// ask's or a poll's card stands in the composer's place: its ❯ takes them.
    pub(in crate::app) fn recall(&mut self, k: &KeyEvent) -> bool {
        let up = match (k.code, k.modifiers) {
            (KeyCode::Up, KeyModifiers::NONE) => true,
            (KeyCode::Down, KeyModifiers::NONE) => false,
            _ => return false,
        };
        // a recalled "/restart" opens the / list: the walk goes on past it,
        // not into the list
        let walking = self.surface.recall.as_ref().is_some_and(|(at, _)| self.sent.get(*at).is_some_and(|s| s == self.input.text()));
        // an entry's open box takes the arrows to scroll
        if self.sent.is_empty()
            || self.panel.is_some()
            || self.detail.is_some()
            || self.searching.is_some()
            || (!walking && !self.list().is_empty())
            || (!self.tern && self.card())
        {
            return false;
        }
        // a recalled message edited is the new draft: the walk starts again from it
        if self.surface.recall.as_ref().is_some_and(|(at, _)| self.sent[*at] != self.input.text()) {
            self.surface.reset_recall();
        }
        let text = match self.surface.recall.take() {
            None if !up || self.input.text().contains('\n') => return false,
            None => {
                let at = self.sent.len() - 1;
                self.surface.recall = Some((at, self.input.text().to_owned()));
                self.sent[at].clone()
            }
            Some((at, draft)) if up => {
                let at = at.saturating_sub(1);
                let text = self.sent[at].clone();
                self.surface.recall = Some((at, draft));
                text
            }
            Some((at, draft)) if at + 1 == self.sent.len() => draft,
            Some((at, draft)) => {
                self.surface.recall = Some((at + 1, draft));
                self.sent[at + 1].clone()
            }
        };
        self.input.set(text);
        true
    }

    /// A key tern sent, past the history's ↑↓.
    pub(super) fn tern_key(&mut self, k: KeyEvent) -> Effect {
        self.tern_key_at(k, Instant::now())
    }

    pub(super) fn tern_key_at(&mut self, k: KeyEvent, now: Instant) -> Effect {
        use tern_sdk::wire::ScrollBy;
        if let Some(effect) = self.inbox_search_key(k).or_else(|| self.task_search_key(k)) {
            return effect;
        }
        if matches!(self.panel, Some((Panel::Branch, _)))
            && k.modifiers.is_empty()
            && let Some(by) = match k.code {
                KeyCode::PageUp => Some(ScrollBy::PageUp),
                KeyCode::PageDown => Some(ScrollBy::PageDown),
                _ => None,
            }
        {
            let target = format!("layer.branch-screen.branch-split.{}.content", self.branch_scroll_key());
            return Effect { scroll: Some((target, by)), ..Effect::default() };
        }
        let had_reply = self.reply_index().is_some();
        if !self.input.consume_key_selection(k) {
            self.key_at(k, now);
        }
        let reveal = if k.code == KeyCode::Char('g') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.sel.and_then(|i| self.entries.get(i)).map(|e| e.serial)
        } else {
            None
        };
        // tern draws no picked entry nor its detail, so none is kept: an
        // empty Enter would open one unseen, and the next Send only close
        // it, unsent
        self.sel = None;
        self.detail = None;
        let caret = (had_reply != self.reply_index().is_some()).then(|| self.editor_focus());
        Effect { reveal, caret, ..Effect::default() }
    }

    fn inbox_search_key(&mut self, key: KeyEvent) -> Option<Effect> {
        if !self.inbox_search_list() {
            return (self.reply_index().is_some() && !self.surface.inbox_search.edit.is_empty() && key.code == KeyCode::Esc)
                .then(|| self.on_msg(Msg::Read(None)));
        }
        let keys = self.surface.inbox_search_keys;
        let state = &mut self.surface.inbox_search;
        if key.code == KeyCode::Esc && !state.edit.is_empty() {
            return Some(self.on_msg(Msg::InboxSearchClear));
        }
        if key.code == KeyCode::Esc && keys {
            self.surface.inbox_search_keys = false;
            return Some(self.on_msg(Msg::ClosePanel));
        }
        if !state.edit.text().trim().is_empty() && (keys || state.selected.is_some()) && key.modifiers.is_empty() {
            match key.code {
                KeyCode::Enter => {
                    let i = if keys { 0 } else { state.selected.unwrap_or(0) };
                    let msg = state.hits.get(i).map(|hit| Msg::InboxSearchOpen(state.list_revision, hit.root));
                    return Some(msg.map_or_else(Effect::default, |msg| self.on_msg(msg)));
                }
                KeyCode::Down | KeyCode::Up if !state.hits.is_empty() => {
                    if key.code == KeyCode::Up && (keys || state.selected == Some(0)) {
                        return Some(self.on_msg(Msg::InboxSearchFocus));
                    }
                    let selected = if keys { None } else { state.selected };
                    state.selected = Some(match (selected, key.code) {
                        (None, _) => 0,
                        (Some(i), KeyCode::Up) => i.saturating_sub(1),
                        (Some(i), _) => (i + 1).min(state.hits.len() - 1),
                    });
                    self.surface.inbox_search_keys = false;
                    return Some(Effect { caret: Some(INBOX_RESULTS), ..Effect::default() });
                }
                KeyCode::Down | KeyCode::Up => return Some(Effect::default()),
                _ => {}
            }
        }
        if keys {
            let old = state.edit.text().to_owned();
            if state.edit.edit_key(key) {
                if let Some((cut, _)) = state.edit.text().char_indices().nth(256) {
                    state.edit.set(state.edit.text()[..cut].to_owned());
                }
                if old != state.edit.text() {
                    self.inbox_search_changed();
                }
                return Some(Effect::default());
            }
        }
        None
    }
}
