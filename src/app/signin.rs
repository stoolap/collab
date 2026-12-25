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

use super::key::{KeyCode, KeyEvent, KeyModifiers};
use super::prompt::typed;
use super::tsp::{Head, Msg, StartDialog, StartNotice, StartScreen};
use crate::harness::notice::{Action as Retry, ErrorText};
use crate::harness::sign_in::{BadAddress, PastedAddress, SignInEvent, unwrapped};
use crate::runtime::member::sign_in::{Need, Provider};

const WAIT: Duration = Duration::from_secs(600);
const MAX_ADDRESS: usize = 16 * 1024;
/// Open found no browser on Collab's machine (SSH, no screen).
pub(crate) const UNOPENED: &str = "The browser did not open on this computer.";
pub(crate) const OPEN_LINK: &str = "Copy the sign-in link and open it in your browser.";
pub(crate) const WAIT_BROWSER: &str = "Waiting for you to sign in in the browser…";
pub(crate) const OTHER_COMPUTER: &str = "The browser is on another computer";
/// What comes before the tunnel command, with a browser on another computer.
pub(crate) const TUNNEL: &str = "With no paste: before you open the link, connect with";
const API_PROMPT: &str = "Enter an OpenAI API key. The OpenAI API bills usage separately.";
const SETUP_API_PROMPT: &str = "Enter an API key to start 3 members. OpenAI bills API usage separately.";
pub(crate) const API_INPUT: &str = "Enter or paste an API key";
pub(crate) const API_MASK: &str = "••••••••";
const API_TOO_LONG: &str = "The API key is too long. Paste a shorter key or edit the field.";
pub(super) const NO_KEY_HERE: &str = "You cannot enter an API key here";
pub(super) const API_RECORDING: &str = "This session records input. Open a session without TSP recording to enter an API key.";
pub(crate) const NOT_FINISHED: &str = "Sign-in did not finish";
/// The Tern id of the window's field: in the overlay, and in the first
/// setup's screen, which draws the window's body.
pub(super) const FIELD_ID: &str = "layer.sign-in.setup.step.field.input";
pub(super) const SETUP_FIELD_ID: &str = "main.setup.step.field.input";
pub(crate) const TITLE: &str = "Sign in to OpenAI";
const API_TITLE: &str = "Use an OpenAI API key";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Begin,
    ApiKey,
    Open,
    Copy,
    OtherComputer,
    Submit,
    Cancel,
}

enum Event {
    Address(String, u16),
    Invalid(BadAddress),
    DesktopListens(bool),
    End(Result<String, ErrorText>),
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

pub(crate) struct Window {
    pub(super) provider: Provider,
    pub(crate) first_member: bool,
    end: Instant,
    worker: Option<Worker>,
    pub(crate) address: Option<(String, u16)>,
    input: String,
    pub(crate) api_key: bool,
    pub(crate) submitted: bool,
    invalid: Option<BadAddress>,
    pub(crate) failure: Option<ErrorText>,
    /// The terminal's Open: whether the browser opened, when it is known.
    opening: Option<mpsc::Receiver<bool>>,
    /// The terminal's Open did not open a browser on this machine.
    pub(crate) unopened: bool,
    other_computer: bool,
    /// Collab Desktop listens for the return on the browser's computer.
    desktop_listens: bool,
    /// The sign-in page opens on collab's machine as it is known: in the
    /// terminal; Tern's Open opens it on Tern's machine.
    opens_here: bool,
    /// Only a page asks: nothing opens on collab's machine, by a key either.
    page: bool,
    revision: u64,
    /// Why it opened: a waiting member's reason, else the user's ask.
    pub(super) need: Need,
}

pub(crate) struct Group {
    pub(crate) window: Window,
    pub(super) waiters: Vec<(usize, mpsc::Sender<()>)>,
}

impl super::App {
    pub(super) fn open_sign_in(&mut self, provider: Provider) {
        if self.sign_in.is_none() {
            let window = Window::new(provider, self.in_tern);
            self.sign_in = Some(Group { window: if self.unattended { window.on_page() } else { window }, waiters: Vec::new() });
        }
    }

