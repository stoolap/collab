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

//! The person's startup choice. The harness, not this screen, enforces it.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use serde_json::Value;
use tern_sdk::{Input, Session, SurfaceOptions, ui};

use super::tsp::{self, Msg};
use crate::harness::{antigravity, claude};
use crate::platform::paths::Paths;
use crate::trust::{File, Key, Records, Snapshot};

const TICK: Duration = Duration::from_millis(50);
const TITLE: &str = "Trust this repository?";
const WHY: &str = "This repository can run programs when members start.";
const LIMIT: &str = "The list is for review. It does not show the scripts these commands call.";
const DECLINE: &str = "Without trust, Claude Code skips project settings, CLAUDE.md, skills, commands and subagents. Antigravity members with untrusted launch files do not start.";
const TRUST: &str = "Trust repository";
const SKIP: &str = "Start without project settings";
const T: KeyEvent = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE);
const S: KeyEvent = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
const ESC: KeyEvent = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Trust,
    Skip,
    Exit,
}

#[derive(Default)]
struct Keys {
    command: Option<usize>,
}

impl Keys {
    fn action(&mut self, key: KeyEvent) -> Option<Action> {
        const STOP: &[char] = &['s', 't', 'o', 'p'];
        if key.kind == KeyEventKind::Release {
            return None;
        }
        if key.code == KeyCode::Esc || key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Some(Action::Exit);
        }
        if let Some(offset) = self.command.as_mut() {
            match key.code {
                KeyCode::Enter => return (self.command.take() == Some(STOP.len())).then_some(Action::Exit),
                KeyCode::Backspace if *offset != 0 && *offset <= STOP.len() => *offset -= 1,
                KeyCode::Char(c) if STOP.get(*offset) == Some(&c) => *offset += 1,
                _ => *offset = usize::MAX,
            }
            return None;
        }
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) {
            return None;
        }
        match key.code {
            KeyCode::Char('t' | 'T') => Some(Action::Trust),
            KeyCode::Char('s' | 'S') => Some(Action::Skip),
            KeyCode::Char('/') => {
                self.command = Some(0);
                None
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct Review {
    keys: BTreeSet<Key>,
    outside: BTreeSet<String>,
    rows: Vec<String>,
    issue: Option<String>,
}

fn worktrees(paths: &Paths) -> io::Result<BTreeMap<PathBuf, String>> {
    let mut trees = BTreeMap::new();
    let dir = match std::fs::read_dir(paths.data.join("worktrees")) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(trees),
        Err(e) => return Err(e),
    };
    for entry in dir {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str().filter(|name| crate::runtime::hub::valid_name(name)) {
            trees.insert(crate::platform::paths::canonical(&entry.path())?, name.to_owned());
        }
    }
    Ok(trees)
}

impl Review {
    fn needed(paths: &Paths) -> Option<Self> {
        let mut review = Self::default();
        let trees = match worktrees(paths) {
            Ok(trees) => trees,
            Err(e) => {
                review.issue = Some(format!("Cannot inspect member worktrees: {e}. Check the local worktree directory and restart."));
                BTreeMap::new()
            }
        };
        let mut sources = Vec::new();
        for dir in std::iter::once(&paths.root).chain(trees.keys()) {
            for (provider, scan) in [("Claude Code", claude::trust_sources(&paths.root, dir, None)), ("Antigravity", antigravity::trust_sources(dir, &[]))] {
                match scan {
                    Ok(items) => sources.extend(items.into_iter().map(|item| (provider, item))),
                    Err(e) if review.issue.is_none() => {
                        review.issue = Some(format!("Cannot inspect {provider} launch files: {e}. Check the files and restart."));
                    }
                    Err(_) => {}
                }
            }
        }
        let records = match Records::load(paths) {
            Ok(records) => records,
            Err(e) => {
                review.issue = Some(format!("Cannot read Collab's trust record: {e}. Repair or move the local trust file, then restart."));
                Records::default()
            }
        };
        let mut seen = BTreeSet::new();
        for (provider, source) in sources {
            if !records.contains(source.key) && seen.insert((provider, source.location.clone(), source.key)) {
                review.add(paths, &trees, provider, source);
            }
        }
        (review.issue.is_some() || !review.keys.is_empty()).then_some(review)
    }

    fn add(&mut self, paths: &Paths, trees: &BTreeMap<PathBuf, String>, provider: &str, source: Snapshot) {
        self.keys.insert(source.key);
        let place = if source.external {
            for file in &source.files {
                self.outside.insert(format!("Outside this repository: {}", plain(&file.path.to_string_lossy(), usize::MAX)));
            }
            "Outside this repository".to_owned()
        } else if let Some((_, member)) = trees.iter().find(|(dir, _)| source.location.starts_with(dir)) {
            format!("@{member}'s worktree")
        } else if source.location.starts_with(&paths.root) {
            "This repository".to_owned()
        } else {
            format!("Worktree: {}", plain(&source.location.to_string_lossy(), 120))
        };
        let first = self.rows.len();
        for file in &source.files {
            for detail in entries(file) {
                self.rows.push(format!("{provider} · {place}: {detail}"));
            }
        }
        if self.rows.len() == first {
            let path = source.location.strip_prefix(&paths.root).ok().filter(|p| !p.as_os_str().is_empty());
            let file = source.files.first().map(|f| f.name.as_path());
            let name = path.or(file).unwrap_or(Path::new("launch files"));
            self.rows.push(format!("{provider} · {place}: {}", plain(&name.to_string_lossy(), 120)));
        }
    }

    fn can_trust(&self) -> bool {
        self.issue.is_none()
    }

    fn details(&self, limit: usize) -> impl Iterator<Item = String> + '_ {
        self.outside
            .iter()
            .cloned()
            .chain(self.rows.iter().take(limit).cloned())
            .chain((self.rows.len() > limit).then(|| format!("+{} more", self.rows.len() - limit)))
    }

    /// On a save error keep the choice open, but never offer to overwrite
    /// a record we could not read. Display only the digests already shown.
    fn choose(&mut self, paths: &Paths, action: Action) -> Option<bool> {
        match action {
            Action::Exit => Some(false),
            Action::Skip => Some(true),
            Action::Trust if self.can_trust() => match Records::approve(paths, self.keys.iter().copied()) {
                Ok(()) => Some(true),
                Err(e) => {
                    self.issue = Some(format!("Cannot save repository trust: {e}. Check Collab's local trust file and restart."));
                    None
                }
            },
            Action::Trust => None,
        }
    }
}

