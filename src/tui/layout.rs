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

//! The terminal's frame: the main layout, the Work Tape, the status line,
//! the composer and the footer.

use super::*;
use unicode_width::UnicodeWidthStr;

/// The decision targeted by a raw key in the last frame.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Decision {
    Ask(u64),
    Poll(i64),
    Plan(i64),
}

impl Decision {
    fn slot(self) -> usize {
        match self {
            Self::Ask(_) => 0,
            Self::Poll(_) => 1,
            Self::Plan(_) => 2,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum DecisionFrame {
    Drawn(Instant),
    AwaitingAck(u64),
}

/// What the terminal's frame keeps of its last draw.
#[derive(Default)]
pub(super) struct State {
    /// The Work Tape's first lane shown and how many fit, as it was last
    /// drawn: ↑↓, PgUp/PgDn and the wheel move the first.
    tape_top: std::cell::Cell<(usize, usize)>,
    /// The terminal screen's buttons as last drawn: where each is and the
    /// message its click sends, as tern's do; the last drawn is on top.
    pub(super) hits: std::cell::RefCell<Vec<(Rect, tsp::Msg)>>,
    /// How far an entry's open box scrolls, as last drawn.
    pub(super) detail_end: std::cell::Cell<u16>,
    /// The / or @ list's first row shown, as last drawn: it moves only when
    /// the pick leaves the window.
    list_top: std::cell::Cell<usize>,
    /// The entry at the stream's end when last drawn. A click selects in place.
    pub(super) view: std::cell::Cell<Option<usize>>,
    /// The poll and the reason being written for its None of these row.
    pub(super) poll_why: Option<(i64, String)>,
    /// The permission ask's serial and the answer marked with ❯.
    pub(super) ask_at: (u64, usize),
    shown_decisions: std::cell::Cell<[Option<(Decision, DecisionFrame)>; 3]>,
}

impl App {
    pub(super) fn show_decisions(&self, shown: [Option<Decision>; 3], now: Instant) {
        self.record_decisions(shown, DecisionFrame::Drawn(now));
    }

    pub(super) fn record_decisions(&self, shown: [Option<Decision>; 3], frame: DecisionFrame) {
        let old = self.layout.shown_decisions.get();
        let next = std::array::from_fn(|i| {
            shown[i].map(|id| {
                old[i]
                    .filter(|(before, held)| *before == id && !matches!((*held, frame), (DecisionFrame::AwaitingAck(_), DecisionFrame::Drawn(_))))
                    .unwrap_or((id, frame))
            })
        });
        if next != old {
            self.layout.shown_decisions.set(next);
        }
    }

    pub(super) fn ack_decisions(&self, seq: u64, at: Instant) {
        let old = self.layout.shown_decisions.get();
        let next = old.map(|entry| match entry {
            Some((id, DecisionFrame::AwaitingAck(frame))) if seq >= frame => Some((id, DecisionFrame::Drawn(at))),
            _ => entry,
        });
        if next != old {
            self.layout.shown_decisions.set(next);
        }
    }

    pub(super) fn decision_is_ready(&self, decision: Decision, now: Instant) -> bool {
        matches!(self.layout.shown_decisions.get()[decision.slot()],
            Some((shown, DecisionFrame::Drawn(since))) if shown == decision && now.duration_since(since) >= Duration::from_millis(300))
    }

    pub(super) fn decision_is_shown(&self, decision: Decision) -> bool {
        self.layout.shown_decisions.get()[decision.slot()].is_some_and(|(shown, _)| shown == decision)
    }

    pub(super) fn draw(&self, f: &mut Frame) {
        self.draw_at(f, Instant::now());
    }

    pub(super) fn draw_at(&self, f: &mut Frame, now: Instant) {
        self.layout.hits.borrow_mut().clear();
        self.draw_main(f, now);
        self.draw_question(f);
        if let Some(group) = &self.sign_in {
            self.layout.hits.borrow_mut().retain(|(_, msg)| matches!(msg, tsp::Msg::StopAll));
            group.window.terminal(&self.sign_in_waiting(), f, |area, act| self.hit(area, tsp::Msg::SignInAction(act)));
        }
        if let Some(window) = &self.other_endpoints {
            self.layout.hits.borrow_mut().retain(|(_, msg)| matches!(msg, tsp::Msg::StopAll));
            window.terminal(f, |area, act| self.hit(area, tsp::Msg::EndpointAction(act)));
        }
    }

    fn draw_main(&self, f: &mut Frame, now: Instant) {
        let width = f.area().width.saturating_sub(2) as usize;
        let (rows, cursor) = self.input.layout(width);
        // a rule, then the rows written, from 1 up to 8
        // none while a card stands in its place
        let card = self.card();
        let input_h = if card { 0 } else { rows.len().clamp(1, 8) as u16 + 1 };
        // a permission ask, and a poll the person has not voted on under it
        // (behind the ask it was never seen)
        // at most all but 8 rows, so the stream keeps a few (fit cuts the
        // cards' options to it); on a short terminal 5 rows if the status
        // line, the rule, the message line and a row of the stream leave
        // them, its head, ❯, "… more" and keys
        let h = f.area().height;
        let cards = (self.ask_lines(f.area().width).len() + self.ballot_lines(f.area().width).len()) as u16;
        let ask_h = cards.min(h.saturating_sub(8).max(h.saturating_sub(input_h + 3).min(5)));
        // what is left past the status line, the stream's row and the rule,
        // for the list, the blank rows, the work, the board and the queue
        // in turn
        let mut left = h.saturating_sub(input_h + ask_h + 3) as usize;
        // what Tab completes: a command, or a member's name after @
        let commands = self.list();
        let picked = self.pick.min(commands.len().saturating_sub(1));
        // LIST_ROWS of it at most, the pick in them, and a row saying how
        // many more, so the stream keeps its room; fewer where the rows are
        // not there, its "N of M" kept; the window stays where it was until
        // the pick leaves it
        let cap = left.min(LIST_ROWS + 1);
        let list_rows = if commands.len() <= cap.min(LIST_ROWS) {
            commands.len()
        } else if cap >= 2 {
            (cap - 1).min(LIST_ROWS)
        } else {
            cap
        };
        let first = self.layout.list_top.get().min(commands.len().saturating_sub(list_rows)).clamp(picked.saturating_sub(list_rows.saturating_sub(1)), picked);
        self.layout.list_top.set(first);
        let more = commands.len().saturating_sub(list_rows);
        let counted = more > 0 && cap >= 2;
        let shown = list_rows + usize::from(counted);
        left -= shown;
        let mut room = |n: usize| {
            let n = n.min(left);
            left -= n;
            n as u16
        };
        let (top_h, under_h) = (room(1), room(1));
        let queue = self.queue_lines(width);
        let (work, jobs) = self.work_lines(width);
        // the board's row and the status bar only when they say something
        let board = self.tasks_line();
        let (work_h, board_h, queue_h) = (room(work.len()), room(usize::from(!board.spans.is_empty())), room(queue.len()));
        let check_hint = self.check_hint();
        let check_open = self.check_terminal_open();
        let check_h = room(if check_open { 10 } else { usize::from(check_hint.is_some()) });
        // blank rows keep the stream apart from the status line above and
        // the board below; a rule closes the message line, the status bar on it
        let [status, _, stream, _, working, tasks, queued, ask, auxiliary, input, rule] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(top_h),
            Constraint::Min(1),
            Constraint::Length(under_h),
            Constraint::Length(work_h),
            Constraint::Length(board_h),
            Constraint::Length(queue_h),
            Constraint::Length(ask_h),
            Constraint::Length(check_h + shown as u16),
            Constraint::Length(input_h),
            Constraint::Length(1),
        ])
        .areas(f.area());
        let check = Rect { height: check_h.min(auxiliary.height), ..auxiliary };
        let list = Rect { y: check.bottom(), height: auxiliary.height - check.height, ..auxiliary };
        if let Some(hint) = check_hint {
            f.render_widget(Paragraph::new(hint), check);
        }
        f.render_widget(Paragraph::new(self.status_line(status)), status);
        self.draw_stream(f, stream);
        // a peek asked for, under the status line's
        self.draw_peek(f, stream);
        let first_job = work.len() - jobs.len();
        for (n, (line, msg)) in work.iter().skip(first_job).zip(jobs).enumerate() {
            let row = first_job + n;
            if row >= working.height as usize {
                break;
            }
            let width = (line.width().min(working.width as usize)) as u16;
            self.hit(Rect { x: working.x, y: working.y + row as u16, width, height: 1 }, msg);
        }
        f.render_widget(Paragraph::new(work), working);
        // a poll's seg brings its card back, Esc having put it off
        let mut x = tasks.x;
        for s in &board.spans {
            if let Some(id) = s.content.strip_prefix(" poll ").and_then(|r| r.split(' ').next()).and_then(|n| n.parse().ok()) {
                self.hit(Rect { x, y: tasks.y, width: s.width() as u16, height: 1 }, tsp::Msg::Ballot(id));
            }
            x += s.width() as u16;
        }
        f.render_widget(Paragraph::new(board), tasks);
        for (n, (_, buttons)) in queue.iter().enumerate().take(queued.height as usize) {
            for (x, w, m) in buttons {
                self.hit(Rect { x: queued.x + x, y: queued.y + n as u16, width: *w, height: 1 }, m.clone());
            }
        }
        f.render_widget(Paragraph::new(queue.into_iter().map(|(l, _)| l).collect::<Vec<_>>()), queued);
        let decision = self.draw_ask(f, ask);
        // the longest name sets the column, two spaces after it, so a
        // description never reads as part of a name
        let col = commands.iter().map(|(c, _)| c.chars().count()).max().unwrap_or(0) + 1;
        let room = (list.width as usize).saturating_sub(2 + col + 1);
        let mut lines: Vec<Line> = commands
            .iter()
            .enumerate()
            .skip(first)
            .take(list_rows)
            .map(|(n, (c, what))| {
                let (mark, style) = if n == picked {
                    ("› ", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD | Modifier::REVERSED))
                } else {
                    ("  ", Style::default().fg(Color::Cyan))
                };
                Line::from(vec![
                    Span::styled(mark, style.remove_modifier(Modifier::REVERSED)),
                    Span::styled(format!("{c:<col$}"), style),
                    Span::styled(
                        format!(" {}", if what.chars().count() > room { cut(what, room.saturating_sub(1)) } else { what.to_string() }),
                        Style::default().fg(Color::Gray),
                    ),
                ])
            })
            .collect();
        if counted {
            lines.push(Line::styled(format!("  {} of {} · ↑↓ for the rest", picked + 1, commands.len()), Style::default().fg(Color::DarkGray)));
        }
        f.render_widget(Paragraph::new(lines), list);
        for n in 0..(list_rows as u16).min(list.height) {
            self.hit(Rect { y: list.y + n, height: 1, ..list }, tsp::Msg::Pick(first + n as usize));
        }
        if !card {
            self.draw_input(f, input, rows, cursor);
        }
        let (line, buttons) = self.composer_line(rule.width as usize);
        for (x, w, m) in buttons {
            self.hit(Rect { x: rule.x + x, y: rule.y, width: w, height: 1 }, m);
        }
        f.render_widget(Paragraph::new(line), rule);
        // a panel or an entry opened takes the screen between the status
        // line and the ask: nothing of the stream or the dock shows or
        // clicks beside it (the composer stays, for My Messages' reply)
        if self.detail.is_some() || self.panel.is_some() {
            let under = Rect { y: status.y + 1, height: ask.y.saturating_sub(status.y + 1), ..f.area() };
            self.layout.hits.borrow_mut().retain(|(r, _)| !r.intersects(under));
            f.render_widget(Clear, under);
        }
        // the panels' room: in from the sides, a blank row under the status
        // line (on it, a panel's top border ran into it), down
        // to the ask, never over the composer
        let mut room = f.area().inner(ratatui::layout::Margin { horizontal: 2, vertical: 1 });
        room.y += 1;
        room.height = room.height.saturating_sub(1).min(ask.y.saturating_sub(room.y));
        let decision = match self.panel {
            Some((Panel::Plan, _)) if room.height >= 3 && room.width >= 3 => self.plan_decision(),
            None if self.detail.is_none() => decision,
            _ => None,
        };
        let blocked = self.secret_window() || self.terminal_question().is_some() || self.tape;
        let mut shown = [None; 3];
        if let Some(decision) = decision.filter(|_| !blocked) {
            shown[decision.slot()] = Some(decision);
        }
        self.show_decisions(shown, now);
        if let Some((ix, scroll)) = self.detail {
            let e = &self.entries[ix];
            let area = room;
            let body = if e.detail.is_empty() && e.diff.is_empty() { &e.text } else { &e.detail };
            let w = area.width.saturating_sub(2) as usize;
            let text: Text = match e.kind {
                Kind::Mine | Kind::Post { .. } | Kind::Text => md::render(body, w, Style::default()).into_iter().map(Line::from).collect::<Vec<_>>().into(),
                _ => {
                    // an edit numbered and whole, as its card opened
                    let lang = crate::text::syntax::lang(tsp::tool_line(&e.text).target);
                    let mut lines = term::edit_lines(&e.diff, w, lang, usize::MAX, true).0;
                    lines.extend(body.lines().map(|l| Line::raw(l.to_owned())));
                    lines.into()
                }
            };
            // a call's box names it: "Write paths.rs"
            let call = match e.kind {
                Kind::Tool(_) => {
                    let t = tsp::tool_line(&e.text);
                    format!("{} {} · ", t.name, t.target)
                }
                _ => String::new(),
            };
            let p = Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .block(Block::default().borders(Borders::ALL).title(hint(&format!(" {} · {} · {call}Esc closes ", e.at, e.who), area.width)));
            // as tall as what it holds, wrapped as drawn (borders in), up to
            // the screen; it scrolls no further than its last line
            let need = p.line_count(area.width).min(u16::MAX as usize) as u16;
            let area = Rect { height: area.height.min(need), ..area };
            let end = need.saturating_sub(area.height);
            self.layout.detail_end.set(end);
            f.render_widget(Clear, area);
            f.render_widget(p.scroll((scroll.min(end), 0)), area);
        }
        if let Some((Panel::Diff, row)) = self.panel {
            return self.draw_diff(f, room, row as usize);
        }
        if let Some((Panel::Plan, row)) = self.panel {
            return self.draw_plan(f, room, row as usize);
        }
        if let Some((Panel::Branch, scroll)) = self.panel.filter(|_| !self.tern) {
            return self.draw_branch(f, room, scroll);
        }
        if let Some((Panel::Member(i), up)) = self.panel.filter(|_| !self.tern) {
            return self.draw_member(f, room, i, up);
        }
        if let Some((Panel::Steps, up)) = self.panel.filter(|_| !self.tern) {
            return self.draw_steps(f, room, up);
        }
        if let Some((Panel::Members, at)) = self.panel.filter(|_| !self.tern) {
            return self.draw_members(f, room, at as usize);
        }
        if let Some((open @ (Panel::Model(_) | Panel::Effort(_) | Panel::Rewind(_)), at)) = self.panel.filter(|_| !self.tern) {
            return self.draw_pick(f, room, open, at as usize);
        }
        if let Some((Panel::Copy, scroll)) = self.panel.filter(|_| !self.tern) {
            return self.draw_copy(f, room, scroll);
        }
        if let Some((Panel::Context, _)) = self.panel.filter(|_| !self.tern) {
            return self.draw_context(f, room);
        }
        if check_open {
            self.draw_project_check(f, check);
        }
        if let Some((open, scroll)) = self.panel {
            let mut area = room;
            let mut board = String::new();
            let _ = self.hub.board(&mut board);
            let mut lines = Vec::new();
            let mut spend_hits = Vec::new();
            let mut context_hits = Vec::new();
            let title = match open {
                Panel::Tasks => {
                    // tern's checklist: a task with parts a phase, its done
                    // and dropped parts too, newest first; the rest "other
                    // tasks"; each item's holder and measurements its note
                    let phases = {
                        let mut cache = self.phases.borrow_mut();
                        if cache.0 != board {
                            *cache = (board.clone(), self.board_phases(&board));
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
                // a post read whole: its conversation, oldest first; the
                // reply is written in the composer under it
                Panel::Inbox if let Some(i) = self.reading.filter(|&i| i < self.entries.len()) => {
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
                // the posts to the person as a mail list: a row a
                // conversation, newest first, the picked one marked
                Panel::Inbox => {
                    let rows = self.inbox();
                    let dim = Style::default().fg(Color::DarkGray);
                    for (n, (i, who, first, unread)) in rows.into_iter().enumerate() {
                        let mut head = vec![Span::styled(if n == scroll as usize { "› " } else { "  " }, Style::default().fg(Color::Cyan))];
                        // unread with a dot, in bold and "new", as a mail
                        // list's; read ones quiet
                        if unread {
                            head.push(Span::styled("● ", Style::default().fg(Color::Cyan)));
                            head.push(Span::styled(who, Style::default().add_modifier(Modifier::BOLD)));
                            head.push(Span::styled("  new", Style::default().fg(Color::Yellow)));
                            head.push(Span::styled(format!(" · {}", self.entries[i].at), dim));
                        } else {
                            head.push(Span::styled(who, Style::default().fg(Color::Gray)));
                            head.push(Span::styled(format!("  {}", self.entries[i].at), dim));
                        }
                        lines.push(Line::from(head));
                        lines.push(Line::styled(format!("    {}", cut(&first, area.width.saturating_sub(8) as usize)), dim));
                    }
                    if lines.is_empty() {
                        lines.push(Line::raw("Nothing for you yet"));
                        lines.push(Line::styled("Posts that mention you show here.", dim));
                    }
                    " My messages · ↑↓ pick · Enter opens · Esc closes "
                }
                Panel::Keys => {
                    lines = self.keys_lines(area.width.saturating_sub(2) as usize);
                    " Help · ↑↓ scroll · Esc closes "
                }
                // what the group spent, as tern's Spend window: the totals,
                // the account's limits, costs over time and daily turns
                Panel::Spend => {
                    let dim = Style::default().fg(Color::DarkGray);
                    let bold = Style::default().add_modifier(Modifier::BOLD);
                    let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
                    let w = area.width.saturating_sub(4) as usize;
                    let (merges, tasks) = self.costs();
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
                    for (period, v) in [("merge", &merges), ("task", &tasks)].into_iter().filter(|(_, v)| !v.is_empty()) {
                        lines.push(Line::styled(format!("Reported USD per {period} · ${:.2} (mean of {})", mean(v), v.len()), dim));
                    }
                    // a section per provider under its heading, of the login
                    // used now; one with nothing to show has none
                    for (company, section) in self.spend_sections(&members) {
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
                                    let stale = limit_reset(&mut reset, resets, false);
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
                    let mut chart = |title: String, values: &[f64], top: f64| {
                        lines.push(Line::raw(""));
                        lines.push(Line::styled(title, dim));
                        lines.push(Line::styled(spark(values, top, w), Style::default().fg(Color::Cyan)));
                    };
                    if merges.len() > 1 {
                        chart(format!("Reported USD per merge · ${:.2} → ${:.2}", merges[0], merges[merges.len() - 1]), &merges, 0.0);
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
                            if line.width() <= inner_width as usize {
                                1
                            } else {
                                Paragraph::new(line.clone()).wrap(Wrap { trim: false }).line_count(inner_width) as u16
                            }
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
                    self.spend.activity.terminal(w, &mut lines);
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
                    if let Some((label, url)) = self.spend_plan_link(&members) {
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
                    " Spend · ↑↓ scroll · Esc closes · ←→ show usage · Enter hides usage · click a chart name to filter "
                }
                Panel::Members
                | Panel::Member(_)
                | Panel::Diff
                | Panel::Plan
                | Panel::Model(_)
                | Panel::Effort(_)
                | Panel::Branch
                | Panel::Copy
                | Panel::Context
                | Panel::Steps
                | Panel::Rewind(_) => {
                    for a in self.agents.iter().filter(|a| !a.removed) {
                        lines.extend(self.member_facts(a, &board, room.width.saturating_sub(2) as usize));
                        lines.push(Line::raw(""));
                    }
                    " Members · ↑↓ scroll · Esc closes "
                }
            };
            let p = Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::default().borders(Borders::ALL).title(hint(title, area.width)));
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
        if self.tape {
            self.draw_tape(f);
        }
    }

    /// A button drawn at `area`: a click there sends `m`.
    pub(super) fn hit(&self, area: Rect, m: tsp::Msg) {
        self.layout.hits.borrow_mut().push((area, m));
    }

    /// What a click at `at` sends: the button drawn last under it.
    pub(super) fn hit_at(&self, at: Position) -> Option<tsp::Msg> {
        self.layout.hits.borrow().iter().rev().find(|(r, _)| r.contains(at)).map(|(_, m)| m.clone())
    }

    /// A list's rows drawn in `area` from its line `top` on, `h` lines
    /// each: a click on a row sends its message; a row with none takes no click.
    pub(super) fn hit_rows(&self, area: Rect, top: usize, h: u16, rows: impl IntoIterator<Item = Option<tsp::Msg>>) {
        for (n, m) in rows.into_iter().enumerate() {
            let Some(y) = (n * h as usize).checked_sub(top) else { continue };
            if y >= area.height as usize {
                break;
            }
            if let Some(m) = m {
                self.hit(Rect { y: area.y + y as u16, height: h.min(area.height - y as u16), ..area }, m);
            }
        }
    }

    /// The open box scrolled `by` rows, never past its last line.
    pub(super) fn scroll_detail(&mut self, by: isize) {
        let end = self.layout.detail_end.get();
        if let Some((_, scroll)) = &mut self.detail {
            *scroll = (*scroll).min(end).saturating_add_signed(by as i16).min(end);
        }
    }

    /// The Work Tape's lanes moved `by` lanes, up for less than 0; its
    /// draw keeps the last lane at the bottom.
    pub(super) fn scroll_tape(&self, by: isize) {
        let (top, fit) = self.layout.tape_top.get();
        self.layout.tape_top.set((top.saturating_add_signed(by), fit));
    }

    /// The Work Tape's page for PgUp/PgDn: the lanes that fit, as drawn.
    pub(super) fn tape_page(&self) -> isize {
        self.layout.tape_top.get().1.max(1) as isize
    }

    /// tern's Work Tape over the screen: a lane per member, its calls as
    /// cells in time (yellow while one runs, red where one failed), then a
    /// lane per task with its stages; under each its state, what it says
    /// beside its name and its latest span. A member's name opens its
    /// stream, as a click on its lane in tern.
    fn draw_tape(&self, f: &mut Frame) {
        let area = f.area();
        // it takes every click over it, as tern's modal does
        self.hit(area, tsp::Msg::Tape(true));
        let (start, now, lanes) = self.tape_lanes();
        // the lanes that fit under the borders and the time row, two rows
        // each, from the first scrolled to; the last stays at the bottom
        let fit = (area.height.saturating_sub(3) / 2).max(1) as usize;
        let top = self.layout.tape_top.get().0.min(lanes.len().saturating_sub(fit));
        self.layout.tape_top.set((top, fit));
        let dim = Style::default().fg(Color::DarkGray);
        let name_w = lanes.iter().map(|l| l.name.chars().count()).max().unwrap_or(0) + 2;
        let w = (area.width as usize).saturating_sub(name_w + 2).max(4);
        let total = now.saturating_sub(start).max(1);
        let col = |t: u64| ((t.saturating_sub(start) as u128 * w as u128 / total as u128) as usize).min(w - 1);
        let ago = format!("{} ago", elapsed(Duration::from_millis(total)));
        let mut lines = vec![Line::from(vec![Span::raw(" ".repeat(name_w)), Span::styled(format!("{ago:<0$}now", w - 3), dim)])];
        // a failure shows over a run, a run over what went well
        let rank = |s: Option<&str>| match s {
            Some("err") => 3,
            Some("run") => 2,
            Some(_) => 1,
            None => 0,
        };
        for (n, l) in lanes.iter().enumerate().skip(top).take(fit) {
            let mut cells: Vec<Option<&str>> = vec![None; w];
            for s in &l.spans {
                for c in &mut cells[col(s.t0)..=col(s.t1.unwrap_or(now))] {
                    if rank(Some(s.state)) > rank(*c) {
                        *c = Some(s.state);
                    }
                }
            }
            let name_style = if l.member { Style::default().fg(name_color(&l.key)) } else { Style::default() }.add_modifier(Modifier::BOLD);
            let mut row = vec![Span::styled(format!("{:<name_w$}", l.name), name_style)];
            row.extend(cells.into_iter().map(|c| match c {
                Some("err") => Span::styled("█", Style::default().fg(Color::Red)),
                Some("run") => Span::styled("█", Style::default().fg(Color::Yellow)),
                Some(_) => Span::styled("█", Style::default().fg(if l.member { Color::Green } else { Color::Cyan })),
                None => Span::styled("·", dim),
            }));
            lines.push(Line::from(row));
            let mut said = vec![l.status.to_owned()];
            said.extend([l.meta.clone()].into_iter().filter(|m| !m.is_empty()));
            said.extend(l.spans.last().map(|s| s.label.clone()));
            lines.push(Line::from(vec![Span::raw(" ".repeat(name_w)), Span::styled(cut(&said.join(" · "), w), dim)]));
            if l.member {
                let y = area.y + 2 + (n - top) as u16 * 2;
                if y < area.bottom().saturating_sub(1) {
                    self.hit(Rect { x: area.x + 1, y, width: name_w as u16, height: 1 }, tsp::Msg::Thread(l.key.clone()));
                }
            }
        }
        // past the screen it says which lanes show and the keys that move them
        let more =
            if lanes.len() > fit { format!("lanes {}–{} of {} ↑↓ · ", top + 1, (top + fit).min(lanes.len()), lanes.len()) } else { String::new() };
        let title = format!(" Work Tape · {more}a member's name opens its stream · Esc closes ");
        f.render_widget(Clear, area);
        f.render_widget(Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(hint(&title, area.width))), area);
    }

    /// Tells the hub what each member is doing, for the others' `read`.
    pub(super) fn publish(&self) {
        for a in self.agents.iter().filter(|a| !a.removed) {
            self.hub.set_doing(&a.name, &activity(a), a.doing_for());
            self.hub.set_warm(&a.name, a.cache.map(|(t, ttl)| t + ttl));
        }
        let unread: Vec<i64> = self.unread.iter().map(|&i| self.entries[i].post).collect();
        self.hub.set_unread(&unread);
    }

    /// Each member, its dot and name ("⠋ alice"; its context only once it
    /// is 70% full; what it does is the dock's), then the group's spend and
    /// the key to the members panel, which has the rest.
    /// Drawn at `area` as tern's tray, folded: each member, then each
    /// shell and subagent a member runs in the background. A click on a
    /// member or shell peeks at it, again closes the peek; on a subagent
    /// opens its steps.
    pub(super) fn status_line(&self, area: Rect) -> Line<'_> {
        let dim = Style::default().fg(Color::DarkGray);
        let shown: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let width = |spans: &[Span]| spans.iter().map(|s| s.width() as u16).sum::<u16>();
        let peek = |r: String| tsp::Msg::Peek(if self.peek.as_ref() == Some(&r) { String::new() } else { r });
        let (key, label) = match area.width {
            1..=5 => ("", ""),
            6..=13 => ("Ctrl+O", ""),
            _ => ("Ctrl+O", " members"),
        };
        let members = [Span::styled(key, Style::default().add_modifier(Modifier::BOLD)), Span::styled(label, dim)];
        let members_w = width(&members);
        let mut tail = Vec::with_capacity(4);
        if area.width == 0 || area.width.saturating_sub(members_w + 6) >= 5 {
            tail.push(Span::styled("spend", dim));
            tail.push(Span::styled(" · ", dim));
        }
        let spend_w = width(&tail);
        tail.extend(members);
        // too wide for the terminal: a member's role goes first, then its
        // context, then the members' part ends in "…", so the spend and the
        // key stay whole
        let (mut spans, mut hits) = self.status_members(&shown, true, true, peek);
        for (role, context) in [(false, true), (false, false)] {
            if area.width == 0 || width(&spans) + width(&tail) <= area.width {
                break;
            }
            (spans, hits) = self.status_members(&shown, role, context, peek);
        }
        let room = area.width.saturating_sub(width(&tail));
        if area.width > 0 && width(&spans) > room {
            let mut left = room.saturating_sub(3);
            let mut fit = Vec::new();
            for s in spans {
                let w = s.width() as u16;
                if w < left {
                    left -= w;
                    fit.push(s);
                } else {
                    fit.push(Span::styled(cut(&s.content, left.saturating_sub(1) as usize), s.style));
                    break;
                }
            }
            fit.push(Span::raw(if room >= 3 { "   " } else { "" }));
            spans = fit;
        }
        // what shows is clicked, not the pad after it: a member cut away
        // has no click
        let shown_w = width(&spans).saturating_sub(3);
        for (start, end, m) in hits {
            let end = end.min(shown_w);
            if start < end {
                self.hit(Rect { x: area.x + start, y: area.y, width: end - start, height: 1 }, m);
            }
        }
        // the spend opens its panel, "Ctrl+O members" the members', as the
        // composer's rule did
        let x = area.x + width(&spans);
        if area.width > 0 {
            if spend_w > 0 {
                self.hit(Rect { x, y: area.y, width: spend_w - 3, height: 1 }, tsp::Msg::Spend);
            }
            if members_w > 0 {
                self.hit(Rect { x: x + spend_w, y: area.y, width: members_w, height: 1 }, tsp::Msg::Members);
            }
        }
        spans.extend(tail);
        Line::from(spans)
    }

    /// The status line's members and background work, without or with
    /// each member's context, and where each is to click: its start and
    /// end cells.
    fn status_members(&self, shown: &[&Agent], role: bool, context: bool, peek: impl Fn(String) -> tsp::Msg) -> (Vec<Span<'_>>, Vec<(u16, u16, tsp::Msg)>) {
        let dim = Style::default().fg(Color::DarkGray);
        // up to 7 spans a member and the status line's 4 after them: sized
        // once, not grown each frame
        let mut spans: Vec<Span> = Vec::with_capacity(shown.len() * 7 + 4);
        let mut hits = Vec::new();
        let width = |spans: &[Span]| spans.iter().map(|s| s.width() as u16).sum::<u16>();
        let mut hit = |start: u16, spans: &[Span], m: tsp::Msg| hits.push((start, width(spans), m));
        for a in shown {
            let start = width(&spans);
            let (dot, color) = dot(a);
            spans.push(Span::styled(format!("{dot} "), Style::default().fg(color)));
            spans.push(Span::styled(a.name.clone(), Style::default().add_modifier(Modifier::BOLD)));
            // its role, dim after its name
            if let Some(r) = self.hub.role(&a.name).filter(|_| role) {
                spans.push(Span::styled(" ", dim));
                spans.push(Span::styled(r.name(), dim));
            }
            // what a member does and since when the dock's spinner row says
            // (poll 21); one stopped or not started it has not, so it stays
            if self.waits_for_sign_in(&a.name) {
                spans.push(Span::styled(" waits for the user", Style::default().fg(Color::Red)));
            } else if matches!(a.status, Status::Exited | Status::NotStarted) {
                spans.push(Span::styled(format!(" {}", activity(a)), Style::default().fg(Color::Gray)));
            }
            if let Some((text, style)) = context_span(a.context, a.window).filter(|(_, s)| context && s.fg != Some(Color::DarkGray)) {
                spans.push(Span::styled(format!(" context {text}"), style));
            }
            hit(start, &spans, peek(a.name.clone()));
            spans.push(Span::raw("   "));
        }
        let mut bg = Vec::new();
        for a in shown {
            bg.extend(a.jobs.iter().map(|j| (j.what.clone(), &a.name, j.since, peek(tsp::job_ref(a, j)))));
        }
        for (id, e) in self.subs() {
            let a = &self.agents[e.agent.unwrap_or_default()];
            bg.push((tsp::tool_line(&e.text).target.to_owned(), &a.name, e.since, tsp::Msg::Open(format!("{}/{id}", a.name))));
        }
        for (what, name, since, m) in bg {
            let start = width(&spans);
            spans.push(Span::styled("⚙ ", Style::default().fg(Color::Cyan)));
            spans.push(Span::raw(cut(&what, 24)));
            spans.push(Span::styled(format!(" @{name} {}", elapsed(since.elapsed())), dim));
            hit(start, &spans, m);
            spans.push(Span::raw("   "));
        }
        (spans, hits)
    }

    /// Over the message line, only what waits on the person: an open poll
    /// and a branch ready to merge. The tasks members hold are Ctrl+T's,
    /// what each does the dock's.
    pub(super) fn tasks_line(&self) -> Line<'_> {
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let ready = self.hub.ready();
        // nothing voted on or ready: no row, the stream keeps it
        if ready.is_empty() && !board.lines().any(|l| poll_item(l).is_some()) {
            return Line::default();
        }
        let mut spans = Vec::new();
        // an open poll, so it is not forgotten: "poll 3 1/3 Sub-agents?"
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            spans.push(Span::raw(if spans.is_empty() { " " } else { "   " }));
            spans.push(Span::styled(format!(" poll {id} {voted} "), Style::default().fg(Color::Black).bg(Color::Cyan)));
            spans.push(Span::raw(format!(" {}", cut(question, 28))));
        }
        if !ready.is_empty() {
            let list: Vec<String> = ready.iter().map(|(n, c)| format!("@{n} {}", &c[..c.len().min(7)])).collect();
            spans.push(Span::raw(if spans.is_empty() { " " } else { "   " }));
            spans.push(Span::styled(" Ready to /merge ", Style::default().fg(Color::Black).bg(Color::Green)));
            spans.push(Span::raw(format!(" {}", list.join("  ·  "))));
        }
        Line::from(spans)
    }

    /// Over the board, as tern's dock: a row per check collab runs, its
    /// bar sweeping and its time, where it was silent until it passed or
    /// failed; then, while members work, a spinner, the time since the
    /// first of them started and what each does. Live shell jobs with a
    /// counter come last, with one click target per job or overflow row.
    fn work_lines(&self, width: usize) -> (Vec<Line<'static>>, Vec<tsp::Msg>) {
        const BAR: usize = 18;
        let dim = Style::default().fg(Color::DarkGray);
        let mut lines: Vec<Line> = self
            .hub
            .checks()
            .into_iter()
            .map(|(id, at, progress)| {
                let t = at.elapsed();
                let (lit, place, failed) = match progress {
                    // a nextest run's place fills the bar from the left
                    Some(p) => {
                        let fill = (p.done as usize * BAR).checked_div(p.total as usize).unwrap_or(0).min(BAR);
                        let failed = (p.failed > 0).then(|| format!("· {} failed ", p.failed));
                        (0..fill, format!("· {}/{} ", p.done, p.total), failed)
                    }
                    // no end is known: a block sweeps across, as tern's bar
                    None => {
                        let lit = (t.as_millis() / 150) as usize % (BAR * 2 - 8);
                        let lit = if lit < BAR - 4 { lit } else { BAR * 2 - 8 - lit };
                        (lit..lit + 4, String::new(), None)
                    }
                };
                let bar: String = (0..BAR).map(|n| if lit.contains(&n) { '━' } else { '─' }).collect();
                let label = format!("check · task {id} {place}");
                let failed = failed.unwrap_or_default();
                let time = format!(" {}", elapsed(t));
                let pad = width.saturating_sub(label.chars().count() + failed.chars().count() + BAR + time.chars().count());
                Line::from(vec![
                    Span::raw(" ".repeat(pad)),
                    Span::styled(label, dim),
                    Span::styled(failed, Style::default().fg(Color::Red)),
                    Span::styled(bar, Style::default().fg(Color::Cyan)),
                    Span::styled(time, dim),
                ])
            })
            .collect();
        let busy: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking)).collect();
        if let Some(since) = busy.iter().filter_map(|a| a.since).min() {
            // one line: what each does, its own line ends as spaces
            let label = busy.iter().map(|a| format!("@{} {}", a.name, screen_activity(a).replace('\n', " "))).collect::<Vec<_>>().join(" · ");
            let head = format!(" {} {} ", spin(since.elapsed().as_millis(), true), elapsed(since.elapsed()));
            lines.push(Line::from(vec![
                Span::styled(head.clone(), Style::default().fg(LOGO_BLUE)),
                Span::styled("| ", dim),
                Span::raw(cut(&label, width.saturating_sub(head.chars().count() + 2))),
            ]));
        }
        let jobs = self.progress_jobs();
        let more = jobs.len().saturating_sub(job_output::SHOWN_JOBS);
        let hidden = (more > 0).then(|| jobs[0].key.clone());
        let rows = jobs.len() - more + usize::from(hidden.is_some());
        let mut clicks = Vec::with_capacity(rows);
        for (n, entry) in jobs.into_iter().skip(more).enumerate() {
            let hook = if n + 1 == rows { " └─ " } else { " ├─ " };
            let crate::nextest::Progress { done, total, failed } = entry.progress;
            let place = format!(" {done}/{total}");
            let failed = if failed == 0 { String::new() } else { format!(" · {failed} failed") };
            let time = format!(" {}", elapsed(entry.job.since.elapsed()));
            let room = width.saturating_sub(hook.width() + place.len() + failed.width() + time.width());
            let label = entry.label();
            let label = if label.width() <= room {
                label
            } else if room == 0 {
                String::new()
            } else {
                cut(&label, room - 1)
            };
            let pad = " ".repeat(room.saturating_sub(label.width()));
            lines.push(Line::from(vec![
                Span::styled(hook, dim),
                Span::raw(label),
                Span::styled(place, dim),
                Span::styled(failed, Style::default().fg(Color::Red)),
                Span::raw(pad),
                Span::styled(time, dim),
            ]));
            clicks.push(tsp::Msg::Peek(entry.key));
        }
        if let Some(key) = hidden {
            lines.push(Line::from(Span::styled(format!(" └─ +{more} more"), dim)));
            clicks.push(tsp::Msg::Peek(key));
        }
        (lines, clicks)
    }

    /// Over the composer, as tern's queue: each post of the person's a
    /// member has not got yet (busy, or held for a restart) and whom it
    /// waits for, the one Alt+↑ takes back saying so; then, while the
    /// composer is empty and more than one is offered, what each member
    /// thinks the person writes next, newest first, for Tab one by one.
    /// Each line comes with its buttons: where each starts, how wide, what
    /// its click does, as tern's.
    pub(super) fn queue_lines(&self, width: usize) -> Vec<Buttoned> {
        let dim = Style::default().fg(Color::DarkGray);
        let key = Style::default().fg(Color::Cyan);
        // a span, and a button when it does something
        let push = |line: &mut Buttoned, span: Span<'static>, m: Option<tsp::Msg>| {
            let (x, w) = (line.0.width() as u16, span.width() as u16);
            line.0.spans.push(span);
            line.1.extend(m.map(|m| (x, w, m)));
        };
        let queued = self.queued();
        let editable = queued.iter().rev().map(|q| q.0).find(|&id| self.cancellable(id));
        let mut lines: Vec<_> = queued
            .into_iter()
            .map(|(id, body, who)| {
                let tail = format!("  waits for {}  ", who.join(" "));
                // Steer stops their turns, so it reaches them now; Cancel
                // takes it back while no member has it; the newest, Edit
                let steer = (" steer ", tsp::Msg::SteerQueued(who.iter().map(|w| w.trim_start_matches('@').to_owned()).collect()));
                let back = match (Some(id) == editable, self.cancellable(id)) {
                    (true, _) => Some((" Alt+↑ edit ", tsp::Msg::CancelQueued(id))),
                    (false, true) => Some((" cancel ", tsp::Msg::CancelQueued(id))),
                    _ => None,
                };
                let buttons = steer.0.len() + back.as_ref().map_or(0, |b| b.0.chars().count() + 1);
                let room = width.saturating_sub(Span::raw(&tail).width() + buttons + 3);
                let mut line = (Line::default(), Vec::new());
                push(&mut line, Span::styled(" ↳ ", key), None);
                push(&mut line, Span::raw(cut(body.lines().next().unwrap_or_default(), room)), None);
                push(&mut line, Span::styled(tail, dim), None);
                push(&mut line, Span::styled(steer.0, key.add_modifier(Modifier::REVERSED)), Some(steer.1));
                if let Some((label, m)) = back {
                    push(&mut line, Span::raw(" "), None);
                    push(&mut line, Span::styled(label, key.add_modifier(Modifier::REVERSED)), Some(m));
                }
                line
            })
            .collect();
        // a click takes one, as Tab takes the newest
        if self.input.is_empty() && self.replying().is_none() && self.searching.is_none() && self.ghosts.len() > 1 {
            let count = self.ghosts.len().min(VISIBLE_SUGGESTIONS) - 1;
            let space = width.saturating_sub(2 + 5 * (count - 1)) / count;
            let mut line = (Line::default(), Vec::new());
            push(&mut line, Span::raw("  "), None);
            for (n, g) in self.ghosts.iter().rev().skip(1).take(count).enumerate() {
                if n > 0 {
                    push(&mut line, Span::styled("  ·  ", dim), None);
                }
                push(&mut line, Span::styled(suggestion_label(&g.text, space.min(40)), dim), Some(tsp::Msg::Suggest(g.text.clone())));
            }
            lines.push(line);
        }
        lines
    }

