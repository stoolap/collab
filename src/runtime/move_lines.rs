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

//! Move Lines: a block of lines goes from one file to another byte for
//! byte. `call` runs it in the member's worktree under collab's edit lock,
//! its pending move kept in the data; its caller checks the permission.

use std::fs::{self, File, Permissions};
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

const MAX_FILE: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Move {
    source: PathBuf,
    first: usize,
    last: usize,
    first_text: String,
    last_text: String,
    target: PathBuf,
    at: At,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum At {
    End,
    After { line: usize, text: String },
}

struct Text {
    bytes: Vec<u8>,
    permissions: Permissions,
}

fn check_path(root: &Path, rel: &Path) -> io::Result<PathBuf> {
    let mut path = root.to_path_buf();
    let mut parts = rel.components().peekable();
    if parts.peek().is_none() || rel.is_absolute() || !root.is_dir() {
        return Err(io::Error::other("Use a file path relative to the worktree."));
    }
    // Below a missing directory nothing exists, so nothing is a link.
    let mut missing = false;
    while let Some(part) = parts.next() {
        let Component::Normal(part) = part else { return Err(io::Error::other("Use a file path relative to the worktree without '..'.")) };
        path.push(part);
        if missing {
            continue;
        }
        let leaf = parts.peek().is_none();
        match fs::symlink_metadata(&path) {
            Ok(m) if !link(&m) && if leaf { m.is_file() } else { m.is_dir() } => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => missing = true,
            _ => return Err(io::Error::other(format!("Not a regular worktree path: {}.", rel.display()))),
        }
    }
    Ok(path)
}

/// The directories a move made for its target, outermost first, each as
/// its parent's handle and its name. Dropping it removes those still
/// empty, through the same handles, so a failed move leaves none behind
/// and removes nothing outside the worktree.
#[cfg(unix)]
struct Made(Vec<(File, std::ffi::CString)>);

#[cfg(unix)]
impl Drop for Made {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        for (parent, name) in self.0.iter().rev() {
            // SAFETY: both are valid for the call; a failure leaves the directory.
            unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) };
        }
    }
}

#[cfg(unix)]
fn open_dir(parent: &File, name: &std::ffi::CStr) -> io::Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: a valid directory handle and a NUL-terminated name.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned this handle to us alone.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Makes the missing directories of the target `rel`. Each step opens the
/// next directory from the handle of the one before it and follows no
/// link, so a directory changed since `check_path` makes nothing outside
/// the worktree. Each new entry is synced with `sync` (`File::sync_all`
/// but in a test) before the source is cut.
#[cfg(unix)]
fn make_parents(root: &Path, rel: &Path, sync: fn(&File) -> io::Result<()>) -> io::Result<Made> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let refused = || io::Error::other(format!("Not a regular worktree path: {}.", rel.display()));
    let mut made = Made(Vec::new());
    let mut dir = File::open(root)?;
    for part in parent(rel).map_or_else(|_| Path::new("").components(), Path::components) {
        let name = std::ffi::CString::new(part.as_os_str().as_bytes()).map_err(|_| refused())?;
        let next = match open_dir(&dir, &name) {
            Ok(next) => next,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // SAFETY: a valid directory handle and a NUL-terminated name.
                if unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o777) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                let next = sync(&dir).and_then(|()| open_dir(&dir, &name).map_err(|_| refused()));
                // Kept before any return, so a failure removes it too.
                made.0.push((dir, name));
                next?
            }
            Err(_) => return Err(refused()),
        };
        dir = next;
    }
    Ok(made)
}

/// Nothing: other systems make no directory for a move.
#[cfg(not(unix))]
struct Made(Vec<()>);

/// Refuses a missing directory: without a handle-relative remove, a
/// cleanup by path could reach a junction put in a made directory's place.
#[cfg(not(unix))]
fn make_parents(root: &Path, rel: &Path, _: fn(&File) -> io::Result<()>) -> io::Result<Made> {
    let dir = root.join(parent(rel).unwrap_or(Path::new("")));
    if !dir.is_dir() {
        return Err(io::Error::other(format!("Make the directory of {} first.", rel.display())));
    }
    Ok(Made(Vec::new()))
}

fn link(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if m.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    m.file_type().is_symlink()
}

fn aliases(source: &Path, target: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (a, b) = (fs::metadata(source)?, fs::metadata(target)?);
        Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
    }
    #[cfg(not(unix))]
    Ok(source.canonicalize()? == target.canonicalize()?)
}