/// Untrusted display text must not create another row or reorder the label.
fn plain(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut out: String = chars
        .by_ref()
        .take(limit)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn entries(file: &File) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<Value>(&file.bytes) else { return Vec::new() };
    let mut rows = Vec::new();
    if let Some(servers) = value["mcpServers"].as_object() {
        for (name, spec) in servers {
            let mut command = plain(spec["command"].as_str().unwrap_or("no local command"), 100);
            if let Some(args) = spec["args"].as_array() {
                for arg in args.iter().filter_map(Value::as_str).take(10) {
                    if command.len() >= 120 {
                        break;
                    }
                    command.push(' ');
                    command.push_str(&plain(arg, 60));
                }
            }
            rows.push(format!("MCP {}: {}", plain(name, 48), plain(&command, 120)));
        }
    }
    let mut hooks = |value: &Value| {
        if let Some(events) = value.as_object() {
            for (event, specs) in events {
                for spec in specs.as_array().into_iter().flatten() {
                    for entry in std::iter::once(spec).chain(spec["hooks"].as_array().into_iter().flatten()) {
                        if let Some(command) = entry["command"].as_str() {
                            rows.push(format!("{} hook: {}", plain(event, 40), plain(command, 120)));
                        }
                    }
                }
            }
        }
    };
    hooks(&value["hooks"]);
    if file.name.file_name().is_some_and(|name| name == "hooks.json") {
        for group in value.as_object().into_iter().flat_map(|groups| groups.values()) {
            hooks(group);
        }
    }
    if value.get("apiKeyHelper").is_some() {
        rows.push("Sets an API key helper.".to_owned());
    }
    if value.get("env").is_some() {
        rows.push("Sets environment variables.".to_owned());
    }
    if value.get("enabledPlugins").is_some() {
        rows.push("Enables or disables plugins.".to_owned());
    }
    rows
}

