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

//! One sign-in window. It can run before the group has any members.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::harness::login::{BadAddress, Need, PastedAddress, Provider, SignInEvent, unwrapped};

const WAIT: Duration = Duration::from_secs(600);
const MAX_ADDRESS: usize = 16 * 1024;
/// The terminal's Open found no browser on collab's machine (SSH, no screen).
/// collab draws on Tern's screen: Tern, which can run on another machine,
/// opens the sign-in page, not collab (task 1024). Set as the screen starts.
static IN_TERN: AtomicBool = AtomicBool::new(false);

pub(super) fn in_tern(tern: bool) {
    IN_TERN.store(tern, Ordering::Relaxed);
}

const UNOPENED: &str = "The browser did not open on this computer. Copy the sign-in link and open it in your browser.";
const API_PROMPT: &str = "Enter an OpenAI API key. The OpenAI API bills usage separately.";
const API_INPUT: &str = "Enter or paste an API key";
const API_MASK: &str = "••••••••";
const API_RECORDING: &str = "This session records input. Open a session without TSP recording to enter an API key.";

#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Begin,
    ApiKey,
    Open,
    Copy,
    Submit,
    Cancel,
}

enum Event {
    Address(String, u16),
    Invalid(BadAddress),
    End(Result<String, String>),
}

struct Worker {
    paste: mpsc::Sender<String>,
    events: mpsc::Receiver<Event>,
    stop: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub(super) struct Window {
    pub(super) provider: Provider,
    first_member: bool,
    end: Instant,
    worker: Option<Worker>,
    address: Option<(String, u16)>,
    input: String,
    api_key: bool,
    submitted: bool,
    invalid: Option<BadAddress>,
    failure: Option<String>,
    /// The terminal's Open: whether the browser opened, when it is known.
    opening: Option<mpsc::Receiver<bool>>,
    /// The terminal's Open did not open a browser on this machine.
    unopened: bool,
    /// The sign-in page opens on collab's machine as it is known: in the
    /// terminal; Tern's Open opens it on Tern's machine (astra, task 1024).
    opens_here: bool,
    revision: u64,
    /// Why it opened: a waiting member's reason, else the user's ask.
    pub(super) need: Need,
}

pub(super) struct Group {
    pub(super) window: Window,
    pub(super) waiters: Vec<(usize, mpsc::Sender<()>)>,
}

impl super::App {
    pub(super) fn open_sign_in(&mut self, provider: Provider) {
        if self.sign_in.is_none() {
            self.sign_in = Some(Group { window: Window::new(provider), waiters: Vec::new() });
        }
    }

    pub(super) fn poll_sign_in(&mut self) {
        let Some(result) = self.sign_in.as_mut().and_then(|g| g.window.poll()) else { return };
        let Some(group) = self.sign_in.take() else { return };
        match result {
            Ok(note) => {
                for (_, reply) in group.waiters {
                    let _ = reply.send(());
                }
                self.info(note);
                // the sign-in read the plan's list: the members moved off
                // the wrapper fit it before what waited starts them
                self.fit_openai();
                // what waited for the sign-in goes now (task 1007)
                self.sign_state();
            }
            Err(error) => self.error(format!("{error} Try /login {} or run `collab login {}`.", group.window.provider.id(), group.window.provider.id())),
        }
    }

    pub(super) fn cancel_sign_in(&mut self) {
        if let Some(group) = self.sign_in.take() {
            self.info(format!("Sign-in canceled. Try /login {} or run `collab login {}`.", group.window.provider.id(), group.window.provider.id()));
        }
    }

    pub(super) fn remove_sign_in_waiter(&mut self, member: usize) {
        if let Some(group) = &mut self.sign_in {
            let had = !group.waiters.is_empty();
            group.waiters.retain(|(i, _)| *i != member);
            if had && group.waiters.is_empty() && !group.window.using_api_key() {
                self.sign_in = None;
            }
        }
    }

    /// The names of the members that wait for the sign-in.
    pub(super) fn sign_in_waiting(&self) -> Vec<&str> {
        self.sign_in.as_ref().map_or_else(Vec::new, |g| g.waiters.iter().map(|(i, _)| self.agents[*i].name.as_str()).collect())
    }

    pub(super) fn waits_for_sign_in(&self, name: &str) -> bool {
        self.sign_in.as_ref().is_some_and(|g| g.waiters.iter().any(|(i, _)| self.agents[*i].name == name))
    }
}

impl Window {
    pub(super) fn new(provider: Provider) -> Self {
        Self {
            provider,
            first_member: false,
            end: Instant::now() + WAIT,
            worker: None,
            address: None,
            input: String::new(),
            api_key: false,
            submitted: false,
            invalid: None,
            failure: None,
            opening: None,
            unopened: false,
            opens_here: !IN_TERN.load(Ordering::Relaxed),
            revision: 0,
            need: Need::Asked,
        }
    }

    pub(super) fn first_member(provider: Provider) -> Self {
        Self { first_member: true, ..Self::new(provider) }
    }

