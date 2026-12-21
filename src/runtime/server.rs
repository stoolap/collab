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

//! The main process: owns the database, listens on the unix socket, and
//! serves each member's MCP connection on its own thread.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;
use stoolap::Database;

use crate::platform::paths::Paths;
use crate::runtime::hub::{self, About, Hub, Role, Woke};
use crate::runtime::ipc::{self, Listener, Stream};
use crate::runtime::mcp;
use crate::store::{self, Msg, Refusal, SYSTEM, Session};
#[cfg(windows)]
use interprocess::{TryClone, local_socket::prelude::*};

mod builds;
mod checks;
mod merge;
mod news;
pub(crate) mod pr_flow;
pub(crate) mod project_check;
mod review;
mod task_waits;
mod tools;

use checks::*;
use merge::*;
use news::*;
use review::*;
use tools::*;

const PR_MAIN_FLOW: &str = "This project merges through pull requests. Push your task branch, open a PR into main, and call done with its PR number.";

pub use checks::{finish_rebases, resume_checks};
pub(crate) use merge::git;
pub use merge::{MERGE_TIME, MergeNews, Merged, Merges, merge, merge_on_ready, slow, stopped};
pub use news::read_for;
pub use review::{IN_PLAN_MODE, PLAN_WAITS, give_back, hand_over_reviews, plan, review, review_plan};
pub(crate) use review::{done_note, parts_finished, review_user};
pub(crate) use task_waits::{person_task_wait, recover_task_waits, task_wait_closed, wait_answered};

/// About the most message text one read returns; more is a catch-up.
const READ_BYTES: usize = 16 * 1024;
/// The most messages one read returns whole; more is a catch-up.
const READ_LIMIT: i64 = 200;
/// The most latest messages a catch-up shows whole.
const CATCH_UP_LATEST: usize = 30;
/// The most a catch-up's earlier lines take, ~8k tokens: past
/// it the oldest are left to `read` before=N and `query`.
const CATCH_UP_BYTES: usize = 32 * 1024;
/// The longest message a catch-up shows whole, in bytes.
const CATCH_UP_WHOLE: usize = READ_BYTES / 2;
/// Where a catch-up cuts an earlier message, in chars.
const CATCH_UP_LINE: usize = 200;
/// The longest a member's post to others comes whole in a read; a longer
/// one comes cut to its start (`aside`).
const ASIDE_BYTES: usize = 500;
/// The most messages one `read before=N` returns.
const PAGE: i64 = 50;
const HELLO: &[u8] = b"collab-hello ";
/// The first line of a command from the shell: "collab-cli NAME CMD [ARG]".
pub const CLI: &[u8] = b"collab-cli ";
/// The messages `collab read` shows unless told how many.
const READ_DEFAULT: i64 = 20;
/// The most bytes in an incoming IPC line, including its newline.
const FRAME_MAX: usize = 4 << 20;
const FRAME_TOO_LONG: &str = "The request exceeds 4 MiB. Send a shorter request.";

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Owns the listener, scheduler and database close.
pub struct Server {
    hub: Arc<Hub>,
    db: Database,
    pub(crate) log: crate::platform::log::Target,
    socket: std::path::PathBuf,
    accept: thread::JoinHandle<io::Result<()>>,
    due: thread::JoinHandle<()>,
    pr_poll: Option<thread::JoinHandle<()>>,
    #[cfg(unix)]
    accept_wake: Option<Stream>,
    #[cfg(windows)]
    accept_wake: Option<ipc::AcceptWake>,
    _owner: Arc<ProjectOwner>,
}

impl Server {
    pub fn join(self) -> io::Result<()> {
        self.accept.join().map_err(|_| other("listener panicked"))?
    }

    /// Stops server work. In-process DB users outside the server must
    /// also stop before the owner calls `close`.
    pub fn stop(&mut self) -> io::Result<()> {
        self.hub.stop_work();
        // The private endpoint works even if the public socket was removed.
        #[cfg(unix)]
        drop(self.accept_wake.take());
        #[cfg(windows)]
        if self.accept_wake.is_none() && !self.accept.is_finished() {
            match ipc::wake_accept(&self.socket) {
                Ok(wake) => self.accept_wake = Some(wake),
                Err(e) if !self.accept.is_finished() => return Err(other(format!("wake listener at {}: {e}", self.socket.display()))),
                Err(_) => {}
            }
        }
        Ok(())
    }

    pub fn close(self) -> io::Result<()> {
        self.close_with(|_| true, |_, _| ())
    }

    /// Report whether MCP drained cleanly. Then close the database unless
    /// cancelled. Report the database result and time separately.
    pub(crate) fn close_with(mut self, before_db: impl FnOnce(bool) -> bool, after_db: impl FnOnce(Duration, bool)) -> io::Result<()> {
        let _scope = self.log.enter();
        let wake = self.stop();
        let accept = wake.and_then(|()| self.accept.join().map_err(|_| other("listener panicked during shutdown"))?);
        self.accept_wake = None;
        let due = self.due.join();
        if let Some(poll) = self.pr_poll.take() {
            let _ = poll.join();
        }
        self.hub.drain_work();
        if !before_db(accept.is_ok() && due.is_ok()) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "database checkpoint cancelled"));
        }
        let started = std::time::Instant::now();
        let closed = self.db.close().map_err(other);
        after_db(started.elapsed(), closed.is_ok());
        closed?;
        #[cfg(unix)]
        if let Err(e) = std::fs::remove_file(&self.socket)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
        accept?;
        due.map_err(|_| other("scheduler panicked during shutdown"))
    }
}

