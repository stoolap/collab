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
//! its path once the path is whole, and the lines it adds so far. Nothing
//! else of the input leaves this reader.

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
}

impl PartialCall {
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

    /// Reads the next piece. Returns true when the path or the line count
    /// changed.
    pub fn feed(&mut self, piece: &str) -> bool {
        let before = (self.path.is_some(), self.lines());
        for &b in piece.as_bytes() {
            self.byte(b);
        }
        before != (self.path.is_some(), self.lines())
    }

    fn byte(&mut self, b: u8) {
        let Some(field) = self.string else { return self.structure(b) };
        if std::mem::take(&mut self.escape) {
            match field {
                Field::Text if b == b'n' => {
                    self.newlines += 1;
                    self.open_line = false;
                }
                Field::Text => self.open_line = true,
                Field::Patch if b == b'n' => {
                    // the line break's backslash is not the line's
                    self.raw.pop();
                    return self.patch_line();
                }
                _ => {}
            }
            return self.keep(field, b);
        }
        match b {
            b'"' => self.close(field),
            b'\\' => {
                self.escape = true;
                self.keep(field, b);
            }
            _ => {
                match field {
                    Field::Text => self.open_line = true,
                    // a line the patch adds counts from its first character
                    Field::Patch if b == b'+' && self.raw.is_empty() => self.added += 1,
                    _ => {}
                }
                self.keep(field, b);
            }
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
            PATCH_KEY => Field::Patch,
            _ => Field::Other,
        }
    }

    fn keep(&mut self, field: Field, b: u8) {
        match field {
            Field::Key if self.key.len() <= MAX_KEY => self.key.push(b),
            Field::Path | Field::Patch if self.raw.len() <= MAX_PATH => self.raw.push(b),
            _ => {}
        }
    }

    fn close(&mut self, field: Field) {
        self.string = None;
        match field {
            Field::Path => self.path = decode(&self.raw).filter(|p| !p.is_empty()),
            // its last line ends with the string
            Field::Patch => self.patch_line(),
            _ => {}
        }
        self.raw = Vec::new();
    }

    /// A whole line of the patch: its first file header names the call's
    /// path and tool, as `patch::shown` names the finished call's.
    fn patch_line(&mut self) {
        let line = std::mem::take(&mut self.raw);
        if self.path.is_some() || line.len() > MAX_PATH {
            return;
        }
        let Some(line) = decode(&line) else { return };
        let headers = [("*** Add File: ", "Write"), ("*** Update File: ", "Edit"), ("*** Delete File: ", "Edit")];
        if let Some((path, tool)) = headers.iter().find_map(|(h, tool)| Some((line.strip_prefix(h)?.trim(), *tool))) {
            self.path = Some(path.to_owned()).filter(|p| !p.is_empty());
            self.patch_tool = self.path.is_some().then_some(tool);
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
