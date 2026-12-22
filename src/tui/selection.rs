// Copyright 2026 Stoolap Contributors
// SPDX-License-Identifier: Apache-2.0

use super::{Frame, KeyCode, KeyEvent, KeyModifiers, Line, Modifier, MouseEvent, MouseEventKind, Position, Rect, Style};
use crate::text::LineBreak;
use crossterm::event::MouseButton;
use ratatui::{
    buffer::{Buffer, CellWidth},
    widgets::{Paragraph, Widget, Wrap},
};
use std::collections::BTreeMap;
use std::io::{self, Write};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(crate) const SENT: &str = "Selection sent to the terminal clipboard.";
pub(super) const HELP: &str = "Drag to select text. Release to copy it.";

pub(super) fn recopy(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL
}

/// Keep OSC output out of input dispatch. The terminal loop sends it before
/// it draws the confirmation, and tests can receive it in a byte buffer.
#[derive(Default)]
pub(super) struct Clipboard(Vec<String>);

impl Clipboard {
    pub(super) fn push(&mut self, text: String) {
        self.0.push(text);
    }

    pub(super) fn write(&mut self, out: &mut impl Write) -> io::Result<bool> {
        if self.0.is_empty() {
            return Ok(false);
        }
        for text in self.0.drain(..) {
            out.write_all(super::tsp::osc52(&text).as_bytes())?;
        }
        out.flush()?;
        Ok(true)
    }
}

/// A row of displayed text. Columns are relative to the row's origin, before
/// clipping. The caller omits marks, padding, and suggestions from the range.
pub(super) struct Row<'a> {
    pub line: &'a Line<'a>,
    pub left: usize,
    pub right: usize,
    pub join: LineBreak,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Range {
    pub id: Option<(u64, usize)>,
    pub left: usize,
    pub right: usize,
    pub join: LineBreak,
}

impl Row<'_> {
    fn glyphs(&self) -> impl Iterator<Item = (usize, usize, &str)> {
        let table = self.join == LineBreak::Table;
        self.line
            .spans
            .iter()
            .flat_map(move |span| {
                let decoration = table && (span.content == " │ " || span.content.trim().is_empty());
                span.styled_graphemes(self.line.style).map(move |g| (g.symbol, decoration))
            })
            .scan(0, |col, (glyph, decoration)| {
                let start = *col;
                *col += usize::from(glyph.cell_width());
                Some((start, *col, glyph, decoration))
            })
            .filter_map(|(start, end, glyph, decoration)| (!decoration).then_some((start, end, glyph)))
    }

    fn selected(&self, left: usize, right: usize) -> impl Iterator<Item = (usize, usize, &str)> {
        let left = left.max(self.left);
        let right = right.min(self.right);
        self.glyphs()
            .take_while(move |&(start, _, _)| start < right)
            .filter(move |&(start, end, _)| left < right && start < end && start >= self.left && end <= self.right && end > left)
    }

    /// Copy every grapheme touched by the cell range, even when the pointer
    /// lands in the second cell of a wide grapheme.
    fn copy(&self, left: usize, right: usize, out: &mut String) {
        let mut previous = None;
        for (start, end, glyph) in self.selected(left, right) {
            if self.join == LineBreak::Table && previous.is_some_and(|end| end < start) {
                out.push(' ');
            }
            out.push_str(glyph);
            previous = Some(end);
        }
    }
}

/// Copy a linear range, not a cell rectangle. Both endpoints are inclusive.
#[cfg(test)]
fn copy(rows: &[Row<'_>], area: Rect, a: Position, b: Position) -> Option<String> {
    if !area.contains(a) {
        return None;
    }
    let b = Position::new(b.x.clamp(area.left(), area.right() - 1), b.y.clamp(area.top(), area.bottom() - 1));
    let (a, b) = if (a.y, a.x) <= (b.y, b.x) { (a, b) } else { (b, a) };
    let first = usize::from(a.y - area.y);
    let last = usize::from(b.y - area.y);
    let width = usize::from(area.width);
    join_rows(rows.get(first..=last)?.iter().enumerate().map(|(i, row)| {
        let left = if i == 0 { usize::from(a.x - area.x) } else { 0 };
        let right = if first + i == last { usize::from(b.x - area.x) + 1 } else { width };
        (row, left, right)
    }))
}

fn join_rows<'a>(rows: impl Iterator<Item = (&'a Row<'a>, usize, usize)>) -> Option<String> {
    let mut out = String::new();
    for (i, (row, left, right)) in rows.enumerate() {
        if i > 0 {
            match row.join {
                LineBreak::Hard | LineBreak::Table => {
                    out.truncate(out.trim_end_matches([' ', '\t']).len());
                    out.push('\n');
                }
                LineBreak::Soft(spaces) => out.extend(std::iter::repeat_n(' ', spaces)),
            }
        }
        row.copy(left, right, &mut out);
    }
    out.truncate(out.trim_end_matches([' ', '\t']).len());
    (!out.trim().is_empty()).then_some(out)
}

