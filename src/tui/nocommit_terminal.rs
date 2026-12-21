use super::{io, setup_terminal, terminal_input::terminal_key};
use crate::app::nocommit::*;
use crate::app::trust::StopCommand;
use crate::platform::paths::Paths;
use crossterm::event::{self, Event};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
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
pub(in crate::tui) fn ask(paths: &Paths, missing: Missing) -> io::Result<bool> {
    let mut term = ratatui::try_init()?;
    let mut out = io::stdout();
    let mut command = StopCommand::default();
    let result = crossterm::execute!(out, event::EnableBracketedPaste).and_then(|()| {
        choose(
            paths,
            missing,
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
