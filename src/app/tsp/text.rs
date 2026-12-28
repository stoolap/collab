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

//! What the tern screen reads off text: notices, the board, git's output,
//! a png's header, tern's keys.

use std::fmt::Write as _;

use super::*;
use crate::app::{DiffFile, Entry};
use crate::runtime::{hub::About, worktree};
use crate::text::secrets;

/// The task and its title of a notice of one added or claimed: "@ann
/// added task 164 (part of 72): Lexer" or "@ann claimed task 1: Lexer".
pub(in crate::app) fn task_named(text: &str) -> Option<(i64, &str)> {
    let first = text.lines().next()?;
    let (_, rest) = first.split_once(" task ")?;
    let digits = rest.find(|c: char| !c.is_ascii_digit())?;
    let id = rest[..digits].parse().ok()?;
    let rest = &rest[digits..];
    let rest = if rest.starts_with(" (") { &rest[rest.find("): ")? + 1..] } else { rest };
    Some((id, rest.strip_prefix(": ")?))
}

/// What a done, review, ready or merge notice waits on or answers: its
/// task ("task 12") or its branch ("collab/ann"). A later notice of the
/// same settles it. Read from what it is about; from its text when it is
/// from before collab kept that.
pub(crate) fn subject(topic: &str, text: &str, about: &About) -> Option<String> {
    match topic {
        "done" | "review" if let Some(n) = about.task => return Some(format!("task {n}")),
        "ready" | "merge" if let Some(who) = &about.actor => return Some(worktree::branch(who).to_string()),
        _ => {}
    }
    let first = text.lines().next()?;
    match topic {
        "done" | "review" => {
            let (_, rest) = first.split_once(" task ")?;
            let n = rest.split(|c: char| !c.is_ascii_digit()).next().filter(|n| !n.is_empty())?;
            Some(format!("task {n}"))
        }
        "ready" | "merge" => first.split(' ').find(|w| worktree::branch_member(w).is_some()).map(str::to_owned),
        _ => None,
    }
}

/// A thought's line when shut: the title of its newest part, without the
/// bold marks the service writes titles with ("**Running tests**"); a
/// thought with no title, its first line. Thoughts kept before the parts
/// were paragraphs ran titles together ("**A****B**"): the last is taken.
pub(crate) fn thought_head(text: &str) -> &str {
    text.lines()
        .rev()
        .find_map(|l| {
            let inner = l.trim().strip_prefix("**")?.strip_suffix("**")?;
            let last = inner.rsplit("****").next()?;
            (!last.is_empty() && !last.contains("**")).then_some(last)
        })
        .unwrap_or_else(|| text.trim().lines().next().unwrap_or_default())
}

/// The task a done notice is of.
pub(crate) fn done_task(e: &Entry) -> Option<i64> {
    if e.topic == "done" && e.about.task.is_some() {
        return e.about.task;
    }
    let (_, t) = e.text.split_once(" finished task ")?;
    t.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// "@ann" and "joined" of a bare join or leave notice, which a rail puts
/// on one line with the ones next to it.
pub(crate) fn presence(e: &Entry) -> Option<(&str, &str)> {
    if e.topic != "join" && e.topic != "leave" {
        return None;
    }
    let (who, verb) = e.text.split_once(' ')?;
    (who.starts_with('@') && (verb == "joined" || verb == "left")).then_some((who, verb))
}

/// The png a done notice carries, by its path.
pub(crate) fn shot_of(e: &Entry) -> Option<&str> {
    if e.topic != "done" {
        return None;
    }
    e.text.lines().find_map(|l| l.strip_prefix("shot: "))
}

/// A png's width and height, from its header.
pub(super) fn png_size(d: &[u8]) -> Option<(u32, u32)> {
    if !d.starts_with(b"\x89PNG\r\n\x1a\n") || d.len() < 24 {
        return None;
    }
    let be = |at: usize| u32::from_be_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]);
    Some((be(16), be(20)))
}

/// Fit the preview, not just its wrapper. Keep the original blob for zoom.
pub(super) fn shot_preview_size(w: u32, h: u32) -> (f64, f64) {
    let (w, h) = (f64::from(w), f64::from(h));
    let scale = (360.0 / w).min(240.0 / h).min(1.0);
    (w * scale, h * scale)
}

