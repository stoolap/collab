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

//! Setup and connection management window for an OpenAI-compatible API
//! endpoint (`GET /models` + `POST /chat/completions`), shared by Terminal and
//! Tern in both first-run setup and `/login compatible`.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthStr;

use crate::harness::{
    provider::{COMPATIBLE_MASK, CompatibleSummary, compatible_connect_in, compatible_home, compatible_refresh_in, compatible_remove, compatible_summary},
    sign_in::unwrapped,
};

const MAX_URL: usize = 2048;
const MAX_KEY: usize = 16 * 1024;
const FORM_PROMPT: &str = "Connect an OpenAI-compatible API endpoint. Models are read from GET /models.";
const SETUP_PROMPT: &str = "Connect an OpenAI-compatible endpoint to start 3 members.";
const URL_PLACEHOLDER: &str = "https://example.com/v1 or http://localhost:11434/v1";
const KEY_PLACEHOLDER: &str = "Enter or paste an API key";
const URL_TOO_LONG: &str = "The API base URL is too long. Edit or paste a shorter URL.";
const KEY_TOO_LONG: &str = "The API key is too long. Paste a shorter key or edit the field.";
const KEY_RECORDING: &str = "This session records input. Open a session without TSP recording to enter an API key.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    Url,
    Key,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    FocusUrl,
    FocusKey,
    Submit,
    Refresh,
    Edit,
    Back,
    Remove,
    Stop,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Connected(CompatibleSummary),
    Refreshed(usize),
    Removed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    Connect,
    Refresh,
}

enum WorkerDone {
    Connected(CompatibleSummary),
    Refreshed(usize),
}

struct Worker {
    kind: JobKind,
    events: mpsc::Receiver<Result<WorkerDone, String>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub(super) struct Window {
    first_member: bool,
    opens_here: bool,
    summary: Option<CompatibleSummary>,
    editing: bool,
    field: Field,
    url_input: String,
    key_input: String,
    worker: Option<Worker>,
    status_note: Option<String>,
    failure: Option<String>,
    revision: u64,
}

impl super::App {
    pub(super) fn open_compatible(&mut self) {
        if self.compatible.is_none() {
            self.compatible = Some(Window::from_saved());
        }
    }

    pub(super) fn poll_compatible(&mut self) {
        let Some(outcome) = self.compatible.as_mut().and_then(Window::poll) else { return };
        match outcome {
            Outcome::Connected(summary) => {
                self.compatible = None;
                self.sign_read();
                let noun = if summary.model_count == 1 { "model" } else { "models" };
                self.info(format!("OpenAI Compatible connected: {} ({} {noun} listed).", summary.base_url, summary.model_count));
            }
            Outcome::Refreshed(_) => {
                self.sign_read();
            }
            Outcome::Removed(note) => {
                self.compatible = None;
                self.compatible_removed(note);
            }
        }
    }

    pub(super) fn cancel_compatible(&mut self) {
        if self.compatible.take().is_some() {
            self.info("OpenAI Compatible setup canceled. Use /login compatible to configure or refresh it.".into());
        }
    }

    pub(super) fn compatible_removed(&mut self, note: String) {
        let running: Vec<String> = self
            .agents
            .iter()
            .filter(|a| !a.removed && a.harness == crate::harness::Kind::Compatible && matches!(a.status, super::Status::Working | super::Status::Asking))
            .map(|a| a.name.clone())
            .collect();
        if !running.is_empty() {
            self.interrupt(&running);
        }
        self.sign_read();
        self.info(note);
    }
}

impl Window {
    pub(super) fn from_saved() -> Self {
        match compatible_summary() {
            Ok(Some(summary)) => Self::with_summary(Some(summary), None, false),
            Ok(None) => Self::with_summary(None, None, false),
            Err(error) => Self::with_summary(None, Some(error), false),
        }
    }

    pub(super) fn first_member() -> Self {
        match compatible_summary() {
            Ok(Some(summary)) => Self::with_summary(Some(summary), None, true),
            Ok(None) => Self::with_summary(None, None, true),
            Err(error) => Self::with_summary(None, Some(error), true),
        }
    }

    pub(super) fn staged_form(url: &str, key_len: usize) -> Self {
        let mut w = Self::with_summary(None, None, false);
        w.url_input = url.to_owned();
        w.key_input = "x".repeat(key_len);
        w.field = Field::Key;
        w
    }

