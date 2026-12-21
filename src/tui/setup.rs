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
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Widget, Wrap};
use tern_sdk::{Input, Session, SurfaceOptions, ui};

use super::key::{KeyCode, KeyEvent, KeyModifiers};
use super::terminal_input::terminal_key;
use super::tsp::Msg;
use super::{mouse, other_endpoints, signin};
use crate::harness::claude::{ClaudeStatus, probe_claude};
use crate::harness::sign_in::Model;
use crate::harness::{Kind, antigravity::INSTALL_URL as AGY_INSTALL_URL, provider::Access};
use crate::runtime::member::sign_in::Provider;

const TICK: Duration = Duration::from_millis(50);
const TITLE: &str = "Set up collab";
const QUESTION: &str = "Which provider do you want to start with?";
/// Under the routes: the choice is not final.
const START_NOTE: &str = "3 members. Change or mix models with /model.";
const CHOOSE: &str = "Pick a provider with ↑↓.";
/// Under a step that needs work outside collab.
const NEXT_KEYS: &str = "R checks again · Esc goes back";
/// How long Enter and the letters wait for no press after the rows
/// change: a key held down or typed ahead starts nothing.
const GUARD: Duration = Duration::from_millis(300);
/// The rows' width: the widest row whole, in 60 columns too.
const ROWS_WIDTH: u16 = 50;
const TITLE_WIDTH: usize = 13;

pub(super) fn antigravity_login_help() -> String {
    format!("Antigravity: install agy if needed ({AGY_INSTALL_URL}). Run `agy login` in a terminal, then use `/model` to select a Google model.")
}

/// A row of the routes screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Antigravity,
    Claude,
    Provider(Provider),
    Others,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Recheck,
    Redraw,
    /// ↑ (false) or ↓ (true): choose the row above or below.
    Move(bool),
    /// Enter: open the chosen row.
    Enter,
    /// A row's letter: choose the row and open it.
    Typed(Row),
    /// A click on a row: choose the row and open it.
    Open(Row),
    Retry,
    Back,
    SignIn(signin::Action),
    Endpoint(other_endpoints::Action),
    Exit,
}

#[derive(Debug)]
pub enum Start {
    Exit,
    Claude,
    Model(String),
}

pub(super) fn needed(paths: &crate::platform::paths::Paths, requested: bool) -> bool {
    requested && !paths.has_group()
}

pub(super) fn apply(paths: &crate::platform::paths::Paths, names: &[String], start: Start) -> io::Result<()> {
    if let Start::Model(model) = start {
        paths.keep_picks(names.iter().map(|name| (name.as_str(), Some(model.as_str()), None)))?;
    }
    Ok(())
}

enum Route {
    Antigravity(AgyStatus),
    Claude(ClaudeStatus),
    Provider(Provider, Access),
    Others,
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
    fn start(&self, provider: Provider, in_tern: bool) -> ControlFlow<Start, Step> {
        match self {
            Self::Plan => plan_model(provider, &provider.models()).map_or_else(|| Continue(load(Catalog::Provider(provider))), Break),
            Self::Api(ids) => api_start(provider, ids.as_deref()),
            Self::Missing | Self::Unavailable => Continue(Step::SignIn(signin::Window::first_member(provider, in_tern))),
        }
    }
}

impl Row {
    /// The letter that opens the row.
    fn letter(self) -> char {
        match self {
            Self::Antigravity => 'A',
            Self::Claude => 'C',
            Self::Provider(_) => 'O',
            Self::Others => 'E',
        }
    }
}

impl Route {
    fn row(&self) -> Row {
        match self {
            Self::Antigravity(_) => Row::Antigravity,
            Self::Claude(_) => Row::Claude,
            Self::Provider(p, _) => Row::Provider(*p),
            Self::Others => Row::Others,
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Antigravity(_) => "Antigravity",
            Self::Claude(_) => "Claude Code",
            Self::Provider(_, _) => "OpenAI",
            Self::Others => "Others",
        }
    }