fn read(root: &Path, rel: &Path) -> io::Result<Option<Text>> {
    let path = check_path(root, rel)?;
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let permissions = f.metadata()?.permissions();
    let mut bytes = Vec::new();
    f.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(io::Error::other(format!("File is larger than 16 MiB: {}.", rel.display())));
    }
    Ok(Some(Text { bytes, permissions }))
}

fn guard(bytes: &[u8], path: &Path, number: usize, text: &str) -> io::Result<Range<usize>> {
    let mut start = 0;
    for (i, line) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
        if i + 1 == number {
            let content = line.strip_suffix(b"\n").map_or(line, |s| s.strip_suffix(b"\r").unwrap_or(s));
            if text.as_bytes() == content {
                return Ok(start..start + line.len());
            }
            let shown = String::from_utf8_lossy(&content[..content.len().min(512)]);
            let more = if content.len() > 512 { " (first 512 bytes)" } else { "" };
            return Err(io::Error::other(format!("{}:{number} has {shown:?}{more}. Read the file again.", path.display())));
        }
        start += line.len();
    }
    Err(io::Error::other(format!("{} has no line {number}.", path.display())))
}

fn stopped(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) { Err(io::Error::other("The person stopped the move.")) } else { Ok(()) }
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent().filter(|p| !p.as_os_str().is_empty()).ok_or_else(|| io::Error::other("Missing parent directory."))
}

fn stage(path: &Path, bytes: &[u8], mode: Option<&Permissions>) -> io::Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(parent(path)?)?;
    temp.write_all(bytes)?;
    if let Some(mode) = mode {
        temp.as_file().set_permissions(mode.clone())?;
    }
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(parent(path)?)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

type Hash = [u8; 32];

fn hash(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

fn fingerprint(text: &Option<Text>) -> Option<Hash> {
    text.as_ref().map(|t| hash(&t.bytes))
}

fn unchanged(root: &Path, path: &Path, before: Option<Hash>) -> io::Result<()> {
    if fingerprint(&read(root, path)?) != before {
        return Err(io::Error::other(format!("{} changed. Read the file again.", path.display())));
    }
    Ok(())
}

/// The target is installed first. If it is still the old target, no cut
/// went through. Otherwise cut the source only if both fingerprints agree.
#[derive(Serialize, Deserialize)]
struct Pending {
    source: PathBuf,
    target: PathBuf,
    cut: Range<usize>,
    source_before: Hash,
    source_after: Hash,
    target_before: Option<Hash>,
    target_after: Hash,
}

fn clear(marker: &Path) -> io::Result<()> {
    fs::remove_file(marker)?;
    sync_parent(marker)
}

pub(crate) fn recover(root: &Path, marker: &Path) -> io::Result<()> {
    finish(root, marker, false)
}

fn finish(root: &Path, marker: &Path, installed: bool) -> io::Result<()> {
    let record = match fs::read(marker) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let p: Pending = serde_json::from_slice(&record)?;
    let target = fingerprint(&read(root, &p.target)?);
    if !installed && target == p.target_before {
        if fingerprint(&read(root, &p.source)?) != Some(p.source_before) {
            return Err(io::Error::other(format!(
                "Cannot finish the move: {} changed and {} has its old contents. The move record remains.",
                p.source.display(),
                p.target.display()
            )));
        }
        return clear(marker);
    }
    if target != Some(p.target_after) {
        return Err(io::Error::other(format!("Cannot finish the move: {} changed. The move record remains.", p.target.display())));
    }
    // A process can stop after the target rename but before its directory sync.
    sync_parent(&check_path(root, &p.target)?)?;
    let mut source = read(root, &p.source)?.ok_or_else(|| io::Error::other("The move source is missing. The move record remains."))?;
    let before = hash(&source.bytes);
    if before != p.source_after {
        if before != p.source_before || source.bytes.get(p.cut.clone()).is_none() {
            return Err(io::Error::other(format!("Cannot finish the move: {} changed. The move record remains.", p.source.display())));
        }
        source.bytes.drain(p.cut);
        if hash(&source.bytes) != p.source_after {
            return Err(io::Error::other("The move record does not match the source."));
        }
        let path = check_path(root, &p.source)?;
        let temp = stage(&path, &source.bytes, Some(&source.permissions))?;
        unchanged(root, &p.target, Some(p.target_after))?;
        unchanged(root, &p.source, Some(p.source_before))?;
        temp.persist(&path)?;
    }
    sync_parent(&check_path(root, &p.source)?)?;
    clear(marker)
}

pub(crate) fn run(root: &Path, marker: &Path, m: &Move, stop: &AtomicBool) -> io::Result<String> {
    move_on(root, marker, m, stop, |_| {})
}

/// Member `name`'s worktree, when it has one: Move Lines works only there.
fn tree(data: &Path, name: &str) -> Option<PathBuf> {
    let dir = data.join("worktrees").join(name);
    fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()).then_some(dir)
}

