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

//! First-run choices, before a group or any of its members is created.

use std::borrow::Cow;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use tern_sdk::{Input, Session, SurfaceOptions, ui};

use super::tsp::Msg;
use crate::doctor::{ClaudeStatus, probe_claude};
use crate::harness::login::Provider;

const TICK: Duration = Duration::from_millis(50);
const TITLE: &str = "Set up collab";
const INTRO: &str = "Choose how to start your first group.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Recheck,
    Redraw,
    Claude,
    Exit,
}

enum Route {
    Claude(ClaudeStatus),
    Provider(Provider, Option<bool>),
}

impl Route {
    fn title(&self) -> &str {
        match self {
            Self::Claude(_) => "Claude Code",
            Self::Provider(provider, _) => provider.title(),
        }
    }

    fn status(&self) -> Cow<'static, str> {
        match self {
            Self::Claude(ClaudeStatus::Ready) | Self::Provider(_, Some(true)) => "Ready".into(),
            Self::Claude(ClaudeStatus::Missing) => "Not installed. See https://code.claude.com/docs/en/setup".into(),
            Self::Claude(ClaudeStatus::SignInRequired) => "Sign in to Claude Code, then recheck.".into(),
            Self::Claude(ClaudeStatus::Unknown) => "Could not verify status. Open Claude Code, then recheck.".into(),
            Self::Provider(provider, Some(false)) => format!("Sign-in required. Run collab login {}.", provider.id()).into(),
            Self::Provider(_, None) => "Could not verify status".into(),
        }
    }

    fn start(&self) -> Option<(&'static str, Action)> {
        match self {
            Self::Claude(ClaudeStatus::Ready) => Some(("Start with Claude Code", Action::Claude)),
            _ => None,
        }
    }
}

fn direct(routes: &[Route]) -> bool {
    routes.iter().any(|route| matches!(route, Route::Claude(ClaudeStatus::Ready)))
        && routes.iter().all(|route| matches!(route, Route::Claude(_) | Route::Provider(_, Some(false))))
}

struct Probe {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Vec<Route>>>,
}

impl Probe {
    fn start() -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let check = Arc::clone(&stop);
        let worker = thread::Builder::new().name("setup-probe".into()).spawn(move || {
            let mut routes = vec![Route::Claude(probe_claude(&check))];
            if !check.load(Ordering::Relaxed) {
                routes.extend(Provider::ALL.into_iter().map(|p| Route::Provider(p, p.ready().ok())));
            }
            routes
        })?;
        Ok(Self { stop, worker: Some(worker) })
    }

    fn take(&mut self) -> io::Result<Option<Vec<Route>>> {
        if !self.worker.as_ref().is_some_and(|worker| worker.is_finished()) {
            return Ok(None);
        }
        self.worker.take().and_then(|worker| worker.join().ok()).map(Some).ok_or_else(|| io::Error::other("setup check failed"))
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The front ends share readiness, actions, and the decision to start.
/// Keep a known-good Claude-only launch on the previous screen path.
fn choose(mut show: impl FnMut(&[Route], bool) -> io::Result<()>, mut input: impl FnMut() -> io::Result<Option<Action>>) -> io::Result<bool> {
    let mut probe = Some(Probe::start()?);
    let mut report = None;
    let mut dirty = true;
    loop {
        if let Some(result) = probe.as_mut().map(Probe::take).transpose()?.flatten() {
            if report.is_none() && direct(&result) {
                return Ok(true);
            }
            probe = None;
            report = Some(result);
            dirty = true;
        }
        if dirty && let Some(report) = &report {
            show(report, probe.is_some())?;
            dirty = false;
        }
        match input()? {
            Some(Action::Exit) => return Ok(false),
            Some(action) if probe.is_none() && report.as_ref().is_some_and(|r| r.iter().filter_map(Route::start).any(|(_, go)| go == action)) => {
                return Ok(true);
            }
            Some(Action::Recheck) if probe.is_none() => {
                probe = Some(Probe::start()?);
                dirty = true;
            }
            Some(Action::Redraw) => dirty = true,
            _ => {}
        }
    }
}

pub(super) fn run(session: Option<&mut Session<Msg>>) -> io::Result<bool> {
    if let Some(session) = session {
        return tern(session);
    }
    let mut term = ratatui::try_init()?;
    let result = choose(
        |routes, checking| {
            term.draw(|f| {
                let mut lines = vec![Line::styled(TITLE, Style::default().add_modifier(Modifier::BOLD)), INTRO.into(), "".into()];
                lines.extend(routes.iter().map(|route| Line::from(format!("{}: {}", route.title(), route.status()))));
                lines.push("".into());
                if checking {
                    lines.push("Checking…".into());
                } else {
                    lines.extend(routes.iter().filter_map(Route::start).map(|(label, _)| format!("Enter  {label}").into()));
                }
                lines.push("R  Recheck    Esc  Exit".into());
                f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), f.area().inner(ratatui::layout::Margin::new(2, 1)));
            })?;
            Ok(())
        },
        || {
            if !event::poll(TICK)? {
                return Ok(None);
            }
            let key = match event::read()? {
                Event::Key(key) => key,
                Event::Resize(..) => return Ok(Some(Action::Redraw)),
                _ => return Ok(None),
            };
            if key.kind == KeyEventKind::Release {
                return Ok(None);
            }
            Ok(match key.code {
                KeyCode::Esc => Some(Action::Exit),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Exit),
                KeyCode::Char('r' | 'R') => Some(Action::Recheck),
                KeyCode::Enter => Some(Action::Claude),
                _ => None,
            })
        },
    );
    let restored = ratatui::try_restore();
    result.and_then(|start| restored.map(|()| start))
}