/// The empty file stays in place. Its open handle, not its existence, owns
/// the project. The OS resolves aliases to the same data directory.
pub(crate) struct ProjectOwner {
    file: File,
}

impl ProjectOwner {
    pub(crate) fn acquire(paths: &Paths) -> io::Result<Self> {
        paths.create_data()?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(paths.data.join("project.lock"))?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Collab's project lock is not a regular file"));
        }
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(running(paths)),
            Err(TryLockError::Error(e)) => return Err(e),
        }
        let owner = Self { file };
        if ipc::has_listener(&paths.sock)? {
            return Err(running(paths));
        }
        paths.make_data()?;
        Ok(owner)
    }
}

impl Drop for ProjectOwner {
    fn drop(&mut self) {
        // A forked child can still have the descriptor until it execs.
        let _ = self.file.unlock();
    }
}

/// Opens the database, binds the socket and serves connections on a
/// background thread. Returns once the socket accepts connections.
pub fn start(paths: &Paths) -> io::Result<(Arc<Hub>, Server)> {
    start_owned(paths, ProjectOwner::acquire(paths)?, None, None)
}

pub(crate) fn start_owned(
    paths: &Paths,
    owner: ProjectOwner,
    stop: Option<&AtomicBool>,
    worker_panic: Option<crate::platform::log::WorkerPanic>,
) -> io::Result<(Arc<Hub>, Server)> {
    use crate::platform::log;

    let log = log::Target::open_project(&paths.data.join("collab.log"), worker_panic)?;
    let _scope = log.enter();
    let db = open_stoppable(paths, || stop.is_some_and(|stop| stop.load(Ordering::Relaxed)))?;
    // which project the data is of, read as `ls ~/.collab/*/*/root`
    std::fs::write(paths.data.join("root"), format!("{}\n", paths.root.display()))?;
    store::openai_migration::init(&db, &paths.data)?;
    let session = Session::new(db.clone()).map_err(other)?;
    // the refusals kept while collab was down
    session.take_refusals(&paths.data);
    // the OpenAI members' commands collab died under, before any resumes
    if let Err(e) = crate::harness::native::group::sweep(&session) {
        crate::log!("collab: OpenAI members' commands left from before: {e}");
    }
    let hub = Arc::new(Hub::with_main_flow(session, paths.pr_main_flow()?).map_err(other)?);
    #[cfg(unix)]
    let (wake, accept_wake) = Stream::pair()?;
    let listener = bind(paths, || stop.is_some_and(|stop| stop.load(Ordering::Relaxed)))?;
    #[cfg(unix)]
    listener.set_nonblocking(true)?;
    let root: Arc<Path> = paths.root.clone().into();
    let data: Arc<Path> = paths.data.clone().into();
    // a branch's move to its rebase, cut by a stop, ends before any
    // member commits or a check runs
    finish_rebases(&hub, &root, &data);
    resume_checks(&hub, &root, &data);
    // a scheduled task comes on the board at its time; one whose time
    // passed while collab was not running, at once
    let due = hub.clone();
    let due = log::spawn(thread::Builder::new().name("due".into()), move || {
        loop {
            {
                let Some(_work) = due.admit() else { break };
                if let Err(e) = due.fire_due(chrono::Local::now().timestamp()) {
                    crate::log!("collab: scheduled tasks: {e}");
                }
            }
            if !due.work_delay(Duration::from_secs(15)) {
                break;
            }
        }
    })?;
    let pr_poll = match hub.pr_main_flow.then(|| pr_flow::start(hub.clone(), paths.clone())).transpose() {
        Ok(worker) => worker,
        Err(e) => {
            hub.stop_work();
            let _ = due.join();
            hub.drain_work();
            return Err(e);
        }
    };
    let served = hub.clone();
    let served_db = db.clone();
    let owner = Arc::new(owner);
    let listener_owner = owner.clone();
    let accept = match log::spawn(thread::Builder::new().name("accept".into()), move || {
        // Keep ownership until the listener and its connections have ended.
        let _owner = listener_owner;
        let listener = listener;
        let hub = served;
        let mut active: Vec<(Weak<ipc::ConnectionWake>, thread::JoinHandle<()>)> = Vec::new();
        let result = loop {
            #[cfg(unix)]
            let next = ipc::accept(&listener, &wake);
            #[cfg(windows)]
            let next = listener.accept().map(Some);
            let stream = match next {
                _ if hub.is_stopping() => break Ok(()),
                Ok(Some(stream)) => stream,
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            };
            active.retain(|(_, worker)| !worker.is_finished());
            let Ok(cancel) = ipc::connection_wake(&stream) else { continue };
            let cancel = Arc::new(cancel);
            let weak = Arc::downgrade(&cancel);
            let (hub, db, root, data) = (hub.clone(), served_db.clone(), root.clone(), data.clone());
            if let Ok(worker) = log::spawn(thread::Builder::new().name("conn".into()), move || {
                let _cancel = cancel;
                if let Err(e) = serve(hub, db, root, data, stream) {
                    crate::log!("collab: connection: {e}");
                }
            }) {
                active.push((weak, worker));
            }
        };
        drop(listener);
        hub.stop_work();
        for stream in active.iter().filter_map(|(stream, _)| stream.upgrade()) {
            if let Err(e) = ipc::disconnect(&stream) {
                crate::log!("collab: disconnecting a client: {e}");
            }
        }
        for (_, worker) in active {
            let _ = worker.join();
        }
        result
    }) {
        Ok(accept) => accept,
        Err(e) => {
            hub.stop_work();
            let _ = due.join();
            if let Some(poll) = pr_poll {
                let _ = poll.join();
            }
            hub.drain_work();
            return Err(e);
        }
    };
    #[cfg(unix)]
    let accept_wake = Some(accept_wake);
    #[cfg(windows)]
    let accept_wake = None;
    Ok((hub.clone(), Server { hub, db, log, socket: paths.sock.clone(), accept, due, pr_poll, accept_wake, _owner: owner }))
}

