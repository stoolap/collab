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

//! A session's env files. Claude Code runs each `*.sh` file in
//! `<config>/session-env/<session>/` before each shell command: hooks
//! write them through CLAUDE_ENV_FILE, with `>>` as its documentation
//! says. A SessionStart hook that appends at each start makes the files of
//! a resumed session grow; near 128 KiB, Linux's limit for one argument,
//! no shell command starts (E2BIG). Before a member resumes its session,
//! a file whose every line is a plain export keeps the last line of each
//! name: running it sets the same values. Any other file stays as it is.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::platform::paths::Paths;

/// All files of a session together, in bytes: above it, the person hears
/// of files collab cannot shorten. Half the limit.
pub(crate) const LARGE: u64 = 64 << 10;

/// Claude Code 2.1.345's result for a shell that did not start because its
/// command line was too long. Another text makes no notice.
const NOT_STARTED: &str = "Could not start ";
const TOO_LONG: &str = "exceed the OS exec argument limit (E2BIG)";

/// Whether a tool's result is Claude Code's own refusal to start a shell
/// for its command line's size, not a command's output.
pub(crate) fn too_long(is_error: bool, text: &str) -> bool {
    is_error && text.starts_with(NOT_STARTED) && text.contains(TOO_LONG)
}

/// The directory of member `name`'s session `session`; the member runs in
/// `cwd`.
pub(crate) fn dir(paths: &Paths, name: &str, cwd: &Path, session: &str) -> Option<PathBuf> {
    let config = member_config(paths, name, cwd)?;
    // a session id names one directory, no other
    let plain = !session.is_empty() && session.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    plain.then(|| config.join("session-env").join(session))
}

/// Member `name`'s config directory, as its Claude Code in `cwd` finds
/// it: CLAUDE_CONFIG_DIR from its own environment, else from collab's,
/// else `~/.claude`. A relative path is from `cwd`.
pub(crate) fn member_config(paths: &Paths, name: &str, cwd: &Path) -> Option<PathBuf> {
    Some(cwd.join(own_config(paths, name).or_else(config)?))
}

/// Claude Code's config directory as collab's environment gives it:
/// CLAUDE_CONFIG_DIR, else `~/.claude`.
pub(crate) fn config() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| crate::platform::paths::account_home().map(|h| h.join(".claude")))
}

/// CLAUDE_CONFIG_DIR from member `name`'s own environment.
fn own_config(paths: &Paths, name: &str) -> Option<PathBuf> {
    crate::harness::own_vars(paths, name).into_iter().rfind(|(k, _)| k == "CLAUDE_CONFIG_DIR").map(|(_, v)| PathBuf::from(v))
}

