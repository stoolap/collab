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

//! Undo and redo in the composer. Many places change the draft, so none of
//! them records its change: each input compares the draft with the copy
//! kept here, before and after. The history is in memory only, and only of
//! `App::input`: a secret's field has its own text and no history.

use std::collections::VecDeque;

use unicode_segmentation::UnicodeSegmentation;

use super::App;
use super::prompt::Prompt;

const MAX_STEPS: usize = 100;
/// Of all steps: their text and the pastes they hold.
const MAX_BYTES: usize = 1 << 20;

/// As in `App::pasted`: marks and what they stand for.
type Pastes = Vec<(String, String)>;

/// What `App::input` is the text of. Another field starts another history.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Field {
    editor: &'static str,
    /// The entry a reply answers.
    reply: Option<u64>,
    /// The row a review's note is on.
    note: Option<usize>,
    /// A review opened from My messages has put its draft aside.
    aside: bool,
}

/// One change: `removed` at `at` became `added`. Offsets are in bytes.
struct Step {
    at: usize,
    removed: String,
    added: String,
    /// The caret before and after it.
    carets: (usize, usize),
    /// The pastes whose marks the draft has only on the other side of this
    /// step. Until it is taken, the same mark typed by hand is plain text.
    held: Pastes,
}

fn size(pastes: &Pastes) -> usize {
    pastes.iter().map(|(mark, body)| mark.len() + body.len()).sum()
}

impl Step {
    fn bytes(&self) -> usize {
        self.removed.len() + self.added.len() + size(&self.held)
    }
}

/// What the next change may join.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Run {
    Typed,
    Deleted,
}

#[derive(Default)]
pub(super) struct Drafts {
    field: Option<Field>,
    /// The draft and its caret at the last comparison.
    text: String,
    cursor: usize,
    undo: VecDeque<Step>,
    redo: VecDeque<Step>,
    run: Option<Run>,
    /// The size of all steps.
    bytes: usize,
}

fn one_grapheme(s: &str) -> bool {
    s.graphemes(true).nth(1).is_none()
}

/// How many bytes `a` and `b` share at their start (at most `most`) and then
/// at their end, on character boundaries.
fn shared(a: &str, b: &str, most: usize) -> (usize, usize) {
    // typing and deleting change only what is between the carets
    let mut start = most;
    if a.as_bytes()[..start] != b.as_bytes()[..start] {
        start = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
        while !a.is_char_boundary(start) || !b.is_char_boundary(start) {
            start -= 1;
        }
    }
    let (a, b) = (&a[start..], &b[start..]);
    let short = a.len().min(b.len());
    if a.as_bytes()[a.len() - short..] == b.as_bytes()[b.len() - short..] {
        return (start, short);
    }
    let mut end = a.bytes().rev().zip(b.bytes().rev()).take_while(|(a, b)| a == b).count();
    while !a.is_char_boundary(a.len() - end) || !b.is_char_boundary(b.len() - end) {
        end -= 1;
    }
    (start, end)
}

impl Drafts {
    /// Records what changed since the last comparison: false if the text is
    /// the same. With `apart`, the change is a step of its own.
    fn compare(&mut self, field: Field, draft: &Prompt, apart: bool) -> bool {
        let (text, cursor) = (draft.text(), draft.cursor());
        if self.field != Some(field) {
            *self = Self { field: Some(field), text: text.to_owned(), cursor, ..Self::default() };
            return true;
        }
        if text == self.text {
            if cursor != self.cursor {
                self.cursor = cursor;
                self.run = None;
            }
            return false;
        }
        let (start, end) = shared(&self.text, text, self.cursor.min(cursor));
        let (was, now) = (start..self.text.len() - end, start..text.len() - end);
        let (removed, added) = (&self.text[was.clone()], &text[now]);
        self.bytes -= self.redo.drain(..).map(|step| step.bytes()).sum::<usize>();
        let run = match (removed.is_empty(), added.is_empty()) {
            _ if apart => None,
            (_, false) if one_grapheme(added) => Some(Run::Typed),
            (false, true) if one_grapheme(removed) => Some(Run::Deleted),
            _ => None,
        };
        let last = self.undo.back_mut().filter(|_| run.is_some() && run == self.run);
        self.bytes += removed.len() + added.len();
        match (run, last) {
            // a word and the space after it are one step
            (Some(Run::Typed), Some(last))
                if removed.is_empty()
                    && start == last.at + last.added.len()
                    && !(last.added.ends_with(char::is_whitespace) && !added.starts_with(char::is_whitespace)) =>
            {
                last.added.push_str(added);
                last.carets.1 = cursor;
            }
            (Some(Run::Deleted), Some(last)) if was.end == last.at || start == last.at => {
                let at = if start == last.at { last.removed.len() } else { 0 };
                last.removed.insert_str(at, removed);
                last.at = start;
                last.carets.1 = cursor;
            }
            _ => self.undo.push_back(Step { at: start, removed: removed.to_owned(), added: added.to_owned(), carets: (self.cursor, cursor), held: Vec::new() }),
        }
        self.run = run;
        self.text.replace_range(was, &text[start..text.len() - end]);
        self.cursor = cursor;
        self.trim(true);
        true
    }

