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

//! The tern screen's parts drawn from one thing alone: the keys panel, a
//! notice's card, a member's or a shell's card in the tray, a tool call's
//! card and an edit's hunks.

use super::*;
use crate::app::gitdiff::FileDiff;
use crate::app::help::{COMMAND_GROUPS, KEYS};
use crate::app::job_output::Place;
use crate::app::matches::Matches;
use crate::app::{Entry, ci, context_share, diags, live_runs};
use crate::runtime::hub::Role;
use tern_sdk::ui::Span;

pub(super) const HELP_SECTIONS: u16 = (KEYS.len() + COMMAND_GROUPS.len() + 1) as u16;

pub(super) fn keys_panel(rules: String, allowed: String, web: bool, selected: u16) -> Node<Msg> {
    let selected = selected.min(HELP_SECTIONS - 1);
    let rules_rows = [
        ("Format", "One rule per line", "Tool | text its call holds | what to tell it."),
        ("Example", "Bash | git stash pop | Never pop the shared stash", ""),
        ("Rules file", "Edit rules here", rules.as_str()),
        ("Always allowed", "Ctrl+A adds a permission", allowed.as_str()),
        ("Remove", "Delete the line to take back a permission", ""),
    ];
    let row = |i: usize, label: Vec<Span>, short: &str, detail: &str, command| {
        let mut words = ui::col().key("words").role("collab.help.words").child(ui::text(short).key("summary").role("collab.help.summary"));
        if !detail.is_empty() {
            words = words.child(ui::text(detail).key("detail").role("collab.help.detail"));
        }
        ui::row()
            .key(i)
            .prop("align", "start")
            .role("collab.help.row")
            .child(ui::text(label).key("label").role(if command { "collab.help.command" } else { "collab.help.key" }))
            .child(words)
    };
    let rules_head = ("Rules", "A rule refuses a member's tool call before it runs and tells the member why.");
    let mut index = 0;
    let mut button = |name, count| -> Node<Msg> {
        let i = index;
        index += 1;
        let active = i == selected;
        // Tern keeps the button's original paint on a variant change. Replace only the two buttons that change state.
        let button = ui::button(format!("{name}  {count}"));
        let button = if active && !web { button.key(format!("{i}-selected")) } else { button.key(u32::from(i)) };
        button
            .role("collab.help.section")
            .size(ui::ButtonSize::Sm)
            .variant(if active { ui::ButtonVariant::Primary } else { ui::ButtonVariant::Quiet })
            .on(active)
            .on_click(Msg::HelpSection(i))
            .into()
    };
    let caption = |name| ui::text(name).key(name).role("collab.help.caption");
    let nav = ui::col()
        .key("sections")
        .role(screen_role!(web, "help.sections"))
        .child(caption("Keys"))
        .children(KEYS.iter().map(|&(name, _, entries)| button(name, entries.len())))
        .child(caption("Commands"))
        .children(COMMAND_GROUPS.iter().map(|&(name, _, entries)| button(name, entries.len())))
        .child(caption("More"))
        .child(button(rules_head.0, rules_rows.len()));
    let (name, intro, rows): (_, _, Vec<Node<Msg>>) = if let Some(&(name, intro, entries)) = KEYS.get(usize::from(selected)) {
        let rows = entries
            .iter()
            .enumerate()
            .map(|(i, (keys, what))| row(i, keys.iter().map(|key| Span::new(*key).style(ui::Token::Key)).collect(), what.short, what.detail, false).into());
        (name, intro, rows.collect())
    } else if let Some(&(name, intro, entries)) = COMMAND_GROUPS.get(usize::from(selected) - KEYS.len()) {
        let rows = entries.iter().enumerate().map(|(i, &(_, label, what))| {
            let tape = web && label == "/tape";
            let mut label = label.splitn(2, ' ');
            let mut spans = vec![Span::new(label.next().unwrap_or_default()).style(ui::Token::Code)];
            if let Some(args) = label.next() {
                spans.push(Span::new(format!(" {args}")).style(ui::Token::Muted));
            }
            let detail = if tape {
                "Left and Right move between tasks. Up and Down change lanes. Enter opens the task story. Esc closes the story, then the Tape."
            } else {
                what.detail
            };
            row(i, spans, if tape { "Show member activity and task history" } else { what.short }, detail, true).into()
        });
        (name, intro, rows.collect())
    } else {
        (
            rules_head.0,
            rules_head.1,
            rules_rows
                .into_iter()
                .enumerate()
                .map(|(i, (label, short, detail))| row(i, vec![Span::new(label).style(ui::Token::Code)], short, detail, false).into())
                .collect(),
        )
    };
    let content = ui::col()
        .key("content")
        .role("collab.help.content")
        .child(ui::text(name).key("title").role("collab.help.title"))
        .child(ui::text(intro).key("intro").role("collab.help.intro"))
        .children(rows);
    ui::overlay()
        .key("keys")
        .role(screen_role!(web, "overlay.hotkeys"))
        .head("Help")
        .size(ui::OverlaySize::Lg)
        .prop("actions", serde_json::json!({"outside": "close"}))
        .on_action("close", Msg::ClosePanel)
        .child(
            ui::row()
                .key("layout")
                .role("collab.help.layout")
                .prop("align", "stretch")
                .child(nav)
                .child(ui::scroll().key(format!("detail{selected}")).role("collab.help.body").grow(1.0).child(content)),
        )
        .end(close_x(true))
        .into()
}

/// A row of buttons: every one of them is built here, so none draws its
/// buttons stuck together.
pub(in crate::app) fn buttons_row<M>(key: &str) -> ui::Row<M> {
    ui::row().key(key.to_owned()).gap(ui::Gap::Sm)
}

pub(in crate::app) fn choice_card(key: &str, tag: impl Into<String>) -> ui::Col<Msg> {
    ui::col().key(key).role("collab.choice").child(ui::text(tag.into()).key("tag").role("collab.choice.tag"))
}

pub(in crate::app) fn choice_footer() -> ui::Row<Msg> {
    buttons_row("foot").prop("justify", "end").prop("wrap", true)
}

/// The close button at a sheet's head end. Name Escape only when it closes the sheet.
pub(super) fn close_x(esc: bool) -> ui::Button<Msg> {
    ui::button("")
        .size(ui::ButtonSize::Sm)
        .variant(ui::ButtonVariant::Quiet)
        .icon("x")
        .prop("title", if esc { "Close  Esc" } else { "Close" })
        .prop("aria", "Close")
        .on_click(Msg::ClosePanel)
}