fn tern(session: &mut Session<Msg>) -> io::Result<bool> {
    let session = std::cell::RefCell::new(session);
    let surface = std::cell::Cell::new(None);
    let result = choose(
        |routes, checking| {
            let mut session = session.borrow_mut();
            let sf = match surface.get() {
                Some(sf) => sf,
                None => {
                    let sf = session.open(SurfaceOptions::inline().title(TITLE)).map_err(io::Error::other)?;
                    surface.set(Some(sf));
                    sf
                }
            };
            let mut body = ui::col().key("setup").child(ui::text(TITLE).key("title")).child(ui::text(INTRO).key("intro"));
            for (i, route) in routes.iter().enumerate() {
                body = body.child(ui::text(format!("{}: {}", route.title(), route.status())).key(format!("choice-{i}")));
            }
            if checking {
                body = body.child(ui::text("Checking…").key("checking"));
            }
            let mut buttons = ui::row().key("actions");
            if !checking {
                for (i, (label, action)) in routes.iter().filter_map(Route::start).enumerate() {
                    buttons = buttons.child(ui::button(label).key(format!("start-{i}")).keys(["enter"]).on_click(Msg::Setup(action)));
                }
                buttons = buttons.child(ui::button("Recheck").key("recheck").keys(["r"]).on_click(Msg::Setup(Action::Recheck)));
            }
            buttons = buttons.child(ui::button("Exit").key("exit").keys(["escape"]).on_click(Msg::Setup(Action::Exit)));
            session.render(sf, ui::View::new().main(body.child(buttons))).map_err(io::Error::other)
        },
        || match session.borrow_mut().next(Some(TICK)) {
            Ok(Some(Input::Msg(Msg::Setup(action), _))) => Ok(Some(action)),
            Ok(Some(Input::Key(key))) if key.name == "escape" || (key.ctrl && key.name == "c") => Ok(Some(Action::Exit)),
            Ok(_) => Ok(None),
            Err(tern_sdk::Error::InputClosed) => Ok(Some(Action::Exit)),
            Err(e) => Err(io::Error::other(e)),
        },
    );
    if let Some(sf) = surface.get() {
        let closed = session.into_inner().close_surface(sf, false).map_err(io::Error::other);
        return result.and_then(|start| closed.map(|()| start));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_claude_ready_starts_without_choices() {
        for (claude, provider, starts) in [
            (ClaudeStatus::Ready, Some(false), true),
            (ClaudeStatus::Ready, Some(true), false),
            (ClaudeStatus::Ready, None, false),
            (ClaudeStatus::SignInRequired, Some(true), false),
            (ClaudeStatus::Missing, Some(false), false),
            (ClaudeStatus::Unknown, Some(false), false),
            (ClaudeStatus::Unknown, None, false),
        ] {
            assert_eq!(direct(&[Route::Claude(claude), Route::Provider(Provider::Codex, provider)]), starts);
        }
    }
}