/// Each config directory a member of `paths` may use: collab's when it is
/// absolute, then each member's, once each. A member with a worktree runs
/// in it, else in the root.
pub(crate) fn configs(paths: &Paths) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = config().filter(|c| c.is_absolute()).into_iter().collect();
    let trees = paths.data.join("worktrees");
    let entries = |dir| fs::read_dir(dir).into_iter().flatten().flatten();
    let names = entries(paths.data.join("env")).chain(entries(trees.clone()).filter(|e| e.path().is_dir())).filter_map(|e| e.file_name().into_string().ok());
    let cwd = |n: &str| Some(trees.join(n)).filter(|d| d.is_dir()).unwrap_or_else(|| paths.root.clone());
    for c in names.filter_map(|n| member_config(paths, &n, &cwd(&n))) {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

/// Whether `p` is a directory and not a link to one.
fn real_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

/// The `*.sh` files of `dir` that are files, not links, with their
/// metadata. None when `dir` or its parent (`session-env`) is not a
/// directory: a link is not one, so no file outside the config directory
/// changes.
fn files(dir: &Path) -> Option<impl Iterator<Item = (PathBuf, fs::Metadata)>> {
    if !real_dir(dir) || !dir.parent().is_some_and(real_dir) {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?.flatten().map(|e| e.path());
    Some(
        entries
            .filter(|p| p.extension().is_some_and(|e| e == "sh"))
            .filter_map(|p| fs::symlink_metadata(&p).ok().filter(fs::Metadata::is_file).map(|m| (p, m))),
    )
}

/// The size of `dir`'s files together.
pub(crate) fn size(dir: &Path) -> Option<u64> {
    Some(files(dir)?.map(|(_, m)| m.len()).sum())
}

/// Shortens each file of `dir` that it can, and gives the size of all of
/// them after it. Windows is not tried: there it changes nothing.
#[cfg(unix)]
pub(crate) fn tidy(dir: &Path) -> Option<u64> {
    Some(files(dir)?.map(|(path, meta)| replace(&path, |_| ()).unwrap_or(meta.len())).sum())
}

#[cfg(not(unix))]
pub(crate) fn tidy(dir: &Path) -> Option<u64> {
    size(dir)
}

/// The size of `dir`'s files together once `tidy` shortens them, with
/// none changed. On Windows, their size.
pub(crate) fn after(dir: &Path) -> Option<u64> {
    let short = |p: &Path| if cfg!(windows) { None } else { crate::platform::files::file_text(p).and_then(|(_, t)| shorten(&t)) };
    Some(files(dir)?.map(|(p, m)| short(&p).map_or(m.len(), |s| s.len() as u64)).sum())
}

/// `path` shortened, its new size; None when it stays. The new text goes
/// to a new file beside it, then over it: the file is whole at each
/// moment. A file changed since it was read (a claude of this session
/// outside collab) stays as that program wrote it. Lines that program
/// adds to the old file while it is replaced go to the end of the new
/// one, through the new file's own handle. `at` runs at each step in
/// `At`: a test looks at the file or adds lines there.
#[cfg(unix)]
fn replace(path: &Path, mut at: impl FnMut(At)) -> Option<u64> {
    use crate::platform::files::unix_id;
    use std::io::{Read as _, Write as _};
    let (mut old, text) = crate::platform::files::file_text(path)?;
    let short = shorten(&text)?;
    let before = old.metadata().ok()?;
    // a name of this process's own; a file there already is not collab's
    // to remove, so the file stays
    let tmp = path.with_extension(format!("sh.collab-{}", std::process::id()));
    // create_new follows no link and opens no other's file; only the user
    // reads it until it has the old file's permissions. Each write goes to
    // its end, after any line another program added to it.
    let mut options = fs::OpenOptions::new();
    let mut f = crate::platform::files::private_mode(options.append(true).create_new(true)).open(&tmp).ok()?;
    at(At::Created(&tmp));
    let written = f.write_all(&short).and_then(|()| f.set_permissions(before.permissions())).and_then(|()| f.sync_all());
    let same = fs::symlink_metadata(path)
        .is_ok_and(|now| unix_id(&now) == unix_id(&before) && now.len() == text.len() as u64 && now.modified().ok() == before.modified().ok());
    at(At::Checked);
    if written.is_err() || !same || fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        return None;
    }
    // what was added to the old file after it was read
    let mut added = Vec::new();
    let moved = old.read_to_end(&mut added).and_then(|_| f.write_all(&added));
    at(At::Moved);
    if let Err(e) = moved {
        crate::log!("collab: {}: lines another program added while collab shortened it may be lost: {e}", path.display());
    }
    f.metadata().ok().map(|m| m.len())
}

/// The steps of `replace` a test sees.
#[cfg(unix)]
#[cfg_attr(not(test), expect(dead_code, reason = "only a test reads the path"))]
enum At<'a> {
    /// The new file, made and still empty.
    Created(&'a Path),
    /// The old file is checked; the new one is not yet over it.
    Checked,
    /// The lines added to the old file are in the new one.
    Moved,
}

/// `text` with the last line of each name only, in their order, when every
/// line is a plain export and some line comes again whole, as a hook that
/// ran again writes it; None when a line is of another form or no line
/// comes again. Each line sets a name to a fixed text, so running the file
/// sets each name to its last value either way. A file of distinct lines
/// stays, `export A=1` then `export A=2` too.
pub(crate) fn shorten(text: &[u8]) -> Option<Vec<u8>> {
    let body = std::str::from_utf8(text).ok()?.strip_suffix('\n')?;
    let lines: Vec<&str> = body.split('\n').collect();
    let names = lines.iter().map(|l| plain(l)).collect::<Option<Vec<_>>>()?;
    let mut once = HashSet::new();
    if lines.iter().all(|l| once.insert(*l)) {
        return None;
    }
    let mut seen = HashSet::new();
    let keep: Vec<bool> = names.iter().rev().map(|n| seen.insert(*n)).collect::<Vec<_>>().into_iter().rev().collect();
    if keep.iter().all(|k| *k) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len());
    for line in lines.iter().zip(&keep).filter(|(_, k)| **k).map(|(l, _)| l) {
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }
    Some(out)
}

/// The name `line` sets when it is `export NAME='text'`, with no quote in
/// the text, or `export NAME=word` of `[A-Za-z0-9_@%+=:,./-]` that does
/// not begin with `=` (zsh reads `=word` as a command's path). No
/// expansion, no command: only a fixed value.
fn plain(line: &str) -> Option<&str> {
    let (name, value) = line.strip_prefix("export ")?.split_once('=')?;
    let mut b = name.bytes();
    let named = b.next().is_some_and(|c| c.is_ascii_alphabetic() || c == b'_') && b.all(|c| c.is_ascii_alphanumeric() || c == b'_');
    let fixed = match value.strip_prefix('\'') {
        Some(rest) => rest.strip_suffix('\'').is_some_and(|v| !v.contains('\'')),
        None => !value.starts_with('=') && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&c)),
    };
    (named && fixed).then_some(name)
}

/// The line the person reads at a member's start when its session's
/// files are large and collab cannot shorten them.
pub(crate) fn large(name: &str, dir: &Path, bytes: u64) -> String {
    format!(
        "Claude Code runs the files in {} ({} KiB) before each shell command, and collab cannot shorten them safely. Near 128 KiB, no shell command starts. Shorten them, or start a new conversation with /clear @{name}.",
        dir.display(),
        bytes >> 10
    )
}

/// The line the person reads when a member's shell command did not start
/// for its size: once a process.
pub(crate) fn not_started(name: &str, dir: Option<&Path>) -> String {
    let start = "Its shell commands do not start: the command line is too long (E2BIG).";
    match dir.and_then(|d| Some((d, size(d)?))).filter(|(_, n)| *n > LARGE) {
        Some((d, n)) => format!(
            "{start} Likely cause: the files in {} ({} KiB), which Claude Code runs before each command. Restart collab first: it shortens them when it can, and the conversation stays. Else shorten them. /clear @{name} also helps, but it ends the conversation.",
            d.display(),
            n >> 10
        ),
        None => format!("{start} Cause: unknown. Restart collab first. If it fails again, /clear @{name} helps, but it ends the conversation."),
    }
}

#[cfg(test)]
mod tests;
