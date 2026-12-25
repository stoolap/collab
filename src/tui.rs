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

//! The terminal adapter for the shared application.

use std::io::{self, IsTerminal as _, Write as _};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthChar;

use crate::agents::{Agent, Status};
use crate::app::context::{COMPACT_AT, compacted, context_share, context_wait, contexts_summary, of_window};
use crate::app::help::help_commands;
use crate::app::spend::{MemberUsage, REPORTED_USD_SCOPE, SpendLine, limit_reset, requests, spend_context, spend_detail_available, spend_tokens};
use crate::app::startup::StatusMsg;
use crate::app::*;
use crate::harness;
use crate::runtime::hub::{Role, SYSTEM, cut, elapsed};
use crate::runtime::member::{permissions, sign_in::Provider};
use crate::runtime::server;
use crate::text::md;

pub(crate) mod activity_terminal;
mod askpass_terminal;
pub(crate) mod close_terminal;
mod endpoints_terminal;
pub(crate) mod key_lines;
mod layout;
pub(crate) mod mouse;
pub(crate) mod nocommit_terminal;
mod panels;
mod project_check_terminal;
mod question_terminal;
mod record;
pub(crate) mod render;
pub(crate) mod selection;
pub(crate) mod setup_terminal;
mod shell_terminal;
mod signin_terminal;
mod stream;
pub(crate) mod term;
mod terminal_events;
pub(crate) mod terminal_input;
mod terminal_session;
pub(crate) mod trust_terminal;

use render::*;
pub(crate) use term::buffer_text;
use terminal_input::read_keys;
pub(crate) use terminal_session::TerminalApp;

pub(crate) fn context_span(tokens: u64, window: u64) -> Option<(String, Style)> {
    let (share, pct) = context_share(tokens, window)?;
    let color = match pct {
        0..70 => Color::DarkGray,
        70..90 => Color::Yellow,
        _ => Color::Red,
    };
    Some((share, Style::default().fg(color)))
}
/// Run the CLI session. Use the terminal when Tern or headless Web is not active.
pub fn start(prepared: Prepared, resume: Option<&ResumeToken>, browser: BrowserOptions) -> io::Result<Instance<'_>> {
    prepared.start_terminal(resume, browser, &terminal_session::DRIVER)
}

/// The terminal for a start question. `collab web serve` can run with none:
/// the start then ends with `answer`, which says what the person does.
fn open_for_question(answer: impl FnOnce() -> String) -> io::Result<ratatui::DefaultTerminal> {
    if !io::stdout().is_terminal() {
        return Err(io::Error::other(answer()));
    }
    ratatui::try_init()
}

/// Draws `scene` as collab's screen would, `width` by `height`, with no
/// members running: a review sees a change to the screen without starting
/// the group. `color` keeps the styles as ANSI escapes.
pub fn screen(scene: &str, width: u16, height: u16, color: bool) -> io::Result<String> {
    let mut app = TerminalApp::new(staged(scene)?);
    // a still picture shows the welcome's logo bloomed
    for e in &mut app.entries {
        e.since -= Duration::from_secs(2);
    }
    let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height));
    let Ok(_) = term.draw(|f| app.draw(f));
    Ok(buffer_text(term.backend().buffer(), color))
}

/// `scene` in this terminal, as `screen` draws it, its keys, clicks and
/// wheel working, still with no members running: to try the screen by
/// hand, or drive it in tmux. Ctrl+D leaves.
pub fn try_screen(scene: &str) -> io::Result<()> {
    let mut app = staged(scene)?;
    let (tx, rx) = mpsc::channel::<Ev>();
    if scene == "question" {
        let (posts, posted) = mpsc::channel();
        app.hub.set_listener(posts);
        app.event_workers.forward(posted, tx.clone(), Ev::Post)?;
    }
    // in tern, its surface: the same scene as tern shows a group
    if let Some(session) = tsp::connect() {
        let _keep = tx;
        return app.run_tsp(session, rx, &mut None, &mut false, None);
    }
    let mut app = TerminalApp::new(app);
    let mut term = ratatui::init();
    let capture = mouse::capture();
    let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableBracketedPaste);
    if capture {
        let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableMouseCapture);
    }
    let mut result = read_keys(tx);
    while result.is_ok() && !app.quit {
        app.poll_endpoints();
        app.tick_spend_history();
        if let Err(e) = term.draw(|f| app.draw(f)) {
            result = Err(e);
            break;
        }
        match rx.recv_timeout(Duration::from_millis(if app.blooming().is_some() { 34 } else { 100 })) {
            Ok(ev) => {
                app.handle(ev);
                app.write_selection(term.backend_mut());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if capture {
        let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture);
    }
    let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableBracketedPaste);
    ratatui::restore();
    result.and(app.events.key_error.take().map_or(Ok(()), Err))
}
/// The boundary between whole blocks nearest the middle of their total height.
fn help_split(heights: impl Iterator<Item = usize> + Clone) -> usize {
    let total: usize = heights.clone().sum();
    let mut left = 0usize;
    heights
        .enumerate()
        .min_by_key(|&(_, height)| {
            let gap = (2 * left).abs_diff(total);
            left += height;
            gap
        })
        .map_or(0, |(i, _)| i)
}

/// The terminal's own keys, under tern's in its Help panel: what tern
/// does with a click or its native editor.
const TERM_KEYS: &[(&str, &str)] = &[
    ("Shift+↑ ↓  PgUp PgDn", "select a line in the stream; Enter opens it; Esc goes back to the end"),
    ("← → Home End", "move in the message; Ctrl+W deletes a word, Ctrl+U the line"),
    ("Alt+↑ ↓", "scroll the personal command result"),
    ("a click", "takes the button under it; Shift+drag selects text"),
    ("Ctrl+B", "show member branches, recent commits and pull requests, with the selected change"),
];

/// A key id of tern's ("ctrl+r", "alt+up") as the terminal writes it:
/// "Ctrl+R", "Alt+↑".
pub(crate) fn keycap(id: &str) -> String {
    let caps: Vec<String> = id
        .split('+')
        .map(|k| match k {
            "up" => "↑".to_owned(),
            "down" => "↓".to_owned(),
            k if k.chars().count() == 1 => k.to_uppercase(),
            k => k[..1].to_uppercase() + &k[1..],
        })
        .collect();
    caps.join("+")
}
