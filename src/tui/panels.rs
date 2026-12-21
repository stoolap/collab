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

use super::decision::Decision;
use super::*;

impl App {
    /// The open poll the person has not voted on that shows over the
    /// composer, as tern's ballot: its id, how many voted, its question, its
    /// options, and every open one's id, for the card's tabs. It is the one
    /// ←→ went to, else the first not put off by Esc.
    #[allow(clippy::type_complexity)]
    pub(super) fn ballot(&self) -> Option<(i64, String, String, Vec<String>, Vec<i64>)> {
        if self.tern {
            return None;
        }
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut open = Vec::new();
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            let Ok(id) = id.parse::<i64>() else { continue };
            let mut options = Vec::new();
            if self.hub.ballot(id, &self.opts.human, &mut options).unwrap_or(false) {
                open.push((id, voted, question.to_owned(), options));
            }
        }
        let tabs = open.iter().map(|b| b.0).collect();
        // every one put off (Esc): none, till its seg is clicked
        let at = open
            .iter()
            .position(|b| b.0 == self.poll_at.0 && !self.put_off.contains(&b.0))
            .or_else(|| open.iter().position(|b| !self.put_off.contains(&b.0)))?;
        let (id, voted, q, o) = open.swap_remove(at);
        Some((id, voted, q, o, tabs))
    }

    /// Whether a card stands in the composer's place, as Claude Code's
    /// question does: a permission ask or a poll is open and
    /// nothing is written, no panel or search over it.
    pub(super) fn card(&self) -> bool {
        self.panel.is_none() && self.searching.is_none() && self.input.is_empty() && (!self.asks.is_empty() || self.ballot().is_some())
    }

    /// An option of poll `id` picked on its card (from 1): it votes at
    /// once, as Claude Code's question answers; None of these first takes
    /// its why in its row, as the group needs one.
    pub(super) fn poll_pick(&mut self, id: i64, n: usize) {
        let mut options = Vec::new();
        if !self.hub.ballot(id, &self.opts.human, &mut options).unwrap_or(false) || n == 0 || n > options.len() {
            return;
        }
        self.poll_at = (id, n - 1);
        if options[n - 1] == crate::runtime::hub::NONE {
            return self.navigation.poll_why = Some((id, String::new()));
        }
        self.vote_now(id, n, "");
    }

    /// The person's vote on poll `id`, from every way in: true when taken.
    /// The hub tells only a poll's last vote, so a vote taken here reads
    /// the polls that wait on the person again.
    pub(super) fn vote(&mut self, id: i64, pick: &str, why: &str, out: &mut String) -> stoolap::Result<bool> {
        let voted = self.hub.vote(id, &self.opts.human, pick, why, out)?;
        if voted {
            self.status_feed.stale();
        }
        Ok(voted)
    }

    /// The person's vote on poll `id`: its option (from 1) and why.
    pub(super) fn vote_now(&mut self, id: i64, n: usize, why: &str) {
        let mut out = String::new();
        match self.vote(id, &n.to_string(), why, &mut out) {
            Ok(voted) => {
                // voted, the cards put off come back
                if voted {
                    self.navigation.poll_why = None;
                    self.put_off.clear();
                }
                self.info(out);
            }
            Err(e) => self.error(format!("database error: {e}")),
        }
    }
}

