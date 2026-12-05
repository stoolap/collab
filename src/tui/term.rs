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

use super::tsp::{EDIT_LINES, ToolLine, diff_hunks, input, output, tool_line};
use super::{App, Entry, Mark, ToolState, cut, elapsed, took};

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