    pub(super) fn staged_manage(base_url: &str, model_count: usize) -> Self {
        Self::with_summary(Some(CompatibleSummary { base_url: base_url.to_owned(), masked_key: COMPATIBLE_MASK, model_count }), None, false)
    }

    fn with_summary(summary: Option<CompatibleSummary>, failure: Option<String>, first_member: bool) -> Self {
        let editing = summary.is_none();
        let url_input = summary.as_ref().map_or_else(String::new, |s| s.base_url.clone());
        Self {
            first_member,
            opens_here: !super::signin::is_in_tern(),
            summary,
            editing,
            field: Field::Url,
            url_input,
            key_input: String::new(),
            worker: None,
            status_note: None,
            failure,
            revision: 0,
        }
    }

    pub(super) fn frame_key(&self) -> u64 {
        self.revision
    }

    pub(super) fn is_editing(&self) -> bool {
        self.editing
    }

    #[cfg(test)]
    pub(super) fn active_field(&self) -> Field {
        self.field
    }

    pub(super) fn can_submit(&self) -> bool {
        self.editing
            && self.worker.is_none()
            && !self.url_input.trim().is_empty()
            && !self.key_input.trim().is_empty()
            && !matches!(self.failure.as_deref(), Some(URL_TOO_LONG | KEY_TOO_LONG))
    }

    pub(super) fn poll(&mut self) -> Option<Outcome> {
        let (kind, result) = {
            let worker = self.worker.as_ref()?;
            match worker.events.try_recv() {
                Ok(result) => (worker.kind, result),
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => (worker.kind, Err("The OpenAI-compatible check stopped.".into())),
            }
        };
        self.worker = None;
        self.revision += 1;
        match result {
            Ok(WorkerDone::Connected(summary)) => {
                self.editing = false;
                self.key_input.clear();
                self.url_input.clone_from(&summary.base_url);
                self.failure = None;
                self.status_note = None;
                self.summary = Some(summary.clone());
                Some(Outcome::Connected(summary))
            }
            Ok(WorkerDone::Refreshed(count)) => {
                if let Some(summary) = &mut self.summary {
                    summary.model_count = count;
                }
                self.failure = None;
                let noun = if count == 1 { "model" } else { "models" };
                self.status_note = Some(format!("Refreshed {count} {noun}."));
                Some(Outcome::Refreshed(count))
            }
            Err(error) if error == "stopped" => {
                self.failure = None;
                self.status_note = Some(match kind {
                    JobKind::Connect => "Connection check stopped.".into(),
                    JobKind::Refresh => "Model refresh stopped.".into(),
                });
                None
            }
            Err(error) => {
                if error == "The API base URL must not contain the API key." {
                    self.url_input.clear();
                }
                self.status_note = None;
                self.failure = Some(error);
                None
            }
        }
    }