impl TerminalApp {
    /// The poll card as Claude Code's question: a rule, the open polls as
    /// tabs, its question, each option numbered and written whole, ❯ on
    /// the one ↑↓ moved to, and its keys; each row with the option it is
    /// of, for its click. None of these, picked, has its why written in it.
    pub(super) fn ballot_lines(&self, width: u16) -> Vec<(Line<'static>, Option<usize>)> {
        let Some((id, voted, question, mut options, tabs)) = self.ballot() else { return Vec::new() };
        let dim = Style::default().fg(Color::DarkGray);
        let at = if self.poll_at.0 == id { self.poll_at.1.min(options.len() - 1) } else { 0 };
        let mut head = vec![Span::raw(" ")];
        // the tabs as Claude Code's, the one shown lit among others
        for t in &tabs {
            let style = if *t != id {
                dim
            } else if tabs.len() > 1 {
                Style::default().fg(Color::Black).bg(Color::Cyan)
            } else {
                Style::default().add_modifier(Modifier::BOLD)
            };
            head.push(Span::styled(format!(" ☐ poll {t} "), style));
            // its count by the poll shown, so it reads as that one's (bob's nit on 627)
            if *t == id {
                head.push(Span::styled(format!(" {voted} voted  "), dim));
            }
        }
        let why = self.navigation.poll_why.as_ref().filter(|(w, _)| *w == id).map(|(_, why)| why);
        if let Some(why) = why {
            options[at] = format!("{} · why? {why}", options[at]);
        }
        let keys = if why.is_some() {
            " write why · Enter votes · Esc back".to_owned()
        } else if !self.input.is_empty() {
            " a click on an option votes · with nothing written, the keys too".to_owned()
        } else if self.panel.is_some() || self.searching.is_some() {
            // the panel or the search has the keys till Esc closes it
            " a click on an option votes · the keys after Esc".to_owned()
        } else if !self.asks.is_empty() {
            // the keys are the ask's over it
            " a click on an option votes · the keys once the ask above is answered".to_owned()
        } else {
            let tabs = if tabs.len() > 1 { " · ←→ polls" } else { "" };
            format!(" Enter or 1–{} votes · ↑↓ move{tabs} · Esc to write", options.len())
        };
        picker(Line::from(head), &question, &options, at, keys, width)
    }

    /// The oldest permission ask over the composer as Claude Code's:
    /// who asks, its call, the answers numbered with ❯ on
    /// the one ↑↓ moved to, and its keys; each row with the answer it is
    /// of (from 1), for its click. With something written, Ctrl's keys.
    pub(super) fn ask_lines(&self, width: u16) -> Vec<(Line<'static>, Option<usize>)> {
        let Some(&ix) = self.asks.front() else { return Vec::new() };
        let e = &self.entries[ix];
        let more = if self.asks.len() > 1 { format!(" (+{} more)", self.asks.len() - 1) } else { String::new() };
        let head = Line::from(vec![Span::raw(" "), Span::styled(format!(" @{} asks{more} ", e.who), Style::default().fg(Color::Black).bg(Color::Magenta))]);
        let at = if self.navigation.ask_at.0 == e.serial { self.navigation.ask_at.1 } else { 0 };
        let answers = self.answers();
        let once_only = answers.len() < ANSWERS.len();
        // a panel or a search over it has the keys till Esc closes it
        let keys = if self.panel.is_some() || self.searching.is_some() {
            " a click answers · the keys after Esc"
        } else if self.input.is_empty() && once_only {
            " ↑↓ or 1–2 move · Enter or a click answers · Esc denies"
        } else if self.input.is_empty() {
            " ↑↓ or 1–3 move · Enter or a click answers · Esc denies"
        } else if once_only {
            " Ctrl+Y allows once · Ctrl+N denies · or a click"
        } else {
            " Ctrl+Y allows · Ctrl+A always · Ctrl+N denies · or a click"
        };
        let text = if e.detail.starts_with(&format!("{}\n\n", e.text)) { &e.detail } else { &e.text };
        let labels: Vec<&str> = answers.iter().map(|a| a.0).collect();
        if e.ask.as_ref().is_some_and(|a| a.group_commands) {
            return picker(head, &format!("{text}\n\n{AGY_COMMAND_WARNING}"), &labels, at, keys.into(), width);
        }
        // a rule's card shows its change as tern's markdown has it: here
        // without the fence around it
        if e.ask.as_ref().is_some_and(|a| a.rule.is_some()) {
            let fence = |l: &&str| l.starts_with("```") && matches!(l.trim_start_matches('`'), "" | "diff");
            let text: Vec<&str> = text.lines().filter(|l| !fence(l)).collect();
            return picker(head, &text.join("\n"), &labels, at, keys.into(), width);
        }
        picker(head, text, &labels, at, keys.into(), width)
    }
}

impl App {
    /// The oldest ask's answers, with the scope of any saved approval.
    pub(super) fn answers(&self) -> &'static [(&'static str, bool, bool)] {
        let Some(e) = self.asks.front().map(|&ix| &self.entries[ix]) else { return &ANSWERS };
        let Some(ask) = &e.ask else { return &ANSWERS };
        if ask.group_commands {
            AGY_COMMAND_ANSWERS.as_slice()
        } else if ask.mcp {
            &MCP_ANSWERS
        } else if ask.rule.is_some() || e.agent.is_some_and(|i| !self.agents[i].harness.features().always_allow) {
            &RULE_ANSWERS
        } else {
            &ANSWERS
        }
    }
}