/// The longest `open` waits for a lock no running collab holds.
const LOCK_WAIT: Duration = Duration::from_secs(2);

const RETENTION_LOCK: &str = "request-retention.lock";

/// Read the project mode, or set it while holding the group's database lock.
pub fn main_flow(paths: &Paths, set: Option<bool>) -> io::Result<bool> {
    let Some(pr) = set else { return paths.pr_main_flow() };
    let running = || other("Cannot change the main flow while the group uses its database. Stop the group first.");
    // The engine can share an open database between connections in this
    // process. The socket also guards a call made in the server's process.
    if ipc::connect(&paths.sock).is_ok() {
        return Err(running());
    }
    paths.make_data()?;
    let _db = match Database::open(&paths.dsn) {
        Err(stoolap::Error::DatabaseLocked) => return Err(running()),
        r => r.map_err(other)?,
    };
    let file = paths.data.join(crate::platform::paths::MAIN_FLOW_FILE);
    if pr {
        crate::platform::paths::whole(&file, "pr\n")?;
    } else {
        match std::fs::remove_file(&file) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(pr)
}

fn retention_in_progress(paths: &Paths) -> io::Error {
    other(format!("OpenAI request retention is in progress for {}: wait for it to finish", paths.root.display()))
}

fn retention_holds_lock(paths: &Paths) -> bool {
    OpenOptions::new().read(true).write(true).open(paths.data.join(RETENTION_LOCK)).is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
}

/// Maintenance runs only on an existing, closed group. Keep the second
/// handle until after the database closes so a concurrent start can name
/// the owner of the database lock. Neither lock is waited for.
pub fn open_for_retention(paths: &Paths) -> io::Result<(Database, File)> {
    if !paths.data.join("db").is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("no group database for {}", paths.root.display())));
    }
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(paths.data.join(RETENTION_LOCK))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(retention_in_progress(paths)),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    match Database::open(&format!("{}?sync=full&query_timeout=120000", paths.dsn)) {
        Err(stoolap::Error::DatabaseLocked) => Err(running(paths)),
        r => r.map(|db| (db, lock)).map_err(other),
    }
}

/// Opens the database; a second collab here finds the lock the first
/// holds. Another process can hold the lock a moment: a `collab status`
/// reading the board while collab does not run, or a child that another
/// thread forked, which keeps the lock file open until it execs
/// (`/restart` execs in place and opens again at once). So a lock is
/// tried again for at most `LOCK_WAIT`; one still held after it says
/// collab runs.
pub fn open(paths: &Paths) -> io::Result<Database> {
    open_stoppable(paths, || false)
}

fn open_stoppable(paths: &Paths, stopped: impl Fn() -> bool) -> io::Result<Database> {
    let deadline = std::time::Instant::now() + LOCK_WAIT;
    loop {
        if stopped() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Collab startup stopped."));
        }
        match Database::open(&paths.dsn) {
            Err(stoolap::Error::DatabaseLocked) if retention_holds_lock(paths) => return Err(retention_in_progress(paths)),
            Err(stoolap::Error::DatabaseLocked) if std::time::Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(stoolap::Error::DatabaseLocked) => return Err(running(paths)),
            r => return r.map_err(other),
        }
    }
}

/// Why a second collab for the same project does not start, and what to do,
/// read after "collab: ": it cannot join the first.
fn running(paths: &Paths) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, format!("already running for {}: use that one, or leave it (/quit) and start again", paths.root.display()))
}

/// Binds the socket. A socket file nobody answers on is left from a crash
/// and replaced; one that answers means collab already runs here. A named
/// pipe goes with its process, so on Windows one that is there answers.
fn bind(paths: &Paths, stopped: impl Fn() -> bool) -> io::Result<Listener> {
    let check = || if stopped() { Err(io::Error::new(io::ErrorKind::Interrupted, "Collab startup stopped")) } else { Ok(()) };
    check()?;
    // Sweep first so cancellation cannot leave our new socket behind.
    #[cfg(unix)]
    if let Some(dir) = paths.sock.parent()
        && dir != paths.data
    {
        sweep(dir, &paths.sock, check)?;
    }
    check()?;
    let listener = match ipc::bind(&paths.sock) {
        Err(_) if ipc::has_listener(&paths.sock)? => return Err(running(paths)),
        #[cfg(unix)]
        Err(e) if e.kind() == io::ErrorKind::AddrInUse && ipc::stale_socket(&paths.sock) => {
            check()?;
            std::fs::remove_file(&paths.sock)?;
            ipc::bind(&paths.sock)?
        }
        r => r?,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&paths.sock, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(listener)
}

/// Removes the collab sockets in `dir` nobody answers on, but `own`.
#[cfg(unix)]
fn sweep(dir: &Path, own: &Path, check: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(()) };
    for e in entries.flatten() {
        check()?;
        let path = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy();
        if path == own || !name.starts_with("collab-") || !name.ends_with(".sock") {
            continue;
        }
        if ipc::stale_socket(&path) {
            let _ = std::fs::remove_file(&path);
        }
    }
    Ok(())
}

