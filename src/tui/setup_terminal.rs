use super::{KeyCode, io, logo_mask, mouse, other_endpoints, render, selection, terminal_input::terminal_key};
use crate::app::setup::*;
use crate::app::trust::StopCommand;
use crate::platform::paths::Paths;
use crossterm::event::{self, Event, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget, Wrap};
use std::io::Write as _;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Space for the brand and its centered key rows.
pub(crate) const BRAND_WIDTH: u16 = 60;
pub(super) const START_WIDTH: u16 = 68;
/// The action row's keys, in the order the dialog uses them.
pub(crate) fn key_hints(keys: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for &(key, label) in keys {
        if !spans.is_empty() {
            spans.push(Span::raw("    "));
        }
        spans.push(Span::styled(key.to_owned(), Style::default().add_modifier(Modifier::BOLD)));
        spans.push(Span::raw(format!("  {label}")));
    }
    Line::from(spans)
}

pub(super) fn path_tail(path: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if path.width() <= width {
        return path.to_owned();
    }
    let mut room = width - 1;
    let from = path
        .grapheme_indices(true)
        .rev()
        .take_while(|&(_, text)| {
            let width = text.width();
            if width > room {
                return false;
            }
            room -= width;
            true
        })
        .last()
        .map_or(path.len(), |(i, _)| i);
    format!("…{}", &path[from..])
}

pub(super) fn start_brand() -> Line<'static> {
    Line::from(vec![
        Span::styled("collab", Style::default().fg(Color::Cyan)),
        Span::styled(concat!(" v", env!("CARGO_PKG_VERSION")), Style::default().add_modifier(Modifier::DIM)),
    ])
}

pub(crate) fn start_frame(lines: Vec<Line<'static>>) -> Brand {
    Brand { lines, lit: None, stable_width: Some(START_WIDTH) }
}

#[cfg(test)]
pub(crate) fn capture_start(draw: impl FnOnce(&mut ratatui::Frame)) -> Buffer {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    terminal.draw(draw).unwrap();
    terminal.backend().buffer().clone()
}

pub(super) fn wrapped_rows(lines: &[Line<'_>], width: u16) -> usize {
    lines.iter().map(|line| Paragraph::new(line.clone()).wrap(Wrap { trim: false }).line_count(width)).sum()
}

/// Keep the actions visible while the person pages through a long message.
pub(super) fn append_page(lines: &mut Vec<Line<'static>>, details: &[Line<'static>], room: usize, page: &mut usize) {
    if details.len() <= room {
        *page = 0;
        lines.extend_from_slice(details);
    } else if room > 1 {
        let room = room - 1;
        let pages = details.len().div_ceil(room);
        *page = (*page).min(pages - 1);
        let first = *page * room;
        lines.extend_from_slice(&details[first..(first + room).min(details.len())]);
        lines.push(key_hints(&[("PgUp/PgDn", &format!("Scroll    {}/{pages}", *page + 1))]));
    }
}

