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

//! What a tool call's card shows while the model writes the call's input:
//! its path once the path is whole, the lines it adds so far, the new
//! source text of a Write, and an edit's lines, each after its sign (`-`
//! removed, `+` added, a space around the change). Nothing else leaves
//! this reader; the screen masks the text.

use std::time::{Duration, Instant};

use super::{AgentEvent, CallText, Preview};

mod string;
use string::Decoder;

/// The keys of a path the card names.
const PATH_KEYS: [&str; 2] = ["file_path", "notebook_path"];
/// The key of a whole file's text: the card counts its lines.
const TEXT_KEY: &str = "content";
/// The key of an `apply_patch` call's patch.
const PATCH_KEY: &str = "patch";
/// The keys of an Edit's text it replaces and its new text, of a
/// MultiEdit's list of such edits, and of a NotebookEdit's new cell.
const OLD_KEY: &str = "old_string";
const NEW_KEY: &str = "new_string";
const EDITS_KEY: &str = "edits";
const CELL_KEY: &str = "new_source";
/// The patch lines after the first file's header that end its preview:
/// a `*** Move to:` or `*** End of File` line is still the first file's.
const PATCH_ENDS: [&[u8]; 4] = [b"*** Add File: ", b"*** Update File: ", b"*** Delete File: ", b"*** End Patch"];
/// A longer key is none of the keys above.
const MAX_KEY: usize = 16;
/// A longer path, or patch line, is not read.
const MAX_PATH: usize = 4096;

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Key,
    Path,
    Text,
    Patch,
    Old,
    New,
    Other,
}

/// Reads a call's JSON input piece by piece, each byte once.
#[derive(Default)]
pub struct PartialCall {
    path: Option<String>,
    /// The tool a patch's first file header names: `Write` or `Edit`.
    patch_tool: Option<&'static str>,
    newlines: usize,
    /// The text has characters after its last line break.
    open_line: bool,
    /// The patch lines that add a line.
    added: usize,
    depth: usize,
    /// The string the reader is in, if it is in one.
    string: Option<Field>,
    escape: bool,
    /// The next string of the top object, or of a MultiEdit's edit, is a key.
    want_key: bool,
    /// The reader is in a MultiEdit's `edits` list.
    edits: bool,
    key: Vec<u8>,
    /// A path's value, or the patch's line, as JSON writes it.
    raw: Vec<u8>,
    source: Source,
    decoder: Decoder,
    text: Vec<u8>,
    end: bool,
    patch_line: PatchLine,
    /// An Edit's sides whose strings have closed: its preview ends with both.
    sides: [bool; 2],
    /// The next byte of an Edit's side starts a line: its sign goes first.
    line_start: bool,
    stats: Stats,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Source {
    #[default]
    None,
    Write,
    Edit,
    /// A MultiEdit: its preview ends with its list of edits.
    Edits,
    /// A NotebookEdit: its new cell's lines are added ones.
    Cell,
    Patch,
}

#[derive(Default)]
enum PatchLine {
    #[default]
    Start,
    Header,
    /// A line the card shows: an added one, or any changed or context
    /// line of an update.
    Shown,
    Skip,
}

#[derive(Default)]
struct Stats {
    times: Option<(Instant, Instant)>,
    bytes: usize,
    pieces: usize,
    gap: Duration,
}

impl PartialCall {
    pub fn new(tool: &str) -> Self {
        let mut call = Self::default();
        call.name(tool);
        call
    }

    pub fn name(&mut self, tool: &str) {
        if self.stats.pieces != 0 {
            return;
        }
        self.source = match tool {
            "Write" => Source::Write,
            "Edit" => Source::Edit,
            "MultiEdit" => Source::Edits,
            "NotebookEdit" => Source::Cell,
            "apply_patch" => Source::Patch,
            _ => Source::None,
        };
    }

    pub fn preview(&mut self, id: &str, tool: String, first: bool) -> AgentEvent {
        let text = String::from_utf8(std::mem::take(&mut self.text)).unwrap_or_default();
        let end = std::mem::take(&mut self.end);
        AgentEvent::Preview(Preview::Call { id: id.into(), tool, path: self.path.clone(), lines: self.lines(), text: CallText { first, text, end } })
    }

    /// The path, once its value is whole.
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// The tool a patch's first file header names, as its card names it.
    pub fn patch_tool(&self) -> Option<&'static str> {
        self.patch_tool
    }

    /// The lines the call adds so far: a file's text, a patch's added
    /// lines, or an edit's new lines.
    pub fn lines(&self) -> usize {
        self.newlines + usize::from(self.open_line) + self.added
    }