pub(super) fn ask(paths: &Paths, session: Option<&mut Session<Msg>>) -> io::Result<bool> {
    let Some(review) = Review::needed(paths) else { return Ok(true) };
    match session {
        Some(session) => tern(paths, review, session),
        None => terminal(paths, review),
    }
}

fn title(review: &Review) -> &'static str {
    if review.can_trust() { TITLE } else { "Repository trust unavailable" }
}

fn terminal_lines(review: &Review, area: Rect, page: &mut usize) -> (Vec<Line<'static>>, bool) {
    use super::setup::{BRAND_TEXT_WIDTH, BRAND_WIDTH, brand_column};

    let bold = Style::default().add_modifier(Modifier::BOLD);
    let wide = brand_column(area, BRAND_WIDTH).width.max(1);
    let width = wide.min(BRAND_TEXT_WIDTH);
    let height = usize::from(area.height);
    let mut intro = vec![Line::styled(title(review), bold).centered(), WHY.into()];
    if let Some(issue) = &review.issue {
        intro.push(plain(issue, 250).into());
    }
    let mut footer = vec![LIMIT.into(), DECLINE.into()];
    if review.can_trust() {
        footer.push(Line::styled(format!("(T) {TRUST}"), bold).centered());
    }
    let skip = Line::styled(format!("(S) {SKIP}"), bold).centered();
    let exit = Line::from("Esc or /stop  Exit").centered();
    footer.extend([skip.clone(), exit.clone()]);
    let fixed: usize = intro
        .iter()
        .chain(&footer)
        .map(|line| {
            let columns = if line.alignment == Some(Alignment::Center) { wide } else { width };
            Paragraph::new(line.clone()).wrap(Wrap { trim: true }).line_count(columns)
        })
        .sum();
    // The smallest Brand has the wordmark (4 rows) and version. Reserve a
    // row for the page controls as well, before any launcher text.
    let room = height.saturating_sub(fixed + 6);
    if room == 0 {
        return (vec![exit, skip, Line::from("Enlarge the window to review launch files.").centered()], false);
    }
    let details: Vec<_> = review.outside.iter().chain(&review.rows).flat_map(|s| super::render::wrap(s, usize::from(width))).collect();
    let pages = details.len().div_ceil(room).max(1);
    *page = (*page).min(pages - 1);
    let first = *page * room;
    let end = (first + room).min(details.len());
    intro.extend(details[first..end].iter().cloned().map(Line::from));
    if pages > 1 {
        let more = details.len() - end;
        let suffix = if more == 0 { String::new() } else { format!(" · +{more} more") };
        intro.push(Line::from(format!("PgUp/PgDn  {}/{pages}{suffix}", *page + 1)).centered());
    }
    intro.extend(footer);
    (intro, true)
}

fn terminal(paths: &Paths, mut review: Review) -> io::Result<bool> {
    let mut term = ratatui::try_init()?;
    let mut out = io::stdout();
    let result = (|| {
        crossterm::execute!(out, event::EnableBracketedPaste)?;
        let mut keys = Keys::default();
        let mut page = 0;
        loop {
            let mut full = false;
            term.draw(|frame| {
                let area = frame.area();
                let (lines, fits) = terminal_lines(&review, area, &mut page);
                full = fits;
                if full {
                    frame.render_widget(super::setup::branded(lines), area);
                } else {
                    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
                }
            })?;
            loop {
                if !event::poll(TICK)? {
                    continue;
                }
                match event::read()? {
                    Event::Resize(..) => break,
                    Event::Key(key) if key.kind != KeyEventKind::Release && key.code == KeyCode::PageUp => {
                        page = page.saturating_sub(1);
                        break;
                    }
                    Event::Key(key) if key.kind != KeyEventKind::Release && key.code == KeyCode::PageDown => {
                        page = page.saturating_add(1);
                        break;
                    }
                    Event::Key(key) => {
                        if let Some(action) = keys.action(key) {
                            if action == Action::Trust && !full {
                                continue;
                            }
                            if let Some(go) = review.choose(paths, action) {
                                return Ok(go);
                            }
                            break;
                        }
                    }
                    Event::Paste(text) if text.trim() == "/stop" => return Ok(false),
                    _ => {}
                }
            }
        }
    })();
    let paste = crossterm::execute!(out, event::DisableBracketedPaste);
    let restored = ratatui::try_restore();
    result.and_then(|go| paste.and(restored).map(|()| go))
}