/// The color of a notice of collab's that moves the work: a review's
/// verdict, a task finished, a branch ready or merged, a restart, a poll's
/// result. None for the rest (joins, claims), which stay quiet.
pub(crate) fn loud(e: &Entry) -> Option<ui::Token> {
    match e.topic.as_str() {
        // only what went through is green: a refused merge or a review
        // handed to another member is not
        "review" if e.text.contains(" approved task ") => Some(ui::Token::Success),
        "review" if e.text.contains(" sent back task ") => Some(ui::Token::Warning),
        "merge" if e.text.starts_with("merged ") => Some(ui::Token::Success),
        "merge" => Some(ui::Token::Warning),
        "scratch" if e.about.step.as_deref() == Some(crate::platform::scratch::SPACE_WARNING) => Some(ui::Token::Warning),
        "review" | "done" | "ready" | "restart" | "poll" => Some(ui::Token::Info),
        _ => None,
    }
}

/// The color of a receipt row's result. Only a pass is green and only a
/// failure of the work is red: what was cut or not judged is neither, nor is
/// a result of an old commit.
pub(crate) fn receipt_tone(row: &crate::store::ReceiptLine) -> ui::Token {
    use crate::store::ReceiptResult as R;
    match row.result {
        _ if row.old => ui::Token::Dim,
        R::Pass => ui::Token::Success,
        R::Fail => ui::Token::Error,
        R::TimedOut | R::Stopped | R::Killed | R::CollabError | R::Unknown | R::Changed => ui::Token::Warning,
        R::Running => ui::Token::Info,
        R::Waiting | R::NotRun | R::Given | R::NotNeeded => ui::Token::Dim,
    }
}

pub(super) fn web_notice_tone(e: &Entry) -> Option<ui::Token> {
    let step = e.about.step.as_deref();
    match e.topic.as_str() {
        "review" => Some(match step {
            Some("review.approve") => ui::Token::Success,
            Some("review.back") => ui::Token::Warning,
            None => {
                let head = e.text.lines().next().unwrap_or_default();
                let verb = head.strip_prefix('@').and_then(|head| head.split_once(' ')).map_or(head, |(_, verb)| verb);
                if verb.starts_with("approved task ") {
                    ui::Token::Success
                } else if verb.starts_with("sent back task ") {
                    ui::Token::Warning
                } else {
                    ui::Token::Info
                }
            }
            _ => ui::Token::Info,
        }),
        "merge" => Some(match step {
            Some("merge.ok") => ui::Token::Success,
            None if e.text.starts_with("merged ") => ui::Token::Success,
            _ => ui::Token::Warning,
        }),
        _ => loud(e),
    }
}

/// What collab tells the members in a notice, which the person needs not
/// read: the head says it.
const FOR_MEMBERS: [&str; 3] = [
    ": look at the change, then call review with task ",
    "It is done; its owner marks the branch ready when it is committed and rebased.",
    "It is back with its owner: fix it, then call done again.",
];

/// A notice's head ("@bob approved task 92 by @claude"), the task's title
/// and the note: "head (title): note", "head (note); …" or "head: note".
pub(crate) fn notice_parts(text: &str) -> (&str, &str, &str) {
    let first = text.lines().next().unwrap_or_default();
    match first.find(" (") {
        Some(open) => match closing(&text[open + 1..]).map(|c| open + 1 + c).filter(|&c| text[c + 1..].starts_with(": ")) {
            Some(close) => (&text[..open], &text[open + 2..close], &text[close + 3..]),
            None => (&text[..open], "", &text[open + 1..]),
        },
        None => match first.find(": ") {
            Some(colon) => (&text[..colon], "", &text[colon + 2..]),
            None => (first, "", &text[first.len()..]),
        },
    }
}

/// A notice's note for the person: without what collab tells the members
/// and the png's path; a done's "; @x reviews it: look at the change…" cut
/// to who reviews.
pub(crate) fn notice_note(text: &str) -> String {
    let (_, _, note) = notice_parts(text);
    let mut note: String = note.lines().filter(|l| !FOR_MEMBERS[1..].contains(&l.trim()) && !l.starts_with("shot: ")).collect::<Vec<_>>().join("\n");
    if let Some(at) = note.find(FOR_MEMBERS[0]) {
        let end = note[at..].find('\n').map_or(note.len(), |n| at + n);
        note.replace_range(at..end, "");
    }
    note
}

/// A notice that moves the work as a card easy to read: its head short
/// and in the notice's color ("@bob approved task 92 by @claude"), the
/// task's title muted under it, the note in plain text, folded past three
/// lines, and its facts (how long, what it cost, whom it reached) dim
/// under that; not a whole paragraph in color.
/// A done's png of the change comes as `shot`: its path, and
/// its original blob and preview size; a click opens it whole.
pub(super) fn loud_card(e: &Entry, tone: ui::Token, shot: Option<(&str, &(String, f64, f64))>) -> ui::Card<Msg> {
    let (head, title, _) = notice_parts(&e.text);
    notice_card(head, title, &notice_note(&e.text), tone, shot, "", "")
}