/// Reusable placement data for one renderer. It owns only lines that the
/// renderer already built for the terminal, not the underlying sources.
#[derive(Default)]
pub(crate) struct Region {
    area: Rect,
    lines: Vec<Line<'static>>,
    ranges: Vec<Range>,
    drag: Option<Drag>,
}

type RowId = (u64, usize);
type Point = (RowId, usize);

/// Keep lines that left the view while the pointer was held. The current
/// frame owns all other lines. Row IDs use the renderer's content order.
struct Drag {
    start: Point,
    end: Option<Point>,
    outside: BTreeMap<RowId, (Line<'static>, Range)>,
    released: bool,
}

impl Drag {
    fn ends(&self) -> (Point, Point) {
        let end = self.end.unwrap_or(self.start);
        (self.start.min(end), self.start.max(end))
    }
}

impl Region {
    pub(super) fn clear(&mut self) {
        self.drag = None;
    }

    pub(super) fn pressed(&self) -> bool {
        self.drag.as_ref().is_some_and(|drag| !drag.released)
    }

    pub(super) fn marked(&self) -> bool {
        self.drag.as_ref().is_some_and(|drag| drag.end.is_some())
    }

    pub(super) fn hide(&mut self) {
        self.clear();
        self.area = Rect::ZERO;
        self.lines.clear();
        self.ranges.clear();
    }

    pub(crate) fn draw(&mut self, f: &mut Frame, area: Rect, lines: Vec<Line<'static>>, ranges: &[Range]) {
        self.replace_frame(area, lines, ranges);
        // Stream and composer rows are already wrapped and left-aligned.
        // Borrow their graphemes; Line's widget clones each owned span.
        let buf = f.buffer_mut();
        for (i, line) in self.lines.iter().take(usize::from(area.height)).enumerate() {
            let y = area.y + i as u16;
            let mut x = area.x;
            for g in line.styled_graphemes(Style::default()) {
                let w = g.symbol.cell_width();
                if w == 0 {
                    continue;
                }
                if w > area.right().saturating_sub(x) {
                    break;
                }
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.set_symbol(g.symbol).set_style(g.style);
                }
                x += w;
            }
        }
        self.highlight(f);
    }

    pub(super) fn record(&mut self, f: &mut Frame, area: Rect, text: Displayed) {
        self.replace_frame(area, text.lines, &text.ranges);
        self.highlight(f);
    }