struct Conn {
    hub: Arc<Hub>,
    session: Session,
    /// The main checkout, where `ready` looks at the member's branch.
    root: Arc<Path>,
    /// collab's data for the project: worktrees, shots, the check.
    data: Arc<Path>,
    name: String,
    managed: bool,
    /// An OpenAI member, in collab's own process: it has `plan_mode`.
    codex: bool,
    /// An ACP member (Antigravity): its hook refuses `move_lines`, so it is
    /// not listed.
    acp: bool,
    /// This conversation can open a question. Existing Claude sessions keep
    /// the tool list they were started with.
    questions: bool,
    /// The tables query's description names: a conversation keeps the
    /// description it began with.
    query: mcp::Query,
    task_edits: bool,
    /// The person's MCP server settings, whose tools a Claude Code
    /// member's conversation is offered (`forward`).
    mcp: Option<PathBuf>,
    slot: usize,
    /// None for a member in collab's own process (`Local`): its answers
    /// are returned, not written.
    writer: Option<Mutex<Stream>>,
    /// The last message id this member has read; stored when it leaves.
    seen: AtomicI64,
    waits: AtomicU64,
    /// The pending wait's number and JSON-RPC id.
    pending: Mutex<Option<(u64, String)>>,
    /// The person's MCP calls running (`Conn::forward`): each JSON-RPC
    /// id and the stop its cancel sets.
    forwarding: Mutex<Vec<(String, Arc<AtomicBool>)>>,
    workers: Mutex<Vec<thread::JoinHandle<()>>>,
}

struct WaitJob {
    nr: u64,
    id: String,
    timeout: Duration,
}

/// Per-thread buffers, reused for every message.
struct Bufs {
    out: Vec<u8>,
    text: String,
    scratch: String,
    /// The read position the reply in `out` takes: stored once the reply
    /// is written, set back when it is not.
    read: Option<hub::ReadMark>,
}

impl Bufs {
    fn new() -> Bufs {
        Bufs { out: Vec::with_capacity(64 << 10), text: String::with_capacity(16 << 10), scratch: String::with_capacity(256), read: None }
    }

    /// Writes the reply in `out` to `conn`, then stores or sets back its read.
    fn send(&mut self, conn: &Conn) {
        let wrote = conn.write(&self.out);
        if let Some(read) = self.read.take() {
            read.written(wrote);
        }
    }
}

