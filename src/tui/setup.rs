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
use std::io::{self, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use tern_sdk::{Input, Session, SurfaceOptions, ui};

use super::signin;
use super::tsp::Msg;
use crate::doctor::{ClaudeStatus, probe_claude};
use crate::harness::login::{Model, Provider};

const TICK: Duration = Duration::from_millis(50);
const TITLE: &str = "Set up collab";
const INTRO: &str = "Choose how to start your first group.";

#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Recheck,
    Redraw,
    Claude,
    Provider(Provider),
    Retry,
    Back,
    Move(bool),
    Pick(usize),
    Confirm,
    SignIn(signin::Action),
    Exit,
}

pub(super) enum Start {
    Exit,
    Claude,
    OpenAi(String),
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
            Self::Provider(_, Some(false)) => "Sign-in required".into(),
            Self::Provider(_, None) => "Could not verify status".into(),
        }
    }

    fn start(&self) -> Option<(&'static str, Action)> {
        match self {
            Self::Claude(ClaudeStatus::Ready) => Some(("Start with Claude Code", Action::Claude)),
            Self::Provider(p, _) => Some((p.button(), Action::Provider(*p))),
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

struct Fetch {
    stop: Arc<AtomicBool>,
    result: std::sync::mpsc::Receiver<Result<Arc<[Model]>, String>>,
}

impl Fetch {
    fn start(provider: Provider) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&stop);
        let (send, result) = std::sync::mpsc::channel();
        thread::Builder::new().name("setup-models".into()).spawn(move || {
            let _ = send.send(provider.refresh_models(&cancel));
        })?;
        Ok(Self { stop, result })
    }
}

impl Drop for Fetch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

enum Step {
    Routes,
    SignIn(signin::Window),
    Loading(Provider, Fetch),
    Models(Arc<[Model]>, usize),
    Error(Retry, String),
}

enum Retry {
    SignIn(Provider),
    Models(Provider),
}

impl Retry {
    fn start(&self) -> Step {
        match *self {
            Self::SignIn(p) => Step::SignIn(signin::Window::first_member(p)),
            Self::Models(p) => load(p),
        }
    }
}

#[derive(Default)]
struct SignInFrame(Option<(u64, Option<u64>)>);

impl SignInFrame {
    fn poll(&mut self, step: &mut Step) -> (bool, Option<(Provider, bool)>) {
        let Step::SignIn(window) = step else {
            self.0 = None;
            return (false, None);
        };
        let provider = window.provider;
        match window.poll() {
            Some(Ok(_)) => (true, Some((provider, window.using_api_key()))),
            Some(Err(error)) => {
                *step = Step::Error(Retry::SignIn(provider), error);
                (true, None)
            }
            None => {
                let key = window.frame_key();
                (self.0.replace(key) != Some(key), None)
            }
        }
    }
}

fn kept_models(provider: Provider, models: Arc<[Model]>) -> Step {
    if models.is_empty() {
        return Step::Error(Retry::Models(provider), "No models are available. Retry to check again.".into());
    }
    // the plan's default first (fable #11023)
    let at = provider.default_of(&models).and_then(|d| models.iter().position(|m| m == d)).unwrap_or(0);
    Step::Models(models, at)
}