/// Member `name`'s pending move, in collab's data outside the worktree.
fn marker(data: &Path, name: &str) -> PathBuf {
    data.join("moves").join(format!("{name}.json"))
}

static EDITING: Mutex<()> = Mutex::new(());

/// collab's own edits (Move Lines, a Codex member's apply_patch) take
/// this lock, so one cannot land between another's check and its write.
/// Claude Code's Edit and a shell do not take it: the fingerprint check
/// just before each rename is the guard against them. The wait ends when
/// `stop` is set.
pub(crate) fn lock(stop: &AtomicBool) -> io::Result<MutexGuard<'static, ()>> {
    wait(&EDITING, stop)
}

/// `lock`'s wait for `held`, which `stop` ends.
fn wait(held: &'static Mutex<()>, stop: &AtomicBool) -> io::Result<MutexGuard<'static, ()>> {
    loop {
        match held.try_lock() {
            Ok(held) => return Ok(held),
            Err(TryLockError::Poisoned(p)) => return Ok(p.into_inner()),
            Err(TryLockError::WouldBlock) => {
                stopped(stop)?;
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// What collab keeps of a Claude member's Move Lines calls, a few of each
/// at most: a call Claude Code dropped leaves its entry until it falls out.
/// A call that falls out of `asked` or `allowed` is refused, never run;
/// one running stays in `running` until it ends, and its reply is kept
/// on disk (`record`).
struct Calls {
    /// The last number given: each request and each revoke takes the next.
    seq: u64,
    /// Asked: the request id, the call's `tool_use_id`, the mode the hook
    /// saw (rules::hook) and its number.
    asked: Vec<(String, String, Option<String>, u64)>,
    /// Revoked: the member and the number of its last revoke. A request
    /// from before it is not allowed when its answer comes.
    revoked: Vec<(String, u64)>,
    /// Allowed: the member, the call's `tool_use_id`, its input, and its
    /// stop, which a /stop, a mode change, a turn's end or the process's
    /// end sets.
    allowed: Vec<(String, String, serde_json::Value, Arc<AtomicBool>)>,
    /// Running: the member, the call's `tool_use_id` and its stop.
    running: Vec<(String, String, Arc<AtomicBool>)>,
}

/// A Move Lines call's reply: what moved, or why nothing did.
type Reply = Result<String, String>;

const KEPT_CALLS: usize = 16;

static CALLS: Mutex<Calls> = Mutex::new(Calls { seq: 0, asked: Vec::new(), revoked: Vec::new(), allowed: Vec::new(), running: Vec::new() });

/// Member `name`'s Claude calls run, a JSON line each in the data: one
/// with no reply as it starts, one with its reply as it ends.
fn calls_file(data: &Path, name: &str) -> PathBuf {
    data.join("moves").join(format!("{name}.calls"))
}

#[derive(Serialize, Deserialize)]
struct Ran {
    call: String,
    reply: Option<Reply>,
}

/// What the file says of `call`: nothing, running (None) or its reply.
/// Only a last line with no line end, cut by a crash, is left out; a
/// whole line that does not read is an error.
fn recorded(data: &Path, name: &str, call: &str) -> io::Result<Option<Option<Reply>>> {
    let path = calls_file(data, name);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let whole = text.rfind('\n').map_or("", |end| &text[..=end]);
    let mut found = None;
    for line in whole.lines() {
        let r: Ran = serde_json::from_str(line).map_err(|e| io::Error::other(format!("{} has a damaged line: {e}", path.display())))?;
        if r.call == call {
            found = Some(r.reply);
        }
    }
    Ok(found)
}

/// One record write at a time: each reads the end it writes at.
static RECORDING: Mutex<()> = Mutex::new(());

/// The lines a member's record keeps when it has twice as many: the last
/// calls only, as Claude Code asks again only for a call of its turn.
const KEPT_LINES: usize = 64;

/// Keep `call`'s start (`reply` None) or reply; `stop` ends the wait for
/// the turn to write, and then no line is written. A start is not kept
/// once stopped; a reply is, if its turn comes without a wait.
fn record(data: &Path, name: &str, call: &str, reply: Option<&Reply>, stop: &AtomicBool) -> io::Result<()> {
    let _one = wait(&RECORDING, stop)?;
    if reply.is_none() {
        stopped(stop)?;
    }
    write_record(data, name, call, reply)
}

/// Adds a line for `call`, synced. A last line a crash cut is dropped
/// first: it was never whole, and the start line of its call before it
/// still says the call was running. A record of 2 × KEPT_LINES lines is
/// written again with its last KEPT_LINES and the new one, then renamed
/// over the old.
fn write_record(data: &Path, name: &str, call: &str, reply: Option<&Reply>) -> io::Result<()> {
    use std::io::{Seek, SeekFrom};
    let path = calls_file(data, name);
    path.parent().map_or(Ok(()), fs::create_dir_all)?;
    let new = !path.exists();
    let mut f = fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&path)?;
    // a new file's name is kept before any line counts on it
    if new {
        sync_parent(&path)?;
    }
    let mut text = Vec::new();
    f.read_to_end(&mut text)?;
    let whole = text.iter().rposition(|&c| c == b'\n').map_or(0, |end| end + 1);
    let mut line = serde_json::to_vec(&Ran { call: call.to_owned(), reply: reply.cloned() })?;
    line.push(b'\n');
    let mut ends = text[..whole].iter().enumerate().rev().filter(|(_, c)| **c == b'\n').map(|(at, _)| at);
    // the end of the line before the last KEPT_LINES, once there are 2 × KEPT_LINES
    if let Some(end) = ends.nth(KEPT_LINES).filter(|_| ends.nth(KEPT_LINES - 2).is_some()) {
        drop(f);
        text.truncate(whole);
        text.drain(..=end);
        text.extend_from_slice(&line);
        let next = path.with_extension("calls.next");
        let mut n = fs::File::create(&next)?;
        n.write_all(&text)?;
        n.sync_all()?;
        fs::rename(&next, &path)?;
        return sync_parent(&path);
    }
    if whole < text.len() {
        f.set_len(whole as u64)?;
    }
    f.seek(SeekFrom::Start(whole as u64))?;
    f.write_all(&line)?;
    f.sync_all()
}

fn calls() -> MutexGuard<'static, Calls> {
    CALLS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn keep<T>(list: &mut Vec<T>, item: T) {
    if list.len() == KEPT_CALLS {
        list.remove(0);
    }
    list.push(item);
}

/// Claude Code asks collab about Move Lines call `call` (its
/// `tool_use_id`) with permission request `request_id`; `mode` is the
/// one its hook saw.
pub(crate) fn asked(request_id: &str, call: &str, mode: Option<&str>) {
    let mut c = calls();
    c.seq += 1;
    let seq = c.seq;
    keep(&mut c.asked, (request_id.to_owned(), call.to_owned(), mode.map(str::to_owned), seq));
}

/// The mode the hook saw for permission request `request_id`.
pub(crate) fn hook_mode(request_id: &str) -> Option<String> {
    calls().asked.iter().find(|(r, ..)| r == request_id).and_then(|(_, _, m, _)| m.clone())
}

/// Member `name`'s answer to permission request `request_id`: allowed
/// with `input`, the call may run once with that input; the call's id
/// when it may. A request asked before the member's last revoke is not
/// allowed: its turn was stopped or its mode changed.
pub(crate) fn answered(name: &str, request_id: &str, input: Option<&serde_json::Value>) -> Option<String> {
    let mut c = calls();
    let at = c.asked.iter().position(|(r, ..)| r == request_id)?;
    let (_, call, _, seq) = c.asked.remove(at);
    let revoked = c.revoked.iter().find(|(n, _)| n == name).map_or(0, |(_, s)| *s);
    let input = input.filter(|_| seq > revoked)?;
    keep(&mut c.allowed, (name.to_owned(), call.clone(), input.clone(), Arc::new(AtomicBool::new(false))));
    Some(call)
}

/// Member `name`'s allowance for `call` ends unused: its answer did not
/// reach Claude Code.
pub(crate) fn withdraw(name: &str, call: &str) {
    calls().allowed.retain(|(n, id, ..)| !(n == name && id == call));
}

/// Member `name`'s allowed calls end: a /stop, a mode change, a turn's
/// end, its process's end. One running stops if it waits on the lock; one
/// not begun never runs; a request not answered yet is not allowed.
pub(crate) fn revoke(name: &str) {
    let mut c = calls();
    c.seq += 1;
    let seq = c.seq;
    match c.revoked.iter_mut().find(|(n, _)| n == name) {
        Some((_, s)) => *s = seq,
        None => c.revoked.push((name.to_owned(), seq)),
    }
    c.allowed.retain(|(n, .., stop)| {
        if n == name {
            stop.store(true, Ordering::SeqCst);
        }
        n != name
    });
    for (.., stop) in c.running.iter().filter(|(n, ..)| n == name) {
        stop.store(true, Ordering::SeqCst);
    }
}

/// Claude member `name`'s call `call` with `input` (its `args`): run once
/// if collab allowed it with that input. The same call again, also after
/// a restart, gets the reply it got, or the word that its effect is not
/// known: it was running when collab stopped.
pub(crate) fn call_allowed(data: &Path, name: &str, call: &str, input: &serde_json::Value, args: &str) -> Result<String, String> {
    // In memory only, under `calls()`: the call is running from here on, so a
    // `revoke` sets its stop while it waits for the disk below.
    let (allowed, stop) = {
        let mut c = calls();
        if c.running.iter().any(|(n, id, _)| n == name && id == call) {
            return Err("This call is running already. Read both files before you move again.".into());
        }
        let allowed = c.allowed.iter().position(|(n, id, ..)| n == name && id == call).map(|at| c.allowed.remove(at));
        let allowed = allowed.filter(|(.., given, _)| given == input).map(|(.., stop)| stop);
        let stop = allowed.clone().unwrap_or_default();
        c.running.push((name.to_owned(), call.to_owned(), stop.clone()));
        (allowed.is_some(), stop)
    };
    let said = run_allowed(data, name, call, allowed, args, &stop);
    calls().running.retain(|(n, id, _)| !(n == name && id == call));
    said
}

fn run_allowed(data: &Path, name: &str, call: &str, allowed: bool, args: &str, stop: &AtomicBool) -> Result<String, String> {
    match recorded(data, name, call).map_err(|e| format!("collab cannot read its record of Move Lines calls: {e}. No file changed."))? {
        Some(Some(Ok(said))) => return Ok(format!("This call ran already: {said}")),
        Some(Some(Err(why))) => return Err(format!("This call ran already: {why}")),
        Some(None) => return Err("This call was running when collab stopped: its effect is not known. Read both files before you move again.".into()),
        None => {}
    }
    if !allowed {
        return Err("collab did not allow this call. No file changed.".into());
    }
    record(data, name, call, None, stop).map_err(|e| format!("collab cannot keep a record of this call: {e} No file changed."))?;
    let said = self::call(data, name, args, stop);
    // the start is on disk: without the reply the same call again moves nothing
    let lost = |s: String, e: io::Error| format!("{s} collab did not keep this reply: {e} The same call again does not move.");
    match (record(data, name, call, Some(&said), stop), said) {
        (Ok(()), said) => said,
        (Err(e), Ok(s)) => Ok(lost(s, e)),
        (Err(e), Err(s)) => Err(lost(s, e)),
    }
}

/// Finishes or discards member `name`'s interrupted move before it runs
/// again. A conflict keeps the record and both files: the next move
/// reports it and changes nothing.
pub(crate) fn recover_member(data: &Path, name: &str) -> io::Result<()> {
    let Some(root) = tree(data, name) else { return Ok(()) };
    let _held = lock(&AtomicBool::new(false))?;
    recover(&root, &marker(data, name))
}

/// The `move_lines` call of member `name`, whose permission is checked:
/// its reply, or why no file changed.
pub(crate) fn call(data: &Path, name: &str, args: &str, stop: &AtomicBool) -> Result<String, String> {
    let m: Move = serde_json::from_str(args).map_err(|e| format!("Bad arguments for move_lines: {e}."))?;
    let root = tree(data, name).ok_or("Move Lines works only in your own worktree.")?;
    let marker = marker(data, name);
    let in_data = marker.parent().map_or(Ok(()), fs::create_dir_all);
    let held = in_data.and_then(|()| lock(stop));
    held.and_then(|_held| run(&root, &marker, &m, stop)).map_err(|e| e.to_string())
}

enum Point {
    Checked,
    Staged,
    TargetInstalled,
}

fn move_on(root: &Path, marker: &Path, m: &Move, stop: &AtomicBool, mut at: impl FnMut(Point)) -> io::Result<String> {
    stopped(stop)?;
    recover(root, marker)?;
    let source = read(root, &m.source)?.ok_or_else(|| io::Error::other(format!("No source file: {}.", m.source.display())))?;
    if m.first == 0 || m.last < m.first {
        return Err(io::Error::other("Use a non-empty range of line numbers, starting at one."));
    }
    let first = guard(&source.bytes, &m.source, m.first, &m.first_text)?;
    let last = guard(&source.bytes, &m.source, m.last, &m.last_text)?;
    let cut = first.start..last.end;
    let path = check_path(root, &m.target)?;
    let source_path = check_path(root, &m.source)?;
    let same = source_path == path;
    let target = if same { None } else { read(root, &m.target)? };
    if target.is_some() && aliases(&source_path, &path)? {
        return Err(io::Error::other("Source and target name the same file. Use the same path for both."));
    }
    let bytes = if same { &source.bytes[..] } else { target.as_ref().map_or(&[][..], |t| &t.bytes) };
    if !same && target.is_none() && cut.len() == source.bytes.len() {
        return Err(io::Error::other("To move a whole file to a new path, use git mv or Move to."));
    }
    let insert = match &m.at {
        At::End => bytes.len(),
        At::After { line, text } => guard(bytes, &m.target, *line, text)?.end,
    };
    if same && (cut.start..=cut.end).contains(&insert) {
        return Err(io::Error::other("The insertion point overlaps the move range."));
    }
    let block = &source.bytes[cut.clone()];
    if (insert != 0 && bytes[insert - 1] != b'\n') || (insert != bytes.len() && block.last() != Some(&b'\n')) {
        return Err(io::Error::other("This move needs a new line separator. No file changed."));
    }
    let mut rest = source.bytes.clone();
    rest.drain(cut.clone());
    let (mut output, place) = if same { (rest.clone(), if insert > cut.end { insert - cut.len() } else { insert }) } else { (bytes.to_vec(), insert) };
    let new_first = 1 + output[..place].iter().filter(|&&b| b == b'\n').count();
    let count = m.last - m.first + 1;
    output.splice(place..place, block.iter().copied());
    if output.len() as u64 > MAX_FILE {
        return Err(io::Error::other("The target would be larger than 16 MiB."));
    }
    let mode = if same { Some(&source.permissions) } else { target.as_ref().map(|t| &t.permissions) };
    at(Point::Checked);
    let mut made = make_parents(root, &m.target, File::sync_all)?;
    let temp = stage(&path, &output, mode)?;
    let source_before = hash(&source.bytes);
    let target_before = fingerprint(&target);
    at(Point::Staged);
    stopped(stop)?;
    if same {
        unchanged(root, &m.source, Some(source_before))?;
        stopped(stop)?;
        temp.persist(&path)?;
        sync_parent(&path)?;
    } else {
        let p = Pending {
            source: m.source.clone(),
            target: m.target.clone(),
            cut,
            source_before,
            source_after: hash(&rest),
            target_before,
            target_after: hash(&output),
        };
        unchanged(root, &m.source, Some(source_before))?;
        unchanged(root, &m.target, target_before)?;
        let record = stage(marker, &serde_json::to_vec(&p)?, None)?;
        record.persist_noclobber(marker)?;
        sync_parent(marker)?;
        let ready = unchanged(root, &m.source, Some(source_before)).and_then(|()| unchanged(root, &m.target, target_before)).and_then(|()| stopped(stop));
        if let Err(e) = ready {
            clear(marker)?;
            return Err(e);
        }
        if target.is_some() {
            temp.persist(&path)?;
        } else {
            temp.persist_noclobber(&path)?;
        }
        made.0.clear();
        at(Point::TargetInstalled);
        finish(root, marker, true)?;
    }
    Ok(format!("Moved {count} lines from {} to {}:{}–{}.", m.source.display(), m.target.display(), new_first, new_first + count - 1))
}

#[cfg(test)]
mod tests;
