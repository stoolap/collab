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
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::shell::{Env, Held};
use crate::platform::capture::{self, Capture, Open, Sink, Tail, Written};
use crate::platform::lock_job as lock_wait;
use crate::platform::proc;
use crate::runtime::member::{AgentEvent, JobOutcome, JobResult, JobSource, NativeJob};
use crate::store::Session;

mod status;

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
/// The end of the output a member reads: its last lines, in at most
/// `capture::TAIL` bytes.
const LINES: usize = 40;
/// The most of a command its end names: its first line, cut.
const SHOWN: usize = 200;
/// The files kept of the jobs whose ends a member read: the newest.
const KEPT: usize = 8;

/// Who stopped a job before it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Why {
    /// The member, with stop_job.
    Member,
    /// The person, with the card's Stop.
    Person,
    /// collab closed, restarted or ended the member.
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum End {
    Exited(Option<i32>),
    TimedOut(u64),
    Stopped(Why),
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Completion {
    end: End,
    elapsed_ms: u64,
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn keep_end(kept: &Kept, id: &str, text: &str, end: End, ran: Duration) {
    if let Ok(details) = serde_json::to_string(&Completion { end, elapsed_ms: millis(ran) }) {
        let _ = kept.db.job_done(&kept.session, id, text, end != End::Exited(Some(0)), &details);
    }
}

/// A job's end that the member has not read.
#[derive(Debug)]
pub struct Ended {
    pub id: String,
    pub text: String,
    path: PathBuf,
}

struct Running {
    id: String,
    command: String,
    path: PathBuf,
    /// Its command's start: a moved one's is its foreground start.
    since: Instant,
    pid: u32,
    stop: Arc<Mutex<Option<Why>>>,
    lock_wait: Arc<Mutex<lock_wait::Wait>>,
    /// Its output file, and its end.
    sink: Arc<Mutex<Sink>>,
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
    workers: Mutex<Vec<std::thread::JoinHandle<()>>>,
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
            workers: Mutex::default(),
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

    /// Starts `command` in `dir` with `env`, ended after `limit`.
    /// None starts once `stop` (the turn's /stop) is set
    /// or the member ends. Its id and output file, or why not.
    pub fn start(&self, command: &str, dir: &Path, env: Env<'_>, limit: Duration, stop: &AtomicBool) -> Result<(String, PathBuf), String> {
        let direct = crate::rules::direct_lock(command).and_then(|argv| lock_wait::Wait::launch(&argv[1..], dir, &env.var("PATH")?, |cmd| env.apply(cmd)));
        let merge_errors = direct.is_some();
        let (cmd, wait) = direct.unwrap_or_else(|| {
            let mut cmd = crate::platform::command_shell::merged(command);
            env.apply(&mut cmd);
            (cmd, lock_wait::Wait::default())
        });
        self.start_command(command, dir, limit, stop, (cmd, wait, merge_errors))
    }

    fn start_command(
        &self,
        command: &str,
        dir: &Path,
        limit: Duration,
        stop: &AtomicBool,
        (mut cmd, lock_wait, merge_errors): (std::process::Command, lock_wait::Wait, bool),
    ) -> Result<(String, PathBuf), String> {
        let running = lock(&self.0.running);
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
        let (id, path, file) = new_file(out, Some((store, session)))?;
        store.job_started(session, &id, command, &path.to_string_lossy()).map_err(|e| format!("collab cannot keep the job: {e}"))?;
        let failed = |why: String| {
            let _ = store.call_done(session, &id, &not_started(&id, &why), true);
            why
        };
        let (read, write) = io::pipe().map_err(|e| failed(e.to_string()))?;
        let errors = if merge_errors { Stdio::from(write.try_clone().map_err(|e| failed(e.to_string()))?) } else { Stdio::null() };
        cmd.current_dir(dir).stdin(Stdio::null()).stdout(Stdio::from(write)).stderr(errors);
        let mut child = proc::spawn_tied(&mut cmd).map_err(|e| failed(e.to_string()))?;
        // its write end closes here: the pipe ends with the group
        drop(cmd);
        let pid = child.id();
        let started = proc::started_at(pid).unwrap_or(0);
        if let Err(e) = store.call_group(session, &id, i64::from(pid), started) {
            let _ = proc::kill_groups(&[pid], false);
            let _ = child.wait();
            proc::ended(pid);
            return Err(failed(format!("collab cannot keep its process group: {e}")));
        }
        let capture = match Capture::into(read, Sink::File(Written::new(file, path.clone(), FILE_MAX))) {
            Ok(capture) => capture,
            Err(e) => {
                let _ = proc::kill_groups(&[pid], false);
                let _ = child.wait();
                proc::ended(pid);
                return Err(failed(format!("collab cannot read its output: {e}")));
            }
        };
        drop(kept);
        match self.watch(running, &id, command, &path, child, capture, Instant::now(), limit, lock_wait) {
            Ok(()) => Ok((id, path)),
            Err(why) => {
                let kept = lock(&self.0.store);
                let _ = kept.db.call_done(&kept.session, &id, &not_started(&id, &why), true);
                Err(why)
            }
        }
    }

    /// Opens the file a foreground command's output moves to: a new job's,
    /// which `adopt` takes. Its reader opens it, so it reads no store: an
    /// id an old job kept fails the move's transaction.
    pub(crate) fn open(&self) -> Open {
        let inner = self.0.clone();
        Box::new(move || {
            let out = inner.dir.as_ref().ok_or_else(|| io::Error::other("collab has no scratch directory for the output"))?;
            let (_, path, file) = new_file(out, None).map_err(io::Error::other)?;
            Ok(Written::new(file, path, FILE_MAX))
        })
    }

    /// Makes `held`, the command of call `call` that runs since `since`, a
    /// job ended `limit` after `since`: the call kept done with `moved`'s
    /// text, in one transaction with the job. It counts to no limit of
    /// jobs: it is no new work. None is made once `stop` (the turn's /stop)
    /// is set or the member ends. Its id and output file; or why not, with
    /// the command, which the caller ends.
    pub fn adopt(
        &self,
        call: &str,
        command: &str,
        held: Held,
        since: Instant,
        limit: Duration,
        stop: &AtomicBool,
    ) -> Result<(String, PathBuf), (String, Held)> {
        let running = lock(&self.0.running);
        if self.0.closed.load(Ordering::SeqCst) {
            return Err(("collab is ending this member".into(), held));
        }
        if stop.load(Ordering::SeqCst) {
            return Err(("the person stopped the turn".into(), held));
        }
        // the file first, then the rows, then the reader's target: a
        // failure before the last leaves the call's output as it was
        let path = match held.capture.prepare() {
            Ok(path) => path,
            Err(e) => return Err((format!("collab cannot write its output to a file: {e}"), held)),
        };
        let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let pid = held.child.id();
        let started = proc::started_at(pid).unwrap_or(0);
        {
            let kept = lock(&self.0.store);
            let output = path.to_string_lossy();
            if let Err(e) = kept.db.job_adopted(&kept.session, call, &id, command, &output, i64::from(pid), started, &moved(&id, &path)) {
                return Err((format!("collab cannot keep the job: {e}"), held));
            }
        }
        held.capture.hand();
        let Held { child, capture } = held;
        if let Err(why) = self.watch(running, &id, command, &path, child, capture, since, limit, lock_wait::Wait::default()) {
            // the call says the job runs: its end says why it does not
            let text = not_started(&id, &why);
            let kept = lock(&self.0.store);
            let _ = kept.db.call_done(&kept.session, &id, &text, true);
            drop(kept);
            lock(&self.0.inbox).push(Ended { id: id.clone(), text, path: path.clone() });
            let _ = self.0.tx.send((self.0.ix, AgentEvent::JobEnded));
        }
        Ok((id, path))
    }

    /// Lists job `id` with the jobs `running` and watches it on a thread of
    /// its own; why not, its group ended.
    #[allow(clippy::too_many_arguments)]
    fn watch(
        &self,
        mut running: MutexGuard<'_, Vec<Running>>,
        id: &str,
        command: &str,
        path: &Path,
        mut child: Child,
        capture: Capture,
        since: Instant,
        limit: Duration,
        lock_wait: lock_wait::Wait,
    ) -> Result<(), String> {
        let pid = child.id();
        let lock_wait = Arc::new(Mutex::new(lock_wait));
        let job = Running {
            id: id.to_owned(),
            command: command.to_owned(),
            path: path.to_owned(),
            since,
            pid,
            stop: Arc::default(),
            lock_wait: lock_wait.clone(),
            sink: capture.sink(),
        };
        let stop = job.stop.clone();
        let inner = self.0.clone();
        let watched = id.to_owned();
        let (send, start) = mpsc::channel();
        let worker = match crate::platform::log::spawn(std::thread::Builder::new().name(format!("job-{id}")), move || {
            if let Ok((child, capture)) = start.recv() {
                watch(&inner, &watched, child, since, limit, (&stop, &lock_wait), capture);
            }
        }) {
            Ok(worker) => worker,
            Err(e) => {
                finish_child(&mut child, capture);
                return Err(format!("collab cannot watch it: {e}"));
            }
        };
        if let Err(mpsc::SendError((mut child, capture))) = send.send((child, capture)) {
            finish_child(&mut child, capture);
            let _ = worker.join();
            return Err("collab's job watcher ended before taking the child".into());
        }
        running.push(job);
        let _ = self.0.tx.send((self.0.ix, AgentEvent::NativeJobs(listed(&running))));
        let mut workers = lock(&self.0.workers);
        workers.retain(|worker| !worker.is_finished());
        workers.push(worker);
        Ok(())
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
        // each end is read before the store is locked: no sink is held
        // while it writes
        let ends: Vec<_> = running
            .iter()
            .map(|job| {
                lock(&job.stop).get_or_insert(Why::Closed);
                let ran = job.since.elapsed();
                (ended(job, End::Stopped(Why::Closed), ran, None).0, ran)
            })
            .collect();
        let kept = lock(&self.0.store);
        for (job, (text, ran)) in running.iter().zip(&ends) {
            keep_end(&kept, &job.id, text, End::Stopped(Why::Closed), *ran);
        }
        drop(kept);
        let pids: Vec<u32> = running.iter().map(|r| r.pid).collect();
        let _ = proc::kill_groups(&pids, false);
    }

    /// The member has stopped admitting jobs. Wait for their child and pipe cleanup.
    pub(super) fn join(&self) -> bool {
        let workers = std::mem::take(&mut *lock(&self.0.workers));
        let mut joined = true;
        for worker in workers {
            joined &= worker.join().is_ok();
        }
        joined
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

/// What a turn sends and the ends it takes: `text` with the ends that
/// wait after it, so none needs a turn of its own; for a wake for the
/// ends (`wake`) those alone. None: a wake finds none left, as a turn
/// took them.
pub fn with_ends(live: &super::run::Live, text: Option<String>, wake: bool) -> Option<(Option<String>, Vec<Ended>)> {
    // a /compact has no text: they wait for the next turn
    let ended = if wake || text.is_some() { waiting(live) } else { Vec::new() };
    let text = match text {
        _ if wake && ended.is_empty() => return None,
        _ if wake => Some(message(&ended)),
        Some(text) if !ended.is_empty() => Some(format!("{text}\n\n{}", message(&ended))),
        text => text,
    };
    Some((text, ended))
}

/// The ids of `ended`, as `items_add_told` takes them.
pub fn ids(ended: &[Ended]) -> Vec<&str> {
    ended.iter().map(|e| e.id.as_str()).collect()
}

fn not_started(id: &str, why: &str) -> String {
    format!("[collab] Background job {id} did not start: {why}")
}

fn listed(running: &[Running]) -> Vec<NativeJob> {
    running
        .iter()
        .map(|r| {
            let lock = crate::rules::direct_lock(&r.command).map(|argv| lock_wait::LockWait::new(&argv[2], r.lock_wait.clone()));
            let source = JobSource { command: r.command.clone(), path: r.path.clone(), session: r.pid, lock };
            NativeJob { id: r.id.clone(), label: first_line(&r.command, SHOWN), source }
        })
        .collect()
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

/// A new job id with no file in `out`, and no call of the session in
/// `store`, if given: its file, made.
fn new_file(out: &Path, store: Option<(&Session, &str)>) -> Result<(String, PathBuf, std::fs::File), String> {
    loop {
        let id = new_id();
        match store.map(|(store, session)| store.call_of(session, &id)) {
            None | Some(Ok(None)) => {}
            Some(Ok(Some(_))) => continue,
            Some(Err(e)) => return Err(format!("collab cannot read its calls: {e}")),
        }
        let path = out.join(format!("{id}.log"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((id, path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("collab cannot make the output file {}: {e}", path.display())),
        }
    }
}

/// What a call reads of a command that runs as job `id`, its output in
/// `path`: as Claude Code says it, so the screen reads the job's file.
pub fn running(id: &str, path: &Path) -> String {
    format!("Command running in background with ID: {id}. Output is being written to: {}", path.display())
}

/// What a call reads of its command that a Steer message moved to job
/// `id`.
pub fn moved(id: &str, path: &Path) -> String {
    format!("{}. collab moved this command to the background because the person sent you a message.", running(id, path))
}

fn finish_child(child: &mut Child, capture: Capture) {
    let pid = child.id();
    let _ = proc::kill_group(pid);
    let _ = child.wait();
    proc::ended(pid);
    // Give the pipe time to drain. On Unix a detached process may keep it
    // open, so finish cuts the read. On Windows the job owns the pipe writers.
    let deadline = Instant::now() + Duration::from_secs(1);
    while !capture.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = capture.finish();
}

/// Waits for job `id`'s end, its time from `start` or a stop; ends its
/// group, and keeps and tells its end.
fn watch(
    inner: &Arc<Inner>,
    id: &str,
    mut child: Child,
    start: Instant,
    limit: Duration,
    (stop, lock_wait): (&Mutex<Option<Why>>, &Mutex<lock_wait::Wait>),
    capture: Capture,
) {
    let end = loop {
        match child.try_wait() {
            Ok(Some(status)) => break End::Exited(status.code()),
            Err(_) => break End::Exited(None),
            Ok(None) => {}
        }
        if let Some(why) = *lock(stop) {
            break End::Stopped(why);
        }
        let now = Instant::now();
        let (waiting, ready) = lock(lock_wait).sample(now);
        if !waiting && now.duration_since(ready.map_or(start, |(ready, _)| ready)) >= limit {
            break End::TimedOut(u64::try_from(limit.as_millis()).unwrap_or(u64::MAX));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // stop_all ends the group after it sets the stop: a signal seen
    // first is that stop
    let end = match (end, *lock(stop)) {
        (End::Exited(None), Some(why)) => End::Stopped(why),
        (end, _) => end,
    };
    let timeout_at = match end {
        End::TimedOut(_) => Some(Instant::now()),
        _ => None,
    };
    finish_child(&mut child, capture);
    let mut running = lock(&inner.running);
    let Some(at) = running.iter().position(|r| r.id == id) else { return };
    let job = running.remove(at);
    // stop_all kept its end: the member is ending
    if end == End::Stopped(Why::Closed) {
        let _ = inner.tx.send((inner.ix, AgentEvent::JobFinished { id: id.to_owned(), result: JobResult::Stopped, jobs: listed(&running) }));
        return;
    }
    let ran = start.elapsed();
    let (text, log) = ended(&job, end, ran, timeout_at);
    let is_error = end != End::Exited(Some(0));
    let result = if matches!(end, End::Stopped(_)) {
        JobResult::Stopped
    } else {
        let outcome = if is_error { JobOutcome::Failed } else { JobOutcome::Passed };
        let exit_code = if let End::Exited(code) = end { code } else { None };
        JobResult::Finished { outcome, exit_code, log }
    };
    let event = AgentEvent::JobFinished { id: id.to_owned(), result, jobs: listed(&running) };
    let _ = inner.tx.send((inner.ix, event));
    // one the store cannot keep done is still read: its row is told from
    // started, and a restart before that says its end is unknown
    keep_end(&lock(&inner.store), id, &text, end, ran);
    drop(running);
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

/// What the member reads of `job`'s end, told if its file stopped short.
fn ended(job: &Running, end: End, ran: Duration, timeout_at: Option<Instant>) -> (String, String) {
    let timing = timeout_at.and_then(|at| lock(&job.lock_wait).times_at(at));
    let sink = capture::lock(&job.sink);
    let (mut text, log) = said(&job.id, &job.command, &job.path, end, ran, timing, sink.tail());
    if let Some(why) = sink.failed() {
        text.push_str(&format!("\n[The file misses the output after this error: {why}. The lines above are the command's last.]"));
    }
    (text, log)
}

/// What the member reads of job `id`'s end.
fn said(id: &str, command: &str, path: &Path, end: End, ran: Duration, timing: Option<(Duration, Duration)>, tail: &Tail) -> (String, String) {
    let ran = took(ran);
    let how = match end {
        End::Exited(Some(c)) => format!("ended with exit code {c} after {ran}."),
        End::Exited(None) => format!("ended by a signal after {ran}."),
        End::TimedOut(_) if let Some((waited, worked)) = timing => {
            format!("timed out. Lock wait: {}. Run time: {}. Increase timeout_ms.", took(waited), took(worked))
        }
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
        return (text, String::new());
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
    (text, shown.into_owned())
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
