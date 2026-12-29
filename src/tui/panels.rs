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

//! The terminal's panels: the ballot and the ask, Diff, Plan and Branch,
//! the members, the pickers, Copy and the context.

use super::key_lines::{self, window};
use super::*;

mod branch;
mod cards;
mod member;
mod pick;
mod review;

impl TerminalApp {
    /// The Copy picker, as tern's: the stream's latest messages and shell
    /// commands, each followed by the code blocks, links and shas in it;
    /// the picked one whole at the right, `scroll` lines down.
    pub(super) fn draw_copy(&self, f: &mut Frame, area: Rect, scroll: u16) {
        let rows = self.copy_rows();
        let at = rows.iter().position(|r| r.0 == self.copy_pick).unwrap_or(0);
        let Some((.., text)) = rows.get(at) else { return self.draw_empty(f, area, "Copy", empty::COPY, key_lines::NOTHING) };
        let dim = Style::default().fg(Color::DarkGray);
        let block = window("Copy", key_lines::COPY, area.width);
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [left, right] = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(inner);
        let w = left.width.saturating_sub(5) as usize;
        let lines: Vec<Line> = rows
            .iter()
            .enumerate()
            .map(|(n, (id, icon, label, _))| {
                // a piece of a message under it, indented
                let (pad, mark) = match *icon {
                    // its label starts "$ " already
                    "terminal" => ("", " "),
                    "message" => ("", "◆"),
                    _ if id.contains('.') => ("  ", "·"),
                    _ => ("", "·"),
                };
                let line = Line::from(vec![Span::styled(format!("{pad}{mark} "), dim), Span::raw(cut(label, w.saturating_sub(pad.len())))]);
                if n == at { line.patch_style(Modifier::REVERSED) } else { line }
            })
            .collect();
        let top = at.saturating_sub(left.height.saturating_sub(1) as usize);
        self.paint_panel(f, left, lines, Some(Block::default().borders(Borders::RIGHT).border_style(dim)), top.min(u16::MAX as usize) as u16, false);
        // a click picks a row, as ↑↓ do
        self.hit_rows(left, top, 1, rows.iter().map(|r| Some(tsp::Msg::CopyPick(r.0.clone()))));
        let right = right.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 });
        let preview = Paragraph::new(text.as_str()).wrap(Wrap { trim: false });
        // PgDn and the wheel scroll it as far as its last line
        let end = preview.line_count(right.width).saturating_sub(right.height as usize).min(u16::MAX as usize) as u16;
        self.panel_end.set(end);
        self.paint_panel(f, right, text.as_str(), None, scroll.min(end), true);
    }

    /// The Context picker, as tern's: the members, each with how full its
    /// context is and whether its /context was asked; the picked one's last
    /// table, brought to now, a row and a bar a category.
    pub(super) fn draw_context(&self, f: &mut Frame, area: Rect) {
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let picked = members.iter().position(|a| a.name == self.context_pick).unwrap_or(0);
        let Some(a) = members.get(picked) else { return self.draw_empty(f, area, "Context", empty::MEMBERS, key_lines::NOTHING) };
        let dim = Style::default().fg(Color::DarkGray);
        let block = window("Context", key_lines::CONTEXT, area.width);
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [left, right] = Layout::horizontal([Constraint::Percentage(34), Constraint::Percentage(66)]).areas(inner);
        let rows: Vec<Line> = members
            .iter()
            .enumerate()
            .map(|(n, a)| {
                let mut spans = vec![Span::styled(format!("@{}", a.name), Style::default().fg(name_color(&a.name)).add_modifier(Modifier::BOLD))];
                if a.window > 0 {
                    spans.push(Span::styled(format!("  {}", of_window(a)), dim));
                }
                if a.context_waits() {
                    spans.push(Span::styled("  asked", Style::default().fg(Color::Cyan)));
                }
                let line = Line::from(spans);
                if n == picked { line.patch_style(Modifier::REVERSED) } else { line }
            })
            .collect();
        self.paint_panel(f, left, rows, Some(Block::default().borders(Borders::RIGHT).border_style(dim)), 0, false);
        // an OpenAI member's: its last request's tokens
        let requested = requested(a, self.route(a));
        let total_only = a.harness.features().context_total_only.is_some();
        let saved = self.usages.get(&a.name).filter(|_| !total_only).or(requested.as_ref());
        let right = right.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 });
        let mut lines = Vec::new();
        if let Some(w) = context_wait(a, saved.is_some()) {
            lines.extend(wrap(&w, right.width.into()).into_iter().map(|row| Line::styled(row, dim)));
            lines.push(Line::raw(""));
        }
        if let Some(u) = saved.map(|u| live(u, a.context)) {
            let (size, model, cache) = u.heading();
            lines.push(Line::from(vec![Span::styled(size, dim), Span::raw("  "), Span::styled(model.to_owned(), Modifier::BOLD)]));
            if let Some(cache) = cache {
                lines.push(Line::styled(cache, dim));
            }
            const TONES: [Color; 5] = [Color::Cyan, Color::Green, Color::Yellow, Color::Red, Color::Magenta];
            let mut large = 0;
            let bar_w = (right.width as usize).saturating_sub(40).clamp(4, 30);
            for (c, n, share) in &u.rows {
                let color = match c.as_str() {
                    "Free space" | "Autocompact buffer" => Color::DarkGray,
                    _ if *share < 1.0 => Color::DarkGray,
                    _ => {
                        large += 1;
                        TONES[(large - 1) % TONES.len()]
                    }
                };
                lines.push(Line::from(vec![
                    Span::raw(format!("{c:<22}")),
                    Span::styled(format!("{:>7} {share:>5.1}%  ", k(*n)), dim),
                    Span::styled("█".repeat(((share / 100.0).clamp(0.0, 1.0) * bar_w as f64).round() as usize), Style::default().fg(color)),
                ]));
            }
        }
        self.paint_panel(f, right, lines, None, 0, false);
    }
}
