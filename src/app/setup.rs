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
use std::ops::ControlFlow::{self, Break, Continue};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tern_sdk::{Input, ui};

use super::key::{KeyCode, KeyEvent, KeyModifiers};
use super::tsp::{Head, Msg, StartDialog, StartInput, StartNotice, StartScreen};
use super::{other_endpoints, signin};
use crate::harness::claude::{ClaudeStatus, probe_claude};
use crate::harness::notice::{self, ErrorText, Notice};
use crate::harness::sign_in::Model;
use crate::harness::{Kind, antigravity::INSTALL_URL as AGY_INSTALL_URL, provider::Access};
use crate::runtime::hub::Role;
use crate::runtime::member::sign_in::Provider;

mod external_login;
pub(crate) use crate::platform::command_shell::CLAUDE_INSTALL_COMMAND as INSTALL_COMMAND;
pub(crate) use external_login::{FALLBACK as EXTERNAL_FALLBACK, LoginAccess, LoginSite, Operation};
use external_login::{SetupProcess, Tool};

pub(crate) const TICK: Duration = Duration::from_millis(50);
pub(crate) const TITLE: &str = "Set up collab";
pub(crate) const QUESTION: &str = "Choose a provider";
/// Under the routes: the choice is not final.
pub(crate) const START_NOTE: &str = "Collab starts 3 members. Change or mix models later with /model.";
pub(crate) const CHOOSE: &str = "Pick a provider with ↑↓ or its letter.";
/// How long Enter waits for no press after the rows change: a key held
/// down or typed ahead starts nothing.
pub(crate) const GUARD: Duration = Duration::from_millis(300);

pub(super) fn antigravity_login_help() -> String {
    format!("Antigravity: install agy if needed ({AGY_INSTALL_URL}). Run `agy login` in a terminal, then use `/model` to select a Google model.")
}

/// A row of the routes screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    Antigravity,
    Claude,
    Provider(Provider),
    Others,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Recheck,
    Redraw,
    /// ↑ (false) or ↓ (true): choose the row above or below.
    Move(bool),
    /// Enter: open the chosen row.
    Enter,
    /// A row's letter or click selects the row without opening it.
    Select(Row),
    Retry,
    Back,
    BeginExternal,
    Install,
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

/// Why a start with nobody to ask ends here.
pub(crate) const UNANSWERED: &str = "This group has no provider yet. Start Collab in a terminal to choose one.";

pub(super) fn needed(paths: &crate::platform::paths::Paths, requested: bool) -> bool {
    requested && !paths.has_group()
}

pub(super) fn apply(paths: &crate::platform::paths::Paths, names: &[String], start: Start) -> io::Result<()> {
    if let Start::Model(model) = start {
        paths.keep_picks(names.iter().map(|name| (name.as_str(), Some(model.as_str()), None)))?;
    }
    if let [first, _, _, ..] = names {
        paths.keep_roles(std::iter::once((first.as_str(), Role::Advisor.name())))?;
    }
    Ok(())
}

pub(crate) enum Route {
    Antigravity(AgyStatus),
    Claude(ClaudeStatus),
    Provider(Provider, Access),
    Others,
}

#[derive(Clone, Copy)]
pub(crate) enum RouteState {
    Ready,
    SignIn,
    SignInAgain,
    Missing,
    Unknown,
    Endpoint,
}