    pub(super) fn using_api_key(&self) -> bool {
        self.api_key
    }

    /// Changes only when input, worker progress, or the displayed timer changes.
    pub(super) fn frame_key(&self) -> (u64, Option<u64>) {
        (self.revision, self.address.as_ref().map(|_| self.minutes_left()))
    }

    #[cfg(test)]
    pub(super) fn expire(&mut self) {
        self.end = Instant::now();
    }

    pub(super) fn poll(&mut self) -> Option<Result<String, String>> {
        if !self.api_key && Instant::now() >= self.end {
            self.worker = None;
            return Some(Err("Sign-in timed out.".into()));
        }
        if let Some(opened) = self.opening.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.opening = None;
            self.unopened = !opened;
            self.revision += 1;
        }
        let worker = self.worker.as_ref()?;
        let result = loop {
            match worker.events.try_recv() {
                Ok(Event::Address(url, port)) => {
                    self.address = Some((url, port));
                    self.revision += 1;
                }
                Ok(Event::Invalid(why)) => {
                    self.invalid = Some(why);
                    self.submitted = false;
                    self.revision += 1;
                }
                Ok(Event::End(result)) => break result,
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => break Err("The sign-in worker stopped.".into()),
            }
        };
        self.worker = None;
        self.address = None;
        self.input = String::new();
        self.submitted = false;
        self.invalid = None;
        self.revision += 1;
        match result {
            Ok(note) => Some(Ok(note)),
            Err(error) => {
                self.failure = Some(error);
                None
            }
        }
    }

