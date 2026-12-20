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

use std::borrow::Cow;

const START: char = '\u{e200}';
const END: char = '\u{e201}';
const SEP: char = '\u{e202}';
const PREFIX: &str = "cite\u{e202}";

fn reference(s: &str) -> bool {
    let Some(s) = s.strip_prefix("turn") else { return false };
    let tail = s.trim_start_matches(|c: char| c.is_ascii_digit());
    tail.len() < s.len()
        && tail.strip_prefix("search").or_else(|| tail.strip_prefix("view")).is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

/// Strip unresolved source markers without changing unrelated private-use text.
pub(crate) fn strip(s: &str) -> Cow<'_, str> {
    let mut out = None;
    let mut kept = 0;
    for (at, _) in s.match_indices(START) {
        let Some(body) = s[at + START.len_utf8()..].strip_prefix(PREFIX) else { continue };
        let Some(end) = body.find([START, END]) else { continue };
        if !body[end..].starts_with(END) || !body[..end].split(SEP).all(reference) {
            continue;
        }
        let after = &body[end + END.len_utf8()..];
        let text = out.get_or_insert_with(|| String::with_capacity(s.len() - (s[at..].len() - after.len())));
        text.push_str(&s[kept..at]);
        let mut after = after;
        if text.is_empty() || text.ends_with([' ', '\n']) {
            after = after.trim_start_matches(' ');
        }
        if after.is_empty() || after.starts_with(['\n', '\r', '.', ',', ';', ':', '!', '?', ')', ']']) {
            text.truncate(text.trim_end_matches(' ').len());
        }
        kept = s.len() - after.len();
    }
    if let Some(mut out) = out {
        out.push_str(&s[kept..]);
        Cow::Owned(out)
    } else {
        Cow::Borrowed(s)
    }
}

pub(crate) fn strip_owned(s: String) -> String {
    match strip(&s) {
        Cow::Owned(clean) => clean,
        Cow::Borrowed(_) => s,
    }
}

/// A delta can end inside a marker. Hold just that suffix until it is whole.
pub(crate) fn visible_prefix(s: &str) -> usize {
    s.rfind(START)
        .filter(|&at| {
            let rest = &s[at + START.len_utf8()..];
            PREFIX.starts_with(rest) || rest.strip_prefix(PREFIX).is_some_and(|refs| !refs.contains([END, '\r', '\n']))
        })
        .unwrap_or(s.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "\u{e200}cite\u{e202}turn250998search3\u{e201}";
    const MANY: &str = "\u{e200}cite\u{e202}turn250998search0\u{e202}turn250998view7\u{e201}";

    #[test]
    fn citation_cleanup_preserves_prose_and_does_not_allocate_without_a_marker() {
        for text in ["Ordinary text", "Other \u{e200}anchor\u{e201}", "Not a marker: \u{e200}cite\u{e202}turn1bad2\u{e201}"] {
            assert!(matches!(strip(text), Cow::Borrowed(s) if s.as_ptr() == text.as_ptr()));
        }
        assert_eq!(strip(&format!("Tool Search. {ONE} Next sentence. {MANY}")), "Tool Search. Next sentence.");
        assert_eq!(strip(&format!("{ONE} Answer {MANY}, then more.")), "Answer, then more.");
        assert_eq!(strip(&format!("Title {ONE}\n\n    code")), "Title\n\n    code");
    }

    #[test]
    fn a_partial_citation_is_held_only_until_it_is_complete() {
        let text = format!("Answer. {MANY} More.");
        for (at, _) in text.char_indices().filter(|&(at, _)| at > 8 && at < 8 + MANY.len()) {
            assert_eq!(visible_prefix(&text[..at]), 8);
        }
        assert_eq!(visible_prefix(&text), text.len());
        assert_eq!(visible_prefix("Example \u{e200}xyz"), "Example \u{e200}xyz".len());
    }
}
