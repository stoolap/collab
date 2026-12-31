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

use serde_json::Value;
use tern_sdk::{Input, ui};

use super::key::{KeyCode, KeyEvent, KeyModifiers};
use super::tsp::{self, Head, Msg, StartInput, StartScreen};
use crate::harness::{antigravity, claude};
use crate::platform::paths::Paths;
use crate::trust::{File, Key, Records, Snapshot, worktrees};

pub(crate) const TICK: Duration = Duration::from_millis(50);
const TITLE: &str = "Trust this repository?";
// Each fits one row of the 48-cell column: with a line for each platform the
// default view is five rows.
const WHY: &str = "Its files can run programs when members start.";
pub(crate) const WHEN: &str = "Trust it only if you know who wrote these files.";
const SKIPS: &str = "Without trust, members start without project settings.";
const NO_START: &str = "Antigravity members do not start.";
const LIMIT: &str = "The list is for review. It does not show the scripts these commands call.";
const SKIP_INSTRUCTIONS: &str = "Start without these instructions";
const DECLINE_INSTRUCTIONS: &str = "Without trust, Collab does not send these project instructions to Claude Code.";
const DECLINE: &str = "Without trust, Claude Code skips project settings, CLAUDE.md, skills, commands and subagents. Antigravity members with untrusted launch files do not start.";
const DECLINE_UNAVAILABLE: &str = "Collab saves no new trust. Members use project settings only if their own trust check passes.";
pub(crate) const TRUST: &str = "Trust repository";
const SKIP: &str = "Start without project settings";
const CLAUDE: &str = "Claude Code";
const ANTIGRAVITY: &str = "Antigravity";
const T: KeyEvent = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE);
const S: KeyEvent = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
const D: KeyEvent = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
const ESC: KeyEvent = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

/// Why a start with nobody to ask ends here.
pub(crate) fn unanswered(root: &Path) -> String {
    format!("{} has settings that need your trust. Start Collab in a terminal to review them.", root.display())
}

#[derive(Clone, Copy, Debug)]
pub enum Decision<'a> {
    Trust(&'a Review),
    Skip,
    Exit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Trust,
    Skip,
    /// Opens or closes the full list; it chooses nothing.
    Details,
    Exit,
}

#[derive(Default)]
pub(crate) struct StopCommand(Option<usize>);

