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

//! The Claude Code sessions a project's folder has on disk, for
//! `/spawn NAME --resume`. Claude Code has no command that lists them.
//! Its files are read as Claude Code 2.1.358 writes them:
//! `<config>/projects/<folder>/<session>.jsonl`. The format is its own: a
//! part not found here leaves a row without its title, or no row, and is
//! no error.

use std::fs::{self, File};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::{FirstDelivery, FirstTurn};
use crate::platform::files;

mod compact_tail;
pub(super) use compact_tail::preserved_messages;

/// The most of a session's file that is read, at its start and at its end.
const PART: u64 = 64 << 10;

/// The most sessions a list has.
pub(crate) const LISTED: usize = 50;

/// The most characters of a title that are kept.
const TITLE: usize = 200;

/// A longer folder name is cut here, and a hash of the path follows.
const NAME: usize = 200;

/// A session as its file shows it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Saved {
    pub(crate) id: String,
    /// When it last changed, in unix seconds.
    pub(crate) changed: i64,
    /// Its title, else the first message of the person; empty when its
    /// file shows none.
    pub(crate) title: String,
}

/// Where Claude Code keeps the sessions that begin in `root`.
pub(crate) fn folder(config: &Path, root: &Path) -> PathBuf {
    config.join("projects").join(folder_name(&root.to_string_lossy()))
}

/// `path` as the folder of its sessions is named. JavaScript counts and
/// hashes UTF-16 units.
fn folder_name(path: &str) -> String {
    let name: String = path.encode_utf16().map(|u| char::from_u32(u.into()).filter(char::is_ascii_alphanumeric).unwrap_or('-')).collect();
    if name.len() <= NAME {
        return name;
    }
    let mut hash = path.encode_utf16().fold(0i32, |h, u| h.wrapping_mul(31).wrapping_add(u.into())).unsigned_abs();
    let mut digits = Vec::new();
    while hash > 0 || digits.is_empty() {
        digits.extend(char::from_digit(hash % 36, 36));
        hash /= 36;
    }
    format!("{}-{}", &name[..NAME], digits.iter().rev().collect::<String>())
}

/// Each session file of `folder` whose id is `wanted`: when it changed, its
/// id and its path. A link, a folder or a pipe with such a name is none. No
/// folder, none.
fn files(folder: &Path, wanted: impl Fn(&str) -> bool, stopped: &dyn Fn() -> bool) -> io::Result<Vec<(SystemTime, String, PathBuf)>> {
    go_on(stopped)?;
    let read = match fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        read => read?,
    };
    let mut found = Vec::new();
    for entry in read {
        go_on(stopped)?;
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Some(id) = path.file_name().and_then(|n| n.to_str()?.strip_suffix(".jsonl")).filter(|id| is_id(id) && wanted(id)) else { continue };
        let meta = fs::symlink_metadata(&path).ok().filter(fs::Metadata::is_file);
        if let Some(changed) = meta.and_then(|m| m.modified().ok()) {
            found.push((changed, id.to_owned(), path));
        }
    }
    Ok(found)
}

/// An error once the read is `stopped`.
fn go_on(stopped: &dyn Fn() -> bool) -> io::Result<()> {
    if stopped() { Err(io::Error::new(io::ErrorKind::Interrupted, "stopped")) } else { Ok(()) }
}

/// Opens a session's file. What `files` saw there may be a link or a pipe by
/// now: neither is followed nor waited for.
fn open(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    let file = files::open_reparse_point(files::nonblocking_no_follow(options.read(true))).open(path)?;
    if file.metadata()?.is_file() { Ok(file) } else { Err(io::ErrorKind::InvalidInput.into()) }
}

/// A session's id is a UUID.
pub(super) fn is_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() })
}

/// The first user row belongs near the start. Never scan an unbounded file
/// on app startup. A partial or unreadable record is not absence.
pub(super) fn first_delivery(folder: &Path, first: &FirstTurn) -> io::Result<FirstDelivery> {
    const LIMIT: u64 = 4 << 20;
    let file = match open(&folder.join(format!("{}.jsonl", first.session_id()))) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(FirstDelivery::Missing),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    let mut incomplete = bytes.len() as u64 > LIMIT;
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        let Some(row) = line.strip_suffix(b"\n").and_then(|line| serde_json::from_slice::<Value>(line).ok()) else {
            incomplete = true;
            continue;
        };
        if row["type"] == "user"
            && row["message"]["role"] == "user"
            && row["isSidechain"] != true
            && row["uuid"] == first.message_id()
            && row["sessionId"] == first.session_id()
        {
            return Ok(FirstDelivery::Present);
        }
    }
    Ok(if incomplete { FirstDelivery::Uncertain } else { FirstDelivery::Missing })
}

/// The sessions of `folder` a person had in `root`, newest first, but not
/// those in `taken`. As in Claude Code's own `/resume`, one that a program
/// began (a member's too) is left out. An error once it is `stopped`.
pub(crate) fn list(folder: &Path, root: &Path, taken: &[String], stopped: &dyn Fn() -> bool) -> io::Result<Vec<Saved>> {
    let mut found = files(folder, |id| !taken.iter().any(|t| t == id), stopped)?;
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut rows = Vec::new();
    for (changed, id, path) in found {
        if rows.len() == LISTED {
            break;
        }
        go_on(stopped)?;
        // one that cannot be read cannot be resumed either
        if let Ok(Some(title)) = title(&path, root) {
            let changed = changed.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            rows.push(Saved { id, changed, title });
        }
    }
    Ok(rows)
}