    /// The state, short: what to do comes on Enter.
    fn status(&self) -> &'static str {
        match self {
            Self::Antigravity(AgyStatus::Ready) | Self::Claude(ClaudeStatus::Ready) => "Ready",
            Self::Antigravity(AgyStatus::Missing) | Self::Claude(ClaudeStatus::Missing) => "Not installed",
            Self::Antigravity(AgyStatus::SignInRequired) | Self::Claude(ClaudeStatus::SignInRequired) => "Not signed in",
            Self::Antigravity(AgyStatus::Unknown) | Self::Claude(ClaudeStatus::Unknown) => "Cannot read the state",
            Self::Provider(_, Access::Plan) => "Ready, ChatGPT plan",
            Self::Provider(_, Access::Api(_)) => "Ready, API key, billed separately",
            Self::Provider(_, Access::Missing) => "Sign in with ChatGPT or an API key",
            Self::Provider(_, Access::Unavailable) => "Cannot use the saved sign-in",
            Self::Others => "Your own OpenAI-compatible endpoint",
        }
    }

    /// Enter starts collab with it.
    fn ready(&self) -> bool {
        matches!(self, Self::Antigravity(AgyStatus::Ready) | Self::Claude(ClaudeStatus::Ready) | Self::Provider(_, Access::Plan | Access::Api(_)))
    }

    /// The row as the terminal and Tern write it.
    fn text(&self) -> String {
        format!("{:TITLE_WIDTH$}{}", self.title(), self.status())
    }

    /// What Enter on the row does, but for Others: start, or the next
    /// step to make it ready.
    fn open(&self, in_tern: bool) -> ControlFlow<Start, Step> {
        let next = |text: String| Continue(Step::Next(text));
        match self {
            Self::Antigravity(AgyStatus::Ready) => Continue(load(Catalog::Antigravity)),
            Self::Antigravity(AgyStatus::Missing) => next(format!("Install Antigravity: {AGY_INSTALL_URL}")),
            Self::Antigravity(AgyStatus::SignInRequired) => next("Run agy login in another terminal.".into()),
            Self::Antigravity(AgyStatus::Unknown) => next("Run agy login --status in another terminal.".into()),
            Self::Claude(ClaudeStatus::Ready) => Break(Start::Claude),
            Self::Claude(ClaudeStatus::Missing) => next("Install Claude Code: https://code.claude.com/docs/en/setup".into()),
            Self::Claude(ClaudeStatus::SignInRequired) => next("Run claude auth login in another terminal.".into()),
            Self::Claude(ClaudeStatus::Unknown) => next("Run claude auth status in another terminal.".into()),
            Self::Provider(p, access) => access.start(*p, in_tern),
            Self::Others => Continue(Step::Routes),
        }
    }
}

/// The routes screen's choice and its note.
struct List {
    chosen: Option<usize>,
    /// The person chose a row: a check keeps the choice.
    moved: bool,
    note: Option<Cow<'static, str>>,
    /// When the rows last changed, or an Enter or letter came too soon.
    quiet: Instant,
}

impl List {
    fn new(now: Instant) -> Self {
        Self { chosen: None, moved: false, note: None, quiet: now }
    }

    /// A check ended with `routes`; `again`: the person asked for it.
    fn checked(&mut self, routes: &[Route], again: bool, now: Instant) {
        self.quiet = now;
        let ready: Vec<usize> = routes.iter().enumerate().filter(|(_, r)| r.ready()).map(|(i, _)| i).collect();
        if !self.moved {
            // no provider is preferred: only a lone ready one is chosen
            self.chosen = if let [i] = ready[..] { Some(i) } else { None };
        }
        self.chosen = self.chosen.filter(|&i| i < routes.len());
        self.note = again.then(|| if ready.is_empty() { "Checked: none ready.".into() } else { format!("Checked: {} ready.", ready.len()).into() });
    }

