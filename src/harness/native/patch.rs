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

//! An OpenAI member's apply_patch: the `*** Begin Patch`
//! format Codex models write, parsed borrowing from the patch, matched as
//! Codex does (exact, then trailing space, then all space, then fancy
//! punctuation), and written only once every file of it applies: a patch
//! that fails, or names a path outside the worktree, changes nothing.

use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::text::secrets::{self, LineMask};

/// Display data only. Never part of the model's tool result.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct RecordedPatch {
    pub files: Vec<RecordedFile>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uncertain: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RecordedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub hunks: Vec<RecordedHunk>,
    #[serde(skip)]
    wire: std::sync::OnceLock<(String, usize, usize)>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedHunk {
    pub old_start: u64,
    pub new_start: u64,
    pub lines: Vec<String>,
}

impl RecordedPatch {
    pub(crate) fn counts(&self) -> (usize, usize) {
        self.files.iter().fold((0, 0), |(add, del), file| {
            let (_, added, removed) = file.wire();
            (add + added, del + removed)
        })
    }
}

impl RecordedFile {
    pub(crate) fn new(path: String, hunks: Vec<RecordedHunk>) -> Self {
        Self { path, from: None, hunks, wire: Default::default() }
    }

    /// Keep one TSP string for a file instead of serializing each line on every frame.
    pub(crate) fn diff_text(&self) -> &str {
        &self.wire().0
    }

    fn wire(&self) -> &(String, usize, usize) {
        self.wire.get_or_init(|| {
            let mut text = String::new();
            if let Some(from) = &self.from {
                let header_path = |path: &str| path.replace('\r', "\\r").replace('\n', "\\n");
                let _ = writeln!(text, "rename from {}\nrename to {}", header_path(from), header_path(&self.path));
            }
            let (mut added, mut removed) = (0, 0);
            for h in &self.hunks {
                let old = h.lines.iter().filter(|l| !l.starts_with('+')).count();
                let new = h.lines.iter().filter(|l| !l.starts_with('-')).count();
                added += h.lines.len() - old;
                removed += h.lines.len() - new;
                let _ = writeln!(text, "@@ -{},{} +{},{} @@", h.old_start, old, h.new_start, new);
                for line in &h.lines {
                    text.push_str(line);
                    text.push('\n');
                }
            }
            (text, added, removed)
        })
    }
}

fn marked(mark: char, mask: &mut LineMask, line: &str) -> String {
    let mut out = String::from(mark);
    out.push_str(&mask.line(line));
    out
}

fn record_range(old: &[&str], new: &[&str], old_at: usize, new_at: usize, old_mask: &mut LineMask, new_mask: &mut LineMask) -> Option<RecordedHunk> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    let mut lines = Vec::new();
    for (text, from, mask) in [(old, '-', old_mask), (new, '+', new_mask)] {
        for (i, line) in text.iter().enumerate() {
            if (head..text.len() - tail).contains(&i) {
                lines.push(marked(from, mask, line));
            } else {
                mask.pass(line);
            }
        }
    }
    (!lines.is_empty()).then_some(RecordedHunk { old_start: (old_at + head + 1) as u64, new_start: (new_at + head + 1) as u64, lines })
}