impl RouteState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::SignIn => "Sign in",
            Self::SignInAgain => "Sign in again",
            Self::Missing => "Not installed",
            Self::Unknown => "Status unknown",
            Self::Endpoint => "Your own endpoint",
        }
    }

    fn mark(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::SignIn | Self::SignInAgain => "sign-in",
            Self::Missing | Self::Unknown => "empty",
            Self::Endpoint => "none",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgyStatus {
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
    fn start(&self, provider: Provider, site: LoginSite) -> ControlFlow<Start, Step> {
        match self {
            Self::Plan => plan_model(provider, &provider.models()).map_or_else(|| Continue(load(Catalog::Provider(provider))), Break),
            Self::Api(ids) => api_start(provider, ids.as_deref()),
            Self::Missing | Self::Unavailable => Continue(sign_in(provider, site, false)),
        }
    }
}

/// What a page says in place of a sign-in while the session is recorded: the
/// recording would keep the code or the key.
fn recorded(help: &str) -> Step {
    Step::Next(format!("This session records input. {help}"))
}

/// `provider`'s sign-in, or its API key's field.
fn sign_in(provider: Provider, site: LoginSite, api_key: bool) -> Step {
    let mut window = signin::Window::first_member(provider, matches!(site, LoginSite::Tern));
    if matches!(site, LoginSite::Web) {
        if crate::platform::run::get().recording {
            let option = if api_key { " --api-key" } else { "" };
            return recorded(&format!("Run collab login {}{option} in another terminal.", provider.command()));
        }
        window = window.on_page();
    }
    if api_key {
        window.act(signin::Action::ApiKey);
    }
    Step::SignIn(window)
}

/// `tool`'s own sign-in, or the command that the person runs for it.
fn tool_sign_in(tool: Tool, site: LoginSite, allowed: bool) -> Step {
    match site {
        _ if allowed && site.signs_in() => Step::External(Operation::SignIn(tool), External::Offer),
        // a page can always sign in but for a recording
        LoginSite::Web if !allowed => recorded(tool.help()),
        _ => Step::Next(tool.help().into()),
    }
}

impl Row {
    /// The letter that selects the row.
    pub(crate) fn letter(self) -> char {
        match self {
            Self::Antigravity => 'A',
            Self::Claude => 'C',
            Self::Provider(_) => 'O',
            Self::Others => 'E',
        }
    }
}

impl Route {
    pub(crate) fn row(&self) -> Row {
        match self {
            Self::Antigravity(_) => Row::Antigravity,
            Self::Claude(_) => Row::Claude,
            Self::Provider(p, _) => Row::Provider(*p),
            Self::Others => Row::Others,
        }
    }

    pub(crate) fn title(&self) -> &'static str {
        match self {
            Self::Antigravity(_) => "Antigravity",
            Self::Claude(_) => "Claude Code",
            Self::Provider(_, _) => "OpenAI",
            Self::Others => "Others",
        }
    }

    pub(crate) fn state(&self) -> RouteState {
        match self {
            Self::Antigravity(AgyStatus::Ready) | Self::Claude(ClaudeStatus::Ready) | Self::Provider(_, Access::Plan | Access::Api(_)) => RouteState::Ready,
            Self::Antigravity(AgyStatus::Missing) | Self::Claude(ClaudeStatus::Missing) => RouteState::Missing,
            Self::Antigravity(AgyStatus::SignInRequired) | Self::Claude(ClaudeStatus::SignInRequired) | Self::Provider(_, Access::Missing) => {
                RouteState::SignIn
            }
            Self::Antigravity(AgyStatus::Unknown) | Self::Claude(ClaudeStatus::Unknown) => RouteState::Unknown,
            Self::Provider(_, Access::Unavailable) => RouteState::SignInAgain,
            Self::Others => RouteState::Endpoint,
        }
    }

    /// Enter starts collab with it.
    fn ready(&self) -> bool {
        matches!(self.state(), RouteState::Ready)
    }

    /// The main action and its explanation, without starting a new check.
    pub(crate) fn offer(&self) -> (&'static str, &'static str) {
        match self {
            Self::Antigravity(AgyStatus::Ready) => ("Start with Antigravity", "Antigravity is installed and signed in."),
            Self::Antigravity(AgyStatus::Missing) => ("Show installation instructions", "Antigravity is not installed on this computer."),
            Self::Antigravity(AgyStatus::SignInRequired) => ("Sign in to Antigravity", "Antigravity is installed but not signed in."),
            Self::Antigravity(AgyStatus::Unknown) => ("Check Antigravity", "Collab could not read the Antigravity sign-in status."),
            Self::Claude(ClaudeStatus::Ready) => ("Start with Claude Code", "Claude Code is installed and signed in."),
            Self::Claude(ClaudeStatus::Missing) => ("Install Claude Code", "Claude Code is not installed on this computer."),
            Self::Claude(ClaudeStatus::SignInRequired) => ("Sign in to Claude Code", "Claude Code is installed but not signed in."),
            Self::Claude(ClaudeStatus::Unknown) => ("Check Claude Code", "Collab could not read the Claude Code sign-in status."),
            Self::Provider(_, Access::Plan) => ("Start with OpenAI", "OpenAI is ready with your ChatGPT plan."),
            Self::Provider(_, Access::Api(_)) => ("Start with OpenAI", "OpenAI is ready with an API key, billed separately."),
            Self::Provider(_, Access::Missing) => ("Sign in to OpenAI", "Sign in with a ChatGPT account or an API key."),
            Self::Provider(_, Access::Unavailable) => ("Sign in to OpenAI", "The saved sign-in no longer works. Sign in again."),
            Self::Others => ("Choose an endpoint", "Use your own OpenAI-compatible endpoint."),
        }
    }

    /// What Enter on the row does, but for Others: start, or the next
    /// step to make it ready.
    fn open(&self, site: LoginSite, local_login: bool) -> ControlFlow<Start, Step> {
        let next = |text: String| Continue(Step::Next(text));
        let sign_in = |tool| Continue(tool_sign_in(tool, site, local_login));
        match self {
            Self::Antigravity(AgyStatus::Ready) => Continue(load(Catalog::Antigravity)),
            Self::Antigravity(AgyStatus::Missing) => next(format!("Install Antigravity: {AGY_INSTALL_URL}")),
            Self::Antigravity(AgyStatus::SignInRequired) => sign_in(Tool::Agy),
            Self::Antigravity(AgyStatus::Unknown) => next("Run agy login --status in another terminal.".into()),
            Self::Claude(ClaudeStatus::Ready) => Break(Start::Claude),
            Self::Claude(ClaudeStatus::Missing) if local_login => Continue(Step::External(Operation::Install, External::Offer)),
            Self::Claude(ClaudeStatus::Missing) => next("Install Claude Code: https://code.claude.com/docs/en/setup".into()),
            Self::Claude(ClaudeStatus::SignInRequired) => sign_in(Tool::Claude),
            Self::Claude(ClaudeStatus::Unknown) => next("Run claude auth status in another terminal.".into()),
            Self::Provider(p, access) => access.start(*p, site),
            Self::Others => Continue(Step::Routes),
        }
    }
}

