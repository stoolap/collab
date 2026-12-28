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

//! The terminal screen's cards, drawn as tern's are: what each holds
//! comes from the same entry and the same helpers, in cells.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use tern_sdk::ui::Token;

use super::history::{CommandUse, USES_TOPIC};
use super::tsp::{
    EDIT_LINES, Msg, ToolLine, closing, diff_hunks, done_task, input, loud, measure, notice_note, notice_parts, output, prepared, presence, receipt_tone,
    shot_of, thought_head, tool_line,
};
use super::{App, Entry, Kind, Mark, TURN_ENDED, ToolState, cut, elapsed, took};
use crate::runtime::member::sign_in::Provider;

/// How many of a call's last output lines an opened card shows; Enter
/// opens the whole.
const OUT_LINES: usize = 20;

impl App {
    /// A tool call as tern's card: its head (state, name, what it ran on,
    /// size, time, exit and why, a fold mark), then what its card holds:
    /// a member's todo list, an edit's numbered lines (folded past
    /// EDIT_LINES), a subagent's steps, and once opened (a click on the
    /// head) its whole command and its output's last lines; a failure
    /// shows its last 3 lines folded too.
    #[cfg(test)]
    pub(crate) fn tool_lines(&self, i: usize, e: &Entry, state: ToolState, selected: bool, who_w: usize, body_w: usize) -> Vec<Line<'static>> {
        self.tool_lines_mapped(i, e, state, selected, (who_w, body_w), |_, _, _| {})
    }

    pub(super) fn tool_lines_mapped(
        &self,
        i: usize,
        e: &Entry,
        state: ToolState,
        selected: bool,
        (who_w, body_w): (usize, usize),
        mut row_start: impl FnMut(usize, crate::text::LineBreak, usize),
    ) -> Vec<Line<'static>> {
        use crate::text::LineBreak::Hard;
        let dim = Style::default().fg(Color::DarkGray);
        let open = self.opened.contains(&i);
        let ToolLine { name, target, size, why } = tool_line(&e.text);
        let lang = crate::text::syntax::lang(target);
        let out = output(&e.detail);
        // a failure's last lines show in its body: its head does not say
        // the error again
        let tail = state == ToolState::Failed && e.diff.is_empty() && !out.is_empty();
        let (mark, mark_style) = state_mark(state);
        // the edit's head names the line it starts at: "lib.rs:5"; a Write's
        // whole file starts at 1, so not it
        let target = match e.diff.first() {
            Some((Mark::At, at)) if !matches!(name, "Write" | "write_file") => {
                at.strip_prefix("@@ line ").map_or(target.to_owned(), |n| format!("{target}:{n}"))
            }
            _ => target.to_owned(),
        };
        let target_style = match name {
            "Bash" | "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "Grep" | "Glob" => Style::default().fg(Color::Cyan),
            _ => Style::default().fg(Color::Gray),
        };
        // what the head says after its target: a todo list's count, a
        // subagent's type and what it does or found, a search's matches,
        // else why it failed
        let todos = (name == "TodoWrite").then(|| todo_items(e)).flatten();
        let mut meta = Vec::new();
        if !size.is_empty() {
            meta.push(Span::styled(format!("  {size}"), dim));
        }
        if let Some(lines) = e.preparing.filter(|_| state == ToolState::Running) {
            meta.extend(prepared(lines).map(|m| Span::styled(format!(" · {m}"), dim)));
        }
        let time = match e.took {
            Some(d) => took(d),
            None if state == ToolState::Running => Some(elapsed(e.since.elapsed())),
            None => None,
        };
        if let Some(t) = time {
            meta.push(Span::styled(format!(" · {t}"), dim));
        }
        let (exit, why) = match why.strip_prefix("exit ").and_then(|w| {
            let (code, rest) = w.split_once(": ").unwrap_or((w, ""));
            code.parse::<i64>().ok().map(|c| (c, rest))
        }) {
            Some((code, rest)) => (Some(code), rest),
            None => (None, why),
        };
        if let Some(code) = exit {
            meta.push(Span::raw(" "));
            meta.push(Span::styled(format!(" exit {code} "), Style::default().fg(Color::Black).bg(Color::Red)));
        }
        let note = if let Some(items) = &todos {
            let done = items.iter().filter(|(s, _)| *s == "done").count();
            format!("{done}/{} done", items.len())
        } else if let Some((kind, doing)) = &e.sub {
            let said = match state {
                ToolState::Running => doing.as_str(),
                _ => out.lines().find(|l| !l.trim().is_empty()).unwrap_or_default(),
            };
            [kind.as_str(), said].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
        } else if let Some(m) = &e.matches {
            m.summary()
        } else if !tail {
            why.to_owned()
        } else {
            String::new()
        };
        // the note is cut once the target has its room, below
        let note_at = meta.len();
        if !note.is_empty() {
            let style = if state == ToolState::Failed { Style::default().fg(Color::Red) } else { Style::default().fg(Color::Gray) };
            meta.push(Span::styled(String::new(), style));
        }
        let foldable = e.diff.is_empty() && (!out.is_empty() || multi_line(e).is_some()) && todos.is_none();
        if foldable {
            meta.push(Span::styled(if open || shows_failure(e, state) { "  ▾" } else { "  ▸" }, dim));
        }
        if e.run > 0 {
            meta.push(Span::styled(format!("  +{}", e.run), dim));
        }
        let head_style = if selected { Style::default().add_modifier(Modifier::REVERSED) } else { dim };
        let who_style = if selected { head_style } else { Style::default().fg(super::name_color(&e.who)).add_modifier(Modifier::BOLD) };
        // the head fits its line: the note (a subagent's report, why a call
        // failed) gives way to the target, taking a third of the room at most
        let fixed: usize = name.chars().count() + 1 + meta.iter().map(|s| s.width()).sum::<usize>();
        let room = body_w.saturating_sub(fixed + 1);
        let note_w = if note.is_empty() { 0 } else { note.chars().count() + 2 };
        let target = cut(&target, room.saturating_sub(note_w.min(room / 3)).max(8));
        if !note.is_empty() {
            let left = room.saturating_sub(target.chars().count() + 2);
            meta[note_at].content = if left >= 4 { format!("  {}", cut(&note, left.saturating_sub(1))) } else { String::new() }.into();
        }
        let mut head = vec![
            Span::styled(format!("{} ", e.at), head_style),
            Span::styled(format!("{:<who_w$}", e.who), who_style),
            Span::styled(format!(" {mark} "), mark_style),
            Span::styled(name.to_owned(), Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(" "),
            Span::styled(target, target_style),
        ];
        head.extend(meta);
        let left = 6 + who_w + 3;
        row_start(0, Hard, left);
        let mut lines = vec![Line::from(head)];
        let indent = " ".repeat(left);
        let body = |l: Vec<Span<'static>>| Line::from([vec![Span::raw(indent.clone())], l].concat());
        if let Some(code) = e.live_code.as_ref().filter(|c| !c.text.is_empty()) {
            for row in code.rows(body_w, lang, self.light) {
                let label = row.first().map_or(0, Span::width);
                let sign = if code.diff.is_some() { row.get(1).map_or(0, Span::width) } else { 0 };
                row_start(lines.len(), Hard, left + label + sign);
                lines.push(body(row));
            }
            return lines;
        }
        // a member's plan, as a checklist: its items, not its output
        if let Some(items) = todos {
            for (status, text) in items {
                let (m, style) = match status {
                    "done" => ("✓", Style::default().fg(Color::Green)),
                    "active" => ("◐", Style::default().fg(Color::Yellow)),
                    _ => ("○", Style::default().fg(Color::Gray)),
                };
                row_start(lines.len(), Hard, left + 2);
                lines.push(body(vec![Span::styled(format!("{m} "), style), Span::raw(cut(&text, body_w.saturating_sub(2)))]));
            }
            return lines;
        }
        // a subagent's steps, in its sheet
        if e.sub.is_some() && !e.call.is_empty() {
            let steps = self.entries.iter().filter(|s| s.under == e.call).count();
            if steps > 0 {
                lines.push(body(vec![Span::styled(if steps == 1 { "1 step".to_owned() } else { format!("{steps} steps") }, dim)]));
            }
        }
        // an edit's lines, numbered as in its file; a long one folded
        if !e.diff.is_empty() {
            let (rows, all) = edit_lines(&e.diff, body_w, lang, if open { usize::MAX } else { EDIT_LINES }, false, self.light);
            let shown = rows.len();
            for mut line in rows {
                row_start(lines.len(), Hard, left + line.spans.iter().take(2).map(Span::width).sum::<usize>());
                line.spans.insert(0, Span::raw(indent.clone()));
                lines.push(line);
            }
            if all > shown {
                lines.push(body(vec![Span::styled(format!("… {} more lines: a click on the head opens them", all - shown), dim)]));
            }
            return lines;
        }
        if open || shows_failure(e, state) {
            if let Some(command) = multi_line(e) {
                let start = lines.len();
                let rows = super::render::wrap_mapped(&command, body_w, |row, join| row_start(start + row, join, left));
                lines.extend(rows.into_iter().map(|l| body(vec![Span::styled(l, Style::default().fg(Color::Cyan))])));
            }
            // what collab reads the output as, as tern's view of it; else its last lines
            if let Some(view) = native_lines(e, body_w, self.light) {
                for line in view {
                    row_start(lines.len(), Hard, left);
                    lines.push(body(line));
                }
            } else {
                let all: Vec<&str> = out.lines().collect();
                let from = all.len().saturating_sub(OUT_LINES);
                if from > 0 {
                    lines.push(body(vec![Span::styled(format!("… {from} earlier lines: Enter opens all"), dim)]));
                }
                for line in &all[from..] {
                    row_start(lines.len(), Hard, left);
                    lines.push(body(vec![Span::styled(cut(line, body_w), Style::default().fg(Color::Gray))]));
                }
            }
        } else if tail {
            let all: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
            let red = Style::default().fg(Color::Red).add_modifier(Modifier::DIM);
            for line in &all[all.len().saturating_sub(3)..] {
                row_start(lines.len(), Hard, left);
                lines.push(body(vec![Span::styled(cut(line, body_w), red)]));
            }
        }
        lines
    }
}