/// A deleted file or an Add replacing an existing file needs a separate read.
/// Do not let display data change whether the patch can run.
fn display_text(path: &Path) -> Option<String> {
    const MAX: u64 = 1_048_576;
    let mut open = fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    match open.open(path) {
        Ok(file) => {
            if !file.metadata().ok()?.is_file() {
                return None;
            }
            let mut text = String::new();
            file.take(MAX + 1).read_to_string(&mut text).ok()?;
            (text.len() as u64 <= MAX && !text.contains('\0')).then_some(text)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
        Err(_) => None,
    }
}

pub(super) fn multiple(patch: &str) -> bool {
    parse(patch).is_ok_and(|hunks| hunks.len() > 1)
}

/// One file's change.
#[derive(Debug, PartialEq, Eq)]
enum Hunk<'a> {
    Add { path: &'a str, lines: Vec<&'a str> },
    Delete { path: &'a str },
    Update { path: &'a str, to: Option<&'a str>, chunks: Vec<Chunk<'a>> },
}

/// A run of an update: the lines it replaces and with what.
#[derive(Debug, Default, PartialEq, Eq)]
struct Chunk<'a> {
    /// The `@@ …` line to find first, if any.
    at: Option<&'a str>,
    old: Vec<&'a str>,
    new: Vec<&'a str>,
    context: Vec<(usize, usize)>,
    /// `*** End of File`: matched at the file's end.
    eof: bool,
}

fn parse(patch: &str) -> Result<Vec<Hunk<'_>>, String> {
    let mut lines = patch.trim().lines().enumerate().peekable();
    match lines.next() {
        Some((_, l)) if l.trim() == "*** Begin Patch" => {}
        _ => return Err("the patch does not start with '*** Begin Patch'".into()),
    }
    let mut hunks = Vec::new();
    loop {
        let Some((n, line)) = lines.next() else { return Err("the patch does not end with '*** End Patch'".into()) };
        let line = line.trim_end();
        let n = n + 1;
        if line.trim() == "*** End Patch" {
            if lines.next().is_some() {
                return Err(format!("line {n}: text after '*** End Patch'"));
            }
            break;
        }
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            let mut add = Vec::new();
            while let Some((_, l)) = lines.next_if(|(_, l)| l.starts_with('+')) {
                add.push(&l[1..]);
            }
            hunks.push(Hunk::Add { path: path.trim(), lines: add });
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            hunks.push(Hunk::Delete { path: path.trim() });
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            let to = lines.next_if(|(_, l)| l.starts_with("*** Move to: ")).map(|(_, l)| l["*** Move to: ".len()..].trim());
            let mut chunks: Vec<Chunk> = Vec::new();
            while let Some((m, l)) = lines.next_if(|(_, l)| !l.starts_with("*** ") || l.trim_end() == "*** End of File") {
                if l.trim_end() == "*** End of File" {
                    match chunks.last_mut() {
                        Some(c) => c.eof = true,
                        None => return Err(format!("line {}: '*** End of File' before any change", m + 1)),
                    }
                } else if let Some(at) = l.strip_prefix("@@") {
                    let at = at.trim();
                    chunks.push(Chunk { at: (!at.is_empty()).then_some(at), ..Chunk::default() });
                } else {
                    if chunks.last().is_none_or(|c| c.eof) {
                        chunks.push(Chunk::default());
                    }
                    let Some(c) = chunks.last_mut() else { continue };
                    match l.as_bytes().first() {
                        Some(b' ') | None => {
                            let line = l.get(1..).unwrap_or_default();
                            c.context.push((c.old.len(), c.new.len()));
                            c.old.push(line);
                            c.new.push(line);
                        }
                        Some(b'-') => c.old.push(&l[1..]),
                        Some(b'+') => c.new.push(&l[1..]),
                        Some(_) => return Err(format!("line {}: '{l}' starts with none of ' ', '-', '+'", m + 1)),
                    }
                }
            }
            if chunks.iter().all(|c| c.old.is_empty() && c.new.is_empty()) && to.is_none() {
                return Err(format!("line {n}: an update of {} with no change", path.trim()));
            }
            hunks.push(Hunk::Update { path: path.trim(), to, chunks });
        } else {
            return Err(format!("line {n}: '{line}' is not a file's header (*** Add File:, *** Delete File:, *** Update File:)"));
        }
    }
    if hunks.is_empty() {
        return Err("the patch changes no file".into());
    }
    Ok(hunks)
}

/// The patch's first file as the screens show a change: an
/// update as Claude Code's Edit, each run one edit; a new file as Write;
/// a removed one, or a patch not read, as an Edit of the file alone.
pub fn shown(patch: &str, root: &Path) -> (String, serde_json::Value) {
    let at = |p: &str| root.join(p).display().to_string();
    match parse(patch).ok().and_then(|h| h.into_iter().next()) {
        Some(Hunk::Add { path, lines }) => super::super::write(&at(path), &lines.join("\n")),
        Some(Hunk::Update { path, chunks, .. }) => {
            let edits: Vec<(String, String)> = chunks.iter().map(|c| (c.old.join("\n"), c.new.join("\n"))).collect();
            super::super::edit(&at(path), &edits)
        }
        Some(Hunk::Delete { path }) => super::super::edit(&at(path), &[]),
        None => super::super::edit("", &[]),
    }
}

/// The patch as its permission card asks it: `shown`'s first file, then
/// each file it changes by what it does ("move a.rs to b.rs"), and the
/// patch whole, as an approval runs all of it.
pub(crate) fn asked(request_id: String, patch: &str, root: &Path) -> crate::runtime::agents::AgentEvent {
    let (tool, mut input) = shown(patch, root);
    let changes: Vec<String> = parse(patch)
        .unwrap_or_default()
        .iter()
        .map(|h| match h {
            Hunk::Add { path, .. } => format!("add {path}"),
            Hunk::Delete { path } => format!("delete {path}"),
            // not " → ": a card's line says its result after that
            Hunk::Update { path, to: Some(to), .. } => format!("move {path} to {to}"),
            Hunk::Update { path, to: None, .. } => format!("update {path}"),
        })
        .collect();
    let target = changes.join(", ");
    input["changes"] = changes.into();
    input["patch"] = patch.into();
    crate::runtime::agents::AgentEvent::FileChangeAsk { request_id, tool, input, target }
}