pub(crate) fn terminal_body(routes: &[Route], list: &List, checking: bool, step: &Step, area: Rect, project: &str) -> Brand {
    let width = usize::from(brand_column(area, START_WIDTH).width);
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let muted = Style::default().add_modifier(Modifier::DIM);
    let mut lines = vec![
        start_brand(),
        Line::default(),
        Line::styled(if matches!(step, Step::Routes) { QUESTION } else { TITLE }, bold),
        Line::styled(path_tail(project, width), muted),
        Line::default(),
    ];
    let actions = |keys: &[(&str, &str)]| [Line::default(), key_hints(keys)];
    let short_detail = |detail: &str| {
        let mut text = String::new();
        if width > 0 && detail.width() > width {
            let mut remaining = width - 1;
            for part in detail.graphemes(true) {
                let Some(room) = remaining.checked_sub(part.width()) else { break };
                remaining = room;
                text.push_str(part);
            }
            text.push('…');
        } else {
            text.push_str(detail);
        }
        Line::styled(text, muted)
    };
    match step {
        Step::Routes => {
            let accent = Style::default().fg(Color::Cyan);
            lines.extend(routes.iter().enumerate().map(|(i, route)| {
                let state = route.state();
                let (mark, style) = match state {
                    RouteState::Ready => ("● ", Style::default().fg(Color::Green)),
                    RouteState::SignIn | RouteState::SignInAgain => ("● ", Style::default().fg(Color::Yellow)),
                    RouteState::Unknown | RouteState::Missing => ("○ ", muted),
                    RouteState::Endpoint => ("  ", muted),
                };
                let selected = list.chosen == Some(i);
                Line::from(vec![
                    Span::styled(if selected { "▌ " } else { "  " }, accent),
                    Span::styled(format!("{}  {:<14}", route.row().letter(), route.title()), if selected { bold } else { Style::default() }),
                    Span::styled(mark, style),
                    Span::styled(state.label(), style),
                ])
            }));
            let selected = list.selected(routes).map(Route::offer);
            let explanation = selected.map_or(CHOOSE, |(_, explanation)| explanation);
            lines.extend([Line::default(), Line::from(explanation)]);
            if let Some(note) = list.note.as_deref().filter(|&note| note != explanation) {
                lines.push(Line::from(note.to_owned()));
            }
            lines.push(Line::default());
            let mut keys = Vec::new();
            if checking {
                lines.push(Line::styled("Checking…", muted));
            } else {
                keys.extend(selected.map(|(label, _)| ("Enter", label)));
                keys.push(("R", "Check again"));
            }
            keys.push(("Esc", "Exit"));
            lines.extend([key_hints(&keys), Line::default(), Line::styled(START_NOTE, muted)]);
        }
        Step::Next(text) => {
            lines.push(Line::from(text.clone()));
            lines.extend(actions(&[("R", "Check again"), ("Esc", "Back")]));
        }
        Step::External(operation, state) => {
            let failed = matches!(state, External::Failed(_));
            lines.push(Line::styled(state.line(*operation), if failed { bold.fg(Color::Red) } else { Style::default() }));
            if failed {
                lines.push(Line::raw("Fix the problem, then check again."));
            }
            if let Some(detail) = state.detail(*operation).filter(|text| !text.is_empty()) {
                if matches!(state, External::Waiting(_)) {
                    lines.push(Line::from(EXTERNAL_FALLBACK));
                }
                lines.push(if failed { short_detail(detail) } else { Line::from(detail.to_owned()) });
            }
            let keys: Vec<_> = external_controls(*operation, state).iter().map(|&(key, label, _)| (key, label)).collect();
            lines.extend(actions(&keys));
        }
        Step::SignIn(_) | Step::Endpoints(_) => {}
        Step::Loading(..) => {
            lines.push(Line::from("Checking models…"));
            lines.extend(actions(&[("Esc", "Back")]));
        }
        Step::Error(_, error) => {
            if let Some(notice) = error.notice() {
                lines.extend([
                    Line::styled(notice.title, Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
                    Line::raw(notice.next),
                    Line::styled(notice.detail.to_string(), Style::default().add_modifier(Modifier::DIM)),
                ]);
            } else {
                lines.push(Line::raw(error.as_str().to_owned()));
            }
            let mut keys = Vec::from_iter(retry_label(error).map(|label| ("R", label)));
            keys.push(("Esc", "Back"));
            lines.extend(actions(&keys));
        }
    }
    start_frame(lines)
}

fn external_controls(operation: Operation, step: &External) -> &'static [(&'static str, &'static str, Action)] {
    match step {
        External::Offer if matches!(operation, Operation::Install) => &[("I", "Install", Action::Install), ("Esc", "Back", Action::Back)],
        External::Offer => &[("Enter", "Sign in", Action::BeginExternal), ("Esc", "Back", Action::Back)],
        External::Waiting(_) | External::Checking(_) => &[("Esc", "Cancel", Action::Back)],
        External::Failed(_) => &[("R", "Check again", Action::Recheck), ("Esc", "Back", Action::Back)],
    }
}

fn external_hits(buf: &Buffer, operation: Operation, step: &External) -> Vec<(Rect, Action)> {
    let area = buf.area;
    let controls = external_controls(operation, step);
    let keys: Vec<_> = controls.iter().map(|&(key, label, _)| (key, label)).collect();
    let row = key_hints(&keys).to_string();
    for y in (area.top()..area.bottom()).rev() {
        let text: String = (area.left()..area.right()).map(|x| buf[(x, y)].symbol()).collect();
        if text.trim() == row
            && let Some(x) = text.find(&row)
        {
            let mut x = area.x + x as u16;
            return controls
                .iter()
                .map(|&(key, label, action)| {
                    let width = (key.len() + 2 + label.len()) as u16;
                    let rect = Rect::new(x, y, width, 1);
                    x += width + 4;
                    (rect, action)
                })
                .collect();
        }
    }
    Vec::new()
}

