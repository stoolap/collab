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

mod panels;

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

pub(super) type ShownDecisions = std::cell::Cell<[Option<(Decision, DecisionFrame)>; 3]>;

/// What the terminal's frame keeps of its last draw.
#[derive(Default)]
pub(super) struct State {
    /// The Work Tape's first lane shown and how many fit, as it was last
    /// drawn: ↑↓, PgUp/PgDn and the wheel move the first.
    tape_top: std::cell::Cell<(usize, usize)>,
    /// The terminal screen's buttons as last drawn: where each is and the
    /// message its click sends, as tern's do; the last drawn is on top.
    pub(super) hits: std::cell::RefCell<Vec<(Rect, tsp::Msg)>>,
    pub(super) mouse: mouse::Mouse<tsp::Msg>,
    pub(super) input_selection: std::cell::RefCell<selection::Region>,
    pub(super) stream_selection: std::cell::RefCell<selection::Region>,
    pub(super) stream_ranges: std::cell::RefCell<Vec<selection::Range>>,
    pub(super) overlay_selection: std::cell::RefCell<selection::Regions>,
    pub(super) selection_clipboard: selection::Clipboard,
    input_breaks: std::cell::RefCell<Vec<crate::text::LineBreak>>,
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
}

impl App {
    pub(super) fn show_decisions(&self, shown: [Option<Decision>; 3], now: Instant) {
        self.record_decisions(shown, DecisionFrame::Drawn(now));
    }

    pub(super) fn record_decisions(&self, shown: [Option<Decision>; 3], frame: DecisionFrame) {
        let old = self.surface.shown_decisions.get();
        let next = std::array::from_fn(|i| {
            shown[i].map(|id| {
                old[i]
                    .filter(|(before, held)| *before == id && !matches!((*held, frame), (DecisionFrame::AwaitingAck(_), DecisionFrame::Drawn(_))))
                    .unwrap_or((id, frame))
            })
        });
        if next != old {
            self.surface.shown_decisions.set(next);
        }
    }

    pub(super) fn ack_decisions(&self, seq: u64, at: Instant) {
        let old = self.surface.shown_decisions.get();
        let next = old.map(|entry| match entry {
            Some((id, DecisionFrame::AwaitingAck(frame))) if seq >= frame => Some((id, DecisionFrame::Drawn(at))),
            _ => entry,
        });
        if next != old {
            self.surface.shown_decisions.set(next);
        }
    }

    pub(super) fn decision_is_ready(&self, decision: Decision, now: Instant) -> bool {
        matches!(self.surface.shown_decisions.get()[decision.slot()],
            Some((shown, DecisionFrame::Drawn(since))) if shown == decision && now.duration_since(since) >= Duration::from_millis(300))
    }

    pub(super) fn decision_is_shown(&self, decision: Decision) -> bool {
        self.surface.shown_decisions.get()[decision.slot()].is_some_and(|(shown, _)| shown == decision)
    }

    pub(super) fn draw(&self, f: &mut Frame) {
        self.draw_at(f, Instant::now());
    }

    pub(super) fn draw_at(&self, f: &mut Frame, now: Instant) {
        self.layout.hits.borrow_mut().clear();
        self.layout.overlay_selection.borrow_mut().start_frame();
        self.draw_main(f, now);
        if !matches!(self.panel, Some((Panel::MemberCommand, _))) {
            self.draw_question(f);
        }
        if let Some(group) = &self.sign_in {
            self.layout.hits.borrow_mut().retain(|(_, msg)| matches!(msg, tsp::Msg::StopAll));
            group.window.terminal(&self.sign_in_waiting(), f, self.layout.overlay_selection.borrow_mut().next(), |area, act| {
                self.hit(area, tsp::Msg::SignInAction(act));
            });
        }
        if let Some(window) = &self.other_endpoints {
            self.layout.hits.borrow_mut().retain(|(_, msg)| matches!(msg, tsp::Msg::StopAll));
            window.terminal(f, self.layout.overlay_selection.borrow_mut().next(), |area, act| self.hit(area, tsp::Msg::EndpointAction(act)));
        }
        if self.panel.is_some()
            || self.detail.is_some()
            || self.sign_in.is_some()
            || self.other_endpoints.is_some()
            || self.terminal_question().is_some()
            || self.tape
        {
            self.layout.input_selection.borrow_mut().hide();
            self.layout.stream_selection.borrow_mut().hide();
        }
        self.layout.overlay_selection.borrow_mut().finish_frame();
    }