    pub(crate) fn poll_sign_in(&mut self) {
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
    pub(crate) fn sign_in_waiting(&self) -> Vec<&str> {
        self.sign_in.as_ref().map_or_else(Vec::new, |g| g.waiters.iter().map(|(i, _)| self.agents[*i].name.as_str()).collect())
    }

    pub(crate) fn waits_for_sign_in(&self, name: &str) -> bool {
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
            other_computer: false,
            desktop_listens: false,
            // Tern can run on another machine. It opens the sign-in page there.
            opens_here: !in_tern,
            page: false,
            revision: 0,
            need: Need::Asked,
        }
    }

    /// For the page of a collab with no terminal: the browser is elsewhere.
    pub(super) fn on_page(self) -> Self {
        Self { opens_here: false, page: true, ..self }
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

    pub(super) fn poll(&mut self) -> Option<Result<String, ErrorText>> {
        if !self.api_key && Instant::now() >= self.end {
            self.worker = None;
            return Some(Err("Sign-in timed out.".into()));
        }
        if let Some(opened) = self.opening.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.opening = None;
            self.unopened = !opened;
            self.other_computer |= !opened;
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
                    self.other_computer = true;
                    self.submitted = false;
                    self.revision += 1;
                }
                Ok(Event::DesktopListens(listens)) => {
                    self.desktop_listens = listens;
                    self.revision += 1;
                }
                Ok(Event::End(result)) => break result,
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => break Err("The sign-in worker stopped.".into()),
            }
        };
        self.worker = None;
        self.address = None;
        if !matches!(&result, Err(error) if self.api_key && error.notice().and_then(|notice| notice.action) == Some(Retry::TryAgain)) {
            self.input.clear();
        }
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
            let callback = PastedAddress::callback_start(&address).is_some();
            if !self.return_field() && !callback {
                self.waiting_input(&address, false);
                return;
            }
            self.other_computer = true;
            self.revision += 1;
            // A new address replaces a mistyped or already pasted one.
            // A continuation from a split paste still appends.
            if callback {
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

    /// Keep only a possible callback prefix while the address field is folded.
    fn waiting_input(&mut self, text: &str, typed: bool) {
        let prefix = |text: &str| PastedAddress::callback_prefix(text) || (typed && "/stop".starts_with(text));
        if self.input.len() + text.len() <= MAX_ADDRESS {
            self.input.push_str(text);
            if PastedAddress::callback_start(&self.input).is_some() {
                self.other_computer = true;
                self.invalid = None;
                self.revision += 1;
                return;
            }
            if prefix(&self.input) {
                return;
            }
        }
        self.input.clear();
        if text.len() <= MAX_ADDRESS && prefix(text) {
            self.input.push_str(text);
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Esc => Some(Action::Cancel),
            KeyCode::Char('k') if !self.api_key && self.worker.is_none() && key.modifiers == KeyModifiers::CONTROL => Some(Action::ApiKey),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Copy),
            KeyCode::Char('o') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Open),
            KeyCode::Char('r' | 'R') if self.address.is_some() && !self.return_field() && typed(key.modifiers) => Some(Action::OtherComputer),
            KeyCode::Enter if self.worker.is_none() && !self.api_key => self.begin_button().map(|(_, action)| action),
            KeyCode::Enter => Some(Action::Submit),
            KeyCode::Backspace if !self.submitted => {
                if self.input.pop().is_some() {
                    if self.api_key && self.failure.as_ref().map(ErrorText::as_str) == Some(API_TOO_LONG) {
                        self.failure = None;
                    }
                    self.revision += 1;
                }
                None
            }
            KeyCode::Char(c) if (self.api_key || self.address.is_some()) && !self.submitted && typed(key.modifiers) => {
                if !self.shows_field() {
                    // Without bracketed paste the terminal sends the address as keys.
                    self.waiting_input(c.encode_utf8(&mut [0; 4]), true);
                    return None;
                }
                if self.input.len() + c.len_utf8() <= MAX_ADDRESS {
                    if self.api_key && self.input.is_empty() && self.failure.as_ref().map(ErrorText::as_str) == Some(API_TOO_LONG) {
                        self.failure = None;
                    }
                    self.input.push(c);
                    self.revision += 1;
                } else if self.api_key && self.failure.as_ref().map(ErrorText::as_str) != Some(API_TOO_LONG) {
                    self.failure = Some(API_TOO_LONG.into());
                    self.revision += 1;
                }
                None
            }
            _ => None,
        }
    }

    /// The person typed `/stop` where the address or key goes.
    pub(super) fn says_stop(&self) -> bool {
        self.input.trim() == "/stop"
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
            Action::Begin if self.worker.is_none() && !self.api_key && self.begin_button().is_some() => {
                self.failure = self.begin().err().map(ErrorText::from);
                self.revision += 1;
            }
            Action::Open if !self.page => {
                if let (Some((url, _)), Some(worker)) = (&self.address, &mut self.worker) {
                    let (opened, thread) = open(self.provider, url.clone(), Arc::clone(&worker.stop));
                    self.opening = Some(opened);
                    worker.threads.retain(|thread| !thread.is_finished());
                    worker.threads.extend(thread);
                }
            }
            Action::Copy => return self.address.as_ref().map(|(url, _)| url.as_str()),
            Action::OtherComputer if self.address.is_some() && !self.return_field() => {
                self.input.clear();
                self.other_computer = true;
                self.revision += 1;
            }
            Action::Submit if self.api_key && self.can_save_key() => {
                self.failure = self.check_key().err().map(ErrorText::from);
                self.revision += 1;
            }
            Action::Submit if self.return_field() && !self.submitted => {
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
        let (opened, opening) = mpsc::channel();
        let worker = crate::platform::log::spawn(thread::Builder::new().name("sign-in".into()), move || {
            let mut opener = None;
            let result = provider.sign_in(&input, &stopped, fetch_models, |event| match event {
                SignInEvent::Address { url, port } => {
                    let _ = output.send(Event::Address(url.to_owned(), port));
                    if opens_here && opener.is_none() {
                        opener = spawn_opener(provider, url.to_owned(), Arc::clone(&stopped), opened.clone());
                    }
                }
                SignInEvent::InvalidAddress(why) => {
                    let _ = output.send(Event::Invalid(why));
                }
                SignInEvent::DesktopListens(listens) => {
                    let _ = output.send(Event::DesktopListens(listens));
                }
            });
            if let Some(worker) = opener {
                let _ = worker.join();
            }
            let _ = output.send(Event::End(result));
        })
        .map_err(|e| format!("Could not start sign-in: {e}"))?;
        self.opening = opens_here.then_some(opening);
        self.unopened = false;
        self.other_computer = false;
        self.desktop_listens = false;
        self.worker = Some(Worker { paste, events, stop, threads: vec![worker] });
        Ok(())
    }

    fn check_key(&mut self) -> Result<(), String> {
        // Keep the entered key only while checking it, or for a transient retry.
        let input = self.input.clone();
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

    pub(crate) fn can_save_key(&self) -> bool {
        !self.input.is_empty() && !self.submitted && self.failure.as_ref().map(ErrorText::as_str) != Some(API_TOO_LONG)
    }

    pub(crate) fn field_failure(&self) -> bool {
        self.api_key && self.failure.as_ref().is_some_and(|error| error.notice().is_none_or(|notice| notice.action == Some(Retry::UseAnotherApiKey)))
    }

    pub(crate) fn key_button(&self) -> &'static str {
        if !self.field_failure()
            && let Some(action) = self.failure.as_ref().and_then(ErrorText::notice).and_then(|notice| notice.action)
        {
            return action.label();
        }
        "Save API key"
    }

    pub(crate) fn begin_button(&self) -> Option<(&'static str, Action)> {
        match self.failure.as_ref().and_then(ErrorText::notice) {
            Some(notice) => notice.action.map(|action| (action.label(), if action == Retry::UseAnotherApiKey { Action::ApiKey } else { Action::Begin })),
            None => Some(("Sign in with ChatGPT", Action::Begin)),
        }
    }

    pub(crate) fn exit_label(&self) -> &'static str {
        if !self.first_member || self.preparing() || self.address.is_some() { "Cancel" } else { "Back" }
    }

    /// The input as the field shows it: a return address's start
    /// (http://127.0.0.1:port/auth/callback?), then • for the code and
    /// state, which are never shown; any other text is all •, as it can be
    /// a code alone. An API key never shows a prefix. Count the characters
    /// inside paste wrappers. None while the field is empty.
    pub(crate) fn shown(&self) -> Option<(String, String)> {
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
        readonly_field(self.shown())
    }

    /// Whether the window shows its field, which has the keys: the
    /// overlay's `FIELD_ID`, or `SETUP_FIELD_ID` in the first setup.
    pub(super) fn shows_field(&self) -> bool {
        self.api_key || self.return_field()
    }

    pub(crate) fn return_field(&self) -> bool {
        self.address.is_some() && (self.other_computer || !self.opens_here || self.unopened)
    }

    pub(crate) fn title(&self) -> &'static str {
        if self.api_key { API_TITLE } else { TITLE }
    }

    /// The title of a failure that brings only a line of text.
    pub(crate) fn failure_title(&self) -> &'static str {
        if self.failure.as_ref().map(ErrorText::as_str) == Some(API_RECORDING) { NO_KEY_HERE } else { NOT_FINISHED }
    }

    /// Who waits for the sign-in and why, then what the button does: the
    /// first screen's lines. `waiting` are the members'
    /// names.
    pub(crate) fn before(&self, waiting: &[&str]) -> [String; 2] {
        let name = self.provider.name();
        let page = if self.opens_here { format!("Your browser opens the {name} sign-in page.") } else { format!("Then open the {name} sign-in page.") };
        if self.api_key && waiting.is_empty() {
            return ["OpenAI members can use this key.".into(), page];
        }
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

    pub(crate) fn time_left(&self) -> String {
        format!("This sign-in attempt ends in {} min.", self.minutes_left())
    }

    pub(crate) fn preparing(&self) -> bool {
        self.worker.is_some()
    }

    pub(crate) fn can_submit_address(&self) -> bool {
        !self.input.is_empty() && !self.submitted
    }

    pub(crate) fn api_prompt(&self) -> &'static str {
        if self.first_member { SETUP_API_PROMPT } else { API_PROMPT }
    }

    /// The steps once the sign-in page is known, the tunnel command that
    /// spares a browser elsewhere the paste (after TUNNEL), and the time left.
    /// No tunnel while Desktop listens: the browser comes back without one.
    pub(crate) fn steps(&self, port: u16) -> [String; 4] {
        if self.desktop_listens {
            return [
                "1. Sign in in the browser.".into(),
                "2. The browser then returns to Collab by itself. If that page does not open, copy its address from the address bar and paste it here.".into(),
                String::new(),
                self.time_left(),
            ];
        }
        [
            if self.opens_here {
                "1. Sign in in the browser. You can also open the sign-in link."
            } else {
                "1. Open the sign-in page or copy its link, then sign in in the browser."
            }
            .into(),
            format!(
                "2. The browser then goes to 127.0.0.1:{port}. On another computer, that page does not open. This is expected: copy the address from the address bar and paste it here."
            ),
            format!("ssh -L {port}:127.0.0.1:{port} HOST"),
            self.time_left(),
        ]
    }

    /// The line under the field: why the last address was refused, or
    /// that it is checked.
    pub(crate) fn verdict(&self, port: u16) -> Option<(String, bool)> {
        match &self.invalid {
            Some(why) => Some((why.says(port), true)),
            None => self.submitted.then(|| ("Checking the return address…".into(), false)),
        }
    }

    fn dialog<M: Clone + Send + Sync + 'static, T>(
        &self,
        waiting: &[&str],
        project: Option<tern_sdk::Node<M>>,
        msg: impl Fn(Action) -> M,
        render: impl FnOnce(StartDialog<'_, M>) -> T,
    ) -> T {
        use tern_sdk::ui;
        let [why, then] = self.before(waiting);
        let has_project = project.is_some();
        let context = project.or_else(|| Some(ui::text(why.clone()).key("why").into()));
        let failure = self.failure.as_ref().filter(|_| !self.field_failure());
        let (detail, mut notice) = failure.map_or((None, None), |error| match error.notice() {
            Some(notice) => (Some(notice.detail.to_string()), Some(StartNotice { title: notice.title, next: notice.next, detail: None })),
            None => (None, Some(StartNotice { title: self.failure_title(), next: error.as_str(), detail: None })),
        });
        if let Some(notice) = &mut notice {
            notice.detail = detail.as_deref();
        }
        let mut content = Vec::new();
        let mut secondary = Vec::new();
        let mut foot = None;
        let left;
        let main;
        // the link is not shown: its state is this attempt's; Open and Copy take it
        if self.api_key {
            let mut field = self.field().placeholder(API_INPUT);
            if self.submitted && self.input.is_empty() {
                field = field.text(API_MASK);
            }
            let mut field = field_of("API key", field);
            if let Some(error) = self.failure.as_ref().filter(|_| self.field_failure()) {
                field = field.error(error.as_str());
            }
            content.extend([ui::text(self.api_prompt()).key("prompt").into(), field.into()]);
            main = Some(ui::button(self.key_button()).key("submit").disabled(!self.can_save_key()).keys(["enter"]).on_click(msg(Action::Submit)));
            if self.submitted {
                content.push(ui::text("Checking the API key…").key("verdict").into());
            }
        } else if let Some((url, port)) = &self.address {
            left = self.time_left();
            foot = Some(left.as_str());
            if self.unopened {
                notice = Some(StartNotice { title: UNOPENED, next: OPEN_LINK, detail: None });
            }
            content.push(ui::text(WAIT_BROWSER).key("waiting").into());
            let (open, copy) = link_buttons(url, &msg);
            if self.return_field() {
                let [first, second, tunnel, _] = self.steps(*port);
                content.push(ui::text(first).key("first").into());
                content.push(super::tsp::buttons_row("links").child(open).child(copy).into());
                content.push(ui::text(second).key("second").into());
                let mut field = field_of("Return address", self.field().placeholder("Paste return address"));
                let mut checking = None;
                if let Some((said, error)) = self.verdict(*port) {
                    if error {
                        field = field.error(said);
                    } else {
                        checking = Some(ui::text(said).key("verdict").into());
                    }
                }
                content.push(field.into());
                content.extend(checking);
                if !tunnel.is_empty() {
                    content.push(ui::text(format!("{TUNNEL} {tunnel}")).key("tunnel").into());
                }
                main =
                    Some(ui::button("Submit return address").key("submit").disabled(!self.can_submit_address()).keys(["enter"]).on_click(msg(Action::Submit)));
            } else {
                content.push(ui::button(OTHER_COMPUTER).key("other-computer").keys(["R"]).on_click(msg(Action::OtherComputer)).into());
                main = Some(open);
                secondary.push(copy);
            }
        } else if self.worker.is_some() {
            content.push(ui::text("Preparing sign-in…").key("prepare").into());
            main = None;
        } else {
            if has_project {
                content.push(ui::text(why).key("intro").into());
            }
            content.push(ui::text(then).key("then").into());
            main = self.begin_button().map(|(label, action)| ui::button(label).key("begin").keys(["enter"]).on_click(msg(action)));
            if !matches!(self.begin_button(), Some((_, Action::ApiKey))) {
                secondary.push(ui::button("Use an API key").key("api-key").keys(["ctrl", "K"]).on_click(msg(Action::ApiKey)));
            }
        }
        render(StartDialog {
            title: self.title(),
            context,
            notice,
            content,
            main,
            danger: false,
            secondary,
            exit: ui::button(self.exit_label()).key("cancel").keys(["esc"]).on_click(msg(Action::Cancel)),
            foot,
            wide: false,
        })
    }

    pub(super) fn tern<M: Clone + Send + Sync + 'static>(&self, waiting: &[&str], msg: impl Fn(Action) -> M, web: bool) -> tern_sdk::Node<M> {
        self.dialog(waiting, None, &msg, |parts| StartScreen::overlay("sign-in", parts, msg(Action::Cancel), web))
    }

    pub(super) fn start(&self, head: &Head, msg: impl Fn(Action) -> Msg) -> tern_sdk::ui::View<Msg> {
        self.dialog(&[], head.project(), msg, |parts| StartScreen::dialog(Some(head), parts))
    }
}

