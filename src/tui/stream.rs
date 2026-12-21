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

//! The terminal's stream: the welcome, the entries and their lines.

use super::setup::terminal::{BRAND_WIDTH, brand_column};
use super::*;
use crate::text::LineBreak;

type Drawn = (Vec<Line<'static>>, Vec<term::Button>, bool);

impl TerminalApp {
    pub(super) fn draw_stream(&self, f: &mut Frame, area: Rect) {
        let mut ranges = self.layout.stream_ranges.borrow_mut();
        let (lines, buttons, _) = self.stream_rows(area.height as usize, area.width as usize, &mut ranges);
        if self.first_screen() {
            self.layout.stream_selection.borrow_mut().hide();
            f.render_widget(Paragraph::new(lines), area);
        } else {
            let mut selection = self.layout.stream_selection.borrow_mut();
            selection.check_sources(|serial| self.entry_index(serial).is_some_and(|i| self.visible(&self.entries[i])));
            selection.draw(f, area, lines, &ranges);
        }
        // a card's head opens it, or closes it, and its buttons click, as tern's
        for (row, x, w, m) in buttons {
            let x = x.min(area.width);
            self.hit(Rect { x: area.x + x, y: area.y + row as u16, width: w.min(area.width - x), height: 1 }, m);
        }
    }
}

impl App {
    /// Nothing said yet: the stream holds only collab's intro, so both
    /// screens show the welcome in its place; any other line, as /help's
    /// answer, ends it. A release's notes or an installed update do not:
    /// they show under it.
    pub(super) fn first_screen(&self) -> bool {
        self.entries.iter().filter(|e| !e.inbox_only).all(|e| e.who == SYSTEM && e.kind == Kind::Info && (e.text.starts_with("collab for ") || is_update(e)))
    }

    /// While the welcome's logo blooms, how many of its dots show.
    pub(super) fn blooming(&self) -> Option<usize> {
        // past the first screen, its first entry that is no intro ends this at once
        if !self.first_screen() {
            return None;
        }
        let intro = self.entries.iter().find(|e| e.who == SYSTEM && e.text.starts_with("collab for "))?;
        let shown = logo_shown(intro.since.elapsed().as_millis());
        (shown <= include_str!("logo.svg").matches("<circle").count()).then_some(shown)
    }

    /// Whether `a` takes the user's message to no one: an
    /// advisor in the group whose process has not ended.
    pub(super) fn plans(&self, a: &Agent) -> bool {
        !a.removed && a.status != Status::Exited && self.hub.role(&a.name) == Some(Role::Advisor)
    }

    /// What a message to no one wakes, as on_post wakes it: the advisors
    /// when the group has one that runs, else everyone.
    pub(super) fn wakes(&self) -> &'static str {
        if self.agents.iter().any(|a| self.plans(a)) {
            "a message wakes the advisor, who answers or plans it; @name only that member"
        } else {
            "a message wakes everyone, @name only that member"
        }
    }
}

