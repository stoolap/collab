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

//! What `#` in the message line offers: the board's tasks, the
//! repository's pull requests and issues on GitHub, and the group's recent
//! messages. Each is written as the members read it: "task 12", "PR #4",
//! "issue #7", "#2841" (a message: `#N` alone is one in the group).

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// A pull request or an issue, as gh lists it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GhRef {
    /// "PR" or "issue".
    pub(super) kind: &'static str,
    pub(super) number: u64,
    /// As people read it: "open", "merged", "closed".
    pub(super) state: String,
    pub(super) title: String,
    pub(super) author: String,
    /// When it last changed, in unix seconds.
    pub(super) updated: i64,
}

/// How many of each gh lists.
const LISTED: &str = "50";

/// How long a read list serves before `#` reads it again.
pub(super) const FRESH: Duration = Duration::from_secs(60);
pub(super) const READ_LIMIT: Duration = Duration::from_secs(30);

/// The list as read, and whether a read is under way.
#[derive(Default)]
pub(crate) struct Cache {
    pub(crate) refs: Vec<GhRef>,
    pub(super) read_at: Option<Instant>,
    pub(super) reading: bool,
}

impl Cache {
    /// Whether `#` should read the list again: never read or stale, and no
    /// read under way.
    pub(super) fn wants_read(&self) -> bool {
        !self.reading && self.read_at.is_none_or(|t| t.elapsed() > FRESH)
    }
}

/// The repository's pull requests and issues, newest change first; none
/// without gh, or off GitHub.
pub(super) fn read(root: &Path, stop: &AtomicBool) -> Vec<GhRef> {
    let mut out = Vec::new();
    for (kind, what) in [("PR", "pr"), ("issue", "issue")] {
        let listed = crate::harness::provider::external_output(
            std::process::Command::new("gh")
                .args([what, "list", "--state", "all", "--limit", LISTED, "--json", "number,title,state,author,updatedAt"])
                .current_dir(root),
            stop,
            READ_LIMIT,
        );
        if let Ok(bytes) = listed {
            out.extend(parse(kind, &bytes));
        }
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.updated));
    out
}

/// gh's JSON list of one kind.
fn parse(kind: &'static str, json: &[u8]) -> Vec<GhRef> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_slice(json) else { return Vec::new() };
    items
        .iter()
        .filter_map(|i| {
            Some(GhRef {
                kind,
                number: i["number"].as_u64()?,
                state: i["state"].as_str()?.to_lowercase(),
                title: i["title"].as_str()?.to_owned(),
                author: i["author"]["login"].as_str().unwrap_or_default().to_owned(),
                updated: i["updatedAt"].as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map_or(0, |t| t.timestamp()),
            })
        })
        .collect()
}