/// A button in an entry's lines: its row in them, where it starts, how
/// wide, and what its click sends, as tern's.
pub(crate) type Button = (usize, u16, u16, Msg);

impl App {
    /// The entries tern draws as more than a line of text, as it does: a
    /// notice that moves the work as a card in its tone, a turn's receipt,
    /// a compaction or restart as a rule across the stream, a release's
    /// notes, the usage limit's gauge, a failed turn with Retry, closing
    /// closing notes, a post to the person marked
    /// "for you" while unread and a plan's Review. None for the rest.
    pub(crate) fn special_lines(&self, i: usize, e: &Entry, selected: bool, who_w: usize, body_w: usize) -> Option<(Vec<Line<'static>>, Vec<Button>)> {
        let dim = Style::default().fg(Color::DarkGray);
        let indent = 6 + who_w + 3;
        let pad = || Span::raw(" ".repeat(indent));
        let open = self.opened.contains(&i);
        let head = |mark: &str, style: Style| -> Vec<Span<'static>> {
            let head_style = if selected { Style::default().add_modifier(Modifier::REVERSED) } else { dim };
            let who_style = if selected { head_style } else { Style::default().fg(super::name_color(&e.who)).add_modifier(Modifier::BOLD) };
            vec![
                Span::styled(format!("{} ", e.at), head_style),
                Span::styled(format!("{:<who_w$}", e.who), who_style),
                Span::styled(format!(" {mark} "), style),
            ]
        };
        let button = |line: &Line, label: &str, m: Msg, row: usize| -> (Span<'static>, Button) {
            let x = line.width() as u16 + 2;
            let span = Span::styled(format!(" {label} "), Style::default().fg(Color::Cyan).add_modifier(Modifier::REVERSED));
            (span, (row, x, label.chars().count() as u16 + 2, m))
        };
        let md = |text: &str, style: Style| -> Vec<Line<'static>> {
            super::md::render(text, body_w, style).into_iter().map(|l| Line::from([vec![pad()], l].concat())).collect()
        };
        let mut lines = Vec::new();
        let mut buttons = Vec::new();
        match &e.kind {
            Kind::Notice => {
                let tone = loud(e)?;
                let color = match tone {
                    Token::Success => Color::Green,
                    Token::Warning => Color::Yellow,
                    _ => Color::Cyan,
                };
                let (said, title, _) = notice_parts(&e.text);
                let mut first = head("◆", Style::default().fg(color));
                first.push(Span::styled(said.to_owned(), Style::default().fg(color).add_modifier(Modifier::BOLD)));
                lines.push(Line::from(first));
                if !title.is_empty() {
                    lines.push(Line::from(vec![pad(), Span::styled(cut(title, body_w), dim)]));
                }
                // its receipt ("· 14m · $1.20") is a fact, dim on its own
                // line, not the note
                let note = notice_note(&e.text);
                let mut note: Vec<&str> = note.lines().collect();
                let fact = |l: &str| l.starts_with("· ") && l.contains(" · $");
                let keep = note.iter().rposition(|l| !fact(l)).map_or(0, |n| n + 1);
                let facts = note.split_off(keep);
                let note = note.join("\n");
                let mut body = md(note.trim(), Style::default());
                // past three lines it folds, as tern's card; a click on its head opens it
                if body.len() > 3 {
                    buttons.push((0, 0, u16::MAX, Msg::Unfold(i, !open)));
                    if !open {
                        let more = body.len() - 3;
                        body.truncate(3);
                        body.push(Line::from(vec![pad(), Span::styled(format!("… {more} more lines: a click on the head opens them"), dim)]));
                    }
                }
                lines.extend(body);
                if !facts.is_empty() {
                    let facts: Vec<&str> = facts.iter().map(|f| f.strip_prefix("· ").unwrap_or(f)).collect();
                    lines.push(Line::from(vec![pad(), Span::styled(cut(&facts.join(" · "), body_w), dim)]));
                }
                lines.extend(self.receipt_lines(e, body_w).into_iter().map(|r| Line::from([vec![pad()], r].concat())));
                // what the change did, measured, before the review
                lines.extend(self.metric_lines(e, body_w).into_iter().map(|m| Line::from([vec![pad()], m].concat())));
                // a done's png: tern shows it; a terminal says where it is
                if let Some(path) = shot_of(e) {
                    lines.push(Line::from(vec![pad(), Span::styled(format!("screenshot: {path}"), dim)]));
                }
                // a done still in review: what it changes, then its Diff,
                // Approve and Send back, as tern's card
                if let Some(review) = self.review_of(e) {
                    let (id, stat) = (review.id, &review.stat);
                    let stat = if stat.is_empty() { String::new() } else { format!("{stat} ·") };
                    let mut line = Line::from(vec![pad(), Span::styled(stat, dim)]);
                    for (label, m) in [("Diff", Msg::Diff(id)), ("Approve", Msg::Review(id, "ok".into())), ("Send back", Msg::Review(id, "back".into()))] {
                        let (span, b) = button(&line, label, m, lines.len());
                        line.spans.push(Span::raw("  "));
                        line.spans.push(span);
                        buttons.push(b);
                    }
                    lines.push(line);
                    if self.in_root(e) {
                        lines.push(Line::from(vec![pad(), Span::styled(cut(super::tsp::IN_ROOT, body_w), dim)]));
                    }
                }
            }
            Kind::Info if e.topic == "compacted" || e.topic == "restarted" => {
                // a labeled rule across the stream, where what came before ends
                let label = format!(" {} · {} ", e.text, e.at);
                let side = (indent + body_w).saturating_sub(label.chars().count()) / 2;
                let rule = format!("{}{label}{}", "─".repeat(side), "─".repeat(side));
                lines.push(Line::styled(rule, dim));
            }
            Kind::Info if e.topic.starts_with("receipt") => {
                let (verb, color) = match e.topic.strip_prefix("receipt ") {
                    Some("stopped") => ("stopped", Color::Yellow),
                    Some("failed") => ("failed", Color::Red),
                    _ => (TURN_ENDED, Color::Green),
                };
                let (numbers, changed) = e.detail.split_once('\n').unwrap_or((&e.detail, ""));
                let mut first = head("●", Style::default().fg(color));
                first.push(Span::styled(format!("@{} ", e.who), Style::default().add_modifier(Modifier::BOLD)));
                first.push(Span::styled(verb, Style::default().fg(color)));
                first.push(Span::styled(format!("  {numbers}"), dim));
                lines.push(Line::from(first));
                if !changed.is_empty() {
                    lines.push(Line::from(vec![pad(), Span::styled(cut(changed, body_w), Style::default().fg(Color::Gray))]));
                }
            }
            Kind::Info if e.topic == "update" || e.topic == "news" => {
                // collab's own release: an icon, the head in bold, its notes under it
                let (said, rest) = e.text.split_once(" · ").unwrap_or((&e.text, ""));
                let mut first = head(if e.topic == "update" { "↓" } else { "✦" }, Style::default().fg(Color::Cyan));
                first.push(Span::styled(said.to_owned(), Style::default().add_modifier(Modifier::BOLD)));
                if !rest.is_empty() {
                    first.push(Span::raw(format!(" · {rest}")));
                }
                lines.push(Line::from(first));
                if !e.detail.is_empty() {
                    lines.extend(md(&e.detail, Style::default()));
                }
            }
            Kind::Info if matches!(e.topic.as_str(), "recap" | "command-recap") => {
                // omp's idle recap: "※ recap: …", dim and italic
                let style = dim.add_modifier(Modifier::ITALIC);
                for (n, part) in super::wrap(&format!("recap: {}", e.text), body_w).into_iter().enumerate() {
                    let mut line = if n == 0 { head("※", style) } else { vec![pad()] };
                    line.push(Span::styled(part, style));
                    lines.push(Line::from(line));
                }
            }
            Kind::Info if e.topic == "limit" => {
                // the usage limit past its warning: a gauge, yellow, red once reached
                let (said, rest) = e.text.split_once(" · ").unwrap_or((&e.text, ""));
                let (used, status) = e.detail.split_once(' ').unwrap_or((&e.detail, ""));
                let used: f64 = used.parse().unwrap_or(0.0);
                let color = if status == "rejected" || used >= 0.9 {
                    Color::Red
                } else if used >= 0.75 {
                    Color::Yellow
                } else {
                    Color::Cyan
                };
                let mut first = head("◔", Style::default().fg(color));
                first.push(Span::styled(said.to_owned(), Style::default().add_modifier(Modifier::BOLD)));
                first.push(Span::styled(format!(" · {rest}"), dim));
                lines.push(Line::from(first));
                lines.push(Line::from(vec![pad(), Span::styled(gauge(used, 24), Style::default().fg(color)), Span::raw(format!(" {:.0}%", used * 100.0))]));
            }
            Kind::Info if e.topic == "spawn models" => {
                lines.push(Line::from(vec![pad(), Span::raw(e.text.clone())]));
                // the sign-ins needed when it was said
                for provider in e.detail.split(' ').filter_map(Provider::named) {
                    let mut line = Line::from(pad());
                    let (label, hit) = button(&line, provider.button(), Msg::SignIn(provider), lines.len());
                    line.spans.push(label);
                    lines.push(line);
                    buttons.push(hit);
                }
            }
            Kind::Info if matches!(e.topic.as_str(), "failed" | "retried" | "btw failed" | "btw retried" | "report failed") => {
                // why, in red, and Retry, which tells it to go on; once retried, said so
                let mut first = head("✗", Style::default().fg(Color::Red));
                let said = e.failure_head();
                let at = e.text.split_once("; collab retries at ").filter(|_| e.topic == "failed").map(|(_, at)| format!(" · retries at {at}"));
                // why gives way, so Retry stays on the line
                let sign_in = (e.topic == "failed").then(|| Provider::in_error(&e.detail)).flatten();
                let room = body_w.saturating_sub(said.chars().count() + at.as_ref().map_or(0, |a| a.chars().count()) + 12);
                first.push(Span::styled(said, Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)));
                first.push(Span::styled(format!(" · {}", cut(&e.detail, room.saturating_sub(1))), dim));
                if let Some(at) = at {
                    first.push(Span::styled(at, Style::default().fg(Color::Cyan)));
                }
                let mut line = Line::from(first);
                if e.topic.ends_with("failed") {
                    let (span, b) = button(&line, "Retry", Msg::Retry(i), 0);
                    line.spans.push(Span::raw("  "));
                    line.spans.push(span);
                    buttons.push(b);
                } else {
                    line.spans.push(Span::styled("  retried", dim));
                }
                lines.push(line);
                if let Some(provider) = sign_in {
                    let mut line = Line::from(pad());
                    let (label, hit) = button(&line, provider.button(), Msg::SignIn(provider), lines.len());
                    line.spans.push(label);
                    lines.push(line);
                    buttons.push(hit);
                }
                // the plan's usage page, whole on its own line: the cut
                // reason above hides it
                if let Some((label, url)) = Provider::ALL.into_iter().map(|p| p.manage_usage()).find(|(_, url)| e.detail.contains(url)) {
                    let mut usage = vec![pad()];
                    usage.push(Span::styled(format!("{label}: "), dim));
                    usage.push(Span::styled(url, Style::default().fg(Color::Cyan)));
                    lines.push(Line::from(usage));
                }
            }
            Kind::Info if e.topic == USES_TOPIC => {
                let report = CommandUse::from_entry(e)?;
                let strong = Style::default().add_modifier(Modifier::BOLD);
                let mut first = head("ℹ", dim);
                first.push(Span::styled("Command use", strong));
                lines.push(Line::from(first));
                let row = |mut spans: Vec<Span<'static>>| {
                    spans.splice(..0, [pad(), Span::styled("│ ", dim)]);
                    Line::from(spans)
                };
                let w = body_w.saturating_sub(2);
                let text = |text: &str, style| row(vec![Span::styled(cut(text, w), style)]);
                let wrap = |text: String| super::render::wrap(&text, w.max(1)).into_iter().map(|line| row(vec![Span::styled(line, dim)]));
                lines.push(text("Kept on this machine only", dim));
                lines.push(text("Used", strong));
                if report.used.is_empty() {
                    lines.push(text("No command used yet", dim));
                }
                let digits = report.count_width();
                let room = w.saturating_sub(digits + 2);
                let names = report.ranked().iter().map(|(name, _)| name.width()).max().unwrap_or(0).min(room.div_ceil(2));
                let bar = room.saturating_sub(names).min(20);
                for (name, n) in report.ranked() {
                    let name = cut(name, names);
                    let filled = (report.share(*n) * bar as f64).round() as usize;
                    lines.push(row(vec![
                        Span::raw(format!("{name}{} ", " ".repeat(names.saturating_sub(name.width())))),
                        Span::styled("▄".repeat(filled), Style::default().fg(Color::Cyan)),
                        Span::styled("▄".repeat(bar - filled), dim),
                        Span::raw(format!(" {n:>digits$}")),
                    ]));
                }
                if report.used.len() > CommandUse::RANKED {
                    lines.extend(wrap(report.used[CommandUse::RANKED..].iter().map(|(name, n)| format!("[{name} {n}]")).collect::<Vec<_>>().join(" ")));
                }
                lines.push(text(&format!("Never used ({})", report.never.len()), strong));
                lines.extend(wrap(report.never.iter().map(|name| format!("[{name}]")).collect::<Vec<_>>().join(" ")));
            }
            Kind::Text if e.fold => {
                if super::md::inline_fits(&e.text, super::CLOSING_NOTE_WIDTH) {
                    let style = dim.add_modifier(Modifier::ITALIC);
                    lines = md(&e.text, style);
                    if let Some(first) = lines.first_mut() {
                        first.spans.splice(..1, head("·", style));
                    }
                } else {
                    let mut first = head(" ", Style::default());
                    first.push(Span::styled(if open { "Closing note ▾" } else { "Closing note ▸" }, dim));
                    lines.push(Line::from(first));
                    let mut body = md(&e.text, Style::default().fg(Color::Gray));
                    if !open {
                        body.truncate(2);
                    }
                    lines.extend(body);
                    buttons.push((0, 0, u16::MAX, Msg::Unfold(i, !open)));
                }
            }
            _ => return None,
        }
        Some((lines, buttons))
    }

    /// What a post's lines gain as tern's: "for you" on its head while
    /// the person has not read it (at its last line's end when the head is
    /// full, or on a line of its own), Review under a plan.
    pub(super) fn post_extras(&self, i: usize, e: &Entry, lines: &mut Vec<Line<'static>>, body_w: usize) -> (Option<Line<'static>>, Vec<Button>) {
        let Kind::Post { to_me } = e.kind else { return (None, Vec::new()) };
        if to_me && self.unread.contains(&i) && !lines.is_empty() {
            let tag = Span::styled("  for you", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD));
            let indent: usize = lines[0].spans.iter().take(3).map(|s| s.width()).sum();
            let fits = |l: &Line| l.width() + tag.width() <= indent + body_w;
            if fits(&lines[0]) {
                lines[0].spans.push(tag);
            } else if lines.len() > 1 && fits(&lines[lines.len() - 1]) {
                lines.last_mut().unwrap().spans.push(tag);
            } else {
                // under it, behind the bar down the post
                lines.push(Line::from(vec![
                    Span::raw(" ".repeat(indent.saturating_sub(2))),
                    Span::styled("▌", Style::default().fg(Color::Yellow)),
                    Span::styled(" for you", tag.style),
                ]));
            }
        }
        // a plan, or the notice that it waits for the person
        if let Some(p) = self.plan_review_at(i) {
            let indent = lines.first().map_or(0, |l| l.spans.iter().take(3).map(|s| s.width()).sum());
            let label = " Review ";
            let replacement = self.closed_plan(self.entries[p].post).map(|text| format!("  {text}"));
            let hint = replacement
                .as_deref()
                .unwrap_or_else(|| if self.plan_waiting(p) { "  approve it, or send it back and say why" } else { "  add notes to the plan" });
            let line = Line::from(vec![
                Span::raw(" ".repeat(indent)),
                Span::styled(label, Style::default().fg(Color::Cyan).add_modifier(Modifier::REVERSED)),
                Span::styled(cut(hint, body_w.saturating_sub(label.len())), Style::default().fg(Color::DarkGray)),
            ]);
            return (Some(line), vec![(lines.len(), indent as u16, label.len() as u16, Msg::Plan(p))]);
        }
        (None, Vec::new())
    }
}

