//! The saved endpoints window shared by the terminal and Tern.

use super::*;
use crate::harness::others::endpoint::{self, Model};
use std::path::PathBuf;

const TITLE: &str = "Saved endpoints";
const MASK: &str = "••••••••";
const RECORDING: &str = "This session records input. Open a session without TSP recording to enter an API key.";
const MAX_FIELD: usize = 16 * 1024;
const FIELDS: [&str; 3] = ["API base URL", "Endpoint name", "API key"];
pub(super) const NO_TOOLS: &str = "The tool check found no tool calls. A member needs them; the turn stops if the endpoint refuses.";

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Pick(usize),
    Add,
    Refresh,
    Remove,
    Save,
    Back,
    Close,
}

struct Saved {
    name: String,
    models: Result<Vec<Model>, String>,
}

enum Page {
    List,
    Add { fields: [String; 3], name_set: bool },
    Endpoint(usize),
    Window { endpoint: usize, model: usize, input: String },
    Remove(usize),
    Choose { endpoint: usize, model: String },
}

struct Row {
    text: String,
    action: Action,
}

struct Job {
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<Vec<Saved>, String>>,
}

impl Job {
    fn execute(home: &Path, stop: &AtomicBool, operation: impl FnOnce(&Path, &AtomicBool) -> Result<(), String>) -> Option<Result<Vec<Saved>, String>> {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        let result = operation(home, stop);
        (!stop.load(Ordering::Acquire)).then(|| result.map(|()| saved(home)))
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub(super) struct ToolCheck {
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<bool, String>>,
}

impl ToolCheck {
    pub(super) fn start(home: PathBuf, model: &str) -> Result<Self, String> {
        let (name, id) = endpoint::split_model(model).ok_or("Choose a saved endpoint model.")?;
        let (name, id) = (name.to_owned(), id.to_owned());
        let (tx, result) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let check = stop.clone();
        thread::Builder::new()
            .name("endpoint-tool-check".into())
            .spawn(move || {
                if !check.load(Ordering::Acquire) {
                    let _ = tx.send(endpoint::probe(&home, &name, &id, &check));
                }
            })
            .map_err(|e| format!("Cannot start the tool check: {e}"))?;
        Ok(Self { stop, result })
    }

    pub(super) fn poll(&self) -> Option<Result<bool, String>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("The tool check stopped.".into())),
        }
    }
}

impl Drop for ToolCheck {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub(super) struct Window {
    home: PathBuf,
    saves: Vec<Saved>,
    job: Option<Job>,
    page: Page,
    pick: usize,
    note: Option<String>,
    recording: bool,
    setup: bool,
    check: Option<ToolCheck>,
    chosen: Option<String>,
}

impl App {
    pub(super) fn secret_window(&self) -> bool {
        self.sign_in.is_some() || self.other_endpoints.is_some()
    }

    pub(super) fn checking_endpoint(&self) -> bool {
        self.has_tool_check() || self.other_endpoints.as_ref().is_some_and(Window::busy)
    }

    pub(super) fn poll_endpoints(&mut self) {
        if self.other_endpoints.as_mut().is_some_and(Window::poll) {
            self.refresh_others();
        }
        self.poll_model_choice();
    }
}

fn saved(home: &Path) -> Vec<Saved> {
    endpoint::list(home).into_iter().map(|(name, got)| Saved { name, models: got.map(|e| e.models) }).collect()
}

impl Window {
    pub(super) fn new(home: PathBuf, recording: bool) -> Self {
        let saves = saved(&home);
        Self { home, saves, job: None, page: Page::List, pick: 0, note: None, recording, setup: false, check: None, chosen: None }
    }

    pub(super) fn setup(home: PathBuf, recording: bool) -> Self {
        Self { setup: true, ..Self::new(home, recording) }
    }

    pub(super) fn take_model(&mut self) -> Option<String> {
        self.chosen.take()
    }

    pub(super) fn busy(&self) -> bool {
        self.job.is_some() || self.check.is_some()
    }

    pub(super) fn poll(&mut self) -> bool {
        if let Some(result) = self.check.as_ref().and_then(ToolCheck::poll) {
            self.check = None;
            if let Page::Choose { endpoint, model } = &self.page {
                if let Ok(tools) = result
                    && let Some((_, id)) = endpoint::split_model(model)
                    && let Ok(models) = &mut self.saves[*endpoint].models
                    && let Some(row) = models.iter_mut().find(|m| m.id == id)
                {
                    row.tools = Some(tools);
                }
                match result {
                    Ok(true) => self.chosen = Some(model.clone()),
                    Ok(false) => self.note = Some(NO_TOOLS.into()),
                    Err(reason) => self.note = Some(reason),
                }
            }
            return true;
        }
        let Some(job) = &self.job else { return false };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err("The endpoint check stopped.".into()),
        };
        self.job = None;
        match result {
            Ok(saves) => {
                self.note = matches!(self.page, Page::Add { .. }).then(|| "Endpoint saved.".into());
                self.saves = saves;
                self.page = Page::List;
                self.pick = 0;
            }
            Err(reason) => self.note = Some(reason),
        }
        true
    }