    /// Drops the steps past the limits, the furthest from the draft first.
    fn trim(&mut self, undo: bool) {
        let steps = if undo { &mut self.undo } else { &mut self.redo };
        while steps.len() > MAX_STEPS || self.bytes > MAX_BYTES {
            let Some(step) = steps.pop_front() else { break };
            self.bytes -= step.bytes();
        }
    }

    /// Gives the pastes the draft has just lost to the step that did it: the
    /// next to undo, or the next to redo. A step already dropped takes none.
    fn hold(&mut self, lost: Pastes, undo: bool) {
        let steps = if undo { &mut self.undo } else { &mut self.redo };
        if let Some(step) = steps.back_mut() {
            self.bytes += size(&lost);
            step.held.extend(lost);
            self.trim(undo);
        }
    }

    /// Takes back the last step, or brings back the last one taken back, and
    /// returns the pastes it held. `draft` is the text of the last comparison.
    fn step(&mut self, draft: &mut Prompt, redo: bool) -> Pastes {
        let Some(mut step) = (if redo { self.redo.pop_back() } else { self.undo.pop_back() }) else { return Vec::new() };
        let held = std::mem::take(&mut step.held);
        self.bytes -= size(&held);
        let (from, to, cursor) = if redo { (&step.removed, &step.added, step.carets.1) } else { (&step.added, &step.removed, step.carets.0) };
        let range = step.at..step.at + from.len();
        self.text.replace_range(range.clone(), to);
        self.cursor = cursor;
        self.run = None;
        draft.put_back(range, to, cursor);
        if redo {
            self.undo.push_back(step);
        } else {
            self.redo.push_back(step);
        }
        held
    }
}

impl App {
    /// The field whose text `input` is now.
    pub(crate) fn draft_field(&self) -> Field {
        Field {
            editor: self.editor_focus(),
            reply: self.reply_index().map(|i| self.entries[i].serial),
            note: self.noting.as_ref().map(|(row, _)| *row),
            aside: self.review_draft_aside().is_some(),
        }
    }

    /// Runs `f`, which handles an input of the person's, and records what it
    /// did to the draft. What the program did to it since the last input is
    /// a step of its own.
    pub(super) fn recording<R>(&mut self, apart: bool, f: impl FnOnce(&mut Self) -> R) -> R {
        self.compare_draft(true);
        let r = f(self);
        self.compare_draft(apart);
        r
    }

    fn compare_draft(&mut self, apart: bool) {
        // the message line is Ctrl+R's query then, not the draft
        if self.searching.is_none() && self.drafts.compare(self.draft_field(), &self.input, apart) {
            let lost = self.lost_pastes();
            self.drafts.hold(lost, true);
        }
    }

    /// Takes the pastes no draft has a mark of out of `pasted`: neither the
    /// one in `input` nor one put aside.
    fn lost_pastes(&mut self) -> Pastes {
        if self.pasted.is_empty() {
            return Vec::new();
        }
        let mut pasted = std::mem::take(&mut self.pasted);
        let shown = [Some(self.input.text()), self.surface.draft.as_deref(), self.noting.as_ref().map(|(_, draft)| draft.as_str()), self.review_draft_aside()];
        // ↓ brings back the draft ↑ put aside only from the sent message it shows
        let recalled = self.surface.recall.as_ref().filter(|(at, _)| self.sent.get(*at).is_some_and(|sent| shown.contains(&Some(sent.as_str()))));
        let recalled = recalled.map(|(_, draft)| draft.as_str());
        let lost = pasted.extract_if(.., |(mark, _)| !shown.iter().chain([&recalled]).flatten().any(|draft| draft.contains(mark.as_str()))).collect();
        self.pasted = pasted;
        lost
    }

    pub(super) fn undo_draft(&mut self, redo: bool) {
        if self.searching.is_none() {
            self.compare_draft(true);
            let held = self.drafts.step(&mut self.input, redo);
            let lost = self.lost_pastes();
            self.drafts.hold(lost, redo);
            self.pasted.extend(held);
            self.pick = 0;
        }
    }

    /// The draft is gone for good: so are its history and its pastes. A
    /// draft put aside keeps those it has marks of.
    pub(super) fn draft_sent(&mut self) {
        self.drafts = Drafts::default();
        drop(self.lost_pastes());
    }
}

#[cfg(test)]
mod tests;
