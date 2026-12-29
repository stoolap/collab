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

//! The composer's draft: its send, the edits a page measured on it, its
//! leading address and its history.

use super::*;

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
    pub(super) fn follow(self, text: &str) -> Option<Self> {
        let typed = (self.typed + utf16(text)).checked_sub(utf16(&self.text))?;
        Some(Self { typed, text: text.to_owned(), ..self })
    }

    /// Whether a send has only what the page typed since.
    fn typed_is(&self, sent: &str) -> bool {
        self.typed == utf16(sent) && self.text.encode_utf16().skip(self.at).take(self.typed).eq(sent.encode_utf16())
    }
}

pub(super) fn utf16(text: &str) -> usize {
    text.encode_utf16().count()
}

impl App {
    /// Send from Tern's main editor, without giving Enter to the active panel.
    /// `watched` is the member watched in the frame it was sent from: a
    /// draft that names no one goes to that member, wherever the view has
    /// moved since.
    pub(super) fn send_composer(&mut self, text: Option<String>, watched: Option<String>) {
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
    pub(super) fn note_kept_draft(&mut self) {
        let kept = !self.input.is_empty() && self.noting.is_none() && self.editor_focus() == EDITOR;
        self.surface.kept_draft =
            kept.then(|| KeptDraft { at: utf16(&self.input.text()[..self.input.cursor()]), typed: 0, text: self.input.text().to_owned() });
        self.surface.kept_sends += u32::from(kept);
    }

    /// Where in the draft an edit goes that the page measured on `len` units
    /// of text: at its own offsets, or in what was typed on a kept draft.
    /// None if the text has changed since.
    pub(super) fn edit_offset(&mut self, len: usize) -> Option<usize> {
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
}