/// `rel` in `root`, refused if it could leave it: absolute, `..`, or
/// through a link that leads out.
fn inside(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if rel.is_empty() || !p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(format!("{rel}: only a path inside the worktree, relative and with no '..', can be patched"));
    }
    let real_root = fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    // each part looked at as it is, not followed: a link must resolve inside
    // and is replaced by where it leads, so one file has one path here; the
    // file itself must be a file or not there, and a part that cannot be
    // looked at is refused; past the first part not there, all is made new
    let mut full = real_root.clone();
    let mut there = true;
    let mut parts = p.components().filter(|c| matches!(c, Component::Normal(_))).peekable();
    while let Some(part) = parts.next() {
        full.push(part);
        if !there {
            continue;
        }
        let last = parts.peek().is_none();
        match fs::symlink_metadata(&full) {
            Ok(m) if m.file_type().is_symlink() => {
                if last {
                    return Err(format!("{rel}: is a link; patch the file it leads to"));
                }
                match fs::canonicalize(&full) {
                    Ok(real) if real.starts_with(&real_root) => full = real,
                    _ => return Err(format!("{rel}: leads out of the worktree")),
                }
            }
            Ok(m) if last && !m.is_file() => return Err(format!("{rel}: is not a file")),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => there = false,
            Err(e) => return Err(format!("{rel}: {e}")),
        }
    }
    if full == real_root {
        return Err(format!("{rel}: names the worktree itself"));
    }
    Ok(full)
}

/// Whether `a` and `b` are one line at `level`: 0 exact, 1 but trailing
/// space, 2 but space at either end, 3 and fancy dashes, quotes, spaces.
fn same(a: &str, b: &str, level: u8) -> bool {
    match level {
        0 => a == b,
        1 => a.trim_end() == b.trim_end(),
        2 => a.trim() == b.trim(),
        _ => {
            let plain = |c| match c {
                '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
                '\u{2018}'..='\u{201B}' => '\'',
                '\u{201C}'..='\u{201F}' => '"',
                '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
                c => c,
            };
            a.trim().chars().map(plain).eq(b.trim().chars().map(plain))
        }
    }
}

/// Where `pat` is in `lines` from `from`, at the end first if `eof`.
fn seek(lines: &[&str], pat: &[&str], from: usize, eof: bool) -> Option<usize> {
    if pat.len() > lines.len() {
        return None;
    }
    let last = lines.len() - pat.len();
    for level in 0..4 {
        let hit = |i: usize| pat.iter().zip(&lines[i..]).all(|(p, l)| same(l, p, level));
        if eof && last >= from && hit(last) {
            return Some(last);
        }
        if let Some(i) = (from..=last).find(|&i| hit(i)) {
            return Some(i);
        }
    }
    None
}

/// `text` with `chunks` applied; `path` names it in an error.
fn update(text: &str, chunks: &[Chunk], path: &str, mut record: Option<&mut Vec<RecordedHunk>>) -> Result<String, String> {
    let crlf = text.contains("\r\n");
    let mut lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    // the empty piece after the last line end is no line
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let mut edits = Vec::with_capacity(chunks.len());
    let mut from = 0;
    for c in chunks {
        if let Some(at) = c.at {
            let i = seek(&lines, &[at], from, false).ok_or_else(|| format!("{path}: no line '{at}' to change after"))?;
            from = i + 1;
        }
        if c.old.is_empty() {
            edits.push((lines.len(), 0, c.new.as_slice(), c.context.as_slice()));
            continue;
        }
        let mut old: &[&str] = &c.old;
        let mut new: &[&str] = &c.new;
        let mut found = seek(&lines, old, from, c.eof);
        // a last empty line of context is the file's last line end
        if found.is_none() && old.last() == Some(&"") {
            old = &old[..old.len() - 1];
            if new.last() == Some(&"") {
                new = &new[..new.len() - 1];
            }
            found = seek(&lines, old, from, c.eof);
        }
        let i = found.ok_or_else(|| format!("{path}: the lines to change were not found:\n{}", c.old.join("\n")))?;
        edits.push((i, old.len(), new, c.context.as_slice()));
        from = i + old.len();
    }
    edits.sort_by_key(|e| e.0);
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(text.len() + chunks.iter().map(|c| c.new.iter().map(|l| l.len() + 2).sum::<usize>()).sum::<usize>());
    let mut at = 0;
    let mut next = 0;
    let (mut old_mask, mut new_mask) = (LineMask::default(), LineMask::default());
    let mut push = |l: &str| {
        out.push_str(l);
        out.push_str(eol);
    };
    for (i, n, new, context) in edits {
        if i < at {
            return Err(format!("{path}: two changes overlap"));
        }
        if let Some(hunks) = record.as_deref_mut() {
            for line in &lines[at..i] {
                old_mask.pass(line);
                new_mask.pass(line);
            }
            next += i - at;
            let old = &lines[i..i + n];
            let (mut a, mut b) = (0, 0);
            // Split at exact context. Fuzzy context that the patch rewrites is a change.
            for &(x, y) in context {
                if let (Some(before), Some(after)) = (old.get(x), new.get(y))
                    && before == after
                {
                    hunks.extend(record_range(&old[a..x], &new[b..y], i + a, next + b, &mut old_mask, &mut new_mask));
                    old_mask.pass(before);
                    new_mask.pass(after);
                    (a, b) = (x + 1, y + 1);
                }
            }
            hunks.extend(record_range(&old[a..], &new[b..], i + a, next + b, &mut old_mask, &mut new_mask));
            next += new.len();
        }
        lines[at..i].iter().for_each(|l| push(l));
        new.iter().for_each(|l| push(l));
        at = i + n;
    }
    lines[at..].iter().for_each(|l| push(l));
    Ok(out)
}