/// The delivery's note, without the routing sentence after its closing paren.
pub(super) fn handover_note(text: &str, reviewer: Option<&str>) -> String {
    let (first, tail) = text.split_once('\n').unwrap_or((text, ""));
    let note = first.split_once(" (").filter(|(head, _)| !head.contains(';')).map(|(head, _)| {
        let body = &text[head.len() + 2..];
        let mut notice = text;
        while let Some((before, fact)) = notice.rsplit_once('\n')
            && super::super::spend::receipt_line(fact)
        {
            notice = before;
        }
        let note = crate::runtime::server::done_note(notice, reviewer).or_else(|| {
            // Older notices did not store the reviewer's name.
            let (_, route) = body.rsplit_once("); @")?;
            let (name, _) = route.split_once(" reviews it")?;
            if name.is_empty() || name.contains(char::is_whitespace) {
                return None;
            }
            crate::runtime::server::done_note(notice, Some(name))
        });
        note.map_or_else(
            || body.split_once('\n').unwrap_or((body, "")),
            |note| {
                // `done_note` returns the prefix of `body`; keep the lines after the routing sentence.
                let after = &body[note.len()..];
                (note, after.split_once('\n').map_or("", |(_, tail)| tail))
            },
        )
    });
    let (note, tail) = note.unwrap_or(("", tail));
    let mut out = note.to_owned();
    for line in tail.lines().filter(|line| !line.starts_with("shot: ") && !FOR_MEMBERS[1..].contains(&line.trim())) {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

pub(super) fn notice_card(
    head: &str,
    title: &str,
    note: &str,
    tone: ui::Token,
    shot: Option<(&str, &(String, f64, f64))>,
    summary: &str,
    sha: &str,
) -> ui::Card<Msg> {
    let tone = match tone {
        ui::Token::Success => Tone::Success,
        ui::Token::Warning => Tone::Warning,
        _ => Tone::Info,
    };
    let mut card = ui::card().head(head.to_owned()).tone(tone);
    if !title.is_empty() {
        // a span's style: tern draws no tone on a text in a card
        card = card.child(ui::text(ui::span(title.to_owned()).style(ui::Token::Dim)).key("title"));
    }
    // a done's receipt ("· 14m · $1.20") is a fact, dim on its own line,
    // not the note's text; only the line collab put at its end
    let mut note: Vec<&str> = note.lines().collect();
    let keep = note.iter().rposition(|l| !super::super::spend::receipt_line(l)).map_or(0, |i| i + 1);
    let facts = note.split_off(keep);
    let note = note.join("\n");
    if !note.trim().is_empty() {
        card = card.child(ui::md(note.trim().to_owned()).key("note"));
        // a card with a png stays open: the fold would hide the picture; a
        // short note is shown whole, not "1 more line" for its facts
        if shot.is_none() && note.trim().lines().count() > 3 {
            card = card.prop("collapsible", true).prop("collapsed", true).prop("preview", serde_json::json!({ "lines": 3 }));
        }
    }
    if !facts.is_empty() || !summary.is_empty() || !sha.is_empty() {
        let facts: Vec<&str> = std::iter::once(summary)
            .chain(facts.iter().map(|f| f.strip_prefix("· ").unwrap_or(f)))
            .chain(std::iter::once(sha))
            .filter(|f| !f.is_empty())
            .collect();
        let dim = |text| ui::span(text).style(ui::Token::Dim);
        let mut counts = summary.rsplitn(3, ' ');
        let spans = match (counts.next(), counts.next(), counts.next()) {
            (Some(del), Some(add), Some(files)) if add.starts_with('+') && del.starts_with('−') => {
                let tail = facts[1..].join(" · ");
                vec![
                    dim(format!("{files} ")),
                    ui::span(add).style(ui::Token::Success),
                    dim(" ".to_owned()),
                    ui::span(del).style(ui::Token::Error),
                    dim(if tail.is_empty() { tail } else { format!(" · {tail}") }),
                ]
            }
            _ => vec![dim(facts.join(" · "))],
        };
        card = card.child(ui::text(spans).key("facts"));
    }
    if let Some((path, (blob, w, h))) = shot {
        let image = ui::image().blob(blob.clone()).w(*w).h(*h).path(path.to_owned()).alt("the change on screen");
        card = card.child(image.key("shot").role("collab.shot"));
    }
    card
}

/// A member's state as the tray's status, and its card's tone.
pub(super) fn tray_status(a: &Agent, failed: bool) -> (&'static str, &'static str) {
    if failed {
        return ("failed", "error");
    }
    match a.status {
        Status::Working => ("running", "accent"),
        Status::Asking => ("running", "warning"),
        Status::NotStarted => ("queued", "muted"),
        Status::Idle => ("done", "success"),
        Status::Exited => ("stopped", "muted"),
    }
}

/// A member's card in the tray: its state as tern's shape, its name, the
/// turn's time, what it does now, the task it holds and its context; Stop
/// turn in its menu while it works.
pub(super) fn tray_card(a: &Agent, role: Option<Role>, board: &str, failure: Option<&str>, browser: bool) -> Node<Msg> {
    let (status, tone) = tray_status(a, failure.is_some());
    let working = matches!(a.status, Status::Working | Status::Asking);
    let me = format!("@{}", a.name);
    // the task it holds: its own, not one it reviews ("@bob, in review by @alice")
    let owned = board.lines().filter_map(board_item).find(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str()));
    let mut head = ui::row()
        .key("head")
        .role(screen_role!(browser, "tray.head"))
        .child(ui::text("").key("dot").role(screen_role!(browser, "tray.dot")).prop("status", status))
        .child(ui::text(me).key("name").role(screen_role!(browser, "tray.name")).prop("wrap", "none"));
    // Tern fits these labels to the card it lays out, not a share of the pane.
    if let Some(r) = role.map(Role::name) {
        head = head.child(ui::text(r).role(screen_role!(browser, "tray.role")));
    }
    // a compaction before its turn's first request is timed while idle too
    if let Some(t) = a.doing_for().filter(|_| working || a.doing_since.is_some()) {
        head = head.child(ui::node("elapsed").key("time").role(screen_role!(browser, "tray.time")).prop("age", t.elapsed().as_millis() as u64));
    }
    // one line each, cut at the card's edge: a long command would run into the next
    let line = |t: String, key: &str, role: &str| ui::text(t).key(key.to_owned()).role(role.to_owned()).prop("wrap", "none").prop("truncate", "end");
    // a member in a loop says so first, its card in warning tone
    let (doing, mut tone) = failure.map_or_else(
        || {
            let (call, tone) = if a.looping() { (format!("loop · {}", screen_activity(a)), "warning") } else { (screen_activity(a), tone) };
            let call = if call.contains('\n') { call.replace('\n', " ") } else { call };
            let call = with_cache_state(a, |cache| match cache {
                Some((text, cold)) => ui::text(vec![ui::span(call), ui::span(text).style(if cold { ui::Token::Warning } else { ui::Token::Dim })]),
                None => ui::text(call),
            });
            let call = call.key("call").role(screen_role!(browser, "tray.call")).prop("wrap", "none").prop("truncate", "end");
            (Some(ui::row().key("doing").role(screen_role!(browser, "tray.doing")).child(call)), tone)
        },
        |_| (None, tone),
    );
    let mut meta = ui::row().key("meta").role(screen_role!(browser, "tray.meta"));
    if let Some((id, _, title)) = owned {
        // a task over its budget says what it cost so far
        let over = a.over.iter().find(|(t, _)| t.to_string() == id).map_or(String::new(), |(_, cost)| format!(" · ${cost:.2} over budget"));
        if failure.is_none() && !over.is_empty() {
            tone = "warning";
        }
        // its number alone, never cut, its title on hover: a title cut to
        // the card's room took the model's too
        let task = ui::text(format!("#{id}{over}")).key("model").role(screen_role!(browser, "tray.model")).prop("wrap", "none").prop("shrink", 0);
        meta = meta.child(task.title(part_of(title).1.to_owned()));
    }
    // the model it runs on, by its name with its version and without its
    // company, "claude-haiku-5-5" or "gpt-6.2-astra";
    // and its own effort as tern's effort glyph, not its name
    // before its first turn says it, an alias by the version it stands for
    let alias = a.model.as_deref().map(|m| a.harness.features().versions.iter().find(|(alias, _)| *alias == m).map_or(m, |&(_, v)| v));
    let model = a.init.as_ref().map(|x| x.model.as_str()).filter(|m| !m.is_empty()).or(alias);
    if let Some(runs) = model.map(|m| m.split_once('/').map_or(m, |(_, name)| name)) {
        // Tern knows the width of this card. The pane's column count does
        // not: the tray can scroll, and an absent meter takes no space.
        // The row clips the name; its title gives the whole name on hover.
        meta = meta.child(
            ui::row()
                .key("runs")
                .role(screen_role!(browser, "tray.runs"))
                .title(runs.to_owned())
                .prop("shrink", 1)
                .child(ui::text(runs.to_owned()).prop("wrap", "none")),
        );
    }
    if let Some(effort) = a.effort.as_deref() {
        // the glyph alone is no word: a hover names it
        meta = meta.child(ui::effort(effort).key("effort").title(format!("{effort} effort")).prop("shrink", 0));
    }
    if let Some(speed) = a.speed {
        let speed = speed.name();
        meta = meta.child(ui::text(speed).key("speed").title(format!("{speed} mode")).prop("wrap", "none").prop("shrink", 0));
    }
    // the context as a bar of its window, warning past 70% and bad past
    // 90%, where a compaction nears, as the ratatui status line has it;
    // tokens alone until the window is known
    if let Some((share, _)) = context_share(a.context, a.window) {
        let stats: Node<Msg> = if a.window > 0 {
            ui::meter()
                .key("stats")
                .role(screen_role!(browser, "tray.stats"))
                .value(a.context as f64 / a.window as f64)
                .thresholds(ui::Thresholds { warn: Some(0.7), bad: Some(0.9) })
                .style(ui::MeterStyle::Bar)
                .size(ui::Size::Sm)
                .label(share)
                .prop("shrink", 0)
                .into()
        } else {
            line(share, "stats", screen_role!(browser, "tray.stats")).prop("shrink", 0).into()
        };
        meta = meta.child(stats);
    } else if crate::app::compacted(a) {
        // its size comes with its next request: a word, not an empty bar
        meta = meta.child(line("compacted".to_owned(), "stats", screen_role!(browser, "tray.stats")));
    }
    let mut card = ui::col()
        .key(a.name.clone())
        .role(screen_role!(browser, "tray.card"))
        .prop("item", "agent")
        .prop("ref", &a.name)
        .prop("status", status)
        .prop("tone", tone)
        .child(head)
        .children(doing);
    // where it is in its plan, as omp's todo HUD: "2/5 · Running the tests";
    // only while it works, as a turn often ends with its plan left open
    if let Some(plan) = a.plan.as_ref().filter(|_| matches!(a.status, Status::Working | Status::Asking)) {
        card =
            card.child(ui::row().key("plan").role(screen_role!(browser, "tray.doing")).child(line(plan.clone(), "plan", screen_role!(browser, "tray.call"))));
    }
    let mut card = card.child(meta);
    if let Some(why) = failure {
        card = card.child(line(why.to_owned(), "why", screen_role!(browser, "tray.why")).tone(ui::Tone::Error));
    }
    if a.status == Status::Asking {
        card = card.prop("waiting", true);
    }
    if working {
        card = card.prop("actions", serde_json::json!({ "menu": [{ "id": format!("tray.stop={}", a.name), "label": "Stop turn" }] }));
    }
    card.into()
}

/// An idle member's cache line, including its separator, and whether to warn.
pub(crate) fn with_cache_state<T>(a: &Agent, show: impl FnOnce(Option<(&str, bool)>) -> T) -> T {
    if a.status != Status::Idle {
        return show(None);
    }
    if a.harness.features().records_requests {
        let [input, cached, ..] = a.last;
        let Some(at) = a.last_at.filter(|_| input > 0) else { return show(None) };
        // Prompt caching (OpenAI API docs, 2026-12-09): 1,024 is the GPT-5.6+
        // minimum; earlier models vary. This is a warning floor, not a TTL.
        const CACHE_WARNING_MIN_INPUT: u64 = 1024;
        let minutes = crate::harness::now_ms().saturating_sub(at).max(0) / 60_000;
        let sample = (input, cached, at);
        let mut line = a.cache_line.borrow_mut();
        let state = line.get_or_insert_with(|| cache_line(sample, minutes));
        if state.sample != sample || state.minutes != minutes {
            *state = cache_line(sample, minutes);
        }
        return show(Some((&state.text, cached == 0 && input >= CACHE_WARNING_MIN_INPUT)));
    }
    let Some((t, ttl)) = a.cache else { return show(None) };
    let (text, cold) = claude_cache_state(a, t, ttl);
    show(Some((&text, cold)))
}

fn cache_line(sample: (u64, u64, i64), minutes: i64) -> crate::agents::CacheLine {
    let (input, cached, _) = sample;
    let percent = (cached.min(input) as f64 * 100.0 / input as f64).round() as u64;
    crate::agents::CacheLine { sample, minutes, text: format!(" · cached {percent}% · {minutes}m ago") }
}

fn claude_cache_state(a: &Agent, t: Instant, ttl: Duration) -> (String, bool) {
    match ttl.checked_sub(t.elapsed()) {
        Some(left) => (format!(" · cache warm · {}m left", left.as_secs().div_ceil(60)), false),
        // nor how much, from a compaction until its next reply counts it
        None if a.context == 0 => (" · cache cold".to_owned(), true),
        None => (format!(" · cache cold · next wake re-sends ~{}k", a.context.div_ceil(1000)), true),
    }
}

/// The ref of a member's background shell in the tray: no member's name
/// has a '/'.
pub(crate) fn job_ref(a: &Agent, j: &Job) -> String {
    format!("{}/{}", a.name, j.id)
}

/// Whose it is, as a closer look says it: a background job by its id.
pub(crate) fn job_owner(a: &Agent, j: &Job) -> String {
    format!("@{} · {}", a.name, if j.run { "run" } else { &j.id })
}

/// A shell a member runs in the background as tern's `job` card: what it
/// does, whose it is, how long it has run, and the last line it wrote, or
/// the counts of the CI run it waits on.
pub(super) fn job_card(a: &Agent, j: &Job, r: String, run: Option<&[ci::Job]>, tests: Option<Place>, tail: &[String]) -> Node<Msg> {
    let head = ui::row()
        .key("head")
        .role("omp.tray.head")
        .child(ui::text("").key("dot").role("omp.tray.dot").prop("status", "running"))
        .child(ui::text(j.what.clone()).key("name").role("omp.tray.name").prop("wrap", "none").prop("truncate", "end"))
        .child(ui::text(format!("@{}", a.name)).key("id").role("omp.tray.id"))
        .child(ui::node("elapsed").key("time").role("omp.tray.time").prop("age", j.since.elapsed().as_millis() as u64));
    let last = match run {
        Some(jobs) => ci::summary(jobs),
        None if let Some(tests) = tests => tests.text,
        None => tail.last().cloned().unwrap_or_default(),
    };
    ui::col()
        .key(r.clone())
        .role("omp.tray.card")
        .prop("item", "job")
        .prop("ref", r)
        .prop("status", "running")
        .prop("tone", "accent")
        .child(head)
        .child(ui::text(last).key("out").role("omp.tray.out").prop("wrap", "none").prop("truncate", "end"))
        .into()
}

/// The closer look at a background shell: its head, then the CI run it
/// waits on, each job and its state, or else the last cached lines it wrote.
pub(super) fn job_peek(a: &Agent, j: &Job, run: Option<&[ci::Job]>, tests: Option<Place>, tail: &[String]) -> Node<Msg> {
    let head = ui::row()
        .key("head")
        .role("omp.tray.peek.head")
        .child(ui::text("").key("dot").role("omp.tray.dot").prop("status", "running"))
        .child(ui::text(j.what.clone()).key("name").role("omp.tray.name").prop("wrap", "none"))
        .child(ui::text(job_owner(a, j)).key("meta").role("omp.tray.peek.meta").prop("wrap", "none").prop("truncate", "end").prop("grow", 1).prop("shrink", 1))
        .child(ui::node("elapsed").key("time").role("omp.tray.time").prop("age", j.since.elapsed().as_millis() as u64))
        .children((!j.run).then(|| ui::button("Stop").key("stop").on_click(Msg::Stop(job_ref(a, j)))))
        .child(ui::button("×").key("close").on_click(Msg::Peek(String::new())));
    let mut body = ui::col().key("tail").role("omp.tray.tail").children(run.map(ci_view));
    if run.is_none() {
        let out = if j.run {
            live_runs::no_output(tests)
        } else if tail.is_empty() {
            "no output yet".to_owned()
        } else {
            tail.join("\n")
        };
        body = body.child(ui::text(out).key("out").role("omp.tray.out").prop("wrap", "none").prop("truncate", "end"));
    }
    ui::col().key("peek").role("omp.tray.peek").prop("ref", job_ref(a, j)).child(head).child(body).into()
}

pub(super) fn web_job_detail(
    a: &Agent,
    j: &Job,
    run: Option<&[ci::Job]>,
    tests: Option<Place>,
    completed: Option<&crate::app::job_output::Completed>,
) -> Node<Msg> {
    let status = match completed.map(|c| c.0) {
        Some(crate::runtime::member::JobOutcome::Failed) => "failed",
        Some(crate::runtime::member::JobOutcome::Passed) => "done",
        None => "running",
    };
    let elapsed = ui::node("elapsed").key("time").role(screen_role!(true, "tray.time"));
    let elapsed = match completed {
        Some(c) => elapsed.prop("stopped", c.2.as_millis() as u64),
        None => elapsed.prop("age", j.since.elapsed().as_millis() as u64),
    };
    let command = j.source.as_ref().map_or(j.what.as_str(), |source| source.command.as_str());
    let mut node = ui::node("background-detail")
        .key("peek")
        .prop("label", job_owner(a, j))
        .prop("command", command)
        .prop("status", status)
        .child(elapsed)
        .on_action("background.back", Msg::BackgroundPeek(String::new()));
    if let Some(source) = &j.source {
        node = node.prop("path", source.path.to_string_lossy().as_ref());
    }
    if j.run {
        node = node.prop("run", true);
    } else if completed.is_none() {
        node = node.on_action("background.stop", Msg::Stop(job_ref(a, j)));
    }
    if let Some(code) = completed.and_then(|end| end.4) {
        node = node.prop("exitCode", code);
    }
    if let Some(run) = run {
        node = node.child(ci_view(run));
    } else if j.run {
        node = node.prop("log", live_runs::no_output(tests));
    } else {
        node = node.prop("log", j.web_log.as_str());
    }
    node
}

/// A subagent a member sent to the background, as a `job` card in the tray
/// while it runs: what it was asked, whose it is, how long it has run, and
/// what it does now. Its card in the stream is its closer look, so a click
/// opens its member.
pub(super) fn sub_card(a: &Agent, id: &str, e: &Entry) -> Node<Msg> {
    let r = format!("{}/{id}", a.name);
    let doing = e.sub.as_ref().map(|(_, d)| d.clone()).unwrap_or_default();
    let head = ui::row()
        .key("head")
        .role("omp.tray.head")
        .child(ui::text("").key("dot").role("omp.tray.dot").prop("status", "running"))
        .child(ui::text(tool_line(&e.text).target.to_owned()).key("name").role("omp.tray.name").prop("wrap", "none").prop("truncate", "end"))
        .child(ui::text(format!("@{}", a.name)).key("id").role("omp.tray.id"))
        .child(ui::node("elapsed").key("time").role("omp.tray.time").prop("age", e.since.elapsed().as_millis() as u64));
    ui::col()
        .key(r.clone())
        .role("omp.tray.card")
        .prop("item", "job")
        .prop("ref", r)
        .prop("status", "running")
        .prop("tone", "accent")
        .prop("look", false)
        .child(head)
        // what it does is words, as a member card's line, not a shell's output
        .child(
            ui::row().key("doing").role("omp.tray.doing").child(ui::text(doing).key("call").role("omp.tray.call").prop("wrap", "none").prop("truncate", "end")),
        )
        .into()
}

pub(super) fn approval_card(who: Option<&str>, text: &str, style: Option<ToolStyle>, status: &str) -> Node<Msg> {
    let line = match text.split_once('\n') {
        Some((name, target)) => ToolLine { name, target, size: "", why: "" },
        None => tool_line(text),
    };
    let style = style.unwrap_or_else(|| ToolStyle::from_heading(line.name, text));
    tool_card_parts(who, line, style, status, 0, true, false)
}

/// A tool card's head: its name, target, owner, count and optional note.
pub(super) fn tool_card_parts(
    who: Option<&str>,
    ToolLine { name, target, size, why }: ToolLine<'_>,
    style: ToolStyle,
    status: &str,
    run: usize,
    note: bool,
    named: bool,
) -> Node<Msg> {
    let mut meta = Vec::new();
    if let Some(who) = who.filter(|_| !named) {
        meta.push(format!("@{who}"));
    }
    if !size.is_empty() {
        meta.push(size.to_owned());
    }
    let mut t = ui::node("tool")
        .prop("name", style.name(name))
        .prop("title", who.filter(|_| named).map_or(std::borrow::Cow::Borrowed(name), |who| std::borrow::Cow::Owned(format!("@{who} · {name}"))))
        .prop("target", target)
        .prop("targetKind", style.target_kind())
        .prop("meta", meta)
        .prop("status", status);
    if style.writes() {
        t = t.prop("access", "write");
    }
    // "exit 101: error…": the code as tern's exit chip, the rest the note
    let exit = why.strip_prefix("exit ").and_then(|w| {
        let (code, rest) = w.split_once(": ").unwrap_or((w, ""));
        code.parse::<i64>().ok().map(|c| (c, rest))
    });
    let why = match exit {
        Some((code, rest)) => {
            t = t.prop("exit", code);
            rest
        }
        None => why,
    };
    if note && !why.is_empty() {
        t = t.prop("note", why);
    }
    if run > 0 {
        t = t.prop("badges", [serde_json::json!({ "text": format!("+{run}"), "title": format!("{run} earlier call(s) of this run, under Ctrl+F") })]);
    }
    t
}

/// How much of a call's output its card holds: its last lines, so a long
/// output costs the frame no more than this.
pub(super) const OUTPUT: usize = 4 << 10;
/// Only the calls among the last this many entries carry their output:
/// older ones are seldom opened, and every frame copies what it holds.
pub(super) const WITH_OUTPUT: usize = 40;

/// The end of a tool call's output in its entry's detail ("── result ──"),
/// without Bash's "Exit code N" line, from a line start.
pub(crate) fn output(detail: &str) -> &str {
    let Some((_, out)) = detail.split_once("\n\n── result ──\n") else { return "" };
    let out = out.strip_prefix("Exit code ").and_then(|o| o.split_once('\n')).map_or(out, |(_, rest)| rest);
    let out = out.trim_end();
    if out.len() <= OUTPUT {
        return out;
    }
    let tail = &out[out.ceil_char_boundary(out.len() - OUTPUT)..];
    tail.split_once('\n').map_or(tail, |(_, t)| t)
}

/// A TodoWrite's list as tern's checklist, and its head's count ("2/5
/// done"): the member's plan, the item it works on lit.
pub(super) fn todo_view(e: &Entry) -> Option<(String, Node<Msg>)> {
    if tool_line(&e.text).name != "TodoWrite" {
        return None;
    }
    let todos: Vec<serde_json::Value> = input(e)?["todos"].as_array()?.clone();
    let items: Vec<serde_json::Value> = todos
        .iter()
        .enumerate()
        .map(|(k, t)| {
            let status = match t["status"].as_str() {
                Some("completed") => "done",
                Some("in_progress") => "active",
                _ => "pending",
            };
            serde_json::json!({ "id": k.to_string(), "text": t["content"].as_str().unwrap_or_default(), "status": status })
        })
        .collect();
    let done = items.iter().filter(|i| i["status"] == "done").count();
    let list = ui::node("checklist").key("todos").prop("mode", "full").prop("phases", serde_json::json!([{ "id": "todos", "items": items }]));
    Some((format!("{done}/{} done", items.len()), list))
}

/// A call's output in its card: in tern's command block when collab reads
/// it as something, its own view beside the output itself under Raw; else
/// as it came.
pub(super) fn output_node(e: &Entry, out: &str, key: String) -> Node<Msg> {
    let raw = ui::ansi(out.to_owned());
    let Some((lens, native)) = native(e) else { return raw.key(key).into() };
    let cmd = tool_line(&e.text).target;
    ui::node("block").key(key).prop("cmd", cmd).prop("line", cmd).prop("lens", lens).child(native).child(raw.key("raw"))
}

/// A shell command of more than one line (a heredoc, a script) whole, as
/// highlighted code, from the call's input in its detail: the head shows
/// only its first line.
pub(super) fn command_node(e: &Entry) -> Option<Node<Msg>> {
    if !e.text.starts_with("Bash ") {
        return None;
    }
    let input = input(e)?;
    let command = input["command"].as_str()?.trim_end();
    command.contains('\n').then(|| ui::code(command).lang("bash".to_owned()).key("cmd").into())
}

/// A tool call's input, as its detail holds it before the result.
pub(crate) fn input(e: &Entry) -> Option<serde_json::Value> {
    let input = e.detail.split_once("\n\n── result ──\n").map_or(e.detail.as_str(), |(i, _)| i);
    serde_json::from_str(input).ok()
}

/// What collab reads a call's output as, and its view of it: a diff's
/// files, a test run's counts and failed tests, a CI run's jobs, a
/// build's errors and warnings, or a search's matches by file.
fn native(e: &Entry) -> Option<(&'static str, Node<Msg>)> {
    (!e.diffs.is_empty())
        .then(|| ("git diff", diff_view(&e.diffs)))
        .or_else(|| e.tests.as_ref().map(|run| (run.lens, tests_view(run))))
        .or_else(|| e.ci.as_deref().map(|jobs| ("CI", ci_view(jobs))))
        .or_else(|| e.diags.as_deref().map(|d| ("Compiler diagnostics", diags_view(d))))
        .or_else(|| e.matches.as_ref().map(|m| ("Matches", matches_view(m))))
}

/// How many files a search's view shows: the rest are under Raw.
const MATCH_FILES: usize = 12;

/// A search's matches: each file with its count, and its first lines under
/// it, numbered when the output numbered them.
fn matches_view(m: &Matches) -> Node<Msg> {
    let mut native = ui::col().key("native");
    for (k, f) in m.files.iter().take(MATCH_FILES).enumerate() {
        let mut head = vec![ui::span(f.path.clone()).style(ui::Token::Path)];
        if f.count > 0 {
            head.push(ui::span(format!("  {}", f.count)).style(ui::Token::Dim));
        }
        native = native.child(ui::text(head).key(format!("file.{k}")));
        for (j, (n, text)) in f.lines.iter().enumerate() {
            let n = n.map_or(String::new(), |n| format!("{n:>5}  "));
            native = native.child(ui::text(vec![ui::span(n).style(ui::Token::Dim), ui::span(text.clone())]).key(format!("line.{k}.{j}")));
        }
    }
    if let Some(hidden) = m.files.len().checked_sub(MATCH_FILES).filter(|&n| n > 0) {
        native = native.child(ui::text(vec![ui::span(format!("{hidden} more files (Raw shows everything)")).style(ui::Token::Dim)]).key("more"));
    }
    native.into()
}

/// A test run's counts, then each failed test and why.
fn tests_view(run: &crate::app::testrun::TestRun) -> Node<Msg> {
    let tone = |w: &str| match w {
        "failed" | "error" | "errors" | "packages failed" => Tone::Error,
        "passed" | "packages ok" => Tone::Success,
        _ => Tone::Muted,
    };
    let mut counts = ui::row().key("counts").gap(ui::Gap::Xs);
    for (k, (n, w)) in run.counts.iter().enumerate() {
        counts = counts.child(ui::badge(format!("{n} {w}")).key(k.to_string()).tone(tone(w)));
    }
    let mut native = ui::col().key("native").child(counts);
    for (k, (name, why)) in run.failed.iter().enumerate() {
        let mut spans = vec![ui::span(name.clone()).style(ui::Token::Error)];
        if !why.is_empty() {
            spans.push(ui::span(format!("  {why}")).style(ui::Token::Dim));
        }
        native = native.child(ui::text(spans).key(format!("failed.{k}")));
    }
    native.into()
}

/// A diff's files as an edit's: each one's path and size, then its hunks.
fn diff_view(files: &[FileDiff]) -> Node<Msg> {
    let mut view = ui::col().key("native").gap(ui::Gap::Sm);
    for (k, f) in files.iter().enumerate() {
        let mut head = vec![ui::span(f.path.clone()).style(ui::Token::Path)];
        if f.added > 0 {
            head.push(ui::span(format!("  +{}", f.added)).style(ui::Token::Ins));
        }
        if f.removed > 0 {
            head.push(ui::span(format!("  −{}", f.removed)).style(ui::Token::Del));
        }
        let file = ui::col().key(k.to_string()).child(ui::text(head).key("head"));
        view = view.child(file.child(ui::diff().hunks(f.hunks.clone()).path(f.path.clone()).key("diff")));
    }
    view.into()
}

/// How many diagnostics a build's view lists: the rest are in its output.
const DIAGS: usize = 12;

/// A build's diagnostics: how many errors and warnings, then a line each,
/// errors first: its place, code and message.
fn diags_view(diags: &[diags::Diag]) -> Node<Msg> {
    let mut counts = ui::row().key("counts").gap(ui::Gap::Xs);
    for (error, text) in diags::counts(diags) {
        let (key, tone) = if error { ("errors", Tone::Error) } else { ("warnings", Tone::Warning) };
        counts = counts.child(ui::badge(text).key(key).tone(tone));
    }
    let mut native = ui::col().key("native").child(counts);
    for (k, d) in diags.iter().take(DIAGS).enumerate() {
        let token = if d.error { ui::Token::Error } else { ui::Token::Warning };
        let mut spans = vec![ui::span(d.at.clone()).style(ui::Token::Path), ui::span("  ")];
        // the code carries the level's color, or else the message does
        let message = if d.code.is_empty() {
            token
        } else {
            spans.push(ui::span(format!("{} ", d.code)).style(token));
            ui::Token::Muted
        };
        spans.push(ui::span(d.message.clone()).style(message));
        native = native.child(ui::text(spans).key(format!("diag.{k}")));
    }
    if diags.len() > DIAGS {
        native = native.child(ui::text(ui::span(format!("{} more (Raw shows everything)", diags.len() - DIAGS)).style(ui::Token::Dim)).key("more"));
    }
    native.into()
}

/// A CI run's jobs: how many are in each state, then a line a job, its
/// state's mark, name, time and the step it failed at, linked to its page.
fn ci_view(jobs: &[ci::Job]) -> Node<Msg> {
    use ci::State::*;
    let mut counts = ui::row().key("counts").gap(ui::Gap::Xs);
    for (n, state, word) in ci::counts(jobs) {
        let tone = match state {
            Fail => Tone::Error,
            Running => Tone::Info,
            Queued => Tone::Warning,
            Pass => Tone::Success,
            Skipped => Tone::Muted,
        };
        counts = counts.child(ui::badge(format!("{n} {word}")).key(word).tone(tone));
    }
    let mut native = ui::col().key("native").child(counts);
    for (k, j) in jobs.iter().enumerate() {
        let (mark, token) = match j.state {
            Pass => ("✓", ui::Token::Success),
            Fail => ("✗", ui::Token::Error),
            // as its badge: queued is the warning colour
            Running => ("●", ui::Token::Info),
            Queued => ("○", ui::Token::Warning),
            Skipped => ("–", ui::Token::Dim),
        };
        let mut spans = vec![ui::span(format!("{mark} ")).style(token), ui::span(j.name.clone())];
        for s in [&j.took, &j.why].into_iter().filter(|s| !s.is_empty()) {
            spans.push(ui::span(format!("  {s}")).style(ui::Token::Dim));
        }
        let line = ui::text(spans).key(format!("job.{k}"));
        native = native.child(if j.link.is_empty() { line } else { line.href(j.link.clone()) });
    }
    native.into()
}

/// The parts of a tool call's line in the stream: "Bash cargo test  +2 −1
/// · 5.1s → exit 101: error…".
pub(crate) struct ToolLine<'a> {
    pub(crate) name: &'a str,
    pub(crate) target: &'a str,
    pub(crate) size: &'a str,
    pub(crate) why: &'a str,
}

