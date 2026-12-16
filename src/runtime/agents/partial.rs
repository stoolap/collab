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
//! its path once the path is whole, the lines it adds so far, and the
//! new source text of a Write. Nothing else leaves this reader.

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
    /// The next string of the top object is a key.
    want_key: bool,
    key: Vec<u8>,
    /// A path's value, or the patch's line, as JSON writes it.
    raw: Vec<u8>,
    source: Source,
    decoder: Decoder,
    text: Vec<u8>,
    end: bool,
    patch_line: PatchLine,
    stats: Stats,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Source {
    #[default]
    None,
    Write,
    Patch,
}

#[derive(Default)]
enum PatchLine {
    #[default]
    Start,
    Header,
    Added,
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

    /// The lines the call adds so far: a file's text, or a patch's added lines.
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
        if matches!(field, Field::Text | Field::Patch) {
            let mut decoder = std::mem::take(&mut self.decoder);
            let closed = decoder.byte(b, |d| self.decoded(field, d));
            self.decoder = decoder;
            if closed {
                if field == Field::Patch {
                    self.end_patch_line();
                }
                if self.shows(field) {
                    self.end = true;
                    self.source = Source::None;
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

    /// A byte outside a string: only the top object's keys are read.
    fn structure(&mut self, b: u8) {
        match b {
            b'{' | b'[' => {
                self.depth += 1;
                self.want_key = self.depth == 1 && b == b'{';
            }
            b'}' | b']' => self.depth = self.depth.saturating_sub(1),
            b',' if self.depth == 1 => self.want_key = true,
            b':' if self.depth == 1 => self.want_key = false,
            b'"' => self.string = Some(self.opened()),
            _ => {}
        }
    }

    /// The field of a string that begins here.
    fn opened(&mut self) -> Field {
        if self.depth != 1 {
            return Field::Other;
        }
        if self.want_key {
            self.key.clear();
            return Field::Key;
        }
        self.raw.clear();
        match std::str::from_utf8(&self.key).unwrap_or_default() {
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
        matches!((self.source, field), (Source::Write, Field::Text))
            || self.source == Source::Patch && self.patch_tool == Some("Write") && field == Field::Patch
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
        if byte == b'\n' {
            if matches!(self.patch_line, PatchLine::Added) && self.shows(field) {
                self.text.push(byte);
            }
            self.end_patch_line();
            return;
        }
        match self.patch_line {
            PatchLine::Start if byte == b'+' => {
                self.added += 1;
                self.patch_line = PatchLine::Added;
            }
            PatchLine::Start if byte == b'*' => {
                self.patch_line = PatchLine::Header;
                self.raw.push(byte);
            }
            PatchLine::Start => self.patch_line = PatchLine::Skip,
            PatchLine::Added if self.shows(field) => self.text.push(byte),
            PatchLine::Header if self.raw.len() <= MAX_PATH => {
                self.raw.push(byte);
                if self.raw == b"*** " && self.path.is_some() && self.shows(field) {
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