/// The labelled field around `input`. The first setup's column is as wide
/// as its widest child, so the field asks for the width of its text; its
/// role caps that at the panel's width in a narrow window (collab.css).
pub(super) fn field_of<M>(label: &str, input: tern_sdk::ui::Input<M>) -> tern_sdk::ui::Field<M> {
    tern_sdk::ui::field(label).key("field").role("collab.signin.field").child(input)
}

/// What a field shows for `input`, which it never shows: a mask, and how many
/// characters there are. None while it is empty.
pub(super) fn masked(input: &str) -> Option<(String, String)> {
    (!input.is_empty()).then(|| (API_MASK.into(), format!("{} characters", unwrapped(input).chars().count())))
}

/// The input that shows `shown` (`Window::field`).
pub(super) fn readonly_field<M>(shown: Option<(String, String)>) -> tern_sdk::ui::Input<M> {
    let mut field = tern_sdk::ui::input().key("input").readonly(true).mono(true);
    if let Some((shown, count)) = shown {
        field = field.cursor(shown.encode_utf16().count()).text(shown).suffix(count);
    }
    field
}

/// The two ways to the sign-in page. Its link opens on the machine that shows
/// the screen, so Open has no Ctrl+O hint.
pub(super) fn link_buttons<M: Clone + Send + Sync + 'static>(url: &str, msg: impl Fn(Action) -> M) -> (tern_sdk::ui::Button<M>, tern_sdk::ui::Button<M>) {
    use tern_sdk::ui;
    let open = ui::button("Open sign-in page").key("open").href(url).title("Open in your browser").actions(ui::Actions::new().click("open"));
    (open, ui::button("Copy sign-in link").key("copy").keys(["ctrl", "C"]).on_click(msg(Action::Copy)))
}

/// Opens `url` in a browser on collab's machine, off the UI thread; whether
/// it opened comes on the receiver.
fn open(provider: Provider, url: String, stop: Arc<AtomicBool>) -> (mpsc::Receiver<bool>, Option<thread::JoinHandle<()>>) {
    let (done, opened) = mpsc::channel();
    (opened, spawn_opener(provider, url, stop, done))
}

fn spawn_opener(provider: Provider, url: String, stop: Arc<AtomicBool>, done: mpsc::Sender<bool>) -> Option<thread::JoinHandle<()>> {
    let result = done.clone();
    match crate::platform::log::spawn(thread::Builder::new().name("browser".into()), move || {
        let _ = done.send(provider.open(&url, &stop));
    }) {
        Ok(worker) => Some(worker),
        Err(_) => {
            let _ = result.send(false);
            None
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::assert_safe_refusal;
#[cfg(test)]
pub(in crate::app) use tests::record_start;
