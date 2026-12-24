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

//! Terminal panels that share the dock's frame and scrolling layout.

use super::*;
use crate::app::member_command::Action;

impl TerminalApp {
    pub(super) fn draw_dock_panel(&self, f: &mut Frame, room: Rect) {
        if let Some((open, mut scroll)) = self.panel {
            let mut area = room;
            let mut board = String::new();
            let _ = self.hub.board(&mut board);
            let mut lines = Vec::new();
            let mut spend_hits = Vec::new();
            let mut context_hits = Vec::new();
            let title = match open {
                Panel::Tasks => self.task_panel_lines(&board, &mut lines),
                // a post read whole: its conversation, oldest first; the
                // reply is written in the composer under it
                Panel::Inbox if let Some(i) = self.reading.filter(|&i| i < self.entries.len()) => self.conversation_panel_lines(i, area, &board, &mut lines),
                // the posts to the person as a mail list: a row a
                // conversation, newest first, the picked one marked
                Panel::Inbox => self.inbox_panel_lines(area, &mut scroll, &mut lines),
                Panel::Keys => {
                    lines = self.keys_lines(area.width.saturating_sub(2) as usize);
                    " Help · ↑↓ scroll · Esc closes "
                }
                // what the group spent, as Tern's Usage window: the totals,
                // the account's limits, costs over time and daily turns
                Panel::Spend => {
                    let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
                    let w = area.width.saturating_sub(4) as usize;
                    let (merges, tasks) = self.costs(|_, value| value);
                    self.spend_panel_totals(w, &members, &merges, &tasks, &mut lines);
                    self.spend_panel_charts(area, &merges, &mut lines, &mut context_hits);
                    self.spend_panel_members(w, &members, &mut lines, &mut spend_hits);
                    " Usage · ↑↓ scroll · Esc closes · ←→ show details · Enter hides details · click a chart name to filter "
                }
                Panel::Members
                | Panel::Member(_)
                | Panel::Diff
                | Panel::Plan
                | Panel::Model(_)
                | Panel::Effort(_)
                | Panel::MemberCommand
                | Panel::Branch
                | Panel::Copy
                | Panel::Context
                | Panel::Steps
                | Panel::Sessions
                | Panel::Rewind(_) => {
                    for a in self.agents.iter().filter(|a| !a.removed) {
                        lines.extend(self.member_facts(a, &board, room.width.saturating_sub(2) as usize));
                        lines.push(Line::raw(""));
                    }
                    " Members · ↑↓ scroll · Esc closes "
                }
            };
            let p = Paragraph::new(lines.clone()).wrap(Wrap { trim: false }).block(Block::default().borders(Borders::ALL).title(hint(title, area.width)));
            // as high as the lines need, wrapped as drawn (borders in), up
            // to the screen; it scrolls as far as its last line
            let need = p.line_count(area.width).min(u16::MAX as usize) as u16;
            area.height = area.height.min(need);
            let end = need.saturating_sub(area.height);
            self.panel_end.set(end);
            let top = match (open, self.reading) {
                // a conversation from its newest, `scroll` lines up
                (Panel::Inbox, Some(_)) => end.saturating_sub(scroll),
                // the list keeps its picked row in sight: two lines a row
                (Panel::Inbox, None) => (scroll * 2 + 2).saturating_sub(area.height.saturating_sub(2)),
                (Panel::Spend, _) => scroll.min(end),
                _ => scroll,
            };
            f.render_widget(Clear, area);
            f.render_widget(p.scroll((top, 0)), area);
            let inner = area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
            self.record_panel_lines(f, &lines, inner, top, true);
            // a click on a conversation's two rows opens it, as Enter
            if open == Panel::Inbox && self.reading.is_none() {
                let rows = self.inbox().into_iter().map(|(i, ..)| Some(tsp::Msg::Read(Some(i))));
                self.hit_rows(area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 }), top as usize, 2, rows);
            }
            if open == Panel::Spend {
                let inner = area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
                for (mut bounds, i) in context_hits {
                    let Some(y) = bounds.y.checked_sub(top).filter(|&y| y < inner.height) else { continue };
                    bounds.y = inner.y + y;
                    bounds.x = inner.x.saturating_add(bounds.x);
                    self.hit(bounds.intersection(inner), tsp::Msg::SpendContext(i));
                }
                let first = need.saturating_sub(2 + spend_hits.len() as u16);
                self.spend_list_at(first);
                let mut inner = inner;
                let pad = first.saturating_sub(top).min(inner.height);
                inner.y += pad;
                inner.height -= pad;
                self.hit_rows(inner, top.saturating_sub(first) as usize, 1, spend_hits);
            }
        }
    }

    fn spend_panel_members(&self, w: usize, members: &[&Agent], lines: &mut Vec<Line<'_>>, spend_hits: &mut Vec<Option<tsp::Msg>>) {
        let dim = Style::default().fg(Color::DarkGray);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        lines.push(Line::raw(""));
        for (i, a) in self.spend_members() {
            let shown = self.spend_detail == Some(i);
            let has_tokens = spend_detail_available(a);
            let mark = if shown {
                "▾ "
            } else if has_tokens {
                "▸ "
            } else {
                "  "
            };
            let usage = self.member_usage(a);
            let detail = usage.map_or_else(|| "Usage not recorded".into(), MemberUsage::detail);
            let narrow = detail.width() + a.name.width() + 5 > w;
            let value = Span::raw(if narrow { usage.map_or_else(|| "Unmeasured".into(), MemberUsage::compact) } else { detail.clone() });
            let route = self.spend_member_value(a);
            let left = if self.uses_api(a) {
                format!("{mark}@{} · {}", a.name, spend_context(a))
            } else {
                format!("{mark}@{} · {} · {route}", a.name, spend_context(a))
            };
            let mut room = w.saturating_sub(value.width() + 1);
            let mut cut = left.len();
            for (n, ch) in left.char_indices() {
                let Some(rest) = room.checked_sub(ch.width().unwrap_or(0)) else {
                    cut = n;
                    break;
                };
                room = rest;
            }
            lines.push(Line::from(vec![Span::styled(left[..cut].to_owned(), bold), Span::raw(" ".repeat(room + 1)), value]));
            spend_hits.push(has_tokens.then_some(tsp::Msg::SpendDetail(i)));
            let estimate = self.uses_api(a).then(|| format!("OpenAI API estimate · {route}"));
            for text in [narrow.then_some(detail), estimate].into_iter().flatten() {
                for line in wrap(&text, w.saturating_sub(4).max(1)) {
                    lines.push(Line::styled(format!("    {line}"), dim));
                    spend_hits.push(None);
                }
            }
            if let Some(text) = spend_tokens(a, shown) {
                for line in wrap(&text, w.saturating_sub(4).max(1)) {
                    lines.push(Line::styled(format!("    {line}"), dim));
                    spend_hits.push(None);
                }
            }
        }
        if let Some((label, url)) = self.spend_plan_link(members) {
            let link = format!("{label}: {url}");
            if link.len() <= w {
                lines.push(Line::raw(link));
                spend_hits.push(None);
            } else {
                for line in wrap(&link, w.max(1)) {
                    lines.push(Line::raw(line));
                    spend_hits.push(None);
                }
            }
        }
    }

    fn spend_panel_charts(&self, area: Rect, merges: &[f64], lines: &mut Vec<Line<'static>>, context_hits: &mut Vec<(Rect, usize)>) {
        let w = area.width.saturating_sub(4) as usize;
        let dim = Style::default().fg(Color::DarkGray);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let mut chart = |title: String, values: &[f64], top: f64| {
            lines.push(Line::raw(""));
            lines.push(Line::styled(title, dim));
            lines.push(Line::styled(spark(values, top, w), Style::default().fg(Color::Cyan)));
        };
        if merges.len() > 1 {
            chart(format!("Reported USD per merge · ${:.2} → ${:.2}", merges[0], merges[merges.len() - 1]), merges, 0.0);
        }
        // from the turns kept, so it outlives a restart
        if let Some(&(last, spent)) = self.days.last().filter(|_| self.days.iter().any(|&(_, d)| d > 0.0)) {
            let when = if last == chrono::Local::now().date_naive() { "today".to_owned() } else { last.format("%b %-d").to_string() };
            let days: Vec<f64> = self.days.iter().map(|&(_, d)| d).collect();
            chart(format!("Reported USD by day · {when} ${spent:.2}"), &days, 0.0);
        }
        // every member on one axis, each its own color, as Tern's chart
        let picked = self.context_selection();
        let visible = || self.context_series().filter(|(i, _)| picked.is_empty() || picked.contains(i));
        let charted: Vec<_> = visible().map(|(_, a)| a).collect();
        if !charted.is_empty() {
            let (summary, marked) = contexts_summary(&charted);
            let k: Vec<Vec<f64>> = charted.iter().map(|a| a.contexts.iter().map(|&c| (c / 1000) as f64).collect()).collect();
            let color = |i| SERIES_COLORS[i % SERIES_COLORS.len()];
            let series: Vec<(Color, &[f64])> = visible().zip(&k).map(|((i, _), v)| (color(i), v.as_slice())).collect();
            lines.push(Line::raw(""));
            for line in wrap(&summary, w.max(1)) {
                lines.push(Line::styled(line, dim));
            }
            // its legend, each member's context now, on as many
            // lines as the width needs, so no member's key is cut
            let inner_width = area.width.saturating_sub(2);
            let height = |line: &Line<'_>| -> u16 {
                if line.width() <= inner_width as usize { 1 } else { Paragraph::new(line.clone()).wrap(Wrap { trim: false }).line_count(inner_width) as u16 }
            };
            let mut y = lines.iter().map(height).fold(0u16, u16::saturating_add);
            let (mut legend, mut used) = (Vec::new(), 0);
            for (i, a) in self.context_series() {
                let key = format!("@{} {}K  ", a.name, a.contexts.last().map_or(0, |c| c / 1000));
                let key_w = 2 + key.chars().count();
                if used > 0 && used + key_w > w {
                    let line = Line::from(std::mem::take(&mut legend));
                    y = y.saturating_add(height(&line));
                    lines.push(line);
                    used = 0;
                }
                let selected = picked.contains(&i);
                let style = if selected {
                    bold
                } else if picked.is_empty() {
                    Style::default()
                } else {
                    dim
                };
                legend.push(Span::styled("● ", style.fg(if picked.is_empty() || selected { color(i) } else { Color::DarkGray })));
                legend.push(Span::styled(key, style));
                context_hits.push((Rect::new(used as u16, y, key_w as u16 - 2, 1), i));
                used += key_w;
            }
            lines.push(Line::from(legend));
            lines.extend(plot(&series, marked.then_some((COMPACT_AT / 1000) as f64), "K", w, 6));
        }
        self.spend.activity.terminal(w, lines);
    }

    fn spend_panel_totals(&self, w: usize, members: &[&Agent], merges: &[f64], tasks: &[f64], lines: &mut Vec<Line<'_>>) {
        let dim = Style::default().fg(Color::DarkGray);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        let usage = self.group_usage(members.iter().copied());
        let unmeasured = usage.unmeasured;
        if usage.usd.is_some() || !merges.is_empty() || !tasks.is_empty() || self.days.iter().any(|&(_, n)| n > 0.0) {
            lines.extend(wrap(REPORTED_USD_SCOPE, w.max(1)).into_iter().map(|s| Line::styled(s, dim)));
        }
        let usage = usage.compact();
        if !usage.is_empty() {
            lines.push(Line::styled(format!("Usage · {usage}"), bold));
        } else if unmeasured > 0 {
            lines.push(Line::styled(format!("Usage · {unmeasured} unmeasured"), bold));
        }
        for (period, v) in [("merge", merges), ("task", tasks)].into_iter().filter(|(_, v)| !v.is_empty()) {
            lines.push(Line::styled(format!("Reported USD per {period} · ${:.2} (mean of {})", mean(v), v.len()), dim));
        }
        // a section per provider under its heading, of the login
        // used now; one with nothing to show has none
        for (company, section) in self.spend_sections(members) {
            if section.is_empty() {
                continue;
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled(company, bold));
            for line in section {
                match line {
                    SpendLine::Text { text, dim: faint, warn, .. } => {
                        let style = if warn {
                            Style::default().fg(Color::Yellow)
                        } else if faint {
                            dim
                        } else {
                            Style::default()
                        };
                        for line in wrap(&text, w.max(1)) {
                            lines.push(Line::styled(line, style));
                        }
                    }
                    // the account's limits as the last call or query left
                    // them; gray once the reset has passed, as the share is old
                    SpendLine::Limit { window, used, resets, .. } => {
                        let mut reset = String::new();
                        let (stale, _) = limit_reset(&mut reset, resets, false);
                        let color = if stale {
                            Color::DarkGray
                        } else if used >= 0.9 {
                            Color::Red
                        } else if used >= 0.75 {
                            Color::Yellow
                        } else {
                            Color::Cyan
                        };
                        let mut row = vec![
                            Span::raw(format!("{window} limit  ")),
                            Span::styled(meter(used, 20), Style::default().fg(color)),
                            Span::raw(format!(" {:.0}%", used * 100.0)),
                        ];
                        if !reset.is_empty() {
                            row.push(Span::styled(reset, dim));
                        }
                        lines.push(Line::from(row));
                    }
                }
            }
        }
    }

    fn inbox_panel_lines(&self, area: Rect, scroll: &mut u16, lines: &mut Vec<Line<'_>>) -> &'static str {
        let rows = self.inbox_rows();
        let dim = Style::default().fg(Color::DarkGray);
        // the list may have shrunk under the pick: its last row is picked
        *scroll = tsp::picked(*scroll, rows.len()) as u16;
        for (n, row) in rows.into_iter().enumerate() {
            let mut head = vec![Span::styled(if n == *scroll as usize { "› " } else { "  " }, Style::default().fg(Color::Cyan))];
            // unread with a dot, in bold and "new", as a mail
            // list's; read ones quiet; a decision says what it waits
            // for until it is made
            if row.unread {
                head.push(Span::styled("● ", Style::default().fg(Color::Cyan)));
                head.push(Span::styled(row.label(), Style::default().add_modifier(Modifier::BOLD)));
            } else {
                head.push(Span::styled(row.label(), Style::default().fg(Color::Gray)));
            }
            let at = row.age.as_deref().unwrap_or(&self.entries[row.entry].at);
            match row.waits().or(row.unread.then_some("new")) {
                Some(w) => {
                    head.push(Span::styled(format!("  {w}"), Style::default().fg(Color::Yellow)));
                    head.push(Span::styled(format!(" · {at}"), dim));
                }
                None => head.push(Span::styled(format!("  {at}"), dim)),
            }
            lines.push(Line::from(head));
            lines.push(Line::styled(format!("    {}", cut(&row.first, area.width.saturating_sub(8) as usize)), dim));
        }
        if lines.is_empty() {
            lines.push(Line::raw("Nothing for you yet"));
            lines.push(Line::styled("Posts that mention you show here.", dim));
        }
        " My messages · ↑↓ pick · Enter opens · Esc closes "
    }

    fn conversation_panel_lines(&self, i: usize, area: Rect, board: &str, lines: &mut Vec<Line<'_>>) -> &'static str {
        let w = area.width.saturating_sub(4) as usize;
        for (id, _, title) in board.lines().filter_map(board_item) {
            if task_wait_question(title) == self.surface.task_wait_reply.or(Some(self.entries[i].post))
                && let Some(reason) = task_title_wait(title).1
            {
                lines.push(Line::styled(format!("Task {id} · {reason}"), Style::default().fg(Color::DarkGray)));
            }
        }
        for (j, time, body) in self.conversation(i) {
            let who = &self.entries[j].who;
            let (name, style) = match self.entries[j].kind {
                Kind::Mine => ("you".to_owned(), Style::default().fg(Color::Cyan)),
                _ => (format!("@{who}"), Style::default().fg(name_color(who))),
            };
            lines.push(Line::from(vec![
                Span::styled(name, style.add_modifier(Modifier::BOLD)),
                Span::styled(format!("  {time}"), Style::default().fg(Color::DarkGray)),
            ]));
            lines.extend(md::render(&body, w, Style::default()).into_iter().map(|l| Line::from([vec![Span::raw("  ")], l].concat())));
            lines.push(Line::raw(""));
        }
        lines.pop();
        if self.plan_in(i).is_some() {
            " My messages · Ctrl+R review the plan · Esc back · Ctrl+G show in stream · PgUp PgDn scroll "
        } else {
            " My messages · Esc back · Ctrl+G show in stream · PgUp PgDn scroll "
        }
    }

    fn task_panel_lines(&self, board: &str, lines: &mut Vec<Line<'_>>) -> &'static str {
        // Tern's checklist: a phase for each task with parts, open parts
        // first. Other tasks have their own phase. Notes show the holder
        // and measurements.
        let phases = {
            let mut cache = self.phases.borrow_mut();
            if cache.0 != board {
                *cache = (board.to_owned(), self.board_phases(board));
            }
            cache.1.clone()
        };
        let dim = Style::default().fg(Color::DarkGray);
        for phase in phases.as_ref().and_then(|p| p.as_array()).into_iter().flatten() {
            let items = phase["items"].as_array().map_or(&[][..], Vec::as_slice);
            if let Some(title) = phase["title"].as_str() {
                let done = items.iter().filter(|i| i["status"] == "done").count();
                lines.push(Line::from(vec![
                    Span::styled(title.to_owned(), Style::default().add_modifier(Modifier::BOLD)),
                    Span::styled(format!("  {done}/{} done", items.len()), dim),
                ]));
            }
            for item in items {
                let (mark, style) = match item["status"].as_str() {
                    Some("done") => ("✓", Style::default().fg(Color::Green)),
                    Some("dropped") => ("✗", dim),
                    Some("active") => ("◐", Style::default().fg(Color::Yellow)),
                    _ => ("○", Style::default().fg(Color::Gray)),
                };
                let text = item["text"].as_str().unwrap_or_default().to_owned();
                let text_style = if item["status"] == "dropped" { dim.add_modifier(Modifier::CROSSED_OUT) } else { Style::default() };
                lines.push(Line::from(vec![Span::styled(format!("  {mark} "), style), Span::styled(text, text_style)]));
                if let Some(note) = item["note"].as_str() {
                    let style = if note.starts_with('@') || note == "open" { state_style(note) } else { dim };
                    lines.push(Line::styled(format!("      {note}"), style));
                }
            }
            lines.push(Line::raw(""));
        }
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            lines.push(Line::from(vec![
                Span::styled(format!("poll {id}  "), Style::default().add_modifier(Modifier::BOLD)),
                Span::styled(format!("{voted} voted"), Style::default().fg(Color::Cyan)),
            ]));
            lines.push(Line::raw(format!("  {question}")));
            lines.push(Line::raw(""));
        }
        if lines.is_empty() {
            lines.push(Line::raw("no open tasks"));
        }
        if board.lines().filter_map(board_item).any(|(_, _, title)| task_wait_question(title).is_some()) {
            " Tasks · Ctrl+P My messages · ↑↓ scroll · Esc closes "
        } else {
            " Tasks · ↑↓ scroll · Esc closes "
        }
    }
}

impl TerminalApp {
    pub(super) fn draw_member_command(&self, frame: &mut Frame, room: Rect, at: usize) {
        let Some(pick) = &self.member_command else { return };
        let (title, keys) = match pick.action {
            Action::Stop => ("Stop a member", "↑↓ pick · Enter stops · Esc closes"),
            Action::Compact => ("Compact a member's conversation", "↑↓ pick · Enter compacts · Esc closes"),
            Action::Rewind => ("Rewind a member", "↑↓ pick · Enter opens · Esc closes"),
        };
        let area = Rect { height: room.height.min((pick.names.len() + 3).min(u16::MAX as usize) as u16), ..room };
        let visible = usize::from(area.height.saturating_sub(3));
        let first = (at + 1).saturating_sub(visible);
        let mut lines: Vec<_> =
            pick.names.iter().enumerate().skip(first).take(visible).map(|(i, n)| Line::raw(format!("{} @{n}", if at == i { "❯" } else { " " }))).collect();
        lines.push(Line::raw(keys));
        frame.render_widget(Clear, area);
        self.paint_panel(frame, area, lines, Some(Block::default().borders(Borders::ALL).title(hint(title, area.width))), 0, false);
    }
}
