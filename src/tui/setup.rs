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
use std::ops::ControlFlow::{self, Break, Continue};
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
const START_NOTE: &str = "3 members. Change or mix models with /model.";

pub(super) fn antigravity_login_help() -> String {
    format!("Antigravity: install agy if needed ({AGY_INSTALL_URL}). Run `agy login` in a terminal, then use `/model` to select a Google model.")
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
    Unknown,
}

impl AgyStatus {
    fn check(stop: &AtomicBool) -> Self {
        match Kind::Antigravity.external_sign_in(stop) {
            Some(Ok(true)) => Self::Ready,
            Some(Ok(false)) => Self::SignInRequired,
            Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => Self::Missing,
            _ => Self::Unknown,
        }
    }
}

impl Access {
    fn start(&self, provider: Provider) -> ControlFlow<Start, Step> {
        match self {
            Self::Plan => plan_model(provider, &provider.models()).map_or_else(|| Continue(load(Catalog::Provider(provider))), Break),
            Self::Api(ids) => api_start(provider, ids.as_deref()),
            Self::Missing | Self::Unavailable => Continue(Step::SignIn(signin::Window::first_member(provider))),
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
    result: std::sync::mpsc::Receiver<Result<Start, String>>,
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
    fn refresh(self, stop: &AtomicBool) -> Result<Start, String> {
        match self {
            Self::Provider(p) => plan_model(p, &p.refresh_models(stop)?).ok_or_else(|| "No models are available. Retry to check again.".into()),
            // `agy models` lists IDs and labels, without a default marker.
            Self::Antigravity => Kind::Antigravity
                .external_models(stop)
                .and_then(Result::ok)
                .and_then(|models| models.into_iter().next())
                .map(Start::Model)
                .ok_or_else(|| "Could not list Antigravity models with agy.".into()),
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

fn plan_model(provider: Provider, models: &[Model]) -> Option<Start> {
    provider.default_of(models).or_else(|| models.first()).map(|model| Start::Model(provider.member_model(&model.slug)))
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
            step = if api_key {
                match openai.start(p) {
                    Break(start) => return Ok(start),
                    Continue(step) => step,
                }
            } else {
                load(Catalog::Provider(p))
            };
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
                match result {
                    Ok(start) => return Ok(start),
                    Err(error) => step = Step::Error(Retry::Models(*p), error),
                }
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
                    match openai.start(provider) {
                        Break(start) => return Ok(start),
                        Continue(next) => step = next,
                    }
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
            _ => {}
        }
    }
}

fn api_start(provider: Provider, ids: Option<&[String]>) -> ControlFlow<Start, Step> {
    let Some(ids) = ids else {
        return Continue(Step::Error(Retry::SignIn(provider), "The API key cannot list models. Try a key with model list access.".into()));
    };
    // Use the same catalog order as /model, not the API response order.
    provider.api_models(Some(ids)).first().map_or_else(
        || Continue(Step::Error(Retry::SignIn(provider), "The API key listed no OpenAI models.".into())),
        |model| Break(Start::Model(provider.member_model(model.slug))),
    )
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
            lines.push(Line::styled(START_NOTE, Style::default().add_modifier(Modifier::DIM)));
        }
        Step::SignIn(_) => {}
        Step::Loading(..) => lines.extend([Line::from("Checking models…").centered(), Line::from("Esc  Back").centered()]),
        Step::Error(_, error) => lines.extend([error.clone().into(), Line::from("(R) Retry    Esc  Back").centered()]),
    }
    branded(lines)
}

/// Space for the brand and its centered key rows.
pub(super) const BRAND_WIDTH: u16 = 60;
/// Explanations can widen a brand block only up to this many cells.
pub(super) const BRAND_TEXT_WIDTH: u16 = 48;

pub(super) fn brand_block_width(text: usize, controls: usize) -> u16 {
    text.min(usize::from(BRAND_TEXT_WIDTH)).max(controls).clamp(1, usize::from(u16::MAX)) as u16
}

pub(super) fn brand_column(screen: Rect, preferred: u16) -> Rect {
    let area = screen.inner(Margin::new(2, 0));
    let width = area.width.min(preferred);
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
        _ => None,
    }
}

