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

//! What each button and field message does: one dispatch for the clicks of
//! tern, the web page and the terminal.

use super::composer::utf16;
use super::*;
use crate::app::VISIBLE_SUGGESTIONS;
use crate::app::decision::Decision;

impl App {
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
}