    fn run(&mut self, operation: impl FnOnce(&Path, &AtomicBool) -> Result<(), String> + Send + 'static) {
        let (tx, result) = mpsc::channel();
        let home = self.home.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let check = stop.clone();
        match thread::Builder::new().name("endpoint-check".into()).spawn(move || {
            if let Some(got) = Job::execute(&home, &check, operation) {
                let _ = tx.send(got);
            }
        }) {
            Ok(_) => self.job = Some(Job { stop, result }),
            Err(error) => self.note = Some(format!("Cannot start the endpoint check: {error}")),
        }
    }

    pub(super) fn act(&mut self, action: Action) -> bool {
        if matches!(action, Action::Back)
            && self.check.is_some()
            && let Page::Choose { endpoint, .. } = self.page
        {
            self.check = None;
            self.show(Page::Endpoint(endpoint));
            return false;
        }
        if matches!(action, Action::Close) || (matches!(action, Action::Back) && (self.busy() || matches!(self.page, Page::List))) {
            return true;
        }
        if self.busy() {
            return false;
        }
        self.note = None;
        match (action, &mut self.page) {
            (Action::Add, Page::List) if self.recording => self.note = Some(RECORDING.into()),
            (Action::Add, Page::List) => self.show(Page::Add { fields: Default::default(), name_set: false }),
            (Action::Pick(i), Page::List) if i < self.saves.len() => self.show(Page::Endpoint(i)),
            (Action::Pick(i), Page::Add { .. }) if i < 3 => self.pick = i,
            (Action::Pick(i), Page::Endpoint(at)) if self.setup => {
                let at = *at;
                if let Some(m) = self.model(at, i) {
                    let tools = m.tools;
                    let model = endpoint::member_model(&self.saves[at].name, &m.id);
                    match tools {
                        Some(true) => {
                            self.chosen = Some(model);
                            return false;
                        }
                        Some(false) => self.note = Some(NO_TOOLS.into()),
                        None => match ToolCheck::start(self.home.clone(), &model) {
                            Ok(check) => self.check = Some(check),
                            Err(reason) => self.note = Some(reason),
                        },
                    }
                    self.show(Page::Choose { endpoint: at, model });
                }
            }
            (Action::Pick(i), Page::Endpoint(at)) => {
                let at = *at;
                if let Some(model) = self.model(at, i).filter(|m| m.window.is_none()) {
                    let input = model.window_set.map_or_else(String::new, |w| w.to_string());
                    self.show(Page::Window { endpoint: at, model: i, input });
                }
            }
            (Action::Remove, Page::Endpoint(at)) => {
                let at = *at;
                self.show(Page::Remove(at));
            }
            (Action::Refresh, Page::Endpoint(at)) => {
                let name = self.saves[*at].name.clone();
                self.run(move |home, stop| endpoint::refresh(home, &name, stop).map(drop));
            }
            (Action::Save, Page::Add { fields, .. }) => {
                let [url, name, key] = fields;
                let input = endpoint::parse_base_url(url).and_then(|url| endpoint::valid_name(name).map(|()| url));
                match input {
                    Ok(url) => {
                        let (name, key) = (name.clone(), std::mem::take(key));
                        self.run(move |home, stop| endpoint::add(home, &name, &url, key, stop).map(drop));
                    }
                    Err(reason) => self.note = Some(reason.into()),
                }
            }
            (Action::Save, Page::Remove(at)) => {
                let name = self.saves[*at].name.clone();
                self.run(move |home, _| endpoint::remove(home, &name).map(drop));
            }
            (Action::Save, Page::Window { endpoint: at, model, input }) => {
                let (at, model) = (*at, *model);
                let value = if input.is_empty() { Some(None) } else { input.parse::<u64>().ok().filter(|&n| n > 0).map(Some) };
                match (value, self.model(at, model)) {
                    (Some(window), Some(model)) => {
                        let (name, id) = (self.saves[at].name.clone(), model.id.clone());
                        self.run(move |home, _| endpoint::set_window(home, &name, &id, window).map(drop));
                    }
                    (None, _) => self.note = Some("Enter a positive number of tokens.".into()),
                    _ => {}
                }
            }
            (Action::Save, Page::Choose { model, .. }) => self.chosen = Some(model.clone()),
            (Action::Back, Page::Window { endpoint, .. } | Page::Remove(endpoint) | Page::Choose { endpoint, .. }) => {
                let at = *endpoint;
                self.show(Page::Endpoint(at));
            }
            (Action::Back, _) => self.show(Page::List),
            _ => {}
        }
        false
    }