pub(crate) fn tool_line(text: &str) -> ToolLine<'_> {
    let (rest, why) = text.split_once(" → ").unwrap_or((text, ""));
    // the time it took, which tern draws from the numbers
    let rest = match rest.rsplit_once(" · ") {
        Some((r, t)) if t.len() <= 8 && t.ends_with(['s', 'm', 'h']) && t.starts_with(|c: char| c.is_ascii_digit()) => r,
        _ => rest,
    };
    // an edit's count with its signs: "+2 −1", or "−3" when it only removes
    let (rest, size) = match rest.rsplit_once("  +").or_else(|| rest.rsplit_once("  −")) {
        Some((r, _)) => (r, &rest[r.len() + 2..]),
        None => (rest, ""),
    };
    let (name, target) = rest.split_once(' ').unwrap_or((rest, ""));
    ToolLine { name, target, size, why }
}

/// What the head of a call the model still writes says after its target:
/// "42 lines", once its text has any, then "Preparing".
pub(crate) fn prepared(lines: usize) -> impl Iterator<Item = String> {
    let count = match lines {
        0 => None,
        1 => Some("1 line".to_owned()),
        n => Some(format!("{n} lines")),
    };
    count.into_iter().chain(std::iter::once("Preparing".to_owned()))
}

/// A tool call's times as tern takes them, in milliseconds: `at` when it
/// began (on collab's own clock), `age` while it runs, `took` once it ended.
/// tern counts the live timer itself and times a run from them.
pub(super) fn timed(t: Node<Msg>, since: Instant, took: Option<Duration>, state: ToolState) -> Node<Msg> {
    match took {
        Some(d) if state == ToolState::Interrupted => t.prop("took", d.as_millis() as u64),
        Some(d) => t.prop("at", work_at(since)).prop("took", d.as_millis() as u64),
        None if state == ToolState::Running => t.prop("at", work_at(since)).prop("age", since.elapsed().as_millis() as u64),
        None => t,
    }
}