    fn replace_frame(&mut self, area: Rect, lines: Vec<Line<'static>>, ranges: &[Range]) {
        if let Some(drag) = &mut self.drag {
            let (a, b) = drag.ends();
            let contains = |id| a.0 <= id && id <= b.0;
            let same = |i: usize, line: &Line<'static>, range: Range| {
                let id = ranges[i].id;
                let left = if id == Some(a.0) { a.1 } else { 0 };
                let right = if id == Some(b.0) { b.1 + 1 } else { usize::from(area.width) };
                let old = range.row(line);
                let new = ranges[i].row(&lines[i]);
                old.join == new.join && old.selected(left, right).eq(new.selected(left, right))
            };
            let existing = |id| ranges.iter().position(|r| r.id == Some(id));
            let old = self.lines.iter().zip(&self.ranges);
            let overlaps = old.clone().any(|(_, r)| r.id.is_some_and(|id| existing(id).is_some()));
            let changed = old.clone().any(|(line, &r)| r.id.is_some_and(|id| contains(id) && existing(id).is_some_and(|i| !same(i, line, r))))
                || drag.outside.iter().any(|(&id, (line, r))| contains(id) && existing(id).is_some_and(|i| !same(i, line, *r)));
            if area.width != self.area.width || !overlaps || changed {
                self.clear();
            } else {
                drag.outside.retain(|id, _| existing(*id).is_none() && (!drag.released || contains(*id)));
                for (line, &range) in old {
                    if let Some(id) = range.id.filter(|&id| existing(id).is_none() && (!drag.released || contains(id))) {
                        drag.outside.entry(id).or_insert_with(|| (line.clone(), range));
                    }
                }
            }
        }
        self.area = area;
        self.lines = lines;
        self.ranges.clear();
        self.ranges.extend_from_slice(ranges);
    }

    fn highlight(&self, f: &mut Frame) {
        let Some(drag) = self.drag.as_ref().filter(|d| d.end.is_some()) else { return };
        let (a, b) = drag.ends();
        let width = usize::from(self.area.width);
        for (y, (line, &Range { id, left, right, join })) in self.lines.iter().zip(&self.ranges).enumerate() {
            let Some(id) = id.filter(|id| a.0 <= *id && *id <= b.0) else { continue };
            let row = Row { line, left, right, join };
            let mut cells = row.selected(if id == a.0 { a.1 } else { 0 }, if id == b.0 { b.1 + 1 } else { width });
            if let Some((left, end, _)) = cells.next() {
                let right = cells.last().map_or(end, |(_, end, _)| end);
                let area = Rect::new(self.area.x + left as u16, self.area.y + y as u16, (right - left) as u16, 1);
                // Toggled: the selection shows in a reversed field too.
                for at in area.positions() {
                    f.buffer_mut()[at].modifier.toggle(Modifier::REVERSED);
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn mouse(&mut self, event: MouseEvent) -> bool {
        self.mouse_with_copy(event, |_| {})
    }

    pub(super) fn mouse_with_copy(&mut self, event: MouseEvent, copy: impl FnOnce(String)) -> bool {
        if !event.modifiers.is_empty() {
            let redraw = self.marked();
            self.clear();
            return redraw;
        }
        let at = Position::new(event.column, event.row);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let redraw = self.marked();
                self.clear();
                if self.area.contains(at)
                    && let Some(start) = self.point(at, true)
                {
                    self.drag = Some(Drag { start, end: None, outside: BTreeMap::new(), released: false });
                }
                redraw
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                let point = self.point(at, false);
                let Some(drag) = self.drag.as_mut() else { return false };
                if drag.released {
                    return false;
                }
                if drag.end.is_none() && matches!(event.kind, MouseEventKind::Up(_)) {
                    self.clear();
                    return false;
                }
                drag.end = point.or(drag.end);
                if matches!(event.kind, MouseEventKind::Up(_)) {
                    drag.released = true;
                    if let Some(text) = self.text() {
                        copy(text);
                    } else {
                        self.clear();
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn point(&self, at: Position, press: bool) -> Option<Point> {
        let row = usize::from(at.y.saturating_sub(self.area.y));
        let visible = &self.ranges[..self.ranges.len().min(usize::from(self.area.height))];
        let last = visible.iter().rposition(|r| r.id.is_some() && r.left < r.right)?;
        if row > last {
            return if press { None } else { Some((visible[last].id?, visible[last].right - 1)) };
        }
        let range = visible.get(row)?;
        if press && range.left >= range.right {
            return None;
        }
        let x = usize::from(at.x.saturating_sub(self.area.x).min(self.area.width.saturating_sub(1)));
        Some((range.id?, x))
    }

    pub(crate) fn text(&self) -> Option<String> {
        let drag = self.drag.as_ref()?;
        drag.end?;
        let (a, b) = drag.ends();
        let mut rows = Vec::new();
        for (line, r) in self.lines.iter().zip(&self.ranges).chain(drag.outside.values().map(|(line, r)| (line, r))) {
            if let Some(id) = r.id.filter(|id| a.0 <= *id && *id <= b.0) {
                rows.push((id, Row { line, left: r.left, right: r.right, join: r.join }));
            }
        }
        rows.sort_unstable_by_key(|(id, _)| *id);
        join_rows(rows.iter().map(|&(id, ref row)| (row, if id == a.0 { a.1 } else { 0 }, if id == b.0 { b.1 + 1 } else { usize::from(self.area.width) })))
    }

    pub(super) fn check_sources(&mut self, exists: impl Fn(u64) -> bool) {
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| !exists(drag.start.0.0) || drag.end.is_some_and(|end| !exists(end.0.0)) || drag.outside.keys().any(|id| !exists(id.0)))
        {
            self.clear();
        }
    }
}

/// A panel can paint separate columns. A gesture stays in its first column.
#[derive(Default)]
pub(crate) struct Regions {
    regions: Vec<Region>,
    used: usize,
}

impl Regions {
    pub(super) fn start_frame(&mut self) {
        self.used = 0;
    }

    pub(crate) fn next(&mut self) -> &mut Region {
        let i = self.used;
        if self.regions.len() == i {
            self.regions.push(Region::default());
        }
        self.used += 1;
        &mut self.regions[i]
    }

    pub(super) fn finish_frame(&mut self) {
        self.regions.truncate(self.used);
    }

    pub(super) fn contains(&self, at: Position) -> bool {
        self.regions.iter().any(|r| r.area.contains(at))
    }

    pub(super) fn mouse_with_copy(&mut self, event: MouseEvent, mut copy: impl FnMut(String)) -> bool {
        if matches!(event.kind, MouseEventKind::Down(MouseButton::Left)) {
            let redraw = self.regions.iter().any(Region::marked);
            self.clear();
            let at = Position::new(event.column, event.row);
            return self.regions.iter_mut().rev().find(|r| r.area.contains(at)).is_some_and(|r| r.mouse_with_copy(event, copy)) | redraw;
        }
        self.regions.iter_mut().fold(false, |changed, r| r.mouse_with_copy(event, &mut copy) | changed)
    }

    pub(super) fn pressed(&self) -> bool {
        self.regions.iter().any(Region::pressed)
    }

    pub(super) fn marked(&self) -> bool {
        self.regions.iter().any(Region::marked)
    }

    pub(crate) fn text(&self) -> Option<String> {
        self.regions.iter().rev().find_map(Region::text)
    }

    pub(super) fn clear(&mut self) {
        self.regions.iter_mut().for_each(Region::clear);
    }
}

/// Match a source paragraph line against the glyphs Ratatui displayed. Match
/// one source line at a time so a soft wrap is never inferred from a width or
/// from the text in the next logical line.
#[derive(Default)]
pub(super) struct Displayed {
    lines: Vec<Line<'static>>,
    ranges: Vec<Range>,
}

impl Displayed {
    /// Preserve the Paragraph's own reflow. Use its line counts to find the
    /// displayed slice, then match each source line against its rendered rows.
    pub(super) fn paragraph(lines: &[Line<'_>], scroll: u16, area: Rect, buf: &Buffer, wrap: Option<Wrap>) -> Self {
        let width = area.width;
        let mut out = Self::default();
        let mut visual = 0usize;
        let scroll = usize::from(scroll);
        for line in lines {
            let height = wrap.filter(|_| line.width() > usize::from(width)).map_or(1, |wrap| Paragraph::new(line.clone()).wrap(wrap).line_count(width));
            let next = visual.saturating_add(height);
            if next <= scroll {
                visual = next;
                continue;
            }
            let y = visual.saturating_sub(scroll);
            let rows = usize::from(area.height).saturating_sub(y).min(next - scroll.max(visual));
            if rows == 0 {
                break;
            }
            let trim = wrap.is_some_and(|w| w.trim);
            if visual < scroll
                && let Some(wrap) = wrap
            {
                // The first source line starts above the viewport. Recover
                // its hidden wrap boundary with the same widget and width.
                let off = scroll - visual;
                if usize::from(width).saturating_mul(off + rows) > 128_000 {
                    // This continuation is too far into one source line to
                    // reconstruct its hidden rows within a bounded buffer.
                    visual = next;
                    continue;
                }
                let r = Rect::new(0, 0, width, u16::try_from(off + rows).unwrap_or(u16::MAX));
                let mut scratch = Buffer::empty(r);
                Paragraph::new(line.clone()).wrap(wrap).render(r, &mut scratch);
                let mut whole = Self::default();
                whole.paragraph_line(&line.to_string(), r, r, &scratch, trim);
                out.lines.extend(whole.lines.into_iter().skip(off));
                out.ranges.extend(whole.ranges.into_iter().skip(off));
            } else {
                let r = Rect { y: area.y + y as u16, height: rows as u16, ..area };
                out.paragraph_line(&line.to_string(), r, area, buf, trim);
            }
            visual = next;
        }
        out.offset(scroll);
        out
    }

    pub(super) fn offset(&mut self, top: usize) {
        for (y, range) in self.ranges.iter_mut().enumerate() {
            if range.id.is_some() {
                range.id = Some((0, top + y));
            }
        }
    }

    pub(super) fn paragraph_line(&mut self, source: &str, area: Rect, bounds: Rect, buf: &Buffer, trim: bool) {
        if area.is_empty() || !bounds.contains(Position::new(area.x, area.y)) {
            return;
        }
        let mut source = source.grapheme_indices(true).peekable();
        let first = usize::from(area.y - bounds.y);
        let count = usize::from(area.height);
        self.lines.resize_with(first + count, Line::default);
        self.ranges.resize(first + count, Range::default());
        for (n, y) in (area.top()..area.bottom()).enumerate() {
            let (mut x, mut left) = (area.left(), None);
            let mut text = String::new();
            let mut join = LineBreak::Hard;
            let mut first_glyph = true;
            while x < area.right() {
                let Some(cell) = buf.cell((x, y)) else { break };
                let glyph = cell.symbol();
                let width = glyph.cell_width().max(1);
                if !glyph.trim().is_empty() {
                    let mut spaces = 0;
                    while source.peek().is_some_and(|(_, g)| g.trim().is_empty()) {
                        let Some((_, g)) = source.next() else { break };
                        spaces += g.width();
                    }
                    if source.next().is_none_or(|(_, g)| g != glyph) {
                        // A mismatch could be a clipped wide glyph or a
                        // control character. Do not copy a guessed mapping.
                        self.ranges[first..first + count].fill(Range::default());
                        return;
                    }
                    if first_glyph {
                        let indent = if n == 0 && !trim { spaces.min(usize::from(x - area.left())) } else { 0 };
                        let col = usize::from(x - bounds.x) - indent;
                        text.extend(std::iter::repeat_n(' ', col + indent));
                        left = Some(col);
                        if n != 0 {
                            join = LineBreak::Soft(spaces);
                        }
                        first_glyph = false;
                    } else {
                        text.extend(std::iter::repeat_n(' ', spaces));
                    }
                    text.push_str(glyph);
                }
                x = x.saturating_add(width);
            }
            let row = first + n;
            let right = text.width();
            self.lines[row] = Line::raw(text);
            self.ranges[row] = Range { id: Some((0, row)), left: left.unwrap_or(0), right, join };
        }
    }
}

impl Range {
    fn row<'a>(self, line: &'a Line<'a>) -> Row<'a> {
        Row { line, left: self.left, right: self.right, join: self.join }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::widgets::{Paragraph, Widget, Wrap};

    #[test]
    fn excludes_marks_and_joins_wrapped_glyphs_without_touching_the_next_pane() {
        let lines = [Line::raw("  │  ş👩‍💻"), Line::raw("  │界     "), Line::raw("  │  z   ")];
        let rows = [
            Row { line: &lines[0], left: 3, right: 8, join: LineBreak::Hard },
            Row { line: &lines[1], left: 3, right: 5, join: LineBreak::Soft(2) },
            Row { line: &lines[2], left: 3, right: 9, join: LineBreak::Hard },
        ];
        let area = Rect::new(2, 1, 9, 3);
        assert_eq!(copy(&rows, area, Position::new(5, 1), Position::new(35, 3)).as_deref(), Some("  ş👩‍💻  界\n  z"));
        assert_eq!(copy(&rows, area, Position::new(6, 2), Position::new(6, 2)).as_deref(), Some("界"));
        assert_eq!(copy(&rows, area, Position::new(2, 1), Position::new(4, 1)), None);
    }

    fn pointer(kind: MouseEventKind, row: u16, column: u16) -> MouseEvent {
        MouseEvent { kind, row, column, modifiers: KeyModifiers::NONE }
    }

    #[test]
    fn a_press_uses_the_visible_frame_and_wheel_can_extend_it() {
        let area = Rect::new(0, 0, 10, 2);
        let mut region = Region::default();
        let display = |region: &mut Region, at: u64, values: [&'static str; 2]| {
            let ranges = values.map(|s| Range { id: None, left: 0, right: s.width(), join: LineBreak::Hard });
            let ranges = [Range { id: Some((at, 0)), ..ranges[0] }, Range { id: Some((at + 1, 0)), ..ranges[1] }];
            region.replace_frame(area, values.map(Line::raw).to_vec(), &ranges);
        };
        display(&mut region, 0, ["go", "Türkçe"]);
        region.mouse(pointer(MouseEventKind::Down(MouseButton::Left), 1, 0));
        display(&mut region, 1, ["Türkçe", "👩‍💻界"]);
        region.mouse(pointer(MouseEventKind::Drag(MouseButton::Left), 1, 3));
        display(&mut region, 2, ["👩‍💻界", "three"]);
        region.mouse(pointer(MouseEventKind::Up(MouseButton::Left), 1, 6));
        assert_eq!(region.text().as_deref(), Some("Türkçe\n👩‍💻界\nthree"));
        region.check_sources(|id| id != 1);
        assert!(region.text().is_none());
    }

    #[test]
    fn unused_rows_do_not_start_a_selection_and_dragging_below_text_reaches_its_end() {
        let area = Rect::new(0, 0, 10, 5);
        let range = Range { id: Some((0, 0)), left: 0, right: 6, join: LineBreak::Hard };
        let mut region = Region::default();
        region.replace_frame(area, vec![Line::raw("abcdef")], &[range]);
        region.mouse(pointer(MouseEventKind::Down(MouseButton::Left), 4, 0));
        region.mouse(pointer(MouseEventKind::Drag(MouseButton::Left), 4, 2));
        region.mouse(pointer(MouseEventKind::Up(MouseButton::Left), 4, 2));
        assert!(region.text().is_none());
        region.mouse(pointer(MouseEventKind::Down(MouseButton::Left), 0, 1));
        region.mouse(pointer(MouseEventKind::Drag(MouseButton::Left), 4, 0));
        region.mouse(pointer(MouseEventKind::Up(MouseButton::Left), 4, 0));
        assert_eq!(region.text().as_deref(), Some("bcdef"));
    }

    #[test]
    fn dragging_in_right_padding_copies_nothing() {
        let area = Rect::new(0, 0, 10, 1);
        let range = Range { id: Some((0, 0)), left: 0, right: 6, join: LineBreak::Hard };
        let mut region = Region::default();
        region.replace_frame(area, vec![Line::raw("abcdef    ")], &[range]);
        region.mouse(pointer(MouseEventKind::Down(MouseButton::Left), 0, 8));
        region.mouse(pointer(MouseEventKind::Drag(MouseButton::Left), 0, 9));
        region.mouse(pointer(MouseEventKind::Up(MouseButton::Left), 0, 9));
        assert!(region.text().is_none());
    }

    #[test]
    fn a_streamed_append_preserves_selected_glyphs_but_a_rewrite_does_not() {
        let area = Rect::new(0, 0, 20, 1);
        let mut region = Region::default();
        let display = |region: &mut Region, s: &'static str| {
            let range = Range { id: Some((0, 0)), left: 0, right: s.len(), join: LineBreak::Hard };
            region.replace_frame(area, vec![Line::raw(s)], &[range]);
        };
        display(&mut region, "abc def");
        region.mouse(pointer(MouseEventKind::Down(MouseButton::Left), 0, 0));
        region.mouse(pointer(MouseEventKind::Drag(MouseButton::Left), 0, 2));
        display(&mut region, "abc def ghi");
        assert_eq!(region.text().as_deref(), Some("abc"));
        display(&mut region, "aXc def ghi");
        assert!(region.text().is_none());
    }

    #[test]
    fn paragraph_matches_drawn_wraps_without_copying_alignment_padding() {
        let area = Rect::new(2, 3, 7, 2);
        let source = "Türkçe  👩‍💻界";
        let mut buf = Buffer::empty(area);
        Paragraph::new(source).centered().wrap(Wrap { trim: true }).render(area, &mut buf);
        let mut visible = Displayed::default();
        visible.paragraph_line(source, area, area, &buf, true);
        let mut region = Region::default();
        region.replace_frame(area, visible.lines, &visible.ranges);
        region.mouse(pointer(MouseEventKind::Down(MouseButton::Left), 3, 2));
        region.mouse(pointer(MouseEventKind::Drag(MouseButton::Left), 4, 9));
        region.mouse(pointer(MouseEventKind::Up(MouseButton::Left), 4, 9));
        assert_eq!(region.text().as_deref(), Some(source));
    }
}