    pub(super) fn paste(&mut self, address: String) {
        if self.api_key && !self.submitted && !address.is_empty() {
            self.failure = if address.len() <= MAX_ADDRESS {
                self.input = address;
                None
            } else {
                self.input.clear();
                Some("The OpenAI API key is too long.".into())
            };
            self.revision += 1;
            return;
        }
        if self.address.is_some() && !self.submitted && !address.is_empty() {
            self.revision += 1;
            // A new address replaces a mistyped or already pasted one.
            // A continuation from a split paste still appends.
            if PastedAddress::callback_start(&address).is_some() {
                self.input.clear();
            }
            if self.input.len() + address.len() <= MAX_ADDRESS {
                self.input.push_str(&address);
                self.invalid = None;
            } else {
                self.input = String::new();
                self.invalid = Some(BadAddress::Long);
            }
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Esc => Some(Action::Cancel),
            KeyCode::Char('k') if !self.api_key && self.worker.is_none() && key.modifiers == KeyModifiers::CONTROL => Some(Action::ApiKey),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Copy),
            KeyCode::Char('o') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Open),
            KeyCode::Enter if self.worker.is_none() && !self.api_key => Some(Action::Begin),
            KeyCode::Enter => Some(Action::Submit),
            KeyCode::Backspace => {
                if self.input.pop().is_some() {
                    self.revision += 1;
                }
                None
            }
            KeyCode::Char(c)
                if (self.address.is_some() || self.api_key)
                    && !self.submitted
                    && self.input.len() < MAX_ADDRESS
                    && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.input.push(c);
                self.revision += 1;
                None
            }
            _ => None,
        }
    }

    /// Cancel is owned by the caller: drop the window to stop the worker.
    /// Copy returns only the authorization link, never the return address.
    pub(super) fn act(&mut self, action: Action) -> Option<&str> {
        match action {
            Action::ApiKey if self.worker.is_none() && !self.api_key => {
                self.failure = None;
                if !self.opens_here && std::env::var_os("TERN_TSP_RECORD").is_some() {
                    self.failure = Some(API_RECORDING.into());
                } else {
                    self.api_key = true;
                    self.input.clear();
                }
                self.revision += 1;
            }
            Action::Begin if self.worker.is_none() && !self.api_key => {
                self.failure = self.begin().err();
                self.revision += 1;
            }
            Action::Open => {
                if let (Some((url, _)), Some(worker)) = (&self.address, &self.worker) {
                    self.opening = Some(open(self.provider, url.clone(), Arc::clone(&worker.stop)));
                }
            }
            Action::Copy => return self.address.as_ref().map(|(url, _)| url.as_str()),
            Action::Submit if self.api_key && !self.submitted && !self.input.is_empty() => {
                self.failure = self.check_key().err();
                self.revision += 1;
            }
            Action::Submit if self.address.is_some() && !self.submitted => {
                if let Some(worker) = &self.worker {
                    self.invalid = None;
                    self.submitted = worker.paste.send(std::mem::take(&mut self.input)).is_ok();
                    self.revision += 1;
                }
            }
            _ => {}
        }
        None
    }

    fn begin(&mut self) -> Result<(), String> {
        let (paste, input) = mpsc::channel();
        let (output, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let provider = self.provider;
        let fetch_models = !self.first_member;
        let opens_here = self.opens_here;
        thread::Builder::new()
            .name("sign-in".into())
            .spawn(move || {
                let result = provider.sign_in(&input, &stopped, fetch_models, |event| match event {
                    SignInEvent::Address { url, port } => {
                        let _ = output.send(Event::Address(url.to_owned(), port));
                        if opens_here {
                            open(provider, url.to_owned(), Arc::clone(&stopped));
                        }
                    }
                    SignInEvent::InvalidAddress(why) => {
                        let _ = output.send(Event::Invalid(why));
                    }
                });
                let _ = output.send(Event::End(result));
            })
            .map_err(|e| format!("Could not start sign-in: {e}"))?;
        self.worker = Some(Worker { paste, events, stop });
        Ok(())
    }

    fn check_key(&mut self) -> Result<(), String> {
        let input = std::mem::take(&mut self.input);
        let (output, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        thread::Builder::new()
            .name("openai-key-check".into())
            .spawn(move || {
                let _ = output.send(Event::End(crate::harness::openai::api_key::save_here(input, &stopped)));
            })
            .map_err(|_| "Collab could not start the API key check.")?;
        self.worker = Some(Worker { paste: mpsc::channel().0, events, stop });
        self.submitted = true;
        Ok(())
    }

    /// The pasted address as the field shows it: a return address's start
    /// (http://127.0.0.1:port/auth/callback?), then • for the code and
    /// state, which are never shown; any other text is all •, as it can be
    /// a code alone (test2 #10468). With the length inside any paste
    /// wrappers, so a cut paste shows (semih #10462). None while it is empty.
    fn shown(&self) -> Option<(String, String)> {
        if self.input.is_empty() {
            return None;
        }
        let preview = PastedAddress::callback_start(&self.input).map_or_else(|| "••••••••".into(), |a| a.summary("?••••••••"));
        Some((preview, format!("{} characters", unwrapped(&self.input).chars().count())))
    }

    /// Who waits for the sign-in and why, then what the button does: the
    /// first screen's lines (fable #10481). `waiting` are the members'
    /// names.
    fn before(&self, waiting: &[&str]) -> [String; 2] {
        let name = self.provider.name();
        let page = if self.opens_here { format!("Your browser opens the {name} sign-in page.") } else { format!("Then open the {name} sign-in page.") };
        if self.first_member {
            return ["Sign in to start your first member.".into(), page];
        }
        let lack = match self.need {
            Need::Asked if waiting.is_empty() => return [format!("Sign in to {name}."), page],
            Need::Asked | Need::Missing => "is missing",
            Need::Ended => "can no longer be used",
        };
        let who = match waiting {
            [] => return [format!("The {name} sign-in {lack}."), page],
            [one] => format!("@{one} is waiting"),
            [some @ .., last] => format!("@{} and @{last} are waiting", some.join(", @")),
        };
        let messages = if waiting.len() == 1 { "message" } else { "messages" };
        let opens = if self.opens_here { "Your browser opens. " } else { "" };
        [format!("{who}: the {name} sign-in {lack}."), format!("{opens}After you sign in, collab continues the waiting {messages}.")]
    }

    fn minutes_left(&self) -> u64 {
        self.end.saturating_duration_since(Instant::now()).as_secs().div_ceil(60)
    }

    /// The steps once the sign-in page is known, and the time left.
    fn steps(&self, port: u16) -> [String; 3] {
        let left = self.minutes_left();
        [
            if self.opens_here {
                "1. Sign in in the browser. If the browser did not open, open the sign-in page or copy its link."
            } else {
                "1. Open the sign-in page or copy its link, then sign in in the browser."
            }
            .into(),
            format!("2. The browser then goes to 127.0.0.1:{port}. If it cannot connect, copy the address from the address bar and paste it here."),
            format!("This sign-in attempt ends in {left} min."),
        ]
    }

    /// The line under the field: why the last address was refused, or
    /// that it is checked.
    fn verdict(&self, port: u16) -> Option<(String, bool)> {
        match &self.invalid {
            Some(why) => Some((why.says(port), true)),
            None => self.submitted.then(|| ("Checking the return address…".into(), false)),
        }
    }

    pub(super) fn tern<M: Clone + Send + Sync + 'static>(&self, waiting: &[&str], msg: impl Fn(Action) -> M) -> tern_sdk::Node<M> {
        use tern_sdk::ui;
        let mut body = ui::col().key("body").gap(ui::Gap::Sm);
        // the link is not shown: its state is this attempt's (astra, task
        // 1006); Open and Copy take it
        if self.api_key {
            let mut field = ui::input().key("field").readonly(true).mono(true).placeholder(API_INPUT);
            if !self.input.is_empty() || self.submitted {
                field = field.text(API_MASK);
            }
            body = body
                .child(ui::text(API_PROMPT).key("why"))
                .child(field)
                .child(ui::button("Save API key").key("submit").disabled(self.input.is_empty() || self.submitted).on_click(msg(Action::Submit)));
            if self.submitted {
                body = body.child(ui::text("Checking the API key…").key("verdict"));
            }
            if let Some(failure) = &self.failure {
                body = body.child(ui::text(ui::span(failure.clone()).style(ui::Token::Error)).key("failure"));
            }
        } else if let Some((url, port)) = &self.address {
            let [first, second, left] = self.steps(*port);
            body = body
                .child(ui::text(first).key("first"))
                .child(
                    ui::row()
                        .key("links")
                        .gap(ui::Gap::Sm)
                        // Tern opens it on its own machine, which can be
                        // another than collab's (semih #10877, task 1024)
                        .child(
                            ui::button("Open sign-in page")
                                .key("open")
                                .href(url.clone())
                                .title("Open in your browser")
                                .actions(ui::Actions::new().click("open")),
                        )
                        .child(ui::button("Copy sign-in link").key("copy").on_click(msg(Action::Copy))),
                )
                .child(ui::text(second).key("second"));
            // a field the paste goes to, as the terminal's: Tern's keys
            // and pastes come to the window, not to the field
            let mut field = ui::input().key("field").readonly(true).mono(true).placeholder("Paste return address");
            if let Some((shown, count)) = self.shown() {
                field = field.text(shown).suffix(count);
            }
            body = body
                .child(field)
                .child(ui::button("Submit return address").key("submit").disabled(self.input.is_empty() || self.submitted).on_click(msg(Action::Submit)));
            if let Some((said, error)) = self.verdict(*port) {
                let span = ui::span(said);
                body = body.child(ui::text(if error { span.style(ui::Token::Error) } else { span }).key("verdict"));
            }
            body = body.child(ui::text(ui::span(left).style(ui::Token::Muted)).key("left"));
        } else if self.worker.is_some() {
            body = body.child(ui::text("Preparing sign-in…").key("prepare"));
        } else {
            let [why, then] = self.before(waiting);
            body = body.child(ui::text(why).key("why")).child(ui::text(then).key("then"));
            if let Some(failure) = &self.failure {
                body = body.child(ui::text(ui::span(failure.clone()).style(ui::Token::Error)).key("failure"));
            }
            body = body
                .child(ui::button("Sign in with ChatGPT").key("begin").variant(ui::ButtonVariant::Primary).on_click(msg(Action::Begin)))
                .child(ui::button("Use an API key").key("api-key").on_click(msg(Action::ApiKey)));
        }
        ui::overlay()
            .key("sign-in")
            .head("Sign in · OpenAI")
            .size(ui::OverlaySize::Md)
            .modal(true)
            .on_action("close", msg(Action::Cancel))
            .child(body)
            .end(ui::button("Cancel").key("cancel").on_click(msg(Action::Cancel)))
            .into()
    }

    pub(super) fn terminal(&self, waiting: &[&str], frame: &mut ratatui::Frame, mut hit: impl FnMut(ratatui::layout::Rect, Action)) {
        use ratatui::{
            layout::{Margin, Rect},
            style::{Color, Style},
            text::{Line, Span},
            widgets::{Block, Borders, Clear, Paragraph, Wrap},
        };
        let available = frame.area().inner(Margin { horizontal: 2, vertical: 1 });
        let height = available.height.min(if self.address.is_some() { 22 } else { 12 });
        let area = Rect { y: available.y + (available.height - height) / 2, height, ..available };
        if area.width < 4 || area.height < 4 {
            return;
        }
        let block = Block::default().borders(Borders::ALL).title(" Sign in · OpenAI ");
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let mut y = inner.y;
        let mut row = |text: Line<'_>, action| {
            let p = Paragraph::new(text).wrap(Wrap { trim: false });
            let h = (p.line_count(inner.width) as u16).min(inner.bottom().saturating_sub(y));
            if h == 0 {
                return;
            }
            let rect = Rect { y, height: h, ..inner };
            frame.render_widget(p, rect);
            if let Some(a) = action {
                hit(rect, a);
            }
            y += h;
        };
        let link = Style::default().fg(Color::Cyan);
        row(Line::styled(" Cancel [Esc] ", link), Some(Action::Cancel));
        row(Line::raw(""), None);
        if self.api_key {
            row(Line::raw(API_PROMPT), None);
            row(Line::styled(if self.input.is_empty() && !self.submitted { API_INPUT } else { API_MASK }, Style::default().bg(Color::DarkGray)), None);
            if self.submitted {
                row(Line::raw("Checking the API key…"), None);
            } else if !self.input.is_empty() {
                row(Line::styled(" Save API key [Enter] ", link), Some(Action::Submit));
            }
            if let Some(failure) = &self.failure {
                row(Line::styled(failure, Style::default().fg(Color::Red)), None);
            }
        } else if let Some((_, port)) = &self.address {
            let [first, second, left] = self.steps(*port);
            row(Line::raw(first), None);
            row(Line::styled(" Open sign-in page [Ctrl+O] ", link), Some(Action::Open));
            row(Line::styled(" Copy sign-in link [Ctrl+C] ", link), Some(Action::Copy));
            if self.unopened {
                row(Line::styled(UNOPENED, Style::default().fg(Color::Red)), None);
            }
            row(Line::raw(""), None);
            row(Line::raw(second), None);
            // the field: a bar the width of the window, less its count
            let bar = Style::default().bg(Color::DarkGray);
            let (text, count, style) = match self.shown() {
                Some((shown, count)) => (shown, count, bar.fg(Color::White)),
                None => ("Paste return address".into(), String::new(), bar.fg(Color::Gray).add_modifier(ratatui::style::Modifier::ITALIC)),
            };
            let width = (inner.width as usize).saturating_sub(count.chars().count() + 3).max(20);
            row(Line::from(vec![Span::styled(format!(" {text:<width$}"), style), Span::raw(format!("  {count}"))]), None);
            if !self.input.is_empty() && !self.submitted {
                row(Line::styled(" Submit return address [Enter] ", link), Some(Action::Submit));
            }
            if let Some((said, error)) = self.verdict(*port) {
                row(if error { Line::styled(said, Style::default().fg(Color::Red)) } else { Line::raw(said) }, None);
            }
            row(Line::raw(""), None);
            row(Line::styled(left, Style::default().fg(Color::DarkGray)), None);
        } else if self.worker.is_some() {
            row(Line::raw("Preparing sign-in…"), None);
        } else {
            for line in self.before(waiting) {
                row(Line::raw(line), None);
            }
            row(Line::raw(""), None);
            row(Line::styled(" Sign in with ChatGPT [Enter] ", link), Some(Action::Begin));
            row(Line::styled(" Use an API key [Ctrl+K] ", link), Some(Action::ApiKey));
            if let Some(failure) = &self.failure {
                row(Line::styled(failure, Style::default().fg(Color::Red)), None);
            }
        }
    }
}