/// The routes screen's choice and its note.
pub(crate) struct List {
    pub(crate) chosen: Option<usize>,
    /// The person chose a row: a check keeps the choice.
    moved: bool,
    pub(crate) note: Option<Cow<'static, str>>,
    /// When the rows last changed, or Enter came too soon.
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

    /// The row Enter opens, if any, after `guard` with no such press and
    /// no check running.
    fn act(&mut self, action: Action, routes: &[Route], checking: bool, now: Instant, guard: Duration) -> Option<usize> {
        if action == Action::Enter && (checking || now.duration_since(self.quiet) < guard) {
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
            Action::Select(row) => {
                let i = routes.iter().position(|route| route.row() == row)?;
                (self.chosen, self.moved, self.note) = (Some(i), true, None);
                None
            }
            _ => None,
        }
    }

    pub(crate) fn selected<'a>(&self, routes: &'a [Route]) -> Option<&'a Route> {
        self.chosen.and_then(|i| routes.get(i))
    }
}

/// Every route, checked in alphabetical order, Others last.
pub(crate) fn check_routes(stop: &AtomicBool) -> Vec<Route> {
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

pub(crate) struct Fetch {
    stop: Arc<AtomicBool>,
    result: std::sync::mpsc::Receiver<Result<Start, ErrorText>>,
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

pub(crate) enum Step {
    Routes,
    /// What makes a route ready, done outside collab.
    Next(String),
    External(Operation, External),
    SignIn(signin::Window),
    Endpoints(other_endpoints::Window),
    Loading(Catalog, Fetch),
    Error(Retry, ErrorText),
}

pub(crate) enum External {
    Offer,
    Waiting(SetupProcess),
    Checking(Result<(), String>),
    Failed(String),
}

impl External {
    pub(crate) fn line(&self, operation: Operation) -> String {
        match (operation, self) {
            (Operation::SignIn(tool), Self::Offer) => format!("Sign in to {} in your browser.", tool.name()),
            (Operation::SignIn(tool), Self::Waiting(_)) => format!("Waiting for {} sign-in…", tool.name()),
            (Operation::SignIn(_), Self::Checking(_)) => "Checking sign-in…".into(),
            (Operation::SignIn(tool), Self::Failed(_)) => format!("{} sign-in did not finish", tool.name()),
            (Operation::Install, Self::Offer) => "Install Claude Code with Anthropic’s installer:".into(),
            (Operation::Install, Self::Waiting(_)) => "Installing Claude Code…".into(),
            (Operation::Install, Self::Checking(_)) => "Checking Claude Code…".into(),
            (Operation::Install, Self::Failed(_)) => "Claude Code installation did not finish".into(),
        }
    }

    pub(crate) fn detail(&self, operation: Operation) -> Option<&str> {
        match (operation, self) {
            (Operation::Install, Self::Offer) => Some(INSTALL_COMMAND),
            (Operation::Install, Self::Failed(error)) => Some(error),
            (_, Self::Waiting(process)) => process.link.as_deref(),
            _ => None,
        }
    }

    /// What to do after a failed step.
    pub(crate) fn after_failure(&self, operation: Operation) -> &str {
        match (operation, self) {
            (Operation::SignIn(_), Self::Failed(why)) if !why.is_empty() => why,
            (Operation::SignIn(tool), _) => tool.help(),
            (Operation::Install, _) => "Fix the problem, then check again.",
        }
    }
}

/// The page's sign-in that waits for a code, which has the keys.
fn code_field(step: &mut Step) -> Option<&mut SetupProcess> {
    match step {
        Step::External(Operation::SignIn(_), External::Waiting(process)) if process.field().is_some() => Some(process),
        _ => None,
    }
}

pub(crate) enum Retry {
    SignIn(Provider),
    Models(Catalog),
}

#[derive(Clone, Copy)]
pub(crate) enum Catalog {
    Antigravity,
    Provider(Provider),
}

impl Catalog {
    fn refresh(self, stop: &AtomicBool) -> Result<Start, ErrorText> {
        match self {
            Self::Provider(p) => plan_model(p, &p.refresh_models(stop)?).ok_or_else(|| {
                no_model("No models were listed", "Try again. If the list stays empty, check what the account and workspace can use.", notice::Action::TryAgain)
            }),
            // `agy models` lists IDs and labels, without a default marker.
            Self::Antigravity => Kind::Antigravity
                .external_models(stop)
                .and_then(Result::ok)
                .and_then(|models| models.into_iter().next())
                .map(Start::Model)
                .ok_or_else(|| "Could not list Antigravity models. Run agy models in another terminal to see why, then try again.".into()),
        }
    }
}

impl Retry {
    /// The title of an error that brings only a line of text.
    pub(crate) fn title(&self) -> &'static str {
        match self {
            Self::SignIn(_) => signin::NOT_FINISHED,
            Self::Models(_) => "Model check did not finish",
        }
    }

    fn start(&self, error: &ErrorText, site: LoginSite) -> Step {
        if let Some(action @ (notice::Action::SignInAgain | notice::Action::UseAnotherApiKey)) = error.notice().and_then(|notice| notice.action)
            && let Self::SignIn(provider) | Self::Models(Catalog::Provider(provider)) = *self
        {
            return sign_in(provider, site, action == notice::Action::UseAnotherApiKey);
        }
        match *self {
            Self::SignIn(p) => sign_in(p, site, false),
            Self::Models(p) => load(p),
        }
    }
}

pub(crate) fn retry_label(error: &ErrorText) -> Option<&'static str> {
    error.notice().map_or(Some("Try again"), |notice| notice.action.map(notice::Action::label))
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
                *step = Step::Error(Retry::SignIn(provider), format!("{error} Try again to start a new sign-in.").into());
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
pub(crate) fn choose(
    recording: bool,
    external: LoginAccess<'_>,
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
        external.check_stop()?;
        if let Some(result) = probe.as_mut().map(Probe::take).transpose()?.flatten() {
            probe = None;
            list.checked(&result, report.is_some(), Instant::now());
            if let Step::External(operation, External::Checking(outcome)) = &mut step {
                step = match (*operation, outcome) {
                    (operation, Err(error)) => Step::External(operation, External::Failed(std::mem::take(error))),
                    (operation, Ok(())) => match after_external(operation, &result) {
                        // the installer's next step, where this site has one
                        Step::External(Operation::SignIn(tool), External::Offer) => tool_sign_in(tool, external.site, external.allowed),
                        next => next,
                    },
                };
            }
            report = Some(result);
            dirty = true;
        }
        if let Step::External(operation, External::Waiting(process)) = &mut step {
            let (changed, finished) = process.poll(*operation).unwrap_or((false, Some(false)));
            dirty |= changed;
            if let Some(success) = finished {
                let outcome = match operation {
                    _ if success => Ok(()),
                    Operation::Install => Err(process.install_error()),
                    Operation::SignIn(tool) => Err(process.sign_in_error(*tool)),
                };
                step = Step::External(*operation, External::Checking(outcome));
                probe = Some(Probe::start(check)?);
                dirty = true;
            }
        }
        let (changed, signed_in) = sign_in_frame.poll(&mut step);
        dirty |= changed;
        if let Some((p, api_key)) = signed_in {
            match after_sign_in(p, api_key, report.as_deref_mut(), external.site) {
                Break(start) => return Ok(start),
                Continue(next) => step = next,
            }
        }
        if let Step::Loading(p, fetch) = &step {
            let result = match fetch.result.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("The model check stopped. Try again.".into())),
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
            (Action::Move(_) | Action::Enter | Action::Select(_), Step::Routes) => {
                let Some(routes) = &report else { continue };
                let Some(route) = list.act(action, routes, probe.is_some(), Instant::now(), guard).map(|i| &routes[i]) else { continue };
                if let Route::Others = route {
                    let home = crate::platform::paths::collab_home()?;
                    step = Step::Endpoints(other_endpoints::Window::setup(home, recording));
                    continue;
                }
                match route.open(external.site, external.allowed) {
                    Break(start) => return Ok(start),
                    Continue(next) => step = next,
                }
            }
            (Action::BeginExternal, Step::External(operation @ Operation::SignIn(_), state @ External::Offer))
            | (Action::Install, Step::External(operation @ Operation::Install, state @ External::Offer))
                if external.allowed =>
            {
                external.check_stop()?;
                *state = match external.start(*operation) {
                    Ok(process) => External::Waiting(process),
                    Err(error) => External::Failed(error.to_string()),
                };
            }
            (Action::Endpoint(action), Step::Endpoints(window)) => {
                if window.act(action) {
                    step = Step::Routes;
                }
            }
            (Action::Recheck, Step::Routes | Step::Next(_) | Step::External(_, External::Failed(_))) if probe.is_none() => {
                probe = Some(Probe::start(check)?);
                step = Step::Routes;
                list.note = None;
                // say it checks before a fast check's result replaces it
                if let Some(report) = &report {
                    show(report, &list, true, &step)?;
                    dirty = false;
                }
            }
            (Action::Retry, Step::Error(retry, error)) if retry_label(error).is_some() => step = retry.start(error, external.site),
            _ => {}
        }
    }
}