    /// Reads the next piece. Returns true when there is a display update.
    pub fn feed(&mut self, piece: &str) -> bool {
        self.stats.piece(piece.len());
        self.text.clear();
        self.end = false;
        let before = (self.path.is_some(), self.lines());
        for &b in piece.as_bytes() {
            self.byte(b);
        }
        before != (self.path.is_some(), self.lines()) || !self.text.is_empty() || self.end
    }

    fn byte(&mut self, b: u8) {
        let Some(field) = self.string else { return self.structure(b) };
        if matches!(field, Field::Text | Field::Patch | Field::Old | Field::New) {
            let mut decoder = std::mem::take(&mut self.decoder);
            let closed = decoder.byte(b, |d| self.decoded(field, d));
            self.decoder = decoder;
            if closed {
                if field == Field::Patch {
                    self.end_patch_line();
                }
                if self.shows(field) {
                    self.ended(field);
                }
                self.close(field);
            }
            return;
        }
        if std::mem::take(&mut self.escape) {
            return self.keep(field, b);
        }
        match b {
            b'"' => self.close(field),
            b'\\' => {
                self.escape = true;
                self.keep(field, b);
            }
            _ => self.keep(field, b),
        }
    }

    /// The depth of the objects whose keys are read: the top object's, or
    /// a MultiEdit's edits'.
    fn key_depth(&self) -> usize {
        if self.edits { 3 } else { 1 }
    }

    /// A byte outside a string: only the top object's keys are read, and
    /// a MultiEdit's edits'.
    fn structure(&mut self, b: u8) {
        match b {
            b'{' | b'[' => {
                self.depth += 1;
                self.edits |= self.depth == 2 && b == b'[' && self.source == Source::Edits && self.key == EDITS_KEY.as_bytes();
                self.want_key = self.depth == self.key_depth() && b == b'{';
            }
            b'}' | b']' => {
                self.depth = self.depth.saturating_sub(1);
                // the list of edits closed: the MultiEdit's preview ends
                if self.depth == 1 && std::mem::take(&mut self.edits) && self.source == Source::Edits {
                    self.end = true;
                    self.source = Source::None;
                }
            }
            b',' if self.depth == self.key_depth() => self.want_key = true,
            b':' if self.depth == self.key_depth() => self.want_key = false,
            b'"' => self.string = Some(self.opened()),
            _ => {}
        }
    }

    /// The field of a string that begins here.
    fn opened(&mut self) -> Field {
        if self.depth != self.key_depth() {
            return Field::Other;
        }
        if self.want_key {
            self.key.clear();
            return Field::Key;
        }
        self.raw.clear();
        let key = std::str::from_utf8(&self.key).unwrap_or_default();
        // an Edit's sides are its top object's, a MultiEdit's its edits'
        let edit = self.edits == (self.source == Source::Edits);
        let side = match (self.source, key) {
            (Source::Edit | Source::Edits, OLD_KEY) if edit => Some(Field::Old),
            (Source::Edit | Source::Edits, NEW_KEY) if edit => Some(Field::New),
            (Source::Cell, CELL_KEY) => Some(Field::New),
            _ => None,
        };
        if let Some(field) = side {
            self.line_start = true;
            return field;
        }
        if self.edits {
            return Field::Other;
        }
        match key {
            key if PATH_KEYS.contains(&key) && self.path.is_none() => Field::Path,
            TEXT_KEY => Field::Text,
            PATCH_KEY => {
                self.patch_line = PatchLine::Start;
                Field::Patch
            }
            _ => Field::Other,
        }
    }

    fn keep(&mut self, field: Field, b: u8) {
        match field {
            Field::Key if self.key.len() <= MAX_KEY => self.key.push(b),
            Field::Path if self.raw.len() <= MAX_PATH => self.raw.push(b),
            _ => {}
        }
    }

    fn close(&mut self, field: Field) {
        self.string = None;
        if field == Field::Path {
            self.path = (self.raw.len() <= MAX_PATH).then(|| decode(&self.raw)).flatten().filter(|p| !p.is_empty());
        }
        self.raw.clear();
    }

    fn shows(&self, field: Field) -> bool {
        match (self.source, field) {
            (Source::Write, Field::Text) | (Source::Edit | Source::Edits | Source::Cell, Field::Old | Field::New) => true,
            (Source::Patch, Field::Patch) => self.patch_tool.is_some(),
            _ => false,
        }
    }

