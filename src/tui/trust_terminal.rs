use super::{KeyCode, io, open_for_question, render, setup, setup_terminal, terminal_input::terminal_key};
use crate::app::trust::*;
use crate::platform::paths::Paths;
use crossterm::event::{self, Event};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
pub(crate) fn terminal_lines(review: &Review, area: Rect, page: &mut usize) -> (Vec<Line<'static>>, bool) {
    use setup::BRAND_TEXT_WIDTH;
    use setup_terminal::{BRAND_WIDTH, brand_column};

    let bold = Style::default().add_modifier(Modifier::BOLD);
    let wide = brand_column(area, BRAND_WIDTH).width.max(1);
    let width = wide.min(BRAND_TEXT_WIDTH);
    let height = usize::from(area.height);
    let mut intro = vec![Line::styled(title(review), bold).centered(), if review.open { LIMIT } else { WHY }.into()];
    if let Some(issue) = &review.issue {
        intro.push(plain(issue, 250).into());
    }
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
    if review.can_trust() {
        footer.push(Line::styled(format!("(T) {TRUST}"), bold).centered());
    }
    let skip = Line::styled(format!("(S) {SKIP}"), bold).centered();
    let exit = Line::from("Esc or /stop  Exit").centered();
    footer.push(skip.clone());
    footer.push(Line::from(if review.open { "(D) Hide details" } else { "(D) Details" }).centered());
    footer.push(exit.clone());
    let fixed: usize = intro
        .iter()
        .chain(&footer)
        .map(|line| {
            let columns = if line.alignment == Some(Alignment::Center) { wide } else { width };
            Paragraph::new(line.clone()).wrap(Wrap { trim: true }).line_count(columns)
        })
        .sum();
    // The smallest Brand has the wordmark (4 rows) and version. The list
    // reserves a row for the page controls as well, before any launcher text.
    let room = height.saturating_sub(fixed + 5 + usize::from(review.open));
    if room == 0 {
        return (vec![exit, skip, Line::from("Enlarge the window to review launch files.").centered()], false);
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
    let pages = details.len().div_ceil(room).max(1);
    *page = (*page).min(pages - 1);
    let first = *page * room;
    let end = (first + room).min(details.len());
    intro.extend(details[first..end].iter().cloned());
    if pages > 1 {
        let more = details.len() - end;
        let suffix = if more == 0 { String::new() } else { format!(" · +{more} more") };
        intro.push(Line::from(format!("PgUp/PgDn  {}/{pages}{suffix}", *page + 1)).centered());
    }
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
                    frame.render_widget(setup_terminal::branded(lines), area);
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
