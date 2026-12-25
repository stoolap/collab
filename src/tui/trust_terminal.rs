use super::{KeyCode, io, key_lines::key_hints, open_for_question, render, setup_terminal, terminal_input::terminal_key};
use crate::app::trust::*;
use crate::platform::paths::Paths;
use crossterm::event::{self, Event};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
pub(crate) fn terminal_lines(review: &Review, area: Rect, page: &mut usize) -> (Vec<Line<'static>>, bool) {
    use setup_terminal::{START_WIDTH, append_page, brand_column, notice_lines, start_brand, wrapped_rows};

    let bold = Style::default().add_modifier(Modifier::BOLD);
    let width = brand_column(area, START_WIDTH).width.max(1);
    let height = usize::from(area.height);
    let mut intro = vec![start_brand(), Line::default(), Line::styled(title(review), bold), Line::default()];
    if let Some(issue) = &review.issue {
        intro.extend(notice_lines(NOT_REVIEWED, plain(issue, 250), None));
        intro.push(Line::default());
    }
    intro.push(if review.open { LIMIT } else { WHY }.into());
    let mut footer = Vec::new();
    if review.open {
        footer.push(DECLINE.into());
    } else {
        intro.extend(review.summary().into_iter().map(Line::from));
        if review.can_trust() {
            intro.push(WHEN.into());
        }
        footer.extend(review.decline().map(Line::from));
    }
    footer.push(Line::default());
    if review.can_trust() {
        footer.push(key_hints(&[("T", TRUST), ("S", SKIP)]));
    } else {
        footer.push(key_hints(&[("S", SKIP)]));
    }
    footer.push(key_hints(&[("D", if review.open { "Hide details" } else { "Details" }), ("Esc", "Exit")]));
    let room = height.saturating_sub(wrapped_rows(&intro, width) + wrapped_rows(&footer, width));
    if room <= usize::from(review.open) {
        return (vec![key_hints(&[("S", SKIP), ("Esc", "Exit")]), Line::from("Enlarge the window to review launch files.")], false);
    }
    if !review.open {
        intro.extend(footer);
        return (intro, true);
    }
    let wrap = |text: &str, style: Style| render::wrap(text, usize::from(width)).into_iter().map(move |line| Line::styled(line, style));
    let mut details: Vec<_> = review.outside.iter().flat_map(|s| wrap(s, Style::default())).collect();
    for row in &review.rows {
        details.extend(wrap(&row.place(), bold));
        details.extend(wrap(&row.detail, Style::default()));
    }
    append_page(&mut intro, &details, room, page);
    intro.extend(footer);
    (intro, true)
}

pub(in crate::tui) fn ask(paths: &Paths, mut review: Review) -> io::Result<bool> {
    let mut term = open_for_question(|| format!("{} has settings that need your trust. Start Collab in a terminal to review them.", paths.root.display()))?;
    let mut out = io::stdout();
    let result = (|| {
        crossterm::execute!(out, event::EnableBracketedPaste)?;
        let mut keys = Keys::default();
        let mut page = 0;
        loop {
            let mut full = false;
            term.draw(|frame| {
                let area = frame.area();
                let (lines, fits) = terminal_lines(&review, area, &mut page);
                full = fits;
                if full {
                    frame.render_widget(setup_terminal::start_frame(lines), area);
                } else {
                    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
                }
            })?;
            loop {
                if !event::poll(TICK)? {
                    continue;
                }
                match event::read()? {
                    Event::Resize(..) => break,
                    Event::Key(key) => {
                        let Some(key) = terminal_key(key) else { continue };
                        match key.code {
                            KeyCode::PageUp => {
                                page = page.saturating_sub(1);
                                break;
                            }
                            KeyCode::PageDown => {
                                page = page.saturating_add(1);
                                break;
                            }
                            _ => {}
                        }
                        if let Some(action) = keys.action(key) {
                            if action == Action::Trust && !full {
                                continue;
                            }
                            if let Some(go) = review.choose(paths, action) {
                                return Ok(go);
                            }
                            break;
                        }
                    }
                    Event::Paste(text) if text.trim() == "/stop" => return Ok(false),
                    _ => {}
                }
            }
        }
    })();
    let paste = crossterm::execute!(out, event::DisableBracketedPaste);
    let restored = ratatui::try_restore();
    result.and_then(|go| paste.and(restored).map(|()| go))
}