    /// The shown patch updates a file: its lines go with their signs.
    fn signed(&self) -> bool {
        self.source == Source::Patch && self.patch_tool == Some("Edit")
    }

    /// A shown string closed: the preview ends, an Edit's once both its
    /// sides have, in either order, a MultiEdit's with its list. A side's
    /// last line ends here.
    fn ended(&mut self, field: Field) {
        if matches!(field, Field::Old | Field::New) {
            if !self.line_start {
                self.text.push(b'\n');
            }
            self.sides[usize::from(field == Field::New)] = true;
            if self.source == Source::Edits || (self.source == Source::Edit && !self.sides.iter().all(|&closed| closed)) {
                return;
            }
        }
        self.end = true;
        self.source = Source::None;
    }

    fn decoded(&mut self, field: Field, byte: u8) {
        if field == Field::Text {
            self.open_line = byte != b'\n';
            self.newlines += usize::from(!self.open_line);
            if self.shows(field) {
                self.text.push(byte);
            }
            return;
        }
        if matches!(field, Field::Old | Field::New) {
            if self.shows(field) {
                if std::mem::take(&mut self.line_start) {
                    self.text.push(if field == Field::Old { b'-' } else { b'+' });
                    self.added += usize::from(field == Field::New);
                }
                self.text.push(byte);
                self.line_start = byte == b'\n';
            }
            return;
        }
        let signed = self.signed();
        if byte == b'\n' {
            match self.patch_line {
                PatchLine::Shown if self.shows(field) => self.text.push(byte),
                // an update's empty line is a line around the change
                PatchLine::Start if signed => self.text.extend_from_slice(b" \n"),
                _ => {}
            }
            self.end_patch_line();
            return;
        }
        match self.patch_line {
            PatchLine::Start if byte == b'+' => {
                self.added += 1;
                if signed {
                    self.text.push(byte);
                }
                self.patch_line = PatchLine::Shown;
            }
            PatchLine::Start if signed && matches!(byte, b'-' | b' ') => {
                self.text.push(byte);
                self.patch_line = PatchLine::Shown;
            }
            PatchLine::Start if byte == b'*' => {
                self.patch_line = PatchLine::Header;
                self.raw.push(byte);
            }
            PatchLine::Start => self.patch_line = PatchLine::Skip,
            PatchLine::Shown if self.shows(field) => self.text.push(byte),
            PatchLine::Header if self.raw.len() <= MAX_PATH => {
                self.raw.push(byte);
                if self.path.is_some() && self.shows(field) && PATCH_ENDS.contains(&self.raw.as_slice()) {
                    self.end = true;
                    self.source = Source::None;
                }
            }
            _ => {}
        }
    }

    /// A whole line of the patch: its first file header names the call's
    /// path and tool, as `patch::shown` names the finished call's.
    fn end_patch_line(&mut self) {
        self.patch_line = PatchLine::Start;
        let Some(line) = std::str::from_utf8(&self.raw).ok().filter(|s| self.path.is_none() && s.len() <= MAX_PATH) else {
            self.raw.clear();
            return;
        };
        let headers = [("*** Add File: ", "Write"), ("*** Update File: ", "Edit"), ("*** Delete File: ", "Edit")];
        if let Some((path, tool)) = headers.iter().find_map(|(h, tool)| Some((line.strip_prefix(h)?.trim(), *tool))) {
            self.path = Some(path.to_owned()).filter(|p| !p.is_empty());
            self.patch_tool = self.path.is_some().then_some(tool);
        }
        self.raw.clear();
    }
}

impl Stats {
    fn piece(&mut self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let now = Instant::now();
        let (_, last) = self.times.get_or_insert((now, now));
        self.gap = self.gap.max(now.saturating_duration_since(*last));
        *last = now;
        self.pieces += 1;
        self.bytes += bytes;
    }
}

impl Drop for Stats {
    fn drop(&mut self) {
        if let Some((first, last)) = self.times {
            let elapsed = last.saturating_duration_since(first);
            if elapsed > Duration::from_secs(2) {
                crate::log!("tool input: {} ms, {} bytes, {} pieces, max gap {} ms", elapsed.as_millis(), self.bytes, self.pieces, self.gap.as_millis());
            }
        }
    }
}

/// A JSON string's characters, its quotes left out.
fn decode(raw: &[u8]) -> Option<String> {
    let mut quoted = Vec::with_capacity(raw.len() + 2);
    quoted.push(b'"');
    quoted.extend_from_slice(raw);
    quoted.push(b'"');
    serde_json::from_slice(&quoted).ok()
}

#[cfg(test)]
mod tests;