fn read_frame(reader: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<usize> {
    line.clear();
    let n = reader.take(FRAME_MAX as u64).read_until(b'\n', line)?;
    if n == FRAME_MAX && line.last() != Some(&b'\n') {
        return Err(io::Error::new(io::ErrorKind::InvalidData, FRAME_TOO_LONG));
    }
    Ok(n)
}

fn serve(hub: Arc<Hub>, db: Database, root: Arc<Path>, data: Arc<Path>, stream: Stream) -> io::Result<()> {
    let mut reader = BufReader::with_capacity(64 << 10, stream.try_clone()?);
    let mut line = Vec::with_capacity(64 << 10);
    read_frame(&mut reader, &mut line)?;
    if let Some(cmd) = line.strip_prefix(CLI) {
        let cmd = String::from_utf8_lossy(cmd).trim_end().to_owned();
        return cli(&hub, db, &root, &cmd, reader, stream);
    }
    let Some(hello) = line.strip_prefix(HELLO).and_then(|n| std::str::from_utf8(n).ok()) else {
        return Ok(()); // not a member: a probe from a second `collab up`
    };
    // "NAME", "NAME managed" (collab runs the member's process), "NAME acp"
    // (one it runs over ACP) or "NAME btw" (a side question's fork of it)
    let (name, mode) = match hello.trim_end().split_once(' ') {
        Some((
            n,
            m @ ("managed"
            | "managed ask"
            | "managed asks"
            | "managed refusals"
            | "managed task-edits"
            | "acp"
            | "acp task-edits"
            | "btw"
            | "btw ask"
            | "btw asks"
            | "btw refusals"
            | "btw task-edits"
            | "managed compare-shots"
            | "acp compare-shots"
            | "btw compare-shots"
            | "managed hold-reply"
            | "btw hold-reply"),
        )) => (n, m),
        _ => (hello.trim_end(), ""),
    };
    let acp = mode.starts_with("acp");
    let managed = mode.starts_with("managed") || acp;
    let query = match mode {
        _ if mode.ends_with(" hold-reply") => mcp::Query::HoldReply,
        _ if mode.ends_with(" compare-shots") => mcp::Query::CompareShots,
        _ if mode.ends_with(" task-edits") => mcp::Query::TaskEdits,
        _ if acp || mode.ends_with(" refusals") => mcp::Query::Refusals,
        _ if mode.ends_with(" asks") => mcp::Query::Asks,
        _ => mcp::Query::BeforeAsks,
    };
    let questions = mode.ends_with(" ask") || query != mcp::Query::BeforeAsks;
    if !hub::valid_name(name) {
        return Err(other(format!("refused the name {name:?}")));
    }
    // a name outside the roster could approve its own work and vote
    if !hub.may_join(name) {
        return Err(other(format!("@{name} is not one of the members")));
    }
    let Some(joining) = hub.admit() else { return Ok(()) };
    let session = Session::new(db).map_err(other)?;
    if mode.starts_with("btw") {
        drop(joining);
        return serve_btw(&hub, &session, name, (questions, query), reader, stream);
    }
    let (_, seen) = session.join(name).map_err(other)?;
    let Some(slot) = hub.join(name) else {
        return Err(other(format!("@{name} is already connected")));
    };
    let seen = hub.start_seen(slot, seen);
    let conn = Arc::new(Conn {
        hub: hub.clone(),
        session,
        root,
        data,
        name: name.to_owned(),
        managed,
        codex: false,
        acp,
        questions,
        query,
        task_edits: matches!(query, mcp::Query::TaskEdits | mcp::Query::CompareShots | mcp::Query::HoldReply),
        mcp: hub.mcp().map(Path::to_owned),
        slot,
        writer: Some(Mutex::new(stream)),
        seen: AtomicI64::new(seen),
        waits: AtomicU64::new(0),
        pending: Mutex::new(None),
        forwarding: Mutex::new(Vec::new()),
        workers: Mutex::new(Vec::new()),
    });
    let mut b = Bufs::new();
    // one collab runs joins on each start, which `read`'s online line says:
    // three lines a restart for no one to act on
    if !managed {
        let _ = write!(b.scratch, "@{name} joined");
        if let Err(e) = conn.hub.post(SYSTEM, "join", &b.scratch) {
            crate::log!("collab: announcing @{name}: {e}");
        }
    }
    drop(joining);

    let (jobs, rx) = mpsc::channel::<WaitJob>();
    let waiter = {
        let conn = conn.clone();
        crate::platform::log::spawn(thread::Builder::new().name("wait".into()), move || {
            let mut b = Bufs::new();
            for job in rx {
                conn.run_wait(job, &mut b);
            }
        })?
    };

    let result = loop {
        match read_frame(&mut reader, &mut line) {
            Ok(0) => break Ok(()),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                b.out.clear();
                mcp::error(&mut b.out, None, mcp::PARSE_ERROR, FRAME_TOO_LONG);
                conn.write(&b.out);
                break Err(e);
            }
            Err(e) => break Err(e),
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        b.out.clear();
        {
            let Some(_work) = hub.admit() else { break Ok(()) };
            conn.handle(&line, &jobs, &mut b);
        }
        if !b.out.is_empty() {
            b.send(&conn);
        }
        // a reply not sent: what it read stays unread
        b.read = None;
    };

    conn.cancel_forwarding();
    conn.hub.leave(slot);
    drop(jobs);
    let _ = waiter.join();
    let workers = std::mem::take(&mut *conn.workers.lock().unwrap_or_else(PoisonError::into_inner));
    for worker in workers {
        let _ = worker.join();
    }
    conn.leave(&mut b);
    result
}

/// A member collab runs in its own process (an OpenAI one): its
/// connection with no socket. It joins as `serve` joins a managed member,
/// a tool's answer is returned, and it leaves when dropped.
pub struct Local {
    conn: Conn,
    b: Bufs,
    /// The reads of the calls whose results the store has not kept.
    reads: Vec<hub::ReadMark>,
}

impl Local {
    pub(crate) fn compare_shots(
        &self,
        args: &serde_json::Value,
        dir: &Path,
        mode: &str,
        provider: &str,
        stop: &AtomicBool,
    ) -> Result<crate::harness::native::shots::Comparison, String> {
        let Some(_work) = self.conn.hub.admit() else { return Err("Collab is closing.".into()) };
        self.conn.compare_shots(args, dir, mode, provider, stop)
    }
    /// Member `name` joins. Its read is a Codex member's: a change to
    /// review comes as its git command, as compaction keeps no tool output.
    pub fn join(hub: Arc<Hub>, paths: &Paths, name: &str) -> io::Result<Local> {
        let _work = hub.admit().ok_or_else(|| other("collab is closing"))?;
        if !hub.may_join(name) {
            return Err(other(format!("@{name} is not one of the members")));
        }
        let session = Session::new(Database::open(&paths.dsn).map_err(other)?).map_err(other)?;
        let (_, seen) = session.join(name).map_err(other)?;
        let Some(slot) = hub.join(name) else {
            return Err(other(format!("@{name} is already connected")));
        };
        let seen = hub.start_seen(slot, seen);
        let conn = Conn {
            hub: hub.clone(),
            session,
            root: paths.root.clone().into(),
            data: paths.data.clone().into(),
            name: name.to_owned(),
            managed: true,
            codex: true,
            acp: false,
            questions: true,
            query: mcp::Query::Refusals,
            task_edits: false,
            mcp: None,
            slot,
            writer: None,
            seen: AtomicI64::new(seen),
            waits: AtomicU64::new(0),
            pending: Mutex::new(None),
            forwarding: Mutex::new(Vec::new()),
            workers: Mutex::new(Vec::new()),
        };
        Ok(Local { conn, b: Bufs::new(), reads: Vec::new() })
    }

    pub(crate) fn with_questions(mut self, questions: bool) -> Self {
        self.conn.questions = questions;
        self
    }

    pub(crate) fn with_task_edits(mut self, edits: bool) -> Self {
        self.conn.task_edits = edits;
        self
    }

    pub(crate) fn keep_capabilities(&mut self, questions: bool, task_edits: bool) {
        self.conn.questions = questions;
        self.conn.task_edits = task_edits;
    }

    pub(crate) fn mcp_change(&self, change: crate::mcp_tools::ToolChange) {
        self.conn.hub.mcp_change(change);
    }

    /// Runs tool `name` with `args` (JSON) as call `id`: its answer, and
    /// whether it is an error. It waits for nothing: `wait` is refused.
    /// `stop` set (the member's /stop) stops a fetch it waits on.
    pub fn call(&mut self, name: &str, args: Option<&RawValue>, id: &str, stop: &AtomicBool) -> (String, bool) {
        let Some(_work) = self.conn.hub.admit() else { return ("Collab is closing.".into(), true) };
        let b = &mut self.b;
        b.text.clear();
        let ok = match self.conn.tool(Call { name, arguments: args, meta: None }, id, None, Some(stop), b) {
            Ok(ok) => ok.unwrap_or(false),
            Err(e) => {
                b.read = None;
                b.text.clear();
                b.text.push_str(&e);
                false
            }
        };
        self.reads.extend(b.read.take());
        if self.conn.hub.restarting() {
            b.text.insert_str(0, RESTART_WAITS);
        }
        (std::mem::take(&mut b.text), !ok)
    }

    /// The store kept the results of the calls since the last `kept`
    /// (true), or could not (false): their reads are stored, or set back.
    pub fn kept(&mut self, kept: bool) {
        for read in self.reads.drain(..) {
            read.written(kept);
        }
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.conn.hub.leave(self.conn.slot);
        self.conn.leave(&mut self.b);
    }
}

#[derive(Deserialize)]
struct Initialize<'a> {
    #[serde(borrow, rename = "protocolVersion")]
    protocol_version: &'a str,
}