pub(super) fn work_at(since: Instant) -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(Instant::now);
    since.saturating_duration_since(start).as_millis() as u64
}

pub(super) fn tool_status(state: ToolState) -> &'static str {
    match state {
        ToolState::Running => "running",
        ToolState::Ok => "done",
        ToolState::Failed => "error",
        ToolState::Interrupted => "cancelled",
    }
}

/// How many lines of a long edit's diff its card shows folded.
pub(crate) const EDIT_LINES: usize = 10;

/// An edit's diff as tern's hunks: one per "@@ line N", numbered from the
/// first line it shows (the context before N). A change not found in its
/// file is one hunk without numbers.
pub(crate) fn diff_hunks(diff: &[(Mark, String)]) -> Vec<ui::Hunk> {
    let mut hunks: Vec<ui::Hunk> = Vec::new();
    // the lines the hunks so far added less those they took out: a
    // MultiEdit's later hunk starts that much further on its new side
    let mut shift: i64 = 0;
    for (i, (m, l)) in diff.iter().enumerate() {
        let pre = match m {
            Mark::At => {
                let n = l.strip_prefix("@@ line ").and_then(|n| n.parse::<u64>().ok()).unwrap_or(1);
                let before = diff[i + 1..].iter().take_while(|(m, _)| *m == Mark::Same).count() as u64;
                let start = n.saturating_sub(before).max(1);
                let new_start = start.saturating_add_signed(shift).max(1);
                hunks.push(ui::Hunk { old_start: Some(start), new_start: Some(new_start), lines: Vec::new() });
                continue;
            }
            Mark::Same => ' ',
            Mark::Del => {
                shift -= 1;
                '-'
            }
            Mark::Add => {
                shift += 1;
                '+'
            }
        };
        if hunks.is_empty() {
            hunks.push(ui::Hunk::default());
        }
        let h = hunks.last_mut().expect("one pushed");
        let mut line = String::with_capacity(l.len() + 1);
        line.push(pre);
        line.push_str(l);
        h.lines.push(line);
    }
    hunks
}

