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

use super::prompt::typed;
use crate::harness::sign_in::{BadAddress, PastedAddress, SignInEvent, unwrapped};
use crate::runtime::member::sign_in::{Need, Provider};

const WAIT: Duration = Duration::from_secs(600);
const MAX_ADDRESS: usize = 16 * 1024;
/// The terminal's Open found no browser on collab's machine (SSH, no screen).
const UNOPENED: &str = "The browser did not open on this computer. Copy the sign-in link and open it in your browser.";
/// What comes before the tunnel command, with a browser on another computer.
const TUNNEL: &str = "With no paste: before you open the link, connect with";
const API_PROMPT: &str = "Enter an OpenAI API key. The OpenAI API bills usage separately.";
const SETUP_API_PROMPT: &str = "Enter an API key to start 3 members. OpenAI bills API usage separately.";
const API_INPUT: &str = "Enter or paste an API key";
const API_MASK: &str = "••••••••";
const API_TOO_LONG: &str = "The API key is too long. Paste a shorter key or edit the field.";
const API_RECORDING: &str = "This session records input. Open a session without TSP recording to enter an API key.";
/// The Tern id of the window's field: in the overlay, and in the first
/// setup's screen, which draws the window's body.
pub(super) const FIELD_ID: &str = "layer.sign-in.body.field.input";
pub(super) const SETUP_FIELD_ID: &str = "main.setup.body.field.input";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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
    threads: Vec<thread::JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for worker in self.threads.drain(..) {
            let _ = worker.join();
        }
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
    /// terminal; Tern's Open opens it on Tern's machine.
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
            self.sign_in = Some(Group { window: Window::new(provider, self.in_tern), waiters: Vec::new() });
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
                // what waited for the sign-in goes now
                self.sign_state();
            }
            Err(error) => self.error(format!("{error} To try again, use /login {}.", group.window.provider.command())),
        }
    }

    pub(super) fn cancel_sign_in(&mut self) {
        if let Some(group) = self.sign_in.take() {
            self.info(format!("Sign-in canceled. To sign in later, use /login {}.", group.window.provider.command()));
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
    pub(super) fn new(provider: Provider, in_tern: bool) -> Self {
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
            // Tern can run on another machine. It opens the sign-in page there.
            opens_here: !in_tern,
            revision: 0,
            need: Need::Asked,
        }
    }

    pub(super) fn first_member(provider: Provider, in_tern: bool) -> Self {
        Self { first_member: true, ..Self::new(provider, in_tern) }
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
                Some(API_TOO_LONG.into())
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
                    if self.api_key && self.failure.as_deref() == Some(API_TOO_LONG) {
                        self.failure = None;
                    }
                    self.revision += 1;
                }
                None
            }
            KeyCode::Char(c) if (self.address.is_some() || self.api_key) && !self.submitted && typed(key.modifiers) => {
                if self.input.len() + c.len_utf8() <= MAX_ADDRESS {
                    if self.api_key && self.input.is_empty() && self.failure.as_deref() == Some(API_TOO_LONG) {
                        self.failure = None;
                    }
                    self.input.push(c);
                    self.revision += 1;
                } else if self.api_key && self.failure.as_deref() != Some(API_TOO_LONG) {
                    self.failure = Some(API_TOO_LONG.into());
                    self.revision += 1;
                }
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
                if !self.opens_here && crate::platform::run::get().recording {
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
                if let (Some((url, _)), Some(worker)) = (&self.address, &mut self.worker) {
                    let (opened, thread) = open(self.provider, url.clone(), Arc::clone(&worker.stop));
                    self.opening = Some(opened);
                    worker.threads.retain(|thread| !thread.is_finished());
                    worker.threads.extend(thread);
                }
            }
            Action::Copy => return self.address.as_ref().map(|(url, _)| url.as_str()),
            Action::Submit if self.api_key && self.can_save_key() => {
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
        let worker = crate::platform::log::spawn(thread::Builder::new().name("sign-in".into()), move || {
            let mut opener = None;
            let result = provider.sign_in(&input, &stopped, fetch_models, |event| match event {
                SignInEvent::Address { url, port } => {
                    let _ = output.send(Event::Address(url.to_owned(), port));
                    if opens_here && opener.is_none() {
                        opener = open(provider, url.to_owned(), Arc::clone(&stopped)).1;
                    }
                }
                SignInEvent::InvalidAddress(why) => {
                    let _ = output.send(Event::Invalid(why));
                }
            });
            if let Some(worker) = opener {
                let _ = worker.join();
            }
            let _ = output.send(Event::End(result));
        })
        .map_err(|e| format!("Could not start sign-in: {e}"))?;
        self.worker = Some(Worker { paste, events, stop, threads: vec![worker] });
        Ok(())
    }

    fn check_key(&mut self) -> Result<(), String> {
        let input = std::mem::take(&mut self.input);
        let (output, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let provider = self.provider;
        let worker = crate::platform::log::spawn(thread::Builder::new().name("openai-key-check".into()), move || {
            let _ = output.send(Event::End(provider.save_key(input, &stopped)));
        })
        .map_err(|_| "Collab could not start the API key check.")?;
        self.worker = Some(Worker { paste: mpsc::channel().0, events, stop, threads: vec![worker] });
        self.submitted = true;
        Ok(())
    }

    fn can_save_key(&self) -> bool {
        !self.input.is_empty() && !self.submitted && self.failure.as_deref() != Some(API_TOO_LONG)
    }

    /// The input as the field shows it: a return address's start
    /// (http://127.0.0.1:port/auth/callback?), then • for the code and
    /// state, which are never shown; any other text is all •, as it can be
    /// a code alone. An API key never shows a prefix. Count the characters
    /// inside paste wrappers. None while the field is empty.
    fn shown(&self) -> Option<(String, String)> {
        if self.input.is_empty() {
            return None;
        }
        let preview = if self.api_key {
            API_MASK.into()
        } else {
            PastedAddress::callback_start(&self.input).map_or_else(|| API_MASK.into(), |a| a.summary("?••••••••"))
        };
        let limit = if self.api_key && self.input.len() == MAX_ADDRESS { " · limit reached" } else { "" };
        Some((preview, format!("{} characters{limit}", unwrapped(&self.input).chars().count())))
    }

    /// The field Tern draws the input in: readonly, as Tern would draw a
    /// typed key before collab can mask it; keys and pastes come to the
    /// window. The caret stays after what the field shows.
    fn field<M>(&self) -> tern_sdk::ui::Input<M> {
        let mut field = tern_sdk::ui::input().key("input").readonly(true).mono(true);
        if let Some((shown, count)) = self.shown() {
            field = field.cursor(shown.encode_utf16().count()).text(shown).suffix(count);
        }
        field
    }

    /// Whether the window shows its field, which has the keys: the
    /// overlay's `FIELD_ID`, or `SETUP_FIELD_ID` in the first setup.
    pub(super) fn shows_field(&self) -> bool {
        self.api_key || self.address.is_some()
    }

    /// Who waits for the sign-in and why, then what the button does: the
    /// first screen's lines. `waiting` are the members'
    /// names.
    fn before(&self, waiting: &[&str]) -> [String; 2] {
        let name = self.provider.name();
        let page = if self.opens_here { format!("Your browser opens the {name} sign-in page.") } else { format!("Then open the {name} sign-in page.") };
        if self.first_member {
            return ["Sign in to start 3 members.".into(), page];
        }
        let lack = match self.need {
            Need::Asked if waiting.is_empty() => return [format!("Sign in to {name}."), page],
            Need::Asked | Need::Missing => "is missing",
            Need::Ended => "can no longer be used",
        };
        let ended = "To use an API key, close this window and enter /logout openai --chatgpt.";
        let who = match waiting {
            [] => return [format!("The {name} sign-in {lack}."), if self.need == Need::Ended { ended.into() } else { page }],
            [one] => format!("@{one} is waiting"),
            [some @ .., last] => format!("@{} and @{last} are waiting", some.join(", @")),
        };
        let messages = if waiting.len() == 1 { "message" } else { "messages" };
        let opens = if self.opens_here { "Your browser opens. " } else { "" };
        let next = if self.need == Need::Ended { ended.into() } else { format!("{opens}After you sign in, collab continues the waiting {messages}.") };
        [format!("{who}: the {name} sign-in {lack}."), next]
    }

    fn minutes_left(&self) -> u64 {
        self.end.saturating_duration_since(Instant::now()).as_secs().div_ceil(60)
    }

    fn api_prompt(&self) -> &'static str {
        if self.first_member { SETUP_API_PROMPT } else { API_PROMPT }
    }

    /// The steps once the sign-in page is known, the tunnel command that
    /// spares a browser elsewhere the paste (after TUNNEL), and the time left.
    fn steps(&self, port: u16) -> [String; 4] {
        let left = self.minutes_left();
        [
            if self.opens_here {
                "1. Sign in in the browser. If the browser did not open, open the sign-in page or copy its link."
            } else {
                "1. Open the sign-in page or copy its link, then sign in in the browser."
            }
            .into(),
            format!(
                "2. The browser then goes to 127.0.0.1:{port}. On another computer, that page does not open. This is expected: copy the address from the address bar and paste it here."
            ),
            format!("ssh -L {port}:127.0.0.1:{port} HOST"),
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

    pub(super) fn tern_body<M: Clone + Send + Sync + 'static>(&self, waiting: &[&str], msg: impl Fn(Action) -> M) -> tern_sdk::ui::Col<M> {
        use tern_sdk::ui;
        let mut body = ui::col().key("body").gap(ui::Gap::Sm);
        // the link is not shown: its state is this attempt's; Open and Copy take it
        if self.api_key {
            let mut field = self.field().placeholder(API_INPUT);
            if self.input.is_empty() && self.submitted {
                field = field.text(API_MASK);
            }
            body = body
                .child(ui::text(self.api_prompt()).key("why"))
                .child(field_of("API key", field))
                .child(ui::button("Save API key").key("submit").disabled(!self.can_save_key()).keys(["enter"]).on_click(msg(Action::Submit)));
            if self.submitted {
                body = body.child(ui::text("Checking the API key…").key("verdict"));
            }
            if let Some(failure) = &self.failure {
                body = body.child(ui::text(ui::span(failure.clone()).style(ui::Token::Error)).key("failure"));
            }
        } else if let Some((url, port)) = &self.address {
            let [first, second, tunnel, left] = self.steps(*port);
            body = body
                .child(ui::text(first).key("first"))
                .child(
                    ui::row()
                        .key("links")
                        .gap(ui::Gap::Sm)
                        // Tern opens it on its own machine, which can be
                        // another than collab's; Ctrl+O opens it on
                        // collab's, so it draws no keycap
                        .child(
                            ui::button("Open sign-in page")
                                .key("open")
                                .href(url.clone())
                                .title("Open in your browser")
                                .actions(ui::Actions::new().click("open")),
                        )
                        .child(ui::button("Copy sign-in link").key("copy").keys(["ctrl", "C"]).on_click(msg(Action::Copy))),
                )
                .child(ui::text(second).key("second"));
            // a field the paste goes to, as the terminal's: Tern's keys
            // and pastes come to the window, not to the field
            let field = self.field().placeholder("Paste return address");
            body = body.child(field_of("Return address", field)).child(
                ui::button("Submit return address")
                    .key("submit")
                    .disabled(self.input.is_empty() || self.submitted)
                    .keys(["enter"])
                    .on_click(msg(Action::Submit)),
            );
            if let Some((said, error)) = self.verdict(*port) {
                let span = ui::span(said);
                body = body.child(ui::text(if error { span.style(ui::Token::Error) } else { span }).key("verdict"));
            }
            body = body
                .child(ui::text(TUNNEL).key("tunnel"))
                .child(ui::text(ui::span(tunnel).style(ui::Token::Code)).key("command"))
                .child(ui::text(ui::span(left).style(ui::Token::Muted)).key("left"));
        } else if self.worker.is_some() {
            body = body.child(ui::text("Preparing sign-in…").key("prepare"));
        } else {
            let [why, then] = self.before(waiting);
            body = body.child(ui::text(why).key("why")).child(ui::text(then).key("then"));
            if let Some(failure) = &self.failure {
                body = body.child(ui::text(ui::span(failure.clone()).style(ui::Token::Error)).key("failure"));
            }
            body = body
                .child(ui::button("Sign in with ChatGPT").key("begin").variant(ui::ButtonVariant::Primary).keys(["enter"]).on_click(msg(Action::Begin)))
                .child(ui::button("Use an API key").key("api-key").keys(["ctrl", "K"]).on_click(msg(Action::ApiKey)));
        }
        body
    }

    pub(super) fn tern<M: Clone + Send + Sync + 'static>(&self, waiting: &[&str], msg: impl Fn(Action) -> M) -> tern_sdk::Node<M> {
        use tern_sdk::ui;
        ui::overlay()
            .key("sign-in")
            .head("Sign in · OpenAI")
            .size(ui::OverlaySize::Md)
            .modal(true)
            .on_action("close", msg(Action::Cancel))
            .child(self.tern_body(waiting, &msg))
            .end(ui::button("Cancel").key("cancel").keys(["esc"]).on_click(msg(Action::Cancel)))
            .into()
    }

    pub(super) fn terminal(
        &self,
        waiting: &[&str],
        frame: &mut ratatui::Frame,
        selection: &mut super::selection::Region,
        mut hit: impl FnMut(ratatui::layout::Rect, Action),
    ) {
        use ratatui::{
            layout::{Alignment, Margin, Rect},
            style::{Color, Style},
            text::{Line, Span},
            widgets::{Block, Borders, Clear, Paragraph, Wrap},
        };
        const CANCEL: &str = " Cancel [Esc] ";
        const BEGIN: &str = " Sign in with ChatGPT [Enter] ";
        let has_field = self.address.is_some() || self.api_key;
        let intro = (!has_field && self.worker.is_none()).then(|| self.before(waiting));
        let available = if self.first_member {
            use super::setup::{BRAND_TEXT_WIDTH, brand_block_width, brand_column};
            let (text, controls) = if has_field {
                (0, usize::from(BRAND_TEXT_WIDTH))
            } else if let Some(intro) = &intro {
                let text = intro.iter().map(|line| Span::raw(line.as_str()).width()).max().unwrap_or(0);
                (text, BEGIN.len())
            } else {
                ("Preparing sign-in…".chars().count(), CANCEL.len())
            };
            let failure = self.failure.as_deref().map_or(0, |s| s.lines().map(|line| Span::raw(line).width()).max().unwrap_or(0));
            let width = brand_block_width(text.max(failure), controls);
            brand_column(frame.area(), width + 2).inner(Margin::new(0, 1))
        } else {
            frame.area().inner(Margin::new(2, 1))
        };
        // a failure's lines past its first add to the window: it ends in what to do
        let width = available.width.saturating_sub(2);
        let more = self.failure.as_deref().map_or(0, |f| Paragraph::new(f).wrap(Wrap { trim: false }).line_count(width).saturating_sub(1)) as u16;
        let height = available.height.min(if self.address.is_some() { 22 } else { 12 + more });
        let area = Rect { y: available.y + (available.height - height) / 2, height, ..available };
        if area.width < 4 || area.height < 4 {
            selection.hide();
            return;
        }
        let mut block = Block::default().borders(Borders::ALL).title(" Sign in · OpenAI ");
        if self.first_member {
            block = block.title_alignment(Alignment::Center);
        }
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let mut y = inner.y;
        let mut displayed = super::selection::Displayed::default();
        let mut row = |text: Line<'_>, action: Option<Action>| {
            let centered = self.first_member && action.is_some();
            let hit_width = if centered { text.width().min(usize::from(inner.width)) as u16 } else { inner.width };
            let visible = text.to_string();
            let p = Paragraph::new(if centered { text.centered() } else { text }).wrap(Wrap { trim: false });
            let h = (p.line_count(inner.width) as u16).min(inner.bottom().saturating_sub(y));
            if h == 0 {
                return;
            }
            let rect = Rect { y, height: h, ..inner };
            frame.render_widget(p, rect);
            displayed.paragraph_line(&visible, rect, inner, frame.buffer_mut(), false);
            if let Some(a) = action {
                hit(Rect { x: rect.x + (rect.width - hit_width) / 2, width: hit_width, ..rect }, a);
            }
            y += h;
        };
        let link = Style::default().fg(Color::Cyan);
        let field = |placeholder: &str, submitted| {
            let bar = Style::default().bg(Color::DarkGray);
            let (text, count, style) = match self.shown() {
                Some((shown, count)) => (shown, count, bar.fg(Color::White)),
                None if submitted => (API_MASK.into(), String::new(), bar.fg(Color::White)),
                None => (placeholder.into(), String::new(), bar.fg(Color::Gray).add_modifier(ratatui::style::Modifier::ITALIC)),
            };
            if self.api_key && !self.first_member {
                return Line::from(vec![Span::styled(text, style), Span::raw(format!("  {count}"))]);
            }
            let suffix = if self.first_member && count.is_empty() { String::new() } else { format!("  {count}") };
            let width = (inner.width as usize).saturating_sub(suffix.chars().count() + 1);
            let width = if self.first_member { width } else { width.max(20) };
            Line::from(vec![Span::styled(format!(" {text:<width$}"), style), Span::raw(suffix)])
        };
        row(Line::styled(CANCEL, link), Some(Action::Cancel));
        row(Line::raw(""), None);
        if self.api_key {
            row(Line::raw(self.api_prompt()), None);
            row(field(API_INPUT, self.submitted), None);
            if self.submitted {
                row(Line::raw("Checking the API key…"), None);
            } else if self.can_save_key() {
                row(Line::styled(" Save API key [Enter] ", link), Some(Action::Submit));
            }
            if let Some(failure) = &self.failure {
                row(Line::styled(failure, Style::default().fg(Color::Red)), None);
            }
        } else if let Some((_, port)) = &self.address {
            let [first, second, tunnel, left] = self.steps(*port);
            row(Line::raw(first), None);
            row(Line::styled(" Open sign-in page [Ctrl+O] ", link), Some(Action::Open));
            row(Line::styled(" Copy sign-in link [Ctrl+C] ", link), Some(Action::Copy));
            if self.unopened {
                row(Line::styled(UNOPENED, Style::default().fg(Color::Red)), None);
            }
            row(Line::raw(""), None);
            row(Line::raw(second), None);
            row(field("Paste return address", false), None);
            if !self.input.is_empty() && !self.submitted {
                row(Line::styled(" Submit return address [Enter] ", link), Some(Action::Submit));
            }
            if let Some((said, error)) = self.verdict(*port) {
                row(if error { Line::styled(said, Style::default().fg(Color::Red)) } else { Line::raw(said) }, None);
            }
            row(Line::raw(""), None);
            row(Line::raw(TUNNEL), None);
            row(Line::raw(format!("  {tunnel}")), None);
            row(Line::styled(left, Style::default().fg(Color::DarkGray)), None);
        } else if self.worker.is_some() {
            row(Line::raw("Preparing sign-in…"), None);
        } else {
            for line in intro.into_iter().flatten() {
                row(Line::raw(line), None);
            }
            row(Line::raw(""), None);
            row(Line::styled(BEGIN, link), Some(Action::Begin));
            row(Line::styled(" Use an API key [Ctrl+K] ", link), Some(Action::ApiKey));
            if let Some(failure) = &self.failure {
                row(Line::styled(failure, Style::default().fg(Color::Red)), None);
            }
        }
        selection.record(frame, inner, displayed);
    }
}

/// The labelled field around `input`. The first setup's column is as wide
/// as its widest child, so the field asks for the width of its text; its
/// role caps that at the panel's width in a narrow window (collab.css).
fn field_of<M>(label: &str, input: tern_sdk::ui::Input<M>) -> tern_sdk::ui::Field<M> {
    tern_sdk::ui::field(label).key("field").role("collab.signin.field").child(input)
}

/// Opens `url` in a browser on collab's machine, off the UI thread; whether
/// it opened comes on the receiver.
fn open(provider: Provider, url: String, stop: Arc<AtomicBool>) -> (mpsc::Receiver<bool>, Option<thread::JoinHandle<()>>) {
    let (done, opened) = mpsc::channel();
    let worker = crate::platform::log::spawn(thread::Builder::new().name("browser".into()), move || {
        let _ = done.send(provider.open(&url, &stop));
    });
    (opened, worker.ok())
}

#[cfg(test)]
mod tests;