impl App {
    /// A member's run of tool calls, the latest at `i`, as tern's trace:
    /// one line, "@who · N tool calls · the last", that a click opens into
    /// a line per call, each with its state, time and what it found (a
    /// test or CI run's counts, a diff's size, a build's errors, a
    /// search's matches) or why it failed.
    pub(crate) fn run_lines(&self, i: usize, e: &Entry, state: ToolState, selected: bool, who_w: usize, body_w: usize) -> Vec<Line<'static>> {
        let dim = Style::default().fg(Color::DarkGray);
        let mut calls: Vec<usize> =
            (0..i).rev().filter(|&j| self.entries[j].agent == e.agent && matches!(self.entries[j].kind, Kind::Tool(_))).take(e.run).collect();
        calls.reverse();
        calls.push(i);
        let open = self.opened.contains(&i);
        let last = tool_line(&e.text);
        let head_style = if selected { Style::default().add_modifier(Modifier::REVERSED) } else { dim };
        let who_style = if selected { head_style } else { Style::default().fg(super::name_color(&e.who)).add_modifier(Modifier::BOLD) };
        // a run that goes on says how many of its calls ended
        let running = calls.iter().filter(|&&j| self.entries[j].kind == Kind::Tool(ToolState::Running)).count();
        let done = if running > 0 { format!("{} of {} done · ", calls.len() - running, calls.len()) } else { String::new() };
        let summary = format!("@{} · {} tool calls · {done}{} ", e.who, calls.len(), last.name);
        let room = body_w.saturating_sub(summary.chars().count() + 3);
        let mut lines = vec![Line::from(vec![
            Span::styled(format!("{} ", e.at), head_style),
            Span::styled(format!("{:<who_w$}", e.who), who_style),
            Span::styled(format!(" {} ", state_mark(state).0), state_mark(state).1),
            Span::styled(summary, Style::default().fg(Color::Gray)),
            Span::styled(cut(last.target, room.max(8)), Style::default().fg(Color::Cyan)),
            Span::styled(if open { "  ▾" } else { "  ▸" }, dim),
        ])];
        if !open {
            return lines;
        }
        let indent = " ".repeat(6 + who_w + 3);
        for &j in &calls {
            let c = &self.entries[j];
            let Kind::Tool(s) = c.kind else { continue };
            let l = tool_line(&c.text);
            let time = match c.took {
                Some(d) => took(d),
                None if s == ToolState::Running => Some(elapsed(c.since.elapsed())),
                None => None,
            };
            // a test or CI run's counts say more than its exit code
            let detail = if let Some(run) = &c.tests {
                run.summary()
            } else if !c.diffs.is_empty() {
                super::gitdiff::summary(&c.diffs)
            } else if let Some(jobs) = &c.ci {
                super::ci::summary(jobs)
            } else if let Some(d) = &c.diags {
                super::diags::summary(d)
            } else if let Some(m) = &c.matches {
                m.summary()
            } else {
                l.why.to_owned()
            };
            let (mark, style) = state_mark(s);
            let mut spans = vec![Span::raw(indent.clone()), Span::styled(format!("{mark} "), style), Span::raw(format!("{} ", l.name))];
            let fixed = l.name.chars().count() + 3 + time.as_ref().map_or(0, |t| t.chars().count() + 3) + detail.chars().count().min(40) + 2;
            spans.push(Span::styled(cut(l.target, body_w.saturating_sub(fixed).max(8)), Style::default().fg(Color::Cyan)));
            if let Some(t) = time {
                spans.push(Span::styled(format!(" · {t}"), dim));
            }
            if !detail.is_empty() {
                let style = if s == ToolState::Failed { Style::default().fg(Color::Red) } else { Style::default().fg(Color::Gray) };
                spans.push(Span::styled(format!("  {}", cut(&detail, 40)), style));
            }
            lines.push(Line::from(spans));
        }
        lines
    }
}