    /// The row `action` opens, if any. Enter and a letter open one only
    /// after `guard` with no such press and no check running.
    fn act(&mut self, action: Action, routes: &[Route], checking: bool, now: Instant, guard: Duration) -> Option<usize> {
        let index = |row: Row| routes.iter().position(|r| r.row() == row);
        if matches!(action, Action::Enter | Action::Typed(_)) && (checking || now.duration_since(self.quiet) < guard) {
            self.quiet = now;
            return None;
        }
        match action {
            Action::Move(down) => {
                let last = routes.len().checked_sub(1)?;
                self.chosen = Some(match (self.chosen, down) {
                    (None, true) => 0,
                    (None, false) => last,
                    (Some(i), true) => (i + 1).min(last),
                    (Some(i), false) => i.saturating_sub(1),
                });
                self.moved = true;
                self.note = None;
                None
            }
            Action::Enter if self.chosen.is_none() => {
                self.note = Some(CHOOSE.into());
                None
            }
            Action::Enter => self.chosen,
            Action::Typed(row) | Action::Open(row) if !checking => {
                let i = index(row)?;
                (self.chosen, self.moved, self.note) = (Some(i), true, None);
                Some(i)
            }
            _ => None,
        }
    }

    /// The keys for the rows: what Enter does on the chosen one. Tern
    /// shows the other keys on its buttons.
    fn keys(&self, routes: &[Route]) -> &'static str {
        match self.chosen.and_then(|i| routes.get(i)).map(Route::ready) {
            Some(true) => "↑↓ pick · Enter starts",
            Some(false) => "↑↓ pick · Enter sets up",
            None => "↑↓ pick",
        }
    }
}

/// Every route, checked in alphabetical order, Others last.
fn check_routes(stop: &AtomicBool) -> Vec<Route> {
    let mut routes = vec![Route::Antigravity(AgyStatus::check(stop))];
    if !stop.load(Ordering::Relaxed) {
        routes.push(Route::Claude(probe_claude(stop)));
    }
    if !stop.load(Ordering::Relaxed) {
        routes.extend(Provider::ALL.into_iter().map(|p| Route::Provider(p, p.access())));
    }
    routes.push(Route::Others);
    routes
}

struct Probe {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Vec<Route>>>,
}