/// A commit subject without the group's "(who #N, task T)" after its area,
/// and the task it names: "Cards (ann #12, task 266): x" is "Cards: x"
/// and "task 266".
pub(crate) fn commit_parts(subject: &str) -> (String, Option<&str>) {
    let Some(open) = subject.find(" (") else { return (subject.to_owned(), None) };
    let Some(close) = closing(&subject[open + 1..]).map(|c| open + 1 + c).filter(|&c| subject[c + 1..].starts_with(':')) else {
        return (subject.to_owned(), None);
    };
    let task = subject[open + 2..close].split(", ").find(|p| p.starts_with("task "));
    (format!("{}{}", &subject[..open], &subject[close + 1..]), task)
}

/// Where the ')' closing the '(' that `s` starts with is, if any.
pub(crate) fn closing(s: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// A task's id as a checklist holds it ("12"), as a number to order by.
pub(super) fn number(id: &serde_json::Value) -> Option<i64> {
    id.as_str().and_then(|n| n.parse().ok())
}

/// A unified diff cut at each file's "diff --git a/x b/x": the file's path
/// (its new one), its part of the diff and its lines added and taken out.
pub(super) fn split_diff(out: &str) -> Vec<DiffFile> {
    let mut files = Vec::new();
    let (mut add, mut del) = (0, 0);
    let mut file: Option<(String, String)> = None;
    let (mut old, mut new) = (secrets::LineMask::default(), secrets::LineMask::default());
    // past the file's first @@: "---" there is a line taken out
    let mut hunk = false;
    let mut close = |file: Option<(String, String)>, add: &mut usize, del: &mut usize| {
        if let Some((path, patch)) = file {
            files.push((path, patch, format!("+{add} −{del}")));
        }
        (*add, *del) = (0, 0);
    };
    for l in out.split_inclusive('\n') {
        if let Some(head) = l.strip_prefix("diff --git ") {
            close(file.take(), &mut add, &mut del);
            let path = head.trim_end().rsplit_once(" b/").map_or(head.trim_end(), |(_, p)| p);
            file = Some((secrets::mask(path), String::new()));
            hunk = false;
            (old, new) = (secrets::LineMask::default(), secrets::LineMask::default());
        } else if l.starts_with("@@") {
            hunk = true;
        } else if hunk && l.starts_with('+') {
            add += 1;
        } else if hunk && l.starts_with('-') {
            del += 1;
        }
        if let Some((_, patch)) = &mut file {
            let (line, nl) = l.strip_suffix('\n').map_or((l, ""), |s| (s, "\n"));
            let marker = if hunk { line.as_bytes().first().copied() } else { None };
            let safe = match marker {
                Some(b'+') => new.line(&line[1..]),
                Some(b'-') => old.line(&line[1..]),
                Some(b' ') => {
                    let a = old.line(&line[1..]);
                    let b = new.line(&line[1..]);
                    if a == secrets::HIDDEN { a } else { b }
                }
                _ => secrets::mask(line),
            };
            if let Some(mark @ (b'+' | b'-' | b' ')) = marker {
                patch.push(char::from(mark));
            }
            patch.push_str(&safe);
            patch.push_str(nl);
        }
    }
    close(file, &mut add, &mut del);
    files
}

/// `label` with every hit of each of `words` strong, in any case; as it
/// is when no word is given.
pub(super) fn marked(label: &str, words: &[&str]) -> Vec<Span> {
    let chars: Vec<char> = label.chars().collect();
    let low = |c: &char| c.to_lowercase().collect::<String>();
    let mut hit = vec![false; chars.len()];
    for w in words {
        let w: Vec<String> = w.chars().map(|c| low(&c)).collect();
        for i in 0..chars.len().saturating_sub(w.len() - 1) {
            if chars[i..i + w.len()].iter().zip(&w).all(|(c, l)| low(c) == *l) {
                hit[i..i + w.len()].fill(true);
            }
        }
    }
    let mut spans: Vec<(bool, String)> = Vec::new();
    for (c, h) in chars.into_iter().zip(hit) {
        match spans.last_mut() {
            Some((on, s)) if *on == h => s.push(c),
            _ => spans.push((h, c.to_string())),
        }
    }
    spans.into_iter().map(|(on, s)| if on { Span::new(s).style(ui::Token::Strong) } else { Span::new(s) }).collect()
}

/// A plan post as the rows a note can go on: each line with text, a fenced
/// code block one row whole.
pub(crate) fn plan_rows(body: &str) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    let mut fence = false;
    for line in body.lines() {
        let mark = line.trim_start().starts_with("```");
        match rows.last_mut() {
            Some(last) if fence => {
                last.push('\n');
                last.push_str(line);
                fence = !mark;
            }
            _ if mark => {
                rows.push(line.to_owned());
                fence = true;
            }
            _ if !line.trim().is_empty() => rows.push(line.to_owned()),
            _ => {}
        }
    }
    rows
}

