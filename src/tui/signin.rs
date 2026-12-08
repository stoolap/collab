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

use crate::harness::login::{Provider, SignInEvent};

const WAIT: Duration = Duration::from_secs(600);
const MAX_ADDRESS: usize = 16 * 1024;
const PASTE: &str = "Return address (hidden): paste the full address from the browser, then press Enter.";
const INVALID: &str = "This address does not match this sign-in. Paste the address for this attempt.";

#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Begin,
    Open,
    Copy,
    Submit,
    Cancel,
}

enum Event {
    Address(String, u16),
    Invalid,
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
    end: Instant,
    worker: Option<Worker>,
    address: Option<(String, u16)>,
    input: String,
    submitted: bool,
    invalid: bool,
    failure: Option<String>,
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
            if had && group.waiters.is_empty() {
                self.sign_in = None;
            }
        }
    }

    pub(super) fn waits_for_sign_in(&self, name: &str) -> bool {
        self.sign_in.as_ref().is_some_and(|g| g.waiters.iter().any(|(i, _)| self.agents[*i].name == name))
    }
}

impl Window {
    pub(super) fn new(provider: Provider) -> Self {
        Self { provider, end: Instant::now() + WAIT, worker: None, address: None, input: String::new(), submitted: false, invalid: false, failure: None }
    }

    pub(super) fn poll(&mut self) -> Option<Result<String, String>> {
        if Instant::now() >= self.end {
            self.worker = None;
            return Some(Err("Sign-in timed out.".into()));
        }
        let worker = self.worker.as_ref()?;
        let result = loop {
            match worker.events.try_recv() {
                Ok(Event::Address(url, port)) => self.address = Some((url, port)),
                Ok(Event::Invalid) => {
                    self.invalid = true;
                    self.submitted = false;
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
        self.invalid = false;
        match result {
            Ok(note) => Some(Ok(note)),
            Err(error) => {
                self.failure = Some(error);
                None
            }
        }
    }

    pub(super) fn paste(&mut self, address: String) {
        if self.address.is_some() && !self.submitted {
            if address.len() <= MAX_ADDRESS {
                self.input = address;
                self.invalid = false;
            } else {
                self.input = String::new();
                self.invalid = true;
            }
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Esc => Some(Action::Cancel),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Copy),
            KeyCode::Char('o') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Open),
            KeyCode::Enter if self.worker.is_none() => Some(Action::Begin),
            KeyCode::Enter => Some(Action::Submit),
            KeyCode::Backspace => {
                self.input.pop();
                None
            }
            KeyCode::Char(c)
                if self.address.is_some()
                    && !self.submitted
                    && self.input.len() < MAX_ADDRESS
                    && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.input.push(c);
                None
            }
            _ => None,
        }
    }