/// The answer to `initialize`: the standing decisions, then, for a member
/// that joined on its own, the brief as NAME; a member collab runs has the
/// brief in its system prompt (agents.rs claude). Claude Code cuts a
/// server's instructions at `mcp::INSTRUCTIONS_MAX` chars, so what the
/// person keeps comes first.
fn initialize(session: &Session, name: &str, managed: bool, id: Option<&RawValue>, params: Option<&RawValue>, b: &mut Bufs) {
    let version = args::<Initialize>(params).map_or("2025-06-18", |i| i.protocol_version);
    mcp::begin_result(&mut b.out, id);
    b.out.extend_from_slice(br#"{"protocolVersion":"#);
    mcp::string(&mut b.out, version);
    b.out.extend_from_slice(br#","capabilities":{"tools":{}},"serverInfo":"#);
    b.out.extend_from_slice(mcp::SERVER_INFO.as_bytes());
    b.out.extend_from_slice(br#","instructions":"#);
    b.text.clear();
    let brief = if managed { String::new() } else { mcp::joined_brief(name) };
    standing(session, &mut b.text, mcp::INSTRUCTIONS_MAX.saturating_sub(brief.chars().count()));
    b.text.push_str(&brief);
    mcp::string(&mut b.out, &b.text);
    b.out.push(b'}');
    mcp::end(&mut b.out);
}

/// How the standing decisions begin: an OpenAI compaction knows them by it.
pub(crate) const STANDING: &str = "Standing decisions the user keeps; they hold until the user says otherwise:\n";

/// The standing decisions, as `initialize` gives them, for a member in
/// collab's own process (OpenAI): it has no `initialize`.
pub(crate) fn standing_decisions(session: &Session) -> String {
    let mut out = String::new();
    standing(session, &mut out, mcp::INSTRUCTIONS_MAX);
    out
}

/// Appends the messages the person keeps as standing decisions, ahead of
/// the brief: a new conversation reads only the latest of the group, and
/// these hold however old they are. They take at most `room` chars, so the
/// brief after them is not cut: past it each is cut to its first line, and
/// those that still do not fit are counted, not written.
fn standing(session: &Session, out: &mut String, room: usize) {
    let mut kept = Vec::new();
    if let Err(e) = session.kept(&mut kept) {
        crate::log!("collab: reading the kept decisions: {e}");
    }
    if kept.is_empty() {
        return;
    }
    let start = out.len();
    out.push_str(STANDING);
    for m in &kept {
        line(out, m, usize::MAX);
    }
    out.push('\n');
    if out[start..].chars().count() <= room {
        return;
    }
    // the last line's room: "+N more kept: …" and the blank line
    const MORE: usize = 100;
    out.truncate(start);
    out.push_str(STANDING);
    out.push_str("(A line ending in … is cut: `read` before=its id+1 shows it whole.)\n");
    for (i, m) in kept.iter().enumerate() {
        let at = out.len();
        line(out, m, CATCH_UP_LINE);
        if out[start..].chars().count() + MORE > room {
            out.truncate(at);
            let _ = writeln!(out, "+{} more kept: `query` messages WHERE kept shows them.", kept.len() - i);
            break;
        }
    }
    out.push('\n');
}

/// A side question's fork of member NAME (/btw): its Claude Code gets the
/// member's brief and tools, what its prompt cache is keyed on, but the
/// fork joins nothing: no slot, no join or leave, so the member's tasks,
/// reviews and read position stay; a tool call is refused, the fork runs
/// none.
fn serve_btw(
    hub: &Hub,
    session: &Session,
    name: &str,
    (questions, query): (bool, mcp::Query),
    mut reader: BufReader<Stream>,
    mut stream: Stream,
) -> io::Result<()> {
    let mut line = Vec::new();
    let mut b = Bufs::new();
    loop {
        match read_frame(&mut reader, &mut line) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                b.out.clear();
                mcp::error(&mut b.out, None, mcp::PARSE_ERROR, FRAME_TOO_LONG);
                stream.write_all(&b.out)?;
                return Err(e);
            }
            Err(e) => return Err(e),
        }
        let Ok(msg) = serde_json::from_slice::<mcp::Message>(&line) else { continue };
        let Some(method) = msg.method else { continue };
        b.out.clear();
        match method {
            "initialize" => {
                let Some(_work) = hub.admit() else { return Ok(()) };
                initialize(session, name, true, msg.id, msg.params, &mut b);
            }
            "ping" => mcp::result(&mut b.out, msg.id, "{}"),
            "tools/list" => {
                let Some(_work) = hub.admit() else { return Ok(()) };
                let list = mcp::tools(true, false, true, questions, query);
                let list = mcp::append_tools(list, super::forward::kept_specs(session, name));
                mcp::result(&mut b.out, msg.id, &list);
            }
            "tools/call" => mcp::tool_text(&mut b.out, msg.id.map_or("null", RawValue::get), "a side question runs no tool", true),
            _ if method.starts_with("notifications/") => {}
            _ => mcp::error(&mut b.out, msg.id, mcp::METHOD_NOT_FOUND, "method not found"),
        }
        stream.write_all(&b.out)?;
    }
}

/// A command from the shell (`collab say`, `read`, `tasks`, `status`), as
/// the person: never a member, so no slot and no join. `cmd` is "NAME CMD
/// [ARG]", NAME the person's name when collab does not run the members; a
/// say's text is the rest of the stream. Writes the answer, or "error: "
/// and why, and closes.
fn cli(hub: &Hub, db: Database, root: &Path, cmd: &str, mut reader: BufReader<Stream>, mut stream: Stream) -> io::Result<()> {
    let mut it = cmd.splitn(3, ' ');
    let (name, cmd, arg) = (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().unwrap_or(""));
    let person = hub.person().unwrap_or_else(|| name.to_owned());
    let mut out = String::new();
    let mut body = String::new();
    // a say speaks as the person: one from a process collab started is a
    // member's, which posts with its own tool. Where the kernel does not
    // name the process, the client's own check stays the only one
    if cmd == "say" && ipc::peer_pid(&stream).is_some_and(crate::platform::proc::is_own_descendant) {
        return stream.write_all(b"error: a member cannot say as the person: use the post tool");
    }
    if cmd == "say" && hub::valid_name(&person) {
        // Read outside admission. An incomplete body must not hold the DB open.
        match arg.parse::<u64>() {
            Ok(n) if n > FRAME_MAX as u64 => return write!(stream, "error: {FRAME_TOO_LONG}"),
            Ok(n) => _ = reader.by_ref().take(n).read_to_string(&mut body)?,
            Err(_) => {
                let mut bytes = Vec::new();
                reader.by_ref().take(FRAME_MAX as u64).read_to_end(&mut bytes)?;
                if bytes.len() == FRAME_MAX && !reader.fill_buf()?.is_empty() {
                    return write!(stream, "error: {FRAME_TOO_LONG}");
                }
                body = String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            }
        }
    }
    let Some(work) = hub.admit() else { return stream.write_all(b"error: collab is closing") };
    let done = match cmd {
        _ if !hub::valid_name(&person) => Err(format!("{person:?} is not a name: use 1 to 32 of a-z 0-9 _ -")),
        "say" => match body.trim() {
            "" => Err("nothing to say".into()),
            body => hub
                .post(&person, "say", body)
                .map(|id| {
                    if let Err(e) = wait_answered(hub, &person, id, body) {
                        crate::log!("collab: could not update task waits: {e}");
                    }
                    let _ = write!(out, "#{id}");
                })
                .map_err(|e| e.to_string()),
        },
        "read" => match arg {
            "" => Ok(READ_DEFAULT),
            n => n.parse::<i64>().ok().filter(|n| *n > 0).ok_or_else(|| format!("{n:?} is not a count")),
        }
        .and_then(|n| {
            let mut msgs = Vec::new();
            Session::new(db).and_then(|s| s.messages_before(i64::MAX, n, &mut msgs)).map_err(|e| e.to_string())?;
            for m in &msgs {
                line(&mut out, m, usize::MAX);
            }
            Ok(())
        }),
        "tasks" => hub.board(&mut out).map_err(|e| e.to_string()),
        "status" => status(hub, db, root, &person, &mut out).map_err(|e| e.to_string()),
        // `collab doctor` while collab holds the database: "NAME ROWS" a
        // table, on this connection's handle, not the hub's lock
        "tables" => store::table_rows(&db).map(|t| t.iter().for_each(|(name, n)| _ = writeln!(out, "{name} {n}"))).map_err(|e| e.to_string()),
        // `collab scratch` while collab holds the database: "ID STATUS
        // NO_COMMIT DONE_AT" a task of the comma-separated ids
        "scratch" => arg
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<i64>().map_err(|_| format!("{s:?} is not a task id")))
            .collect::<Result<Vec<_>, _>>()
            .and_then(|ids| store::task_states(&db, &ids).map_err(|e| e.to_string()))
            .map(|tasks| {
                for t in tasks {
                    _ = writeln!(out, "{} {} {} {}", t.id, t.status, t.no_commit, t.done_at.as_deref().unwrap_or("-"));
                }
            }),
        c => Err(format!("no command {c:?}")),
    };
    if let Err(e) = done {
        out = format!("error: {e}");
    }
    drop(work);
    stream.write_all(out.as_bytes())
}