/// What a file is to be once the patch applies.
struct Change {
    path: PathBuf,
    /// Its text, or none to delete it.
    text: Option<String>,
    /// The file whose mode it takes: itself, or the one moved to it.
    like: Option<PathBuf>,
}

/// Applies `patch` in `root`, the worktree: every file is worked out
/// first, and only then written; if a write fails, those written are put
/// back. The model reads what it says.
#[cfg(test)]
fn apply(patch: &str, root: &Path) -> Result<String, String> {
    apply_with_record(patch, root, &mut None)
}

pub(crate) fn apply_with_record(patch: &str, root: &Path, record: &mut Option<RecordedPatch>) -> Result<String, String> {
    let hunks = parse(patch)?;
    let track = hunks.len() > 1;
    let mut records = Vec::new();
    let mut writes: Vec<Change> = Vec::with_capacity(hunks.len() + 1);
    let mut said = String::from("Success. Updated the following files:");
    let mut lines = |mark: char, path: &str| {
        said.push('\n');
        said.push(mark);
        said.push(' ');
        said.push_str(path);
    };
    for h in &hunks {
        let first = writes.len();
        let mut recorded = Vec::new();
        let mut unknown = false;
        let whole = |old: &str, new: &[&str]| record_range(&old.lines().collect::<Vec<_>>(), new, 0, 0, &mut LineMask::default(), &mut LineMask::default());
        match h {
            Hunk::Add { path, lines: add } => {
                let mut text = String::with_capacity(add.iter().map(|l| l.len() + 1).sum());
                for l in add {
                    text.push_str(l);
                    text.push('\n');
                }
                let path_on_disk = inside(root, path)?;
                if track {
                    match display_text(&path_on_disk) {
                        Some(old) => recorded.extend(whole(&old, add)),
                        None => unknown = true,
                    }
                }
                writes.push(Change { path: path_on_disk, text: Some(text), like: None });
                lines('A', path);
            }
            Hunk::Delete { path } => {
                let p = inside(root, path)?;
                if !p.is_file() {
                    return Err(format!("{path}: no such file to delete"));
                }
                if track {
                    match display_text(&p) {
                        Some(old) => recorded.extend(whole(&old, &[])),
                        None => unknown = true,
                    }
                }
                writes.push(Change { path: p, text: None, like: None });
                lines('D', path);
            }
            Hunk::Update { path, to, chunks } => {
                let p = inside(root, path)?;
                let text = fs::read_to_string(&p).map_err(|e| format!("{path}: {e}"))?;
                let text = update(&text, chunks, path, track.then_some(&mut recorded))?;
                // a move to where it is, `./a` for `a`, is no move
                match to.map(|to| inside(root, to)).transpose()?.filter(|t| *t != p) {
                    Some(t) => {
                        writes.push(Change { path: t, text: Some(text), like: Some(p.clone()) });
                        writes.push(Change { path: p, text: None, like: None });
                        lines('M', to.unwrap_or(path));
                    }
                    None => {
                        writes.push(Change { path: p, text: Some(text), like: None });
                        lines('M', path);
                    }
                }
            }
        }
        if track {
            let path = &writes[first].path;
            let mut file = RecordedFile::new(secrets::mask(&path.to_string_lossy()), recorded);
            if writes.len() - first == 2 {
                file.from = Some(secrets::mask(&writes[first + 1].path.to_string_lossy()));
            }
            records.push((first..writes.len(), file, unknown));
        }
    }
    for (i, c) in writes.iter().enumerate() {
        if writes[..i].iter().any(|o| o.path == c.path) {
            return Err(format!("{}: changed twice in one patch", c.path.display()));
        }
        // a file one change names cannot be another's directory
        if writes.iter().any(|o| o.path != c.path && o.path.starts_with(&c.path)) {
            return Err(format!("{}: is a file and a directory in one patch", c.path.display()));
        }
    }
    let mut lost = Vec::new();
    let outcome = write(&writes, &mut lost);
    if (track && outcome.is_ok()) || !lost.is_empty() {
        let mut patch = RecordedPatch { uncertain: !lost.is_empty(), ..RecordedPatch::default() };
        for (range, file, unknown) in records {
            if outcome.is_ok()
                || range.clone().any(|i| lost.contains(&i))
                    && writes[range].iter().all(|change| match &change.text {
                        Some(text) => display_text(&change.path).as_ref() == Some(text),
                        None => fs::symlink_metadata(&change.path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                    })
            {
                patch.uncertain |= unknown;
                patch.files.push(file);
            }
        }
        *record = Some(patch);
    }
    outcome?;
    Ok(said)
}

/// A name beside `path` that nothing has: `.name.collab-patch-<pid>-<n>`.
fn spare(path: &Path) -> std::io::Result<PathBuf> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let pid = std::process::id();
    for n in 0..1000 {
        let p = path.with_file_name(format!(".{name}.collab-patch-{pid}-{n}"));
        if fs::symlink_metadata(&p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return Ok(p);
        }
    }
    Err(std::io::Error::other("no spare name beside it"))
}