/// The front ends share readiness, actions, and the decision to start.
/// Keep a known-good Claude-only launch on the previous screen path.
fn choose(mut show: impl FnMut(&[Route], bool, &Step) -> io::Result<()>, mut input: impl FnMut(&mut Step) -> io::Result<Option<Action>>) -> io::Result<Start> {
    let mut probe = Some(Probe::start()?);
    let mut report = None;
    let mut dirty = true;
    let mut step = Step::Routes;
    let mut sign_in_frame = SignInFrame::default();
    loop {
        if let Some(result) = probe.as_mut().map(Probe::take).transpose()?.flatten() {
            if report.is_none() && direct(&result) {
                return Ok(Start::Claude);
            }
            if report.is_none()
                && !result.iter().any(|r| matches!(r, Route::Claude(ClaudeStatus::Ready)))
                && let Some(p) = result.iter().find_map(|r| match r {
                    Route::Provider(p, Some(true)) => Some(*p),
                    _ => None,
                })
            {
                step = kept_models(p, p.models());
            }
            probe = None;
            report = Some(result);
            dirty = true;
        }
        let (changed, signed_in) = sign_in_frame.poll(&mut step);
        dirty |= changed;
        if let Some((p, api_key)) = signed_in {
            if let Some(routes) = &mut report {
                for route in routes {
                    if let Route::Provider(provider, ready) = route
                        && *provider == p
                    {
                        *ready = Some(true);
                    }
                }
            }
            step = if api_key { api_models(p) } else { load(p) };
        }
        if let Step::Loading(p, fetch) = &step {
            let result = match fetch.result.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("The model check stopped.".into())),
            };
            if let Some(result) = result {
                step = result.map_or_else(|error| Step::Error(Retry::Models(*p), error), |models| kept_models(*p, models));
                dirty = true;
            }
        }
        if dirty && let Some(report) = &report {
            show(report, probe.is_some(), &step)?;
            dirty = false;
        }
        let Some(action) = input(&mut step)? else { continue };
        dirty = true;
        match (action, &mut step) {
            (Action::Exit, _) | (Action::Back, Step::Routes) => return Ok(Start::Exit),
            (Action::Back | Action::SignIn(signin::Action::Cancel), _) => step = Step::Routes,
            (Action::Claude, Step::Routes)
                if probe.is_none() && report.as_ref().is_some_and(|r| r.iter().any(|r| matches!(r, Route::Claude(ClaudeStatus::Ready)))) =>
            {
                return Ok(Start::Claude);
            }
            (Action::Provider(provider), Step::Routes) if probe.is_none() => {
                let ready = report.as_ref().is_some_and(|routes| routes.iter().any(|r| matches!(r, Route::Provider(p, Some(true)) if *p == provider)));
                step = if ready { kept_models(provider, provider.models()) } else { Step::SignIn(signin::Window::first_member(provider)) };
            }
            (Action::Recheck, Step::Routes) if probe.is_none() => {
                probe = Some(Probe::start()?);
            }
            (Action::Retry, Step::Error(retry, _)) => step = retry.start(),
            (Action::Move(down), Step::Models(models, i)) => {
                *i = if down { i.saturating_add(1).min(models.len() - 1) } else { i.saturating_sub(1) };
            }
            (Action::Pick(n), Step::Models(models, i)) if n < models.len() => *i = n,
            (Action::Confirm, Step::Models(models, i)) => {
                return Ok(Start::OpenAi(format!("{}{}", crate::harness::openai::member::FEATURES.prefix, models[*i].slug)));
            }
            _ => {}
        }
    }
}

fn api_models(provider: Provider) -> Step {
    use crate::harness::openai::{api_key, models};
    let catalog = crate::paths::collab_home().map_err(|_| "Collab cannot find its credential files.".to_owned()).and_then(|home| api_key::Saved::read(&home));
    let saved = match catalog {
        Ok(saved) => saved,
        Err(error) => return Step::Error(Retry::SignIn(provider), error),
    };
    let ids = if std::env::var_os(api_key::ENV).is_some() { None } else { saved.as_ref().and_then(|saved| saved.models.as_deref()) };
    let available: Arc<[Model]> = models::api_models(ids)
        .into_iter()
        .enumerate()
        .map(|(index, model)| Model {
            slug: model.slug.to_owned(),
            display_name: if model.window.is_none() { format!("{} (unknown context window)", model.slug) } else { model.slug.to_owned() },
            window: model.window,
            priority: i32::try_from(index).ok(),
        })
        .collect();
    if available.is_empty() { Step::Error(Retry::SignIn(provider), "The API key listed no OpenAI models.".into()) } else { Step::Models(available, 0) }
}

fn load(p: Provider) -> Step {
    Fetch::start(p).map_or_else(|e| Step::Error(Retry::Models(p), format!("Could not start the model check: {e}")), |fetch| Step::Loading(p, fetch))
}