/// `collab status` while collab runs: who is online and what they do, the
/// person's unread messages, the board.
fn status(hub: &Hub, db: Database, root: &Path, person: &str, out: &mut String) -> stoolap::Result<()> {
    let _ = writeln!(out, "collab runs for {}", root.display());
    out.push_str("Online: ");
    let start = out.len();
    hub.online(out);
    if out.len() == start {
        out.push_str("nobody");
    }
    let unread = hub.unread();
    let _ = writeln!(out, "\n\nUnread for {person}: {}", unread.len());
    let session = Session::new(db)?;
    let mut msgs = Vec::new();
    for id in unread {
        session.messages_after(id - 1, 1, &mut msgs)?;
    }
    for m in &msgs {
        line(out, m, CATCH_UP_LINE);
    }
    out.push_str("\nTasks:\n");
    hub.board(out)
}

/// `collab status` while collab does not run: the members it last ran
/// with and the board, read from the database without changing it.
pub fn status_offline(paths: &Paths) -> io::Result<String> {
    let mut out = format!("collab is not running for {}", paths.root.display());
    if !paths.data.join("db").exists() {
        out.push_str("; no group has run there yet\n");
        return Ok(out);
    }
    if let Some(m) = paths.last_members() {
        let _ = write!(out, "\nMembers when it last ran: {m}");
    }
    out.push_str("\n\nTasks:\n");
    let log_error = |e: &stoolap::Error| {
        crate::platform::log::in_group(&paths.data, format_args!("collab: reading the stopped group's board: {e}"));
    };
    let read_error = |e| {
        log_error(&e);
        match e {
            stoolap::Error::DatabaseLocked => io::Error::other("The group database is locked. Try again when it is free."),
            _ => io::Error::other("Cannot read the stopped group's board."),
        }
    };
    let db = Database::open(&paths.dsn).map_err(read_error)?;
    match Session::offline_board(&db, &mut out) {
        Ok(()) => {}
        Err(e @ (stoolap::Error::TableNotFound(_) | stoolap::Error::TableOrViewNotFound(_) | stoolap::Error::ColumnNotFound(_))) => {
            log_error(&e);
            out.push_str("The board needs a newer data format. Start `collab` here once to update it.\n");
        }
        Err(e) => return Err(read_error(e)),
    }
    Ok(out)
}

