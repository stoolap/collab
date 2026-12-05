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

use tern_sdk::ui::Token;

use super::tsp::{EDIT_LINES, Msg, ToolLine, diff_hunks, input, loud, notice_note, notice_parts, output, shot_of, tool_line};
use super::{App, Entry, Kind, Mark, ToolState, cut, elapsed, took};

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
    pub(super) fn tool_lines(&self, i: usize, e: &Entry, state: ToolState, selected: bool, who_w: usize, body_w: usize) -> Vec<Line<'static>> {
        let dim = Style::default().fg(Color::DarkGray);
        let open = self.opened.contains(&i);
        let ToolLine { name, target, size, why } = tool_line(&e.text);
        let out = output(&e.detail);
        // a failure's last lines show in its body: its head does not say
        // the error again
        let tail = state == ToolState::Failed && e.diff.is_empty() && !out.is_empty();
        let (mark, mark_style) = match state {
            ToolState::Running => ("⚙", Style::default().fg(Color::Gray)),
            ToolState::Ok => ("✓", Style::default().fg(Color::Green)),
            ToolState::Failed => ("✗", Style::default().fg(Color::Red)),
        };
        // the edit's head names the line it starts at: "lib.rs:5"
        let target = match e.diff.first() {
            Some((Mark::At, at)) => at.strip_prefix("@@ line ").map_or(target.to_owned(), |n| format!("{target}:{n}")),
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
            meta.push(Span::styled(format!("  +{size}"), dim));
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
        if !note.is_empty() {
            let style = if state == ToolState::Failed { Style::default().fg(Color::Red) } else { Style::default().fg(Color::Gray) };
            meta.push(Span::styled(format!("  {note}"), style));
        }
        let foldable = e.diff.is_empty() && (!out.is_empty() || multi_line(e).is_some()) && todos.is_none();
        if foldable {
            meta.push(Span::styled(if open { "  ▾" } else { "  ▸" }, dim));
        }
        if e.run > 0 {
            meta.push(Span::styled(format!("  +{}", e.run), dim));
        }
        let head_style = if selected { Style::default().add_modifier(Modifier::REVERSED) } else { dim };
        let who_style = if selected { head_style } else { Style::default().fg(super::name_color(&e.who)).add_modifier(Modifier::BOLD) };
        // the head fits its line: the target gives way first
        let fixed: usize = name.chars().count() + 1 + meta.iter().map(|s| s.width()).sum::<usize>();
        let target = cut(&target, body_w.saturating_sub(fixed + 1).max(8));
        let mut head = vec![
            Span::styled(format!("{} ", e.at), head_style),
            Span::styled(format!("{:<who_w$}", e.who), who_style),
            Span::styled(format!(" {mark} "), mark_style),
            Span::styled(name.to_owned(), Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(" "),
            Span::styled(target, target_style),
        ];
        head.extend(meta);
        let mut lines = vec![Line::from(head)];
        let indent = " ".repeat(6 + who_w + 3);
        let body = |l: Vec<Span<'static>>| Line::from([vec![Span::raw(indent.clone())], l].concat());
        // a member's plan, as a checklist: its items, not its output
        if let Some(items) = todos {
            for (status, text) in items {
                let (m, style) = match status {
                    "done" => ("✓", Style::default().fg(Color::Green)),
                    "active" => ("◐", Style::default().fg(Color::Yellow)),
                    _ => ("○", Style::default().fg(Color::Gray)),
                };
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
            let mut shown = 0;
            let mut all = 0;
            for h in diff_hunks(&e.diff) {
                let (mut old, mut new) = (h.old_start, h.new_start);
                for l in h.lines {
                    all += 1;
                    if !open && shown >= EDIT_LINES {
                        continue;
                    }
                    shown += 1;
                    let (sign, text) = l.split_at(1);
                    let (num, mark) = match sign {
                        "-" => (old.inspect(|_| old = old.map(|n| n + 1)), Mark::Del),
                        "+" => (new.inspect(|_| new = new.map(|n| n + 1)), Mark::Add),
                        _ => {
                            let n = new;
                            old = old.map(|n| n + 1);
                            new = new.map(|n| n + 1);
                            (n, Mark::Same)
                        }
                    };
                    let mut line = super::diff_line(mark, text.chars().take(body_w.saturating_sub(8)).collect());
                    line.spans.insert(0, Span::styled(num.map_or("      ".to_owned(), |n| format!("{n:>5} ")), dim));
                    line.spans.insert(0, Span::raw(indent.clone()));
                    lines.push(line);
                }
            }
            if all > shown {
                lines.push(body(vec![Span::styled(format!("… {} more lines: a click on the head opens them", all - shown), dim)]));
            }
            return lines;
        }
        if open {
            if let Some(command) = multi_line(e) {
                lines.extend(command.lines().map(|l| body(vec![Span::styled(cut(l, body_w), Style::default().fg(Color::Cyan))])));
            }
            let all: Vec<&str> = out.lines().collect();
            let from = all.len().saturating_sub(OUT_LINES);
            if from > 0 {
                lines.push(body(vec![Span::styled(format!("… {from} earlier lines: Enter opens all"), dim)]));
            }
            lines.extend(all[from..].iter().map(|l| body(vec![Span::styled(cut(l, body_w), Style::default().fg(Color::Gray))])));
        } else if tail {
            let all: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
            let red = Style::default().fg(Color::Red).add_modifier(Modifier::DIM);
            lines.extend(all[all.len().saturating_sub(3)..].iter().map(|l| body(vec![Span::styled(cut(l, body_w), red)])));
        }
        lines
    }
}

/// A button in an entry's lines: its row in them, where it starts, how
/// wide, and what its click sends, as tern's.
pub(super) type Button = (usize, u16, u16, Msg);

impl App {
    /// The entries tern draws as more than a line of text, as it does: a
    /// notice that moves the work as a card in its tone, a turn's receipt,
    /// a compaction or restart as a rule across the stream, a release's
    /// notes, the usage limit's gauge, a failed turn with Retry, closing
    /// words folded under "after its post", a post to the person marked
    /// "for you" while unread and a plan's Review. None for the rest.
    pub(super) fn special_lines(&self, i: usize, e: &Entry, selected: bool, who_w: usize, body_w: usize) -> Option<(Vec<Line<'static>>, Vec<Button>)> {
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
                // its receipt ("· 14m · $1.20") and whom it reached ("→
                // @bob") are facts, dim on their own line, not the note
                let note = notice_note(&e.text);
                let mut note: Vec<&str> = note.lines().collect();
                let fact = |l: &str| (l.starts_with("· ") && l.contains(" · $")) || l.starts_with("→ @") || l.starts_with("→ after ");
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
                // a done's png: tern shows it; a terminal says where it is
                if let Some(path) = shot_of(e) {
                    lines.push(Line::from(vec![pad(), Span::styled(format!("screenshot: {path}"), dim)]));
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
                    _ => ("finished", Color::Green),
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
            Kind::Info if e.topic == "failed" || e.topic == "retried" => {
                // why, in red, and Retry, which tells it to go on; once retried, said so
                let mut first = head("✗", Style::default().fg(Color::Red));
                first.push(Span::styled(format!("@{}'s turn failed", e.who), Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)));
                first.push(Span::styled(format!(" · {}", e.detail), dim));
                if let Some((_, at)) = e.text.split_once("; collab retries at ").filter(|_| e.topic == "failed") {
                    first.push(Span::styled(format!(" · retries at {at}"), Style::default().fg(Color::Cyan)));
                }
                let mut line = Line::from(first);
                if e.topic == "failed" {
                    let (span, b) = button(&line, "Retry", Msg::Retry(i), 0);
                    line.spans.push(Span::raw("  "));
                    line.spans.push(span);
                    buttons.push(b);
                } else {
                    line.spans.push(Span::styled("  retried", dim));
                }
                lines.push(line);
            }
            // closing words that repeat the member's post: folded under
            // "after its post", its first two lines showing; a click opens it
            Kind::Text if e.fold => {
                let mut first = head(" ", Style::default());
                first.push(Span::styled(if open { "after its post ▾" } else { "after its post ▸" }, dim));
                lines.push(Line::from(first));
                let mut body = md(&e.text, Style::default().fg(Color::Gray));
                if !open {
                    body.truncate(2);
                }
                lines.extend(body);
                buttons.push((0, 0, u16::MAX, Msg::Unfold(i, !open)));
            }
            _ => return None,
        }
        Some((lines, buttons))
    }

    /// What a post's lines gain as tern's: "for you" on its head while
    /// the person has not read it, Review under a plan.
    pub(super) fn post_extras(&self, i: usize, e: &Entry, lines: &mut [Line<'static>], body_w: usize) -> (Option<Line<'static>>, Vec<Button>) {
        let Kind::Post { to_me } = e.kind else { return (None, Vec::new()) };
        if to_me
            && self.unread.contains(&i)
            && let Some(first) = lines.first_mut()
        {
            first.spans.push(Span::styled("  for you", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)));
        }
        if e.post > 0 && e.text.starts_with("[plan] ") {
            let indent = lines.first().map_or(0, |l| l.spans.iter().take(3).map(|s| s.width()).sum());
            let label = " Review ";
            let line = Line::from(vec![
                Span::raw(" ".repeat(indent)),
                Span::styled(label, Style::default().fg(Color::Cyan).add_modifier(Modifier::REVERSED)),
                Span::styled(cut("  its rows to note, then approve or send back", body_w.saturating_sub(label.len())), Style::default().fg(Color::DarkGray)),
            ]);
            return (Some(line), vec![(lines.len(), indent as u16, label.len() as u16, Msg::Plan(i))]);
        }
        (None, Vec::new())
    }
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
