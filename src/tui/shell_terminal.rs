//! The latest personal command, above the terminal composer.

use std::cell::{Cell, RefCell};
use std::ops::Range;

use ratatui::widgets::{Scrollbar, ScrollbarOrientation, ScrollbarState};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::*;

#[derive(Default)]
struct Rows {
    key: Option<(u64, usize)>,
    plain: Option<String>,
    spans: Vec<Range<usize>>,
}

#[derive(Clone, Copy)]
struct Drawn {
    serial: u64,
    area: Rect,
    max: usize,
    running: bool,
}

#[derive(Default)]
pub(super) struct Dock {
    dismissed: Cell<Option<u64>>,
    rows: RefCell<Rows>,
    // Count back from the end. A new command starts at zero.
    offset: Cell<(u64, usize)>,
    drawn: Cell<Option<Drawn>>,
}

fn body_width(width: u16) -> usize {
    width.saturating_sub(4) as usize
}

/// The line that says who sees the result, when `height` has room for it and a line of output.
fn seen(shell: &PersonalShellResult<'_>, height: u16) -> Option<&'static str> {
    shell.seen.filter(|_| height > 1 + u16::from(!shell.output.is_empty()))
}

impl Rows {
    fn index(&mut self, serial: u64, width: usize, output: &str) {
        if self.key == Some((serial, width)) {
            return;
        }
        self.key = Some((serial, width));
        self.plain = output.chars().any(|c| c != '\n' && crate::text::hidden(c)).then(|| crate::text::output(output).replace('\t', "    "));
        let output = self.plain.as_deref().unwrap_or(output);
        self.spans.clear();
        let mut base = 0;
        for physical in output.split_inclusive('\n') {
            let line = physical.strip_suffix('\n').unwrap_or(physical);
            let line = line.strip_suffix('\r').unwrap_or(line);
            let (mut start, mut used) = (0, 0);
            for (at, grapheme) in line.grapheme_indices(true) {
                let cells = grapheme.width();
                if at > start && used + cells > width {
                    self.spans.push(base + start..base + at);
                    (start, used) = (at, 0);
                }
                used += cells;
            }
            self.spans.push(base + start..base + line.len());
            base += physical.len();
        }
    }
}

impl Dock {
    pub(super) fn height(&self, shell: Option<&PersonalShellResult<'_>>, width: u16, cap: u16) -> usize {
        let Some(shell) = shell.filter(|_| cap != 0 && width >= 24) else { return 0 };
        let head = 1 + usize::from(seen(shell, cap).is_some());
        if shell.output.is_empty() || cap == 1 {
            return head;
        }
        let mut rows = self.rows.borrow_mut();
        rows.index(shell.serial, body_width(width), shell.output);
        (rows.spans.len() + head).min(cap as usize)
    }

    pub(super) fn draw(&self, f: &mut Frame, area: Rect, shell: Option<PersonalShellResult<'_>>, hit: impl Fn(Rect, tsp::Msg)) {
        self.drawn.set(None);
        let Some(shell) = shell.filter(|_| area.height != 0) else { return };
        let button = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
        let mut x = area.right();
        let actions =
            [Some((" Close ", tsp::Msg::ClosePersonalShell(shell.serial))), shell.running.then_some((" Stop ", tsp::Msg::StopPersonalShell(shell.serial)))];
        for (label, action) in actions.into_iter().flatten() {
            let width = label.len() as u16;
            x -= width;
            let rect = Rect::new(x, area.y, width, 1);
            f.render_widget(Line::styled(label, button), rect);
            hit(rect, action);
        }

        let seen = seen(&shell, area.height);
        // a failed end has the colours of a failed call in the stream
        let head = if shell.failed { Style::default().fg(Color::Black).bg(Color::Red) } else { Style::default().add_modifier(Modifier::BOLD) };
        f.render_widget(
            Line::from(vec![Span::styled(" $ ", button), Span::styled(shell.status, head), Span::raw("  "), Span::raw(shell.command)]),
            Rect::new(area.x, area.y, x - area.x, 1),
        );
        let mut top = area.y + 1;
        if let Some(seen) = seen {
            f.render_widget(Line::styled(seen, Style::default().fg(Color::DarkGray)), Rect::new(area.x + 3, top, body_width(area.width) as u16, 1));
            top += 1;
        }
        let height = (area.bottom() - top) as usize;
        let rows = self.rows.borrow();
        let output = (!shell.output.is_empty() && height > 0).then_some(rows.plain.as_deref().unwrap_or(shell.output));
        let end = if output.is_some() { rows.spans.len() } else { 0 };
        let max = end.saturating_sub(height);
        let (serial, offset) = self.offset.get();
        let offset = if serial == shell.serial { offset.min(max) } else { 0 };
        self.offset.set((shell.serial, offset));
        self.drawn.set(Some(Drawn { serial: shell.serial, area, max, running: shell.running }));
        if let Some(output) = output {
            let stop = end - offset;
            let start = stop.saturating_sub(height);
            for (y, span) in rows.spans[start..stop].iter().enumerate() {
                f.render_widget(Line::raw(&output[span.clone()]), Rect::new(area.x + 3, top + y as u16, body_width(area.width) as u16, 1));
            }
            if max > 0 {
                let body = Rect::new(area.x, top, area.width, height as u16);
                let mut bar = ScrollbarState::new(end).position(start).viewport_content_length(height);
                f.render_stateful_widget(Scrollbar::new(ScrollbarOrientation::VerticalRight).style(Style::default().fg(Color::DarkGray)), body, &mut bar);
            }
        }
    }

    pub(super) fn scroll(&self, by: isize, at: Option<Position>) -> bool {
        let Some(drawn) = self.drawn.get() else { return false };
        if at.is_some_and(|at| !drawn.area.contains(at)) {
            return false;
        }
        self.offset.set((drawn.serial, self.offset.get().1.saturating_add_signed(-by * 3).min(drawn.max)));
        true
    }

    pub(super) fn dismiss(&self, serial: u64) -> bool {
        if self.drawn.get().is_none_or(|drawn| serial != drawn.serial) {
            return false;
        }
        self.dismissed.set(Some(serial));
        self.drawn.set(None);
        true
    }

    pub(super) fn running(&self) -> bool {
        self.drawn.get().is_some_and(|drawn| drawn.running)
    }
}

impl TerminalApp {
    pub(super) fn terminal_shell_allowed(&self) -> bool {
        self.asks.is_empty()
            && self.panel.is_none()
            && self.detail.is_none()
            && self.searching.is_none()
            && !self.tern
            && !self.tape
            && !self.close_screen.confirming
            && !self.secret_window()
            && !self.check_terminal_open()
            && self.terminal_question().is_none()
    }

    pub(super) fn terminal_shell(&self, now: Instant, card: bool) -> Option<PersonalShellResult<'_>> {
        if card {
            return None;
        }
        let shell = self.personal_shell_result(now)?;
        if self.layout.shell.dismissed.get() == Some(shell.serial) || !self.terminal_shell_allowed() {
            return None;
        }
        Some(shell)
    }

    pub(super) fn terminal_shell_key(&self, key: KeyEvent) -> bool {
        let Some(drawn) = self.layout.shell.drawn.get() else { return false };
        if !self.terminal_shell_allowed() || self.card() {
            return false;
        }
        match (key.code, key.modifiers) {
            (KeyCode::Esc, KeyModifiers::NONE) if self.sel.is_none() && self.lift.get() == 0 && !self.checking_endpoint() && self.list().is_empty() => {
                self.layout.shell.dismiss(drawn.serial)
            }
            (KeyCode::Up, KeyModifiers::ALT) => self.layout.shell.scroll(-1, None),
            (KeyCode::Down, KeyModifiers::ALT) => self.layout.shell.scroll(1, None),
            _ => false,
        }
    }
}
