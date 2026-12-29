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

//! One member: its facts, the tray's peek at it, its sheet and a
//! subagent's steps.

use super::*;
use crate::runtime::worktree;

impl TerminalApp {
    /// Member `a` in full: what it does and for how long, its context,
    /// spend and branch, and the tasks it holds or reviews on `board`;
    /// the facts a line each when one line of `width` holds them not.
    pub(crate) fn member_facts(&self, a: &Agent, board: &str, width: usize) -> Vec<Line<'static>> {
        let dim = Style::default().fg(Color::DarkGray);
        let (dot, color) = dot(a);
        let mut head = vec![
            Span::styled(format!("{dot} "), Style::default().fg(color)),
            Span::styled(a.name.clone(), Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(format!("  {}", screen_activity(a)), Style::default().fg(Color::Gray)),
        ];
        if let Some(t) = a.doing_for() {
            head.push(Span::styled(format!("  for {}", elapsed(t.elapsed())), Style::default().fg(Color::Yellow)));
        }
        let mut lines = vec![Line::from(head)];
        let mut facts: Vec<Vec<Span<'static>>> = Vec::new();
        if let Some((text, style)) = context_span(a.context, a.window) {
            let mut context = vec![Span::styled("context ", dim), Span::styled(text, style)];
            if a.window > 0 {
                context.push(Span::styled(format!(" ({} tokens)", of_window(a)), dim));
            }
            facts.push(context);
        } else if compacted(a) {
            facts.push(vec![Span::styled("context compacted", dim)]);
        }
        facts.extend(self.other_model_facts(a).map(|note| vec![Span::styled(note, dim)]));
        facts.push(vec![Span::styled(self.usage_words(a, MemberUsage::detail).unwrap_or_else(|| self.usage_detail(a)), dim)]);
        if let Some(calls) = requests(a) {
            facts.push(vec![Span::styled(calls, dim)]);
        }
        if self.uses_api(a) {
            if let Some(cost) = self.spend_api(a) {
                facts.push(vec![Span::styled(format!("OpenAI API estimate · {cost}"), dim)]);
            }
            if let Some(limits) = self.openai_limits(a) {
                facts.push(vec![Span::styled(limits, dim)]);
            }
        } else {
            if let Some(plan) = a.harness.features().plan_price {
                facts.push(vec![Span::styled(plan, dim)]);
            }
            if a.harness.features().billing == harness::Billing::Collab
                && let Some(provider) = Provider::for_kind(a.harness)
            {
                let (label, url) = provider.manage_usage();
                facts.push(vec![Span::styled(format!("{label}: {url}"), dim)]);
            }
        }
        if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
            facts.push(vec![Span::styled(worktree::branch(&a.name).to_string(), dim), Span::styled(format!(" {}", ahead_behind(ahead, behind)), dim)]);
        }
        // one line where it fits; else a fact a line, each under the name
        // rather than wrapped to the column's edge, and a fact too long
        // for its line has its last part on the next, further in
        let one: usize = 2 + facts.iter().map(|f| f.iter().map(|s| s.width()).sum::<usize>()).sum::<usize>() + 3 * (facts.len() - 1);
        if one <= width {
            let mut line = vec![Span::raw("  ")];
            for (n, f) in facts.into_iter().enumerate() {
                if n > 0 {
                    line.push(Span::styled(" · ", dim));
                }
                line.extend(f);
            }
            lines.push(Line::from(line));
        } else {
            for mut f in facts {
                let last = (f.len() > 1 && 2 + f.iter().map(|s| s.width()).sum::<usize>() > width).then(|| f.pop()).flatten();
                lines.push(Line::from([vec![Span::raw("  ")], f].concat()));
                if let Some(s) = last {
                    lines.push(Line::from(vec![Span::raw("    "), Span::styled(s.content.trim_start().to_owned(), s.style)]));
                }
            }
        }
        let me = format!("@{}", a.name);
        for l in board.lines().filter(|l| board_item(l).is_some_and(|(_, state, _)| state.split([' ', ',']).any(|w| w == me))) {
            lines.push(Line::raw(format!("  {l}")));
        }
        lines
    }

    /// The tray's peek at the stream's top, as tern's: a member's state,
    /// what it does, its context and cache, its turn's time, Open (its
    /// sheet), Steer and Stop turn while it works, the task it holds, what
    /// it has cost and its last calls timed; a background shell's head
    /// with Stop, then its CI run's jobs or its last lines. × closes it.
    pub(crate) fn draw_peek(&self, f: &mut Frame, stream: Rect) {
        const SHELL_LINES: usize = 10;
        let Some(r) = self.peek.as_deref() else { return };
        let dim = Style::default().fg(Color::DarkGray);
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let mut lines: Vec<Line> = Vec::new();
        let mut head: Vec<Span> = Vec::new();
        let mut buttons: Vec<(&str, tsp::Msg)> = Vec::new();
        if let Some(a) = members.iter().find(|a| a.name == r) {
            let (dot, color) = dot(a);
            let mut meta = vec![screen_activity(a).replace('\n', " ")];
            meta.extend(context_span(a.context, a.window).map(|(share, _)| format!("context {share}")));
            head.push(Span::styled(format!("{dot} "), Style::default().fg(color)));
            head.push(Span::styled(format!("@{}", a.name), Style::default().add_modifier(Modifier::BOLD)));
            let mut meta = format!("  {}", meta.join(" · "));
            let warning = tsp::with_cache_state(a, |cache| match cache {
                Some((text, true)) if a.harness.features().records_requests => Some(text.to_owned()),
                Some((text, _)) => {
                    meta.push_str(text);
                    None
                }
                None => None,
            });
            head.push(Span::styled(meta, Style::default().fg(Color::Gray)));
            if let Some(text) = warning {
                head.push(Span::styled(text, Style::default().fg(Color::Yellow)));
            }
            let working = matches!(a.status, Status::Working | Status::Asking) || a.doing_since.is_some();
            if let Some(t) = a.doing_for().filter(|_| working) {
                head.push(Span::styled(format!("  {}", elapsed(t.elapsed())), Style::default().fg(Color::Yellow)));
            }
            buttons.push(("Open", tsp::Msg::Open(a.name.clone())));
            if working {
                buttons.push(("Steer", tsp::Msg::Steer(a.name.clone())));
                buttons.push(("Stop turn", tsp::Msg::Stop(a.name.clone())));
            }
            let mut board = String::new();
            let _ = self.hub.board(&mut board);
            let me = format!("@{}", a.name);
            if let Some((id, _, title)) = board.lines().filter_map(board_item).find(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str())) {
                lines.push(Line::raw(format!("task {id} · {}", part_of(title).1)));
            }
            let i = crate::agents::find(&self.agents, &a.name);
            let calls: Vec<usize> =
                (0..self.entries.len()).rev().filter(|&n| self.entries[n].agent == i && matches!(self.entries[n].kind, Kind::Tool(_))).collect();
            let mut facts = Vec::new();
            if a.window > 0 {
                facts.push(format!("{} tokens", of_window(a)));
            }
            facts.extend(self.usage_words(a, MemberUsage::detail));
            facts.extend(requests(a));
            facts.extend(self.openai_limits(a));
            if !calls.is_empty() {
                facts.push(format!("{} tool call{}", calls.len(), if calls.len() == 1 { "" } else { "s" }));
            }
            if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
                facts.push(format!("{} {}", worktree::branch(&a.name), ahead_behind(ahead, behind)));
            }
            if !facts.is_empty() {
                lines.push(Line::styled(facts.join(" · "), dim));
            }
            // its last calls, newest first, the running one timed live
            for n in calls.into_iter().take(tsp::PEEK_CALLS) {
                let e = &self.entries[n];
                let line = tsp::tool_line(&e.text);
                let (mark, color, time) = match (e.kind, e.took) {
                    (Kind::Tool(ToolState::Running), _) => ("⚙", Color::Yellow, e.since.elapsed()),
                    (Kind::Tool(ToolState::Failed), took) => ("✗", Color::Red, took.unwrap_or_default()),
                    (Kind::Tool(ToolState::Interrupted), took) => ("■", Color::Gray, took.unwrap_or_default()),
                    (_, took) => ("✓", Color::Green, took.unwrap_or_default()),
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("{mark} "), Style::default().fg(color)),
                    Span::raw(format!("{} ", line.name)),
                    Span::styled(
                        cut(&line.target.replace('\n', " "), (stream.width as usize).saturating_sub(line.name.chars().count() + 16)),
                        Style::default().fg(Color::Cyan),
                    ),
                    Span::styled(format!("  {}", elapsed(time)), dim),
                ]));
            }
        } else if let Some((a, j)) = members.iter().flat_map(|a| a.job_rows().map(move |j| (*a, j))).find(|(a, j)| tsp::job_ref(a, j) == r) {
            head.push(Span::styled("● ", Style::default().fg(Color::Cyan)));
            head.push(Span::styled(j.what.clone(), Style::default().add_modifier(Modifier::BOLD)));
            head.push(Span::styled(format!("  {}  {}", tsp::job_owner(a, j), elapsed(j.since.elapsed())), Style::default().fg(Color::Gray)));
            if !j.run {
                buttons.push(("Stop", tsp::Msg::Stop(r.to_owned())));
            }
            match self.job_ci(r) {
                Some(jobs) => {
                    lines.push(Line::styled(ci::summary(jobs), dim));
                    for job in jobs {
                        let (mark, color) = match job.state {
                            ci::State::Pass => ("✓", Color::Green),
                            ci::State::Fail => ("✗", Color::Red),
                            ci::State::Running => ("●", Color::Cyan),
                            ci::State::Queued => ("○", Color::Yellow),
                            ci::State::Skipped => ("–", Color::DarkGray),
                        };
                        let after: Vec<&str> = [job.took.as_str(), job.why.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
                        lines.push(Line::from(vec![
                            Span::styled(format!("{mark} "), Style::default().fg(color)),
                            Span::raw(job.name.clone()),
                            Span::styled(format!("  {}", after.join("  ")), dim),
                        ]));
                    }
                }
                None if j.run => lines.extend(live_runs::no_output(self.run_place(r)).lines().map(|l| Line::styled(l.to_owned(), dim))),
                None => {
                    let out = self.job_tail(r);
                    if out.is_empty() {
                        lines.push(Line::styled("no output yet", dim));
                    }
                    lines.extend(out[out.len().saturating_sub(SHELL_LINES)..].iter().map(|l| Line::styled(l.clone(), Style::default().fg(Color::Gray))));
                }
            }
        } else {
            return;
        }
        buttons.push(("×", tsp::Msg::Peek(String::new())));
        // the buttons after the head, each a click
        let inner_w = stream.width.saturating_sub(2);
        let mut x = head.iter().map(|s| s.width() as u16).sum::<u16>();
        let mut hits = Vec::new();
        for (label, m) in buttons {
            head.push(Span::raw("  "));
            let label = format!(" {label} ");
            hits.push((x + 2, label.chars().count() as u16, m));
            x += 2 + label.chars().count() as u16;
            head.push(Span::styled(label, Style::default().fg(Color::Cyan).add_modifier(Modifier::REVERSED)));
        }
        lines.insert(0, Line::from(head));
        let area = Rect { height: (lines.len() as u16 + 2).min(stream.height), ..stream };
        f.render_widget(Clear, area);
        self.paint_panel(f, area, lines, Some(Block::default().borders(Borders::ALL).border_style(dim)), 0, false);
        for (x, w, m) in hits.into_iter().filter(|(x, w, _)| x + w <= inner_w) {
            self.hit(Rect { x: area.x + 1 + x, y: area.y + 1, width: w, height: 1 }, m);
        }
    }

    /// A member's sheet, as tern's: its row (state, context, spend,
    /// branch, the tasks it holds), its session (model, version, mode and
    /// MCP servers), then what it said and ran, its last entries,
    /// following the newest; `up` rows back from it.
    pub(in crate::tui) fn draw_member(&self, f: &mut Frame, area: Rect, i: usize, up: u16) {
        let dim = Style::default().fg(Color::DarkGray);
        let Some(a) = self.agents.get(i) else { return };
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut head = self.member_facts(a, &board, area.width.saturating_sub(2) as usize);
        if let Some(n) = &a.init {
            let what: Vec<String> = [n.model.clone(), format!("v{}", n.version), n.mode.clone()].into_iter().filter(|s| !s.is_empty() && s != "v").collect();
            let mut session = vec![Span::styled(format!("  {}", what.join(" · ")), dim)];
            for (name, status) in &n.servers {
                let (text, color) = match status.as_str() {
                    "connected" => (name.clone(), Color::Green),
                    "failed" => (format!("{name} {status}"), Color::Red),
                    _ => (format!("{name} {status}"), Color::Yellow),
                };
                session.push(Span::styled(format!("  {text}"), Style::default().fg(color)));
            }
            head.push(Line::from(session));
        }
        // its entries, oldest first
        let mut its: Vec<usize> = (0..self.entries.len())
            .rev()
            .filter(|&j| {
                let e = &self.entries[j];
                !e.inbox_only && (e.agent == Some(i) || e.who == a.name) && !matches!(e.kind, Kind::Ask(_)) && e.under.is_empty()
            })
            .take(tsp::MEMBER_SHOWN)
            .collect();
        its.reverse();
        self.draw_sheet(f, area, &format!("@{}", a.name), head, its, up);
    }

    /// A subagent's steps, as tern's Steps sheet: whose it is, which kind
    /// and what it was asked, then its steps following the newest.
    pub(in crate::tui) fn draw_steps(&self, f: &mut Frame, area: Rect, up: u16) {
        let title = match self.entries.iter().rfind(|e| e.call == self.steps) {
            Some(e) => {
                let kind = e.sub.as_ref().map_or("", |(k, _)| k.as_str());
                [format!("@{}", e.who), kind.to_owned(), tsp::tool_line(&e.text).target.to_owned()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
            }
            None => "Subagent".to_owned(),
        };
        let mut its: Vec<usize> = (0..self.entries.len()).rev().filter(|&i| self.entries[i].under == self.steps).take(tsp::MEMBER_SHOWN).collect();
        its.reverse();
        self.draw_sheet(f, area, &title, Vec::new(), its, up);
    }

    /// A sheet over the screen: `head`'s lines over a rule, then entries
    /// `its` as the stream draws them, oldest first, following the newest;
    /// `up` rows back from it.
    fn draw_sheet(&self, f: &mut Frame, area: Rect, title: &str, mut head: Vec<Line<'static>>, its: Vec<usize>, up: u16) {
        let dim = Style::default().fg(Color::DarkGray);
        let block = window(&cut(title, area.width.saturating_sub(4) as usize), key_lines::SHEET, area.width);
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if !head.is_empty() {
            head.push(Line::styled("─".repeat(inner.width as usize), dim));
        }
        let head_h = (head.len() as u16).min(inner.height);
        let [top, rest] = Layout::vertical([Constraint::Length(head_h), Constraint::Min(0)]).areas(inner);
        self.paint_panel(f, top, head, None, 0, false);
        let who_w = its.iter().map(|&j| self.entries[j].who.len()).max().unwrap_or(6);
        let body_w = (rest.width as usize).saturating_sub(6 + who_w + 3).max(10);
        // its entries in blocks as the stream's, newest first, then in order
        let mut blocks = Vec::new();
        let mut walk = its.into_iter().rev().peekable();
        while let Some(ix) = walk.next() {
            blocks.push(self.block(ix, &mut walk, None, who_w, body_w));
        }
        let mut lines: Vec<Line> = Vec::new();
        let mut buttons = Vec::new();
        for (block, b) in blocks.into_iter().rev() {
            buttons.extend(b.into_iter().map(|(row, x, w, m)| (lines.len() + row, x, w, m)));
            lines.extend(block);
        }
        let end = lines.len().saturating_sub(rest.height as usize).min(u16::MAX as usize) as u16;
        self.panel_end.set(end);
        let top = (end - up.min(end)) as usize;
        self.paint_panel(f, rest, lines, None, top as u16, false);
        // its cards' buttons click as the stream's, where they are now
        for (row, x, w, m) in buttons.into_iter().filter(|b| (top..top + rest.height as usize).contains(&b.0)) {
            let x = x.min(rest.width);
            self.hit(Rect { x: rest.x + x, y: rest.y + (row - top) as u16, width: w.min(rest.width - x), height: 1 }, m);
        }
    }
}