/// Where each route's row is on the screen, for a click.
pub(crate) fn row_hits(buf: &Buffer, routes: &[Route]) -> Vec<(Rect, Action)> {
    let area = buf.area;
    (area.top()..area.bottom())
        .filter_map(|y| {
            let text: String = (area.left()..area.right()).map(|x| buf[(x, y)].symbol()).collect();
            let row = text.trim_start().trim_start_matches('▌').trim_start();
            let (letter, name) = row.split_once("  ")?;
            let route = routes.iter().find(|r| letter.starts_with(r.row().letter()) && letter.len() == 1 && name.starts_with(r.title()))?;
            Some((Rect::new(area.x, y, area.width, 1), Action::Select(route.row())))
        })
        .collect()
}
pub(in crate::tui) fn brand_column(screen: Rect, preferred: u16) -> Rect {
    let area = screen.inner(Margin::new(2, 0));
    let width = area.width.min(preferred);
    Rect { x: area.x + (area.width - width) / 2, width, ..area }
}

#[cfg(test)]
pub(crate) fn branded(lines: Vec<Line<'static>>) -> impl Widget {
    branded_mark(lines, super::close_screen::Dissolve::ALL, None)
}

pub(in crate::tui) fn branded_mark(lines: Vec<Line<'static>>, lit: u32, stable_width: Option<u16>) -> impl Widget {
    Brand { lines, lit: Some(lit), stable_width }
}

pub(crate) struct Brand {
    lines: Vec<Line<'static>>,
    lit: Option<u32>,
    stable_width: Option<u16>,
}

impl Widget for Brand {
    fn render(self, screen: Rect, buf: &mut Buffer) {
        self.render_into(screen, buf, None);
    }
}

impl Brand {
    fn render_into(self, screen: Rect, buf: &mut Buffer, mut selection: Option<&mut selection::Displayed>) {
        let centered = |line: &Line<'_>| line.alignment == Some(Alignment::Center);
        let wide = brand_column(screen, BRAND_WIDTH);
        if wide.width == 0 || wide.height == 0 {
            return;
        }
        let preferred = self.stable_width.unwrap_or_else(|| {
            let (mut text, mut controls) = (0, 0);
            for (i, line) in self.lines.iter().enumerate() {
                if !centered(line) {
                    text = text.max(line.width());
                } else if i != 0 {
                    // A centered first line is the title, not a control.
                    controls = controls.max(line.width());
                }
            }
            brand_block_width(text, controls.min(usize::from(wide.width)))
        });
        let mut text = brand_column(screen, preferred);
        if self.stable_width.is_none() {
            text.width = text.width.min(BRAND_TEXT_WIDTH);
        }
        let mut sections = Vec::new();
        let mut rows = 0;
        // A stable block keeps its rows' indent, so a ❯ moves no text.
        let trim = self.stable_width.is_none();
        for line in self.lines {
            let area = if centered(&line) { wide } else { text };
            let source = selection.is_some().then(|| line.to_string());
            let paragraph = Paragraph::new(line).wrap(Wrap { trim });
            let height = paragraph.line_count(area.width).min(usize::from(area.height)) as u16;
            rows += usize::from(height);
            sections.push((paragraph, Rect { height, ..area }, source));
        }
        let room = usize::from(wide.height).saturating_sub(rows + 5);
        let brand = self.lit.map_or_else(Vec::new, |lit| render::brand_mark(logo_mask(lit), room));
        let gap = usize::from(self.lit.is_some() && rows + brand.len() < usize::from(wide.height));
        let padding = usize::from(wide.height).saturating_sub(rows + brand.len() + gap) / 2;
        let y = wide.y + padding as u16;
        let mark_height = brand.len() as u16;
        Paragraph::new(brand).alignment(Alignment::Center).render(Rect { y, height: mark_height.min(wide.height), ..wide }, buf);
        let mut y = y.saturating_add(mark_height + gap as u16);
        for (paragraph, mut area, source) in sections {
            area.y = y;
            area.height = area.height.min(wide.bottom().saturating_sub(y));
            paragraph.render(area, buf);
            if let (Some(selection), Some(source)) = (selection.as_mut(), source) {
                selection.paragraph_line(&source, area, screen, buf, trim);
            }
            y += area.height;
        }
    }
}

