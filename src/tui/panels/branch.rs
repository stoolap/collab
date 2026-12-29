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

//! The Branch panel: the members' branches, the last commits and the pull
//! requests, and the picked one's change.

use super::*;

impl TerminalApp {
    /// The Branch panel's rows, as tern's picker lists them: the members'
    /// branches (what each works on, ahead and behind, edited, ready), the
    /// main checkout's last commits (whose, which task, how long ago; "N
    /// more" for the rest) and the pull requests members opened. Each its
    /// id, as `pick_branch_row` takes it, or none for a group's head.
    pub(crate) fn branch_rows(&self) -> Vec<(Option<String>, Line<'static>)> {
        let (commits, dirty) = match &self.log {
            Some((c, d, _)) => (c.as_slice(), Some(d)),
            None => (&[][..], None),
        };
        let now = chrono::Utc::now().timestamp();
        let age = |at: &str| at.parse::<i64>().map_or(String::new(), |t| tsp::short_age(now - t));
        let dim = Style::default().fg(Color::DarkGray);
        let group = |label: &str, n: usize| (None, Line::styled(format!("{label} ({n})"), dim.add_modifier(Modifier::BOLD)));
        let ready = self.hub.ready();
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let tasks: Vec<_> = board.lines().filter_map(board_item).collect();
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let mut rows = vec![group("Members", members.len())];
        for a in members {
            let me = format!("@{}", a.name);
            let held: Vec<_> = tasks.iter().filter(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str())).collect();
            let reviews = tasks.iter().find(|(_, state, _)| state.ends_with(&format!("in review by {me}")));
            let what = match (held.first(), reviews) {
                (Some((n, _, title)), _) if held.len() > 1 => format!("task {n} · {} +{}", part_of(title).1, held.len() - 1),
                (Some((n, _, title)), _) => format!("task {n} · {}", part_of(title).1),
                (None, Some((n, state, _))) => format!("reviews task {n} of {}", state.split(',').next().unwrap_or_default()),
                (None, None) => "no task".into(),
            };
            let mut spans =
                vec![Span::styled(me.clone(), Style::default().fg(name_color(&a.name)).add_modifier(Modifier::BOLD)), Span::raw(format!("  {what}"))];
            let mut badge = |text: String, color: Color| spans.push(Span::styled(format!("  {text}"), Style::default().fg(color)));
            if let Some((_, by)) = held.first().and_then(|(_, state, _)| state.split_once(", in review by ")) {
                badge(format!("review {by}"), Color::Cyan);
            }
            if let (Some(_), Some((n, _, _))) = (held.first(), reviews) {
                badge(format!("reviews {n}"), Color::Cyan);
            }
            let (ahead, behind) = self.branches.get(&a.name).copied().unwrap_or_default();
            let edited = dirty.and_then(|d| d.get(&a.name)).copied();
            let waits = ready.iter().any(|(n, _)| *n == a.name);
            if ahead > 0 {
                badge(format!("↑{ahead}"), Color::Green);
            }
            if behind > 0 {
                badge(format!("↓{behind}"), Color::Yellow);
            }
            if let Some(edited) = edited.filter(|&n| n > 0) {
                badge(format!("{edited} edited"), Color::Yellow);
            }
            if waits {
                badge("ready".into(), Color::Green);
            }
            if edited == Some(0) && ahead == 0 && behind == 0 && !waits && spans.len() == 2 {
                spans.push(Span::styled("  up to date", dim));
            }
            rows.push((Some(format!("m:{}", a.name)), Line::from(spans)));
        }
        rows.push(group("Recent commits", commits.len()));
        let shown = self.commits_shown(commits.len());
        for Commit { short, who, when, subject, .. } in &commits[..shown] {
            let (subject, task) = tsp::commit_parts(subject);
            let who = task.map_or(who.clone(), |t| format!("{who} · {t}"));
            let line = Line::from(vec![
                Span::styled(format!("{short}  "), dim),
                Span::raw(subject),
                Span::styled(format!("  {who}"), Style::default().fg(Color::Gray)),
                Span::styled(format!("  {}", age(when)), dim),
            ]);
            rows.push((Some(format!("c:{short}")), line));
        }
        if shown < commits.len() {
            rows.push((Some("c:more".into()), Line::styled(format!("{} more", commits.len() - shown), Style::default().fg(Color::Cyan))));
        }
        if !self.prs().is_empty() {
            rows.push(group("Pull requests", self.prs().len()));
        }
        for [n, who, url, when] in self.prs() {
            let (title, state) = self.pr_said(url, who);
            let color = match state.as_str() {
                "open" => Color::Green,
                "merged" => Color::Magenta,
                _ => Color::Red,
            };
            let mut spans = vec![Span::raw(if title.is_empty() { format!("#{n}") } else { format!("#{n} {title}") })];
            if !state.is_empty() {
                spans.push(Span::styled(format!("  {state}"), Style::default().fg(color)));
            }
            spans.push(Span::styled(format!("  @{who}"), Style::default().fg(Color::Gray)));
            spans.push(Span::styled(format!("  {}", age(when)), dim));
            rows.push((Some(format!("p:{n}")), Line::from(spans)));
        }
        rows
    }
    /// The Branch panel, as tern's picker: the rows at the left, the picked
    /// one's change file by file (or a pull request's summary) at the
    /// right, `scroll` lines down; m merges a branch that waits.
    pub(in crate::tui) fn draw_branch(&self, f: &mut Frame, area: Rect, scroll: u16) {
        let dim = Style::default().fg(Color::DarkGray);
        let head = self.log.as_ref().map_or(self.head.as_str(), |l| l.2.as_str());
        let ready = self.branch_pick.strip_prefix("m:").is_some_and(|n| self.hub.ready().iter().any(|(r, _)| r == n));
        let rows = self.branch_rows();
        if rows.iter().all(|(id, _)| id.is_none()) {
            return self.draw_empty(f, area, head, if self.branch_reading() { "Reading changes…" } else { empty::BRANCHES }, key_lines::NOTHING);
        }
        let reading = if self.branch_reading() { " · Reading changes…" } else { "" };
        let block = window(&format!("{head}{reading}"), key_lines::branch(ready), area.width);
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [left, right] = Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)]).areas(inner);
        let at = rows.iter().position(|(id, _)| id.as_deref() == Some(self.branch_pick.as_str())).unwrap_or(0);
        // a row wider than its column cuts its longest part, the title,
        // with "…", so who and when stay on it (the border takes a cell)
        let room = (left.width as usize).saturating_sub(1);
        let fit = |mut l: Line<'static>| {
            let over = l.width().saturating_sub(room);
            if let Some(s) = l.spans.iter_mut().max_by_key(|s| s.width()).filter(|_| over > 0) {
                s.content = cut(&s.content, s.width().saturating_sub(over + 1)).into();
            }
            l
        };
        let top = at.saturating_sub(left.height.saturating_sub(1) as usize);
        // a click picks a row, as ↑↓ do; on "N more" it lists the rest
        self.hit_rows(left, top, 1, rows.iter().map(|(id, _)| id.clone().map(tsp::Msg::BranchPick)));
        let lines: Vec<Line> = rows.into_iter().enumerate().map(|(n, (_, l))| if n == at { fit(l).patch_style(Modifier::REVERSED) } else { fit(l) }).collect();
        self.paint_panel(f, left, lines, Some(Block::default().borders(Borders::RIGHT).border_style(dim)), top.min(u16::MAX as usize) as u16, false);
        let mut lines = Vec::new();
        if let Some(n) = self.branch_pick.strip_prefix("p:") {
            if let Some([_, who, url, _]) = self.pr(n) {
                let (title, state) = self.pr_said(url, who);
                lines.push(Line::styled(format!("#{n} {title}"), Style::default().add_modifier(Modifier::BOLD)));
                lines.push(Line::raw(if state.is_empty() { format!("@{who}") } else { format!("@{who} · {state}") }));
                lines.push(Line::styled(url.clone(), Style::default().fg(Color::Cyan)));
            }
        } else if self.branch_pick != "c:more"
            && let Some(note) = self.branch_preview_note()
        {
            lines.extend(wrap(note, (right.width as usize).saturating_sub(2).max(1)).into_iter().map(|line| Line::styled(line, dim)));
        } else {
            let files = self.diff.as_ref().filter(|d| d.0.is_none() && d.1 == self.branch_pick).map_or(&[][..], |d| d.2.as_slice());
            if files.is_empty() && self.branch_pick != "c:more" {
                let what = if self.branch_pick.starts_with("m:") { "Nothing changed against the main checkout" } else { "This commit changes no file" };
                lines.push(Line::styled(what, dim));
            }
            // each file's name over its change, its lines numbered as the
            // Diff panel's
            for (path, patch, stat) in files {
                lines.push(Line::from([vec![Span::styled(format!("{path} "), Style::default().add_modifier(Modifier::BOLD))], stat_spans(stat)].concat()));
                let rows = tsp::patch_rows(patch);
                let digits = rows.iter().filter_map(|r| r.1).max().unwrap_or(1).to_string().len();
                for (mark, num, text) in rows {
                    lines.push(match num {
                        None => hunk_head(&text),
                        Some(n) => {
                            let mut line = diff_line_for(
                                Mark::of(mark),
                                text,
                                (right.width as usize).saturating_sub(digits + 3),
                                crate::text::syntax::lang(path),
                                self.light,
                            );
                            line.spans.insert(0, Span::styled(format!("{n:>digits$} "), dim));
                            line
                        }
                    });
                }
                lines.push(Line::raw(""));
            }
        }
        // the wheel and PgDn scroll the change as far as its last line
        let end = lines.len().saturating_sub(right.height as usize).min(u16::MAX as usize) as u16;
        self.panel_end.set(end);
        self.paint_panel(f, right.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 }), lines, None, scroll.min(end), false);
    }
}