fn after_external(operation: Operation, routes: &[Route]) -> Step {
    match operation {
        Operation::Install => {
            if routes.iter().any(|route| matches!(route, Route::Claude(ClaudeStatus::SignInRequired))) {
                Step::External(Operation::SignIn(Tool::Claude), External::Offer)
            } else if routes.iter().any(|route| matches!(route, Route::Claude(ClaudeStatus::Ready))) {
                Step::Routes
            } else {
                Step::External(operation, External::Failed("Could not find a working Claude Code installation.".into()))
            }
        }
        Operation::SignIn(tool) => {
            let ready = routes
                .iter()
                .any(|route| matches!((tool, route), (Tool::Claude, Route::Claude(ClaudeStatus::Ready)) | (Tool::Agy, Route::Antigravity(AgyStatus::Ready))));
            if ready { Step::Routes } else { Step::External(operation, External::Failed(String::new())) }
        }
    }
}

/// `p`'s sign-in ended well: start, or load its models. `routes` learn
/// the new credential, for an Esc back to them.
fn after_sign_in(p: Provider, api_key: bool, routes: Option<&mut [Route]>, site: LoginSite) -> ControlFlow<Start, Step> {
    let openai = p.access();
    // Saving a key does not displace an existing ChatGPT login.
    let next = if api_key { openai.start(p, site) } else { Continue(load(Catalog::Provider(p))) };
    if let Some(Route::Provider(_, previous)) = routes.and_then(|r| r.iter_mut().find(|route| matches!(route, Route::Provider(provider, _) if *provider == p)))
    {
        *previous = openai;
    }
    next
}