pub(super) fn run(session: Option<&mut Session<Msg>>) -> io::Result<Start> {
    if let Some(session) = session {
        return tern(session);
    }
    let mut term = ratatui::try_init()?;
    let mut out = io::stdout();
    let _ = crossterm::execute!(out, event::EnableBracketedPaste, event::EnableMouseCapture);
    let hits = std::cell::RefCell::new(Vec::new());
    let result = choose(
        |routes, checking, step| {
            term.draw(|f| {
                let mut lines = vec![Line::styled(TITLE, Style::default().add_modifier(Modifier::BOLD)), INTRO.into(), "".into()];
                match step {
                    Step::Routes | Step::SignIn(_) => {
                        lines.extend(routes.iter().map(|route| Line::from(format!("{}: {}", route.title(), route.status()))));
                        lines.push("".into());
                        if checking {
                            lines.push("Checking…".into());
                        } else {
                            lines.extend(routes.iter().filter_map(Route::start).map(|(label, action)| {
                                let key = if matches!(action, Action::Claude) { "C" } else { "Enter" };
                                format!("{key}  {label}").into()
                            }));
                        }
                        lines.push("R  Recheck    Esc  Exit".into());
                    }
                    Step::Loading(..) => lines.extend(["Checking models…".into(), "Esc  Back".into()]),
                    Step::Error(_, error) => lines.extend([error.as_str().into(), "R  Retry    Esc  Back".into()]),
                    Step::Models(models, i) => lines.extend([
                        "Choose a model for your first member.".into(),
                        format!("{} ({}/{})", models[*i].display_name, *i + 1, models.len()).into(),
                        "↑↓  Change model    Enter  Start    Esc  Back".into(),
                    ]),
                }
                f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), f.area().inner(ratatui::layout::Margin::new(2, 1)));
                hits.borrow_mut().clear();
                if let Step::SignIn(window) = step {
                    window.terminal(&[], f, |area, action| hits.borrow_mut().push((area, action)));
                }
            })?;
            Ok(())
        },
        |step| {
            if !event::poll(TICK)? {
                return Ok(None);
            }
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => Ok(key_action(step, key, copy_terminal)),
                Event::Paste(text) => {
                    if let Step::SignIn(window) = step {
                        window.paste(text);
                    }
                    Ok(None)
                }
                Event::Mouse(m) if m.kind == event::MouseEventKind::Down(event::MouseButton::Left) => {
                    let action = hits.borrow().iter().find(|(area, _)| area.contains(ratatui::layout::Position::new(m.column, m.row))).map(|(_, a)| *a);
                    Ok(action.and_then(|a| sign_in_action(step, a, copy_terminal)))
                }
                Event::Resize(..) => Ok(Some(Action::Redraw)),
                _ => Ok(None),
            }
        },
    );
    let _ = crossterm::execute!(out, event::DisableBracketedPaste, event::DisableMouseCapture);
    let restored = ratatui::try_restore();
    result.and_then(|start| restored.map(|()| start))
}

fn copy_terminal(osc: &str) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(osc.as_bytes()).and_then(|()| out.flush());
}

fn sign_in_action(step: &mut Step, action: signin::Action, copy: impl FnOnce(&str)) -> Option<Action> {
    let Step::SignIn(window) = step else { return None };
    if matches!(action, signin::Action::Cancel) {
        return Some(Action::Back);
    }
    if let Some(url) = window.act(action) {
        copy(&super::tsp::osc52(url));
    }
    None
}

fn key_action(step: &mut Step, key: event::KeyEvent, copy: impl FnOnce(&str)) -> Option<Action> {
    if let Step::SignIn(window) = step {
        return window.key(key).and_then(|action| sign_in_action(step, action, copy));
    }
    match key.code {
        KeyCode::Esc => Some(Action::Back),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Exit),
        KeyCode::Char('c' | 'C') if matches!(step, Step::Routes) => Some(Action::Claude),
        KeyCode::Char('r' | 'R') => Some(if matches!(step, Step::Error(..)) { Action::Retry } else { Action::Recheck }),
        KeyCode::Enter if matches!(step, Step::Routes) => Provider::ALL.first().copied().map(Action::Provider),
        KeyCode::Enter => Some(Action::Confirm),
        KeyCode::Up => Some(Action::Move(false)),
        KeyCode::Down => Some(Action::Move(true)),
        _ => None,
    }
}