/// The Context sheet's rows: what fills the window as one stacked bar (the
/// free space its track, the buffer kept for a compaction hatched), then a
/// row per category with its tokens and share.
/// What a member's process said of itself as it started: "model · v2.1 ·
/// mode" and a badge for each MCP server, in its status's tone.
pub(super) fn session_row(n: &crate::runtime::member::Init, show_model: bool) -> Node<Msg> {
    let what: Vec<String> =
        show_model.then(|| n.model.clone()).into_iter().chain([format!("v{}", n.version), n.mode.clone()]).filter(|s| !s.is_empty() && s != "v").collect();
    let mut row = ui::row().key("servers").gap(ui::Gap::Xs).prop("wrap", true);
    for (k, (name, status)) in n.servers.iter().enumerate() {
        let tone = match status.as_str() {
            "connected" => Tone::Success,
            "failed" => Tone::Error,
            _ => Tone::Warning,
        };
        let text = if status == "connected" { name.clone() } else { format!("{name} {status}") };
        row = row.child(ui::badge(text).key(k.to_string()).tone(tone));
    }
    let what = ui::text(ui::span(what.join(" · ")).style(ui::Token::Dim)).key("what");
    ui::col().key("session").gap(ui::Gap::Xs).child(what).child(row).into()
}

pub(super) fn context_rows(u: &crate::app::Usage) -> Vec<Node<Msg>> {
    let k = crate::app::k;
    // a category of 1% or more its own tone, the same in the bar and on its
    // row; the small ones one quiet tone, the buffer quiet and hatched; the
    // free space is the bar's track
    const TONES: [&str; 5] = ["accent", "success", "warning", "error", "user"];
    let mut large = 0;
    let tones: Vec<Option<&str>> = u
        .rows
        .iter()
        .map(|(c, _, share)| match c.as_str() {
            "Free space" => None,
            "Autocompact buffer" => Some("muted"),
            _ if *share < 1.0 => Some("muted"),
            _ => {
                large += 1;
                Some(TONES[(large - 1) % TONES.len()])
            }
        })
        .collect();
    let parts: Vec<ui::Part> = u
        .rows
        .iter()
        .enumerate()
        .filter_map(|(n, (c, _, share))| {
            let token = tones[n]?;
            Some(ui::Part { value: share / 100.0, token: Some(token.to_owned()), label: Some(c.clone()), hatch: (c == "Autocompact buffer").then_some(true) })
        })
        .collect();
    let (size, model, cache) = u.heading();
    let mut meter = ui::meter().key("meter").parts(parts).style(ui::MeterStyle::Bar).label(size);
    if !model.is_empty() {
        meter = meter.total(model.to_owned());
    }
    let rows: Vec<Node<Msg>> = u
        .rows
        .iter()
        .enumerate()
        .map(|(n, (c, tokens, share))| {
            let dot = ui::span("● ").style(tones[n].unwrap_or("muted"));
            ui::item(vec![dot, ui::span(c.clone())]).key(n).value(format!("{} · {share}%", k(*tokens))).into()
        })
        .collect();
    // one column: the bar over its rows, not spread down the sheet
    let head: Node<Msg> = match cache {
        Some(cache) => {
            ui::col().key("heading").gap(ui::Gap::Xs).child(meter).child(ui::text(ui::span(cache).style(ui::Token::Dim)).key("request-cache")).into()
        }
        None => meter.into(),
    };
    vec![ui::col().key("usage").gap("md").child(head).child(ui::list().key("rows").children(rows)).into()]
}