impl TerminalApp {
    /// The poll card (ballot_lines), each option's rows a click voting it
    /// (a Mac's Option is no Alt in most terminals), each tab
    /// a click going to its poll; the cursor after a why being written.
    fn draw_ballot(&self, f: &mut Frame, area: Rect) -> Option<Decision> {
        let (id, ..) = self.ballot()?;
        let lines = fit(self.ballot_lines(area.width), area.height as usize);
        let mut x = area.x;
        // the head's row: the second, or the first once fit took the rule
        let head = usize::from(!lines.first().is_some_and(|l| l.0.spans.iter().any(|s| s.content.starts_with(" ☐ poll "))));
        for s in lines.get(head).map_or(&[][..], |l| &l.0.spans[..]) {
            if let Some(t) = s.content.strip_prefix(" ☐ poll ").and_then(|r| r.trim().parse().ok()) {
                self.hit(Rect { x, y: area.y + head as u16, width: s.width() as u16, height: 1 }, tsp::Msg::Ballot(t));
            }
            x += s.width() as u16;
        }
        let why = self.navigation.poll_why.as_ref().is_some_and(|(w, _)| *w == id);
        let mut rows = Vec::new();
        let mut shown = None;
        for (y, (line, n)) in lines.into_iter().enumerate() {
            let y = y as u16;
            if let Some(n) = n.filter(|_| y < area.height) {
                shown = Some(Decision::Poll(id));
                self.hit(Rect { x: area.x, y: area.y + y, width: area.width, height: 1 }, tsp::Msg::Poll(id, n));
                if why && n == self.poll_at.1 + 1 {
                    f.set_cursor_position(Position::new((area.x + line.width() as u16).min(area.right().saturating_sub(1)), area.y + y));
                }
            }
            rows.push(line);
        }
        self.paint_panel(f, area, rows, None, 0, false);
        shown
    }

    /// The oldest permission ask (ask_lines), each answer's rows a click
    /// answering with it; the poll under it (behind the ask it was never
    /// seen).
    pub(super) fn draw_ask(&self, f: &mut Frame, area: Rect) -> Option<Decision> {
        let Some(&ix) = self.asks.front() else { return self.draw_ballot(f, area) };
        let lines = fit(self.ask_lines(area.width), area.height as usize);
        let [area, poll] = Layout::vertical([Constraint::Length(lines.len() as u16), Constraint::Min(0)]).areas(area);
        self.draw_ballot(f, poll);
        let mut rows = Vec::new();
        let mut shown = None;
        let serial = self.entries[ix].serial;
        for (y, (line, n)) in lines.into_iter().enumerate() {
            if let Some((_, allow, always)) = n.filter(|_| (y as u16) < area.height).map(|n| self.answers()[n - 1]) {
                shown = Some(Decision::Ask(serial));
                self.hit(Rect { x: area.x, y: area.y + y as u16, width: area.width, height: 1 }, tsp::Msg::Answer(serial, allow, always));
            }
            rows.push(line);
        }
        self.paint_panel(f, area, rows, None, 0, false);
        shown
    }