fn tern(session: &mut Session<Msg>) -> io::Result<Start> {
    let session = std::cell::RefCell::new(session);
    let surface = std::cell::Cell::new(None);
    let result = choose(
        |routes, checking, step| {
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
            let mut buttons = ui::row().key("actions");
            match step {
                Step::Routes | Step::SignIn(_) => {
                    for (i, route) in routes.iter().enumerate() {
                        body = body.child(ui::text(format!("{}: {}", route.title(), route.status())).key(format!("choice-{i}")));
                    }
                    if checking {
                        body = body.child(ui::text("Checking…").key("checking"));
                    } else {
                        for (i, (label, action)) in routes.iter().filter_map(Route::start).enumerate() {
                            buttons = buttons.child(ui::button(label).key(format!("start-{i}")).on_click(Msg::Setup(action)));
                        }
                        buttons = buttons.child(ui::button("Recheck").key("recheck").on_click(Msg::Setup(Action::Recheck)));
                    }
                }
                Step::Loading(..) => body = body.child(ui::text("Checking models…").key("loading")),
                Step::Error(_, error) => {
                    body = body.child(ui::text(error.as_str()).key("error"));
                    buttons = buttons.child(ui::button("Retry").key("retry").on_click(Msg::Setup(Action::Retry)));
                }
                Step::Models(models, i) => {
                    body = body.child(ui::text("Choose a model for your first member.").key("choose-model"));
                    for (n, model) in models.iter().enumerate() {
                        let label = if n == *i { format!("✓ {}", model.display_name) } else { model.display_name.clone() };
                        body = body.child(ui::button(label).key(format!("model-{n}")).on_click(Msg::Setup(Action::Pick(n))));
                    }
                    buttons = buttons.child(ui::button("Start").key("start").on_click(Msg::Setup(Action::Confirm)));
                }
            }
            let label = if matches!(step, Step::Routes) { "Exit" } else { "Back" };
            buttons = buttons.child(ui::button(label).key("back").on_click(Msg::Setup(Action::Back)));
            let mut view = ui::View::new().main(body.child(buttons));
            if let Step::SignIn(window) = step {
                view = view.layer(window.tern(&[], |action| Msg::Setup(Action::SignIn(action))));
            }
            session.render(sf, view).map_err(io::Error::other)
        },
        |step| {
            let mut session = session.borrow_mut();
            let input = session.next(Some(TICK));
            let copy = |osc: &str| {
                let _ = session.write_raw(osc.as_bytes());
            };
            match input {
                Ok(Some(Input::Msg(Msg::Setup(Action::SignIn(action)), _))) => Ok(sign_in_action(step, action, copy)),
                Ok(Some(Input::Msg(Msg::Setup(action), _))) => Ok(Some(action)),
                Ok(Some(Input::Key(key))) if key.name == "paste" => {
                    if let Step::SignIn(window) = step {
                        window.paste(key.text.unwrap_or_default());
                    }
                    Ok(None)
                }
                Ok(Some(Input::Key(key))) => Ok(super::tsp::key_event(&key).and_then(|key| key_action(step, key, copy))),
                Ok(_) => Ok(None),
                Err(tern_sdk::Error::InputClosed) => Ok(Some(Action::Exit)),
                Err(e) => Err(io::Error::other(e)),
            }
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
    fn timed_out_sign_in_retries_sign_in_not_models() {
        let provider = Provider::Codex;
        let mut window = signin::Window::first_member(provider);
        window.expire();
        let mut step = Step::SignIn(window);
        let mut frame = SignInFrame::default();
        // Only a successful poll returns a provider to the model loader.
        assert_eq!(frame.poll(&mut step), (true, None));
        let Step::Error(retry, message) = &step else { panic!("expected sign-in timeout") };
        assert_eq!(message, "Sign-in timed out.");
        step = retry.start();
        assert!(matches!(step, Step::SignIn(_)));
        assert_eq!(frame.poll(&mut step), (true, None));
    }

    #[test]
    fn idle_sign_in_does_not_request_another_frame() {
        let mut step = Step::SignIn(signin::Window::first_member(Provider::Codex));
        let mut frame = SignInFrame::default();
        assert_eq!(frame.poll(&mut step), (true, None));
        for _ in 0..200 {
            assert_eq!(frame.poll(&mut step), (false, None));
        }
        let Step::SignIn(window) = &mut step else { panic!("expected sign-in window") };
        window.expire();
        assert_eq!(frame.poll(&mut step), (true, None));
    }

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