impl App {
    /// A run of collab's quiet notices as tern's rail: a line each, its
    /// head and the task's title cut to the line, a dot of its state (done
    /// for what went through, pending for what waits on someone until a
    /// later notice answers it); joins and leaves next to each other one
    /// line. A line with a note opens to it on a click.
    pub(super) fn rail_lines(
        &self,
        run: &[usize],
        selected: Option<usize>,
        who_w: usize,
        body_w: usize,
        mut row_start: impl FnMut(usize, crate::text::LineBreak, usize),
    ) -> (Vec<Line<'static>>, Vec<Button>) {
        use crate::text::LineBreak;
        let left = 6 + who_w + 3 + 2;
        let dim = Style::default().fg(Color::DarkGray);
        let first = &self.entries[run[0]];
        let rail = |n: usize, at: Option<usize>| -> Vec<Span<'static>> {
            let style = if at.is_some() && at == selected { Style::default().add_modifier(Modifier::REVERSED) } else { dim };
            let time = if n == 0 { format!("{} {:<who_w$}", first.at, first.who) } else { " ".repeat(6 + who_w) };
            vec![Span::styled(time, style), Span::styled(" ┊ ", dim)]
        };
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut buttons = Vec::new();
        let mut crowd: Vec<(&str, Vec<&str>)> = Vec::new();
        let mut crowd_at = 0;
        let said = |crowd: &[(&str, Vec<&str>)]| crowd.iter().map(|(verb, who)| format!("{} {verb}", who.join(", "))).collect::<Vec<_>>().join("; ");
        let flush = |crowd: &mut Vec<(&str, Vec<&str>)>, lines: &mut Vec<Line<'static>>, at: usize, start: &mut dyn FnMut(usize, LineBreak, usize)| {
            if !crowd.is_empty() {
                start(lines.len(), LineBreak::Hard, left);
                let mut l = rail(lines.len(), Some(at));
                l.push(Span::styled(format!("· {}", cut(&said(crowd), body_w.saturating_sub(2))), dim));
                lines.push(Line::from(l));
                crowd.clear();
            }
        };
        for &i in run {
            let e = &self.entries[i];
            if let Some((who, verb)) = presence(e) {
                if crowd.is_empty() {
                    crowd_at = i;
                }
                match crowd.last_mut() {
                    Some((v, names)) if *v == verb => names.push(who),
                    _ => crowd.push((verb, vec![who])),
                }
                continue;
            }
            flush(&mut crowd, &mut lines, crowd_at, &mut row_start);
            // the head and the task's title; a quiet one as it is
            let (head, title, _) = notice_parts(&e.text);
            let tone = loud(e);
            let note = if tone.is_none() { String::new() } else { notice_note(&e.text) };
            // a done's text has no title: the task's own
            let title = done_task(e).and_then(|id| self.titles.get(&id)).map_or(title, String::as_str);
            let (text, rest) = match (tone.is_some(), title.is_empty()) {
                (false, _) => {
                    let (first, rest) = e.text.split_once('\n').unwrap_or((&e.text, ""));
                    (first.to_owned(), rest.to_owned())
                }
                (true, false) => (format!("{head} · {title}"), note.clone()),
                (true, true) => match note.split_once('\n').unwrap_or((&note, "")) {
                    ("", rest) => (head.to_owned(), rest.to_owned()),
                    (first, rest) => (format!("{head} · {first}"), rest.to_owned()),
                },
            };
            let (dot, style) = match tone {
                Some(Token::Success) => ("●", Style::default().fg(Color::Green)),
                // only while no later notice answered it
                Some(_) if !self.settled.contains(&e.post) => ("○", Style::default().fg(Color::Yellow)),
                Some(_) => ("●", Style::default().fg(Color::Cyan)),
                None => ("·", dim),
            };
            // a done's "(the note); @x reviews it" without the parentheses
            let rest = rest.trim();
            let rest = match closing(rest) {
                Some(c) if e.topic == "done" && rest.starts_with('(') => format!("{}{}", &rest[1..c], &rest[c + 1..]),
                _ => rest.to_owned(),
            };
            let open = self.opened.contains(&i);
            let mut l = rail(lines.len(), Some(i));
            l.push(Span::styled(format!("{dot} "), style));
            l.push(Span::styled(cut(&text, body_w.saturating_sub(4)), if tone.is_some() { Style::default() } else { dim }));
            if !rest.is_empty() {
                l.push(Span::styled(if open { " ▾" } else { " ▸" }, dim));
                buttons.push((lines.len(), 0, u16::MAX, Msg::Unfold(i, !open)));
            }
            row_start(lines.len(), LineBreak::Hard, left);
            lines.push(Line::from(l));
            if open && !rest.is_empty() {
                let start = lines.len();
                for md in super::md::render_mapped(&rest, body_w.saturating_sub(2), Style::default().fg(Color::Gray), |row, join, margin| {
                    row_start(start + row, join, left + margin);
                }) {
                    let mut l = rail(lines.len(), None);
                    l.push(Span::raw("  "));
                    l.extend(md);
                    lines.push(Line::from(l));
                }
                for receipt in self.receipt_lines(e, body_w.saturating_sub(2)) {
                    row_start(lines.len(), LineBreak::Hard, left);
                    let mut l = rail(lines.len(), None);
                    l.push(Span::raw("  "));
                    l.extend(receipt);
                    lines.push(Line::from(l));
                }
            }
        }
        flush(&mut crowd, &mut lines, crowd_at, &mut row_start);
        (lines, buttons)
    }

    /// A member's thoughts in a row as tern's: a line each in italics on a
    /// rail, cut to the line, the first after who thought it; one opens to
    /// the whole of it on a click.
    #[cfg(test)]
    pub(crate) fn thought_lines(&self, run: &[usize], selected: Option<usize>, who_w: usize, body_w: usize) -> (Vec<Line<'static>>, Vec<Button>) {
        self.thought_lines_mapped(run, selected, who_w, body_w, |_, _, _| {})
    }

    pub(super) fn thought_lines_mapped(
        &self,
        run: &[usize],
        selected: Option<usize>,
        who_w: usize,
        body_w: usize,
        mut row_start: impl FnMut(usize, crate::text::LineBreak, usize),
    ) -> (Vec<Line<'static>>, Vec<Button>) {
        use crate::text::LineBreak;
        let left = 6 + who_w + 3;
        let dim = Style::default().fg(Color::DarkGray);
        let quiet = dim.add_modifier(Modifier::ITALIC);
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut buttons = Vec::new();
        for &i in run {
            let e = &self.entries[i];
            let head_style = if Some(i) == selected { Style::default().add_modifier(Modifier::REVERSED) } else { dim };
            let mut l = if lines.is_empty() {
                vec![Span::styled(format!("{} ", e.at), head_style), Span::styled(format!("{:<who_w$}", e.who), dim), Span::styled(" ∴ ", dim)]
            } else {
                vec![Span::styled(" ".repeat(6 + who_w), head_style), Span::styled(" ∴ ", dim)]
            };
            let text = e.text.trim();
            let open = self.opened.contains(&i);
            buttons.push((lines.len(), 0, u16::MAX, Msg::Unfold(i, !open)));
            if open {
                let start = lines.len();
                let rows = super::md::render_mapped(text, body_w, quiet, |row, join, margin| row_start(start + row, join, left + margin));
                for (n, md) in rows.into_iter().enumerate() {
                    if n > 0 {
                        l = vec![Span::raw(" ".repeat(6 + who_w)), Span::styled(" ┊ ", dim)];
                    }
                    l.extend(md.into_iter().map(|mut span| {
                        span.style = span.style.fg(Color::DarkGray).remove_modifier(Modifier::BOLD);
                        span
                    }));
                    lines.push(Line::from(std::mem::take(&mut l)));
                }
            } else {
                row_start(lines.len(), LineBreak::Hard, left);
                // one row; a thought cut to it or of more lines ends in ▸,
                // which says a click opens the rest
                let (head, room) = (thought_head(text), body_w.saturating_sub(2));
                if text.lines().nth(1).is_none() && unicode_width::UnicodeWidthStr::width(head) <= room {
                    l.push(Span::styled(head.to_owned(), quiet));
                } else {
                    l.push(Span::styled(cut(head, room.saturating_sub(2)), quiet));
                    l.push(Span::styled(" ▸", dim));
                }
                lines.push(Line::from(l));
            }
        }
        (lines, buttons)
    }

    /// A done's receipt, a line for each row, as tern's card.
    fn receipt_lines(&self, e: &Entry, body_w: usize) -> Vec<Vec<Span<'static>>> {
        let line = |row: &crate::store::ReceiptLine| {
            let color = match receipt_tone(row.result) {
                Token::Success => Color::Green,
                Token::Error => Color::Red,
                Token::Warning => Color::Yellow,
                Token::Info => Color::Cyan,
                _ => Color::DarkGray,
            };
            let what = cut(&row.what, body_w.saturating_sub(row.head.width() + 2));
            vec![Span::styled(row.head.clone(), Style::default().fg(color)), Span::styled(format!("  {what}"), Style::default().fg(Color::Gray))]
        };
        self.receipt_of(e).map_or(Vec::new(), |rows| rows.iter().map(line).collect())
    }

    /// A done's measurements, each its task has more than one of: a small
    /// chart first to last and "q6 12.5 → 7.25 ms (3)", as tern's card.
    pub(super) fn metric_lines(&self, e: &Entry, body_w: usize) -> Vec<Vec<Span<'static>>> {
        let Some(task) = done_task(e) else { return Vec::new() };
        self.hub
            .measured(|all| {
                crate::store::measured_of(all, task)
                    .iter()
                    .filter(|m| m.values.len() > 1)
                    .map(|m| {
                        vec![
                            Span::styled(spark(&m.values, 24.min(body_w / 3)), Style::default().fg(Color::Cyan)),
                            Span::styled(format!("  {}", measure(m)), Style::default().fg(Color::Gray)),
                        ]
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Values as a line of block heights, the last `w` of them, lowest to highest.
fn spark(values: &[f64], w: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let values = &values[values.len().saturating_sub(w.max(1))..];
    let (lo, hi) = values.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    values.iter().map(|&v| if hi > lo { BARS[(((v - lo) / (hi - lo)) * 7.0).round() as usize] } else { BARS[3] }).collect()
}

/// A call's state as its mark and color.
fn state_mark(state: ToolState) -> (&'static str, Style) {
    match state {
        ToolState::Running => ("⚙", Style::default().fg(Color::Gray)),
        ToolState::Ok => ("✓", Style::default().fg(Color::Green)),
        ToolState::Failed => ("✗", Style::default().fg(Color::Red)),
        ToolState::Interrupted => ("■", Style::default().fg(Color::Gray)),
    }
}

/// A failed test, CI run or build shows what failed, open, as tern's.
fn shows_failure(e: &Entry, state: ToolState) -> bool {
    state == ToolState::Failed && (e.tests.is_some() || e.ci.is_some() || e.diags.is_some())
}

/// A hunk's lines with each one's number in its file (the old one for a
/// removed line, the new one else), its mark and its text.
fn numbered(h: &tern_sdk::ui::Hunk) -> Vec<(Option<u64>, Mark, &str)> {
    let (mut old, mut new) = (h.old_start, h.new_start);
    h.lines
        .iter()
        .map(|l| {
            let (sign, text) = l.split_at(l.len().min(1));
            match sign {
                "-" => (old.inspect(|_| old = old.map(|n| n + 1)), Mark::Del, text),
                "+" => (new.inspect(|_| new = new.map(|n| n + 1)), Mark::Add, text),
                _ => {
                    let n = new;
                    old = old.map(|n| n + 1);
                    new = new.map(|n| n + 1);
                    (n, Mark::Same, text)
                }
            }
        })
        .collect()
}

/// An edit's lines numbered as in its file, `w` wide, the first `n` of
/// them, a long one cut or, `whole`, its rest on the rows under its text;
/// and how many it has. Its card and its box both draw them.
pub(crate) fn edit_lines(
    diff: &[(Mark, String)],
    w: usize,
    lang: Option<crate::text::syntax::Lang>,
    n: usize,
    whole: bool,
    light: bool,
) -> (Vec<Line<'static>>, usize) {
    let dim = Style::default().fg(Color::DarkGray);
    let hunks = diff_hunks(diff);
    // the numbers' column as wide as the largest of them, as Claude Code's
    let digits = digits(&hunks);
    let room = w.saturating_sub(digits + 3).max(1);
    let rows: Vec<_> = hunks.iter().flat_map(numbered).collect();
    let mut lines = Vec::new();
    for &(num, mark, text) in rows.iter().take(n) {
        // highlighted whole, then cut into rows by cells: a string a row
        // break cuts keeps its colour, a wide character takes two
        let mut spans = super::diff_line_for(mark, text.to_owned(), 0, lang, light).spans.into_iter();
        let sign = spans.next().unwrap_or_default();
        let mut pieces = wrapped(spans, room);
        if !whole {
            pieces.truncate(1);
        }
        for (k, (row, used)) in pieces.into_iter().enumerate() {
            let col = match num {
                Some(n) if k == 0 => format!("{n:>digits$} "),
                _ => " ".repeat(digits + 1),
            };
            // the rest goes on under the text, not the sign
            let lead = if k == 0 { sign.clone() } else { Span::styled("  ", sign.style) };
            let mut line = vec![Span::styled(col, dim), lead];
            line.extend(row);
            // an added or removed line on its ground to the edge
            if let Some(bg) = sign.style.bg {
                line.push(Span::styled(" ".repeat(room.saturating_sub(used)), Style::default().bg(bg)));
            }
            lines.push(Line::from(line));
        }
    }
    (lines, rows.len())
}

fn wrapped(spans: impl IntoIterator<Item = Span<'static>>, room: usize) -> Vec<(Vec<Span<'static>>, usize)> {
    let mut pieces = Vec::new();
    let (mut row, mut used) = (Vec::<Span<'static>>::new(), 0);
    for s in spans {
        for c in s.content.chars() {
            let cw = c.width().unwrap_or(0);
            if used > 0 && used + cw > room {
                pieces.push((std::mem::take(&mut row), used));
                used = 0;
            }
            match row.last_mut() {
                Some(last) if last.style == s.style => last.content.to_mut().push(c),
                _ => row.push(Span::styled(c.to_string(), s.style)),
            }
            used += cw;
        }
    }
    pieces.push((row, used));
    pieces
}

impl super::LiveCode {
    fn rows(&self, width: usize, lang: Option<crate::text::syntax::Lang>, light: bool) -> Vec<Vec<Span<'static>>> {
        // an edit's last lines as its finished card draws them, with no
        // numbers yet
        if self.diff.is_some() {
            let mut diff: Vec<(Mark, String)> = self
                .text
                .lines()
                .rev()
                .take(super::CODE_TAIL)
                .map(|l| (Mark::of(l.chars().next().unwrap_or(' ')), l.get(1..).unwrap_or_default().to_owned()))
                .collect();
            diff.reverse();
            let mut lines = edit_lines(&diff, width, lang, usize::MAX, true, light).0;
            lines.drain(..lines.len().saturating_sub(super::CODE_TAIL));
            return lines.into_iter().map(|l| l.spans).collect();
        }
        let mut rows = Vec::with_capacity(super::CODE_TAIL);
        let count = self.newlines + usize::from(!self.text.ends_with('\n'));
        let digits = count.to_string().len();
        let room = width.saturating_sub(digits + 1).max(1);
        for (offset, line) in self.text.lines().rev().enumerate() {
            let text = line.replace('\t', "    ");
            let spans = match lang {
                Some(lang) => crate::text::syntax::highlight(lang, &text, Style::default()),
                None => vec![Span::raw(text)],
            };
            for (i, (mut row, _)) in wrapped(spans, room).into_iter().enumerate().rev() {
                let label = if i == 0 { format!("{:>digits$} ", count - offset) } else { " ".repeat(digits + 1) };
                row.insert(0, Span::styled(label, Style::default().fg(Color::DarkGray)));
                rows.push(row);
                if rows.len() == super::CODE_TAIL {
                    rows.reverse();
                    return rows;
                }
            }
        }
        rows.reverse();
        rows
    }
}

/// The numbers' column of hunks, as wide as the largest number in them.
fn digits(hunks: &[tern_sdk::ui::Hunk]) -> usize {
    hunks.iter().flat_map(numbered).filter_map(|(n, ..)| n).max().unwrap_or(1).to_string().len()
}

/// What collab reads a call's output as, in cells as tern's view of it:
/// a diff's files with their lines, a test run's counts and failed tests,
/// a CI run's jobs, a build's errors and warnings, a search's matches by
/// file. None when it is none of them.
fn native_lines(e: &Entry, w: usize, light: bool) -> Option<Vec<Vec<Span<'static>>>> {
    const MATCH_FILES: usize = 12;
    const DIAGS: usize = 12;
    let dim = Style::default().fg(Color::DarkGray);
    let path = Style::default().fg(Color::Cyan);
    let red = Style::default().fg(Color::Red);
    let mut out: Vec<Vec<Span<'static>>> = Vec::new();
    if !e.diffs.is_empty() {
        for f in &e.diffs {
            let mut head = vec![Span::styled(f.path.clone(), path)];
            if f.added > 0 {
                head.push(Span::styled(format!("  +{}", f.added), Style::default().fg(Color::Green)));
            }
            if f.removed > 0 {
                head.push(Span::styled(format!("  −{}", f.removed), red));
            }
            out.push(head);
            // numbered as an edit's lines, a dim ⋯ between two hunks
            let digits = digits(&f.hunks);
            for (i, h) in f.hunks.iter().enumerate() {
                if i > 0 {
                    out.push(vec![Span::styled(format!("{:>digits$}", "⋯"), dim)]);
                }
                for (num, mark, text) in numbered(h) {
                    let mut spans = super::diff_line_for(
                        mark,
                        cut(text, w.saturating_sub(digits + 3)),
                        w.saturating_sub(digits + 1),
                        crate::text::syntax::lang(&f.path),
                        light,
                    )
                    .spans;
                    spans.insert(0, Span::styled(num.map_or(" ".repeat(digits + 1), |n| format!("{n:>digits$} ")), dim));
                    out.push(spans);
                }
            }
        }
    } else if let Some(run) = &e.tests {
        let mut counts = Vec::new();
        for (n, word) in &run.counts {
            let style = match word.as_str() {
                "failed" | "error" | "errors" | "packages failed" => red,
                "passed" | "packages ok" => Style::default().fg(Color::Green),
                _ => dim,
            };
            counts.push(Span::styled(format!("{n} {word}  "), style));
        }
        out.push(counts);
        for (name, why) in &run.failed {
            let mut spans = vec![Span::styled(cut(name, w), red)];
            if !why.is_empty() {
                spans.push(Span::styled(format!("  {}", cut(why, w.saturating_sub(name.chars().count() + 2))), dim));
            }
            out.push(spans);
        }
    } else if let Some(jobs) = &e.ci {
        use super::ci::State::*;
        out.push(
            super::ci::counts(jobs)
                .into_iter()
                .map(|(n, state, word)| {
                    let color = match state {
                        Fail => Color::Red,
                        Running => Color::Cyan,
                        Queued => Color::Yellow,
                        Pass => Color::Green,
                        Skipped => Color::DarkGray,
                    };
                    Span::styled(format!("{n} {word}  "), Style::default().fg(color))
                })
                .collect(),
        );
        for j in jobs {
            let (mark, color) = match j.state {
                Pass => ("✓", Color::Green),
                Fail => ("✗", Color::Red),
                Running => ("●", Color::Cyan),
                Queued => ("○", Color::Yellow),
                Skipped => ("–", Color::DarkGray),
            };
            let mut spans = vec![Span::styled(format!("{mark} "), Style::default().fg(color)), Span::raw(j.name.clone())];
            for s in [&j.took, &j.why].into_iter().filter(|s| !s.is_empty()) {
                spans.push(Span::styled(format!("  {s}"), dim));
            }
            out.push(spans);
        }
    } else if let Some(diags) = &e.diags {
        out.push(
            super::diags::counts(diags)
                .into_iter()
                .map(|(error, text)| Span::styled(format!("{text}  "), if error { red } else { Style::default().fg(Color::Yellow) }))
                .collect(),
        );
        for d in diags.iter().take(DIAGS) {
            let color = if d.error { Color::Red } else { Color::Yellow };
            let mut spans = vec![Span::styled(d.at.clone(), path), Span::raw("  ")];
            if !d.code.is_empty() {
                spans.push(Span::styled(format!("{} ", d.code), Style::default().fg(color)));
            }
            let room = w.saturating_sub(spans.iter().map(|s| s.width()).sum());
            spans.push(Span::styled(cut(&d.message, room), if d.code.is_empty() { Style::default().fg(color) } else { Style::default().fg(Color::Gray) }));
            out.push(spans);
        }
        if diags.len() > DIAGS {
            out.push(vec![Span::styled(format!("{} more: Enter opens the whole output", diags.len() - DIAGS), dim)]);
        }
    } else if let Some(m) = &e.matches {
        for f in m.files.iter().take(MATCH_FILES) {
            let mut head = vec![Span::styled(f.path.clone(), path)];
            if f.count > 0 {
                head.push(Span::styled(format!("  {}", f.count), dim));
            }
            out.push(head);
            for (n, text) in &f.lines {
                let n = n.map_or(String::new(), |n| format!("{n:>5}  "));
                out.push(vec![Span::styled(n, dim), Span::raw(cut(text, w.saturating_sub(7)))]);
            }
        }
        if m.files.len() > MATCH_FILES {
            out.push(vec![Span::styled(format!("{} more files: Enter opens the whole output", m.files.len() - MATCH_FILES), dim)]);
        }
    } else {
        return None;
    }
    Some(out)
}

/// A share from 0 to 1 as a bar `w` cells wide.
fn gauge(share: f64, w: usize) -> String {
    let full = ((share.clamp(0.0, 1.0) * w as f64).round() as usize).min(w);
    format!("{}{}", "█".repeat(full), "░".repeat(w - full))
}

/// A TodoWrite's items: each one's state ("done", "active" or
/// "pending") and its words.
fn todo_items(e: &Entry) -> Option<Vec<(&'static str, String)>> {
    let todos = input(e)?["todos"].as_array()?.clone();
    Some(
        todos
            .iter()
            .map(|t| {
                let status = match t["status"].as_str() {
                    Some("completed") => "done",
                    Some("in_progress") => "active",
                    _ => "pending",
                };
                (status, t["content"].as_str().unwrap_or_default().to_owned())
            })
            .collect(),
    )
}

/// A shell command of more than one line (a heredoc, a script), whole:
/// the head shows its first line only.
fn multi_line(e: &Entry) -> Option<String> {
    if !e.text.starts_with("Bash ") {
        return None;
    }
    let command = input(e)?["command"].as_str()?.trim_end().to_owned();
    command.contains('\n').then_some(command)
}
/// A drawn screen as lines of text, styled with ANSI escapes if `color`.
pub(crate) fn buffer_text(buf: &ratatui::buffer::Buffer, color: bool) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut last = Style::default();
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            let style = cell.style();
            if color && style != last {
                out.push_str("\x1b[0m");
                out.push_str(&sgr(style));
                last = style;
            }
            out.push_str(cell.symbol());
        }
        let trimmed = out.trim_end_matches(' ').len();
        out.truncate(trimmed);
        if color {
            out.push_str("\x1b[0m");
        }
        out.push('\n');
    }
    out
}