    pub(super) fn paste(&mut self, text: String) {
        if !self.editing || self.worker.is_some() || text.is_empty() {
            return;
        }
        match self.field {
            Field::Url => {
                let clean = unwrapped(&text);
                if clean.is_empty() {
                    return;
                }
                if clean.contains(['\n', '\r']) {
                    self.failure = Some("The API base URL must be a single line.".into());
                    self.revision += 1;
                    return;
                }
                let replace = self.url_input.is_empty() || clean.starts_with("http://") || clean.starts_with("https://");
                let next_len = if replace { clean.len() } else { self.url_input.len() + clean.len() };
                if next_len > MAX_URL {
                    self.failure = Some(URL_TOO_LONG.into());
                } else {
                    if replace {
                        self.url_input.clear();
                    }
                    self.url_input.push_str(clean);
                    self.status_note = None;
                    if self.failure.as_deref() == Some(URL_TOO_LONG) {
                        self.failure = None;
                    }
                }
                self.revision += 1;
            }
            Field::Key => {
                if self.recording_blocked() {
                    self.failure = Some(KEY_RECORDING.into());
                    self.revision += 1;
                    return;
                }
                let clean = unwrapped(&text);
                if clean.is_empty() {
                    return;
                }
                if clean.len() <= MAX_KEY {
                    self.key_input = clean.to_owned();
                    self.status_note = None;
                    self.failure = None;
                } else {
                    self.key_input.clear();
                    self.failure = Some(KEY_TOO_LONG.into());
                }
                self.revision += 1;
            }
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Option<Action> {
        if key.code == KeyCode::Esc {
            return Some(Action::Cancel);
        }
        if self.worker.is_some() {
            if key.code == KeyCode::Char('s') && key.modifiers.contains(KeyModifiers::CONTROL) {
                return Some(Action::Stop);
            }
            return None;
        }
        if !self.editing {
            return match key.code {
                KeyCode::Enter | KeyCode::Char('r' | 'R') if !key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Refresh),
                KeyCode::Char('c' | 'C') if !key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Edit),
                KeyCode::Char('x' | 'X') if !key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Remove),
                _ => None,
            };
        }
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                self.field = match self.field {
                    Field::Url => Field::Key,
                    Field::Key => Field::Url,
                };
                self.revision += 1;
                None
            }
            KeyCode::Char('b') if key.modifiers.contains(KeyModifiers::CONTROL) && self.summary.is_some() => Some(Action::Back),
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                match self.field {
                    Field::Url => self.url_input.clear(),
                    Field::Key => self.key_input.clear(),
                }
                if matches!(self.failure.as_deref(), Some(URL_TOO_LONG | KEY_TOO_LONG)) {
                    self.failure = None;
                }
                self.revision += 1;
                None
            }
            KeyCode::Backspace => {
                let popped = match self.field {
                    Field::Url => self.url_input.pop().is_some(),
                    Field::Key => self.key_input.pop().is_some(),
                };
                if popped {
                    if matches!(self.failure.as_deref(), Some(URL_TOO_LONG | KEY_TOO_LONG)) {
                        self.failure = None;
                    }
                    self.revision += 1;
                }
                None
            }
            KeyCode::Enter => {
                if self.field == Field::Url && !self.url_input.trim().is_empty() && self.key_input.trim().is_empty() {
                    self.field = Field::Key;
                    self.revision += 1;
                    None
                } else if self.can_submit() {
                    Some(Action::Submit)
                } else {
                    if self.url_input.trim().is_empty() {
                        self.field = Field::Url;
                        self.failure = Some("Enter an API base URL (for example, https://example.com/v1 or http://localhost:11434/v1).".into());
                    } else if self.key_input.trim().is_empty() {
                        self.field = Field::Key;
                        self.failure = Some("Enter a valid API key.".into());
                    }
                    self.revision += 1;
                    None
                }
            }
            KeyCode::Char(c) if typed(key.modifiers) => {
                self.push_char(c);
                None
            }
            _ => None,
        }
    }

    pub(super) fn act(&mut self, action: Action) -> Option<Outcome> {
        match action {
            Action::FocusUrl if self.editing && self.worker.is_none() => {
                self.field = Field::Url;
                self.revision += 1;
            }
            Action::FocusKey if self.editing && self.worker.is_none() => {
                if self.recording_blocked() {
                    self.failure = Some(KEY_RECORDING.into());
                } else {
                    self.field = Field::Key;
                }
                self.revision += 1;
            }
            Action::Edit if self.worker.is_none() => {
                if self.recording_blocked() {
                    self.failure = Some(KEY_RECORDING.into());
                } else {
                    self.editing = true;
                    self.field = Field::Url;
                    self.url_input = self.summary.as_ref().map_or_else(String::new, |s| s.base_url.clone());
                    self.key_input.clear();
                    self.status_note = None;
                    self.failure = None;
                }
                self.revision += 1;
            }
            Action::Back if self.editing && self.worker.is_none() && self.summary.is_some() => {
                self.editing = false;
                self.key_input.clear();
                self.url_input = self.summary.as_ref().map_or_else(String::new, |s| s.base_url.clone());
                self.failure = None;
                self.revision += 1;
            }
            Action::Submit if self.can_submit() => {
                if self.recording_blocked() {
                    self.key_input.clear();
                    self.failure = Some(KEY_RECORDING.into());
                } else {
                    self.failure = self.start_connect().err();
                }
                self.revision += 1;
            }
            Action::Refresh if !self.editing && self.worker.is_none() && self.summary.is_some() => {
                self.status_note = None;
                self.failure = self.start_refresh().err();
                self.revision += 1;
            }
            Action::Remove if !self.editing && self.worker.is_none() && self.summary.is_some() => {
                self.revision += 1;
                match compatible_remove() {
                    Ok(note) => {
                        self.summary = None;
                        self.editing = true;
                        self.url_input.clear();
                        self.key_input.clear();
                        self.failure = None;
                        self.status_note = None;
                        return Some(Outcome::Removed(note));
                    }
                    Err(error) => self.failure = Some(error),
                }
            }
            Action::Stop if self.worker.is_some() => {
                let kind = self.worker.as_ref().map(|w| w.kind);
                self.worker = None;
                self.failure = None;
                self.status_note = Some(match kind {
                    Some(JobKind::Connect) => "Connection check stopped.".into(),
                    _ => "Model refresh stopped.".into(),
                });
                self.revision += 1;
            }
            _ => {}
        }
        None
    }

    fn recording_blocked(&self) -> bool {
        !self.opens_here && std::env::var_os("TERN_TSP_RECORD").is_some()
    }

    fn push_char(&mut self, c: char) {
        match self.field {
            Field::Url => {
                if self.url_input.len() + c.len_utf8() <= MAX_URL {
                    if self.url_input.is_empty() && self.failure.as_deref() == Some(URL_TOO_LONG) {
                        self.failure = None;
                    }
                    self.url_input.push(c);
                    self.status_note = None;
                    self.revision += 1;
                } else if self.failure.as_deref() != Some(URL_TOO_LONG) {
                    self.failure = Some(URL_TOO_LONG.into());
                    self.revision += 1;
                }
            }
            Field::Key => {
                if self.recording_blocked() {
                    self.failure = Some(KEY_RECORDING.into());
                    self.revision += 1;
                    return;
                }
                if self.key_input.len() + c.len_utf8() <= MAX_KEY {
                    if self.key_input.is_empty() && self.failure.as_deref() == Some(KEY_TOO_LONG) {
                        self.failure = None;
                    }
                    self.key_input.push(c);
                    self.status_note = None;
                    self.revision += 1;
                } else if self.failure.as_deref() != Some(KEY_TOO_LONG) {
                    self.failure = Some(KEY_TOO_LONG.into());
                    self.revision += 1;
                }
            }
        }
    }

    fn start_connect(&mut self) -> Result<(), String> {
        let home = compatible_home()?;
        let url = self.url_input.trim().to_owned();
        let key = unwrapped(&std::mem::take(&mut self.key_input)).to_owned();
        let (output, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        thread::Builder::new()
            .name("compatible-connect".into())
            .spawn(move || {
                let _ = output.send(compatible_connect_in(&home, &url, key, &stopped).map(WorkerDone::Connected));
            })
            .map_err(|_| "Collab could not start the endpoint check.".to_owned())?;
        self.status_note = None;
        self.worker = Some(Worker { kind: JobKind::Connect, events, stop });
        Ok(())
    }

    fn start_refresh(&mut self) -> Result<(), String> {
        let home = compatible_home()?;
        let (output, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        thread::Builder::new()
            .name("compatible-models".into())
            .spawn(move || {
                let _ = output.send(compatible_refresh_in(&home, &stopped).map(WorkerDone::Refreshed));
            })
            .map_err(|_| "Collab could not start the model refresh.".to_owned())?;
        self.worker = Some(Worker { kind: JobKind::Refresh, events, stop });
        Ok(())
    }

    /// Masked preview of the API key field: fixed mask + character count.
    /// Never reveals any character or prefix of the secret.
    pub(super) fn shown_key(&self) -> Option<(&'static str, String)> {
        if self.key_input.is_empty() {
            return None;
        }
        let limit = if self.key_input.len() == MAX_KEY { " · limit reached" } else { "" };
        Some((COMPATIBLE_MASK, format!("{} characters{limit}", unwrapped(&self.key_input).chars().count())))
    }

    fn prompt(&self) -> &'static str {
        if self.first_member { SETUP_PROMPT } else { FORM_PROMPT }
    }

    pub(super) fn tern_body<M: Clone + Send + Sync + 'static>(&self, msg: impl Fn(Action) -> M) -> tern_sdk::ui::Col<M> {
        use tern_sdk::ui;
        let mut body = ui::col().key("body").gap(ui::Gap::Sm);
        let checking = self.worker.as_ref().map(|w| w.kind);
        if self.editing {
            body = body.child(ui::text(self.prompt()).key("why"));
            if let Some(summary) = &self.summary {
                let noun = if summary.model_count == 1 { "model" } else { "models" };
                let note = format!("Current endpoint: {} ({} {noun}) · kept until a new connection succeeds.", summary.base_url, summary.model_count);
                body = body.child(ui::text(ui::span(note).style(ui::Token::Dim)).key("current"));
            }
            let url_active = self.field == Field::Url;
            let key_active = self.field == Field::Key;
            let url_label = if url_active { "❯ API base URL (active · Tab switches)" } else { "API base URL" };
            let key_label = if key_active { "❯ API key (active · Tab switches)" } else { "API key" };
            let mut url_field = ui::input().key("url-field").readonly(true).mono(true).placeholder(URL_PLACEHOLDER);
            if !self.url_input.is_empty() {
                url_field = url_field.text(self.url_input.clone());
            }
            let mut key_field = ui::input().key("key-field").readonly(true).mono(true).placeholder(KEY_PLACEHOLDER);
            if let Some((mask, count)) = self.shown_key() {
                key_field = key_field.text(mask).suffix(count);
            } else if checking == Some(JobKind::Connect) {
                key_field = key_field.text(COMPATIBLE_MASK);
            }
            body = body
                .child(
                    ui::button(url_label)
                        .key("focus-url")
                        .variant(ui::ButtonVariant::Quiet)
                        .size(ui::ButtonSize::Sm)
                        .disabled(checking.is_some())
                        .on_click(msg(Action::FocusUrl)),
                )
                .child(url_field)
                .child(
                    ui::button(key_label)
                        .key("focus-key")
                        .variant(ui::ButtonVariant::Quiet)
                        .size(ui::ButtonSize::Sm)
                        .disabled(checking.is_some())
                        .on_click(msg(Action::FocusKey)),
                )
                .child(key_field);
            let mut actions = ui::row().key("actions").gap(ui::Gap::Sm).child(
                ui::button("Save connection")
                    .key("submit")
                    .variant(ui::ButtonVariant::Primary)
                    .disabled(!self.can_submit())
                    .keys(["enter"])
                    .on_click(msg(Action::Submit)),
            );
            if checking.is_some() {
                actions = actions.child(ui::button("Stop").key("stop").keys(["ctrl", "S"]).on_click(msg(Action::Stop)));
            } else if self.summary.is_some() {
                actions = actions.child(ui::button("Back").key("back-summary").keys(["ctrl", "B"]).on_click(msg(Action::Back)));
            }
            body = body.child(actions);
            if checking == Some(JobKind::Connect) {
                body = body.child(ui::text("Checking endpoint and reading /models…").key("verdict"));
            }
        } else if let Some(summary) = &self.summary {
            let noun = if summary.model_count == 1 { "model" } else { "models" };
            body = body
                .child(ui::text(format!("Endpoint: {}", summary.base_url)).key("endpoint"))
                .child(ui::text(format!("API key: {}", summary.masked_key)).key("masked-key"))
                .child(ui::text(format!("Catalog: {} {noun} listed", summary.model_count)).key("catalog"));
            if checking == Some(JobKind::Refresh) {
                body = body
                    .child(ui::text("Refreshing models…").key("verdict"))
                    .child(ui::button("Stop").key("stop").keys(["ctrl", "S"]).on_click(msg(Action::Stop)));
            } else {
                body = body.child(
                    ui::row()
                        .key("actions")
                        .gap(ui::Gap::Sm)
                        .child(ui::button("Refresh models").key("refresh").variant(ui::ButtonVariant::Primary).keys(["R"]).on_click(msg(Action::Refresh)))
                        .child(ui::button("Change connection").key("edit").keys(["C"]).on_click(msg(Action::Edit)))
                        .child(ui::button("Remove connection").key("remove").keys(["X"]).on_click(msg(Action::Remove))),
                );
            }
        }
        if let Some(note) = &self.status_note {
            body = body.child(ui::text(ui::span(note.clone()).style(ui::Token::Dim)).key("note"));
        }
        if let Some(failure) = &self.failure {
            body = body.child(ui::text(ui::span(failure.clone()).style(ui::Token::Error)).key("failure"));
        }
        body
    }

    pub(super) fn tern<M: Clone + Send + Sync + 'static>(&self, msg: impl Fn(Action) -> M) -> tern_sdk::Node<M> {
        use tern_sdk::ui;
        let close_label = if self.editing && self.worker.is_none() { "Cancel" } else { "Close" };
        ui::overlay()
            .key("compatible")
            .head("OpenAI Compatible")
            .size(ui::OverlaySize::Md)
            .modal(true)
            .on_action("close", msg(Action::Cancel))
            .child(self.tern_body(&msg))
            .end(ui::button(close_label).key("cancel").keys(["esc"]).on_click(msg(Action::Cancel)))
            .into()
    }

    pub(super) fn terminal(&self, frame: &mut ratatui::Frame, mut hit: impl FnMut(ratatui::layout::Rect, Action)) {
        use ratatui::{
            layout::{Alignment, Margin, Rect},
            style::{Color, Modifier, Style},
            text::{Line, Span},
            widgets::{Block, Borders, Clear, Paragraph, Wrap},
        };
        let available = if self.first_member {
            use super::setup::{BRAND_TEXT_WIDTH, brand_column};
            brand_column(frame.area(), BRAND_TEXT_WIDTH + 6).inner(Margin::new(0, 1))
        } else {
            frame.area().inner(Margin::new(2, 1))
        };
        let width = available.width.saturating_sub(2);
        let extra = self.failure.as_deref().map_or(0, |f| Paragraph::new(f).wrap(Wrap { trim: false }).line_count(width).max(1)) as u16
            + u16::from(self.status_note.is_some())
            + u16::from(self.editing && self.summary.is_some());
        let base_h = if self.editing { 13 } else { 12 };
        let height = available.height.min(base_h + extra);
        let area = Rect { y: available.y + (available.height - height) / 2, height, ..available };
        if area.width < 8 || area.height < 6 {
            return;
        }
        let mut block = Block::default().borders(Borders::ALL).title(" OpenAI Compatible ");
        if self.first_member {
            block = block.title_alignment(Alignment::Center);
        }
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);

        let mut y = inner.y;
        let mut row = |text: Line<'_>, action: Option<Action>| {
            let centered = self.first_member && action == Some(Action::Cancel);
            let hit_width = if centered { text.width().min(usize::from(inner.width)) as u16 } else { inner.width };
            let p = Paragraph::new(if centered { text.centered() } else { text }).wrap(Wrap { trim: false });
            let h = (p.line_count(inner.width) as u16).min(inner.bottom().saturating_sub(y));
            if h == 0 {
                return;
            }
            let rect = Rect { y, height: h, ..inner };
            frame.render_widget(p, rect);
            if let Some(a) = action {
                let x = if centered { rect.x + (rect.width - hit_width) / 2 } else { rect.x };
                hit(Rect { x, width: hit_width, ..rect }, a);
            }
            y += h;
        };

        let link = Style::default().fg(Color::Cyan);
        let dim = Style::default().fg(Color::DarkGray);
        let checking = self.worker.as_ref().map(|w| w.kind);
        let close = if self.editing && checking.is_none() { " Cancel [Esc] " } else { " Close [Esc] " };
        row(Line::styled(close, link), Some(Action::Cancel));
        row(Line::raw(""), None);

        if self.editing {
            row(Line::raw(self.prompt()), None);
            if let Some(summary) = &self.summary {
                let noun = if summary.model_count == 1 { "model" } else { "models" };
                let current = super::cut(&summary.base_url, usize::from(inner.width).saturating_sub(28).max(12));
                row(Line::styled(format!("Current: {current} ({} {noun} kept)", summary.model_count), dim), None);
            }
            let url_focused = self.field == Field::Url;
            let key_focused = self.field == Field::Key;
            let label_style = |focused| {
                if focused { Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD) } else { Style::default().fg(Color::Gray) }
            };
            row(Line::styled(if url_focused { "❯ API base URL" } else { "  API base URL" }, label_style(url_focused)), Some(Action::FocusUrl));
            let bar_w = usize::from(inner.width).saturating_sub(2).max(1);
            let bar_bg = |focused| Style::default().bg(if focused { Color::Indexed(238) } else { Color::DarkGray });
            let url_line = if self.url_input.is_empty() {
                let shown = super::cut(URL_PLACEHOLDER, bar_w);
                Line::styled(format!(" {shown:<bar_w$} "), bar_bg(url_focused).fg(Color::Gray).add_modifier(Modifier::ITALIC))
            } else {
                let text = tail_fit(&self.url_input, bar_w);
                Line::styled(format!(" {text:<bar_w$} "), bar_bg(url_focused).fg(Color::White))
            };
            row(url_line, Some(Action::FocusUrl));

            row(Line::styled(if key_focused { "❯ API key" } else { "  API key" }, label_style(key_focused)), Some(Action::FocusKey));
            let key_line = match self.shown_key() {
                Some((mask, count)) => {
                    let suffix = format!("  {count}");
                    let w = usize::from(inner.width).saturating_sub(suffix.width() + 2).max(8);
                    Line::from(vec![Span::styled(format!(" {mask:<w$} "), bar_bg(key_focused).fg(Color::White)), Span::styled(suffix, dim)])
                }
                None if checking == Some(JobKind::Connect) => Line::styled(format!(" {COMPATIBLE_MASK:<bar_w$} "), bar_bg(false).fg(Color::White)),
                None => {
                    let shown = super::cut(KEY_PLACEHOLDER, bar_w);
                    Line::styled(format!(" {shown:<bar_w$} "), bar_bg(key_focused).fg(Color::Gray).add_modifier(Modifier::ITALIC))
                }
            };
            row(key_line, Some(Action::FocusKey));

            if checking == Some(JobKind::Connect) {
                row(Line::from(vec![Span::raw("Checking endpoint and reading /models…  "), Span::styled(" Stop [Ctrl+S] ", link)]), Some(Action::Stop));
            } else if self.can_submit() {
                row(Line::styled(" Save connection [Enter] ", link.add_modifier(Modifier::BOLD)), Some(Action::Submit));
                if self.summary.is_some() {
                    row(Line::styled(" Back to saved connection [Ctrl+B] ", link), Some(Action::Back));
                }
            } else if self.summary.is_some() {
                row(Line::from(vec![Span::styled("Tab switches field · ", dim), Span::styled(" Back [Ctrl+B] ", link)]), Some(Action::Back));
            } else {
                row(Line::styled("Tab switches field · Enter advances or saves", dim), None);
            }
        } else if let Some(summary) = &self.summary {
            let noun = if summary.model_count == 1 { "model" } else { "models" };
            let url = super::cut(&summary.base_url, usize::from(inner.width).saturating_sub(11).max(12));
            row(Line::raw(format!("Endpoint: {url}")), None);
            row(Line::raw(format!("API key:  {}", summary.masked_key)), None);
            row(Line::raw(format!("Models:   {} {noun} listed", summary.model_count)), None);
            row(Line::raw(""), None);
            if checking == Some(JobKind::Refresh) {
                row(Line::from(vec![Span::raw("Refreshing models…  "), Span::styled(" Stop [Ctrl+S] ", link)]), Some(Action::Stop));
            } else {
                row(Line::styled(" Refresh models [R] ", link.add_modifier(Modifier::BOLD)), Some(Action::Refresh));
                row(Line::styled(" Change connection [C] ", link), Some(Action::Edit));
                row(Line::styled(" Remove connection [X] ", link), Some(Action::Remove));
            }
        }

        if let Some(note) = &self.status_note {
            row(Line::styled(note.as_str(), dim), None);
        }
        if let Some(failure) = &self.failure {
            row(Line::styled(failure.as_str(), Style::default().fg(Color::Red)), None);
        }
    }
}

/// Keeps the end of `text` visible inside `width` cells so typing at the end
/// of a long URL stays on screen.
fn tail_fit(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width <= 1 {
        return "…".repeat(width);
    }
    let keep = width - 1;
    let mut w = 0;
    let mut start = text.len();
    for (idx, ch) in text.char_indices().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > keep {
            break;
        }
        w += cw;
        start = idx;
    }
    format!("…{}", &text[start..])
}

fn typed(m: KeyModifiers) -> bool {
    let both = KeyModifiers::CONTROL | KeyModifiers::ALT;
    !m.intersects(both) || m.contains(both)
}

#[cfg(test)]
mod tests;