    fn model(&self, endpoint: usize, model: usize) -> Option<&Model> {
        self.saves.get(endpoint)?.models.as_ref().ok()?.get(model)
    }

    fn show(&mut self, page: Page) {
        self.page = page;
        self.pick = 0;
    }

    fn edit(&mut self, change: impl FnOnce(&mut String)) {
        if self.busy() {
            return;
        }
        match &mut self.page {
            Page::Add { fields, name_set } => {
                change(&mut fields[self.pick]);
                if self.pick == 1 {
                    *name_set = true;
                } else if self.pick == 0 && !*name_set {
                    let taken = self.saves.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
                    fields[1] = endpoint::suggest_name(&fields[0], &taken);
                }
            }
            Page::Window { input, .. } => change(input),
            _ => return,
        }
        self.note = None;
    }

    pub(super) fn paste(&mut self, text: &str) {
        self.edit(|field| {
            let text = text.trim();
            if text.len() <= MAX_FIELD && !text.chars().any(char::is_control) {
                field.clear();
                field.push_str(text);
            }
        });
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let action = match key.code {
            KeyCode::Esc => Action::Back,
            KeyCode::Char('c') if ctrl => Action::Close,
            _ if self.busy() => return false,
            KeyCode::Char('a') if ctrl => {
                self.edit(String::clear);
                return false;
            }
            KeyCode::Backspace => {
                self.edit(|field| {
                    field.pop();
                });
                return false;
            }
            KeyCode::Char(c) if !c.is_control() && (!ctrl || key.modifiers.contains(KeyModifiers::ALT)) => {
                self.edit(|field| {
                    if field.len() + c.len_utf8() <= MAX_FIELD {
                        field.push(c);
                    }
                });
                return false;
            }
            KeyCode::Enter if self.save_button().is_some() => Action::Save,
            KeyCode::Enter => self.row(self.pick).map_or(Action::Add, |r| r.action),
            KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab => {
                let count = self.rows().max(1);
                self.pick = if matches!(key.code, KeyCode::Up | KeyCode::BackTab) { (self.pick + count - 1) % count } else { (self.pick + 1) % count };
                return false;
            }
            _ => return false,
        };
        self.act(action)
    }

    fn rows(&self) -> usize {
        match &self.page {
            Page::List => self.saves.len() + 1,
            Page::Endpoint(at) => self.saves[*at].models.as_ref().map_or(0, Vec::len) + 2,
            Page::Add { .. } => 3,
            Page::Window { .. } | Page::Remove(_) | Page::Choose { .. } => 0,
        }
    }

    fn row(&self, i: usize) -> Option<Row> {
        let (text, action) = match &self.page {
            Page::List if i == self.saves.len() => ("Add endpoint".into(), Action::Add),
            Page::List => (self.saves.get(i)?.name.clone(), Action::Pick(i)),
            Page::Endpoint(at) => match (i, self.model(*at, i.saturating_sub(2))) {
                (0, _) => ("Refresh models".into(), Action::Refresh),
                (1, _) => ("Remove endpoint".into(), Action::Remove),
                (_, Some(m)) => {
                    let context = m.window.map(|w| format!("{w} (from the endpoint)")).or_else(|| m.window_set.map(|w| w.to_string()));
                    let tools = match m.tools {
                        Some(true) => " · calls tools",
                        Some(false) => " · no tool calls",
                        None => "",
                    };
                    (format!("{} · Context window: {}{tools}", m.id, context.as_deref().unwrap_or("32k (assumed)")), Action::Pick(i - 2))
                }
                _ => return None,
            },
            Page::Add { fields, .. } => (format!("{}: {}", FIELDS.get(i)?, field_value(fields, i)), Action::Pick(i)),
            _ => return None,
        };
        Some(Row { text, action })
    }

    fn message(&self) -> Option<&str> {
        self.note.as_deref().or_else(|| match self.page {
            Page::List if self.saves.is_empty() => Some("No saved endpoints."),
            Page::Endpoint(at) => self.saves[at].models.as_ref().err().map(String::as_str),
            _ => None,
        })
    }

    fn prompt(&self) -> Option<String> {
        match &self.page {
            Page::Window { input, .. } => Some(format!("Context window (tokens): {input}\nLeave empty to use 32k.")),
            Page::Remove(at) => {
                Some(format!("Remove {}?\nMembers that use this endpoint cannot start a new turn until you add it again.", self.saves[*at].name))
            }
            Page::Choose { model, .. } => Some(model.clone()),
            _ => None,
        }
    }

