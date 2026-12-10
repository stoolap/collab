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
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget, Wrap};
use tern_sdk::{Input, Session, SurfaceOptions, ui};

use super::signin;
use super::tsp::Msg;
use crate::cli::doctor::{ClaudeStatus, probe_claude};
use crate::harness::sign_in::Model;
use crate::harness::{
    Kind,
    antigravity::INSTALL_URL as AGY_INSTALL_URL,
    provider::{Access, Provider},
};

const TICK: Duration = Duration::from_millis(50);
const TITLE: &str = "Set up collab";
/// Under the routes: the choice is not final.
const MIXED: &str = "Mix platforms in one group with /model.";
const AGY_WINDOWS: &str = "Unavailable on Windows: hook directory protection is not ready.";

pub(super) fn antigravity_login_help() -> String {
    if cfg!(windows) {
        format!("Antigravity: {AGY_WINDOWS}")
    } else {
        format!("Antigravity: install agy if needed ({AGY_INSTALL_URL}). Run `agy login` in a terminal, then use `/model` to select a Google model.")
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Recheck,
    Redraw,
    Claude,
    Antigravity,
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
    Model(String),
}

enum Route {
    Antigravity(AgyStatus),
    Claude(ClaudeStatus),
    Provider(Provider, Access),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgyStatus {
    Ready,
    Missing,
    SignInRequired,
    Unavailable,
    Unknown,
}

impl AgyStatus {
    fn check(stop: &AtomicBool) -> Self {
        if cfg!(windows) {
            return Self::Unavailable;
        }
        match Kind::Antigravity.external_sign_in(stop) {
            Some(Ok(true)) => Self::Ready,
            Some(Ok(false)) => Self::SignInRequired,
            Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => Self::Missing,
            _ => Self::Unknown,
        }
    }
}

impl Access {
    fn start(&self, provider: Provider) -> Step {
        match self {
            Self::Plan => kept_models(Catalog::Provider(provider), provider.models()),
            Self::Api(ids) => api_models(provider, ids.as_deref()),
            Self::Missing | Self::Unavailable => Step::SignIn(signin::Window::first_member(provider)),
        }
    }
}

impl Route {
    fn title(&self) -> &str {
        match self {
            Self::Antigravity(_) => "Antigravity",
            Self::Claude(_) => "Claude Code",
            Self::Provider(_, _) => "OpenAI",
        }
    }

    fn status(&self) -> Cow<'static, str> {
        match self {
            Self::Antigravity(AgyStatus::Ready) => "Ready".into(),
            Self::Antigravity(AgyStatus::Missing) => format!("Not installed. See {AGY_INSTALL_URL}").into(),
            Self::Antigravity(AgyStatus::SignInRequired) => "Run agy login in a terminal, then recheck.".into(),
            Self::Antigravity(AgyStatus::Unavailable) => AGY_WINDOWS.into(),
            Self::Antigravity(AgyStatus::Unknown) => "Could not verify status. Run agy login --status, then recheck.".into(),
            Self::Claude(ClaudeStatus::Ready) => "Ready".into(),
            Self::Claude(ClaudeStatus::Missing) => "Not installed. See https://code.claude.com/docs/en/setup".into(),
            Self::Claude(ClaudeStatus::SignInRequired) => "Sign in to Claude Code, then recheck.".into(),
            Self::Claude(ClaudeStatus::Unknown) => "Could not verify status. Open Claude Code, then recheck.".into(),
            // a ready route reads as Claude Code's: "Ready" first
            Self::Provider(_, Access::Plan) => "Ready, ChatGPT plan".into(),
            Self::Provider(_, Access::Api(_)) => "Ready, API key. OpenAI bills API use separately.".into(),
            Self::Provider(_, Access::Missing) => "Sign in with ChatGPT or use an API key".into(),
            Self::Provider(_, Access::Unavailable) => "The OpenAI credential cannot be used".into(),
        }
    }

    /// The route's key, label and action, when it can start. None is the
    /// default: Enter rechecks.
    fn start(&self) -> Option<(char, &'static str, Action)> {
        match self {
            Self::Antigravity(AgyStatus::Ready) => Some(('A', "Start with Antigravity", Action::Antigravity)),
            Self::Claude(ClaudeStatus::Ready) => Some(('C', "Start with Claude Code", Action::Claude)),
            Self::Provider(p, _) => Some(('O', "Start with OpenAI", Action::Provider(*p))),
            _ => None,
        }
    }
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
            let mut routes = vec![Route::Antigravity(AgyStatus::check(&check))];
            if !check.load(Ordering::Relaxed) {
                routes.push(Route::Claude(probe_claude(&check)));
            }
            if !check.load(Ordering::Relaxed) {
                routes.push(Route::Provider(Provider::Codex, Provider::Codex.access()));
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
    fn start(catalog: Catalog) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&stop);
        let (send, result) = std::sync::mpsc::channel();
        thread::Builder::new().name("setup-models".into()).spawn(move || {
            let _ = send.send(catalog.refresh(&cancel));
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
    Loading(Catalog, Fetch),
    Models(Catalog, Arc<[Model]>, usize),
    Error(Retry, String),
}

enum Retry {
    SignIn(Provider),
    Models(Catalog),
}

#[derive(Clone, Copy)]
enum Catalog {
    Antigravity,
    Provider(Provider),
}

impl Catalog {
    fn refresh(self, stop: &AtomicBool) -> Result<Arc<[Model]>, String> {
        match self {
            Self::Provider(p) => p.refresh_models(stop),
            Self::Antigravity => Kind::Antigravity
                .external_models(stop)
                .and_then(Result::ok)
                .map(|models| models.into_iter().map(|slug| Model { display_name: slug.clone(), slug, window: None, priority: None }).collect())
                .ok_or_else(|| "Could not list Antigravity models with agy.".into()),
        }
    }

    fn member_model(self, slug: &str) -> String {
        match self {
            Self::Antigravity => slug.to_owned(),
            Self::Provider(p) => p.member_model(slug),
        }
    }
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

fn kept_models(catalog: Catalog, models: Arc<[Model]>) -> Step {
    if models.is_empty() {
        return Step::Error(Retry::Models(catalog), "No models are available. Retry to check again.".into());
    }
    // the plan's default first
    let at = match catalog {
        Catalog::Antigravity => 0,
        Catalog::Provider(p) => p.default_of(&models).and_then(|d| models.iter().position(|m| m == d)).unwrap_or(0),
    };
    Step::Models(catalog, models, at)
}

/// The front ends share readiness, actions, and the decision to start.
fn choose(mut show: impl FnMut(&[Route], bool, &Step) -> io::Result<()>, mut input: impl FnMut(&mut Step) -> io::Result<Option<Action>>) -> io::Result<Start> {
    let mut probe = Some(Probe::start()?);
    let mut report = None;
    let mut dirty = true;
    let mut step = Step::Routes;
    let mut sign_in_frame = SignInFrame::default();
    loop {
        if let Some(result) = probe.as_mut().map(Probe::take).transpose()?.flatten() {
            probe = None;
            report = Some(result);
            dirty = true;
        }
        let (changed, signed_in) = sign_in_frame.poll(&mut step);
        dirty |= changed;
        if let Some((p, api_key)) = signed_in {
            let openai = p.access();
            // Saving a key does not displace an existing ChatGPT login.
            step = if api_key { openai.start(p) } else { load(Catalog::Provider(p)) };
            if let Some(routes) = &mut report
                && let Some(Route::Provider(_, previous)) = routes.iter_mut().find(|route| matches!(route, Route::Provider(provider, _) if *provider == p))
            {
                *previous = openai;
            }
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
                if let Some(openai) = report.iter().flatten().find_map(|route| match route {
                    Route::Provider(p, openai) if *p == provider => Some(openai),
                    _ => None,
                }) {
                    step = openai.start(provider);
                }
            }
            (Action::Antigravity, Step::Routes)
                if probe.is_none() && report.as_ref().is_some_and(|r| r.iter().any(|r| matches!(r, Route::Antigravity(AgyStatus::Ready)))) =>
            {
                step = load(Catalog::Antigravity);
            }
            (Action::Recheck, Step::Routes) if probe.is_none() => {
                probe = Some(Probe::start()?);
            }
            (Action::Retry, Step::Error(retry, _)) => step = retry.start(),
            (Action::Move(down), Step::Models(_, models, i)) => {
                *i = if down { i.saturating_add(1).min(models.len() - 1) } else { i.saturating_sub(1) };
            }
            (Action::Pick(n), Step::Models(_, models, i)) if n < models.len() => *i = n,
            (Action::Confirm, Step::Models(catalog, models, i)) => {
                return Ok(Start::Model(catalog.member_model(&models[*i].slug)));
            }
            _ => {}
        }
    }
}

fn api_models(provider: Provider, ids: Option<&[String]>) -> Step {
    let available: Arc<[Model]> = provider
        .api_models(ids)
        .into_iter()
        .enumerate()
        .map(|(index, model)| Model {
            slug: model.slug.to_owned(),
            display_name: if model.window.is_none() { format!("{} (unknown context window)", model.slug) } else { model.slug.to_owned() },
            window: model.window,
            priority: i32::try_from(index).ok(),
        })
        .collect();
    if available.is_empty() {
        Step::Error(Retry::SignIn(provider), "The API key listed no OpenAI models.".into())
    } else {
        Step::Models(Catalog::Provider(provider), available, 0)
    }
}

fn load(p: Catalog) -> Step {
    Fetch::start(p).map_or_else(|e| Step::Error(Retry::Models(p), format!("Could not start the model check: {e}")), |fetch| Step::Loading(p, fetch))
}

fn terminal_body(routes: &[Route], checking: bool, step: &Step, area: Rect) -> impl Widget {
    let roomy = area.height > 26;
    let mut lines = Vec::new();
    if roomy {
        lines.push(Line::styled(TITLE, Style::default().add_modifier(Modifier::BOLD)).centered());
    }
    match step {
        Step::Routes => {
            lines.extend(routes.iter().map(|route| Line::from(format!("{}: {}", route.title(), route.status()))));
            if roomy {
                lines.push(Line::default());
            }
            let mut keys =
                Line::from(vec![Span::styled("(R) Recheck", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)), Span::raw("    Esc  Exit")])
                    .centered();
            let width = usize::from(brand_column(area, BRAND_WIDTH).width);
            if checking {
                lines.push("Checking…".into());
            } else {
                let mut row = Line::default().centered();
                let mut choices = routes.iter().filter_map(Route::start).peekable();
                if let Some((key, label, _)) = choices.next() {
                    let first = Span::raw(format!("({key}) {label}"));
                    if choices.peek().is_none() && first.width() + 4 + keys.width() <= width {
                        keys.spans.splice(..0, [first, Span::raw("    ")]);
                    } else {
                        row.push_span(first);
                    }
                }
                for (key, label, _) in choices {
                    let item = Span::raw(format!("({key}) {label}"));
                    if row.width() + 4 + item.width() > width {
                        lines.push(row);
                        row = Line::default().centered();
                    }
                    if !row.spans.is_empty() {
                        row.push_span("    ");
                    }
                    row.push_span(item);
                }
                if !row.spans.is_empty() {
                    lines.push(row);
                }
            }
            // the default, what Enter does
            lines.push(keys);
            lines.push(Line::styled(MIXED, Style::default().add_modifier(Modifier::DIM)));
        }
        Step::SignIn(_) => {}
        Step::Loading(..) => lines.extend(["Checking models…".into(), Line::from("Esc  Back").centered()]),
        Step::Error(_, error) => lines.extend([error.clone().into(), Line::from("(R) Retry    Esc  Back").centered()]),
        Step::Models(_, models, i) => lines.extend([
            "Choose a model for your first member.".into(),
            format!("{} ({}/{})", models[*i].display_name, *i + 1, models.len()).into(),
            Line::from("↑↓  Change model    Enter  Start    Esc  Back").centered(),
        ]),
    }
    branded(lines)
}

/// The largest text column under the centered brand.
pub(super) const BRAND_WIDTH: u16 = 60;

pub(super) fn brand_column(screen: Rect, preferred: u16) -> Rect {
    let area = screen.inner(Margin::new(2, 0));
    let width = area.width.min(BRAND_WIDTH).min(preferred);
    Rect { x: area.x + (area.width - width) / 2, width, ..area }
}

pub(super) fn branded(lines: Vec<Line<'static>>) -> impl Widget {
    branded_mark(lines, super::close_screen::Dissolve::ALL, None)
}

pub(super) fn branded_mark(lines: Vec<Line<'static>>, lit: u32, stable_width: Option<u16>) -> impl Widget {
    Brand { lines, lit, stable_width }
}

struct Brand {
    lines: Vec<Line<'static>>,
    lit: u32,
    stable_width: Option<u16>,
}

impl Widget for Brand {
    fn render(self, screen: Rect, buf: &mut Buffer) {
        let centered = |line: &Line<'_>| line.alignment == Some(Alignment::Center);
        let wide = brand_column(screen, BRAND_WIDTH);
        if wide.width == 0 || wide.height == 0 {
            return;
        }
        let preferred = self.stable_width.unwrap_or_else(|| {
            let text = self.lines.iter().filter(|line| !centered(line)).map(Line::width).max().unwrap_or(0);
            // A centered first line is the title, not a control.
            let max = usize::from(wide.width);
            let controls = self
                .lines
                .iter()
                .skip(1)
                .filter(|line| centered(line))
                .map(|line| {
                    let cells = line.width();
                    if cells <= max {
                        cells
                    } else {
                        super::render::wrap(&line.to_string(), max).iter().map(|row| Span::raw(row.trim()).width()).max().unwrap_or(max)
                    }
                })
                .max()
                .unwrap_or(text);
            text.min(controls).clamp(1, usize::from(BRAND_WIDTH)) as u16
        });
        let text = brand_column(screen, preferred);
        let mut sections = Vec::new();
        let mut rows = 0;
        let mut lines = self.lines.into_iter().peekable();
        while let Some(first) = lines.next() {
            let is_centered = centered(&first);
            let area = if is_centered { wide } else { text };
            let mut group = vec![first];
            while let Some(line) = lines.next_if(|line| centered(line) == is_centered) {
                group.push(line);
            }
            let paragraph = Paragraph::new(group).wrap(Wrap { trim: true });
            let height = paragraph.line_count(area.width).min(usize::from(area.height)) as u16;
            rows += usize::from(height);
            sections.push((paragraph, Rect { height, ..area }));
        }
        let room = usize::from(wide.height).saturating_sub(rows + 5);
        let mark = super::logo_mask(self.lit, wide.height < 28 || room < 14);
        let brand = super::render::brand_mark(mark, room);
        let gap = usize::from(rows + brand.len() < usize::from(wide.height));
        let padding = usize::from(wide.height).saturating_sub(rows + brand.len() + gap) / 2;
        let y = wide.y + padding as u16;
        let mark_height = brand.len() as u16;
        Paragraph::new(brand).alignment(Alignment::Center).render(Rect { y, height: mark_height.min(wide.height), ..wide }, buf);
        let mut y = y.saturating_add(mark_height + gap as u16);
        for (paragraph, mut area) in sections {
            area.y = y;
            area.height = area.height.min(wide.bottom().saturating_sub(y));
            paragraph.render(area, buf);
            y += area.height;
        }
    }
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
                hits.borrow_mut().clear();
                if let Step::SignIn(window) = step {
                    window.terminal(&[], f, |area, action| hits.borrow_mut().push((area, action)));
                } else {
                    f.render_widget(terminal_body(routes, checking, step, f.area()), f.area());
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
        KeyCode::Char('a' | 'A') if matches!(step, Step::Routes) => Some(Action::Antigravity),
        KeyCode::Char('c' | 'C') if matches!(step, Step::Routes) => Some(Action::Claude),
        KeyCode::Char('o' | 'O') if matches!(step, Step::Routes) => Provider::ALL.first().copied().map(Action::Provider),
        KeyCode::Char('r' | 'R') => Some(if matches!(step, Step::Error(..)) { Action::Retry } else { Action::Recheck }),
        KeyCode::Enter if matches!(step, Step::Routes) => Some(Action::Recheck),
        KeyCode::Enter => Some(Action::Confirm),
        KeyCode::Up => Some(Action::Move(false)),
        KeyCode::Down => Some(Action::Move(true)),
        _ => None,
    }
}

const ESC: event::KeyEvent = event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
const ENTER: event::KeyEvent = event::KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);

/// The key a letter in "(C) Start with Claude Code" names.
fn letter(c: char) -> event::KeyEvent {
    event::KeyEvent::new(KeyCode::Char(c.to_ascii_lowercase()), KeyModifiers::NONE)
}

fn tern(session: &mut Session<Msg>) -> io::Result<Start> {
    use super::tsp::{SHEET, brand, keyed, logo_blob};
    let logo = logo_blob(session);
    let session = std::cell::RefCell::new(session);
    let surface = std::cell::Cell::new(None);
    let result = choose(
        |routes, checking, step| {
            let mut session = session.borrow_mut();
            let sf = match surface.get() {
                Some(sf) => sf,
                None => {
                    // A screen fills the pane; an inline surface only grows to its content.
                    let sf = session.open(SurfaceOptions::screen().title(TITLE).role("omp.session")).map_err(io::Error::other)?;
                    surface.set(Some(sf));
                    session.stylesheet(sf, "collab", Some(SHEET)).map_err(io::Error::other)?;
                    sf
                }
            };
            let brand = brand(ui::col().key("brand").role("collab.setup.brand"), logo.as_ref());
            let body = 'step: {
                let mut body = ui::col().key("step").role("collab.setup.body").child(ui::text(TITLE).key("title").role("collab.setup.title"));
                let mut buttons = ui::row().key("actions").role("collab.setup.actions");
                match step {
                    Step::SignIn(window) => {
                        break 'step window
                            .tern_body(&[], |action| Msg::Setup(Action::SignIn(action)))
                            .role("collab.setup.signin")
                            .child(ui::button("Cancel").key("cancel").on_click(Msg::Setup(Action::SignIn(signin::Action::Cancel))));
                    }
                    Step::Routes => {
                        for (i, route) in routes.iter().enumerate() {
                            body = body.child(ui::text(format!("{}: {}", route.title(), route.status())).key(format!("choice-{i}")));
                        }
                        if checking {
                            body = body.child(ui::text("Checking…").key("checking"));
                        } else {
                            for (i, (key, label, action)) in routes.iter().filter_map(Route::start).enumerate() {
                                buttons = buttons.child(keyed(label, letter(key)).key(format!("start-{i}")).on_click(Msg::Setup(action)));
                            }
                            buttons = buttons
                                .child(keyed("Recheck", letter('R')).key("recheck").variant(ui::ButtonVariant::Primary).on_click(Msg::Setup(Action::Recheck)));
                        }
                    }
                    Step::Loading(..) => body = body.child(ui::text("Checking models…").key("loading")),
                    Step::Error(_, error) => {
                        body = body.child(ui::text(error.as_str()).key("error"));
                        buttons = buttons.child(keyed("Retry", letter('R')).key("retry").on_click(Msg::Setup(Action::Retry)));
                    }
                    Step::Models(_, models, i) => {
                        body = body.child(ui::text("Choose a model for your first member.").key("choose-model"));
                        for (n, model) in models.iter().enumerate() {
                            let label = if n == *i { format!("✓ {}", model.display_name) } else { model.display_name.clone() };
                            body = body.child(ui::button(label).key(format!("model-{n}")).on_click(Msg::Setup(Action::Pick(n))));
                        }
                        buttons = buttons.child(keyed("Start", ENTER).key("start").on_click(Msg::Setup(Action::Confirm)));
                    }
                }
                let label = if matches!(step, Step::Routes) { "Exit" } else { "Back" };
                let body = body.child(buttons.child(keyed(label, ESC).key("back").on_click(Msg::Setup(Action::Back))));
                if matches!(step, Step::Routes) { body.child(ui::text(MIXED).key("mixed").role("collab.setup.note")) } else { body }
            };
            // Tern flattens the main column. Keep the styled setup block inside it.
            let view = ui::View::new().main(ui::col().child(ui::col().key("setup").role("collab.setup").child(brand).child(body)));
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
    fn setup_fits_the_brand_status_and_keys_in_an_80_by_24_terminal() {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        for (agy, claude, installed, openai, ready) in [
            (AgyStatus::Missing, ClaudeStatus::Missing, "Claude Code: Not installed", Access::Missing, "Sign in with ChatGPT"),
            (AgyStatus::SignInRequired, ClaudeStatus::Missing, "Claude Code: Not installed", Access::Plan, "OpenAI: Ready, ChatGPT plan"),
            (AgyStatus::Unavailable, ClaudeStatus::Ready, "Claude Code: Ready", Access::Plan, "OpenAI: Ready, ChatGPT plan"),
            (AgyStatus::Ready, ClaudeStatus::Ready, "Claude Code: Ready", Access::Plan, "OpenAI: Ready, ChatGPT plan"),
        ] {
            let routes = [Route::Antigravity(agy), Route::Claude(claude), Route::Provider(Provider::Codex, openai)];
            let frame = terminal
                .draw(|f| {
                    f.render_widget(terminal_body(&routes, false, &Step::Routes, f.area()), f.area());
                })
                .unwrap();
            let rows: Vec<String> = frame.buffer.content.as_chunks::<80>().0.iter().map(|row| row.iter().map(|cell| cell.symbol()).collect()).collect();
            let version = concat!("v", env!("CARGO_PKG_VERSION"));
            let v = rows.iter().position(|row| row.trim() == version).unwrap();
            let keys = rows.iter().position(|row| row.contains("(R) Recheck    Esc  Exit")).unwrap();
            assert!(frame.buffer.content[..80 * v].iter().any(|cell| matches!(cell.fg, Color::Rgb(..))), "{rows:#?}");
            assert!(rows[v + 1..keys].iter().any(|row| row.contains(installed)));
            assert!(rows[v + 1..keys].iter().any(|row| row.contains(ready)));
            // All routes alike and in alphabetical order, none picked for the user.
            let named = |name: &str| rows.iter().position(|row| row.contains(&format!("{name}: "))).unwrap();
            assert!(named("Antigravity") < named("Claude Code"));
            assert!(named("Claude Code") < named("OpenAI"));
            assert_eq!(rows.iter().any(|row| row.contains("(A) Start with Antigravity")), agy == AgyStatus::Ready, "{rows:#?}");
            assert!(rows[v + 1..=keys].iter().any(|row| row.contains("(O) Start with OpenAI")));
            assert_eq!(rows.iter().any(|row| row.contains("(C) Start with Claude Code")), claude == ClaudeStatus::Ready, "{rows:#?}");
            let action_width = rows[v + 1..=keys].iter().filter(|r| r.contains("Start with") || r.contains("Recheck")).map(|r| r.trim().len()).max().unwrap();
            assert!(rows[v + 1..].iter().all(|r| r.trim().len() <= action_width), "{rows:#?}");
            // no route is the default: only Recheck, what Enter does, stands out
            let cyan: String = frame.buffer.content.iter().filter(|cell| cell.fg == Color::Cyan).map(|cell| cell.symbol()).collect();
            assert_eq!(cyan, "(R) Recheck");
            assert_eq!(rows[v].find(version), Some((80 - version.len()) / 2));
            let first = rows.iter().position(|row| !row.trim().is_empty()).unwrap();
            let last = rows.iter().rposition(|row| !row.trim().is_empty()).unwrap();
            assert_eq!(rows[keys + 1..=last].iter().map(|row| row.trim()).collect::<Vec<_>>().join(" "), MIXED, "{rows:#?}");
            assert!(first.abs_diff(23 - last) <= 1, "{rows:#?}");
        }
    }

    #[test]
    fn each_key_drawn_on_a_tern_button_does_what_the_button_does() {
        let routes = [Route::Antigravity(AgyStatus::Ready), Route::Claude(ClaudeStatus::Ready), Route::Provider(Provider::Codex, Access::Plan)];
        let catalog = Catalog::Provider(Provider::Codex);
        let error = || Step::Error(Retry::Models(catalog), "HTTP 403".into());
        let mut pairs: Vec<(Step, event::KeyEvent, Action)> = routes.iter().filter_map(Route::start).map(|(k, _, a)| (Step::Routes, letter(k), a)).collect();
        assert_eq!(pairs.len(), 3);
        pairs.extend([
            (Step::Routes, letter('R'), Action::Recheck),
            (Step::Routes, ESC, Action::Back),
            (error(), letter('R'), Action::Retry),
            (error(), ESC, Action::Back),
            (Step::Models(catalog, Arc::new([]), 0), ENTER, Action::Confirm),
            (Step::Models(catalog, Arc::new([]), 0), ESC, Action::Back),
        ]);
        for (mut step, key, action) in pairs {
            assert_eq!(format!("{:?}", key_action(&mut step, key, |_| {})), format!("{:?}", Some(action)), "{key:?}");
        }
    }

    #[test]
    fn a_starts_antigravity_c_claude_code_o_openai_and_enter_rechecks() {
        let key = |c| event::KeyEvent::new(c, KeyModifiers::NONE);
        let mut step = Step::Routes;
        for code in [KeyCode::Char('a'), KeyCode::Char('A')] {
            assert!(matches!(key_action(&mut step, key(code), |_| {}), Some(Action::Antigravity)));
        }
        for code in [KeyCode::Char('c'), KeyCode::Char('C')] {
            assert!(matches!(key_action(&mut step, key(code), |_| {}), Some(Action::Claude)));
        }
        for code in [KeyCode::Char('o'), KeyCode::Char('O')] {
            assert!(matches!(key_action(&mut step, key(code), |_| {}), Some(Action::Provider(Provider::Codex))));
        }
        for code in [KeyCode::Enter, KeyCode::Char('r'), KeyCode::Char('R')] {
            assert!(matches!(key_action(&mut step, key(code), |_| {}), Some(Action::Recheck)));
        }
    }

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
    fn antigravity_requires_external_sign_in_and_a_ready_launcher() {
        assert!(Route::Antigravity(AgyStatus::Missing).status().contains(AGY_INSTALL_URL));
        assert!(Route::Antigravity(AgyStatus::SignInRequired).status().contains("agy login"));
        for unavailable in [AgyStatus::Missing, AgyStatus::SignInRequired, AgyStatus::Unavailable, AgyStatus::Unknown] {
            assert!(Route::Antigravity(unavailable).start().is_none());
        }
        assert_eq!(Catalog::Antigravity.member_model("google/fixture"), "google/fixture");
    }

    #[test]
    fn setup_selects_the_catalog_of_the_local_credential() {
        use crate::harness::openai::{api_key::TEST_ENV, models::HOME, oauth::sign_in_fake, oauth::sign_out_fake};
        let home = tempfile::tempdir().unwrap();
        HOME.set(Some(home.path().to_owned()));
        assert!(matches!(Provider::Codex.access(), Access::Missing), "the user's own key never reaches a test");
        std::fs::write(home.path().join("openai-api-key.json"), r#"{"key":"test-file-key","models":["fake-listed-model"]}"#).unwrap();
        for (env, slug) in [(None, "fake-listed-model"), (Some("test-env-key"), "gpt-5.4-mini")] {
            TEST_ENV.set(env.map(str::to_owned));
            let Step::Models(Catalog::Provider(Provider::Codex), models, 0) = Provider::Codex.access().start(Provider::Codex) else {
                panic!("expected API models without another sign-in")
            };
            assert_eq!(models[0].slug, slug);
        }
        sign_in_fake(home.path());
        assert!(matches!(Provider::Codex.access(), Access::Plan));
        sign_out_fake(home.path(), false);
        assert!(matches!(Provider::Codex.access().start(Provider::Codex), Step::SignIn(_)));
        TEST_ENV.set(None);
        HOME.set(None);
    }
}
