use super::{io, open_for_question, setup_terminal, terminal_input::terminal_key};
use crate::app::nocommit::*;
use crate::app::trust::StopCommand;
use crate::platform::paths::Paths;
use crossterm::event::{self, Event};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use std::io::IsTerminal;
use std::sync::atomic::AtomicBool;

pub(crate) fn terminal_lines(shown: &Shown, area: Rect, page: &mut usize) -> Vec<Line<'static>> {
    use setup_terminal::{START_WIDTH, append_page, brand_column, key_hints, path_tail, start_brand, wrapped_rows};
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let muted = Style::default().add_modifier(Modifier::DIM);
    let width = brand_column(area, START_WIDTH).width.max(1);
    let project = crate::app::trust::plain(&shown.root.to_string_lossy(), 250);
    let mut lines = vec![
        start_brand(),
        Line::default(),
        Line::styled(shown.missing.title(), bold),
        Line::styled(path_tail(&project, usize::from(width)), muted),
        Line::default(),
    ];
    lines.extend(shown.lines().into_iter().map(|l| Line::from(l.to_owned())));
    if let Some((title, next)) = shown.notice() {
        lines.extend([Line::default(), Line::styled(title, bold.fg(Color::Red)), Line::from(next)]);
        if let Some(label) = shown.message_label() {
            lines.push(key_hints(&[("G", label)]));
        }
    }
    let mut footer = vec![Line::default()];
    if shown.making {
        footer.extend([shown.progress().into(), key_hints(&[("Esc", "Cancel")])]);
    } else {
        let key = if shown.missing == Missing::Git { "R" } else { "Enter" };
        footer.push(key_hints(&[(key, shown.create_label())]));
        if shown.missing == Missing::Git
            && let Some(installer) = crate::platform::git::installer()
        {
            footer.push(key_hints(&[("I", installer.label)]));
        }
        footer.extend([key_hints(&[("S", SHARE), ("Esc", "Exit")]), Line::default(), Line::styled(shown.shared_note(), muted)]);
    }
    if let Some(error) = shown.error.filter(|_| shown.message_open) {
        let details: Vec<_> = super::render::wrap(error, usize::from(width)).into_iter().map(|row| Line::styled(row, muted)).collect();
        let room = usize::from(area.height).saturating_sub(wrapped_rows(&lines, width) + wrapped_rows(&footer, width));
        append_page(&mut lines, &details, room, page);
    }
    lines.extend(footer);
    lines
}

pub(crate) fn draw_commit(f: &mut ratatui::Frame, shown: &Shown, page: &mut usize) {
    f.render_widget(setup_terminal::start_frame(terminal_lines(shown, f.area(), page)), f.area());
}

/// Asks, before the first member starts, when the root has no commit.
/// True to go on: the commit is made, or the members share the root.
pub(in crate::tui) fn ask(paths: &Paths, missing: Missing, mode: CommitMode) -> io::Result<Next> {
    let mut term = open_for_question(|| format!("{} Start Collab in a terminal to choose how to go on.", missing.said(&paths.root)))?;
    let mut out = io::stdout();
    let mut command = StopCommand::default();
    let page = std::cell::Cell::new(0usize);
    let open = std::cell::Cell::new(false);
    let result = crossterm::execute!(out, event::EnableBracketedPaste).and_then(|()| {
        choose(
            paths,
            missing,
            mode,
            &AtomicBool::new(false),
            |shown| {
                open.set(shown.message_open);
                let mut number = if shown.message_open { page.get() } else { 0 };
                term.draw(|f| draw_commit(f, shown, &mut number))?;
                page.set(number);
                Ok(())
            },
            || {
                if !event::poll(TICK)? {
                    return Ok(None);
                }
                match event::read()? {
                    Event::Key(key) => Ok(terminal_key(key).and_then(|key| {
                        match key.code {
                            super::KeyCode::PageUp if open.get() => page.set(page.get().saturating_sub(1)),
                            super::KeyCode::PageDown if open.get() => page.set(page.get().saturating_add(1)),
                            _ => return key_action(&mut command, key),
                        }
                        Some(Action::Redraw)
                    })),
                    Event::Paste(text) => Ok(command.paste(&text).then_some(Action::Exit)),
                    Event::Resize(..) => Ok(Some(Action::Redraw)),
                    _ => Ok(None),
                }
            },
        )
    });
    let paste = crossterm::execute!(out, event::DisableBracketedPaste);
    let restored = ratatui::try_restore();
    result.and_then(|go| paste.and(restored).map(|()| go))
}