    fn save_button(&self) -> Option<&'static str> {
        match &self.page {
            Page::Add { .. } => Some("Save endpoint"),
            Page::Window { .. } => Some("Save"),
            Page::Remove(_) => Some("Remove"),
            Page::Choose { .. } => Some("Use this model"),
            _ => None,
        }
    }

    fn shown_rows(&self, count: usize) -> impl Iterator<Item = (usize, Row)> + '_ {
        let first = self.pick.saturating_sub(count.saturating_sub(1));
        (first..self.rows().min(first + count)).filter_map(move |i| self.row(i).map(|r| (i, r)))
    }

    fn checking(&self) -> &'static str {
        if self.check.is_some() { "Checking tool calls…" } else { "Checking the model list…" }
    }

    pub(super) fn tern(&self) -> tern_sdk::ui::Node<tsp::Msg> {
        use tern_sdk::ui;
        let act = tsp::Msg::EndpointAction;
        let mut body = ui::col().key("body").gap(ui::Gap::Sm);
        if let Some(prompt) = self.prompt() {
            body = body.child(ui::text(prompt).key("prompt"));
        }
        if self.busy() {
            body = body.child(ui::text(self.checking()).key("checking"));
        } else {
            if let Page::Add { fields, .. } = &self.page {
                for (i, label) in FIELDS.iter().enumerate() {
                    let input = ui::input()
                        .key(format!("field{i}"))
                        .prompt(format!("{label}: "))
                        .text(field_value(fields, i))
                        .readonly(true)
                        .on_click(act(Action::Pick(i)));
                    body = body.child(if i == self.pick { input.suffix("Editing") } else { input });
                }
            } else {
                for (i, row) in self.shown_rows(8) {
                    let mut button = ui::button(row.text).key(format!("row{i}")).on_click(act(row.action));
                    if i == self.pick {
                        button = button.variant(ui::ButtonVariant::Primary);
                    }
                    body = body.child(button);
                }
            }
            if let Some(label) = self.save_button() {
                body = body.child(ui::button(label).key("save").keys(["enter"]).on_click(act(Action::Save)));
            }
        }
        if let Some(note) = self.message() {
            body = body.child(ui::text(note.to_owned()).key("note"));
        }
        let close = if matches!(self.page, Page::Remove(_)) || self.busy() {
            "Cancel"
        } else if matches!(self.page, Page::List) {
            "Close"
        } else {
            "Back"
        };
        ui::overlay()
            .key("endpoints")
            .head(TITLE)
            .size(ui::OverlaySize::Md)
            .modal(true)
            .on_action("close", act(Action::Close))
            .child(body)
            .end(ui::button(close).key("back").keys(["esc"]).on_click(act(Action::Back)))
            .into()
    }

    pub(super) fn terminal(&self, frame: &mut Frame, mut hit: impl FnMut(Rect, Action)) {
        use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
        let screen = frame.area();
        let width = screen.width.saturating_sub(4).min(80);
        let height = screen.height.saturating_sub(2).min(21);
        let area = Rect::new((screen.width - width) / 2, (screen.height - height) / 2, width, height);
        let block = Block::bordered().title(" Saved endpoints ");
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let mut y = inner.y;
        let mut draw = |text: &str, selected, action: Option<Action>| {
            let line = if selected { Line::styled(text, Style::default().fg(Color::Cyan)) } else { Line::raw(text) };
            let p = Paragraph::new(line).wrap(Wrap { trim: false });
            let h = (p.line_count(inner.width) as u16).min(inner.bottom().saturating_sub(y));
            if h > 0 {
                let rect = Rect { y, height: h, ..inner };
                frame.render_widget(p, rect);
                if let Some(act) = action {
                    hit(rect, act);
                }
                y += h;
            }
        };
        draw(" Back or close [Esc] ", false, Some(Action::Back));
        if let Some(prompt) = self.prompt() {
            for line in prompt.lines() {
                draw(line, false, None);
            }
        }
        if self.busy() {
            draw(self.checking(), false, None);
        } else {
            if let Some(label) = self.save_button() {
                draw(&format!("{label} [Enter]"), false, Some(Action::Save));
            }
            if let Some(note) = self.message() {
                draw(note, false, None);
            }
            for (i, row) in self.shown_rows(usize::from(inner.height.saturating_sub(8)).clamp(1, 8)) {
                draw(
                    &format!("{} {}", if i == self.pick { "›" } else { " " }, cut(&row.text, usize::from(inner.width.saturating_sub(2)))),
                    i == self.pick,
                    Some(row.action),
                );
            }
        }
    }
}

fn field_value(fields: &[String; 3], i: usize) -> String {
    if i == 2 && !fields[i].is_empty() { MASK.into() } else { cut(&fields[i], 70) }
}