    /// The Diff panel, as tern's: the files at the left with their +/−
    /// lines, the picked one's lines at the right, `row` the line picked
    /// (with a task's notes under their lines); the note being written and
    /// the verdict's keys under them.
    pub(super) fn draw_diff(&self, f: &mut Frame, area: Rect, row: usize) {
        let Some((id, head, files, pick)) = &self.diff else { return };
        let dim = Style::default().fg(Color::DarkGray);
        let keys = match id {
            Some(_) if self.noting.is_some() => "",
            Some(_) => " ←→ file · ↑↓ line · Enter notes it · a approve · b send back · Esc closes ",
            None => " ←→ file · ↑↓ scroll · Esc closes ",
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" {head} · {} file{} ", files.len(), if files.len() == 1 { "" } else { "s" }))
            .title_bottom(Line::styled(hint(keys, area.width), dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let foot = if id.is_none() {
            0
        } else if self.noting.is_some() {
            2
        } else {
            1
        };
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
        let Some((path, patch, _)) = files.get(*pick) else {
            return self.paint_panel(f, right, Line::styled(" No change against the main checkout", dim), None, 0, false);
        };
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
        let Some(task) = id else { return };
        let mut foot_lines = Vec::new();
        if let Some((noted, _)) = self.noting {
            let at = tsp::patch_rows(patch).get(noted).and_then(|r| r.1).map_or(String::new(), |n| format!("{path}:{n}"));
            let (before, after) = self.input.text().split_at(self.input.cursor());
            foot_lines.push(Line::from(vec![
                Span::styled(format!("✎ {at}: "), Style::default().fg(Color::Yellow)),
                Span::raw(before.to_owned()),
                Span::styled("▏", Style::default().fg(Color::Yellow)),
                Span::raw(after.to_owned()),
            ]));
            foot_lines.push(Line::styled("Enter adds the note · Esc drops it", dim));
        } else {
            let with = match self.notes.iter().filter(|x| x.task == *task).count() {
                0 => String::new(),
                1 => " · 1 note".to_owned(),
                n => format!(" · {n} notes"),
            };
            let key = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
            foot_lines.push(Line::from(vec![
                Span::styled("a", key),
                Span::raw(format!(" Approve{with}   ")),
                Span::styled("b", key),
                Span::raw(format!(" Send back{with}")),
            ]));
        }
        self.paint_panel(f, foot_area, foot_lines, None, 0, false);
    }

    /// The Plan panel, as tern's: the plan's rows, `row` the one picked,
    /// each row's notes under it; the note being written, or the verdict's
    /// keys, under them.
    pub(super) fn draw_plan(&self, f: &mut Frame, area: Rect, row: usize) {
        let Some((i, notes)) = &self.plan else { return };
        let e = &self.entries[*i];
        let dim = Style::default().fg(Color::DarkGray);
        if self.review.cancel_plan == Some(e.post) {
            f.render_widget(Clear, area);
            self.paint_panel(
                f,
                area,
                format!("@{} will not start this work or submit a revised plan.", e.who),
                Some(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(format!(" Cancel plan #{}? ", e.post))
                        .title_bottom(Line::styled(" Enter Cancel plan · Esc Keep plan ", dim)),
                ),
                0,
                true,
            );
            return;
        }
        // while a note is written its field says its keys; the panel's
        // would say Esc closes it, and Esc drops the note
        let waiting = self.plan_waiting(*i);
        let keys = if self.noting.is_some() {
            ""
        } else if waiting {
            " ↑↓ line · Enter notes it · a approve · b send back · Esc closes "
        } else {
            " ↑↓ line · Enter notes it · Esc closes "
        };
        let block =
            Block::default().borders(Borders::ALL).title(format!(" Plan · @{} · #{} ", e.who, e.post)).title_bottom(Line::styled(hint(keys, area.width), dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let closed = self.closed_plan(e.post);
        let foot = if self.noting.is_some() || closed.is_some() { 2 } else { 1 };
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
        let back = self.noting.as_ref().is_some_and(|n| n.0 == App::PLAN_BACK);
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
        let foot_lines = match self.noting {
            Some((noted, _)) => {
                let (before, after) = self.input.text().split_at(self.input.cursor());
                let (label, keys) = match noted == App::PLAN_BACK {
                    true => ("✎ why it goes back: ".to_owned(), "Enter sends it back · Esc cancels"),
                    false => (format!("✎ line {}: ", noted + 1), "Enter adds the note · Esc drops it"),
                };
                vec![
                    Line::from(vec![
                        Span::styled(label, Style::default().fg(Color::Yellow)),
                        Span::raw(before.to_owned()),
                        Span::styled("▏", Style::default().fg(Color::Yellow)),
                        Span::raw(after.to_owned()),
                    ]),
                    Line::styled(keys, dim),
                ]
            }
            None => {
                let with = match notes.len() {
                    0 => String::new(),
                    1 => " · 1 note".to_owned(),
                    n => format!(" · {n} notes"),
                };
                let key = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
                let mut actions = if waiting {
                    vec![
                        Span::styled("a", key),
                        Span::raw(format!(" Approve{with}   ")),
                        Span::styled("b", key),
                        Span::raw(format!(" Send back{with} (asks why)   ")),
                    ]
                } else if notes.is_empty() {
                    Vec::new()
                } else {
                    vec![Span::styled("s", key), Span::raw(format!(" Send notes{with}   "))]
                };
                if self.review.cancellable_plans.contains(&e.post) {
                    actions.extend([Span::styled("c", key), Span::raw(" Cancel plan   ")]);
                }
                actions.extend([Span::styled("Enter", key), Span::styled(" notes a line (optional)", dim)]);
                let mut lines = vec![Line::from(actions)];
                lines.extend(closed.map(|closed| Line::styled(closed, dim)));
                lines
            }
        };
        self.paint_panel(f, foot_area, foot_lines, None, 0, false);
    }
}

impl TerminalApp {
    /// The Branch panel's rows, as tern's picker lists them: the members'
    /// branches (what each works on, ahead and behind, edited, ready), the
    /// main checkout's last commits (whose, which task, how long ago; "N
    /// more" for the rest) and the pull requests members opened. Each its
    /// id, as `pick_branch_row` takes it, or none for a group's head.
    pub(super) fn branch_rows(&self) -> Vec<(Option<String>, Line<'static>)> {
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
    pub(super) fn draw_branch(&self, f: &mut Frame, area: Rect, scroll: u16) {
        let dim = Style::default().fg(Color::DarkGray);
        let head = self.log.as_ref().map_or(self.head.as_str(), |l| l.2.as_str());
        let ready = self.branch_pick.strip_prefix("m:").is_some_and(|n| self.hub.ready().iter().any(|(r, _)| r == n));
        let keys = if ready { " ↑↓ pick · m merge · PgUp PgDn the change · Esc closes " } else { " ↑↓ pick · PgUp PgDn the change · Esc closes " };
        let title = if self.branch_reading() { format!(" {head} · Reading changes… ") } else { format!(" {head} ") };
        let block = Block::default().borders(Borders::ALL).title(title).title_bottom(Line::styled(hint(keys, area.width), dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [left, right] = Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)]).areas(inner);
        let rows = self.branch_rows();
        let at = rows.iter().position(|(id, _)| id.as_deref() == Some(self.branch_pick.as_str())).unwrap_or(0);
        // a row wider than its column cuts its longest part, the title,
        // with "…", so who and when stay on it (the border takes a cell)
        let room = (left.width as usize).saturating_sub(1);
        let fit = |mut l: Line<'static>| {
            let over = l.width().saturating_sub(room);
            if let Some(s) = l.spans.iter_mut().max_by_key(|s| s.width()).filter(|_| over > 0) {
                // by cells, so a wide character counts its two
                let mut keep = s.width().saturating_sub(over + 1);
                let head: String = s.content.chars().take_while(|c| keep.checked_sub(c.width().unwrap_or(0)).map(|k| keep = k).is_some()).collect();
                s.content = format!("{head}…").into();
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

impl App {
    /// Where the terminal's Members window opens: on the model the member
    /// picked in it runs on; tern's keeps 0. Each opening reads the kept
    /// sign-in once, for its rows; a frame reads none.
    pub(super) fn members_at(&mut self) -> u16 {
        self.sign_read();
        if self.tern {
            return 0;
        }
        let a = self.agents.iter().filter(|a| !a.removed).find(|a| Some(&a.name) == self.crew.as_ref()).or(self.agents.iter().find(|a| !a.removed));
        let on = a.and_then(|a| a.model.as_deref()).unwrap_or("default");
        self.picker_at(on)
    }
}

impl TerminalApp {
    /// Member `a` in full: what it does and for how long, its context,
    /// spend and branch, and the tasks it holds or reviews on `board`;
    /// the facts a line each when one line of `width` holds them not.
    pub(super) fn member_facts(&self, a: &Agent, board: &str, width: usize) -> Vec<Line<'static>> {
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
        facts.push(vec![Span::styled(self.usage_detail(a), dim)]);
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
            facts.push(vec![Span::styled(format!("collab/{}", a.name), dim), Span::styled(format!(" {}", ahead_behind(ahead, behind)), dim)]);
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
    pub(super) fn draw_peek(&self, f: &mut Frame, stream: Rect) {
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
            facts.extend(self.member_usage(a).map(MemberUsage::detail));
            facts.extend(requests(a));
            facts.extend(self.openai_limits(a));
            if !calls.is_empty() {
                facts.push(format!("{} tool call{}", calls.len(), if calls.len() == 1 { "" } else { "s" }));
            }
            if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
                facts.push(format!("collab/{} {}", a.name, ahead_behind(ahead, behind)));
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
        } else if let Some((a, j)) = members.iter().flat_map(|a| a.jobs.iter().map(move |j| (*a, j))).find(|(a, j)| tsp::job_ref(a, j) == r) {
            head.push(Span::styled("● ", Style::default().fg(Color::Cyan)));
            head.push(Span::styled(j.what.clone(), Style::default().add_modifier(Modifier::BOLD)));
            head.push(Span::styled(format!("  @{} · {}  {}", a.name, j.id, elapsed(j.since.elapsed())), Style::default().fg(Color::Gray)));
            buttons.push(("Stop", tsp::Msg::Stop(r.to_owned())));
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
    pub(super) fn draw_member(&self, f: &mut Frame, area: Rect, i: usize, up: u16) {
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
    pub(super) fn draw_steps(&self, f: &mut Frame, area: Rect, up: u16) {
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
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" {} ", cut(title, area.width.saturating_sub(4) as usize)))
            .title_bottom(Line::styled(" ↑↓ PgUp PgDn scroll · Esc closes ", dim));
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

    /// The Members window, as tern's: the members at the left, each by a
    /// dot of its state; the picked one's models, the one it runs on
    /// checked and `at` the row picked; its effort under them, a bar
    /// filled up to its level; what it does in full at the right.
    pub(super) fn draw_members(&self, f: &mut Frame, area: Rect, at: usize) {
        let dim = Style::default().fg(Color::DarkGray);
        let members: Vec<(usize, &Agent)> = self.agents.iter().enumerate().filter(|(_, a)| !a.removed).collect();
        let picked = members.iter().position(|(_, a)| Some(&a.name) == self.crew.as_ref()).unwrap_or(0);
        let Some(&(i, a)) = members.get(picked) else { return };
        let model = a.model.as_deref().unwrap_or("default");
        let effort = a.effort.as_deref().unwrap_or("default");
        let route = if a.harness.features().billing != harness::Billing::Collab {
            ""
        } else if self.uses_api(a) {
            " · API"
        } else {
            " · plan"
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .title(hint(&format!(" Members · @{} runs on {} at {effort} effort{route} ", a.name, self.model_of(i)), area.width))
            .title_bottom(Line::styled(hint(" Tab member · ↑↓ model · Enter switches it · ←→ effort · r role · Esc closes ", area.width), dim));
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
        let efforts = efforts_for(a.harness);
        let levels = efforts.len() - 1;
        let on = efforts.iter().position(|&e| e == effort).filter(|&n| n < levels).map_or(0, |n| n + 1);
        let cyan = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
        let what = super::members_effort_label(a.harness, effort, "default · Claude Code's own");
        rows.push(Line::raw(""));
        rows.push(Line::from(vec![Span::styled(" Effort  ", dim), Span::styled(what, cyan)]));
        rows.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("━".repeat(on * STEP), Style::default().fg(Color::Cyan)),
            Span::styled("─".repeat((levels - on) * STEP), dim),
        ]));
        let bar_row = rows.len() - 1;
        let mut names_row = vec![Span::raw(" ")];
        for &e in efforts {
            names_row.push(Span::styled(format!("{e:<STEP$}"), if e == effort { cyan } else { dim }));
        }
        rows.push(Line::from(names_row));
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
        let high = names.len().max(rows.len()).max(Paragraph::new(facts.clone()).wrap(Wrap { trim: false }).line_count(facts_w)) as u16 + 2;
        let area = Rect { height: area.height.min(high), ..area };
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [rail, models, facts_area] = Layout::horizontal([Constraint::Length(rail_w), Constraint::Length(models_w), Constraint::Min(10)]).areas(inner);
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
    pub(super) fn draw_pick(&self, f: &mut Frame, area: Rect, open: Panel, at: usize) {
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
                let on = a.effort.as_deref().unwrap_or("default");
                let efforts = efforts_for(a.harness);
                let levels = efforts.len() - 1;
                let rows = efforts
                    .iter()
                    .enumerate()
                    .map(|(n, &e)| {
                        // a bar of its depth; default none
                        let bar = if e == "default" { String::new() } else { format!("{:<8}", "▮".repeat((n + 1) * 8 / levels)) };
                        let mut detail = if e == "default" { members_effort_label(a.harness, e, "Claude Code's own").to_owned() } else { String::new() };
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
                (format!(" Effort · @{} ", a.name), "How hard it thinks: more is slower and costs more; its prompt cache stays".into(), rows)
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
        let ask = matches!(open, Panel::Rewind(_)) && self.rewind_ask.is_some();
        let hint = if ask { " Enter rewinds · Esc keeps it " } else { " ↑↓ pick · Enter takes it · Esc closes " };
        let block = Block::default().borders(Borders::ALL).title(title).title_bottom(Line::styled(hint, dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [sub_area, _, body] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        self.paint_panel(f, sub_area, Line::styled(sub, if ask { Style::default().fg(Color::Red) } else { dim }), None, 0, false);
        let (list, preview) = match open {
            Panel::Rewind(_) => {
                let [l, r] = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(body);
                (l, Some(r))
            }
            _ => (body, None),
        };
        if rows.is_empty() {
            return self.paint_panel(f, list, Line::styled("no message to go back to", dim), None, 0, false);
        }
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

    /// The Copy picker, as tern's: the stream's latest messages and shell
    /// commands, each followed by the code blocks, links and shas in it;
    /// the picked one whole at the right, `scroll` lines down.
    pub(super) fn draw_copy(&self, f: &mut Frame, area: Rect, scroll: u16) {
        let dim = Style::default().fg(Color::DarkGray);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Copy ")
            .title_bottom(Line::styled(hint(" ↑↓ pick · Enter copies it · PgUp PgDn scroll · Esc closes ", area.width), dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [left, right] = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(inner);
        let rows = self.copy_rows();
        let at = rows.iter().position(|r| r.0 == self.copy_pick).unwrap_or(0);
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
        let (text, wrap): (Text<'_>, _) = match rows.get(at) {
            Some((.., text)) => (Text::from(text.as_str()), true),
            None => (Text::from(Line::styled("nothing to copy yet", dim)), false),
        };
        let preview = Paragraph::new(text.clone());
        let preview = if wrap { preview.wrap(Wrap { trim: false }) } else { preview };
        // PgDn and the wheel scroll it as far as its last line
        let end = preview.line_count(right.width).saturating_sub(right.height as usize).min(u16::MAX as usize) as u16;
        self.panel_end.set(end);
        self.paint_panel(f, right, text, None, scroll.min(end), wrap);
    }

    /// The Context picker, as tern's: the members, each with how full its
    /// context is and whether its /context was asked; the picked one's last
    /// table, brought to now, a row and a bar a category.
    pub(super) fn draw_context(&self, f: &mut Frame, area: Rect) {
        let dim = Style::default().fg(Color::DarkGray);
        let block = Block::default().borders(Borders::ALL).title(" Context ").title_bottom(Line::styled(" ↑↓ pick · Enter asks again · Esc closes ", dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [left, right] = Layout::horizontal([Constraint::Percentage(34), Constraint::Percentage(66)]).areas(inner);
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let picked = members.iter().position(|a| a.name == self.context_pick).unwrap_or(0);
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
        let Some(a) = members.get(picked) else { return };
        // an OpenAI member's: its last request's tokens
        let requested = requested(a, self.route(a));
        let total_only = a.harness.features().context_total_only.is_some();
        let saved = self.usages.get(&a.name).filter(|_| !total_only).or(requested.as_ref());
        let mut lines = Vec::new();
        if let Some(w) = context_wait(a, saved.is_some()) {
            lines.push(Line::styled(w, dim));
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
        let paragraph = Paragraph::new(lines.clone());
        let paragraph = if total_only { paragraph.wrap(ratatui::widgets::Wrap { trim: true }) } else { paragraph };
        let area = right.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 });
        f.render_widget(paragraph, area);
        let displayed = selection::Displayed::paragraph(&lines, 0, area, f.buffer_mut(), total_only.then_some(Wrap { trim: true }));
        self.layout.overlay_selection.borrow_mut().next().record(f, area, displayed);
    }
}