/// The ANSI escape that sets `style`.
pub(crate) fn sgr(style: Style) -> String {
    let code = |c: Color, bg: bool| -> Option<String> {
        let base = if bg { 40 } else { 30 };
        Some(match c {
            Color::Reset => return None,
            Color::Black => format!("{base}"),
            Color::Red => format!("{}", base + 1),
            Color::Green => format!("{}", base + 2),
            Color::Yellow => format!("{}", base + 3),
            Color::Blue => format!("{}", base + 4),
            Color::Magenta => format!("{}", base + 5),
            Color::Cyan => format!("{}", base + 6),
            Color::Gray => format!("{}", base + 7),
            Color::DarkGray => format!("{}", base + 60),
            Color::LightRed => format!("{}", base + 61),
            Color::LightGreen => format!("{}", base + 62),
            Color::LightYellow => format!("{}", base + 63),
            Color::LightBlue => format!("{}", base + 64),
            Color::LightMagenta => format!("{}", base + 65),
            Color::LightCyan => format!("{}", base + 66),
            Color::White => format!("{}", base + 67),
            Color::Indexed(n) => format!("{};5;{n}", base + 8),
            Color::Rgb(r, g, b) => format!("{};2;{r};{g};{b}", base + 8),
        })
    };
    let mut parts: Vec<String> = Vec::new();
    if style.add_modifier.contains(Modifier::BOLD) {
        parts.push("1".into());
    }
    if style.add_modifier.contains(Modifier::REVERSED) {
        parts.push("7".into());
    }
    parts.extend(style.fg.and_then(|c| code(c, false)));
    parts.extend(style.bg.and_then(|c| code(c, true)));
    if parts.is_empty() { String::new() } else { format!("\x1b[{}m", parts.join(";")) }
}