const ESC: event::KeyEvent = event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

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
                let mut body = ui::col().key("step").role("collab.brand.body").child(ui::text(TITLE).key("title").role("collab.setup.title"));
                let mut buttons = ui::row().key("actions").role("collab.setup.actions");
                match step {
                    Step::SignIn(window) => {
                        break 'step window
                            .tern_body(&[], |action| Msg::Setup(Action::SignIn(action)))
                            .role("collab.brand.body")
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
                }
                let label = if matches!(step, Step::Routes) { "Exit" } else { "Back" };
                let body = body.child(buttons.child(keyed(label, ESC).key("back").on_click(Msg::Setup(Action::Back))));
                if matches!(step, Step::Routes) { body.child(ui::text(START_NOTE).key("model-note").role("collab.setup.note")) } else { body }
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
    fn brand_text_and_controls_size_the_same_centered_block_independently() {
        let short = "Session ready";
        let long = "The browser goes back to the sign-in page. Copy the address from the browser and paste it here.";
        for width in [26u16, 100] {
            for keys in ["[A] Open", "[A]     [B]     [C]"] {
                for text in [short, long] {
                    let area = Rect::new(0, 0, width, 30);
                    let mut buf = Buffer::empty(area);
                    branded(vec![Line::from("Collab").centered(), Line::from(text), Line::from(keys).centered()]).render(area, &mut buf);
                    let rows = buf.content.chunks(usize::from(width)).map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>()).collect::<Vec<_>>();
                    let first = rows.iter().position(|row| row.trim_start().starts_with(text.split_once(' ').unwrap().0)).unwrap();
                    let keys_row = rows.iter().position(|row| row.trim() == keys).unwrap();
                    let body = &rows[first..keys_row];
                    let text_width = text.len().min(usize::from(BRAND_TEXT_WIDTH.min(width - 4)));
                    let left = (usize::from(width) - text_width.max(keys.len())) / 2;
                    assert_eq!(body.iter().map(|row| row.trim()).collect::<Vec<_>>().join(" "), text);
                    assert_eq!(body.len() == 1, text == short);
                    assert!(body.iter().all(|row| row.len() - row.trim_start().len() == left && row.trim().len() <= text_width), "{body:?}");
                    let keys_left = rows[keys_row].find(keys).unwrap();
                    assert!((keys_left * 2 + keys.len()).abs_diff(usize::from(width)) <= 1);
                }
            }
        }
    }

    #[test]
    fn setup_fits_the_brand_status_and_keys_in_an_80_by_24_terminal() {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        for (agy, claude, installed, openai, ready) in [
            (AgyStatus::Missing, ClaudeStatus::Missing, "Claude Code: Not installed", Access::Missing, "Sign in with ChatGPT"),
            (AgyStatus::SignInRequired, ClaudeStatus::Missing, "Claude Code: Not installed", Access::Plan, "OpenAI: Ready, ChatGPT plan"),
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
            assert!(rows[keys + 1..].iter().all(|r| Span::raw(r.trim()).width() <= usize::from(BRAND_TEXT_WIDTH)), "{rows:#?}");
            // no route is the default: only Recheck, what Enter does, stands out
            let cyan: String = frame.buffer.content.iter().filter(|cell| cell.fg == Color::Cyan).map(|cell| cell.symbol()).collect();
            assert_eq!(cyan, "(R) Recheck");
            assert_eq!(rows[v].find(version), Some((80 - version.len()) / 2));
            let first = rows.iter().position(|row| !row.trim().is_empty()).unwrap();
            let last = rows.iter().rposition(|row| !row.trim().is_empty()).unwrap();
            assert_eq!(rows[keys + 1..=last].iter().map(|row| row.trim()).collect::<Vec<_>>().join(" "), START_NOTE, "{rows:#?}");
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
        for unavailable in [AgyStatus::Missing, AgyStatus::SignInRequired, AgyStatus::Unknown] {
            assert!(Route::Antigravity(unavailable).start().is_none());
        }
    }

    #[test]
    fn setup_uses_the_plan_default_or_the_first_listed_model() {
        let provider = Provider::Codex;
        let listed = |slug: &str, priority| Model { slug: slug.into(), display_name: slug.into(), window: None, priority };
        let mut models = [listed("fixture-first", Some(9)), listed("fixture-default", Some(1))];
        assert!(matches!(plan_model(provider, &models), Some(Start::Model(model)) if model == "openai/fixture-default"));
        models[0].priority = None;
        assert!(matches!(plan_model(provider, &models), Some(Start::Model(model)) if model == "openai/fixture-first"));
        assert!(plan_model(provider, &[]).is_none());
    }

    #[test]
    fn setup_selects_the_catalog_of_the_local_credential() {
        use crate::harness::openai::{api_key::TEST_ENV, models::HOME, oauth::sign_in_fake, oauth::sign_out_fake};
        let home = tempfile::tempdir().unwrap();
        HOME.set(Some(home.path().to_owned()));
        assert!(matches!(Provider::Codex.access(), Access::Missing), "the user's own key never reaches a test");
        let provider = Provider::Codex;
        std::fs::write(home.path().join("openai-api-key.json"), r#"{"key":"test-file-key","models":["gpt-6.2-sol","gpt-5.4-mini"]}"#).unwrap();
        let picker = provider.api_catalog().unwrap();
        assert_eq!(picker, ["gpt-5.4-mini", "gpt-6.2-sol"]);
        assert!(matches!(provider.access().start(provider), Break(Start::Model(m)) if m == provider.member_model(&picker[0])));
        TEST_ENV.set(Some("test-env-key".to_owned()));
        assert!(matches!(provider.access().start(provider), Continue(Step::Error(Retry::SignIn(_), _))));
        assert!(matches!(api_start(provider, Some(&[])), Continue(Step::Error(Retry::SignIn(_), _))));
        sign_in_fake(home.path());
        assert!(matches!(provider.access(), Access::Plan));
        sign_out_fake(home.path(), false);
        assert!(matches!(provider.access().start(provider), Continue(Step::SignIn(_))));
        TEST_ENV.set(None);
        HOME.set(None);
    }
}
