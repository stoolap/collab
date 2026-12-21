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

use crossterm::event::{self, Event};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use serde_json::Value;
use tern_sdk::{Input, Session, SurfaceOptions, ui};

use super::key::{KeyCode, KeyEvent, KeyModifiers};
use super::terminal_input::terminal_key;
use super::tsp::{self, Msg};
use crate::harness::{antigravity, claude};
use crate::platform::paths::Paths;
use crate::trust::{File, Key, Records, Snapshot, worktrees};

const TICK: Duration = Duration::from_millis(50);
const TITLE: &str = "Trust this repository?";
// Each fits one row of the 48-cell column: with a line for each platform the
// default view is five rows.
const WHY: &str = "Its files can run programs when members start.";
const WHEN: &str = "Trust it only if you know who wrote these files.";
const SKIPS: &str = "Without trust, members start without project settings.";
const NO_START: &str = "Antigravity members do not start.";
const LIMIT: &str = "The list is for review. It does not show the scripts these commands call.";
const DECLINE: &str = "Without trust, Claude Code skips project settings, CLAUDE.md, skills, commands and subagents. Antigravity members with untrusted launch files do not start.";
const TRUST: &str = "Trust repository";
const SKIP: &str = "Start without project settings";
const CLAUDE: &str = "Claude Code";
const ANTIGRAVITY: &str = "Antigravity";
const T: KeyEvent = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE);
const S: KeyEvent = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
const D: KeyEvent = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
const ESC: KeyEvent = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

#[derive(Clone, Copy, Debug)]
pub enum Decision<'a> {
    Trust(&'a Review),
    Skip,
    Exit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Trust,
    Skip,
    /// Opens or closes the full list; it chooses nothing.
    Details,
    Exit,
}

#[derive(Default)]
pub(super) struct StopCommand(Option<usize>);

impl StopCommand {
    pub(super) fn paste(&mut self, text: &str) -> bool {
        let text = text.trim();
        if self.0.is_some() || text.starts_with('/') {
            // An Enter after a different pasted command is not a screen shortcut.
            self.0 = Some(usize::MAX);
        }
        text == "/stop"
    }

    /// None leaves the key to the screen. Some consumes it; true means /stop.
    pub(super) fn feed(&mut self, key: KeyEvent) -> Option<bool> {
        const STOP: &[char] = &['s', 't', 'o', 'p'];
        if let Some(offset) = self.0.as_mut() {
            match key.code {
                KeyCode::Enter => return Some(self.0.take() == Some(STOP.len())),
                KeyCode::Backspace if *offset != 0 && *offset <= STOP.len() => *offset -= 1,
                KeyCode::Char(c) if STOP.get(*offset) == Some(&c) => *offset += 1,
                _ => *offset = usize::MAX,
            }
            Some(false)
        } else if key.code == KeyCode::Char('/') && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) {
            self.0 = Some(0);
            Some(false)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Keys(StopCommand);

impl Keys {
    fn action(&mut self, key: KeyEvent) -> Option<Action> {
        if key.code == KeyCode::Esc || key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Some(Action::Exit);
        }
        if let Some(stop) = self.0.feed(key) {
            return stop.then_some(Action::Exit);
        }
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) {
            return None;
        }
        match key.code {
            KeyCode::Char('t' | 'T') => Some(Action::Trust),
            KeyCode::Char('s' | 'S') => Some(Action::Skip),
            KeyCode::Char('d' | 'D') => Some(Action::Details),
            _ => None,
        }
    }
}

/// What a launch file entry does, as the summary counts it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum What {
    Hook,
    Mcp,
    Setting,
    /// A file with no entry the preview knows.
    File,
}

impl What {
    const ALL: [What; 4] = [What::Hook, What::Mcp, What::Setting, What::File];

    fn count(self, n: usize) -> String {
        let (one, many) = match self {
            What::Hook => ("hook", "hooks"),
            What::Mcp => ("MCP server", "MCP servers"),
            What::Setting => ("setting", "settings"),
            What::File => ("file", "files"),
        };
        format!("{n} {}", if n == 1 { one } else { many })
    }
}

/// One entry, once: the same entry in the repository and in member
/// worktrees is one row with each place.
#[derive(Debug, Eq, PartialEq)]
pub struct Row {
    pub provider: &'static str,
    pub what: What,
    pub detail: String,
    pub places: Vec<String>,
}

impl Row {
    fn place(&self) -> String {
        format!("{} · {}:", self.provider, self.places.join(", "))
    }
}