pub(in crate::tui) fn run(paths: &Paths) -> io::Result<Start> {
    let mut term = super::open_for_question(|| "This group has no provider yet. Start Collab in a terminal to choose one.".into())?;
    let project = paths.root.to_string_lossy();
    let mut out = io::stdout();
    let capture = mouse::capture();
    let _ = crossterm::execute!(out, event::EnableBracketedPaste);
    if capture {
        let _ = crossterm::execute!(out, event::EnableMouseCapture);
    }
    let hits = std::cell::RefCell::new(Vec::new());
    let selection = std::cell::RefCell::new(selection::Region::default());
    let selection_notice = std::cell::Cell::new(false);
    let mut pointer = mouse::Mouse::default();
    let mut stop_command = StopCommand::default();
    let result = choose(
        false,
        false,
        LoginAccess::new(LoginSite::Terminal, None),
        check_routes,
        GUARD,
        |routes, list, checking, step| {
            term.draw(|f| {
                hits.borrow_mut().clear();
                match step {
                    Step::SignIn(window) => {
                        window.terminal(&[], f, &mut selection.borrow_mut(), |area, action| hits.borrow_mut().push((area, Action::SignIn(action))));
                    }
                    Step::Endpoints(window) => {
                        window.terminal(f, &mut selection.borrow_mut(), |area, action| hits.borrow_mut().push((area, Action::Endpoint(action))));
                    }
                    _ => {
                        let mut displayed = selection::Displayed::default();
                        let area = f.area();
                        terminal_body(routes, list, checking, step, area, &project).render_into(area, f.buffer_mut(), Some(&mut displayed));
                        match step {
                            Step::Routes => *hits.borrow_mut() = row_hits(f.buffer_mut(), routes),
                            Step::External(operation, state) => *hits.borrow_mut() = external_hits(f.buffer_mut(), *operation, state),
                            _ => {}
                        }
                        selection.borrow_mut().record(f, area, displayed);
                    }
                }
                let area = f.area();
                if selection_notice.get() && area.height != 0 {
                    let foot = Rect { y: area.bottom() - 1, height: 1, ..area };
                    f.render_widget(ratatui::widgets::Clear, foot);
                    f.render_widget(Line::styled(selection::SENT, Style::default().fg(Color::Yellow)), foot);
                }
            })?;
            Ok(())
        },
        |step| {
            if !event::poll(TICK)? {
                return Ok(None);
            }
            let event = event::read()?;
            let mut clipboard = selection::Clipboard::default();
            let (handled, changed) = selection_event(&mut selection.borrow_mut(), &event, &mut clipboard);
            let mut redraw = changed;
            if matches!(event, Event::Key(key) if !key.is_release())
                || matches!(event, Event::Paste(_) | Event::Mouse(MouseEvent { kind: MouseEventKind::Down(_), .. }))
            {
                redraw |= selection_notice.replace(false);
            }
            if matches!(clipboard.write(&mut out), Ok(true)) {
                selection_notice.set(true);
                redraw = true;
            }
            if handled {
                pointer.clear();
                Ok(Some(Action::Redraw))
            } else {
                Ok(terminal_action(step, &mut stop_command, &mut pointer, &hits.borrow(), event, copy_terminal).or(redraw.then_some(Action::Redraw)))
            }
        },
    );
    if capture {
        let _ = crossterm::execute!(out, event::DisableMouseCapture);
    }
    let _ = crossterm::execute!(out, event::DisableBracketedPaste);
    let restored = ratatui::try_restore();
    result.and_then(|start| restored.map(|()| start))
}

fn selection_event(selection: &mut selection::Region, event: &Event, clipboard: &mut selection::Clipboard) -> (bool, bool) {
    match *event {
        Event::Mouse(m) => (false, selection.mouse_with_copy(m, |text| clipboard.push(text))),
        Event::Key(key) => {
            let Some(key) = terminal_key(key) else { return (false, false) };
            let marked = selection.marked();
            let handled = if selection::recopy(key)
                && let Some(text) = selection.text()
            {
                clipboard.push(text);
                true
            } else {
                key.code == KeyCode::Esc && marked
            };
            selection.clear();
            (handled, marked)
        }
        Event::Paste(_) | Event::Resize(..) => {
            let marked = selection.marked();
            selection.clear();
            (false, marked)
        }
        _ => (false, false),
    }
}

pub(crate) fn terminal_action(
    step: &mut Step,
    stop: &mut StopCommand,
    pointer: &mut mouse::Mouse<Action>,
    hits: &[(Rect, Action)],
    event: Event,
    copy: impl FnOnce(&str),
) -> Option<Action> {
    match event {
        Event::Key(key) => {
            let key = terminal_key(key)?;
            pointer.clear();
            setup_key(step, stop, key, copy)
        }
        Event::Paste(text) => {
            pointer.clear();
            setup_paste(step, stop, text)
        }
        Event::Mouse(m) => match pointer.update(m, hits.iter(), |a| {
            !matches!(a, Action::Select(_) | Action::BeginExternal | Action::Install | Action::Endpoint(other_endpoints::Action::Pick(_)))
        })? {
            Action::SignIn(a) => sign_in_action(step, a, copy),
            action => Some(action),
        },
        Event::Resize(..) => {
            pointer.clear();
            Some(Action::Redraw)
        }
        _ => None,
    }
}

fn copy_terminal(osc: &str) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(osc.as_bytes()).and_then(|()| out.flush());
}