/// The credential works, but its list gives setup no model to start with.
fn no_model(title: &'static str, next: &'static str, action: notice::Action) -> ErrorText {
    Notice::new(title, next, notice::Detail { stage: "model list", status: None, code: None }, Some(action)).into()
}

fn api_start(provider: Provider, ids: Option<&[String]>) -> ControlFlow<Start, Step> {
    let another = |title, next| Continue(Step::Error(Retry::SignIn(provider), no_model(title, next, notice::Action::UseAnotherApiKey)));
    let Some(ids) = ids else {
        return another("This API key cannot list models", "Check model-list access for the key and its project, or use a key that can list models.");
    };
    // Use the same catalog order as /model, not the API response order.
    provider.api_models(Some(ids)).first().map_or_else(
        || another("No models were listed", "Check the project of the API key, or use another key."),
        |model| Break(Start::Model(provider.member_model(model.slug))),
    )
}

fn load(p: Catalog) -> Step {
    Fetch::start(p)
        .map_or_else(|e| Step::Error(Retry::Models(p), format!("Could not start the model check: {e}. Try again.").into()), |fetch| Step::Loading(p, fetch))
}

/// Explanations can widen a brand block only up to this many cells.
pub(crate) const BRAND_TEXT_WIDTH: u16 = 48;