impl Probe {
    fn start(check: fn(&AtomicBool) -> Vec<Route>) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let checking = Arc::clone(&stop);
        let worker = thread::Builder::new().name("setup-probe".into()).spawn(move || check(&checking))?;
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
    /// What makes a route ready, done outside collab.
    Next(String),
    SignIn(signin::Window),
    Endpoints(other_endpoints::Window),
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
    fn start(&self, in_tern: bool) -> Step {
        match *self {
            Self::SignIn(p) => Step::SignIn(signin::Window::first_member(p, in_tern)),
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
/// `check` reads the routes; `guard` is GUARD but in tests.
fn choose(
    in_tern: bool,
    recording: bool,
    check: fn(&AtomicBool) -> Vec<Route>,
    guard: Duration,
    mut show: impl FnMut(&[Route], &List, bool, &Step) -> io::Result<()>,
    mut input: impl FnMut(&mut Step) -> io::Result<Option<Action>>,
) -> io::Result<Start> {
    let mut probe = Some(Probe::start(check)?);
    let mut report: Option<Vec<Route>> = None;
    let mut list = List::new(Instant::now());
    let mut dirty = true;
    let mut step = Step::Routes;
    let mut sign_in_frame = SignInFrame::default();
    loop {
        if let Some(result) = probe.as_mut().map(Probe::take).transpose()?.flatten() {
            probe = None;
            list.checked(&result, report.is_some(), Instant::now());
            report = Some(result);
            dirty = true;
        }
        let (changed, signed_in) = sign_in_frame.poll(&mut step);
        dirty |= changed;
        if let Some((p, api_key)) = signed_in {
            match after_sign_in(p, api_key, report.as_deref_mut(), in_tern) {
                Break(start) => return Ok(start),
                Continue(next) => step = next,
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
        if let Step::Endpoints(window) = &mut step {
            dirty |= window.poll();
            if let Some(model) = window.take_model() {
                return Ok(Start::Model(model));
            }
        }
        if dirty && let Some(report) = &report {
            show(report, &list, probe.is_some(), &step)?;
            dirty = false;
        }
        let Some(action) = input(&mut step)? else { continue };
        dirty = true;
        match (action, &mut step) {
            (Action::Exit, _) | (Action::Back, Step::Routes) => return Ok(Start::Exit),
            (Action::Back | Action::SignIn(signin::Action::Cancel), _) => step = Step::Routes,
            (Action::Move(_) | Action::Enter | Action::Typed(_) | Action::Open(_), Step::Routes) => {
                let Some(routes) = &report else { continue };
                let Some(route) = list.act(action, routes, probe.is_some(), Instant::now(), guard).map(|i| &routes[i]) else { continue };
                if let Route::Others = route {
                    let home = crate::platform::paths::collab_home()?;
                    step = Step::Endpoints(other_endpoints::Window::setup(home, recording));
                    continue;
                }
                match route.open(in_tern) {
                    Break(start) => return Ok(start),
                    Continue(next) => step = next,
                }
            }
            (Action::Endpoint(action), Step::Endpoints(window)) => {
                if window.act(action) {
                    step = Step::Routes;
                }
            }
            (Action::Recheck, Step::Routes | Step::Next(_)) if probe.is_none() => {
                probe = Some(Probe::start(check)?);
                step = Step::Routes;
                list.note = None;
                // say it checks before a fast check's result replaces it
                if let Some(report) = &report {
                    show(report, &list, true, &step)?;
                    dirty = false;
                }
            }
            (Action::Retry, Step::Error(retry, _)) => step = retry.start(in_tern),
            _ => {}
        }
    }
}

/// `p`'s sign-in ended well: start, or load its models. `routes` learn
/// the new credential, for an Esc back to them.
fn after_sign_in(p: Provider, api_key: bool, routes: Option<&mut [Route]>, in_tern: bool) -> ControlFlow<Start, Step> {
    let openai = p.access();
    // Saving a key does not displace an existing ChatGPT login.
    let next = if api_key { openai.start(p, in_tern) } else { Continue(load(Catalog::Provider(p))) };
    if let Some(Route::Provider(_, previous)) = routes.and_then(|r| r.iter_mut().find(|route| matches!(route, Route::Provider(provider, _) if *provider == p)))
    {
        *previous = openai;
    }
    next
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

fn terminal_body(routes: &[Route], list: &List, checking: bool, step: &Step, area: Rect) -> Brand {
    let roomy = area.height > 26;
    let mut lines = Vec::new();
    if roomy {
        lines.push(Line::styled(TITLE, Style::default().add_modifier(Modifier::BOLD)).centered());
    }
    let chosen = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    match step {
        Step::Routes => {
            lines.push(Line::from(QUESTION));
            lines.extend(routes.iter().enumerate().map(|(i, route)| {
                if list.chosen == Some(i) { Line::styled(format!("❯ {}", route.text()), chosen) } else { Line::from(format!("  {}", route.text())) }
            }));
            if let Some(note) = &list.note {
                lines.push(Line::from(note.to_string()));
            }
            if roomy {
                lines.push(Line::default());
            }
            lines.push(Line::from(if checking { "Checking…".to_owned() } else { format!("{} · R checks again · Esc exits", list.keys(routes)) }).centered());
            lines.push(Line::styled(START_NOTE, Style::default().add_modifier(Modifier::DIM)));
            // the rows' width, not their text's: a row is never cut
            return Brand { lines, lit: super::close_screen::Dissolve::ALL, stable_width: Some(ROWS_WIDTH) };
        }
        Step::Next(text) => lines.extend([Line::from(text.clone()), Line::from(NEXT_KEYS).centered()]),
        Step::SignIn(_) | Step::Endpoints(_) => {}
        Step::Loading(..) => lines.extend([Line::from("Checking models…").centered(), Line::from("Esc  Back").centered()]),
        Step::Error(_, error) => lines.extend([error.clone().into(), Line::from("(R) Retry    Esc  Back").centered()]),
    }
    Brand { lines, lit: super::close_screen::Dissolve::ALL, stable_width: None }
}

/// Where each route's row is on the screen, for a click.
fn row_hits(buf: &Buffer, routes: &[Route]) -> Vec<(Rect, Action)> {
    let area = buf.area;
    (area.top()..area.bottom())
        .filter_map(|y| {
            let text: String = (area.left()..area.right()).map(|x| buf[(x, y)].symbol()).collect();
            let row = text.trim_start().trim_start_matches('❯').trim_start();
            let route = routes.iter().find(|r| row.starts_with(&r.text()))?;
            Some((Rect::new(area.x, y, area.width, 1), Action::Open(route.row())))
        })
        .collect()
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
        self.render_into(screen, buf, None);
    }
}

impl Brand {
    fn render_into(self, screen: Rect, buf: &mut Buffer, mut selection: Option<&mut super::selection::Displayed>) {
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
        // A stable block keeps its rows' indent, so a ❯ moves no text.
        let trim = self.stable_width.is_none();
        for line in self.lines {
            let area = if centered(&line) { wide } else { text };
            let source = selection.is_some().then(|| line.to_string());
            let paragraph = Paragraph::new(line).wrap(Wrap { trim });
            let height = paragraph.line_count(area.width).min(usize::from(area.height)) as u16;
            rows += usize::from(height);
            sections.push((paragraph, Rect { height, ..area }, source));
        }
        let room = usize::from(wide.height).saturating_sub(rows + 5);
        let mark = super::logo_mask(self.lit);
        let brand = super::render::brand_mark(mark, room);
        let gap = usize::from(rows + brand.len() < usize::from(wide.height));
        let padding = usize::from(wide.height).saturating_sub(rows + brand.len() + gap) / 2;
        let y = wide.y + padding as u16;
        let mark_height = brand.len() as u16;
        Paragraph::new(brand).alignment(Alignment::Center).render(Rect { y, height: mark_height.min(wide.height), ..wide }, buf);
        let mut y = y.saturating_add(mark_height + gap as u16);
        for (paragraph, mut area, source) in sections {
            area.y = y;
            area.height = area.height.min(wide.bottom().saturating_sub(y));
            paragraph.render(area, buf);
            if let (Some(selection), Some(source)) = (selection.as_mut(), source) {
                selection.paragraph_line(&source, area, screen, buf, trim);
            }
            y += area.height;
        }
    }
}

pub(super) fn run(session: Option<&mut Session<Msg>>) -> io::Result<Start> {
    if let Some(session) = session {
        return tern(session, check_routes, crate::platform::run::get().recording);
    }
    let mut term = ratatui::try_init()?;
    let mut out = io::stdout();
    let capture = mouse::capture();
    let _ = crossterm::execute!(out, event::EnableBracketedPaste);
    if capture {
        let _ = crossterm::execute!(out, event::EnableMouseCapture);
    }
    let hits = std::cell::RefCell::new(Vec::new());
    let selection = std::cell::RefCell::new(super::selection::Region::default());
    let selection_notice = std::cell::Cell::new(false);
    let mut pointer = mouse::Mouse::default();
    let result = choose(
        false,
        false,
        check_routes,
        GUARD,
        |routes, list, checking, step| {
            term.draw(|f| {
                hits.borrow_mut().clear();
                match step {
                    Step::SignIn(window) => {
                        window.terminal(&[], f, &mut selection.borrow_mut(), |area, action| hits.borrow_mut().push((area, Action::SignIn(action))));
                    }
                    Step::Endpoints(window) => {
                        window.terminal(f, &mut selection.borrow_mut(), |area, action| hits.borrow_mut().push((area, Action::Endpoint(action))));
                    }
                    _ => {
                        let mut displayed = super::selection::Displayed::default();
                        let area = f.area();
                        terminal_body(routes, list, checking, step, area).render_into(area, f.buffer_mut(), Some(&mut displayed));
                        if matches!(step, Step::Routes) {
                            *hits.borrow_mut() = row_hits(f.buffer_mut(), routes);
                        }
                        selection.borrow_mut().record(f, area, displayed);
                    }
                }
                let area = f.area();
                if selection_notice.get() && area.height != 0 {
                    let foot = Rect { y: area.bottom() - 1, height: 1, ..area };
                    f.render_widget(ratatui::widgets::Clear, foot);
                    f.render_widget(Line::styled(super::selection::SENT, Style::default().fg(Color::Yellow)), foot);
                }
            })?;
            Ok(())
        },
        |step| {
            if !event::poll(TICK)? {
                return Ok(None);
            }
            let event = event::read()?;
            let mut clipboard = super::selection::Clipboard::default();
            let (handled, changed) = selection_event(&mut selection.borrow_mut(), &event, &mut clipboard);
            let mut redraw = changed;
            if matches!(event, Event::Key(key) if !key.is_release())
                || matches!(event, Event::Paste(_) | Event::Mouse(MouseEvent { kind: MouseEventKind::Down(_), .. }))
            {
                redraw |= selection_notice.replace(false);
            }
            if matches!(clipboard.write(&mut out), Ok(true)) {
                selection_notice.set(true);
                redraw = true;
            }
            if handled {
                pointer.clear();
                Ok(Some(Action::Redraw))
            } else {
                Ok(terminal_action(step, &mut pointer, &hits.borrow(), event, copy_terminal).or(redraw.then_some(Action::Redraw)))
            }
        },
    );
    if capture {
        let _ = crossterm::execute!(out, event::DisableMouseCapture);
    }
    let _ = crossterm::execute!(out, event::DisableBracketedPaste);
    let restored = ratatui::try_restore();
    result.and_then(|start| restored.map(|()| start))
}

fn selection_event(selection: &mut super::selection::Region, event: &Event, clipboard: &mut super::selection::Clipboard) -> (bool, bool) {
    match *event {
        Event::Mouse(m) => (false, selection.mouse_with_copy(m, |text| clipboard.push(text))),
        Event::Key(key) => {
            let Some(key) = terminal_key(key) else { return (false, false) };
            let marked = selection.marked();
            let handled = if super::selection::recopy(key)
                && let Some(text) = selection.text()
            {
                clipboard.push(text);
                true
            } else {
                key.code == KeyCode::Esc && marked
            };
            selection.clear();
            (handled, marked)
        }
        Event::Paste(_) | Event::Resize(..) => {
            let marked = selection.marked();
            selection.clear();
            (false, marked)
        }
        _ => (false, false),
    }
}

fn terminal_action(step: &mut Step, pointer: &mut mouse::Mouse<Action>, hits: &[(Rect, Action)], event: Event, copy: impl FnOnce(&str)) -> Option<Action> {
    match event {
        Event::Key(key) => {
            let key = terminal_key(key)?;
            pointer.clear();
            key_action(step, key, copy)
        }
        Event::Paste(text) => {
            pointer.clear();
            paste(step, text)
        }
        Event::Mouse(m) => match pointer.update(m, hits.iter(), |a| !matches!(a, Action::Open(_) | Action::Endpoint(other_endpoints::Action::Pick(_))))? {
            Action::SignIn(a) => sign_in_action(step, a, copy),
            action => Some(action),
        },
        Event::Resize(..) => {
            pointer.clear();
            Some(Action::Redraw)
        }
        _ => None,
    }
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

fn key_action(step: &mut Step, key: KeyEvent, copy: impl FnOnce(&str)) -> Option<Action> {
    if let Step::SignIn(window) = step {
        return window.key(key).and_then(|action| sign_in_action(step, action, copy));
    }
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Some(Action::Exit);
    }
    if let Step::Endpoints(window) = step {
        return Some(if window.key(key) { Action::Back } else { Action::Redraw });
    }
    let routes = matches!(step, Step::Routes);
    match key.code {
        KeyCode::Esc => Some(Action::Back),
        KeyCode::Char('a' | 'A') if routes => Some(Action::Typed(Row::Antigravity)),
        KeyCode::Char('c' | 'C') if routes => Some(Action::Typed(Row::Claude)),
        KeyCode::Char('o' | 'O') if routes => Provider::ALL.first().map(|p| Action::Typed(Row::Provider(*p))),
        KeyCode::Char('e' | 'E') if routes => Some(Action::Typed(Row::Others)),
        KeyCode::Char('r' | 'R') => Some(if matches!(step, Step::Error(..)) { Action::Retry } else { Action::Recheck }),
        KeyCode::Up if routes => Some(Action::Move(false)),
        KeyCode::Down if routes => Some(Action::Move(true)),
        KeyCode::Enter if routes => Some(Action::Enter),
        _ => None,
    }
}

fn paste(step: &mut Step, text: String) -> Option<Action> {
    match step {
        Step::SignIn(window) => window.paste(text),
        Step::Endpoints(window) => {
            window.paste(&text);
            return Some(Action::Redraw);
        }
        _ => {}
    }
    None
}

const ESC: KeyEvent = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

/// The key a letter in "(C) Start with Claude Code" names.
fn letter(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c.to_ascii_lowercase()), KeyModifiers::NONE)
}

/// Draws `view`, then gives the keys to `field` when another field had
/// them before.
fn render(
    session: &mut Session<Msg>,
    sf: tern_sdk::Surface,
    view: ui::View<Msg>,
    field: Option<&'static str>,
    focused: &std::cell::Cell<Option<&'static str>>,
) -> io::Result<()> {
    session.render(sf, view).map_err(io::Error::other)?;
    if focused.replace(field) != field
        && let Some(id) = field
    {
        session.focus(sf, Some(id)).map_err(io::Error::other)?;
    }
    Ok(())
}

fn tern(session: &mut Session<Msg>, check: fn(&AtomicBool) -> Vec<Route>, recording: bool) -> io::Result<Start> {
    use super::tsp::{SHEET, brand, buttons_row, keyed, logo_blob};
    let logo = logo_blob(session);
    let session = std::cell::RefCell::new(session);
    let surface = std::cell::Cell::new(None);
    let focused = std::cell::Cell::new(None);
    let result = choose(
        true,
        recording,
        check,
        GUARD,
        |routes, list, checking, step| {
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
            let field = match step {
                Step::SignIn(window) => window.shows_field().then_some(signin::SETUP_FIELD_ID),
                Step::Endpoints(window) => window.focus(),
                _ => None,
            };
            let brand = brand(ui::col().key("brand").role("collab.setup.brand"), logo.as_ref());
            let body = 'step: {
                let mut body = ui::col()
                    .key("step")
                    .role("collab.brand.body")
                    .gap(ui::Gap::Sm)
                    .prop("align", "center")
                    .child(ui::text(TITLE).key("title").role("collab.setup.title"));
                let mut buttons = buttons_row("actions").role("collab.setup.actions");
                match step {
                    Step::SignIn(window) => {
                        break 'step window
                            .tern_body(&[], |action| Msg::Setup(Action::SignIn(action)))
                            .role("collab.brand.body")
                            .prop("align", "center")
                            .child(ui::button("Cancel").key("cancel").on_click(Msg::Setup(Action::SignIn(signin::Action::Cancel))));
                    }
                    Step::Endpoints(window) => {
                        let view = ui::View::new().layer(ui::col().child(window.tern()));
                        return render(&mut session, sf, view, field, &focused);
                    }
                    Step::Routes => {
                        let mut rows = ui::col().key("rows").role("collab.setup.rows").gap(ui::Gap::Xs).child(ui::text(QUESTION).key("question"));
                        for (i, route) in routes.iter().enumerate() {
                            let row = route.row();
                            // a button draws no column: a colon parts the title and state
                            let text = format!("{}: {}", route.title(), route.status());
                            let mut button = keyed(text, letter(row.letter())).key(format!("row-{i}")).on_click(Msg::Setup(Action::Open(row)));
                            if list.chosen == Some(i) {
                                button = button.variant(ui::ButtonVariant::Primary);
                            }
                            rows = rows.child(button);
                        }
                        if let Some(note) = &list.note {
                            rows = rows.child(ui::text(note.to_string()).key("note"));
                        }
                        body = body.child(rows).child(ui::text(if checking { "Checking…" } else { list.keys(routes) }).key("keys"));
                        if !checking {
                            buttons = buttons.child(keyed("Check again", letter('R')).key("recheck").on_click(Msg::Setup(Action::Recheck)));
                        }
                    }
                    Step::Next(text) => {
                        body = body.child(ui::text(text.as_str()).key("next"));
                        buttons = buttons.child(keyed("Check again", letter('R')).key("recheck").on_click(Msg::Setup(Action::Recheck)));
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
            render(&mut session, sf, view, field, &focused)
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
                Ok(Some(Input::Msg(Msg::EndpointAction(action), _))) => Ok(Some(Action::Endpoint(action))),
                Ok(Some(Input::Msg(Msg::EndpointField(page, field, edit), _))) => Ok(match step {
                    Step::Endpoints(window) => {
                        window.field_event(page, field, edit);
                        Some(Action::Redraw)
                    }
                    _ => None,
                }),
                Ok(Some(Input::Key(key))) if key.name == "paste" => Ok(paste(step, key.text.unwrap_or_default())),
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
mod tests;
#[cfg(test)]
pub(super) use tests::record_setup;