fn view(review: &Review, logo: Option<&String>) -> ui::View<Msg> {
    let brand = tsp::brand(ui::col().key("brand").role("collab.setup.brand"), logo);
    let mut body =
        ui::col().key("body").role("collab.brand.body").child(ui::text(title(review)).key("title").role("collab.setup.title")).child(ui::text(WHY).key("why"));
    if let Some(issue) = &review.issue {
        body = body.child(ui::text(plain(issue, 250)).key("error"));
    }
    for (i, row) in review.details(4).enumerate() {
        body = body.child(ui::text(row).key(format!("source-{i}")));
    }
    let mut actions = ui::row().key("actions").role("collab.setup.actions");
    if review.can_trust() {
        actions = actions.child(tsp::keyed(TRUST, T).key("trust").on_click(Msg::Trust(Action::Trust)));
    }
    actions = actions
        .child(tsp::keyed(SKIP, S).key("skip").on_click(Msg::Trust(Action::Skip)))
        .child(tsp::keyed("Exit", ESC).key("exit").on_click(Msg::Trust(Action::Exit)));
    let body = body.child(ui::text(LIMIT).key("limit")).child(ui::text(DECLINE).key("decline")).child(actions);
    ui::View::new().main(ui::col().child(ui::col().key("repository-trust").role("collab.setup").child(brand).child(body)))
}

fn tern(paths: &Paths, mut review: Review, session: &mut Session<Msg>) -> io::Result<bool> {
    let logo = tsp::logo_blob(session);
    let surface = session.open(SurfaceOptions::screen().title("collab").role("omp.session")).map_err(io::Error::other)?;
    let result = (|| {
        session.stylesheet(surface, "collab", Some(tsp::SHEET)).map_err(io::Error::other)?;
        let mut keys = Keys::default();
        loop {
            session.render(surface, view(&review, logo.as_ref())).map_err(io::Error::other)?;
            loop {
                let action = match session.next(Some(TICK)) {
                    Ok(Some(Input::Msg(Msg::Trust(action), _))) => Some(action),
                    Ok(Some(Input::Msg(Msg::StopAll, _))) => Some(Action::Exit),
                    Ok(Some(Input::Msg(Msg::Send(text), _))) if text.trim() == "/stop" => Some(Action::Exit),
                    Ok(Some(Input::Key(key))) if key.name == "paste" => key.text.is_some_and(|text| text.trim() == "/stop").then_some(Action::Exit),
                    Ok(Some(Input::Key(key))) => tsp::key_event(&key).and_then(|key| keys.action(key)),
                    Ok(Some(Input::Event(tern_sdk::wire::Event::Gone(_)))) if !session.is_open(surface) => return Ok(false),
                    Ok(_) => None,
                    Err(tern_sdk::Error::InputClosed) => return Ok(false),
                    Err(e) => return Err(io::Error::other(e)),
                };
                if let Some(action) = action {
                    if let Some(go) = review.choose(paths, action) {
                        return Ok(go);
                    }
                    break;
                }
            }
        }
    })();
    let closed = if session.is_open(surface) { session.close_surface(surface, false).map_err(io::Error::other) } else { Ok(()) };
    result.and_then(|go| closed.map(|()| go))
}

#[cfg(test)]
mod tests;
