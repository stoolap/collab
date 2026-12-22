use super::{io, open_for_question, setup_terminal, terminal_input::terminal_key};
use crate::app::nocommit::*;
use crate::app::trust::StopCommand;
use crate::platform::paths::Paths;
use crossterm::event::{self, Event};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use std::io::IsTerminal;
use std::sync::atomic::AtomicBool;

pub(crate) fn terminal_lines(shown: &Shown) -> Vec<Line<'static>> {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines = vec![Line::styled(shown.missing.said(shown.root), bold).centered(), Line::default()];
    lines.extend(shown.lines().into_iter().map(|l| Line::from(l.to_owned())));
    lines.push(Line::default());
    if let Some(error) = shown.error {
        lines.extend(error.lines().map(|l| Line::styled(l.to_owned(), Style::default().fg(Color::Red))));
        lines.push(Line::default());
    }
    if shown.making {
        lines.extend([shown.progress().into(), Line::from("Esc  Cancel").centered()]);
    } else {
        let key = if shown.missing == Missing::Git { "(R)" } else { "Enter" };
        lines.push(Line::styled(format!("{key}  {}", shown.missing.create()), Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)).centered());
        if shown.missing == Missing::Git
            && let Some(installer) = crate::platform::git::installer()
        {
            lines.push(Line::from(format!("(I) {}", installer.label)).centered());
        }
        lines.push(Line::from(format!("(S) {SHARE}    Esc  Exit")).centered());
        lines.push(Line::default());
        lines.push(Line::styled(shown.shared_note(), Style::default().add_modifier(Modifier::DIM)));
    }
    lines
}

/// Asks, before the first member starts, when the root has no commit.
/// True to go on: the commit is made, or the members share the root.
pub(in crate::tui) fn ask(paths: &Paths, missing: Missing, mode: CommitMode) -> io::Result<Next> {
    let mut term = open_for_question(|| format!("{} Start Collab in a terminal to choose how to go on.", missing.said(&paths.root)))?;
    let mut out = io::stdout();
    let mut command = StopCommand::default();
    let result = crossterm::execute!(out, event::EnableBracketedPaste).and_then(|()| {
        choose(
            paths,
            missing,
            mode,
            &AtomicBool::new(false),
            |shown| {
                term.draw(|f| {
                    f.render_widget(setup_terminal::branded(terminal_lines(shown)), f.area());
                })?;
                Ok(())
            },
            || {
                if !event::poll(TICK)? {
                    return Ok(None);
                }
                match event::read()? {
                    Event::Key(key) => Ok(terminal_key(key).and_then(|key| key_action(&mut command, key))),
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
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines = vec![Line::styled(identity::TITLE, bold).centered(), Line::default()];
    if form.busy() {
        lines.push(identity::WAIT.into());
    } else {
        lines.extend([identity::SCOPE.into(), Line::default()]);
        for (i, label, field) in form.fields() {
            let editing = i == form.selected();
            let cursor = if editing { "›" } else { " " };
            let (before, after) = field.text().split_at(field.cursor());
            let caret = if editing { "│" } else { "" };
            lines.push(Line::styled(format!("{cursor} {label}: {before}{caret}{after}"), if editing { bold } else { Style::default() }));
        }
        if let Some(note) = form.note() {
            lines.push(Line::styled(note.to_owned(), Style::default().fg(Color::Red)));
        }
        lines.push(Line::default());
        let confirm = if form.check_only() { "Enter  Check again" } else { "Enter  Save" };
        let tab = if form.fields().count() == 2 { "Tab  Next     " } else { "" };
        lines.push(Line::from(format!("{tab}{confirm}    Esc  Exit")).centered());
        return lines;
    }
    lines.push(Line::from("Esc  Exit").centered());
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
                term.draw(|f| f.render_widget(setup_terminal::branded(identity_lines(form)), f.area()))?;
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
