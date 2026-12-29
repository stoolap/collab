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

//! The panels that take notes on their lines: Diff and Plan, and the note
//! being written.

use super::*;

impl TerminalApp {
    /// The Diff panel, as tern's: the files at the left with their +/−
    /// lines, the picked one's lines at the right, `row` the line picked
    /// (with a task's notes under their lines); the note being written
    /// under them.
    pub(in crate::tui) fn draw_diff(&self, f: &mut Frame, area: Rect, row: usize) {
        let Some((id, head, files, pick)) = &self.diff else { return };
        let dim = Style::default().fg(Color::DarkGray);
        let notes = id.map_or(0, |id| self.notes.iter().filter(|x| x.task == id).count());
        let title = format!("{head} · {} file{}{}", files.len(), if files.len() == 1 { "" } else { "s" }, with_notes(notes));
        let noting = id.is_some() && self.noting.is_some();
        if files.is_empty() && !noting {
            return self.draw_empty(f, area, &title, empty::DIFF, key_lines::no_diff(id.is_some()));
        }
        let block = window(&title, key_lines::diff(id.is_some(), noting), area.width);
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let foot = u16::from(noting);
        let [split, foot_area] = Layout::vertical([Constraint::Min(1), Constraint::Length(foot)]).areas(inner);
        let [left, right] = Layout::horizontal([Constraint::Percentage(28), Constraint::Percentage(72)]).areas(split);
        // the files, the picked one in view
        let skip = pick.saturating_sub(left.height.saturating_sub(1) as usize);
        // a path too long for the column keeps its end, the file's name,
        // after "…"; the border takes a cell
        let room = (left.width as usize).saturating_sub(1);
        let names: Vec<Line> = files
            .iter()
            .enumerate()
            .skip(skip)
            .map(|(n, (path, _, stat))| {
                let style = if n == *pick { Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD) } else { Style::default() };
                let stat = stat_spans(stat);
                let keep = room.saturating_sub(stat.iter().map(Span::width).sum());
                let mut path = path.clone();
                if Span::raw(&path).width() > keep {
                    let mut w = 1;
                    let at = path.char_indices().rev().find(|&(_, c)| {
                        w += c.width().unwrap_or(0);
                        w > keep
                    });
                    path = format!("…{}", at.map_or(&path[..], |(i, c)| &path[i + c.len_utf8()..]));
                }
                Line::from([vec![Span::styled(path, style)], stat].concat())
            })
            .collect();
        self.paint_panel(f, left, names, Some(Block::default().borders(Borders::RIGHT).border_style(dim)), 0, false);
        // a click on a file shows it, as ←→ do
        self.hit_rows(left, skip, 1, (0..files.len()).map(|n| Some(tsp::Msg::DiffFile(n))));
        let Some((path, patch, _)) = files.get(*pick) else { return };
        // the picked file's lines, each its number; a task's picked one marked
        let mut lines = Vec::new();
        let mut at = 0;
        let rows = tsp::patch_rows(patch);
        // the numbers' column as wide as the largest of them
        let digits = rows.iter().filter_map(|r| r.1).max().unwrap_or(1).to_string().len();
        for (n, (mark, num, text)) in rows.into_iter().enumerate() {
            if n == row {
                at = lines.len();
            }
            let mut line = match num {
                None => hunk_head(&text),
                Some(num) => {
                    let mut line =
                        diff_line_for(Mark::of(mark), text, (right.width as usize).saturating_sub(2 + digits + 1), crate::text::syntax::lang(path), self.light);
                    line.spans.insert(0, Span::styled(format!("{num:>digits$} "), dim));
                    line
                }
            };
            if n == row && id.is_some() {
                line = line.patch_style(Modifier::REVERSED);
            }
            lines.push(line);
            for note in self.notes.iter().filter(|x| Some(x.task) == *id && x.path == *path && x.row == n) {
                lines.push(Line::styled(format!("{}✎ {}", " ".repeat(digits + 3), note.text), Style::default().fg(Color::Yellow)));
            }
        }
        // a commit's scrolls, as far as its last line on the panel's last
        // row; a task's keeps its picked line in view
        let end = lines.len().saturating_sub(right.height as usize);
        let top = if id.is_some() {
            at.saturating_sub(right.height.saturating_sub(1) as usize)
        } else {
            self.panel_end.set(end.min(u16::MAX as usize) as u16);
            row.min(end)
        };
        self.paint_panel(f, right.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 }), lines, None, top.min(u16::MAX as usize) as u16, false);
        if noting && let Some((noted, _)) = self.noting {
            let at = tsp::patch_rows(patch).get(noted).and_then(|r| r.1).map_or(String::new(), |n| format!("{path}:{n}"));
            self.paint_panel(f, foot_area, self.note_field(format!("✎ {at}: ")), None, 0, false);
        }
    }

    /// The note being written, its caret in it, after `label`.
    fn note_field(&self, label: String) -> Line<'static> {
        let (before, after) = self.input.text().split_at(self.input.cursor());
        let mark = Style::default().fg(Color::Yellow);
        Line::from(vec![Span::styled(label, mark), Span::raw(before.to_owned()), Span::styled("▏", mark), Span::raw(after.to_owned())])
    }

    /// The Plan panel, as tern's: the plan's rows, `row` the one picked,
    /// each row's notes under it; the note being written, or how the plan
    /// ended, under them.
    pub(in crate::tui) fn draw_plan(&self, f: &mut Frame, area: Rect, row: usize) {
        let Some((i, notes)) = &self.plan else { return };
        let e = &self.entries[*i];
        let dim = Style::default().fg(Color::DarkGray);
        if self.review.cancel_plan == Some(e.post) {
            f.render_widget(Clear, area);
            let lost = format!("@{} will not start this work or submit a revised plan.", e.who);
            let block = window(&format!("Cancel plan #{}?", e.post), key_lines::PLAN_CANCEL, area.width).padding(ratatui::widgets::Padding::horizontal(1));
            // as tall as its sentence, in the middle
            let rows = Paragraph::new(lost.as_str()).wrap(Wrap { trim: false }).line_count(block.inner(area).width) as u16;
            let height = area.height.min(rows + 2);
            let area = Rect { y: area.y + (area.height - height) / 2, height, ..area };
            self.paint_panel(f, area, lost, Some(block), 0, true);
            return;
        }
        let back = self.noting.as_ref().is_some_and(|n| n.0 == App::PLAN_BACK);
        let title = format!("Plan · @{} · #{}{}", e.who, e.post, with_notes(notes.len()));
        let block = if self.noting.is_some() {
            window(&title, key_lines::plan_field(back), area.width)
        } else {
            window(&title, &key_lines::plan(self.plan_waiting(*i), !notes.is_empty(), self.review.cancellable_plans.contains(&e.post)), area.width)
        };
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let foot_line = match self.noting {
            Some(_) if back => Some(self.note_field("✎ why it goes back: ".to_owned())),
            Some((noted, _)) => Some(self.note_field(format!("✎ line {}: ", noted + 1))),
            None => self.closed_plan(e.post).map(|closed| Line::styled(closed, dim)),
        };
        let foot = u16::from(foot_line.is_some());
        let [body, foot_area] = Layout::vertical([Constraint::Min(1), Constraint::Length(foot)]).areas(inner);
        // wrapped here, not by the Paragraph, so the picked row's place is
        // counted in the rows drawn: prose at its words under its
        // indent, code cut at the width
        let width = (body.width as usize).saturating_sub(1).max(1);
        let rows = |l: &str, code: bool| -> Vec<String> {
            if code {
                let mut out = vec![String::new()];
                let mut w = 0;
                for c in l.chars() {
                    let cw = c.width().unwrap_or(0);
                    if w + cw > width {
                        out.push(String::new());
                        w = 0;
                    }
                    out.last_mut().expect("one row").push(c);
                    w += cw;
                }
                return out;
            }
            let indent = &l[..l.len() - l.trim_start().len()];
            wrap(l.trim_start(), width.saturating_sub(indent.chars().count()).max(1)).into_iter().map(|r| format!("{indent}{r}")).collect()
        };
        let mut lines = Vec::new();
        let (mut at, mut end) = (0, 0);
        for (n, text) in tsp::plan_rows(&e.detail).into_iter().enumerate() {
            if n == row {
                at = lines.len();
            }
            // a code block's lines, not its fences
            let code = text.trim_start().starts_with("```");
            for l in text.lines().filter(|l| !(code && l.trim_start().starts_with("```"))) {
                for r in rows(l, code) {
                    let mut line = Line::styled(format!(" {r}"), if code { Style::default().fg(Color::Cyan) } else { Style::default() });
                    // why it goes back is the whole plan's: no line shows picked
                    if n == row && !back {
                        line = line.patch_style(Modifier::REVERSED);
                    }
                    lines.push(line);
                }
            }
            if n == row {
                end = lines.len().saturating_sub(1).max(at);
            }
            for (_, note) in notes.iter().filter(|x| x.0 == n) {
                lines.extend(
                    wrap(note, width.saturating_sub(4).max(1))
                        .into_iter()
                        .enumerate()
                        .map(|(k, r)| Line::styled(format!("{}{r}", if k == 0 { "   ✎ " } else { "     " }), Style::default().fg(Color::Yellow))),
                );
            }
        }
        // the picked row's last row on screen, and its first
        let top = end.saturating_sub(body.height.saturating_sub(1) as usize).min(at);
        self.paint_panel(f, body, lines, None, top.min(u16::MAX as usize) as u16, false);
        if let Some(line) = foot_line {
            self.paint_panel(f, foot_area, line, None, 0, false);
        }
    }
}

/// How many notes go with the verdict, in a panel's title.
fn with_notes(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => " · 1 note".to_owned(),
        n => format!(" · {n} notes"),
    }
}