    fn draw_main(&self, f: &mut Frame, now: Instant) {
        use crate::text::LineBreak;
        let width = f.area().width.saturating_sub(2) as usize;
        let mut breaks = self.layout.input_breaks.borrow_mut();
        breaks.clear();
        let (rows, cursor) = self.input.layout_mapped(width, |row, offset| {
            let hard = row == 0 || self.input.text().as_bytes().get(offset.saturating_sub(1)) == Some(&b'\n');
            breaks.push(if hard { LineBreak::Hard } else { LineBreak::Soft(0) });
        });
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
            self.draw_input(f, input, rows, cursor, &breaks);
        } else {
            self.layout.input_selection.borrow_mut().hide();
        }
        let (line, buttons) = match self.terminal_hint {
            Some(hint) => (Line::styled(hint, Style::default().fg(Color::Yellow)), Vec::new()),
            None => self.composer_line(rule.width as usize),
        };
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
        self.draw_detail(f, room);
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
        if let Some((Panel::MemberCommand, at)) = self.panel {
            return self.draw_member_command(f, room, at as usize);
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
        self.draw_dock_panel(f, room);
        if self.tape {
            self.draw_tape(f);
        }
    }

    fn draw_detail(&self, f: &mut Frame, room: Rect) {
        if let Some((ix, scroll)) = self.detail {
            let e = &self.entries[ix];
            let area = room;
            let body = if e.topic == super::history::USES_TOPIC || e.detail.is_empty() && e.diff.is_empty() { &e.text } else { &e.detail };
            let w = area.width.saturating_sub(2) as usize;
            let text: Text = match e.kind {
                Kind::Mine | Kind::Post { .. } | Kind::Text => md::render(body, w, Style::default()).into_iter().map(Line::from).collect::<Vec<_>>().into(),
                _ => {
                    // an edit numbered and whole, as its card opened
                    let lang = crate::text::syntax::lang(tsp::tool_line(&e.text).target);
                    let mut lines = term::edit_lines(&e.diff, w, lang, usize::MAX, true, self.light).0;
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
            let p = Paragraph::new(text.clone())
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
            let inner = area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
            self.record_panel_lines(f, &text.lines, inner, scroll.min(end), true);
        }
    }

    pub(super) fn record_panel_lines(&self, f: &mut Frame, lines: &[Line<'_>], area: Rect, scroll: u16, wrap: bool) {
        let displayed = selection::Displayed::paragraph(lines, scroll, area, f.buffer_mut(), wrap.then_some(Wrap { trim: false }));
        self.layout.overlay_selection.borrow_mut().next().record(f, area, displayed);
    }

    pub(super) fn paint_panel<'a>(&self, f: &mut Frame, area: Rect, text: impl Into<Text<'a>>, block: Option<Block<'a>>, scroll: u16, wrap: bool) {
        let text = text.into();
        let inner = block.as_ref().map_or(area, |b| b.inner(area));
        let mut p = Paragraph::new(text.clone()).scroll((scroll, 0));
        if let Some(block) = block {
            p = p.block(block);
        }
        if wrap {
            p = p.wrap(Wrap { trim: false });
        }
        f.render_widget(p, area);
        self.record_panel_lines(f, &text.lines, inner, scroll, wrap);
    }

    /// A button drawn at `area`: a click there sends `m`.
    pub(super) fn hit(&self, area: Rect, m: tsp::Msg) {
        self.layout.hits.borrow_mut().push((area, m));
    }

    /// What a click at `at` sends: the button drawn last under it.
    #[cfg(test)]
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
        self.paint_panel(f, area, lines, Some(Block::default().borders(Borders::ALL).title(hint(&title, area.width))), 0, false);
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
            tail.push(Span::styled("usage", dim));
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
            let (place, failed) = entry.progress.map_or_else(
                || (String::new(), String::new()),
                |crate::nextest::Progress { done, total, failed }| {
                    (format!(" {done}/{total}"), if failed == 0 { String::new() } else { format!(" · {failed} failed") })
                },
            );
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
                // Steer makes the post reach them now; Cancel
                // takes it back while no member has it; the newest, Edit
                let steer = (" steer ", tsp::Msg::SteerQueued(id, who.iter().map(|w| w.trim_start_matches('@').to_owned()).collect()));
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
        let n = self.inbox_unread_count();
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

    fn draw_input(&self, f: &mut Frame, area: Rect, rows: Vec<String>, cursor: (usize, usize), breaks: &[crate::text::LineBreak]) {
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
            self.layout.input_selection.borrow_mut().hide();
            return;
        }
        // a note is written in its panel's field, with its caret: the text
        // shows there once
        if self.noting.is_some() {
            self.layout.input_selection.borrow_mut().hide();
            f.render_widget(Paragraph::new(Line::styled("  ✎ the note is written in the panel above", dim)), area);
            return;
        }
        // keep the cursor's row in view
        let h = area.height as usize;
        let top = (cursor.1 + 1).saturating_sub(h);
        let gh = self.gh_refs.borrow();
        let mut ranges = [selection::Range::default(); 8];
        let mut count = 0;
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
                let line = Line::from(spans);
                if let Some(range) = ranges.get_mut(count) {
                    *range = selection::Range { id: Some((0, n)), left: 2, right: line.width().min(usize::from(area.width)), join: breaks[n] };
                    count += 1;
                }
                line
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
        self.layout.input_selection.borrow_mut().draw(f, area, lines, &ranges[..count]);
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
