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

//! A native member's background jobs: a command run in a group of its own
//! (`proc`), as a foreground one, but the call returns at once with the
//! job's id and output file. The job is kept in `calls` (tool `job`) as it
//! starts, with its command and file, and kept done with what the member
//! reads as it ends; that end waits in the inbox until a turn takes it,
//! and the turn keeps it taken (`told`) with its items. collab starts
//! that turn: `AgentEvent::JobEnded` tells the screen.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::platform::proc;
use crate::runtime::agents::AgentEvent;
use crate::store::Session;

/// The most jobs a member runs at once: a test run, a CI watch and two
/// servers.
pub const MOST: usize = 4;
/// A job's time when the call gives none, and the most it may ask: the
/// limits of Claude Code's own background shells.
pub const TIME: u64 = 1_800_000;
pub const TIME_MAX: u64 = 7_200_000;
/// The most a job's output file holds; past it the output is counted,
/// and the last bytes still come from the command's real end.
const FILE_MAX: u64 = 64 << 20;
/// The end of the output a member reads: its last lines, in at most this
/// many bytes.
const TAIL: usize = 4 << 10;
const LINES: usize = 40;
/// The most of a command its end names: its first line, cut.
const SHOWN: usize = 200;
/// The files kept of the jobs whose ends a member read: the newest.
const KEPT: usize = 8;

/// Who stopped a job before it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The member, with stop_job.
    Member,
    /// The person, with the card's Stop.
    Person,
    /// collab closed, restarted or ended the member.
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Exited(Option<i32>),
    TimedOut(u64),
    Stopped(Why),
}

/// A job's end that the member has not read.
#[derive(Debug)]
pub struct Ended {
    pub id: String,
    pub text: String,
    path: PathBuf,
}

/// The last bytes of a job's output, and how many it wrote in all.
#[derive(Default)]
struct Tail {
    last: VecDeque<u8>,
    total: u64,
}

struct Running {
    id: String,
    command: String,
    path: PathBuf,
    since: Instant,
    pid: u32,
    stop: Arc<Mutex<Option<Why>>>,
    tail: Arc<Mutex<Tail>>,
}

/// The jobs' rows: their connection, and the session that keeps them, the
/// member's (a compaction that rotates it moves them, `Jobs::moving`).
struct Kept {
    db: Session,
    session: String,
}

struct Inner {
    ix: usize,
    tx: Sender<(usize, AgentEvent)>,
    /// Where the output files go; none: no job can start.
    dir: Option<PathBuf>,
    store: Mutex<Kept>,
    running: Mutex<Vec<Running>>,
    /// The member is ending (`stop_all`): no job starts. Set and read
    /// under `running`'s lock.
    closed: AtomicBool,
    inbox: Mutex<Vec<Ended>>,
    /// The files of jobs whose ends were read, oldest first.
    read: Mutex<VecDeque<PathBuf>>,
}

