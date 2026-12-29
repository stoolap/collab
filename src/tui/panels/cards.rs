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

//! The cards over the composer: the poll's ballot and the permission ask,
//! their lines, keys and clicks.

use super::*;
use crate::app::decision::Decision;
use crate::tui::key_lines::Focus;

impl TerminalApp {
    /// The poll card as Claude Code's question: a rule, the open polls as
    /// tabs, its question, each option numbered and written whole, ❯ on
    /// the one ↑↓ moved to, and its keys; each row with the option it is
    /// of, for its click. None of these, picked, has its why written in it.
    pub(in crate::tui) fn ballot_lines(&self, width: u16) -> Vec<CardLine> {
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
            key_lines::card(key_lines::POLL_WHY, "", width)
        } else {
            let focus = if !self.input.is_empty() {
                Focus::Draft
            } else if self.panel.is_some() || self.searching.is_some() {
                Focus::Window
            } else if !self.asks.is_empty() {
                Focus::Ask
            } else {
                Focus::Card
            };
            key_lines::card(&key_lines::poll(focus, options.len(), tabs.len()), focus.note(), width)
        };
        picker(Line::from(head), &question, &options, at, keys, width)
    }

    /// The oldest permission ask over the composer as Claude Code's:
    /// who asks, its call, the answers numbered with ❯ on
    /// the one ↑↓ moved to, and its keys; each row with the answer it is
    /// of (from 1), for its click. With something written, Ctrl's keys.
    pub(crate) fn ask_lines(&self, width: u16) -> Vec<CardLine> {
        let Some(&ix) = self.asks.front() else { return Vec::new() };
        let e = &self.entries[ix];
        let more = if self.asks.len() > 1 { format!(" (+{} more)", self.asks.len() - 1) } else { String::new() };
        let head = Line::from(vec![Span::raw(" "), Span::styled(format!(" @{} asks{more} ", e.who), Style::default().fg(Color::Black).bg(Color::Magenta))]);
        let answers = self.answers();
        let (at, keys) = (self.answer_at(e.serial), self.ask_keys(e.serial, false, width));
        let text = if e.detail.starts_with(&format!("{}\n\n", e.text)) { &e.detail } else { &e.text };
        let labels: Vec<&str> = answers.iter().map(|a| a.0).collect();
        if e.ask.as_ref().is_some_and(|a| a.group_commands) {
            return picker(head, &format!("{text}\n\n{AGY_COMMAND_WARNING}"), &labels, at, keys, width);
        }
        // a rule's card shows its change as tern's markdown has it: here
        // without the fence around it
        if e.ask.as_ref().is_some_and(|a| a.rule.is_some()) {
            let fence = |l: &&str| l.starts_with("```") && matches!(l.trim_start_matches('`'), "" | "diff");
            let text: Vec<&str> = text.lines().filter(|l| !fence(l)).collect();
            return picker(head, &text.join("\n"), &labels, at, keys, width);
        }
        // the terminal gives a tab no width
        if e.ask.as_ref().is_some_and(|a| a.outside) {
            return picker(head, &text.replace('\t', "    "), &labels, at, keys, width);
        }
        picker(head, text, &labels, at, keys, width)
    }

    /// The answer ❯ is on.
    fn answer_at(&self, serial: u64) -> usize {
        if self.navigation.ask_at.0 == serial { self.navigation.ask_at.1 } else { 0 }
    }

    /// The ask's key line; `scrolls`: its text has more rows than show.
    fn ask_keys(&self, serial: u64, scrolls: bool, width: u16) -> Line<'static> {
        let focus = if self.panel.is_some() || self.searching.is_some() {
            Focus::Window
        } else if self.input.is_empty() {
            Focus::Card
        } else {
            Focus::Draft
        };
        // a draft's Ctrl keys answer the card, so it needs no note
        let note = if focus == Focus::Draft { "" } else { focus.note() };
        let answers = self.answers();
        let (_, allow, always) = answers[self.answer_at(serial)];
        key_lines::card(&key_lines::ask(focus, answers.len() < ANSWERS.len(), (allow, always), scrolls), note, width)
    }

    /// The poll card's `lines` (ballot_lines), each option's rows a click
    /// voting it (a Mac's Option is no Alt in most terminals), each tab
    /// a click going to its poll; the cursor after a why being written.
    fn draw_ballot(&self, f: &mut Frame, area: Rect, lines: Vec<CardLine>) -> Option<Decision> {
        let (id, ..) = self.ballot()?;
        let lines = fit(lines, area.height as usize);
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

    /// The oldest permission ask's `lines` (ask_lines), each answer's rows a
    /// click answering with it; the poll's `ballot` under it (behind the ask
    /// it was never seen).
    pub(in crate::tui) fn draw_ask(&self, f: &mut Frame, area: Rect, lines: Vec<CardLine>, ballot: Vec<CardLine>) -> Option<Decision> {
        let Some(&ix) = self.asks.front() else { return self.draw_ballot(f, area, ballot) };
        let serial = self.entries[ix].serial;
        let was = self.navigation.ask_text.get();
        let top = if was.ask == serial { was.top } else { 0 };
        let (mut lines, rows, end) = fit_text(lines, area.height as usize, top);
        self.navigation.ask_text.set(AskText { ask: serial, top: top.min(end), end, rows });
        if end > 0
            && let Some(keys) = lines.last_mut()
        {
            keys.0 = self.ask_keys(serial, true, area.width);
        }
        let [area, poll] = Layout::vertical([Constraint::Length(lines.len() as u16), Constraint::Min(0)]).areas(area);
        self.draw_ballot(f, poll, ballot);
        let mut rows = Vec::new();
        let mut shown = None;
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
}