const OUTSIDE: &str = "Outside this repository";

#[derive(Debug, Default)]
pub struct Review {
    root: PathBuf,
    keys: BTreeSet<Key>,
    outside: BTreeSet<String>,
    rows: Vec<Row>,
    issue: Option<String>,
    /// The full list is open.
    open: bool,
}

impl Review {
    pub(super) fn needed(paths: &Paths) -> Option<Self> {
        let mut review = Self { root: paths.root.clone(), ..Self::default() };
        let trees = match worktrees(paths) {
            Ok(trees) => trees,
            Err(e) => {
                review.issue = Some(format!("Cannot inspect member worktrees: {e}. Check the local worktree directory and restart."));
                BTreeMap::new()
            }
        };
        let mut sources = Vec::new();
        for dir in std::iter::once(&paths.root).chain(trees.keys()) {
            for (provider, scan) in [(CLAUDE, claude::trust_sources(&paths.root, dir, None)), (ANTIGRAVITY, antigravity::trust_sources(dir, &[]))] {
                match scan {
                    Ok(items) => sources.extend(items.into_iter().map(|item| (provider, item))),
                    Err(e) if review.issue.is_none() => {
                        review.issue = Some(cannot_inspect(provider, &e));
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

    fn add(&mut self, paths: &Paths, trees: &BTreeMap<PathBuf, String>, provider: &'static str, source: Snapshot) {
        self.keys.insert(source.key);
        let place = if source.external {
            for file in &source.files {
                self.outside.insert(format!("{OUTSIDE}: {}", plain(&file.path.to_string_lossy(), usize::MAX)));
            }
            OUTSIDE.to_owned()
        } else if let Some((_, member)) = trees.iter().find(|(dir, _)| source.location.starts_with(dir)) {
            format!("@{member}'s worktree")
        } else if source.location.starts_with(&paths.root) {
            "This repository".to_owned()
        } else {
            format!("Worktree: {}", plain(&source.location.to_string_lossy(), 120))
        };
        let mut found: Vec<_> = source.files.iter().flat_map(entries).collect();
        if found.is_empty() {
            let path = source.location.strip_prefix(&paths.root).ok().filter(|p| !p.as_os_str().is_empty());
            let file = source.files.first().map(|f| f.name.as_path());
            let name = path.or(file).unwrap_or(Path::new("launch files"));
            found.push((What::File, plain(&name.to_string_lossy(), 120)));
        }
        for (what, detail) in found {
            match self.rows.iter_mut().find(|row| row.provider == provider && row.what == what && row.detail == detail) {
                Some(row) if !row.places.contains(&place) => row.places.push(place.clone()),
                Some(_) => {}
                None => self.rows.push(Row { provider, what, detail, places: vec![place.clone()] }),
            }
        }
    }

    pub fn can_trust(&self) -> bool {
        self.issue.is_none()
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn issue(&self) -> Option<&str> {
        self.issue.as_deref()
    }

    pub fn outside_paths(&self) -> impl Iterator<Item = &str> {
        self.outside.iter().map(String::as_str)
    }

    pub(super) fn matches(&self, approved: &Self) -> bool {
        self.root == approved.root
            && self.keys == approved.keys
            && self.outside == approved.outside
            && self.rows == approved.rows
            && self.issue == approved.issue
    }

    /// A line for each platform: how many entries of each kind, no
    /// command, path or member name.
    ///
    /// Each line fits one row of the 48-cell column, so the default view
    /// stays five rows: a long one says the entries' total in place of each
    /// kind's count.
    pub fn summary(&self) -> Vec<String> {
        let fits = |line: &String| line.chars().count() <= usize::from(super::setup::BRAND_TEXT_WIDTH);
        [CLAUDE, ANTIGRAVITY]
            .into_iter()
            .filter_map(|provider| {
                let rows = || self.rows.iter().filter(move |row| row.provider == provider);
                let total = rows().count();
                if total == 0 {
                    return None;
                }
                let kinds: Vec<_> = What::ALL
                    .into_iter()
                    .filter_map(|what| Some(rows().filter(|row| row.what == what).count()).filter(|&n| n > 0).map(|n| what.count(n)))
                    .collect();
                let entries = format!("{total} {}", if total == 1 { "entry" } else { "entries" });
                let outside = rows().filter(|row| row.places.iter().any(|place| place == OUTSIDE)).count();
                // the details name the place in full
                let outside = if outside > 0 { format!(", {outside} outside") } else { String::new() };
                let kinds = format!("{provider}: {}{outside}", kinds.join(", "));
                Some(if fits(&kinds) { kinds } else { format!("{provider}: {entries}{outside}") })
            })
            .collect()
    }

    /// What the person loses without trust, for the platforms on the list.
    fn decline(&self) -> Option<String> {
        let has = |provider| self.rows.iter().any(|row| row.provider == provider);
        match (has(CLAUDE), has(ANTIGRAVITY)) {
            (true, true) => Some(format!("{SKIPS} {NO_START}")),
            (true, false) => Some(SKIPS.to_owned()),
            (false, true) => Some(format!("Without trust, {NO_START}")),
            (false, false) => None,
        }
    }

    /// On a save error keep the choice open, but never offer to overwrite
    /// a record we could not read. Display only the digests already shown.
    fn choose(&mut self, paths: &Paths, action: Action) -> Option<bool> {
        let decision = match action {
            Action::Details => {
                self.open = !self.open;
                return None;
            }
            Action::Trust if !self.can_trust() => return None,
            Action::Trust => Decision::Trust(self),
            Action::Skip => Decision::Skip,
            Action::Exit => Decision::Exit,
        };
        match apply(paths, decision) {
            Ok(go) => Some(go),
            Err(e) => {
                self.issue = Some(format!("Cannot save repository trust: {e}. Check Collab's local trust file and restart."));
                None
            }
        }
    }
}

pub(super) fn apply(paths: &Paths, decision: Decision<'_>) -> io::Result<bool> {
    match decision {
        Decision::Trust(review) => {
            if let Some(issue) = review.issue() {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, issue.to_owned()));
            }
            Records::approve(paths, review.keys.iter().copied())?;
            Ok(true)
        }
        Decision::Skip => Ok(true),
        Decision::Exit => Ok(false),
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

/// The entries of a launch file, whole: the details view wraps them.
fn entries(file: &File) -> Vec<(What, String)> {
    // a skill, subagent or command whose front matter may hold hooks: no
    // YAML is read, so the row claims no more than that
    if file.name.extension().is_some_and(|e| e == "md") {
        return vec![(What::Hook, format!("May run hooks: {}", plain(&file.name.to_string_lossy(), 120)))];
    }
    let Ok(value) = serde_json::from_slice::<Value>(&file.bytes) else { return Vec::new() };
    let mut rows = Vec::new();
    if let Some(servers) = value["mcpServers"].as_object() {
        for (name, spec) in servers {
            let mut command = plain(spec["command"].as_str().unwrap_or("no local command"), usize::MAX);
            for arg in spec["args"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                command.push(' ');
                command.push_str(&plain(arg, usize::MAX));
            }
            rows.push((What::Mcp, format!("MCP {}: {command}", plain(name, usize::MAX))));
        }
    }
    let mut hooks = |value: &Value| {
        if let Some(events) = value.as_object() {
            for (event, specs) in events {
                for spec in specs.as_array().into_iter().flatten() {
                    for entry in std::iter::once(spec).chain(spec["hooks"].as_array().into_iter().flatten()) {
                        if let Some(command) = entry["command"].as_str() {
                            rows.push((What::Hook, format!("{} hook: {}", plain(event, usize::MAX), plain(command, usize::MAX))));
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
    for (key, text) in [("apiKeyHelper", "Sets an API key helper."), ("env", "Sets environment variables."), ("enabledPlugins", "Enables or disables plugins.")]
    {
        if value.get(key).is_some() {
            rows.push((What::Setting, text.to_owned()));
        }
    }
    rows
}

pub(super) fn ask(paths: &Paths, review: Review, session: Option<&mut Session<Msg>>) -> io::Result<bool> {
    match session {
        Some(session) => tern(paths, review, session),
        None => terminal(paths, review),
    }
}

/// Why the launch files cannot be trusted, and what the person can do. A
/// git ls-files that hangs or lists too much shows nothing to fix here.
/// The reason is cut so that what to do stays within the screen's 250
/// characters.
fn cannot_inspect(provider: &str, e: &io::Error) -> String {
    let next = match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::FileTooLarge => "Run git ls-files in the repository to see why, then restart.",
        _ => "Check the files and restart.",
    };
    format!("Cannot inspect {provider} launch files: {}. {next}", plain(&e.to_string(), 120))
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
    let mut intro = vec![Line::styled(title(review), bold).centered(), if review.open { LIMIT } else { WHY }.into()];
    if let Some(issue) = &review.issue {
        intro.push(plain(issue, 250).into());
    }
    let mut footer = Vec::new();
    if review.open {
        footer.push(DECLINE.into());
    } else {
        intro.extend(review.summary().into_iter().map(Line::from));
        if review.can_trust() {
            intro.push(WHEN.into());
        }
        footer.extend(review.decline().map(Line::from));
    }
    if review.can_trust() {
        footer.push(Line::styled(format!("(T) {TRUST}"), bold).centered());
    }
    let skip = Line::styled(format!("(S) {SKIP}"), bold).centered();
    let exit = Line::from("Esc or /stop  Exit").centered();
    footer.push(skip.clone());
    footer.push(Line::from(if review.open { "(D) Hide details" } else { "(D) Details" }).centered());
    footer.push(exit.clone());
    let fixed: usize = intro
        .iter()
        .chain(&footer)
        .map(|line| {
            let columns = if line.alignment == Some(Alignment::Center) { wide } else { width };
            Paragraph::new(line.clone()).wrap(Wrap { trim: true }).line_count(columns)
        })
        .sum();
    // The smallest Brand has the wordmark (4 rows) and version. The list
    // reserves a row for the page controls as well, before any launcher text.
    let room = height.saturating_sub(fixed + 5 + usize::from(review.open));
    if room == 0 {
        return (vec![exit, skip, Line::from("Enlarge the window to review launch files.").centered()], false);
    }
    if !review.open {
        intro.extend(footer);
        return (intro, true);
    }
    let wrap = |text: &str, style: Style| super::render::wrap(text, usize::from(width)).into_iter().map(move |line| Line::styled(line, style));
    let mut details: Vec<_> = review.outside.iter().flat_map(|s| wrap(s, Style::default())).collect();
    for row in &review.rows {
        details.extend(wrap(&row.place(), bold));
        details.extend(wrap(&row.detail, Style::default()));
    }
    let pages = details.len().div_ceil(room).max(1);
    *page = (*page).min(pages - 1);
    let first = *page * room;
    let end = (first + room).min(details.len());
    intro.extend(details[first..end].iter().cloned());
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
                    Event::Key(key) => {
                        let Some(key) = terminal_key(key) else { continue };
                        match key.code {
                            KeyCode::PageUp => {
                                page = page.saturating_sub(1);
                                break;
                            }
                            KeyCode::PageDown => {
                                page = page.saturating_add(1);
                                break;
                            }
                            _ => {}
                        }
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
    let mut body = ui::col()
        .key("body")
        .role("collab.brand.body")
        .gap(ui::Gap::Sm)
        .prop("align", "center")
        .child(ui::text(title(review)).key("title").role("collab.setup.title"))
        .child(if review.open { ui::text(LIMIT).key("limit") } else { ui::text(WHY).key("why") });
    if let Some(issue) = &review.issue {
        body = body.child(ui::text(plain(issue, 250)).key("error"));
    }
    if review.open {
        for (i, path) in review.outside.iter().enumerate() {
            body = body.child(ui::text(path.as_str()).key(format!("outside-{i}")));
        }
        for (i, row) in review.rows.iter().enumerate() {
            body = body
                .child(ui::text(row.place()).key(format!("place-{i}")).role("collab.trust.place"))
                .child(ui::text(row.detail.as_str()).key(format!("source-{i}")));
        }
        body = body.child(ui::text(DECLINE).key("decline"));
    } else {
        for (i, line) in review.summary().into_iter().enumerate() {
            body = body.child(ui::text(line).key(format!("summary-{i}")));
        }
        if review.can_trust() {
            body = body.child(ui::text(WHEN).key("when"));
        }
        if let Some(decline) = review.decline() {
            body = body.child(ui::text(decline).key("decline"));
        }
    }
    let mut actions = tsp::buttons_row("actions").role("collab.setup.actions");
    if review.can_trust() {
        actions = actions.child(tsp::keyed(TRUST, T).key("trust").on_click(Msg::Trust(Action::Trust)));
    }
    actions = actions
        .child(tsp::keyed(SKIP, S).key("skip").on_click(Msg::Trust(Action::Skip)))
        .child(tsp::keyed(if review.open { "Hide details" } else { "Details" }, D).key("details").on_click(Msg::Trust(Action::Details)))
        .child(tsp::keyed("Exit", ESC).key("exit").on_click(Msg::Trust(Action::Exit)));
    let body = body.child(actions);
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