pub(crate) fn identity_lines(form: &identity::Form) -> Vec<Line<'static>> {
    use setup_terminal::{key_hints, start_brand};
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines = vec![start_brand(), Line::default(), Line::styled(identity::TITLE, bold), Line::default()];
    if form.busy() {
        lines.push(identity::WAIT.into());
    } else {
        lines.extend([identity::SCOPE.into(), Line::default()]);
        if let Some((title, next)) = form.notice() {
            lines.extend([Line::styled(title, bold.fg(Color::Red)), Line::from(next.to_owned()), Line::default()]);
        }
        for (i, label, field) in form.fields() {
            let editing = i == form.selected();
            let cursor = if editing { "›" } else { " " };
            let (before, after) = field.text().split_at(field.cursor());
            let caret = if editing { "│" } else { "" };
            lines.push(Line::styled(format!("{cursor} {label}: {before}{caret}{after}"), if editing { bold } else { Style::default() }));
            if let Some(error) = form.field_error(i) {
                lines.push(Line::styled(error, Style::default().fg(Color::Red)));
            }
        }
        lines.push(Line::default());
        let mut keys = vec![("Enter", if form.check_only() { "Check again" } else { "Save" })];
        if form.fields().count() == 2 {
            keys.push(("Tab", "Next"));
        }
        keys.push(("Esc", "Exit"));
        lines.push(key_hints(&keys));
        return lines;
    }
    lines.push(key_hints(&[("Esc", "Exit")]));
    lines
}

fn no_terminal(form: &identity::Form) -> String {
    match form.note() {
        Some(problem) => format!("Git cannot use your identity: {problem}"),
        None => "Git has no name or email for your commits. Set user.name and user.email with `git config --global`, or start Collab in a terminal.".into(),
    }
}

pub(in crate::tui) fn ask_identity(paths: &Paths, create: bool) -> io::Result<bool> {
    let mut term = None;
    let mut out = io::stdout();
    let opened = std::cell::Cell::new(false);
    let interrupt = crate::platform::proc::Interrupt::catch();
    let result = identity::choose(
        &paths.root,
        create,
        interrupt.flag(),
        |form| {
            if term.is_none() {
                // Without a terminal, Git can still answer that nothing is missing.
                if form.busy() && !io::stdout().is_terminal() {
                    return Ok(());
                }
                term = Some(open_for_question(|| no_terminal(form))?);
                opened.set(true);
                crossterm::execute!(out, event::EnableBracketedPaste)?;
            }
            if let Some(term) = term.as_mut() {
                term.draw(|f| f.render_widget(setup_terminal::start_frame(identity_lines(form)), f.area()))?;
            }
            Ok(())
        },
        || {
            if !opened.get() {
                std::thread::sleep(TICK);
                return Ok(None);
            }
            if !event::poll(TICK)? {
                return Ok(None);
            }
            Ok(match event::read()? {
                Event::Key(key) => terminal_key(key).map(identity::Action::Key),
                Event::Paste(text) => Some(identity::Action::Paste(text)),
                Event::Resize(..) => Some(identity::Action::Redraw),
                _ => None,
            })
        },
    );
    if term.is_some() {
        let paste = crossterm::execute!(out, event::DisableBracketedPaste);
        let restored = ratatui::try_restore();
        result.and_then(|go| paste.and(restored).map(|()| go))
    } else {
        result
    }
}