/// The session of `folder` that `typed` names: its id, or the start of it
/// when no other session's id starts so. One that a program began too. An
/// error once it is `stopped`.
pub(crate) fn find(folder: &Path, root: &Path, typed: &str, stopped: &dyn Fn() -> bool) -> io::Result<Option<String>> {
    let typed = typed.to_ascii_lowercase();
    if typed.len() < 8 {
        return Ok(None);
    }
    let mut fit = files(folder, |id| id.to_ascii_lowercase().starts_with(&typed), stopped)?.into_iter();
    let (Some((_, id, path)), None) = (fit.next(), fit.next()) else { return Ok(None) };
    go_on(stopped)?;
    let (head, _) = head(&mut open(&path)?)?;
    Ok((!elsewhere(&head, root)).then_some(id))
}

/// The start of a session's file, and the file's length.
fn head(file: &mut File) -> io::Result<(String, u64)> {
    let mut bytes = Vec::new();
    file.take(PART).read_to_end(&mut bytes)?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), file.metadata()?.len()))
}

/// The title of the session in `path`; None for one the list leaves out.
/// The start of the file decides that, so such a file has one read.
fn title(path: &Path, root: &Path) -> io::Result<Option<String>> {
    let mut file = open(path)?;
    let (head, len) = head(&mut file)?;
    let by_program = |text: &str| {
        text_field(text, "entrypoint").is_some_and(|e| e.starts_with("sdk-")) || text_field(text, "sessionKind").is_some_and(|k| k.starts_with("daemon"))
    };
    let first = head.lines().find(|l| l.contains(r#""parentUuid":"#));
    if by_program(&head)
        || first.is_some_and(|l| l.contains(r#""isSidechain":true"#))
        // nothing was said in it
        || first.is_none() && len <= PART
        || elsewhere(&head, root)
    {
        return Ok(None);
    }
    let mut tail = String::new();
    if len > PART {
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(len - PART))?;
        file.take(PART).read_to_end(&mut bytes)?;
        tail = String::from_utf8_lossy(&bytes).into_owned();
        // who began it comes after the text of its first message, which can
        // be longer than the part read
        if text_field(&head, "entrypoint").is_none() && by_program(&tail) {
            return Ok(None);
        }
    }
    let last = |kind: &str, key: &str| {
        let has = format!(r#""{key}":"#);
        tail.lines().rev().chain(head.lines().rev()).filter(|l| l.contains(&has)).find_map(|l| {
            let line: Value = serde_json::from_str(l).ok()?;
            Some(clean(line[key].as_str().filter(|_| line["type"] == kind)?)).filter(|t| !t.is_empty())
        })
    };
    let title = last("custom-title", "customTitle")
        .or_else(|| last("ai-title", "aiTitle"))
        .or_else(|| head.lines().find_map(asked))
        .or_else(|| last("last-prompt", "lastPrompt"));
    Ok(Some(title.unwrap_or_default()))
}

/// What the person asked in `line`, if it is a message of theirs: not a
/// tool's result, nor a command or a note that Claude Code wrapped in a tag.
fn asked(line: &str) -> Option<String> {
    if !line.contains(r#""type":"user""#) {
        return None;
    }
    let line: Value = serde_json::from_str(line).ok()?;
    if line["type"] != "user" || line["isMeta"] == true || line["isCompactSummary"] == true {
        return None;
    }
    let content = &line["message"]["content"];
    let mut texts: Vec<&str> = content.as_str().into_iter().collect();
    for part in content.as_array().into_iter().flatten() {
        match part["type"].as_str() {
            Some("tool_result") => return None,
            Some("text") => texts.extend(part["text"].as_str()),
            _ => {}
        }
    }
    let wrapped = |t: &str| {
        t.strip_prefix('<').is_some_and(|t| t.starts_with(|c: char| c.is_ascii_lowercase()) && t.contains('>')) || t.starts_with("[Request interrupted by user")
    };
    texts.into_iter().map(str::trim_start).filter(|t| !wrapped(t)).map(clean).find(|t| !t.is_empty())
}

/// `text` as one line that is safe on a screen: no terminal sequence and no
/// hidden character.
fn clean(text: &str) -> String {
    let plain = crate::text::output(text);
    let mut line = String::new();
    for word in plain.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        if line.len() > TITLE * 4 {
            break;
        }
    }
    crate::runtime::hub::cut(&line, TITLE)
}

/// Whether the session began in another folder whose name is written the
/// same: `/a/b.c` and `/a/b-c` share one.
fn elsewhere(head: &str, root: &Path) -> bool {
    let root = root.to_string_lossy();
    text_field(head, "cwd").is_some_and(|cwd| cwd != root && folder_name(&cwd) == folder_name(&root))
}

/// The first string `"key":"…"` in `text`. One inside another string has
/// its quotes escaped, so it does not match.
fn text_field(text: &str, key: &str) -> Option<String> {
    let from = text.find(&format!(r#""{key}":""#))? + key.len() + 3;
    serde_json::Deserializer::from_str(&text[from..]).into_iter::<String>().next()?.ok()
}

#[cfg(test)]
#[path = "sessions/tests.rs"]
pub(crate) mod tests;