/// A line's **bold** and `code` as spans, their marks gone.
pub(super) fn md_spans(line: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    for (i, part) in line.split('`').enumerate() {
        if i % 2 == 1 {
            spans.push(Span::new(part).style(ui::Token::Code));
            continue;
        }
        for (k, s) in part.split("**").enumerate().filter(|(_, s)| !s.is_empty()) {
            spans.push(if k % 2 == 1 { Span::new(s).style(ui::Token::Strong) } else { Span::new(s) });
        }
    }
    spans
}

/// A file's patch as the rows a note can go on: each line's mark ('+',
/// '-' or ' '), its number (in the new file; in the old for a line taken
/// out) and its text; a hunk's head is '@' with no number. The file's own
/// head lines are not rows.
pub(crate) fn patch_rows(patch: &str) -> Vec<(char, Option<u64>, String)> {
    let (mut old, mut new) = (0, 0);
    let mut rows = Vec::new();
    for l in patch.lines() {
        // "@@ -12,5 +12,7 @@ fn x": where each side starts
        if let Some(head) = l.strip_prefix("@@ ") {
            let start = |side: Option<&str>, mark: char| side.and_then(|s| s.trim_start_matches(mark).split(',').next()?.parse().ok()).unwrap_or(0);
            let mut sides = head.split(' ');
            (old, new) = (start(sides.next(), '-'), start(sides.next(), '+'));
            rows.push(('@', None, l.to_owned()));
            continue;
        }
        if rows.is_empty() {
            continue;
        }
        let text = l.get(1..).unwrap_or_default().to_owned();
        match l.chars().next() {
            Some('+') => {
                rows.push(('+', Some(new), text));
                new += 1;
            }
            Some('-') => {
                rows.push(('-', Some(old), text));
                old += 1;
            }
            Some(' ') => {
                rows.push((' ', Some(new), text));
                (old, new) = (old + 1, new + 1);
            }
            // "\ No newline at end of file"
            _ => {}
        }
    }
    rows
}

/// git's --numstat as one line, file by file: "tsp.rs +80 −10 · DESIGN.md +3 −1".
pub(super) fn numstat(out: &str) -> (String, String) {
    let mut line = String::new();
    let (mut files, mut added, mut removed) = (0, 0, 0);
    for l in out.lines() {
        let mut f = l.splitn(3, '\t');
        let (Some(add), Some(del), Some(path)) = (f.next(), f.next(), f.next()) else { continue };
        if !line.is_empty() {
            line.push_str(" · ");
        }
        line.push_str(path.rsplit('/').next().unwrap_or(path));
        line.push_str(" +");
        line.push_str(add);
        line.push_str(" −");
        line.push_str(del);
        files += 1;
        added += add.parse::<u64>().unwrap_or_default();
        removed += del.parse::<u64>().unwrap_or_default();
    }
    let summary = if files == 0 { String::new() } else { format!("{files} {} +{added} −{removed}", if files == 1 { "file" } else { "files" }) };
    (line, summary)
}

/// How long ago, short: "now", "5m", "2h", "3d", "4w".
pub(crate) fn short_age(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => "now".into(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s if s < 14 * 86_400 => format!("{}d", s / 86_400),
        s => format!("{}w", s / (7 * 86_400)),
    }
}

/// A pull request's title without its "(ann)" end, which its row's
/// "@ann" says already.
pub(in crate::app) fn pr_title(title: &str, who: &str) -> String {
    title.strip_suffix(&format!(" ({who})")).unwrap_or(title).to_owned()
}

/// The Branch panel's head from git's `status --porcelain=v2 --branch`:
/// "master · 2 ahead of origin/master · 1 file not committed", "master ·
/// even with origin/master".
pub(super) fn checkout_state(head: &str, status: &str) -> String {
    let mut out = head.to_owned();
    let mut upstream = None;
    let mut dirty = 0;
    for l in status.lines() {
        if let Some(u) = l.strip_prefix("# branch.upstream ") {
            upstream = Some(u);
        } else if let Some(ab) = l.strip_prefix("# branch.ab ") {
            let n = |s: Option<&str>| s.and_then(|s| s.get(1..)?.parse::<u32>().ok()).unwrap_or(0);
            let mut f = ab.split(' ');
            let (ahead, behind) = (n(f.next()), n(f.next()));
            let u = upstream.unwrap_or("upstream");
            let _ = match (ahead, behind) {
                (0, 0) => write!(out, " · even with {u}"),
                (a, 0) => write!(out, " · {a} ahead of {u}"),
                (0, b) => write!(out, " · {b} behind {u}"),
                (a, b) => write!(out, " · {a} ahead of {u}, {b} behind"),
            };
        } else if !l.starts_with('#') && !l.is_empty() {
            dirty += 1;
        }
    }
    if dirty > 0 {
        let _ = write!(out, " · {dirty} file{} not committed", if dirty == 1 { "" } else { "s" });
    }
    out
}

