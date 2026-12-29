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

//! The next-message suggestions the empty composer offers: how long each
//! one stays and how it is shown.

use super::*;

pub(crate) const VISIBLE_SUGGESTIONS: usize = 3;
pub(super) const SUGGESTION_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Suggestion {
    pub(crate) text: String,
    pub(super) expires: Instant,
}

impl Suggestion {
    pub(crate) fn for_member(&self, name: &str) -> Option<&str> {
        self.text.strip_prefix('@')?.strip_prefix(name)?.strip_prefix(' ')
    }
}

pub(super) fn forget_suggestion(suggestions: &mut Vec<Suggestion>, name: &str) {
    suggestions.retain(|s| s.for_member(name).is_none());
}

impl App {
    pub(super) fn remember_suggestion(&mut self, name: &str, body: &str, now: Instant) {
        forget_suggestion(&mut self.ghosts, name);
        self.ghosts.push(Suggestion { text: format!("@{name} {body}"), expires: now + SUGGESTION_TTL });
    }

    /// Receipt order is also deadline order. When nothing is due, read
    /// only the first deadline; otherwise remove the expired prefix.
    pub(crate) fn suggestion_tick(&mut self, now: Instant) -> (bool, Option<Instant>) {
        let expired = self.ghosts.iter().take_while(|s| s.expires <= now).count();
        if expired > 0 {
            self.ghosts.drain(..expired);
        }
        (expired > 0, self.ghosts.first().map(|s| s.expires))
    }
}

pub(crate) fn suggestion_placeholder(text: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    const HINT: &str = "⇥ Tab  ";
    if width <= HINT.width() {
        return suggestion_label(HINT, width);
    }
    format!("{HINT}{}", suggestion_label(text, width - HINT.width()))
}

pub(crate) fn suggestion_label(text: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    if text.width() <= width {
        text.to_owned()
    } else if width == 0 {
        String::new()
    } else {
        cut(text, width - 1)
    }
}