/// A wait's answer to a member collab runs: it is woken by a message.
const MANAGED_WAIT: &str = "Not waiting: collab runs you, so end your turn instead; collab sends you a message when someone mentions you.";

/// Heads every other tool answer while a restart waits: the member is in
/// its turn, which holds the restart.
const RESTART_WAITS: &str = "A restart waits on your turn: end it at the next stopping point; past 10 minutes collab gives the restart up.\n\n";
/// A wait's answer while a restart waits for every member's turn to end.
const RESTARTING: &str = "collab restarts once every member's turn has ended: end your turn now, waiting no more; you go on after it.\n\n";

/// A review notice's last line, which the tools' own descriptions say too.
const APPROVED_END: &str = "\nIt is done; its owner marks the branch ready when it is committed and rebased.";
const SENT_BACK_END: &str = "\nIt is back with its owner: fix it, then call done again.";
const REBASED_END: &str = "\nIt is done; collab runs its check on the rebase and merges it once that passes.";
const MERGED_END: &str = "\nIt is done, and collab merges it now: its branch fast-forwards the main one. Ask for a restart if the person should see it.";
/// A task done with no commit: its approval closes it.
const NO_COMMIT_END: &str = "\nIt is done; it made no commit, so nothing of it merges.";

impl Conn {
    /// Tells the group this member left and, for one joined by hand,
    /// reopens what it held. When collab is shutting down it keeps what it
    /// held, to go on with it; a member collab runs keeps it too, as its
    /// connection drops on a /rewind or a crash and it comes back: only
    /// the person's /kill takes it (`give_back`).
    fn leave(&self, b: &mut Bufs) {
        let Some(_work) = self.hub.admit() else { return };
        if let Err(e) = self.session.set_seen(&self.name, self.seen()) {
            crate::log!("collab: storing @{}'s read position: {e}", self.name);
        }
        // collab stopping takes everyone: its "collab started again" says so
        if self.hub.is_stopping() {
            return;
        }
        b.scratch.clear();
        let _ = write!(b.scratch, "@{} left", self.name);
        match self.managed {
            true => drop(self.hub.post(SYSTEM, "leave", &b.scratch)),
            false => give_back(&self.hub, &self.name, &b.scratch),
        }
    }
}

#[cfg(test)]
mod tests;