/// The branch `root` is on ("master"), or its commit when detached;
/// read off .git/HEAD, no git run.
pub(super) fn head(root: &std::path::Path) -> String {
    let head = std::fs::read_to_string(root.join(".git/HEAD")).unwrap_or_default();
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(branch) => branch.to_owned(),
        // detached; a worktree's .git is a file, shown as nothing
        None if head.bytes().all(|b| b.is_ascii_hexdigit()) => head.get(..7).unwrap_or_default().to_owned(),
        None => String::new(),
    }
}

/// The tasks `me` ("@name") holds on the board, a line each.
pub(super) fn held(board: &str, me: &str) -> Vec<String> {
    board
        .lines()
        .filter_map(board_item)
        .filter(|(_, state, _)| state.split([' ', ',']).any(|w| w == me))
        .map(|(id, state, title)| {
            let (of, title) = part_of(title);
            let id = of.map_or_else(|| id.to_owned(), |p| format!("{id} ⊂ {p}"));
            format!("task {id} ({state}) {title}")
        })
        .collect()
}

/// The poll a post opened: "[poll] @all poll 2: …" from a member, the
/// person's own without the kind.
pub(super) fn opened(text: &str) -> Option<i64> {
    text.strip_prefix("[poll] ").unwrap_or(text).strip_prefix("@all poll ").and_then(|r| r.split(':').next()?.parse().ok())
}

/// The message a post answers: its first "re #N", or re://N as a pick
/// writes it, as a word of its own ("more #5" is none).
pub(in crate::app) fn answers(text: &str) -> Option<i64> {
    let mut first: Option<(usize, i64)> = None;
    for mark in ["re #", "re://"] {
        let found = text.match_indices(mark).find_map(|(at, _)| {
            let from = at + mark.len();
            let digits = text[from..].bytes().take_while(u8::is_ascii_digit).count();
            let word = !text[..at].chars().next_back().is_some_and(char::is_alphanumeric);
            text[from..from + digits].parse().ok().filter(|_| word).map(|n| (at, n))
        });
        if let Some(f) = found.filter(|f| first.is_none_or(|g| f.0 < g.0)) {
            first = Some(f);
        }
    }
    first.map(|f| f.1)
}

/// `answers` for a post of `author`: a message from another project has that
/// project's numbers, so it answers none here.
pub(in crate::app) fn answers_by(author: &str, text: &str) -> Option<i64> {
    if crate::names::is_foreign(author) { None } else { answers(text) }
}

fn reply_address(text: &str) -> Option<(&str, &str)> {
    let named = text.strip_prefix('@').map(|t| t.split_once(' '));
    let rest = match named {
        Some(split) => split.filter(|(name, _)| !name.is_empty())?.1,
        None => text,
    };
    let rest = rest.strip_prefix("re #").or_else(|| rest.strip_prefix("re://"))?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (id, rest) = (digits != 0).then(|| rest.split_at(digits))?;
    // `hub::reply` names no one of another project: its quote shows the head
    (named.is_some() || quote_end(rest).is_some()).then_some((id, rest))
}

fn quote_end(rest: &str) -> Option<usize> {
    rest.strip_prefix(" (\"")?;
    // the quote is one line of at most 60 chars and a …: its end is the
    // last `"): ` within its reach, so a reply's own `"): ` past it stays
    let line = rest.lines().next().unwrap_or_default();
    let line = line.char_indices().nth(3 + 61 + 4).map_or(line, |(i, _)| &line[..i]);
    line.rfind("\"): ")
}

/// A reply without its head, which a conversation shows already.
pub(in crate::app) fn unheaded(text: &str) -> &str {
    let Some((_, rest)) = reply_address(text) else { return text };
    quote_end(rest).map_or_else(|| rest.strip_prefix(':').unwrap_or(rest), |at| &rest[at + 4..]).trim_start()
}

/// An explicit one-name reply head and its body, for Web's quote row.
pub(crate) fn reply_parts(text: &str) -> Option<(i64, Option<&str>, &str)> {
    let (id, rest) = reply_address(text)?;
    let id = id.parse().ok()?;
    let (quote, body) = match quote_end(rest).filter(|&at| at >= 3) {
        Some(at) => (Some(&rest[3..at]).filter(|q| !q.trim().is_empty()), &rest[at + 4..]),
        None => (None, rest.strip_prefix(':')?),
    };
    Some((id, quote, body.trim_start()))
}