/// Opens `url` in a browser on collab's machine, off the UI thread; whether
/// it opened comes on the receiver.
fn open(provider: Provider, url: String, stop: Arc<AtomicBool>) -> mpsc::Receiver<bool> {
    let (done, opened) = mpsc::channel();
    let _ = thread::Builder::new().name("browser".into()).spawn(move || done.send(provider.open(&url, &stop)));
    opened
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agents::AgentEvent,
        tui::{App, Ev, tsp::Msg},
    };

    #[test]
    #[ignore = "local sign-in frame measurement"]
    fn sign_in_choice_cost() {
        let window = Window::new(Provider::Codex);
        let draw = || std::hint::black_box(window.tern(&["ann", "bob"], |_| ()));
        drop(draw());
        let n: u64 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(12_000);
        let (allocs, bytes) = (crate::ALLOCS.load(Ordering::Relaxed), crate::ALLOC_BYTES.load(Ordering::Relaxed));
        let start = Instant::now();
        for _ in 0..n {
            drop(draw());
        }
        println!(
            "{:.1} allocs, {:.1} B, {:.1} ns per frame",
            (crate::ALLOCS.load(Ordering::Relaxed) - allocs) as f64 / n.max(1) as f64,
            (crate::ALLOC_BYTES.load(Ordering::Relaxed) - bytes) as f64 / n.max(1) as f64,
            start.elapsed().as_nanos() as f64 / n.max(1) as f64,
        );
    }

    fn waiting() -> (App, [mpsc::Receiver<()>; 2]) {
        let mut app = App::offline(&["ann", "bob"]);
        let replies = std::array::from_fn(|i| {
            let (reply, rx) = mpsc::channel();
            app.agent_event(i, AgentEvent::LoginNeeded(Provider::Codex, Need::Missing, reply));
            rx
        });
        assert_eq!(app.sign_in.as_ref().unwrap().waiters.len(), 2);
        (app, replies)
    }

    fn attach(app: &mut App) -> (Arc<AtomicBool>, mpsc::Sender<Event>, mpsc::Receiver<String>) {
        let stop = Arc::new(AtomicBool::new(false));
        let (paste, returned) = mpsc::channel();
        let (send, events) = mpsc::channel();
        app.sign_in.as_mut().unwrap().window.worker = Some(Worker { stop: Arc::clone(&stop), paste, events });
        (stop, send, returned)
    }

    #[test]
    fn the_api_key_stays_in_the_sign_in_window_and_a_refusal_keeps_it_open() {
        let mut app = App::offline(&["ann"]);
        app.input.set("keep the draft".into());
        app.open_sign_in(Provider::Codex);
        let tern = |app: &App| serde_json::to_string(&app.sign_in.as_ref().unwrap().window.tern(&[], |_| ()).to_json()).unwrap();
        let view = tern(&app);
        assert!(view.contains("Sign in with ChatGPT") && view.contains("Use an API key"));
        let window = &mut app.sign_in.as_mut().unwrap().window;
        window.opens_here = true;
        app.key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        let secret = "sk-test-1045-hidden";
        app.handle(Ev::Paste(secret.into()));
        let view = tern(&app);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let frame = crate::tui::buffer_text(term.backend().buffer(), false);
        assert!(view.contains(API_MASK) && frame.contains(API_MASK));
        assert!(!view.contains(secret) && !frame.contains(secret));
        assert_eq!(app.sign_in.as_ref().unwrap().window.input, secret);
        assert!(app.entries.iter().all(|e| !e.text.contains(secret)));
        let (_, send, _) = attach(&mut app);
        send.send(Event::End(Err("OpenAI did not accept the API key (HTTP 401).".into()))).unwrap();
        app.poll_sign_in();
        let view = tern(&app);
        assert!(view.contains("HTTP 401") && !view.contains(secret));
        assert!(app.sign_in.as_ref().unwrap().window.input.is_empty());
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.sign_in.is_none());
        assert_eq!(app.input.text(), "keep the draft");
    }

    #[test]
    fn an_expired_plan_window_or_departing_waiter_does_not_expose_api_input() {
        let (mut app, _) = waiting();
        app.input.set("keep the draft".into());
        let window = &mut app.sign_in.as_mut().unwrap().window;
        window.opens_here = true;
        window.act(Action::ApiKey);
        window.expire();
        app.poll_sign_in();
        app.remove_sign_in_waiter(0);
        app.remove_sign_in_waiter(1);
        app.handle(Ev::Paste("sk-test-do-not-send".into()));
        app.key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        assert_eq!(app.sign_in.as_ref().unwrap().window.input, "sk-test-do-not-send1");
        assert_eq!(app.input.text(), "keep the draft");
        assert!(app.entries.iter().all(|entry| !entry.text.contains("sk-test-do-not-send")));
    }

    #[test]
    fn one_window_masks_paste_and_only_a_success_wakes_both_members() {
        let (mut app, replies) = waiting();
        app.input.set("keep the draft".into());
        let (_, send, returned) = attach(&mut app);
        let link = "http://127.0.0.1:55444/authorize?state=LINKSTATE";
        send.send(Event::Address(link.into(), 1455)).unwrap();
        app.poll_sign_in();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let tern = |app: &App| serde_json::to_string(&app.sign_in.as_ref().unwrap().window.tern(&[], |_| ()).to_json()).unwrap();
        // the link's state is the attempt's: neither front end shows it,
        // Copy gives it (astra, task 1006)
        term.draw(|f| app.draw(f)).unwrap();
        let frame = crate::tui::buffer_text(term.backend().buffer(), false);
        assert!(!frame.contains("LINKSTATE"), "{frame}");
        // Tern gets it only as Open's link, which Tern opens on its own
        // machine: no event comes to collab, no browser starts here (task 1024)
        let tree = app.sign_in.as_ref().unwrap().window.tern(&[], |_| ()).to_json();
        let button = &tree["c"][0]["c"][1]["c"][0]["p"];
        assert_eq!((&button["key"], &button["href"], &button["actions"]), (&"open".into(), &link.into(), &serde_json::json!({"click": "open"})));
        assert_eq!(tern(&app).matches("LINKSTATE").count(), 1);
        // the terminal opens it here, and says so when no browser opened
        let window = &mut app.sign_in.as_mut().unwrap().window;
        let (done, opening) = mpsc::channel();
        window.opening = Some(opening);
        done.send(false).unwrap();
        assert!(window.poll().is_none() && window.unopened);
        term.draw(|f| app.draw(f)).unwrap();
        assert!(crate::tui::buffer_text(term.backend().buffer(), false).contains("did not open on this computer"));
        assert!(!frame.contains("[Enter]"), "{frame}");
        assert_eq!(app.sign_in.as_mut().unwrap().window.act(Action::Copy), Some(link));
        let return_address = "http://127.0.0.1:1455/auth/callback?state=test&code=HIDDEN";
        app.handle(Ev::Paste(return_address.into()));
        term.draw(|f| app.draw(f)).unwrap();
        let frame = crate::tui::buffer_text(term.backend().buffer(), false);
        assert!(frame.contains("••••••••") && frame.contains("waits for the user") && !frame.contains("HIDDEN"), "{frame}");
        // its start shows, and its length; not its state (semih #10462)
        let count = format!("{} characters", return_address.len());
        assert!(frame.contains("http://127.0.0.1:1455/auth/callback?••••••••") && frame.contains(&count) && !frame.contains("state=test"), "{frame}");
        assert!(!tern(&app).contains("HIDDEN") && !tern(&app).contains("state=test"));
        // the terminal says which key sends it
        assert!(frame.contains("Submit return address [Enter]"), "{frame}");
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(returned.try_recv().unwrap(), return_address);
        send.send(Event::Invalid(BadAddress::Attempt)).unwrap();
        app.poll_sign_in();
        assert_eq!(app.sign_in.as_ref().unwrap().window.invalid, Some(BadAddress::Attempt));
        term.draw(|f| app.draw(f)).unwrap();
        let frame = crate::tui::buffer_text(term.backend().buffer(), false);
        assert!(frame.contains("does not match this attempt"), "{frame}");
        send.send(Event::End(Err("the sign-in's code was refused".into()))).unwrap();
        app.poll_sign_in();
        assert!(app.sign_in.as_ref().unwrap().window.failure.is_some());
        assert!(replies.iter().all(|rx| rx.try_recv() == Err(mpsc::TryRecvError::Empty)));
        let (_, send, _) = attach(&mut app);
        send.send(Event::End(Ok("Signed in.".into()))).unwrap();
        app.poll_sign_in();
        assert!(app.sign_in.is_none());
        for rx in replies {
            assert_eq!(rx.try_recv(), Ok(()));
            assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        }
        app.handle(Ev::Paste("<https://localhost:1455/auth/callback/?state=test&code=HIDDEN>".into()));
        assert_eq!(app.input.text(), "keep the draft");
        assert!(app.sign_in.is_none());
        assert!(app.sent.is_empty() && app.pasted.is_empty());
        assert!(app.entries.iter().any(|e| e.text == crate::harness::login::CLOSED_ADDRESS));
        assert!(!app.entries.iter().any(|e| e.text.contains("HIDDEN") || e.detail.contains("HIDDEN")));
    }

    #[test]
    fn a_late_multiline_return_address_does_not_reach_the_composer_or_history() {
        let paste = "\x1b[200~<https://localhost:1455/auth/callback/?code=HIDDEN\n&state=HIDDEN>\x1b[201~";
        for tern in [false, true] {
            let mut app = App::offline(&["ann"]);
            app.tern = tern;
            app.input.set("keep the draft".into());
            if tern {
                app.on_msg(super::super::tsp::Msg::Edit(0, 0, paste.into(), 0, 14));
                app.on_msg(super::super::tsp::Msg::Send(paste.into()));
            }
            app.handle(Ev::Paste(paste.into()));
            app.submit(paste);
            assert_eq!(app.input.text(), "keep the draft");
            assert!(app.sent.is_empty() && app.pasted.is_empty() && app.sign_in.is_none());
            assert!(app.entries.iter().any(|e| e.text == crate::harness::login::CLOSED_ADDRESS));
            assert!(app.entries.iter().all(|e| !e.text.contains("HIDDEN") && !e.detail.contains("HIDDEN")));
        }
    }

    #[test]
    fn frame_changes_on_worker_progress_input_and_timer() {
        let mut window = Window::first_member(Provider::Codex);
        let (send, events) = mpsc::channel();
        let (paste, _receive) = mpsc::channel();
        window.worker = Some(Worker { paste, events, stop: Arc::new(AtomicBool::new(false)) });
        let before = window.frame_key();
        send.send(Event::Address("http://127.0.0.1:1/authorize".into(), 1455)).unwrap();
        assert!(window.poll().is_none());
        assert_ne!(window.frame_key(), before);

        window.end = Instant::now() + Duration::from_secs(125);
        let address = window.frame_key();
        window.paste("not an address".into());
        assert_ne!(window.frame_key(), address);
        let pasted = window.frame_key();
        window.end -= Duration::from_secs(60);
        assert_eq!(window.frame_key(), (pasted.0, Some(2)));
        let timer = window.frame_key();
        send.send(Event::Invalid(BadAddress::Other("14 characters".into()))).unwrap();
        assert!(window.poll().is_none());
        assert_ne!(window.frame_key(), timer);
    }

    #[test]
    fn only_a_return_address_s_start_shows_and_a_paste_in_parts_is_whole() {
        // test2 #10468: a code alone, a user name or another host shows as • only
        let mut w = Window::new(Provider::Codex);
        w.address = Some(("http://127.0.0.1:1/authorize".into(), 1455));
        let shown = |w: &mut Window, text: &str| {
            w.input.clear();
            w.paste(text.into());
            w.shown().unwrap()
        };
        let start = "http://127.0.0.1:1455/auth/callback?••••••••";
        let callback = "localhost:1455/auth/callback?code=SECRET&state=S";
        for text in [callback.into(), format!("'{callback}'"), format!("\r\n<{callback}>\r\n"), format!("\x1b[200~\"{callback}\"\x1b[201~")] {
            assert_eq!(shown(&mut w, &text), (start.into(), "48 characters".into()));
        }
        for other in ["SECRET-CODE", "http://user:SECRET@127.0.0.1:1455/auth/callback?code=x", "http://example.test/auth/callback?code=SECRET", "SECRET?code=x"]
        {
            let (said, count) = shown(&mut w, other);
            assert_eq!(said, "••••••••", "{other}");
            assert_eq!(count, format!("{} characters", other.chars().count()));
        }
        // a paste in parts is added up, not the last part alone
        w.input.clear();
        for part in ["http://127.0.0.1:1455/auth/", "callback?code=c&state=s"] {
            w.paste(part.into());
        }
        assert_eq!(w.input, "http://127.0.0.1:1455/auth/callback?code=c&state=s");
        let address = "https://localhost:1455/auth/callback/?code=C2&state=S2";
        w.input = "x".into();
        w.paste(address.into());
        assert_eq!(w.input, address);
        w.paste(address.into());
        assert_eq!(w.input, address);
    }

    #[test]
    fn the_first_screen_says_who_waits_why_and_what_comes() {
        // fable #10481
        let mut w = Window::new(Provider::Codex);
        assert_eq!(
            w.before(&["test2"]),
            ["@test2 is waiting: the ChatGPT sign-in is missing.", "Your browser opens. After you sign in, collab continues the waiting message."]
        );
        assert_eq!(w.before(&["ann", "bob", "cy"])[0], "@ann, @bob and @cy are waiting: the ChatGPT sign-in is missing.");
        assert!(w.before(&["ann", "bob"])[1].ends_with("the waiting messages."));
        w.need = Need::Ended;
        assert_eq!(w.before(&["ann"])[0], "@ann is waiting: the ChatGPT sign-in can no longer be used.");
        let [first, second, left] = w.steps(1455);
        assert!(
            first.starts_with("1. Sign in in the browser.") && second.contains("127.0.0.1:1455") && left == "This sign-in attempt ends in 10 min.",
            "{left}"
        );
        // in Tern the browser does not open by itself: the person opens it
        // (task 1024)
        w.opens_here = false;
        assert_eq!(w.before(&["ann"])[1], "After you sign in, collab continues the waiting message.");
        assert_eq!(w.steps(1455)[0], "1. Open the sign-in page or copy its link, then sign in in the browser.");
        assert_eq!(Window::first_member(Provider::Codex).before(&[])[1], "Your browser opens the ChatGPT sign-in page.");
    }

    /// astra, task 1006: the window says why it opened, from where it
    /// opened: /login is the user's ask, whatever is kept; a member's
    /// request brings its own reason.
    #[test]
    fn the_window_says_why_it_opened() {
        let mut app = App::offline(&["ann"]);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let mut frame = |app: &App| {
            term.draw(|f| app.draw(f)).unwrap();
            crate::tui::buffer_text(term.backend().buffer(), false)
        };
        app.submit("/login codex");
        let shown = frame(&app);
        assert!(shown.contains("Sign in to ChatGPT.") && !shown.contains("expired") && !shown.contains("missing"), "{shown}");
        let (reply, _rx) = mpsc::channel();
        app.agent_event(0, AgentEvent::LoginNeeded(Provider::Codex, Need::Ended, reply));
        let shown = frame(&app);
        assert!(shown.contains("@ann is waiting: the ChatGPT sign-in can no longer be used."), "{shown}");
        app.key(KeyEvent::from(KeyCode::Esc));
        let (reply, _rx) = mpsc::channel();
        app.agent_event(0, AgentEvent::LoginNeeded(Provider::Codex, Need::Missing, reply));
        let shown = frame(&app);
        assert!(shown.contains("@ann is waiting: the ChatGPT sign-in is missing."), "{shown}");
    }

    #[test]
    fn stopping_one_member_keeps_the_other_waiting_for_the_same_sign_in() {
        for tern in [false, true] {
            let (mut app, [ann, bob]) = waiting();
            let (stop, send, _) = attach(&mut app);
            if tern {
                app.on_msg(Msg::Stop("ann".into()));
            } else {
                app.submit("/stop @ann");
            }
            assert_eq!(ann.try_recv(), Err(mpsc::TryRecvError::Disconnected));
            assert_eq!(bob.try_recv(), Err(mpsc::TryRecvError::Empty));
            assert!(!stop.load(Ordering::Acquire));
            send.send(Event::End(Ok("Signed in.".into()))).unwrap();
            app.poll_sign_in();
            assert!(app.sign_in.is_none());
            assert_eq!(bob.try_recv(), Ok(()));
            assert_eq!(bob.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        }
    }

    #[test]
    fn stopping_the_last_waiter_closes_the_sign_in() {
        let (mut app, [ann, bob]) = waiting();
        let (stop, _, _) = attach(&mut app);
        app.submit("/stop @ann @bob");
        assert!(app.sign_in.is_none());
        assert!(stop.load(Ordering::Acquire));
        for reply in [ann, bob] {
            assert_eq!(reply.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        }
    }

    #[test]
    fn cancel_stop_restart_and_shutdown_drop_sign_in_replies() {
        let (mut app, replies) = waiting();
        app.key(KeyEvent::from(KeyCode::Esc));
        let assert_closed = |replies: [mpsc::Receiver<()>; 2]| {
            for rx in replies {
                assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
            }
        };
        assert_closed(replies);
        for how in 0..4 {
            let (mut app, replies) = waiting();
            let (stop, send, _) = attach(&mut app);
            send.send(Event::End(Ok("Too late".into()))).unwrap();
            match how {
                0 => app.key(KeyEvent::from(KeyCode::Esc)),
                1 => {
                    app.on_msg(Msg::StopAll);
                }
                2 => app.handle(Ev::Built(Ok(()))),
                _ => drop(app),
            }
            assert!(stop.load(Ordering::Acquire));
            assert_closed(replies);
        }
    }
}
