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

//! The pickers of a member's settings: the Members window, /model, /effort
//! and /rewind, and the sessions of /spawn --resume.

use super::*;

impl TerminalApp {
    /// Why the model list lacks a provider's models, and the rows it takes
    /// `width` cells wide, one free at each side, with the blank row under
    /// it; none: no row.
    fn models_notice_lines(&self, width: u16) -> (Vec<Line<'static>>, u16) {
        let Some([title, next, detail]) = self.models_notice() else { return (Vec::new(), 0) };
        let lines = setup_terminal::notice_lines(title, next, Some(detail.into()));
        let rows = Paragraph::new(lines.clone()).wrap(Wrap { trim: false }).line_count(width.saturating_sub(2)) as u16;
        (lines, rows + 1)
    }

    /// Paints the notice over the top `rows` of `area`; gives the rest.
    fn paint_models_notice(&self, f: &mut Frame, area: Rect, (notice, rows): (Vec<Line<'static>>, u16)) -> Rect {
        if notice.is_empty() {
            return area;
        }
        let rows = rows.min(area.height.saturating_sub(1));
        let at = Rect { height: rows, ..area }.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 });
        self.paint_panel(f, at, notice, None, 0, true);
        Rect { y: area.y + rows, height: area.height - rows, ..area }
    }

    /// The Members window, as tern's: the members at the left, each by a
    /// dot of its state; the picked one's models, the one it runs on
    /// checked and `at` the row picked; its effort under them, a bar
    /// filled up to its level; what it does in full at the right.
    pub(crate) fn draw_members(&self, f: &mut Frame, area: Rect, at: usize) {
        let dim = Style::default().fg(Color::DarkGray);
        let members: Vec<(usize, &Agent)> = self.agents.iter().enumerate().filter(|(_, a)| !a.removed).collect();
        let picked = members.iter().position(|(_, a)| Some(&a.name) == self.crew.as_ref()).unwrap_or(0);
        let Some(&(i, a)) = members.get(picked) else { return self.draw_empty(f, area, "Members", empty::MEMBERS, key_lines::NOTHING) };
        let model = a.model.as_deref().unwrap_or("default");
        let effort = a.effort.as_deref().unwrap_or("default");
        let speed = a.speed.map_or(String::new(), |s| format!(" · {}", s.name()));
        let route = if a.harness.features().billing != harness::Billing::Collab {
            ""
        } else if self.uses_api(a) {
            " · API"
        } else {
            " · plan"
        };
        let title = format!("Members · @{} runs on {} at {effort} effort{speed}{route}", a.name, self.model_of(i));
        let block = window(&title, key_lines::MEMBERS, area.width);
        let names: Vec<Line> = members
            .iter()
            .enumerate()
            .map(|(n, (_, a))| {
                let (dot, color) = dot(a);
                let mut line = Line::from(vec![Span::styled(format!("{dot} "), Style::default().fg(color)), Span::raw(format!("@{}", a.name))]);
                // its role, dim after its name
                if let Some(r) = self.hub.role(&a.name) {
                    line.push_span(Span::styled(format!(" {}", r.name()), dim));
                }
                if n == picked { line.patch_style(Modifier::REVERSED | Modifier::BOLD) } else { line }
            })
            .collect();
        let mut switch_note = None;
        let mut rows: Vec<Line> = self
            .picker_models()
            .enumerate()
            .map(|(n, (m, name))| {
                if n == at {
                    switch_note = self.other_switch_note(i, &m);
                }
                let mark = if m == model { Span::styled(" ✓ ", Style::default().fg(Color::Green)) } else { Span::raw("   ") };
                let (label, detail) = if sign_in_choice(&m).is_some() || m == model_picker::EXTERNAL_STATUS {
                    (name, String::new())
                } else {
                    let detail =
                        if m == "default" { self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")) } else { name };
                    (shown(&m), detail)
                };
                let width = 21.max(label.len() + usize::from(!detail.is_empty()));
                let line = Line::from(vec![mark, Span::raw(format!("{label:<width$}")), Span::styled(detail, dim)]);
                if n == at { line.patch_style(Modifier::REVERSED) } else { line }
            })
            .collect();
        // its effort a bar filled up to its level, the levels under it, each
        // STEP wide; default leaves the bar empty
        const STEP: usize = 8;
        let (efforts, choice) = (self.efforts_of(i), effort_on(a));
        let levels = efforts_for(a.harness).len() - 1;
        let on = efforts.iter().position(|&e| e == effort).filter(|&n| n < levels).map_or(0, |n| n + 1);
        let cyan = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
        let what = if a.auto_effort { effort_said(a) } else { super::members_effort_label(a.harness, effort, "default · Claude Code's own").to_owned() };
        rows.push(Line::raw(""));
        rows.push(Line::from(vec![Span::styled(" Effort  ", dim), Span::styled(what, cyan), Span::styled(speed, cyan)]));
        rows.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("━".repeat(on * STEP), Style::default().fg(Color::Cyan)),
            Span::styled("─".repeat((levels - on) * STEP), dim),
        ]));
        let bar_row = rows.len() - 1;
        let mut names_row = vec![Span::raw(" ")];
        for &e in &efforts {
            names_row.push(Span::styled(format!("{e:<STEP$}"), if e == choice { cyan } else { dim }));
        }
        // one blank after the last: more take the facts' room
        if let Some(last) = names_row.last_mut() {
            last.content = format!("{} ", last.content.trim_end()).into();
        }
        rows.push(Line::from(names_row));
        if efforts.contains(&"auto") {
            rows.push(Line::styled(format!(" {AUTO_HINT}"), dim));
        }
        // its role, picked as its effort; none: collab picks as before
        let role = self.hub.role(&a.name);
        rows.push(Line::raw(""));
        let role_row = rows.len();
        let mut role_spans = vec![Span::styled(" Role    ", dim)];
        let mut role_hits = Vec::new();
        let mut x = 9;
        for r in ROLES {
            let label = r.map_or("none", Role::name);
            role_hits.push((x, label.len() as u16, r));
            role_spans.push(Span::styled(format!("{label}  "), if r == role { cyan } else { dim }));
            x += label.len() as u16 + 2;
        }
        rows.push(Line::from(role_spans));
        // each column as wide as its lines, the facts the rest; the panel
        // as high as its longest column
        let rail_w = names.iter().map(|l| l.width() as u16 + 2).max().unwrap_or(8);
        let models_w = rows.iter().map(|l| l.width() as u16 + 1).max().unwrap_or(10);
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let facts_w = area.width.saturating_sub(2 + rail_w + models_w + 2);
        let mut facts = self.member_facts(a, &board, facts_w as usize);
        if let Some(note) = switch_note {
            facts.insert(0, Line::styled(note, dim));
        }
        let notice = self.models_notice_lines(area.width.saturating_sub(2));
        let high = names.len().max(rows.len()).max(Paragraph::new(facts.clone()).wrap(Wrap { trim: false }).line_count(facts_w)) as u16 + notice.1 + 2;
        let area = Rect { height: area.height.min(high), ..area };
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        // the whole width: beside the models it has a few cells
        let inner = self.paint_models_notice(f, inner, notice);
        let [rail, models, facts_area] = Layout::horizontal([Constraint::Length(rail_w), Constraint::Length(models_w), Constraint::Min(9)]).areas(inner);
        self.paint_panel(f, rail, names, Some(Block::default().borders(Borders::RIGHT).border_style(dim)), 0, false);
        let height = usize::from(models.height);
        let top = at.saturating_sub(height.saturating_sub(1));
        self.paint_panel(f, models, rows, Some(Block::default().borders(Borders::RIGHT).border_style(dim)), top as u16, false);
        // a click on a member picks it, as Tab; on a model it switches to it
        self.hit_rows(rail, 0, 1, members.iter().map(|(_, a)| Some(tsp::Msg::Crew(a.name.clone()))));
        self.hit_rows(models, 0, 1, self.picker_models().skip(top).map(|(m, _)| (m != model_picker::EXTERNAL_STATUS).then_some(tsp::Msg::SetModel(i, m))));
        // a click on a level, on its bar or its name, sets it
        if let Some(row) = bar_row.checked_sub(top).filter(|&row| row + 2 <= height) {
            for (n, &e) in efforts.iter().enumerate() {
                let x = 1 + (n * STEP) as u16;
                let rect = Rect { x: models.x + x, y: models.y + row as u16, width: (STEP as u16).min(models.width.saturating_sub(x)), height: 2 };
                self.hit(rect, tsp::Msg::SetEffort(i, e.to_owned()));
            }
        }
        if let Some(row) = role_row.checked_sub(top).filter(|&row| row < height) {
            for (x, w, r) in role_hits {
                let rect = Rect { x: models.x + x, y: models.y + row as u16, width: w.min(models.width.saturating_sub(x)), height: 1 };
                self.hit(rect, tsp::Msg::SetRole(i, r));
            }
        }
        self.paint_panel(f, facts_area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 }), facts, None, 0, true);
    }

    /// The /model, /effort and /rewind pickers, as tern's: a member's
    /// models, the one it is on checked; its effort levels, each with a bar
    /// of its depth; its messages newest first, the picked one whole
    /// beside them. `at` is the row picked.
    pub(crate) fn draw_pick(&self, f: &mut Frame, area: Rect, open: Panel, at: usize) {
        let dim = Style::default().fg(Color::DarkGray);
        let (Panel::Model(i) | Panel::Effort(i) | Panel::Rewind(i)) = open else { return };
        let a = &self.agents[i];
        // asking, the row of the message asked about: a message since moves it
        let at = match (open, self.rewind_ask) {
            (Panel::Rewind(_), Some((k, _))) => a.turns.len().saturating_sub(1 + k),
            _ => at,
        };
        let mark = |on: bool| if on { Span::styled("✓ ", Style::default().fg(Color::Green)) } else { Span::raw("  ") };
        let (title, sub, rows): (String, String, Vec<Line>) = match open {
            Panel::Model(_) => {
                let on = a.model.as_deref().unwrap_or("default");
                let mut switch_note = None;
                let rows = self
                    .picker_models()
                    .enumerate()
                    .map(|(n, (m, name))| {
                        if n == at {
                            switch_note = self.other_switch_note(i, &m);
                        }
                        if sign_in_choice(&m).is_some() || m == model_picker::EXTERNAL_STATUS {
                            return Line::raw(format!("  {name}"));
                        }
                        let mut detail = match m.as_str() {
                            "default" => self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")),
                            _ => name,
                        };
                        if m == on {
                            detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                        }
                        let label = shown(&m);
                        let width = 21.max(label.len() + usize::from(!detail.is_empty()));
                        Line::from(vec![mark(m == on), Span::raw(format!("{label:<width$}")), Span::styled(detail, dim)])
                    })
                    .collect();
                let sub = switch_note.unwrap_or_else(|| self.model_picker_hint(i));
                (format!(" Model · @{} ", a.name), sub, rows)
            }
            Panel::Effort(_) => {
                let on = effort_on(a);
                let levels = efforts_for(a.harness).len() - 1;
                let rows = self
                    .efforts_of(i)
                    .iter()
                    .enumerate()
                    .map(|(n, &e)| {
                        // a bar of its depth; default and auto none
                        let bar = if n >= levels { String::new() } else { format!("{:<8}", "▮".repeat((n + 1) * 8 / levels)) };
                        let mut detail = self.effort_detail(i, e);
                        if e == on {
                            detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                        }
                        Line::from(vec![
                            mark(e == on),
                            Span::raw(format!("{e:<10}")),
                            Span::styled(format!("{bar:<9}"), Style::default().fg(Color::Cyan)),
                            Span::styled(detail, dim),
                        ])
                    })
                    .collect();
                (format!(" Effort · @{} ", a.name), self.effort_subtitle(i).into(), rows)
            }
            _ => {
                let rows = a.turns.iter().rev().map(|t| Line::from(vec![Span::styled(format!("{} ", t.at), dim), Span::raw(first_line(&t.text))])).collect();
                let sub = match self.rewind_ask {
                    Some((k, _)) => self.rewind_question(i, k),
                    None => "Back to before a message; files stay as they are".into(),
                };
                (format!(" Rewind @{} ", a.name), sub, rows)
            }
        };
        if rows.is_empty() {
            return self.draw_empty(f, area, &title, empty::REWIND, key_lines::NOTHING);
        }
        let ask = matches!(open, Panel::Rewind(_)) && self.rewind_ask.is_some();
        let keys = match open {
            _ if ask => key_lines::REWIND_ASK,
            Panel::Model(_) => key_lines::MODEL,
            Panel::Effort(_) => key_lines::EFFORT,
            _ => key_lines::REWIND,
        };
        let block = window(&title, keys, area.width);
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [sub_area, _, mut body] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        let mut sub = sub;
        if matches!(open, Panel::Model(_)) {
            body = self.paint_models_notice(f, body, self.models_notice_lines(inner.width));
            sub.insert(0, ' ');
        }
        self.paint_panel(f, sub_area, Line::styled(sub, if ask { Style::default().fg(Color::Red) } else { dim }), None, 0, false);
        let (list, preview) = match open {
            Panel::Rewind(_) => {
                let [l, r] = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(body);
                (l, Some(r))
            }
            _ => (body, None),
        };
        let rows: Vec<Line> = rows.into_iter().enumerate().map(|(n, l)| if n == at { l.patch_style(Modifier::REVERSED) } else { l }).collect();
        let top = at.saturating_sub(list.height.saturating_sub(1) as usize);
        let border = if preview.is_some() { Borders::RIGHT } else { Borders::NONE };
        self.paint_panel(f, list, rows, Some(Block::default().borders(border).border_style(dim)), top.min(u16::MAX as usize) as u16, false);
        if matches!(open, Panel::Model(_)) {
            self.hit_rows(list, 0, 1, self.picker_models().skip(top).map(|(m, _)| (m != model_picker::EXTERNAL_STATUS).then_some(tsp::Msg::Model(m))));
        }
        if let (Some(r), Some(t)) = (preview, a.turns.len().checked_sub(1 + at).and_then(|k| a.turns.get(k))) {
            self.paint_panel(f, r.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 }), t.text.as_str(), None, 0, true);
        }
    }

    /// The /spawn --resume picker, as tern's: a session a row, when it last
    /// changed, the start of its id and its title. `at` is the row picked.
    pub(in crate::tui) fn draw_sessions(&self, f: &mut Frame, area: Rect, at: usize) {
        let Some(pick) = &self.session_pick else { return };
        let rows = pick.rows.as_deref().unwrap_or_default();
        if rows.is_empty() {
            let text = if pick.rows.is_none() { pick.subtitle() } else { empty::SESSIONS };
            return self.draw_empty(f, area, &pick.title(), text, key_lines::NOTHING);
        }
        let dim = Style::default().fg(Color::DarkGray);
        let block = window(&pick.title(), key_lines::SESSIONS, area.width);
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [sub, _, list] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        self.paint_panel(f, sub, Line::styled(pick.subtitle(), dim), None, 0, false);
        let width = usize::from(list.width).saturating_sub(20);
        let lines: Vec<Line> = rows
            .iter()
            .enumerate()
            .map(|(n, s)| {
                let line = Line::from(vec![
                    Span::styled(format!("{:>8}  {}  ", claude_sessions::changed(s), claude_sessions::short(&s.id)), dim),
                    Span::raw(cut(&s.title, width.saturating_sub(1))),
                ]);
                if n == at { line.patch_style(Modifier::REVERSED) } else { line }
            })
            .collect();
        let top = at.saturating_sub(usize::from(list.height).saturating_sub(1));
        self.paint_panel(f, list, lines, None, top.min(usize::from(u16::MAX)) as u16, false);
        // a click picks a row, as ↑↓ do
        self.hit_rows(list, top, 1, rows.iter().map(|s| Some(tsp::Msg::SessionPick(s.id.clone()))));
    }
}