/// `c`'s text written beside it, with the mode of the file it replaces or
/// comes from; its directories made, each kept in `made`.
fn stage(c: &Change, text: &str, made: &mut Vec<PathBuf>) -> std::io::Result<PathBuf> {
    if let Some(dir) = c.path.parent() {
        let mut missing: Vec<&Path> = dir.ancestors().take_while(|d| !d.exists()).collect();
        while let Some(d) = missing.pop() {
            fs::create_dir(d)?;
            made.push(d.to_path_buf());
        }
    }
    let p = spare(&c.path)?;
    let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&p)?;
    let staged = std::io::Write::write_all(&mut f, text.as_bytes()).and_then(|()| f.sync_all()).and_then(|()| {
        match fs::metadata(c.like.as_deref().unwrap_or(&c.path)) {
            Ok(m) => fs::set_permissions(&p, m.permissions()),
            Err(_) => Ok(()),
        }
    });
    match staged {
        Ok(()) => Ok(p),
        Err(e) => {
            let _ = fs::remove_file(&p);
            Err(e)
        }
    }
}

/// The changes made: each text staged beside its file first, then each
/// file there moved aside and the staged one put in its place, by rename,
/// so a file's bytes and mode are never half written. On a failure every
/// file is put back as it was; what could not be is said.
fn write(changes: &[Change], lost_indices: &mut Vec<usize>) -> Result<(), String> {
    let mut made = Vec::new();
    let mut staged: Vec<Option<PathBuf>> = Vec::with_capacity(changes.len());
    let mut failed = None;
    for c in changes {
        match c.text.as_deref().map(|t| stage(c, t, &mut made)).transpose() {
            Ok(s) => staged.push(s),
            Err(e) => {
                failed = Some(format!("{}: {e}", c.path.display()));
                break;
            }
        }
    }
    // (index, the file moved aside, whether the new one is in place)
    let mut swapped: Vec<(usize, Option<PathBuf>, bool)> = Vec::with_capacity(changes.len());
    if failed.is_none() {
        for (i, c) in changes.iter().enumerate() {
            let aside = match fs::symlink_metadata(&c.path) {
                Ok(m) if !m.is_file() => {
                    failed = Some(format!("{}: is not a file", c.path.display()));
                    break;
                }
                Ok(_) => match spare(&c.path).and_then(|b| fs::rename(&c.path, &b).map(|()| b)) {
                    Ok(b) => Some(b),
                    Err(e) => {
                        failed = Some(format!("{}: {e}", c.path.display()));
                        break;
                    }
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    failed = Some(format!("{}: {e}", c.path.display()));
                    break;
                }
            };
            swapped.push((i, aside, false));
            if let Some(s) = &staged[i] {
                if let Err(e) = fs::rename(s, &c.path) {
                    failed = Some(format!("{}: {e}", c.path.display()));
                    break;
                }
                if let Some(last) = swapped.last_mut() {
                    last.2 = true;
                }
            }
        }
    }
    let Some(failed) = failed else {
        for (_, aside, _) in swapped {
            if let Some(b) = aside {
                let _ = fs::remove_file(b);
            }
        }
        return Ok(());
    };
    let mut lost = Vec::new();
    for (i, aside, placed) in swapped.into_iter().rev() {
        let path = &changes[i].path;
        if placed && let Err(e) = fs::remove_file(path) {
            lost.push(format!("{}: {e}", path.display()));
            lost_indices.push(i);
        }
        if let Some(b) = aside
            && let Err(e) = fs::rename(&b, path)
        {
            lost.push(format!("{} (kept as {}): {e}", path.display(), b.display()));
            lost_indices.push(i);
        }
    }
    for s in staged.into_iter().flatten() {
        let _ = fs::remove_file(s);
    }
    for d in made.into_iter().rev() {
        let _ = fs::remove_dir(d);
    }
    if lost.is_empty() { Err(format!("{failed}; no file was changed")) } else { Err(format!("{failed}; these could not be put back: {}", lost.join("; "))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (p, t) in files {
            let p = d.path().join(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, t).unwrap();
        }
        d
    }

    fn read(d: &tempfile::TempDir, p: &str) -> Option<String> {
        fs::read_to_string(d.path().join(p)).ok()
    }

    #[test]
    fn a_patch_adds_updates_moves_and_deletes() {
        let d = tree(&[("a.txt", "one\ntwo\nthree\nfour\n"), ("b.txt", "gone\n"), ("c.txt", "x\ny\n")]);
        let patch = "*** Begin Patch
*** Add File: new/n.txt
+hello
+world
*** Update File: a.txt
@@ one
-two
+2
 three
@@
-four
+4
*** Delete File: b.txt
*** Update File: c.txt
*** Move to: d.txt
 x
-y
+z
*** End Patch";
        let mut record = None;
        let said = apply_with_record(patch, d.path(), &mut record).unwrap();
        assert_eq!(said, "Success. Updated the following files:\nA new/n.txt\nM a.txt\nD b.txt\nM d.txt");
        assert_eq!(read(&d, "new/n.txt").unwrap(), "hello\nworld\n");
        assert_eq!(read(&d, "a.txt").unwrap(), "one\n2\nthree\n4\n");
        assert_eq!(read(&d, "b.txt"), None);
        assert_eq!(read(&d, "c.txt"), None);
        assert_eq!(read(&d, "d.txt").unwrap(), "x\nz\n");
        let record = record.unwrap();
        assert!(!record.uncertain);
        assert_eq!(record.counts(), (5, 4));
        let diff: Vec<_> = record
            .files
            .iter()
            .map(|f| (Path::new(&f.path).file_name().unwrap().to_str().unwrap(), f.hunks[0].lines.iter().map(String::as_str).collect::<Vec<_>>()))
            .collect();
        assert_eq!(diff, vec![("n.txt", vec!["+hello", "+world"]), ("a.txt", vec!["-two", "+2"]), ("b.txt", vec!["-gone"]), ("d.txt", vec!["-y", "+z"])]);
        assert_eq!(record.files[1].hunks[1].old_start, 4);
        assert_eq!(record.files[3].from.as_deref(), fs::canonicalize(d.path()).unwrap().join("c.txt").to_str());
    }

    #[test]
    fn multi_file_patch_counts_edits_but_not_context_or_a_pure_move() {
        let d = tree(&[("a", "head\na\nmiddle\nb\ntail\n"), ("b", "keep\n"), ("old", "same\n")]);
        let patch = "*** Begin Patch\n*** Update File: a\n@@\n head\n-a\n+A\n middle\n-b\n+B\n tail\n*** Update File: b\n@@\n+more\n*** Update File: old\n*** Move to: new\n*** End Patch";
        let mut record = None;
        apply_with_record(patch, d.path(), &mut record).unwrap();
        let record = record.unwrap();
        assert_eq!(record.counts(), (3, 2));
        assert_eq!(record.files[0].diff_text(), "@@ -2,1 +2,1 @@\n-a\n+A\n@@ -4,1 +4,1 @@\n-b\n+B\n");
        assert_eq!(record.files[1].diff_text(), "@@ -2,0 +2,1 @@\n+more\n");
        let moved = &record.files[2];
        let root = fs::canonicalize(d.path()).unwrap();
        assert_eq!(moved.from.as_deref(), root.join("old").to_str());
        assert_eq!(Some(moved.path.as_str()), root.join("new").to_str());
        assert!(moved.hunks.is_empty());
        assert_eq!(read(&d, "old"), None);
        assert_eq!(read(&d, "new").as_deref(), Some("same\n"));
    }

    #[test]
    fn multi_file_patch_records_the_fuzzy_context_it_rewrites() {
        let d = tree(&[("a", "head   \na\nmiddle\nb\n")]);
        let patch = "*** Begin Patch\n*** Update File: a\n head\n-a\n+A\n middle\n-b\n+B\n*** Add File: b\n+new\n*** End Patch";
        let mut record = None;
        apply_with_record(patch, d.path(), &mut record).unwrap();
        let record = record.unwrap();
        assert_eq!(read(&d, "a").as_deref(), Some("head\nA\nmiddle\nB\n"));
        assert_eq!(record.files[0].hunks[0].lines, ["-head   ", "-a", "+head", "+A"]);
        assert_eq!(record.counts(), (4, 3));
    }

    #[test]
    fn multi_file_record_masks_the_old_and_new_key_bodies() {
        let d = tree(&[("a", "base\n"), ("key", "-----BEGIN PRIVATE KEY-----\nprivate-old\n-----END PRIVATE KEY-----\n")]);
        let patch = "*** Begin Patch\n*** Update File: a\n-base\n+next\n*** Update File: key\n-private-old\n+private-new\n*** End Patch";
        let mut record = None;
        apply_with_record(patch, d.path(), &mut record).unwrap();
        let record = record.unwrap();
        assert_eq!(record.counts(), (2, 2));
        assert_eq!(record.files[1].hunks[0].lines, [format!("-{}", secrets::HIDDEN), format!("+{}", secrets::HIDDEN)]);
        assert!(read(&d, "key").unwrap().contains("private-new"));
    }

    #[test]
    fn a_single_file_patch_has_no_new_display_record() {
        let d = tree(&[]);
        let mut record = None;
        apply_with_record("*** Begin Patch\n*** Add File: a\n+one\n*** End Patch", d.path(), &mut record).unwrap();
        assert!(record.is_none());
    }

    #[test]
    fn a_swap_failure_rolls_back_an_earlier_swap() {
        let d = tree(&[("first", "old\n"), ("dir/note", "keep\n")]);
        let changes = [
            Change { path: d.path().join("first"), text: Some("new\n".into()), like: None },
            Change { path: d.path().join("dir"), text: None, like: None },
            Change { path: d.path().join("last"), text: Some("new\n".into()), like: None },
        ];
        let mut lost = Vec::new();
        let error = write(&changes, &mut lost).unwrap_err();
        assert!(error.contains("no file was changed"), "{error}");
        assert!(lost.is_empty());
        assert_eq!(read(&d, "first").as_deref(), Some("old\n"));
        assert_eq!(read(&d, "dir/note").as_deref(), Some("keep\n"));
        assert!(!d.path().join("last").exists());
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 2);
    }

    #[test]
    fn lines_match_past_space_and_fancy_punctuation_and_crlf_stays() {
        let d = tree(&[("a.txt", "fn a() {  \r\n    let s = \u{201C}hi\u{201D};\r\n}\r\n")]);
        let patch = "*** Begin Patch\n*** Update File: a.txt\n fn a() {\n-let s = \"hi\";\n+    let s = \"bye\";\n }\n*** End Patch\n";
        apply(patch, d.path()).unwrap();
        // as Codex: the patch's context lines are written, its own spaces
        assert_eq!(read(&d, "a.txt").unwrap(), "fn a() {\r\n    let s = \"bye\";\r\n}\r\n");
    }

    #[test]
    fn end_of_file_matches_the_last_lines() {
        let d = tree(&[("a.txt", "x\nend\nx\nend\n")]);
        let patch = "*** Begin Patch\n*** Update File: a.txt\n x\n-end\n+last\n*** End of File\n*** End Patch";
        apply(patch, d.path()).unwrap();
        assert_eq!(read(&d, "a.txt").unwrap(), "x\nend\nx\nlast\n");
    }

    #[test]
    fn a_failing_patch_changes_no_file() {
        let d = tree(&[("a.txt", "one\n"), ("b.txt", "two\n")]);
        // the first file applies, the second does not: neither is written
        let patch = "*** Begin Patch\n*** Update File: a.txt\n-one\n+1\n*** Add File: c.txt\n+c\n*** Update File: b.txt\n-nope\n+2\n*** End Patch";
        let mut record = None;
        let e = apply_with_record(patch, d.path(), &mut record).unwrap_err();
        assert!(e.contains("b.txt: the lines to change were not found"), "{e}");
        assert_eq!((read(&d, "a.txt").unwrap(), read(&d, "c.txt")), ("one\n".into(), None));
        assert!(record.is_none());
        assert!(apply("*** Begin Patch\n*** Delete File: none.txt\n*** End Patch", d.path()).unwrap_err().contains("no such file"));
        for bad in [
            "just text",
            "*** Begin Patch\n*** Update File: a.txt\n-one\n+1",
            "*** Begin Patch\n*** Frob File: a\n*** End Patch",
            "*** Begin Patch\n*** End Patch",
        ] {
            assert!(apply(bad, d.path()).is_err(), "{bad}");
        }
        assert_eq!(read(&d, "a.txt").unwrap(), "one\n");
    }

    #[test]
    fn a_path_out_of_the_worktree_is_refused() {
        let outer = tempfile::tempdir().unwrap();
        let d = tree(&[("a.txt", "one\n")]);
        let out = outer.path().join("o.txt");
        for p in ["../o.txt", "/tmp/o.txt", "sub/../../o.txt", ""] {
            let patch = format!("*** Begin Patch\n*** Update File: a.txt\n-one\n+1\n*** Add File: {p}\n+x\n*** End Patch");
            assert!(apply(&patch, d.path()).is_err(), "{p}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outer.path(), d.path().join("link")).unwrap();
            let patch = "*** Begin Patch\n*** Update File: a.txt\n-one\n+1\n*** Add File: link/o.txt\n+x\n*** End Patch";
            assert!(apply(patch, d.path()).unwrap_err().contains("leads out of the worktree"));
        }
        assert!(!out.exists());
        assert_eq!(read(&d, "a.txt").unwrap(), "one\n");
    }

    #[test]
    #[cfg(unix)]
    fn a_file_that_cannot_be_staged_changes_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let d = tree(&[("a.txt", "one\n"), ("ro/keep", "k\n")]);
        // a directory no file can be made in: the third cannot be staged
        fs::set_permissions(d.path().join("ro"), fs::Permissions::from_mode(0o555)).unwrap();
        let patch = "*** Begin Patch\n*** Update File: a.txt\n-one\n+1\n*** Add File: new/n.txt\n+n\n*** Add File: ro/x\n+x\n*** End Patch";
        let e = apply(patch, d.path()).unwrap_err();
        fs::set_permissions(d.path().join("ro"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(e.contains("no file was changed"), "{e}");
        assert_eq!(read(&d, "a.txt").unwrap(), "one\n");
        assert!(!d.path().join("new").exists());
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 2, "a staged file was left");
    }

    #[test]
    fn a_move_to_where_it_is_is_an_update() {
        let d = tree(&[("sample", "one\n")]);
        apply("*** Begin Patch\n*** Update File: sample\n*** Move to: ./sample\n-one\n+1\n*** End Patch", d.path()).unwrap();
        assert_eq!(read(&d, "sample").unwrap(), "1\n");
        assert!(apply("*** Begin Patch\n*** Delete File: sample\n*** Add File: ./sample\n+x\n*** End Patch", d.path()).unwrap_err().contains("twice"));
    }

    #[cfg(unix)]
    fn mode(d: &tempfile::TempDir, p: &str) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(d.path().join(p)).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn a_file_keeps_its_mode_when_moved_and_when_put_back() {
        use std::os::unix::fs::PermissionsExt;
        let d = tree(&[("run.sh", "echo 1\n"), ("b.sh", "b\n"), ("ro/f", "f\n")]);
        for p in ["run.sh", "b.sh"] {
            fs::set_permissions(d.path().join(p), fs::Permissions::from_mode(0o755)).unwrap();
        }
        apply("*** Begin Patch\n*** Update File: run.sh\n*** Move to: bin/run.sh\n-echo 1\n+echo 2\n*** End Patch", d.path()).unwrap();
        assert_eq!((read(&d, "bin/run.sh").unwrap(), mode(&d, "bin/run.sh")), ("echo 2\n".into(), 0o755));
        // ro/f cannot be moved aside: the update and the delete before it are put back
        fs::set_permissions(d.path().join("ro"), fs::Permissions::from_mode(0o555)).unwrap();
        let patch = "*** Begin Patch\n*** Update File: bin/run.sh\n-echo 2\n+echo 3\n*** Delete File: b.sh\n*** Delete File: ro/f\n*** End Patch";
        let e = apply(patch, d.path()).unwrap_err();
        fs::set_permissions(d.path().join("ro"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(e.contains("no file was changed"), "{e}");
        assert_eq!((read(&d, "bin/run.sh").unwrap(), mode(&d, "bin/run.sh")), ("echo 2\n".into(), 0o755));
        assert_eq!((read(&d, "b.sh").unwrap(), mode(&d, "b.sh")), ("b\n".into(), 0o755));
        let left: Vec<_> = fs::read_dir(d.path().join("bin")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["run.sh"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_nowhere_or_is_the_file_is_refused() {
        let outer = tempfile::tempdir().unwrap();
        let d = tree(&[("a.txt", "one\n")]);
        std::os::unix::fs::symlink(outer.path().join("not-yet"), d.path().join("dangling")).unwrap();
        std::os::unix::fs::symlink("a.txt", d.path().join("alias")).unwrap();
        let e = apply("*** Begin Patch\n*** Add File: dangling/x\n+x\n*** End Patch", d.path()).unwrap_err();
        assert!(e.contains("leads out"), "{e}");
        let e = apply("*** Begin Patch\n*** Update File: alias\n-one\n+1\n*** End Patch", d.path()).unwrap_err();
        assert!(e.contains("is a link"), "{e}");
        assert!(!outer.path().join("not-yet").exists());
        assert_eq!(read(&d, "a.txt").unwrap(), "one\n");
    }

    #[test]
    fn a_directory_is_no_file_to_add_over() {
        let d = tree(&[("docs/notes", "keep\n")]);
        let e = apply("*** Begin Patch\n*** Add File: docs\n+x\n*** End Patch", d.path()).unwrap_err();
        assert!(e.contains("is not a file"), "{e}");
        let e = apply("*** Begin Patch\n*** Add File: a\n+a\n*** Update File: docs/notes\n*** Move to: docs\n-keep\n+k\n*** End Patch", d.path()).unwrap_err();
        assert!(e.contains("is not a file"), "{e}");
        assert_eq!(read(&d, "docs/notes").unwrap(), "keep\n");
        let names = |p: &Path| fs::read_dir(p).unwrap().map(|e| e.unwrap().file_name()).collect::<Vec<_>>();
        assert_eq!((names(d.path()), names(&d.path().join("docs"))), (vec!["docs".into()], vec!["notes".into()]));
    }

    #[test]
    fn a_path_cannot_be_a_file_and_a_directory_in_one_patch() {
        let d = tempfile::tempdir().unwrap();
        for patch in [
            "*** Begin Patch\n*** Add File: new/sub\n+s\n*** Add File: new\n+n\n*** End Patch",
            "*** Begin Patch\n*** Add File: new\n+n\n*** Add File: new/sub\n+s\n*** End Patch",
        ] {
            let e = apply(patch, d.path()).unwrap_err();
            assert!(e.contains("a file and a directory"), "{e}");
            assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0, "{patch}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_move_through_a_link_to_where_it_is_keeps_the_file() {
        let d = tree(&[("dir/a.txt", "one\n")]);
        std::os::unix::fs::symlink("dir", d.path().join("alias")).unwrap();
        apply("*** Begin Patch\n*** Update File: dir/a.txt\n*** Move to: alias/a.txt\n-one\n+1\n*** End Patch", d.path()).unwrap();
        assert_eq!(read(&d, "dir/a.txt").unwrap(), "1\n");
        let e = apply("*** Begin Patch\n*** Delete File: dir/a.txt\n*** Add File: alias/a.txt\n+x\n*** End Patch", d.path()).unwrap_err();
        assert!(e.contains("twice"), "{e}");
        assert_eq!(read(&d, "dir/a.txt").unwrap(), "1\n");
    }
}