pub(crate) fn brand_block_width(text: usize, controls: usize) -> u16 {
    text.min(usize::from(BRAND_TEXT_WIDTH)).max(controls).clamp(1, usize::from(u16::MAX)) as u16
}

pub(crate) fn sign_in_action(step: &mut Step, action: signin::Action, copy: impl FnOnce(&str)) -> Option<Action> {
    if let Some(process) = code_field(step) {
        return match action {
            signin::Action::Cancel => Some(Action::Back),
            signin::Action::Submit if process.says_stop() => Some(Action::Exit),
            signin::Action::Submit => {
                process.submit();
                Some(Action::Redraw)
            }
            signin::Action::Copy => {
                if let Some(link) = &process.link {
                    copy(&super::tsp::osc52(link));
                }
                None
            }
            _ => None,
        };
    }
    let Step::SignIn(window) = step else { return None };
    if matches!(action, signin::Action::Cancel) || matches!(action, signin::Action::Submit) && window.says_stop() {
        return Some(Action::Back);
    }
    if let Some(url) = window.act(action) {
        copy(&super::tsp::osc52(url));
    }
    None
}

pub(crate) fn key_action(step: &mut Step, key: KeyEvent, copy: impl FnOnce(&str)) -> Option<Action> {
    if let Step::SignIn(window) = step {
        return window.key(key).and_then(|action| sign_in_action(step, action, copy));
    }
    if let Some(process) = code_field(step) {
        return process.key(key).map_or(Some(Action::Redraw), |action| sign_in_action(step, action, copy));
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
        KeyCode::Char('a' | 'A') if routes => Some(Action::Select(Row::Antigravity)),
        KeyCode::Char('c' | 'C') if routes => Some(Action::Select(Row::Claude)),
        KeyCode::Char('o' | 'O') if routes => Provider::ALL.first().map(|p| Action::Select(Row::Provider(*p))),
        KeyCode::Char('e' | 'E') if routes => Some(Action::Select(Row::Others)),
        KeyCode::Char('r' | 'R') => Some(if matches!(step, Step::Error(..)) { Action::Retry } else { Action::Recheck }),
        KeyCode::Up if routes => Some(Action::Move(false)),
        KeyCode::Down if routes => Some(Action::Move(true)),
        KeyCode::Enter if routes => Some(Action::Enter),
        KeyCode::Enter if matches!(step, Step::External(Operation::SignIn(_), External::Offer)) => Some(Action::BeginExternal),
        KeyCode::Char('i' | 'I')
            if matches!(step, Step::External(Operation::Install, External::Offer))
                && (key.modifiers.is_empty() || (key.modifiers == KeyModifiers::SHIFT && key.code == KeyCode::Char('I'))) =>
        {
            Some(Action::Install)
        }
        _ => None,
    }
}