/// A member's background jobs; its clones share them.
#[derive(Clone)]
pub struct Jobs(Arc<Inner>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Jobs {
    /// The jobs of member `ix`, which tells the screen on `tx`; `store` is
    /// a connection of their own, `session` the member's, `dir` where
    /// their files go.
    pub fn new(ix: usize, tx: Sender<(usize, AgentEvent)>, store: Session, session: &str, dir: Option<PathBuf>) -> Self {
        Self(Arc::new(Inner {
            ix,
            tx,
            dir,
            store: Mutex::new(Kept { db: store, session: session.to_owned() }),
            running: Mutex::default(),
            closed: AtomicBool::new(false),
            inbox: Mutex::default(),
            read: Mutex::default(),
        }))
    }

    /// The jobs' directory of member `name`: `jobs` in its scratch.
    pub fn dir(data: &Path, name: &str) -> Option<PathBuf> {
        let root = crate::platform::scratch::root(data).ok()?;
        let dir = crate::platform::scratch::member_dir(&root, name).ok()?.join("jobs");
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    }

    /// Takes in the ends of the session's jobs that its conversation has
    /// not read, as a start after a restart finds them, and removes the
    /// files of the others but the newest few. True if any end waits.
    pub fn load(&self) -> bool {
        let untold = {
            let kept = lock(&self.0.store);
            kept.db.jobs_untold(&kept.session).unwrap_or_default()
        };
        let mut inbox = lock(&self.0.inbox);
        for (id, text) in untold {
            if inbox.iter().all(|e| e.id != id) {
                let path = self.0.dir.as_ref().map(|d| d.join(format!("{id}.log"))).unwrap_or_default();
                inbox.push(Ended { id, text, path });
            }
        }
        let waiting: Vec<PathBuf> = inbox.iter().map(|e| e.path.clone()).collect();
        drop(inbox);
        if let Some(dir) = &self.0.dir {
            // the files left count to the few kept, as those read here
            *lock(&self.0.read) = prune(dir, &waiting).into();
        }
        !waiting.is_empty()
    }

    /// Moves the jobs to session `to` as `rotate`, a transaction that
    /// moves their rows, keeps it: no job's end is kept between the two.
    pub fn moving<T, E>(&self, to: &str, rotate: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let mut kept = lock(&self.0.store);
        let rotated = rotate();
        if rotated.is_ok() {
            to.clone_into(&mut kept.session);
        }
        rotated
    }

    /// Starts `command` in `dir`, ended after `limit`; `target` its
    /// CARGO_TARGET_DIR. None starts once `stop` (the turn's /stop) is set
    /// or the member ends. Its id and output file, or why not.
    pub fn start(&self, command: &str, dir: &Path, target: Option<&Path>, limit: Duration, stop: &AtomicBool) -> Result<(String, PathBuf), String> {
        let mut running = lock(&self.0.running);
        if self.0.closed.load(Ordering::SeqCst) {
            return Err("collab is ending this member, so the job did not start.".into());
        }
        if stop.load(Ordering::SeqCst) {
            return Err("the person stopped the turn, so the job did not start.".into());
        }
        if running.len() >= MOST {
            return Err(format!("{MOST} background jobs run already. Stop one with stop_job, or wait for one to end."));
        }
        let out = self.0.dir.as_ref().ok_or("collab has no scratch directory for the job's output.")?;
        let kept = lock(&self.0.store);
        let (store, session) = (&kept.db, kept.session.as_str());
        let id = loop {
            let id = new_id();
            if running.iter().any(|r| r.id == id) || out.join(format!("{id}.log")).exists() {
                continue;
            }
            match store.call_of(session, &id) {
                Ok(None) => break id,
                Ok(Some(_)) => {}
                Err(e) => return Err(format!("collab cannot read its calls: {e}")),
            }
        };
        let path = out.join(format!("{id}.log"));
        let file = std::fs::File::create(&path).map_err(|e| format!("collab cannot make the output file {}: {e}", path.display()))?;
        store.job_started(session, &id, command, &path.to_string_lossy()).map_err(|e| format!("collab cannot keep the job: {e}"))?;
        let failed = |why: String| {
            let _ = store.call_done(session, &id, &not_started(&id, &why), true);
            why
        };
        let (read, write) = io::pipe().map_err(|e| failed(e.to_string()))?;
        let mut cmd = crate::platform::command_shell::merged(command);
        cmd.current_dir(dir).stdin(Stdio::null()).stdout(Stdio::from(write)).stderr(Stdio::null());
        if let Some(target) = target {
            cmd.env(crate::harness::TARGET_VAR, target);
        }
        let mut child = proc::spawn_tied(&mut cmd).map_err(|e| failed(e.to_string()))?;
        // its write end closes here: the pipe ends with the group
        drop(cmd);
        let pid = child.id();
        let started = super::group::started_at(pid).unwrap_or(0);
        if let Err(e) = store.call_group(session, &id, i64::from(pid), started) {
            let _ = proc::kill_groups(&[pid], false);
            let _ = child.wait();
            proc::ended(pid);
            return Err(failed(format!("collab cannot keep its process group: {e}")));
        }
        drop(kept);
        let job =
            Running { id: id.clone(), command: command.to_owned(), path: path.clone(), since: Instant::now(), pid, stop: Arc::default(), tail: Arc::default() };
        let (stop, tail) = (job.stop.clone(), job.tail.clone());
        running.push(job);
        let list = listed(&running);
        drop(running);
        let _ = self.0.tx.send((self.0.ix, AgentEvent::Jobs(list)));
        let inner = self.0.clone();
        let copier = std::thread::spawn(move || copy(read, file, &tail));
        let name = format!("job-{id}");
        let watched = id.clone();
        let spawned = std::thread::Builder::new().name(name).spawn(move || watch(&inner, &watched, child, limit, &stop, copier));
        if let Err(e) = spawned {
            // the thread holds the child: none, the group is ended here
            let _ = proc::kill_groups(&[pid], false);
            proc::ended(pid);
            lock(&self.0.running).retain(|r| r.id != id);
            let why = format!("collab cannot watch it: {e}");
            let kept = lock(&self.0.store);
            let _ = kept.db.call_done(&kept.session, &id, &not_started(&id, &why), true);
            return Err(why);
        }
        Ok((id, path))
    }

    /// Stops job `id`, `why` names who; why not if no such job runs.
    pub fn stop(&self, id: &str, why: Why) -> Result<(), String> {
        let running = lock(&self.0.running);
        let job = running.iter().find(|r| r.id == id).ok_or_else(|| format!("no background job {id} runs."))?;
        lock(&job.stop).get_or_insert(why);
        Ok(())
    }

    /// Stops every job as the member ends: each is kept done first, with
    /// what the member reads after the restart, then its group is ended.
    /// No job starts after it.
    pub fn stop_all(&self) {
        let running = lock(&self.0.running);
        self.0.closed.store(true, Ordering::SeqCst);
        if running.is_empty() {
            return;
        }
        let kept = lock(&self.0.store);
        for job in running.iter() {
            lock(&job.stop).get_or_insert(Why::Closed);
            let text = said(&job.id, &job.command, &job.path, End::Stopped(Why::Closed), job.since.elapsed(), &lock(&job.tail));
            let _ = kept.db.call_done(&kept.session, &job.id, &text, true);
        }
        drop(kept);
        let pids: Vec<u32> = running.iter().map(|r| r.pid).collect();
        let _ = proc::kill_groups(&pids, false);
    }

    /// The ends no turn has read, taken: the turn keeps them told.
    pub fn take(&self) -> Vec<Ended> {
        std::mem::take(&mut *lock(&self.0.inbox))
    }

    /// Ends a turn took and could not keep: they wait again, first.
    fn put_back(&self, mut ended: Vec<Ended>) {
        let mut inbox = lock(&self.0.inbox);
        ended.append(&mut inbox);
        *inbox = ended;
    }

    /// Ends a turn took: those its conversation kept are read, the others
    /// wait again. One the store cannot say is read: a restart's start
    /// finds it if it was not.
    pub fn settle(&self, ended: Vec<Ended>) {
        if ended.is_empty() {
            return;
        }
        let kept = lock(&self.0.store);
        let (read, back): (Vec<_>, Vec<_>) = ended.into_iter().partition(|e| kept.db.job_is_told(&kept.session, &e.id).unwrap_or(true));
        drop(kept);
        if !back.is_empty() {
            self.put_back(back);
        }
        self.read(read);
    }

    /// Ends kept read: their files count to the few kept.
    fn read(&self, ended: Vec<Ended>) {
        let mut read = lock(&self.0.read);
        read.extend(ended.into_iter().map(|e| e.path));
        while read.len() > KEPT {
            if let Some(old) = read.pop_front() {
                let _ = std::fs::remove_file(old);
            }
        }
    }
}

/// The ends waiting for the member of `live`, taken for its turn.
pub fn waiting(live: &super::run::Live) -> Vec<Ended> {
    live.jobs.get().map(Jobs::take).unwrap_or_default()
}

/// `ended`, which a turn took, settled (`Jobs::settle`).
pub fn settle(live: &super::run::Live, ended: Vec<Ended>) {
    if let Some(jobs) = live.jobs.get() {
        jobs.settle(ended);
    }
}

/// What a turn adds of `ended` to its conversation: one user message.
pub fn message(ended: &[Ended]) -> String {
    ended.iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n\n")
}

/// The ids of `ended`, as `items_add_told` takes them.
pub fn ids(ended: &[Ended]) -> Vec<&str> {
    ended.iter().map(|e| e.id.as_str()).collect()
}

fn not_started(id: &str, why: &str) -> String {
    format!("[collab] Background job {id} did not start: {why}")
}

/// The jobs as the screen lists them: each its id and command's first
/// line.
fn listed(running: &[Running]) -> Vec<(String, String)> {
    running.iter().map(|r| (r.id.clone(), first_line(&r.command, SHOWN))).collect()
}

fn first_line(s: &str, most: usize) -> String {
    let line = s.trim().lines().next().unwrap_or_default();
    match line.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

/// A short id no other job of the session has: `b` and six hex digits.
fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    format!("b{:06x}", h.finish() & 0xff_ffff)
}

/// Copies the output to `file` up to its limit and keeps its last bytes,
/// until no process holds the pipe.
fn copy(mut read: io::PipeReader, mut file: std::fs::File, tail: &Mutex<Tail>) {
    let mut buf = vec![0u8; 64 << 10];
    let mut written = 0u64;
    loop {
        let n = match read.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let room = usize::try_from(FILE_MAX.saturating_sub(written)).unwrap_or(usize::MAX).min(n);
        if room > 0 && file.write_all(&buf[..room]).is_ok() {
            written += room as u64;
        }
        let mut t = lock(tail);
        t.total += n as u64;
        let bytes = &buf[n.saturating_sub(TAIL)..n];
        let over = (t.last.len() + bytes.len()).saturating_sub(TAIL);
        t.last.drain(..over);
        t.last.extend(bytes);
    }
}

/// Waits for job `id`'s end, its time or a stop; ends its group, and
/// keeps and tells its end.
fn watch(inner: &Arc<Inner>, id: &str, mut child: Child, limit: Duration, stop: &Mutex<Option<Why>>, copier: std::thread::JoinHandle<()>) {
    let start = Instant::now();
    let end = loop {
        match child.try_wait() {
            Ok(Some(status)) => break End::Exited(status.code()),
            Err(_) => break End::Exited(None),
            Ok(None) => {}
        }
        if let Some(why) = *lock(stop) {
            break End::Stopped(why);
        }
        if start.elapsed() >= limit {
            break End::TimedOut(u64::try_from(limit.as_millis()).unwrap_or(u64::MAX));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let pid = child.id();
    let _ = proc::kill_groups(&[pid], false);
    let _ = child.wait();
    proc::ended(pid);
    // the pipe closes with the group; a process that left the group may
    // hold it: then the output so far
    let deadline = Instant::now() + Duration::from_secs(1);
    while !copier.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut running = lock(&inner.running);
    let Some(at) = running.iter().position(|r| r.id == id) else { return };
    let job = running.remove(at);
    let list = listed(&running);
    drop(running);
    let _ = inner.tx.send((inner.ix, AgentEvent::Jobs(list)));
    // stop_all kept its end: the member is ending
    if end == End::Stopped(Why::Closed) {
        return;
    }
    let text = said(id, &job.command, &job.path, end, start.elapsed(), &lock(&job.tail));
    let is_error = end != End::Exited(Some(0));
    // one the store cannot keep done is still read: its row is told from
    // started, and a restart before that says its end is unknown
    {
        let kept = lock(&inner.store);
        let _ = kept.db.call_done(&kept.session, id, &text, is_error);
    }
    lock(&inner.inbox).push(Ended { id: id.to_owned(), text, path: job.path });
    let _ = inner.tx.send((inner.ix, AgentEvent::JobEnded));
}

fn took(d: Duration) -> String {
    let s = d.as_secs();
    match (s / 3600, s / 60 % 60, s % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m{s:02}s"),
        (h, m, _) => format!("{h}h{m:02}m"),
    }
}

/// What the member reads of job `id`'s end.
fn said(id: &str, command: &str, path: &Path, end: End, ran: Duration, tail: &Tail) -> String {
    let ran = took(ran);
    let how = match end {
        End::Exited(Some(c)) => format!("ended with exit code {c} after {ran}."),
        End::Exited(None) => format!("ended by a signal after {ran}."),
        End::TimedOut(ms) => {
            format!("was stopped after {}: it reached its time limit. Give a larger timeout_ms to run it longer.", took(Duration::from_millis(ms)))
        }
        End::Stopped(Why::Member) => format!("was stopped after {ran}: you stopped it with stop_job."),
        End::Stopped(Why::Person) => format!("was stopped after {ran}: the person stopped it."),
        End::Stopped(Why::Closed) => format!("was stopped after {ran}: collab closed or restarted while it ran. Run it again if you still need it."),
    };
    let mut text = format!("[collab] Background job {id} (`{}`) {how}", first_line(command, SHOWN));
    let last: Vec<u8> = tail.last.iter().copied().collect();
    let shown = String::from_utf8_lossy(&last);
    let lines: Vec<&str> = shown.trim_end().lines().collect();
    if lines.is_empty() {
        text.push_str(&format!(" It wrote no output to {}.", path.display()));
        return text;
    }
    text.push_str(&format!(" The last lines of {}:\n", path.display()));
    let from = lines.len().saturating_sub(LINES);
    // a line whose start the last bytes lost shows its end, marked cut
    if from == 0 && tail.total > last.len() as u64 {
        text.push('…');
    }
    text.push_str(&lines[from..].join("\n"));
    if tail.total > FILE_MAX {
        text.push_str(&format!("\n[The file stopped at {} MB; these lines are the command's last.]", FILE_MAX >> 20));
    }
    text
}

/// Removes the files in `dir` but `keep` and the newest `KEPT` others:
/// those, oldest first.
fn prune(dir: &Path, keep: &[PathBuf]) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "log") && !keep.contains(p))
        .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
        .collect();
    files.sort();
    let old = files.len().saturating_sub(KEPT);
    for (_, p) in files.drain(..old) {
        let _ = std::fs::remove_file(p);
    }
    files.into_iter().map(|(_, p)| p).collect()
}

#[cfg(all(test, unix))]
mod tests;