/// A task at the top of the board: its id, its state and title when it is
/// on the board, its parts as checklist items.
pub(super) type Top<'a> = (&'a str, Option<(&'a str, &'a str)>, Vec<serde_json::Value>);

/// A task on the board as a checklist item: open is pending, held or in
/// review active, who holds and reviews it under it.
pub(super) fn check_item(id: &str, state: &str, title: &str) -> serde_json::Value {
    let (title, wait) = super::super::task_title_wait(title);
    let mut item = serde_json::json!({ "id": id, "text": format!("{id} · {title}"), "status": if state == "open" { "pending" } else { "active" } });
    if let Some(wait) = wait {
        let state = if state == "open" { "unclaimed" } else { state };
        item["note"] = format!("{state} · {wait}").into();
    } else if state != "open" {
        item["note"] = state.into();
    }
    item
}

/// A task's measurements by one name, first to last: "q6 12.5 → 7.25 ms
/// (3)"; one alone, "q6 12.5 ms"; dollars to the cent, "cost $1.40".
pub(crate) fn measure(m: &crate::store::Measured) -> String {
    if m.unit == "$" {
        return match m.n {
            1 => format!("{} ${:.2}", m.name, m.last),
            n => format!("{} ${:.2} → ${:.2} ({n})", m.name, m.first, m.last),
        };
    }
    let unit = if m.unit.is_empty() { String::new() } else { format!(" {}", m.unit) };
    match m.n {
        1 => format!("{} {}{unit}", m.name, m.last),
        n => format!("{} {} → {}{unit} ({n})", m.name, m.first, m.last),
    }
}

/// A Tern key for the shared `App::key` handler.
pub(super) fn key_event(k: &Key) -> Option<KeyEvent> {
    // Cmd (Super) chords are tern's and the system's; typed, they would
    // insert their letter. ⌘Z and ⇧⌘Z are Ctrl+Z and Ctrl+Shift+Z.
    if k.meta {
        let shift = if k.shift { KeyModifiers::SHIFT } else { KeyModifiers::NONE };
        return (k.name == "z" && !k.ctrl && !k.alt).then(|| KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL | shift));
    }
    let code = match k.name.as_str() {
        "enter" => KeyCode::Enter,
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "page_up" => KeyCode::PageUp,
        "page_down" => KeyCode::PageDown,
        "escape" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "space" => KeyCode::Char(' '),
        name => {
            // what a key types, else its name: "A" for shift+a, "c" for ctrl+c
            let s = k.typed().unwrap_or(name);
            let mut cs = s.chars();
            match (cs.next(), cs.next()) {
                (Some(c), None) => KeyCode::Char(c),
                _ => return None,
            }
        }
    };
    let mut mods = KeyModifiers::NONE;
    for (on, m) in [(k.ctrl, KeyModifiers::CONTROL), (k.alt, KeyModifiers::ALT), (k.shift, KeyModifiers::SHIFT)] {
        if on {
            mods |= m;
        }
    }
    Some(KeyEvent::new(code, mods))
}

/// What /copy offers inside a message: its fenced code blocks, its links
/// and its commit shas, each once, in order, with its icon.
pub(super) fn copy_pieces(text: &str) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let mut add = |icon, s: String| {
        if !s.trim().is_empty() && !out.iter().any(|(_, o)| *o == s) {
            out.push((icon, s));
        }
    };
    let mut block: Option<Vec<&str>> = None;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            match block.take() {
                Some(b) => add("code", b.join("\n")),
                None => block = Some(Vec::new()),
            }
            continue;
        }
        if let Some(b) = &mut block {
            b.push(line);
            continue;
        }
        for word in line.split_whitespace() {
            let word = word.trim_matches(|c: char| "()<>[]{}\"'`,.;:!?".contains(c));
            if word.starts_with("https://") || word.starts_with("http://") {
                add("link", word.to_owned());
            } else if (7..=40).contains(&word.len())
                && word.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && word.bytes().any(|b| b.is_ascii_digit())
                && word.bytes().any(|b| b.is_ascii_alphabetic())
            {
                add("commit", word.to_owned());
            }
        }
    }
    out
}

/// OSC 52: `text` for the terminal to put on the clipboard.
pub(super) fn osc52(text: &str) -> String {
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::from("\x1b]52;c;");
    for chunk in text.as_bytes().chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (k, &b)| n | (b as u32) << (16 - 8 * k));
        for k in 0..4 {
            out.push(if k <= chunk.len() { B64[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
        }
    }
    out.push_str("\x1b\\");
    out
}
