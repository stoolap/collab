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

//! The text of a message: whom its `@name`s address outside quotes and
//! code, and how a reply names and quotes what it answers.

use super::*;

/// Calls `f` with each `@name` in `body`: letters, digits, `_` and `-`.
pub fn for_each_mention(body: &str, mut f: impl FnMut(&str)) {
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'@' && (i == 0 || !is_name_byte(b[i - 1])) {
            let start = i + 1;
            let mut end = start;
            while end < b.len() && is_name_byte(b[end]) {
                end += 1;
            }
            if end > start {
                f(&body[start..end]);
            }
            i = end;
        } else {
            i += 1;
        }
    }
}

/// Whether `@n` addresses someone: @all, or a member of the roster when
/// collab runs the members (a /killed one's slot stays), else an agent.
pub(super) fn addressed(st: &State, n: &str) -> bool {
    n == "all" || st.roster.as_ref().map_or_else(|| st.agents.iter().any(|s| s.name == n), |r| r.iter().any(|m| m == n))
}

/// `body` with what it quotes blanked: each `…`, "…" and “…” that closes, so
/// an @name there (an example, a reply's quote, code) addresses no one. A
/// quote that never closes hides nothing.
pub(super) fn unquoted(body: &str) -> String {
    // a space for each quote that closes: between two parts
    let mut out = String::with_capacity(body.len());
    let mut first = true;
    for_each_unquoted(body, |part| {
        if !std::mem::take(&mut first) {
            out.push(' ');
        }
        out.push_str(part);
    });
    out
}

/// Each part of `body` that `unquoted` keeps, as a slice of it: the text
/// between the quotes that close, with no copy.
fn for_each_unquoted(body: &str, mut f: impl FnMut(&str)) {
    let (mut start, mut at) = (0, 0);
    while let Some(off) = body[at..].find(['`', '"', '“']) {
        let open = at + off;
        let q = body[open..].chars().next().unwrap_or('"');
        let close = if q == '“' { '”' } else { q };
        let after = open + q.len_utf8();
        match body[after..].find(close) {
            Some(end) => {
                f(&body[start..open]);
                start = after + end + close.len_utf8();
                at = start;
            }
            None => at = after,
        }
    }
    f(&body[start..]);
}

/// Calls `f` with each `@name` in `body` that addresses: none in a quote
/// or code, as the hub reads a post's mentions. It copies nothing, for
/// what runs each frame.
pub(crate) fn for_each_addressed(body: &str, mut f: impl FnMut(&str)) {
    for_each_unquoted(body, |part| for_each_mention(part, &mut f));
}

/// `text` from `me` as a reply to post `id` by `to`, which it names and
/// quotes so its author knows what it answers: `@bob re #12 ("the first
/// words…"): text`. The quote wakes no one: `me`'s name leading it goes,
/// an @ in it too. A member of another project does not get it, so it is not
/// named: `@kite (…)` would wake this group's kite.
pub fn reply(to: &str, id: i64, quoted: &str, me: &str, text: &str) -> String {
    let first = quoted.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
    let first = first.trim().strip_prefix(&format!("@{me}")).map_or(first, |r| r.trim_start_matches([' ', ',', ':']));
    let quote = cut(own_words(first.trim()), 60).replace('@', "");
    if crate::names::is_foreign(to) { format!("re #{id} (\"{quote}\"): {text}") } else { format!("@{to} re #{id} (\"{quote}\"): {text}") }
}

/// A post's line without the head an answer starts with, `@x re #N ("the
/// quote"): ` or `re://N @x `: a reply to a reply quotes what it said, not
/// the quote before it, so a thread's quotes don't nest.
pub(crate) fn own_words(line: &str) -> &str {
    // the "@x " before a head goes with it
    fn unnamed(s: &str) -> &str {
        s.strip_prefix('@').and_then(|r| r.split_once(' ')).map_or(s, |(_, r)| r.trim_start())
    }
    fn undigit(s: &str) -> &str {
        s.trim_start_matches(|c: char| c.is_ascii_digit())
    }
    let mut s = line;
    if let Some(r) = s.strip_prefix("re://") {
        s = unnamed(undigit(r).trim_start());
    } else if let Some(r) = unnamed(s).strip_prefix("re #")
        && let Some(q) = undigit(r).strip_prefix(" (\"")
    {
        // the quote is cut to 60 cells: its end is the last "): " in reach
        let reach = q.char_indices().nth(66).map_or(q.len(), |(i, _)| i);
        if let Some(i) = q[..reach].rfind("\"): ") {
            s = &q[i + 4..];
        }
    }
    if s.trim().is_empty() { line } else { s.trim() }
}

/// `s` cut to `n` cells, with "…" when cut: a wide character counts its
/// two.
pub fn cut(s: &str, n: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let mut w = 0;
    match s.char_indices().find(|&(_, c)| {
        w += c.width().unwrap_or(0);
        w > n
    }) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}
