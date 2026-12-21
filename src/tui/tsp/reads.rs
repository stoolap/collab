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

use super::super::{Entry, Kind, ToolState, render};
use super::{App, EntryAction, Msg, Node, ToolStyle, cards, ui};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct FileRead {
    pub(super) path: String,
    pub(super) range: Option<(u64, Option<u64>)>,
}

impl FileRead {
    /// Use the masked arguments, not the heading: a colon can be in a filename.
    pub(super) fn of(e: &Entry, dir: &Path) -> Option<Self> {
        if e.tool_style == Some(ToolStyle::Image) {
            return None;
        }
        // A read still being written has only its masked path in the head:
        // it takes its group's place at once, so the group does not jump.
        if e.preparing.is_some() {
            let path = match e.text.as_str() {
                "Read" => "",
                text => text.strip_prefix("Read ")?,
            };
            return Some(Self { path: path.to_owned(), range: None });
        }
        let path_key = if e.text.starts_with("Read ") {
            "file_path"
        } else if e.text.starts_with("read_file ") {
            "Path"
        } else {
            return None;
        };
        let args = cards::input(e)?;
        let path = args[path_key].as_str().filter(|path| !path.is_empty())?;
        let range = if path_key == "file_path" {
            let offset = args["offset"].as_u64().filter(|&n| n > 0);
            let limit = args["limit"].as_u64().filter(|&n| n > 0);
            offset.or_else(|| limit.map(|_| 1)).map(|start| (start, limit.and_then(|n| start.checked_add(n - 1))))
        } else {
            args["StartLine"].as_u64().filter(|&n| n > 0).map(|start| (start, args["EndLine"].as_u64().filter(|&end| end >= start)))
        };
        let path = Path::new(path);
        let path = path.strip_prefix(dir).ok().filter(|p| !p.as_os_str().is_empty()).unwrap_or(path);
        Some(Self { path: path.to_string_lossy().into_owned(), range })
    }
}

/// The read groups in this frame, at their first visible step's place.
#[derive(Default)]
pub(super) struct ReadGroups<'a> {
    open: HashMap<&'a str, usize>,
    groups: Vec<ReadGroup>,
}

struct ReadGroup {
    slot: usize,
    calls: Vec<(usize, FileRead)>,
    named: bool,
}

impl<'a> ReadGroups<'a> {
    /// Keep other members' steps in place without ending this member's group.
    pub(super) fn push(&mut self, owner: &'a str, nodes: &mut Vec<Node<Msg>>, i: usize, read: FileRead, named: bool) {
        let group = *self.open.entry(owner).or_insert_with(|| {
            let group = self.groups.len();
            self.groups.push(ReadGroup { slot: nodes.len(), calls: Vec::new(), named: false });
            nodes.push(ui::node("tool"));
            group
        });
        self.groups[group].calls.push((i, read));
        self.groups[group].named |= named;
    }

    /// `e` drawn after the reads: a step of the same member's ends its group.
    /// What is no step (`joins_work` false) ends Tern's work fold and so
    /// every group, which a later read must not join from the fold above.
    pub(super) fn boundary(&mut self, e: &Entry, joins_work: bool) {
        match e.kind {
            _ if !joins_work => self.open.clear(),
            Kind::Tool(_) | Kind::Thinking => {
                self.open.remove(e.who.as_str());
            }
            Kind::Info if matches!(e.topic.as_str(), "restarted" | "cleared") => self.open.clear(),
            _ => {}
        }
    }

    pub(super) fn finish(self, app: &App, nodes: &mut [Node<Msg>]) {
        for group in self.groups {
            nodes[group.slot] = group.node(app);
        }
    }
}

fn rank(state: ToolState) -> u8 {
    match state {
        ToolState::Ok => 0,
        ToolState::Running => 1,
        ToolState::Interrupted => 2,
        ToolState::Failed => 3,
    }
}

struct FileRow<'a> {
    path: &'a str,
    serial: u64,
    ranges: Vec<(u64, Option<u64>)>,
    whole: bool,
    state: ToolState,
    error: String,
}

impl FileRow<'_> {
    fn target(&mut self) -> String {
        if self.whole {
            return self.path.to_owned();
        }
        self.ranges.sort_unstable();
        self.ranges.dedup();
        target(self.path, self.ranges.iter().copied())
    }

    fn row(&self, target: String, browser: bool) -> Node<Msg> {
        let (icon, tone, note) = match self.state {
            ToolState::Ok => ("file", "muted", ""),
            ToolState::Running => ("clock", "warning", ""),
            ToolState::Interrupted => ("file", "warning", "interrupted"),
            ToolState::Failed => ("x-circle", "error", self.error.as_str()),
        };
        let mut row = ui::row()
            .key(self.serial)
            .role(screen_role!(browser, "tool.file"))
            .gap(ui::Gap::Sm)
            .child(ui::icon(icon).key("icon").prop("tone", tone))
            .child(ui::text(target).key("path").prop("lines", 1).prop("truncate", "middle").prop("shrink", 1));
        if !note.is_empty() {
            row = row.child(ui::text(note.to_owned()).key("status").prop("tone", tone).prop("lines", 1).prop("truncate", "end").prop("title", note));
        }
        row.into()
    }
}

fn target(path: &str, ranges: impl IntoIterator<Item = (u64, Option<u64>)>) -> String {
    use std::fmt::Write as _;

    let mut text = path.to_owned();
    for (i, (start, end)) in ranges.into_iter().enumerate() {
        text.push(if i == 0 { ':' } else { ',' });
        let _ = write!(text, "{start}");
        if end != Some(start) {
            text.push('-');
            if let Some(end) = end {
                let _ = write!(text, "{end}");
            }
        }
    }
    text
}