pub(crate) fn paste(step: &mut Step, text: String) -> Option<Action> {
    if let Some(process) = code_field(step) {
        process.paste(&text);
        return Some(Action::Redraw);
    }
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

pub(super) fn run(screen: StartScreen<'_>, site: LoginSite) -> io::Result<Start> {
    let external = LoginAccess::new(site, screen.stop());
    show(screen, check_routes, crate::platform::run::get().recording, external)
}

fn show(screen: StartScreen<'_>, check: fn(&AtomicBool) -> Vec<Route>, recording: bool, external: LoginAccess<'_>) -> io::Result<Start> {
    let recording = screen.in_tern() && recording;
    let screen = std::cell::RefCell::new(screen);
    let mut stop_command = super::trust::StopCommand::default();
    let result = choose(
        recording,
        external,
        check,
        GUARD,
        |routes, list, checking, step| draw(&mut screen.borrow_mut(), routes, list, checking, step),
        |step| {
            let mut screen = screen.borrow_mut();
            let input = match screen.next()? {
                StartInput::Input(input) => *input,
                StartInput::Idle => return Ok(None),
                StartInput::Redraw => return Ok(Some(Action::Redraw)),
                StartInput::Closed => return Ok(Some(Action::Exit)),
            };
            let copy = |osc: &str| screen.write_raw(osc.as_bytes());
            Ok(match input {
                Input::Msg(Msg::StopAll, _) => Some(Action::Exit),
                Input::Msg(Msg::Send(text), _) if text.trim() == "/stop" => Some(Action::Exit),
                Input::Msg(Msg::Setup(Action::SignIn(action)), _) => sign_in_action(step, action, copy),
                Input::Msg(Msg::Setup(action), _) => Some(action),
                Input::Msg(Msg::EndpointAction(action), _) => Some(Action::Endpoint(action)),
                Input::Msg(Msg::EndpointField(page, field, edit), _) => match step {
                    Step::Endpoints(window) => {
                        window.field_event(page, field, edit);
                        Some(Action::Redraw)
                    }
                    _ => None,
                },
                Input::Key(key) if key.name == "paste" => setup_paste(step, &mut stop_command, key.text.unwrap_or_default()),
                Input::Key(key) => super::tsp::key_event(&key).and_then(|key| setup_key(step, &mut stop_command, key, copy)),
                _ => None,
            })
        },
    );
    let closed = screen.into_inner().close();
    result.and_then(|start| closed.map(|()| start))
}

fn routes_view(head: &Head, routes: &[Route], list: &List, checking: bool) -> ui::View<Msg> {
    use super::tsp::keyed;
    let mut rows = ui::col().key("rows").role("collab.view.dialog.choices");
    for (i, route) in routes.iter().enumerate() {
        let row = route.row();
        let state = route.state();
        let selected = list.chosen == Some(i);
        rows = rows.child(
            ui::html::el("button")
                .key(format!("row-{i}"))
                .role(if selected { "collab.setup.provider.selected" } else { "collab.setup.provider" })
                .attr("aria-pressed", selected)
                .on_click(Msg::Setup(Action::Select(row)))
                .child(ui::html::span(route.title()).key("name").role("collab.setup.provider.name"))
                .child(ui::html::span(state.label()).key("state").role("collab.setup.provider.state").attr("data-state", state.mark()))
                .child(ui::kbd([row.letter().to_string()]).key("hint")),
        );
    }
    let (label, explanation) = list.selected(routes).map_or((None, CHOOSE), |route| {
        let (label, explanation) = route.offer();
        (Some(label), explanation)
    });
    let mut content = vec![rows.into(), ui::text(explanation).key("explanation").role("collab.setup.provider.hint").into()];
    if let Some(note) = list.note.as_deref().filter(|&note| note != explanation) {
        content.push(ui::text(note).key("note").role("collab.setup.provider.hint").into());
    }
    let primary = label.filter(|_| !checking).map(|label| keyed(label, KeyEvent::from(KeyCode::Enter)).key("main").on_click(Msg::Setup(Action::Enter)));
    let recheck = if checking { ui::button("Checking…").disabled(true) } else { keyed("Check again", letter('R')).on_click(Msg::Setup(Action::Recheck)) };
    StartScreen::dialog(
        Some(head),
        StartDialog {
            title: QUESTION,
            context: head.project(),
            notice: None,
            content,
            main: primary,
            danger: false,
            secondary: vec![recheck.key("recheck")],
            exit: keyed("Exit", ESC).key("back").on_click(Msg::Setup(Action::Back)),
            foot: Some(START_NOTE),
            wide: false,
        },
    )
}

fn draw(screen: &mut StartScreen<'_>, routes: &[Route], list: &List, checking: bool, step: &Step) -> io::Result<()> {
    use super::tsp::keyed;
    let field = match step {
        Step::SignIn(window) => window.shows_field().then_some(signin::SETUP_FIELD_ID),
        Step::Endpoints(window) => window.start_focus(),
        Step::External(_, External::Waiting(process)) => process.field().map(|_| signin::SETUP_FIELD_ID),
        _ => None,
    };
    let view = |head: &Head| {
        let button = |label, key, action| keyed(label, key).on_click(Msg::Setup(action));
        let mut content = Vec::new();
        let mut notice = None;
        let mut exit = "Back";
        let headline;
        let technical;
        let main = match step {
            Step::SignIn(window) => return window.start(head, |action| Msg::Setup(Action::SignIn(action))),
            Step::Endpoints(window) => return window.start(head),
            Step::Routes => return routes_view(head, routes, list, checking),
            Step::Next(text) => {
                content.push(ui::text(text.as_str()).key("next").into());
                Some(button("Check again", letter('R'), Action::Recheck).key("recheck"))
            }
            Step::External(operation, state) => {
                let detail = state.detail(*operation).filter(|text| !text.is_empty());
                headline = state.line(*operation);
                match state {
                    External::Offer => {
                        content.push(ui::text(headline).key("external").into());
                        if let Some(detail) = detail {
                            content.push(ui::text(detail).key("detail").into());
                        }
                        Some(match operation {
                            Operation::SignIn(_) => button("Sign in", KeyEvent::from(KeyCode::Enter), Action::BeginExternal).key("sign-in"),
                            Operation::Install => button("Install", letter('I'), Action::Install).key("install"),
                        })
                    }
                    External::Failed(_) => {
                        notice = Some(StartNotice { title: &headline, next: state.after_failure(*operation), detail });
                        Some(button("Check again", letter('R'), Action::Recheck).key("recheck"))
                    }
                    External::Waiting(_) | External::Checking(_) => {
                        exit = "Cancel";
                        content.push(ui::text(headline).key("external").into());
                        if let External::Waiting(process) = state
                            && let (Some(code), Some(link)) = (process.field(), &process.link)
                            && let Operation::SignIn(tool) = operation
                        {
                            Some(code_view(&mut content, *tool, code, link))
                        } else {
                            if let Some(detail) = detail {
                                content.extend([ui::text(EXTERNAL_FALLBACK).key("fallback").into(), ui::text(detail).key("detail").into()]);
                            }
                            None
                        }
                    }
                }
            }
            Step::Loading(..) => {
                content.push(ui::text("Checking models…").key("loading").into());
                None
            }
            Step::Error(retry, error) => {
                notice = Some(if let Some(error) = error.notice() {
                    technical = error.detail.to_string();
                    StartNotice { title: error.title, next: error.next, detail: Some(&technical) }
                } else {
                    StartNotice { title: retry.title(), next: error.as_str(), detail: None }
                });
                retry_label(error).map(|label| button(label, letter('R'), Action::Retry).key("retry"))
            }
        };
        StartScreen::dialog(
            Some(head),
            StartDialog {
                title: TITLE,
                context: head.project(),
                notice,
                content,
                main,
                danger: false,
                secondary: Vec::new(),
                exit: button(exit, ESC, Action::Back).key("back"),
                foot: None,
                wide: false,
            },
        )
    };
    screen.render(view, field)
}

/// The page's steps for a tool's sign-in, as the OpenAI window has them; its
/// button. The link has a button and no text: its state is this attempt's.
fn code_view(content: &mut Vec<tern_sdk::Node<Msg>>, tool: Tool, code: &external_login::Code, link: &str) -> ui::Button<Msg> {
    let msg = |action| Msg::Setup(Action::SignIn(action));
    let (open, copy) = signin::link_buttons(link, msg);
    let mut field = signin::field_of("Sign-in code", signin::readonly_field(code.shown()).placeholder("Paste sign-in code"));
    if code.refused {
        field = field.error(format!("{} did not accept this code. Copy the full code and paste it again.", tool.name()));
    }
    content.extend([
        ui::text("1. Open the sign-in page or copy its link, then sign in in the browser.").key("first").into(),
        super::tsp::buttons_row("links").child(open).child(copy).into(),
        ui::text("2. The page then shows a code. Copy it and paste it here.").key("second").into(),
        field.into(),
    ]);
    if code.sent() {
        content.push(ui::text("Checking the code…").key("verdict").into());
    }
    ui::button("Submit code").key("submit").disabled(!code.can_submit()).keys(["enter"]).on_click(msg(signin::Action::Submit))
}

pub(crate) fn setup_key(step: &mut Step, stop: &mut super::trust::StopCommand, key: KeyEvent, copy: impl FnOnce(&str)) -> Option<Action> {
    if matches!(step, Step::Routes | Step::External(..))
        && code_field(step).is_none()
        && !matches!(key.code, KeyCode::Esc)
        && !key.modifiers.contains(KeyModifiers::CONTROL)
        && let Some(stop) = stop.feed(key)
    {
        return stop.then_some(Action::Exit);
    }
    key_action(step, key, copy)
}

pub(crate) fn setup_paste(step: &mut Step, stop: &mut super::trust::StopCommand, text: String) -> Option<Action> {
    let stopped = if code_field(step).is_some() { text.trim() == "/stop" } else { matches!(step, Step::Routes | Step::External(..)) && stop.paste(&text) };
    if stopped { Some(Action::Exit) } else { paste(step, text) }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::{record_api_key, record_provider_choice, record_setup, record_step, show_offline};
#[cfg(all(test, unix))]
pub(super) use tests::{record_external, record_install};
