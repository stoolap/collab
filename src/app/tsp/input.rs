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

//! What tern sends: its events and keys, the field that has the keys and
//! the entry an action is for.

use super::*;

impl App {
    pub(in crate::app) fn reply_index(&self) -> Option<usize> {
        self.reading.filter(|&i| matches!(self.panel, Some((Panel::Inbox, _))) && i < self.entries.len())
    }

    pub(super) fn inbox_failure(&self, i: usize) -> bool {
        self.entries.get(i).is_some_and(|e| matches!(e.kind, Kind::Error | Kind::Info) && e.agent.is_some())
    }

    pub(super) fn reply_editor_open(&self) -> bool {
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

    pub(super) fn entry_action_index(&mut self, serial: u64, action: EntryAction) -> Option<usize> {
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