impl TerminalApp {
    /// The welcome as tern draws it, in the middle of the stream: Collab,
    /// the version, the members, a tip.
    fn welcome_lines(&self, height: usize, width: usize) -> Vec<Line<'static>> {
        let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| format!("@{}", a.name)).collect();
        let dim = Style::default().add_modifier(Modifier::DIM);
        let tip = format!("{} · /help", self.wakes());
        let wrapped_tip = (tip.chars().count() > width).then(|| wrap(&tip, width.max(1)));
        let mut news = Vec::new();
        for entry in self.entries.iter().filter(|e| is_update(e)) {
            let preferred = Span::raw(entry.text.as_str()).width().min(usize::from(BRAND_WIDTH)) as u16;
            let column = brand_column(Rect::new(0, 0, width as u16, 1), preferred);
            if column.width > 0 {
                news.push(Line::default());
                news.extend(
                    wrap(&entry.text, column.width.into()).into_iter().map(|line| Line::styled(format!("{:pad$}{line}", "", pad = column.x.into()), dim)),
                );
            }
        }
        let room = height.saturating_sub(9 + wrapped_tip.as_ref().map_or(1, Vec::len) + news.len());
        let mut body = brand_lines(self.blooming().unwrap_or(usize::MAX), room);
        body.extend([Line::default(), Line::styled(names.join("  "), Style::default().fg(Color::Cyan))]);
        if let Some(lines) = wrapped_tip {
            body.extend(lines.into_iter().map(|line| Line::styled(line, dim)));
        } else {
            body.push(Line::styled(tip, dim));
        }
        let mut lines = vec![Line::default(); height.saturating_sub(body.len() + news.len()) / 2];
        lines.extend(body.into_iter().map(Line::centered));
        lines.extend(news);
        lines
    }

    /// The stream's lines for an area `height` rows high: the newest, or
    /// the selected entry and what precedes it, then a line saying how many
    /// newer ones are below.
    #[cfg(test)]
    pub(super) fn stream_lines(&self, height: usize, width: usize) -> Vec<Line<'static>> {
        self.stream_rows(height, width, &mut Vec::new()).0
    }

    /// The stream's lines, and the buttons in them: each one's row, where
    /// it starts, how wide, what its click sends.
    fn stream_rows(&self, height: usize, width: usize, ranges: &mut Vec<selection::Range>) -> Drawn {
        ranges.clear();
        if self.first_screen() {
            return (self.welcome_lines(height, width), Vec::new(), false);
        }
        let who_w = self.agents.iter().map(|a| a.name.len()).chain([self.opts.human.len(), SYSTEM.len()]).max().unwrap_or(6);
        let prefix_w = 6 + who_w + 3; // "HH:MM " + who + " ◆ "
        let body_w = width.saturating_sub(prefix_w).max(10);
        let shown: Vec<usize> = (0..self.entries.len()).filter(|&i| self.visible(&self.entries[i])).collect();
        let Some(&newest) = shown.last() else { return Default::default() };
        let at = |i: usize| shown.partition_point(|&s| s < i);
        // lifted by the wheel, the stream stays on the entry it ended at:
        // what comes in does not move it, nor a click on what shows
        let lift = self.lift.get();
        if lift > 0 {
            let last = self.layout.view.get().filter(|&v| v <= newest).unwrap_or(newest);
            let room = height.saturating_sub(1);
            let (mut lines, mut buttons, whole) = self.rows_from(last, 0, room + lift, (width, who_w, body_w), ranges);
            // never above the stream's first row
            let lift = lift.min(lines.len().saturating_sub(room));
            lines.truncate(lines.len() - lift);
            ranges.truncate(lines.len());
            buttons.retain(|b| b.0 < lines.len());
            // a selection out of it, as a toast's click makes, brings the view to it
            let shows = self.sel.is_none_or(|s| buttons.iter().any(|b| matches!(&b.3, tsp::Msg::Goto(i) if *i == s)));
            self.lift.set(if shows { lift } else { 0 });
            if lift > 0 && shows {
                let newer = shown.len() - 1 - at(last);
                let below = if newer > 0 { format!("{newer} newer") } else { "more".to_owned() };
                lines.push(Line::styled(format!("   ↓ {below} below: Esc returns to the end"), Style::default().fg(Color::Cyan)));
                return (lines, buttons, whole);
            }
        }
        // the stream ends where it was last drawn while the selection is
        // in it, as a click leaves it; else at the selection, or the end
        let mut last = match self.sel {
            None => newest,
            Some(s) => self.layout.view.get().filter(|&v| v >= s && v <= newest).unwrap_or(s),
        };
        let mut drawn = self.rows_from(last, shown.len() - 1 - at(last), height, (width, who_w, body_w), ranges);
        // the selection above it: the view goes back an entry at a time
        // till it shows whole
        while let (Some(s), false) = (self.sel, drawn.2) {
            if last <= s {
                break;
            }
            last = shown[at(last) - 1];
            drawn = self.rows_from(last, shown.len() - 1 - at(last), height, (width, who_w, body_w), ranges);
        }
        // room left under it: newer entries fill it, while the selection stays whole
        let mut next_ranges = Vec::new();
        while drawn.0.len() < height && last < newest {
            let next = shown[at(last) + 1];
            let more = self.rows_from(next, shown.len() - 1 - at(next), height, (width, who_w, body_w), &mut next_ranges);
            if self.sel.is_some() && !more.2 {
                break;
            }
            (last, drawn) = (next, more);
            std::mem::swap(ranges, &mut next_ranges);
        }
        self.layout.view.set(Some(last));
        drawn
    }

    /// The stream ending at entry `last`, `newer` shown entries after it:
    /// its lines, `height` at most, their buttons, and whether the selected
    /// entry shows whole in them.
    fn rows_from(&self, last: usize, newer: usize, height: usize, widths: (usize, usize, usize), mapping: &mut Vec<selection::Range>) -> Drawn {
        let (width, who_w, body_w) = widths;
        // the "newer" line takes a row of its own, under the last entry
        let room = height.saturating_sub((newer > 0) as usize);
        let mut sel_at = None;
        let mut blocks: Vec<(Vec<Line>, Vec<term::Button>)> = Vec::new();
        mapping.clear();
        let mut used = 0;
        let mut walk = (0..self.entries.len().min(last + 1)).rev().filter(|&i| self.visible(&self.entries[i])).peekable();
        while used < room {
            let Some(ix) = walk.next() else { break };
            let start = mapping.len();
            let (mut lines, mut buttons) = self.block_mapped(ix, &mut walk, self.sel, who_w, body_w, |row, join, left| {
                mapping.resize(start + row + 1, selection::Range::default());
                mapping[start + row] = selection::Range { left, join, ..Default::default() };
            });
            mapping.resize(start + lines.len(), selection::Range::default());
            let serial = self.entries[ix].serial;
            for (i, (line, range)) in lines.iter().zip(&mut mapping[start..]).enumerate() {
                range.id = Some((serial, i + 1));
                if range.left != 0 {
                    range.right = line.width().min(width);
                }
            }
            // a click anywhere else on it selects it, as Shift+↑ would
            let rest = (0..lines.len()).map(|row| (row, 0, u16::MAX, tsp::Msg::Goto(ix)));
            buttons.splice(0..0, rest);
            // the selected entry stands out across the stream's width
            if Some(ix) == self.sel {
                for l in &mut lines {
                    l.spans.push(Span::raw(" ".repeat(width.saturating_sub(l.width()))));
                    l.style = l.style.bg(SELECTED);
                }
            }
            // the selection in it, maybe in a rail's run: how far up from
            // the bottom its first line is
            if self.sel.is_some_and(|s| s <= ix && walk.peek().is_none_or(|&p| s > p)) {
                sel_at = Some(used + lines.len());
            }
            // a blank line where another starts, so each one's turn reads apart
            mapping[start..].reverse();
            if walk.peek().is_some_and(|&p| self.entries[p].who != self.entries[ix].who) {
                lines.insert(0, Line::default());
                buttons.iter_mut().for_each(|b| b.0 += 1);
                mapping.push(selection::Range { id: Some((serial, 0)), ..Default::default() });
            }
            used += lines.len();
            blocks.push((lines, buttons));
        }
        let mut lines = Vec::with_capacity(used);
        let mut heads = Vec::with_capacity(blocks.len());
        for (block, buttons) in blocks.into_iter().rev() {
            heads.extend(buttons.into_iter().map(|(row, x, w, m)| (lines.len() + row, x, w, m)));
            lines.extend(block);
        }
        mapping.reverse();
        if lines.len() > room {
            let cut = lines.len() - room;
            lines.drain(..cut);
            mapping.drain(..cut);
            heads = heads.into_iter().filter(|b| b.0 >= cut).map(|(row, x, w, m)| (row - cut, x, w, m)).collect();
        }
        if newer > 0 {
            lines.push(Line::styled(format!("   ↓ {newer} newer: Esc returns to the end"), Style::default().fg(Color::Cyan)));
        }
        (lines, heads, sel_at.is_some_and(|up| up <= room))
    }

    /// Entry `ix`'s block, as the stream draws it, and its buttons; a run
    /// it ends takes the entries before it from `earlier`, shown ones
    /// newest first: collab's quiet notices are one rail, as tern's, and so
    /// are a member's thoughts in a row.
    pub(super) fn block<I: Iterator<Item = usize>>(
        &self,
        ix: usize,
        earlier: &mut std::iter::Peekable<I>,
        sel: Option<usize>,
        who_w: usize,
        body_w: usize,
    ) -> (Vec<Line<'static>>, Vec<term::Button>) {
        self.block_mapped(ix, earlier, sel, who_w, body_w, |_, _, _| {})
    }

    fn block_mapped<I: Iterator<Item = usize>>(
        &self,
        ix: usize,
        earlier: &mut std::iter::Peekable<I>,
        sel: Option<usize>,
        who_w: usize,
        body_w: usize,
        row_start: impl FnMut(usize, LineBreak, usize),
    ) -> (Vec<Line<'static>>, Vec<term::Button>) {
        let e = &self.entries[ix];
        let joins = |p: &Entry| match e.kind {
            Kind::Notice => p.kind == Kind::Notice && !self.boxed(p),
            _ => p.kind == Kind::Thinking && p.agent == e.agent,
        };
        if !(matches!(e.kind, Kind::Notice if !self.boxed(e)) || e.kind == Kind::Thinking) {
            return self.entry_lines_mapped(ix, Some(ix) == sel, who_w, body_w, row_start);
        }
        let mut run = vec![ix];
        while let Some(p) = earlier.next_if(|&p| joins(&self.entries[p])) {
            run.push(p);
        }
        run.reverse();
        if e.kind == Kind::Notice {
            self.rail_lines(&run, sel, who_w, body_w, row_start)
        } else {
            self.thought_lines_mapped(&run, sel, who_w, body_w, row_start)
        }
    }

    /// Entry `ix`'s lines and their buttons.
    #[cfg(test)]
    pub(super) fn entry_lines(&self, ix: usize, selected: bool, who_w: usize, body_w: usize) -> (Vec<Line<'static>>, Vec<term::Button>) {
        self.entry_lines_mapped(ix, selected, who_w, body_w, |_, _, _| {})
    }

    fn entry_lines_mapped(
        &self,
        ix: usize,
        selected: bool,
        who_w: usize,
        body_w: usize,
        mut row_start: impl FnMut(usize, LineBreak, usize),
    ) -> (Vec<Line<'static>>, Vec<term::Button>) {
        let e = &self.entries[ix];
        match e.kind {
            // a run of calls as tern's trace, a call as its card; the
            // head opens either
            Kind::Tool(state) => {
                let open = self.opened.contains(&ix);
                let lines = if e.run > 0 && self.filter == Filter::All {
                    let lines = self.run_lines(ix, e, state, selected, who_w, body_w);
                    for row in 0..lines.len() {
                        row_start(row, LineBreak::Hard, 6 + who_w + 3);
                    }
                    lines
                } else {
                    self.tool_lines_mapped(ix, e, state, selected, (who_w, body_w), row_start)
                };
                (lines, vec![(0, 0, u16::MAX, tsp::Msg::Unfold(ix, !open))])
            }
            _ => match self.special_lines(ix, e, selected, who_w, body_w) {
                Some(block) => {
                    for row in 0..block.0.len() {
                        row_start(row, LineBreak::Hard, 6 + who_w + 3);
                    }
                    block
                }
                None => {
                    let open = self.opened.contains(&ix);
                    let (mut lines, rest) = self.render_entry_mapped(e, selected, open, who_w, body_w, row_start);
                    let (more, mut buttons) = self.post_extras(ix, e, &mut lines, body_w);
                    lines.extend(more);
                    // a cut one opens whole on a click on its head or its
                    // "… N lines" line, and folds again on its head
                    if open || rest.is_some() {
                        buttons.extend([0].into_iter().chain(rest).map(|row| (row, 0, u16::MAX, tsp::Msg::Unfold(ix, !open))));
                    }
                    (lines, buttons)
                }
            },
        }
    }

    /// Entry `e`'s lines, whole when `open`, and the row of its "… N lines"
    /// line when it was cut.
    #[cfg(test)]
    pub(super) fn render_entry(&self, e: &Entry, selected: bool, open: bool, who_w: usize, body_w: usize) -> (Vec<Line<'static>>, Option<usize>) {
        self.render_entry_mapped(e, selected, open, who_w, body_w, |_, _, _| {})
    }

    pub(super) fn render_entry_mapped(
        &self,
        e: &Entry,
        selected: bool,
        open: bool,
        who_w: usize,
        body_w: usize,
        mut row_start: impl FnMut(usize, LineBreak, usize),
    ) -> (Vec<Line<'static>>, Option<usize>) {
        let (mark, style, max_lines) = match e.kind {
            Kind::Mine => ("▶", Style::default().fg(Color::Cyan), 20),
            Kind::Post { to_me: true } => ("◆", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD), 20),
            Kind::Post { to_me: false } => ("◆", Style::default().fg(Color::Yellow), 20),
            Kind::Notice if e.topic == crate::mcp::CHANGE_NOTICE => ("◆", Style::default().fg(Color::Yellow), 20),
            Kind::Notice => ("◆", Style::default().fg(Color::DarkGray), 2),
            Kind::Text => (" ", Style::default(), 8),
            Kind::Thinking => ("∴", Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC), 1),
            Kind::Tool(ToolState::Running) => ("⚙", Style::default().fg(Color::Gray), 1),
            Kind::Tool(ToolState::Ok) => ("✓", Style::default().fg(Color::DarkGray), 1),
            Kind::Tool(ToolState::Failed) => ("✗", Style::default().fg(Color::Red), 1),
            Kind::Tool(ToolState::Interrupted) => ("■", Style::default().fg(Color::Gray), 1),
            Kind::Ask(AskState::Pending) => ("?", Style::default().fg(Color::Black).bg(Color::Magenta), 3),
            Kind::Ask(AskState::Allowed) => ("✓", Style::default().fg(Color::Magenta), 1),
            Kind::Ask(AskState::Denied) => ("✗", Style::default().fg(Color::Magenta), 1),
            Kind::Ask(AskState::Withdrawn) => ("·", Style::default().fg(Color::DarkGray), 1),
            Kind::Info => ("ℹ", Style::default().fg(Color::Blue), 20),
            Kind::Error => ("!", Style::default().fg(Color::Red), 6),
        };
        let text = match e.kind {
            Kind::Tool(_) if e.run > 0 && self.filter == Filter::All => format!("+{} · {}", e.run, e.text),
            Kind::Tool(_) if e.remote_start.is_some() => match e.took.and_then(took) {
                Some(t) => format!("{} · {t}", e.text),
                None => e.text.clone(),
            },
            _ => e.text.clone(),
        };
        let max_lines = if open {
            usize::MAX
        } else if e.fold {
            1
        } else {
            max_lines
        };
        // only the mark carries the color: messages read in the plain
        // color, a member's own talk a step quieter
        let body = match e.kind {
            Kind::Mine | Kind::Post { .. } | Kind::Ask(AskState::Pending) => Style::default(),
            Kind::Text => Style::default().fg(Color::Gray),
            _ => style,
        };
        // what people write is markdown; the rest is shown as it is. Each
        // line written makes one shown line or more, so past the first
        // `max_lines` nothing can show: a long text costs no more (one line
        // over, so the cut still gets its "… N lines")
        let keep = max_lines.saturating_add(1);
        // a fence line (```) shows nothing, so a cut text may render short:
        // whether it was cut decides the mark, not only the count
        let mut cut = false;
        let mut head = |t: &'_ str| -> String {
            let h = head_lines(t, keep);
            cut |= h.len() < t.len();
            h.to_owned()
        };
        let prefix = 6 + who_w + 3;
        let mut start = |row, join, margin| {
            if row < max_lines {
                row_start(row, join, prefix + margin);
            }
        };
        let mut wrapped: Vec<md::MdLine> = match e.kind {
            // a post's "[kind]" gets a line of its own when a block follows
            Kind::Post { .. } if md::starts_with_block(&e.detail) && text.ends_with(e.detail.as_str()) => {
                let kind = text[..text.len() - e.detail.len()].trim_end();
                md::render_mapped(&format!("{kind}\n{}", head(&e.detail)), body_w, body, &mut start)
            }
            Kind::Mine | Kind::Post { .. } | Kind::Text => md::render_mapped(&head(&text), body_w, body, &mut start),
            _ => render::wrap_mapped(&head(&text), body_w, |row, join| start(row, join, 0)).into_iter().map(|l| vec![Span::styled(l, body)]).collect(),
        };
        // what was cut says how long the whole is, on a line of its own
        let rest = (wrapped.len() > max_lines || cut).then(|| {
            wrapped.truncate(max_lines);
            // no blank line the cut left between it and the text
            while wrapped.len() > 1 && wrapped.last().is_some_and(|l| l.iter().all(|s| s.content.trim().is_empty())) {
                wrapped.pop();
            }
            let more = match text.lines().count() {
                n @ 2.. => format!("… {n} lines in all: a click opens them"),
                _ => "… a click opens the rest".to_owned(),
            };
            wrapped.push(vec![Span::styled(more, Style::default().fg(Color::DarkGray))]);
            wrapped.len() - 1
        });
        let head_style = if selected { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default().fg(Color::DarkGray) };
        let who_style = if selected { head_style } else { Style::default().fg(name_color(&e.who)).add_modifier(Modifier::BOLD) };
        let mut out = Vec::with_capacity(wrapped.len());
        for (n, l) in wrapped.into_iter().enumerate() {
            let mut spans = Vec::with_capacity(4);
            if n == 0 {
                spans.push(Span::styled(format!("{} ", e.at), head_style));
                spans.push(Span::styled(format!("{:<who_w$}", e.who), who_style));
                spans.push(Span::styled(format!(" {mark} "), style));
            } else if e.kind == (Kind::Post { to_me: true }) {
                // a bar down the whole post, so a mention of the user stands out
                spans.push(Span::raw(" ".repeat(6 + who_w + 1)));
                spans.push(Span::styled("▌ ", Style::default().fg(Color::Yellow)));
            } else {
                spans.push(Span::raw(" ".repeat(6 + who_w + 3)));
            }
            spans.extend(l);
            out.push(Line::from(spans));
        }
        // an edit shows its first changed lines; Enter opens them all
        let indent = " ".repeat(6 + who_w + 3);
        let lang = crate::text::syntax::lang(tsp::tool_line(&e.text).target);
        for (mark, l) in e.diff.iter().take(DIFF_LINES) {
            let l: String = l.chars().take(body_w.saturating_sub(2)).collect();
            let mut line = diff_line_for(*mark, l, body_w, lang, self.light);
            line.spans.insert(0, Span::raw(indent.clone()));
            out.push(line);
        }
        if e.diff.len() > DIFF_LINES {
            let more = format!("{indent}… {} more lines: Enter opens the whole change", e.diff.len() - DIFF_LINES);
            out.push(Line::styled(more, Style::default().fg(Color::DarkGray)));
        }
        (out, rest)
    }
}