    /// Cancel is owned by the caller: drop the window to stop the worker.
    /// Copy returns only the authorization link, never the return address.
    pub(super) fn act(&mut self, action: Action) -> Option<&str> {
        match action {
            Action::Begin if self.worker.is_none() => {
                self.failure = self.begin().err();
            }
            Action::Open => {
                if let (Some((url, _)), Some(worker)) = (&self.address, &self.worker) {
                    open(self.provider, url.clone(), Arc::clone(&worker.stop));
                }
            }
            Action::Copy => return self.address.as_ref().map(|(url, _)| url.as_str()),
            Action::Submit if !self.input.trim().is_empty() && !self.submitted => {
                if let Some(worker) = &self.worker {
                    self.invalid = false;
                    self.submitted = worker.paste.send(std::mem::take(&mut self.input)).is_ok();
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
        thread::Builder::new()
            .name("sign-in".into())
            .spawn(move || {
                let result = provider.sign_in(&input, &stopped, |event| match event {
                    SignInEvent::Address { url, port } => {
                        let _ = output.send(Event::Address(url.to_owned(), port));
                        open(provider, url.to_owned(), Arc::clone(&stopped));
                    }
                    SignInEvent::InvalidAddress => {
                        let _ = output.send(Event::Invalid);
                    }
                });
                let _ = output.send(Event::End(result));
            })
            .map_err(|e| format!("Could not start sign-in: {e}"))?;
        self.worker = Some(Worker { paste, events, stop });
        Ok(())
    }

    fn masked(&self) -> &'static str {
        if self.submitted {
            "Checking the return address…"
        } else if self.input.is_empty() {
            "[ Paste return address ]"
        } else {
            "[ •••••••• ]"
        }
    }

    pub(super) fn tern<M: Clone + Send + Sync + 'static>(&self, msg: impl Fn(Action) -> M) -> tern_sdk::Node<M> {
        use tern_sdk::ui;
        let mut body = ui::col().key("body").gap(ui::Gap::Sm);
        if let Some((url, port)) = &self.address {
            body = body
                .child(ui::text("If the browser does not open, use this link:").key("hint"))
                .child(ui::text(ui::span(url.clone()).href(url.clone())).key("address"))
                .child(ui::button("Copy sign-in link").key("copy").on_click(msg(Action::Copy)))
                .child(
                    ui::text(format!("Sign in. The browser returns to 127.0.0.1:{port}. If it cannot connect, paste the return address here.")).key("return"),
                )
                .child(ui::text(PASTE).key("label"))
                .child(ui::text(self.masked()).key("masked"))
                .child(ui::button("Submit return address").key("submit").disabled(self.input.is_empty()).on_click(msg(Action::Submit)));
            if self.invalid {
                body = body.child(ui::text(ui::span(INVALID).style(ui::Token::Error)).key("invalid"));
            }
        } else if self.worker.is_some() {
            body = body.child(ui::text("Preparing sign-in…").key("prepare"));
        } else {
            if let Some(failure) = &self.failure {
                body = body.child(ui::text(ui::span(failure.clone()).style(ui::Token::Error)).key("failure"));
            }
            body = body.child(ui::button(self.provider.button()).key("begin").variant(ui::ButtonVariant::Primary).on_click(msg(Action::Begin)));
        }
        ui::overlay()
            .key("sign-in")
            .head(format!("Sign in · {}", self.provider.title()))
            .size(ui::OverlaySize::Md)
            .modal(true)
            .on_action("close", msg(Action::Cancel))
            .child(body)
            .end(ui::button("Cancel").key("cancel").on_click(msg(Action::Cancel)))
            .into()
    }

    pub(super) fn terminal(&self, frame: &mut ratatui::Frame, mut hit: impl FnMut(ratatui::layout::Rect, Action)) {
        use ratatui::{
            layout::{Margin, Rect},
            style::{Color, Style},
            text::Line,
            widgets::{Block, Borders, Clear, Paragraph, Wrap},
        };
        let available = frame.area().inner(Margin { horizontal: 2, vertical: 1 });
        let height = available.height.min(if self.address.is_some() { 18 } else { 8 });
        let area = Rect { y: available.y + (available.height - height) / 2, height, ..available };
        if area.width < 4 || area.height < 4 {
            return;
        }
        let block = Block::default().borders(Borders::ALL).title(format!(" Sign in · {} ", self.provider.title()));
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
        if let Some((url, port)) = &self.address {
            row(Line::styled(" Copy sign-in link [Ctrl+C] ", link), Some(Action::Copy));
            row(Line::styled(url, link), Some(Action::Open));
            row(Line::raw(""), None);
            row(Line::raw(format!("Sign in in the browser. It returns to 127.0.0.1:{port}.")), None);
            row(Line::raw(PASTE), None);
            row(Line::raw(self.masked()), None);
            if self.invalid {
                row(Line::styled(INVALID, Style::default().fg(Color::Red)), None);
            }
        } else if self.worker.is_some() {
            row(Line::raw("Preparing sign-in…"), None);
        } else {
            row(Line::styled(format!(" {} [Enter] ", self.provider.button()), link), Some(Action::Begin));
            if let Some(failure) = &self.failure {
                row(Line::styled(failure, Style::default().fg(Color::Red)), None);
            }
        }
    }
}

fn open(provider: Provider, url: String, stop: Arc<AtomicBool>) {
    let _ = thread::Builder::new().name("browser".into()).spawn(move || provider.open(&url, &stop));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agents::AgentEvent,
        tui::{App, Ev, tsp::Msg},
    };

    fn waiting() -> (App, [mpsc::Receiver<()>; 2]) {
        let mut app = App::offline(&["ann", "bob"]);
        let replies = std::array::from_fn(|i| {
            let (reply, rx) = mpsc::channel();
            app.agent_event(i, AgentEvent::LoginNeeded(Provider::Codex, reply));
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
    fn one_window_masks_paste_and_only_a_success_wakes_both_members() {
        let (mut app, replies) = waiting();
        app.input.set("keep the draft".into());
        let (_, send, returned) = attach(&mut app);
        send.send(Event::Address("http://127.0.0.1:55444/authorize".into(), 1455)).unwrap();
        app.poll_sign_in();
        let return_address = "http://127.0.0.1:1455/auth/callback?state=test&code=HIDDEN";
        app.handle(Ev::Paste(return_address.into()));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let frame = crate::tui::buffer_text(term.backend().buffer(), false);
        assert!(frame.contains("••••••••") && frame.contains("waits for the user") && !frame.contains("HIDDEN"), "{frame}");
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(returned.try_recv().unwrap(), return_address);
        send.send(Event::Invalid).unwrap();
        app.poll_sign_in();
        assert!(app.sign_in.as_ref().unwrap().window.invalid);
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
        app.handle(Ev::Paste(return_address.into()));
        assert_eq!(app.input.text(), "keep the draft");
        assert!(app.sent.is_empty() && app.pasted.is_empty());
        assert!(!app.entries.iter().any(|e| e.text.contains("HIDDEN") || e.detail.contains("HIDDEN")));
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