    /// tern's composer bar, under the message: My Messages first, the
    /// branch (a click opens the Branch panel), whom the
    /// message goes to, each reference picked in its colour, the session's
    /// name last; at the right Stop all while a member works, else Send.
    pub(super) fn composer_line(&self, width: usize) -> Buttoned {
        let dim = Style::default().fg(Color::DarkGray);
        // the status bar's, on the same line: the members and
        // the spend are the status line's, at the top
        let (mut left, mut right) = self.footer_segs();
        if !self.head.is_empty() {
            left.push((Span::styled(format!("⎇ {}", self.head), dim), Some(tsp::Msg::Branch)));
        }
        // a name that is no member's stands out before it is sent; not for
        // a reply, which goes to its post's writer
        if !self.input.is_empty()
            && self.replying().is_none()
            && self.noting.is_none()
            && let Some(to) = self.recipients()
        {
            let color = match to.as_str() {
                t if t.starts_with("→ no one") => Color::Yellow,
                t if t.starts_with("interrupts") => Color::Magenta,
                _ => Color::Cyan,
            };
            left.push((Span::styled(to, Style::default().fg(color)), None));
        }
        let gh = self.gh_refs.borrow();
        for (_, _, scheme, n) in refs::tokens(if self.noting.is_some() { "" } else { self.input.text() }) {
            left.push((Span::styled(refs::chip(scheme, n).1, ref_style(refs::style(scheme, n, &gh.refs))), None));
        }
        if let Some(name) = &self.opts.name {
            left.push((Span::styled(name.clone(), dim), None));
        }
        let working = self.agents.iter().any(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking));
        // a note is written in its panel's field, which sends it: no Send
        // here that reads as a message to the group
        if self.noting.is_some() {
            return bar(left, "─", right, width);
        }
        right.push(if working {
            (Span::styled("■ Stop all", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)), Some(tsp::Msg::StopAll))
        } else {
            (Span::styled("⏎ Send", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)), Some(tsp::Msg::Submit(self.watched().map(str::to_owned))))
        });
        bar(left, "─", right, width)
    }

    /// tern's status bar, on the composer's rule: a narrowed stream, My
    /// Messages with what is unread; at the right each open poll (to vote
    /// on, in yellow), a pause and what waits on it, then the restart to
    /// run or Help. Each a click does what tern's does.
    fn footer_segs(&self) -> (Vec<Seg>, Vec<Seg>) {
        let fresh = self.first_screen();
        let mut left: Vec<Seg> = Vec::new();
        // first on the bar, in color so its ✉ shows
        let n = self.unread.len();
        if !fresh || n > 0 {
            let inbox = if n == 0 {
                Span::styled("✉ messages", Style::default().fg(Color::Cyan))
            } else {
                Span::styled(format!("✉ messages · {n} new"), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))
            };
            left.push((inbox, Some(tsp::Msg::Inbox)));
        }
        let only = match self.filter {
            Filter::All => None,
            Filter::Group => Some("group only".to_owned()),
            Filter::Agent(i) => Some(format!("@{} only", self.agents[i].name)),
        };
        if let Some(only) = only {
            left.push((Span::styled(format!("{only} · click for all"), Style::default().fg(Color::Magenta)), Some(tsp::Msg::ShowAll)));
        }
        let mut right: Vec<Seg> = Vec::new();
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut options = Vec::new();
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            let Ok(n) = id.parse::<i64>() else { continue };
            right.push(if self.hub.ballot(n, &self.opts.human, &mut options).unwrap_or(false) {
                (Span::styled(format!("poll {id} · vote · {}", cut(question, 28)), Style::default().fg(Color::Yellow)), Some(tsp::Msg::Ballot(n)))
            } else {
                (Span::styled(format!("poll {id} {voted} {}", cut(question, 28)), Style::default().fg(Color::Blue)), None)
            });
        }
        if self.paused {
            let label = match self.held.len() {
                0 => "Paused".to_owned(),
                n => format!("Paused · {n} waiting"),
            };
            right.push((Span::styled(label, Style::default().fg(Color::Yellow)), Some(tsp::Msg::Resume)));
        }
        if let Some((label, style)) = self.restart_label() {
            let click = (!self.building && !self.waiting).then_some(tsp::Msg::Restart);
            right.push((Span::styled(label, style), click));
        } else if !fresh {
            right.push((Span::raw("Help"), Some(tsp::Msg::Keys)));
        }
        (left, right)
    }

    fn draw_input(&self, f: &mut Frame, area: Rect, rows: Vec<String>, cursor: (usize, usize)) {
        let [rule, area] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
        // A reply names its writer. A review command is still only a draft.
        let mut label = self.replying().map_or_else(String::new, |e| format!(" reply to @{} ", e.who));
        if label.is_empty()
            && !self.tern
            && self.noting.is_none()
            && let Some(hint) = self.review_hint()
        {
            label = format!(" {hint} ");
        }
        let dash = "─".repeat((rule.width as usize).saturating_sub(label.chars().count() + 1));
        let dim = Style::default().fg(Color::DarkGray);
        f.render_widget(Paragraph::new(Line::from(vec![Span::styled(dash, dim), Span::styled(label, Style::default().fg(Color::Cyan))])), rule);
        // a terminal too short to leave it a row under its rule
        if area.height == 0 {
            return;
        }
        // a note is written in its panel's field, with its caret: the text
        // shows there once
        if self.noting.is_some() {
            f.render_widget(Paragraph::new(Line::styled("  ✎ the note is written in the panel above", dim)), area);
            return;
        }
        // keep the cursor's row in view
        let h = area.height as usize;
        let top = (cursor.1 + 1).saturating_sub(h);
        let gh = self.gh_refs.borrow();
        let mut lines: Vec<Line> = rows
            .into_iter()
            .enumerate()
            .skip(top)
            .take(h)
            .map(|(n, r)| {
                let head = if n == 0 { Span::styled("> ", Style::default().fg(Color::Cyan)) } else { Span::raw("  ") };
                // a picked reference stands out in its kind's colour, as tern's
                let mut spans = vec![head];
                let mut at = 0;
                for (from, to, scheme, n) in refs::tokens(&r) {
                    spans.push(Span::raw(r[at..from].to_owned()));
                    spans.push(Span::styled(r[from..to].to_owned(), ref_style(refs::style(scheme, n, &gh.refs))));
                    at = to;
                }
                spans.push(Span::raw(r[at..].to_owned()));
                Line::from(spans)
            })
            .collect();
        drop(gh);
        // what a member thinks the person writes next, dim, for Tab
        // a reply's, what its member thinks the person answers
        if self.input.is_empty()
            && self.searching.is_none()
            && let Some(line) = lines.first_mut()
        {
            let ghost = match self.replying() {
                Some(e) => self.ghosts.iter().find_map(|g| g.for_member(&e.who)),
                None => self.ghosts.last().map(|g| g.text.as_str()),
            };
            if let Some(g) = ghost {
                let width = usize::from(area.width).saturating_sub(line.width());
                line.spans.push(Span::styled(suggestion_placeholder(g, width), dim));
            }
        }
        // the rest of a message sent before, dim after the caret: its line
        if let (Some(g), Some(line)) = (self.history_ghost().and_then(|g| g.lines().next()), lines.get_mut(cursor.1 - top)) {
            line.spans.push(Span::styled(g.to_owned(), dim));
        }
        f.render_widget(Paragraph::new(lines), area);
        if self.detail.is_none() {
            f.set_cursor_position(Position::new(area.x + 2 + cursor.0 as u16, area.y + (cursor.1 - top) as u16));
        }
    }

    /// What a restart is at, if one is building, waiting or to be run.
    pub(super) fn restart_label(&self) -> Option<(String, Style)> {
        if self.building {
            return Some(("⟳ Building".into(), Style::default().fg(Color::Yellow)));
        }
        if self.waiting {
            let busy: Vec<String> =
                self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking)).map(|a| format!("@{}", a.name)).collect();
            return Some((format!("⟳ Restart waits for {}", busy.join(" ")), Style::default().fg(Color::Yellow)));
        }
        self.review.stale.map(|s| (format!("⟳ {s}"), Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)))
    }
}