impl StopCommand {
    pub(crate) fn paste(&mut self, text: &str) -> bool {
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
pub(crate) struct Keys(StopCommand);

impl Keys {
    pub(crate) fn action(&mut self, key: KeyEvent) -> Option<Action> {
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
    Instruction,
    /// A file with no entry the preview knows.
    File,
}

impl What {
    const ALL: [What; 5] = [What::Hook, What::Mcp, What::Setting, What::Instruction, What::File];

    fn count(self, n: usize) -> String {
        let (one, many) = match self {
            What::Hook => ("hook", "hooks"),
            What::Mcp => ("MCP server", "MCP servers"),
            What::Setting => ("setting", "settings"),
            What::Instruction => ("instruction file", "instruction files"),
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
    pub(crate) fn place(&self) -> String {
        format!("{} · {}:", self.provider, self.places.join(", "))
    }
}

const OUTSIDE: &str = "Outside this repository";

#[derive(Debug, Default)]
pub struct Review {
    keys: BTreeSet<Key>,
    pub(crate) outside: BTreeSet<String>,
    pub(crate) rows: Vec<Row>,
    pub(crate) issue: Option<String>,
    /// The full list is open.
    pub(crate) open: bool,
}

impl Review {
    #[cfg(test)]
    pub(super) fn needed(paths: &Paths) -> Option<Self> {
        Self::needed_stoppable(paths, &|| Ok(())).unwrap()
    }

    pub(super) fn needed_stoppable(paths: &Paths, check_stop: &dyn Fn() -> io::Result<()>) -> io::Result<Option<Self>> {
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
            check_stop()?;
            let claude = claude::trust_sources_stoppable(&paths.root, dir, None, &|| check_stop().is_err());
            let instructions = claude::instructions::review(paths, dir, dir == &paths.root && trees.is_empty(), &|| check_stop().is_err());
            check_stop()?;
            for (provider, scan) in
                [(CLAUDE, claude), (CLAUDE, instructions.map(|item| item.into_iter().collect())), (ANTIGRAVITY, antigravity::trust_sources(dir, &[]))]
            {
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
        Ok((review.issue.is_some() || !review.keys.is_empty()).then_some(review))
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
    pub(crate) fn decline(&self) -> Option<String> {
        if !self.can_trust() {
            return Some(DECLINE_UNAVAILABLE.to_owned());
        }
        if self.instructions_only() {
            return Some(DECLINE_INSTRUCTIONS.to_owned());
        }
        let has = |provider| self.rows.iter().any(|row| row.provider == provider);
        match (has(CLAUDE), has(ANTIGRAVITY)) {
            (true, true) => Some(format!("{SKIPS} {NO_START}")),
            (true, false) => Some(SKIPS.to_owned()),
            (false, true) => Some(format!("Without trust, {NO_START}")),
            (false, false) => None,
        }
    }

    pub(crate) fn skip_label(&self) -> &'static str {
        if !self.can_trust() {
            "Start without saving trust"
        } else if self.instructions_only() {
            SKIP_INSTRUCTIONS
        } else {
            SKIP
        }
    }

    pub(crate) fn detail_decline(&self) -> &'static str {
        if !self.can_trust() {
            DECLINE_UNAVAILABLE
        } else if self.instructions_only() {
            DECLINE_INSTRUCTIONS
        } else {
            DECLINE
        }
    }

    fn instructions_only(&self) -> bool {
        !self.rows.is_empty() && self.rows.iter().all(|row| row.what == What::Instruction)
    }

    pub(crate) fn introduction(&self) -> &'static str {
        match (self.instructions_only(), self.open) {
            (true, false) => "Claude Code can receive these project instructions.",
            (true, true) => "Collab lists the files but does not show their text here.",
            (false, false) => WHY,
            (false, true) => LIMIT,
        }
    }

    /// On a save error keep the choice open, but never offer to overwrite
    /// a record we could not read. Display only the digests already shown.
    pub(crate) fn choose(&mut self, paths: &Paths, action: Action) -> Option<bool> {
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
pub(crate) fn plain(text: &str, limit: usize) -> String {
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
    if matches!(file.name.to_str(), Some("CLAUDE.md" | "AGENTS.md")) {
        return vec![(What::Instruction, format!("Project instructions: {}", plain(&file.name.to_string_lossy(), 120)))];
    }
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

/// Why the launch files cannot be trusted, and what the person can do. A
/// git ls-files that hangs or lists too much shows nothing to fix here.
/// The reason is cut so that what to do stays within the screen's 250
/// characters.
fn cannot_inspect(provider: &str, e: &io::Error) -> String {
    let next = match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::FileTooLarge => "Run git ls-files in the repository to see why, then restart.",
        _ => "Check the files and restart.",
    };
    let mut reason = plain(&e.to_string(), 120);
    if reason.len() > 120 {
        reason.truncate(reason.floor_char_boundary(117));
        reason.push('…');
    }
    format!("Cannot inspect {provider} launch files: {reason}. {next}")
}

pub(crate) const NOT_REVIEWED: &str = "Could not review launch files";

pub(crate) fn title(review: &Review) -> &'static str {
    if review.can_trust() { TITLE } else { "Repository trust unavailable" }
}

fn view(review: &Review, head: &Head) -> ui::View<Msg> {
    let issue = review.issue.as_deref().map(|issue| plain(issue, 250));
    let mut content = vec![ui::text(review.introduction()).key(if review.open { "limit" } else { "why" }).into()];
    if review.open {
        let mut files = ui::col().key("files");
        for (i, path) in review.outside.iter().enumerate() {
            files = files.child(ui::text(path.as_str()).key(format!("outside-{i}")));
        }
        for (i, row) in review.rows.iter().enumerate() {
            files = files
                .child(ui::text(row.place()).key(format!("place-{i}")).role("collab.trust.place"))
                .child(ui::text(row.detail.as_str()).key(format!("source-{i}")));
        }
        content.push(files.into());
        content.push(ui::text(review.detail_decline()).key("decline").into());
    } else {
        for (i, line) in review.summary().into_iter().enumerate() {
            content.push(ui::text(line).key(format!("summary-{i}")).into());
        }
        if review.can_trust() {
            content.push(ui::text(WHEN).key("when").into());
        }
        if let Some(decline) = review.decline() {
            content.push(ui::text(decline).key("decline").into());
        }
    }
    let skip = tsp::keyed(review.skip_label(), S).key("skip").on_click(Msg::Trust(Action::Skip));
    let details = tsp::keyed(if review.open { "Hide details" } else { "Details" }, D).key("details").on_click(Msg::Trust(Action::Details));
    let (main, secondary) =
        if review.can_trust() { (tsp::keyed(TRUST, T).key("trust").on_click(Msg::Trust(Action::Trust)), vec![skip, details]) } else { (skip, vec![details]) };
    StartScreen::dialog(
        Some(head),
        tsp::StartDialog {
            title: title(review),
            context: head.project(),
            notice: issue.as_deref().map(|next| tsp::StartNotice { title: NOT_REVIEWED, next, detail: None }),
            content,
            main: Some(main),
            danger: false,
            secondary,
            exit: tsp::keyed("Exit", ESC).key("exit").on_click(Msg::Trust(Action::Exit)),
            foot: None,
            wide: true,
        },
    )
}

pub(super) fn show(paths: &Paths, mut review: Review, mut screen: StartScreen<'_>) -> io::Result<bool> {
    let result = (|| {
        let mut keys = Keys::default();
        loop {
            screen.render(|head| view(&review, head), None)?;
            loop {
                let action = match screen.next()? {
                    StartInput::Input(input) => match *input {
                        Input::Msg(Msg::Trust(action), _) => Some(action),
                        Input::Msg(Msg::StopAll, _) => Some(Action::Exit),
                        Input::Msg(Msg::Send(text), _) if text.trim() == "/stop" => Some(Action::Exit),
                        Input::Key(key) if key.name == "paste" => key.text.is_some_and(|text| text.trim() == "/stop").then_some(Action::Exit),
                        Input::Key(key) => tsp::key_event(&key).and_then(|key| keys.action(key)),
                        _ => None,
                    },
                    StartInput::Idle => None,
                    StartInput::Redraw => break,
                    StartInput::Closed => return Ok(false),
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
    let closed = screen.close();
    result.and_then(|go| closed.map(|()| go))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::record_trust;