/// How long ago `then` was, short: "5m", "3h", "2d".
pub(crate) fn ago(then: i64, now: i64) -> String {
    match (now - then).max(0) {
        s if s < 60 => "now".into(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

/// How many of each group the list shows.
const SHOWN: usize = 8;

/// Whether list item `item` ("task://12", "pr://12", "re://12") is number `n`.
pub(super) fn names(item: &str, n: &str) -> bool {
    item.rsplit('/').next() == Some(n)
}

/// The kinds a pick is written as, a scheme each, which members' brief
/// explains: a board task, a pull request, an issue, a group message.
const SCHEMES: [&str; 4] = ["task", "pr", "issue", "re"];

/// How a pick shows in the message line: a glyph for each scheme, a
/// no-break space (one word to the line) and the number: "⇄ 1364". It is
/// sent written out, as `written` makes it.
const GLYPHS: [(&str, char); 4] = [("task", '☑'), ("pr", '⇄'), ("issue", '◉'), ("re", '↩')];

/// List item `item` ("pr://1364") as the message line shows it picked;
/// anything else as it is.
pub(super) fn shown(item: &str) -> String {
    match tokens(item).first() {
        Some(&(0, e, scheme, n)) if e == item.len() => {
            let glyph = GLYPHS.iter().find(|g| g.0 == scheme).map_or(' ', |g| g.1);
            format!("{glyph}\u{a0}{n}")
        }
        _ => item.to_owned(),
    }
}

/// `text` with each reference shown with its glyph written out as its
/// scheme, as members read it: "⇄ 1364" is "pr://1364".
pub(super) fn written(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (s, e, scheme, n) in tokens(text) {
        out.push_str(&text[at..s]);
        out.push_str(&format!("{scheme}://{n}"));
        at = e;
    }
    out.push_str(&text[at..]);
    out
}

/// Whether `text` names a pull request or issue: gh's read gives its colour.
pub(super) fn on_github(text: &str) -> bool {
    tokens(text).iter().any(|t| matches!(t.2, "pr" | "issue"))
}

/// The references in `text`, written ("task://312", "pr://1364") or shown
/// ("⇄ 1364"): each one's byte range, scheme and number. One starts the
/// text or follows a space or an opening mark.
pub(crate) fn tokens(text: &str) -> Vec<(usize, usize, &str, u64)> {
    let mut out = Vec::new();
    for (start, c) in text.char_indices() {
        let Some(&(scheme, _)) = GLYPHS.iter().find(|g| g.1 == c) else { continue };
        let at = start + c.len_utf8();
        if !text[at..].starts_with('\u{a0}') || text[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let from = at + '\u{a0}'.len_utf8();
        let end = from + text[from..].bytes().take_while(u8::is_ascii_digit).count();
        if let Some(n) = text[from..end].parse().ok().filter(|_| !text[end..].starts_with(|c: char| c.is_alphanumeric())) {
            out.push((start, end, scheme, n));
        }
    }
    for (at, _) in text.match_indices("://") {
        let head = &text[..at];
        let Some(scheme) = SCHEMES.into_iter().find(|s| head.ends_with(s)) else { continue };
        let start = at - scheme.len();
        if text[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let digits = text[at + 3..].bytes().take_while(u8::is_ascii_digit).count();
        let end = at + 3 + digits;
        if let Some(n) = text[at + 3..end].parse().ok().filter(|_| !text[end..].starts_with(|c: char| c.is_alphanumeric())) {
            out.push((start, end, scheme, n));
        }
    }
    out.sort_by_key(|t| t.0);
    out
}

/// `text` with each reference as markdown code: "see `pr://1364`".
pub(super) fn marked(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut at = 0;
    for (s, e, ..) in tokens(text) {
        // one already in code stays as it is
        if text[..s].ends_with('`') {
            continue;
        }
        out.push_str(&text[at..s]);
        out.push('`');
        out.push_str(&text[s..e]);
        out.push('`');
        at = e;
    }
    out.push_str(&text[at..]);
    out
}

/// A reference's colour as tern's style tokens: a pull request or issue
/// by its state as gh last read it, a task and a message each its own.
pub(crate) fn style(scheme: &str, n: u64, gh: &[GhRef]) -> &'static str {
    let state = gh.iter().find(|r| r.number == n && r.kind.eq_ignore_ascii_case(scheme)).map(|r| r.state.as_str());
    match (scheme, state) {
        ("task", _) => "strong warning",
        ("re", _) => "strong info",
        (_, Some("open")) => "strong success",
        (_, Some("merged")) => "strong accent",
        (_, Some("closed")) => "strong error",
        _ => "strong link",
    }
}

/// The reference a Backspace at byte `at` of `text` falls in, which it
/// deletes whole: its byte range.
pub(super) fn token_at(text: &str, at: usize) -> Option<(usize, usize)> {
    tokens(text).into_iter().find(|&(s, e, ..)| s < at && at <= e).map(|(s, e, ..)| (s, e))
}

/// Where a one-character deletion `from..to` (UTF-16, in `text`), as tern
/// reports a Backspace, really goes: a reference it falls in whole.
pub(super) fn whole(text: &str, from: usize, to: usize) -> (usize, usize) {
    if to != from + 1 {
        return (from, to);
    }
    let mut u = 0;
    let at = text.char_indices().find_map(|(i, c)| {
        let hit = (u == to).then_some(i);
        u += c.len_utf16();
        hit
    });
    let at = at.or((u == to).then_some(text.len()));
    let u16_at = |b: usize| text[..b].encode_utf16().count();
    at.and_then(|b| token_at(text, b)).map_or((from, to), |(s, e)| (u16_at(s), u16_at(e)))
}

/// A reference's icon (tern's) and its name, as the composer's bar shows
/// that it was picked.
pub(crate) fn chip(scheme: &str, n: u64) -> (&'static str, String) {
    match scheme {
        "task" => ("list-checks", format!("task {n}")),
        "pr" => ("git-pull-request", format!("PR #{n}")),
        "issue" => ("circle-dot", format!("issue #{n}")),
        _ => ("undo", format!("re #{n}")),
    }
}

/// Display metadata for a completion's written reference, not its pick value.
pub(super) fn picker(item: &str, gh: &[GhRef]) -> Option<(&'static str, String, Option<&'static str>)> {
    let (scheme, digits) = item.split_once("://")?;
    if !SCHEMES.contains(&scheme) {
        return None;
    }
    let n = digits.parse().ok()?;
    let (icon, name) = chip(scheme, n);
    // `link` is a text style, not an item tone. Keep the default icon colour.
    let tone = style(scheme, n, gh).strip_prefix("strong ").filter(|&t| t != "link");
    Some((icon, name, tone))
}

/// What a reference's hover card says: its title, and one line of where it
/// stands. A task from the board (`tasks`, as `board_tasks` gives them,
/// whose state names its owner and reviewer), else from `task` (status,
/// owner, title: done or dropped ones); a pull request or issue as gh last
/// read it; a message from `message` (who, its first line). None when
/// nothing is known of it.
pub(super) fn card(
    scheme: &str,
    n: u64,
    tasks: &[(i64, String, String)],
    task: impl FnOnce() -> Option<(String, Option<String>, String)>,
    gh: &[GhRef],
    message: impl FnOnce() -> Option<(String, String)>,
    now: i64,
) -> Option<(String, String)> {
    match scheme {
        "task" => match tasks.iter().find(|t| t.0 as u64 == n) {
            // the board writes a claim as its owner alone: "@ann"
            Some((_, state, title)) if state.starts_with('@') && !state.contains(',') => Some((title.clone(), format!("claimed by {state}"))),
            Some((_, state, title)) => Some((title.clone(), state.clone())),
            None => task().map(|(status, owner, title)| (title, owner.map_or(status.clone(), |o| format!("{status} · @{o}")))),
        },
        "re" => message().map(|(who, line)| (line, format!("@{who} · #{n}"))),
        _ => gh.iter().find(|r| r.number == n && r.kind.eq_ignore_ascii_case(scheme)).map(|r| {
            let by = if r.author.is_empty() { String::new() } else { format!(" · @{}", r.author) };
            (r.title.clone(), format!("{}{by} · {}", r.state, ago(r.updated, now)))
        }),
    }
}

/// The list for `typed` (what follows `#`): a number matches by its start,
/// a word by the title, any case. Tasks are (id, state, title), messages
/// (id, who, first line). After "re " a message is nearly always meant:
/// `reply` puts the messages first.
pub(super) fn items(
    typed: &str,
    reply: bool,
    tasks: &[(i64, String, String)],
    gh: &[GhRef],
    messages: &[(i64, String, String)],
    now: i64,
) -> Vec<(String, String)> {
    let low = typed.to_lowercase();
    let hit = |n: String, title: &str| if typed.bytes().all(|b| b.is_ascii_digit()) { n.starts_with(typed) } else { title.to_lowercase().contains(&low) };
    let tasks =
        tasks.iter().filter(|t| hit(t.0.to_string(), &t.2)).take(SHOWN).map(|(id, state, title)| (format!("task://{id}"), format!("{state} · {title}")));
    let gh = gh.iter().filter(|r| hit(r.number.to_string(), &r.title)).take(SHOWN).map(|r| {
        let by = if r.author.is_empty() { String::new() } else { format!(" · @{}", r.author) };
        (format!("{}://{}", r.kind.to_lowercase(), r.number), format!("{} · {}{by} · {}", r.state, r.title, ago(r.updated, now)))
    });
    let messages: Vec<_> =
        messages.iter().filter(|m| hit(m.0.to_string(), &m.2)).take(SHOWN).map(|(id, who, line)| (format!("re://{id}"), format!("@{who} · {line}"))).collect();
    let rest = tasks.chain(gh);
    let mut all: Vec<_> = if reply { messages.into_iter().chain(rest).collect() } else { rest.chain(messages).collect() };
    // a number written whole first: "#13" is #13 before #1364
    all.sort_by_key(|i| !names(&i.0, typed));
    all
}

/// The board's tasks as (id, state, title), from its text: "task 12
/// (@ann, in review by @bob) [part of 3] Title".
pub(super) fn board_tasks(board: &str) -> Vec<(i64, String, String)> {
    board_task_rows(board).map(|(id, state, _, title)| (id, state.to_owned(), title.to_owned())).collect()
}

pub(super) fn board_task_rows(board: &str) -> impl Iterator<Item = (i64, &str, Option<&str>, &str)> {
    board.lines().filter_map(|l| {
        let (id, rest) = l.strip_prefix("task ")?.split_once(' ')?;
        let (state, rest) = rest.strip_prefix('(')?.split_once(") ")?;
        let (parent, title) = rest.strip_prefix("[part of ").and_then(|r| r.split_once("] ")).map_or((None, rest), |(p, t)| (Some(p), t));
        Some((id.parse().ok()?, state, parent, title))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gh_lists_and_the_board() {
        let json = br#"[{"author":{"login":"robinfinch"},"number":1364,"state":"MERGED","title":"Read a correlated block's key row","updatedAt":"2026-12-04T15:00:00Z"},{"number":"x"}]"#;
        let prs = parse("PR", json);
        assert_eq!(prs.len(), 1);
        assert_eq!((prs[0].number, prs[0].state.as_str(), prs[0].author.as_str()), (1364, "merged", "robinfinch"));
        assert!(parse("PR", b"not json").is_empty());
        let board = "task 279 (open) Publish\ntask 305 (@claude, in review by @alice) [part of 279] Release\npoll 4: which?\n";
        assert_eq!(
            board_tasks(board),
            [(279, "open".to_owned(), "Publish".to_owned()), (305, "@claude, in review by @alice".to_owned(), "Release".to_owned())]
        );
    }

    #[test]
    fn hash_lists_tasks_github_and_messages_and_filters_them() {
        let now = 1_000_000;
        let tasks = [(279, "open".to_owned(), "Publish collab".to_owned())];
        let gh = [
            GhRef { kind: "PR", number: 1364, state: "merged".into(), title: "Read a key row".into(), author: "ann".into(), updated: now - 7200 },
            GhRef { kind: "issue", number: 12, state: "open".into(), title: "Index crash".into(), author: String::new(), updated: now - 30 },
        ];
        let msgs = [(2841, "bob".to_owned(), "the index plan".to_owned())];
        // nothing typed: all, each as it is written
        let all = items("", false, &tasks, &gh, &msgs, now);
        let written: Vec<&str> = all.iter().map(|i| i.0.as_str()).collect();
        assert_eq!(written, ["task://279", "pr://1364", "issue://12", "re://2841"]);
        assert_eq!(all[1].1, "merged · Read a key row · @ann · 2h");
        assert_eq!(all[2].1, "open · Index crash · now");
        // after "re ", the messages first
        assert_eq!(items("", true, &tasks, &gh, &msgs, now)[0].0, "re://2841");
        // a number by its start, a word by the title in any case
        assert_eq!(items("12", false, &tasks, &gh, &msgs, now).iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["issue://12"]);
        assert_eq!(items("INDEX", false, &tasks, &gh, &msgs, now).iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["issue://12", "re://2841"]);
        assert!(items("zzz", false, &tasks, &gh, &msgs, now).is_empty());
        // a whole number first, whichever group it is in
        let gh13 = [GhRef { kind: "PR", number: 1364, ..gh[0].clone() }, GhRef { kind: "issue", number: 13, ..gh[1].clone() }];
        assert_eq!(items("13", false, &tasks, &gh13, &msgs, now).iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["issue://13", "pr://1364"]);
        assert!(names("pr://13", "13") && names("task://13", "13") && names("re://13", "13") && !names("re://1364", "13"));
    }

    #[test]
    fn references_are_found_coloured_and_deleted_whole() {
        let text = "ğ see pr://1364, task://312 and re://2841; xpr://1 pr://12a issue://";
        let found: Vec<_> = tokens(text).into_iter().map(|(s, e, k, n)| (&text[s..e], k, n)).collect();
        assert_eq!(found, [("pr://1364", "pr", 1364), ("task://312", "task", 312), ("re://2841", "re", 2841)]);
        let gh = [GhRef { kind: "PR", number: 1364, state: "merged".into(), title: String::new(), author: String::new(), updated: 0 }];
        assert_eq!((style("pr", 1364, &gh), style("pr", 9, &gh), style("task", 1, &gh)), ("strong accent", "strong link", "strong warning"));
        // one Backspace at a reference's end takes it whole (UTF-16: ğ is one)
        let t = "ğ pr://1364 x";
        assert_eq!(whole(t, 10, 11), (2, 11));
        // elsewhere, or a wider edit, as it was
        assert_eq!((whole(t, 12, 13), whole(t, 5, 7)), ((12, 13), (5, 7)));
        // in bytes: within or at its end, not at its start
        assert_eq!((token_at(t, 12), token_at(t, 5), token_at(t, 3)), (Some((3, 12)), Some((3, 12)), None));
        // in the stream, as code; one already in code as it was
        assert_eq!(marked("see pr://1364 and `re://2`"), "see `pr://1364` and `re://2`");
        // a pull request or issue, written or shown, wants gh's read; a task or reply none
        assert_eq!((on_github("see pr://1364"), on_github("◉\u{a0}12"), on_github("task://3 re://4")), (true, true, false));
    }

    #[test]
    fn a_pick_shows_with_its_glyph_and_is_sent_written() {
        assert_eq!([shown("pr://1364"), shown("task://3"), shown("issue://12"), shown("re://2841")], ["⇄\u{a0}1364", "☑\u{a0}3", "◉\u{a0}12", "↩\u{a0}2841"]);
        // a mention, or more than a reference, as it is
        assert_eq!((shown("@bob"), shown("pr://1 x")), ("@bob".to_owned(), "pr://1 x".to_owned()));
        // both forms are references, in order; a glyph with a plain space or
        // inside a word is not
        let text = "ğ ⇄\u{a0}1364 and task://3, (↩\u{a0}2841) a⇄\u{a0}1 ⇄ 2";
        let found: Vec<_> = tokens(text).into_iter().map(|(s, e, k, n)| (&text[s..e], k, n)).collect();
        assert_eq!(found, [("⇄\u{a0}1364", "pr", 1364), ("task://3", "task", 3), ("↩\u{a0}2841", "re", 2841)]);
        assert_eq!(written(text), "ğ pr://1364 and task://3, (re://2841) a⇄\u{a0}1 ⇄ 2");
    }

    #[test]
    fn a_reference_s_card_says_what_it_is_and_where_it_stands() {
        let tasks = board_tasks("task 3 (@ann, in review by @bob) [part of 1] Fix the parser\ntask 4 (@bob) Docs\n");
        let gh = [GhRef { kind: "PR", number: 1364, state: "merged".into(), title: "Read a key row".into(), author: "ann".into(), updated: 1000 }];
        let none = || None;
        let card = |scheme, n, task: Option<(String, Option<String>, String)>| {
            card(scheme, n, &tasks, || task, &gh, || Some(("ann".to_owned(), "look at it".to_owned())), 1000 + 7200)
        };
        // on the board: who holds it and who reviews it
        assert_eq!(card("task", 3, None), Some(("Fix the parser".into(), "@ann, in review by @bob".into())));
        assert_eq!(card("task", 4, None), Some(("Docs".into(), "claimed by @bob".into())));
        // off it, done: from the task itself
        assert_eq!(card("task", 2, Some(("done".into(), Some("bob".into()), "Lexer".into()))), Some(("Lexer".into(), "done · @bob".into())));
        assert_eq!(card("task", 9, None), None);
        assert_eq!(card("pr", 1364, None), Some(("Read a key row".into(), "merged · @ann · 2h".into())));
        assert_eq!(card("issue", 1364, None), None);
        assert_eq!(card("re", 41, None), Some(("look at it".into(), "@ann · #41".into())));
        assert_eq!(super::card("re", 41, &tasks, || None, &gh, none, 0), None);
    }
}