impl ReadGroup {
    fn node(&self, app: &App) -> Node<Msg> {
        let (first, read) = &self.calls[0];
        let anchor = &app.entries[*first];
        if self.calls.len() == 1 {
            let mut card = app.transcript_node(*first, false, false, self.named).prop("target", target(&read.path, read.range)).prop("targetKind", "path");
            if !anchor.text.starts_with("Read ") {
                let title = if self.named { format!("@{} · Read", anchor.who) } else { "Read".to_owned() };
                card = card.prop("name", "read").prop("title", title);
            }
            return card;
        }
        let mut paths = HashMap::new();
        let mut rows: Vec<FileRow<'_>> = Vec::new();
        let mut state = ToolState::Ok;
        let mut end = anchor.since;
        for (i, read) in &self.calls {
            let e = &app.entries[*i];
            let Kind::Tool(status) = e.kind else { continue };
            let row = *paths.entry(read.path.as_str()).or_insert_with(|| {
                let i = rows.len();
                rows.push(FileRow { path: &read.path, serial: e.serial, ranges: Vec::new(), whole: false, state: ToolState::Ok, error: String::new() });
                i
            });
            let row = &mut rows[row];
            if let Some(range) = read.range {
                row.ranges.push(range);
            } else {
                row.whole = true;
            }
            if rank(status) > rank(row.state) {
                row.state = status;
                if status == ToolState::Failed {
                    let (_, out) = e.detail.split_once("\n\n── result ──\n").unwrap_or_default();
                    row.error = render::failure(out);
                }
            }
            if rank(status) > rank(state) {
                state = status;
            }
            end = end.max(e.since + e.took.unwrap_or_default());
        }
        let mut title = if rows.len() == 1 { "Read".to_owned() } else { format!("Read ({})", rows.len()) };
        let mut card = ui::node("tool")
            .key(anchor.serial)
            .role(screen_role!(app.surface.browser, "tool.read"))
            .prop("name", "read")
            .prop("frame", "inline")
            .prop("status", cards::tool_status(state));
        let mut meta = Vec::new();
        if self.named {
            title = format!("@{} · {title}", anchor.who);
        } else {
            meta.push(format!("@{}", anchor.who));
        }
        // the group goes on in its one card: how many of its calls ended
        if state == ToolState::Running {
            let done = self.calls.iter().filter(|(i, _)| !matches!(app.entries[*i].kind, Kind::Tool(ToolState::Running))).count();
            meta.push(format!("{done} of {} done", self.calls.len()));
        }
        if !meta.is_empty() {
            card = card.prop("meta", meta);
        }
        card = card.prop("title", title);
        let took = (state != ToolState::Running).then(|| end.saturating_duration_since(anchor.since));
        card = cards::timed(card, anchor.since, took, state);
        if let [row] = rows.as_mut_slice() {
            card = card.prop("target", row.target()).prop("targetKind", "path");
            if row.state == ToolState::Failed {
                card = card.prop("note", &row.error);
            } else if row.state == ToolState::Interrupted {
                card = card.prop("note", "interrupted");
            }
        } else {
            let mut files = ui::col().key("files");
            for row in &mut rows {
                let target = row.target();
                files = files.child(row.row(target, app.surface.browser));
            }
            card = card.child(files);
        }
        // Load the individual calls only when their output is requested.
        // Tern keeps this disclosure open by key while the group grows.
        let serial = anchor.serial;
        let mut output = ui::node("section")
            .key("out")
            .prop("head", "Output")
            .prop("collapsible", true)
            .prop("collapsed", true)
            .on_toggle(move |closed| Msg::Entry(serial, EntryAction::Unfold(!closed)));
        if app.opened.contains(first) {
            output = output.children(self.calls.iter().map(|(i, _)| app.transcript_node(*i, false, false, false)));
        }
        card.prop("collapsible", true).prop("collapsed", true).prop("preview", "children").child(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::member::AgentEvent;
    use crate::tui::App;
    use serde_json::json;

    #[test]
    fn recognizes_only_file_read_arguments() {
        let mut app = App::offline(&["ann"]);
        let dir = Path::new("/work");
        for (name, input, expected) in [
            ("Read", json!({"file_path":"/work/src/a:7.rs","offset":2,"limit":3}), Some(("src/a:7.rs", Some((2, Some(4)))))),
            ("Read", json!({"file_path":"output.png"}), Some(("output.png", None))),
            ("Read", json!({"file_path":"notes.txt","limit":4}), Some(("notes.txt", Some((1, Some(4)))))),
            ("read_file", json!({"Path":"src/b.rs","StartLine":2,"EndLine":5}), Some(("src/b.rs", Some((2, Some(5)))))),
            ("Read", json!({"path":"notes.txt"}), None),
            ("read_file", json!({"Path":""}), None),
            ("mcp__collab__read", json!({"before":8}), None),
            ("read_url_content", json!({"Path":"notes.txt"}), None),
            ("Bash", json!({"command":"cat notes.txt"}), None),
        ] {
            let before = app.entries.len();
            app.agent_event(0, AgentEvent::ToolUse { id: before.to_string(), name: name.into(), input });
            let read = app.entries.get(before).and_then(|e| FileRead::of(e, dir));
            assert_eq!(read.as_ref().map(|r| (r.path.as_str(), r.range)), expected, "{name}");
        }
    }
}
