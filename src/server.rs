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
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;
use stoolap::Database;

use crate::hub::{self, About, Hub, Role, SYSTEM, Woke};
use crate::ipc::{self, Listener, Stream};
use crate::mcp;
use crate::paths::Paths;
use crate::store::{self, Msg, Refusal, Session};
#[cfg(windows)]
use interprocess::{TryClone, local_socket::prelude::*};

/// About the most message text one read returns; more is a catch-up.
const READ_BYTES: usize = 16 * 1024;
/// The most messages one read returns whole; more is a catch-up.
const READ_LIMIT: i64 = 200;
/// The most latest messages a catch-up shows whole.
const CATCH_UP_LATEST: usize = 30;
/// The most a catch-up's earlier lines take, ~8k tokens (task 945): past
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

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Owns the listener, scheduler and database close. Idle client threads
/// are not joined: they must acquire admission again before using the DB.
pub struct Server {
    hub: Arc<Hub>,
    db: Database,
    socket: std::path::PathBuf,
    accept: thread::JoinHandle<()>,
    due: thread::JoinHandle<()>,
    accept_woken: bool,
}

impl Server {
    pub fn join(self) -> thread::Result<()> {
        self.accept.join()
    }

    /// Stops server work. In-process DB users outside the server must
    /// also stop before the owner calls `close`.
    pub fn stop(&mut self) -> io::Result<()> {
        self.hub.stop_work();
        if !self.accept_woken && !self.accept.is_finished() {
            if let Err(e) = ipc::wake_accept(&self.socket)
                && !self.accept.is_finished()
            {
                return Err(other(format!("wake listener at {}: {e}", self.socket.display())));
            }
            self.accept_woken = true;
        }
        Ok(())
    }

    pub fn close(self) -> io::Result<()> {
        self.close_if(|| true)
    }

    pub(crate) fn close_if(mut self, checkpoint: impl FnOnce() -> bool) -> io::Result<()> {
        let wake = self.stop();
        // A missing socket path can leave accept blocked. Its closed gate
        // prevents DB access even if the listener cannot be joined.
        let accept = wake.and_then(|()| {
            let deadline = std::time::Instant::now() + Duration::from_secs(1);
            while !self.accept.is_finished() {
                if std::time::Instant::now() >= deadline {
                    return Err(other("listener did not stop after wake"));
                }
                thread::sleep(Duration::from_millis(1));
            }
            self.accept.join().map_err(|_| other("listener panicked during shutdown"))
        });
        let due = self.due.join();
        self.hub.drain_work();
        if !checkpoint() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "database checkpoint cancelled"));
        }
        self.db.close().map_err(other)?;
        accept?;
        due.map_err(|_| other("scheduler panicked during shutdown"))
    }
}

/// Opens the database, binds the socket and serves connections on a
/// background thread. Returns once the socket accepts connections.
pub fn start(paths: &Paths) -> io::Result<(Arc<Hub>, Server)> {
    crate::proc::raise_file_limit();
    paths.make_data()?;
    // which project the data is of, read as `ls ~/.collab/*/*/root`
    std::fs::write(paths.data.join("root"), format!("{}\n", paths.root.display()))?;
    let db = open(paths)?;
    store::openai_rename::init(&db, &paths.data)?;
    let session = Session::new(db.clone()).map_err(other)?;
    // the OpenAI members' commands collab died under, before any resumes
    if let Err(e) = crate::harness::openai::group::sweep(&session) {
        crate::log!("collab: OpenAI members' commands left from before: {e}");
    }
    let hub = Arc::new(Hub::new(session).map_err(other)?);
    let listener = bind(paths)?;
    let root: Arc<Path> = paths.root.clone().into();
    let data: Arc<Path> = paths.data.clone().into();
    resume_checks(&hub, &root, &data);
    // a scheduled task comes on the board at its time; one whose time
    // passed while collab was not running, at once
    let due = hub.clone();
    let due = thread::Builder::new().name("due".into()).spawn(move || {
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
    let served = hub.clone();
    let served_db = db.clone();
    let accept = match thread::Builder::new().name("accept".into()).spawn(move || {
        let hub = served;
        for stream in listener.incoming() {
            if hub.is_stopping() {
                break;
            }
            let Ok(stream) = stream else { continue };
            let (hub, db, root, data) = (hub.clone(), served_db.clone(), root.clone(), data.clone());
            let _ = thread::Builder::new().name("conn".into()).spawn(move || {
                if let Err(e) = serve(hub, db, root, data, stream) {
                    crate::log!("collab: connection: {e}");
                }
            });
        }
    }) {
        Ok(accept) => accept,
        Err(e) => {
            hub.stop_work();
            let _ = due.join();
            hub.drain_work();
            return Err(e);
        }
    };
    Ok((hub.clone(), Server { hub, db, socket: paths.sock.clone(), accept, due, accept_woken: false }))
}

/// Why a second collab for the same project does not start, and what to do,
/// read after "collab: ": it cannot join the first.
/// The longest `open` waits for a lock no running collab holds.
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// Opens the database; a second collab here finds the lock the first
/// holds. A child process that another thread forks keeps the lock file
/// open until it execs, so the lock can stay a moment after a close (task
/// 1101): `/restart` execs in place, with the same pid, and opens again at
/// once. Stoolap writes its holder's pid in the lock file: a lock this
/// process took last is tried again for at most `LOCK_WAIT`; another
/// process's lock fails at once.
pub fn open(paths: &Paths) -> io::Result<Database> {
    let deadline = std::time::Instant::now() + LOCK_WAIT;
    let lock = paths.data.join("db").join("db.lock");
    let ours = || std::fs::read_to_string(&lock).is_ok_and(|pid| pid.trim() == std::process::id().to_string());
    loop {
        match Database::open(&paths.dsn) {
            Err(stoolap::Error::DatabaseLocked) if std::time::Instant::now() < deadline && ours() => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(stoolap::Error::DatabaseLocked) => return Err(running(paths)),
            r => return r.map_err(other),
        }
    }
}

fn running(paths: &Paths) -> io::Error {
    other(format!("already running for {}: use that one, or leave it (/quit) and start again", paths.root.display()))
}

/// Binds the socket. A socket file nobody answers on is left from a crash
/// and replaced; one that answers means collab already runs here. A named
/// pipe goes with its process, so on Windows one that is there answers.
fn bind(paths: &Paths) -> io::Result<Listener> {
    let listener = match ipc::bind(&paths.sock) {
        Err(_) if ipc::connect(&paths.sock).is_ok() => return Err(running(paths)),
        #[cfg(unix)]
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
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
    // a collab killed (its pane closed) leaves its socket behind in the
    // runtime directory: the dead ones beside this one go, so they do not
    // pile up; one in the data has no others beside it
    if let Some(dir) = paths.sock.parent()
        && dir != paths.data
    {
        sweep(dir, &paths.sock);
    }
    Ok(listener)
}

/// Removes the collab sockets in `dir` nobody answers on, but `own`.
fn sweep(dir: &Path, own: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let path = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy();
        if path == own || !name.starts_with("collab-") || !name.ends_with(".sock") {
            continue;
        }
        if ipc::connect(&path).is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused) {
            let _ = std::fs::remove_file(&path);
        }
    }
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
    slot: usize,
    /// None for a member in collab's own process (`Local`): its answers
    /// are returned, not written.
    writer: Option<Mutex<Stream>>,
    /// The last message id this member has read; stored when it leaves.
    seen: AtomicI64,
    waits: AtomicU64,
    /// The pending wait's number and JSON-RPC id.
    pending: Mutex<Option<(u64, String)>>,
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
}

impl Bufs {
    fn new() -> Bufs {
        Bufs { out: Vec::with_capacity(64 << 10), text: String::with_capacity(16 << 10), scratch: String::with_capacity(256) }
    }
}

fn serve(hub: Arc<Hub>, db: Database, root: Arc<Path>, data: Arc<Path>, stream: Stream) -> io::Result<()> {
    let mut reader = BufReader::with_capacity(64 << 10, stream.try_clone()?);
    let mut line = Vec::with_capacity(64 << 10);
    reader.read_until(b'\n', &mut line)?;
    if let Some(cmd) = line.strip_prefix(CLI) {
        let cmd = String::from_utf8_lossy(cmd).trim_end().to_owned();
        return cli(&hub, db, &root, &cmd, reader, stream);
    }
    let Some(hello) = line.strip_prefix(HELLO).and_then(|n| std::str::from_utf8(n).ok()) else {
        return Ok(()); // not a member: a probe from a second `collab up`
    };
    // "NAME", "NAME managed" (collab runs the member's process) or "NAME
    // btw" (a side question's fork of it)
    let (name, mode) = match hello.trim_end().split_once(' ') {
        Some((n, m @ ("managed" | "btw"))) => (n, m),
        _ => (hello.trim_end(), ""),
    };
    let managed = mode == "managed";
    if !hub::valid_name(name) {
        return Err(other(format!("refused the name {name:?}")));
    }
    // a name outside the roster could approve its own work and vote
    if !hub.may_join(name) {
        return Err(other(format!("@{name} is not one of the members")));
    }
    let Some(joining) = hub.admit() else { return Ok(()) };
    let session = Session::new(db).map_err(other)?;
    if mode == "btw" {
        drop(joining);
        return serve_btw(&hub, &session, name, reader, stream);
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
        slot,
        writer: Some(Mutex::new(stream)),
        seen: AtomicI64::new(seen),
        waits: AtomicU64::new(0),
        pending: Mutex::new(None),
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
        thread::Builder::new().name("wait".into()).spawn(move || {
            let mut b = Bufs::new();
            for job in rx {
                conn.run_wait(job, &mut b);
            }
        })?
    };

    let result = loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break Ok(()),
            Ok(_) => {}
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
            conn.write(&b.out);
        }
    };

    conn.hub.leave(slot);
    drop(jobs);
    let _ = waiter.join();
    conn.leave(&mut b);
    result
}

/// A member collab runs in its own process (an OpenAI one): its
/// connection with no socket. It joins as `serve` joins a managed member,
/// a tool's answer is returned, and it leaves when dropped.
pub struct Local {
    conn: Conn,
    b: Bufs,
}

impl Local {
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
            slot,
            writer: None,
            seen: AtomicI64::new(seen),
            waits: AtomicU64::new(0),
            pending: Mutex::new(None),
        };
        Ok(Local { conn, b: Bufs::new() })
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
                b.text.clear();
                b.text.push_str(&e);
                false
            }
        };
        if self.conn.hub.restarting() {
            b.text.insert_str(0, RESTART_WAITS);
        }
        (std::mem::take(&mut b.text), !ok)
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.conn.hub.leave(self.conn.slot);
        self.conn.leave(&mut self.b);
    }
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
fn serve_btw(hub: &Hub, session: &Session, name: &str, mut reader: BufReader<Stream>, mut stream: Stream) -> io::Result<()> {
    let mut line = Vec::new();
    let mut b = Bufs::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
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
            "tools/list" => mcp::result(&mut b.out, msg.id, &mcp::tools(true, false)),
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
    if cmd == "say" && hub::valid_name(&person) {
        // Read outside admission. An incomplete body must not hold the DB open.
        match arg.parse::<u64>() {
            Ok(n) => _ = io::Read::read_to_string(&mut io::Read::take(&mut reader, n), &mut body)?,
            Err(_) => _ = io::Read::read_to_string(&mut reader, &mut body)?,
        }
    }
    let Some(work) = hub.admit() else { return stream.write_all(b"error: collab is closing") };
    let done = match cmd {
        _ if !hub::valid_name(&person) => Err(format!("{person:?} is not a name: use 1 to 32 of a-z 0-9 _ -")),
        "say" => match body.trim() {
            "" => Err("nothing to say".into()),
            body => hub.post(&person, "say", body).map(|id| _ = write!(out, "#{id}")).map_err(|e| e.to_string()),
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
        // table, on this connection's handle, not the hub's lock (task 1078)
        "tables" => store::table_rows(&db).map(|t| t.iter().for_each(|(name, n)| _ = writeln!(out, "{name} {n}"))).map_err(|e| e.to_string()),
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
    let db = Database::open(&paths.dsn).map_err(other)?;
    Hub::new(Session::new(db).map_err(other)?).map_err(other)?.board(&mut out).map_err(other)?;
    Ok(out)
}

#[derive(Deserialize)]
struct Call<'a> {
    #[serde(borrow)]
    name: &'a str,
    #[serde(borrow, default)]
    arguments: Option<&'a RawValue>,
    /// What Claude Code says of the call: its `tool_use_id`.
    #[serde(borrow, default, rename = "_meta")]
    meta: Option<CallMeta<'a>>,
}

#[derive(Deserialize)]
struct CallMeta<'a> {
    #[serde(borrow, default, rename = "claudecode/toolUseId")]
    tool_use_id: Option<&'a str>,
}

#[derive(Deserialize)]
struct PostArgs<'a> {
    #[serde(borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    body: Cow<'a, str>,
    reply_to: Option<i64>,
}

#[derive(Deserialize)]
struct ReadArgs {
    before: Option<i64>,
}

#[derive(Deserialize)]
struct QueryArgs<'a> {
    #[serde(borrow)]
    sql: Cow<'a, str>,
}

#[derive(Deserialize)]
struct TitleArgs<'a> {
    #[serde(borrow)]
    title: Cow<'a, str>,
}

#[derive(Deserialize)]
struct MetricArgs<'a> {
    task: i64,
    #[serde(borrow)]
    name: Cow<'a, str>,
    value: f64,
    #[serde(borrow, default)]
    unit: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    note: Option<Cow<'a, str>>,
    /// The commit it was measured at, when not the branch's now (a before
    /// on the main branch's build): a sha or a ref.
    #[serde(borrow, default)]
    sha: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct WaitArgs {
    timeout_seconds: Option<u64>,
}

#[derive(Deserialize)]
struct TaskArgs<'a> {
    #[serde(borrow)]
    title: Cow<'a, str>,
    parent: Option<i64>,
    #[serde(borrow, default)]
    accept: Vec<Cow<'a, str>>,
    from: Option<i64>,
    #[serde(default)]
    claim: bool,
    at: Option<String>,
}

#[derive(Deserialize)]
struct IdArgs<'a> {
    id: i64,
    #[serde(borrow, default)]
    note: Option<Cow<'a, str>>,
    /// done: a png of the change on screen, in the member's worktree
    #[serde(borrow, default)]
    shot: Option<Cow<'a, str>>,
    /// drop: give the task back to the board, the note a handoff
    #[serde(default)]
    reopen: bool,
    /// done: the pull request the work is, in place of the member's branch
    pr: Option<i64>,
    /// done: the task made no commit, so nothing of it merges (task 988)
    #[serde(default)]
    no_commit: bool,
}

#[derive(Deserialize)]
struct RestartArgs<'a> {
    #[serde(borrow)]
    reason: Cow<'a, str>,
}

#[derive(Deserialize)]
struct ReviewArgs<'a> {
    id: i64,
    approve: bool,
    #[serde(borrow)]
    note: Cow<'a, str>,
    #[serde(borrow, default)]
    findings: Vec<Cow<'a, str>>,
    #[serde(borrow, default)]
    nits: Vec<Cow<'a, str>>,
    #[serde(borrow, default)]
    checked: Vec<Cow<'a, str>>,
    #[serde(default)]
    plan: bool,
}

#[derive(Deserialize)]
struct PollArgs<'a> {
    #[serde(borrow, default)]
    question: Cow<'a, str>,
    #[serde(borrow, default)]
    options: Vec<Cow<'a, str>>,
    close: Option<i64>,
}

#[derive(Deserialize)]
struct VoteArgs<'a> {
    id: i64,
    #[serde(borrow)]
    option: Cow<'a, str>,
    #[serde(borrow)]
    reason: Cow<'a, str>,
}

#[derive(Deserialize)]
struct Initialize<'a> {
    #[serde(borrow, rename = "protocolVersion")]
    protocol_version: &'a str,
}

#[derive(Deserialize)]
struct Cancelled<'a> {
    #[serde(borrow, rename = "requestId")]
    request_id: &'a RawValue,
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
/// A task done with no commit: its approval closes it (task 988).
const NO_COMMIT_END: &str = "\nIt is done; it made no commit, so nothing of it merges.";

/// A message as `reader` reads it new, or `None` when it is left out: its
/// own posts, and collab's notices of what it did itself (its task, claim,
/// done, ready, its own review…). Another's review notice comes without the task's title, which its
/// task and claim notices gave, and without its last line.
fn told<'a>(reader: &str, author: &str, kind: &str, body: &'a str) -> Option<Cow<'a, str>> {
    if author == reader {
        return None;
    }
    if author != SYSTEM {
        return Some(Cow::Borrowed(body));
    }
    let by_reader = body.strip_prefix('@').and_then(|b| b.strip_prefix(reader)).is_some_and(|b| b.starts_with(' '));
    if by_reader && matches!(kind, "task" | "claim" | "done" | "ready" | "drop" | "join" | "leave" | "restart" | "title" | "review" | "metric") {
        // a dropped connection reopened what it held: it did not do that itself
        if kind == "leave" && body.contains("; reopened task") {
            return Some(Cow::Borrowed(body));
        }
        // its restart's failed build or give-up comes back to it: only its ask is its own
        if kind == "restart" && !body[1 + reader.len()..].starts_with(" asks collab to restart") {
            return Some(Cow::Borrowed(body));
        }
        return None;
    }
    // another's work the reader neither reviews nor owns: what happened, not
    // the note or the findings, which its reviewer or owner reads whole; a
    // ready and a passed check not at all, as the merge or the review says it
    let others = !mentions(body, reader);
    match kind {
        "ready" if others => return None,
        "check" if others && body.starts_with('✓') => return None,
        // read's online line says who is there: a flapping connection's
        // joins and leaves are noise, but a leave that reopened tasks
        "join" if others => return None,
        "leave" if others && !body.contains("; reopened task") => return None,
        "done" if others => {
            // the note goes, though it runs over lines, or never closes
            let first = |s: &'a str| s.lines().next().unwrap_or_default();
            return Some(match first(body).find(" (") {
                Some(open) => match closing(&body[open + 1..]) {
                    Some(close) => Cow::Owned(format!("{}{}", &body[..open], first(&body[open + 2 + close..]))),
                    None => Cow::Borrowed(&body[..open]),
                },
                None => Cow::Borrowed(first(body)),
            });
        }
        "review" => {}
        _ => return Some(Cow::Borrowed(body)),
    }
    let body = if others { body.lines().next().unwrap_or_default() } else { body };
    // one that merges says so: its owner calls no ready
    let body = body.strip_suffix(APPROVED_END).or_else(|| body.strip_suffix(SENT_BACK_END)).unwrap_or(body);
    // "@bob approved task 7 by @alice (its title): note": the title goes
    let title = body.find(" by @").and_then(|at| {
        // the space after the owner's name, then the title in parentheses
        let open = at + 5 + body[at + 5..].find(' ')?;
        let rest = &body[open + 1..];
        if !rest.starts_with('(') {
            return None;
        }
        Some((open, open + 1 + closing(rest)?))
    });
    Some(match title {
        Some((open, close)) => Cow::Owned(format!("{}{}", &body[..open], &body[close + 1..])),
        None => Cow::Borrowed(body),
    })
}

/// Whether `body` names `who` as @who, not as the start of a longer name.
fn mentions(body: &str, who: &str) -> bool {
    body.match_indices('@')
        .any(|(at, _)| body[at + 1..].strip_prefix(who).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-')))
}

/// Where the ')' closing the '(' that `s` starts with is, if any.
fn closing(s: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether member `name` reads post `body` cut to its start: a long one by
/// a member, written to other `members` and not to `name` or @all; the
/// user's and collab's, and one that names no member (an `@derive` is
/// none), come whole.
fn aside(name: &str, members: &[String], author: &str, kind: &str, body: &str) -> bool {
    if author == SYSTEM || kind == "say" || body.len() <= ASIDE_BYTES {
        return false;
    }
    let (mut mine, mut others) = (false, false);
    hub::for_each_mention(body, |n| {
        if n == name || n == "all" {
            mine = true
        } else if members.iter().any(|m| m == n) {
            others = true
        }
    });
    others && !mine
}

/// A post `aside` cuts: its first line, at most `CATCH_UP_LINE` chars, and
/// how to read it whole.
fn aside_line(out: &mut String, id: i64, author: &str, kind: &str, body: &str) {
    let first = body.lines().next().unwrap_or_default();
    let cut = first.char_indices().nth(CATCH_UP_LINE).map_or(first.len(), |(i, _)| i);
    let _ = writeln!(out, "#{id} {author} [{kind}] {}… (to others: `read` before={} shows it whole)", first[..cut].trim_end(), id + 1);
}

/// Writes one message as a line of `out`; past `max` chars its body is cut
/// at its first line end or there.
fn line(out: &mut String, m: &Msg, max: usize) {
    let _ = write!(out, "#{} {} [{}] ", m.id, m.author, m.kind);
    let cut = m.body.char_indices().nth(max).map_or(m.body.len(), |(i, _)| i);
    if cut == m.body.len() {
        out.push_str(&m.body);
    } else {
        let end = m.body[..cut].find('\n').unwrap_or(cut);
        out.push_str(m.body[..end].trim_end());
        out.push('…');
    }
    out.push('\n');
}

fn args<'a, T: Deserialize<'a>>(raw: Option<&'a RawValue>) -> Result<T, serde_json::Error> {
    serde_json::from_str(raw.map_or("{}", RawValue::get))
}

impl Conn {
    fn write(&self, buf: &[u8]) {
        let Some(w) = &self.writer else { return };
        let mut w = w.lock().unwrap_or_else(|e| e.into_inner());
        let _ = w.write_all(buf);
    }

    fn handle(&self, line: &[u8], jobs: &mpsc::Sender<WaitJob>, b: &mut Bufs) {
        let msg: mcp::Message = match serde_json::from_slice(line) {
            Ok(m) => m,
            Err(e) => {
                let _ = write!(b.scratch, "{e}");
                mcp::error(&mut b.out, None, mcp::PARSE_ERROR, &b.scratch);
                b.scratch.clear();
                return;
            }
        };
        let Some(method) = msg.method else { return }; // a reply: we send no requests
        let id = msg.id;
        match method {
            "initialize" => initialize(&self.session, &self.name, self.managed, id, msg.params, b),
            "ping" => mcp::result(&mut b.out, id, "{}"),
            "tools/list" => mcp::result(&mut b.out, id, &mcp::tools(self.managed, self.codex)),
            "tools/call" => self.call(id, msg.params, jobs, b),
            "notifications/cancelled" => {
                if let Ok(c) = args::<Cancelled>(msg.params) {
                    let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((nr, pid)) = pending.as_ref()
                        && pid == c.request_id.get()
                    {
                        self.hub.cancel_wait(self.slot, *nr);
                    }
                }
            }
            _ if method.starts_with("notifications/") => {}
            _ => mcp::error(&mut b.out, id, mcp::METHOD_NOT_FOUND, "method not found"),
        }
    }

    fn call(&self, id: Option<&RawValue>, params: Option<&RawValue>, jobs: &mpsc::Sender<WaitJob>, b: &mut Bufs) {
        let id_str = id.map_or("null", RawValue::get);
        let call: Call = match args(params) {
            Ok(c) => c,
            Err(e) => {
                let _ = write!(b.scratch, "{e}");
                mcp::error(&mut b.out, id, mcp::INVALID_PARAMS, &b.scratch);
                b.scratch.clear();
                return;
            }
        };
        b.text.clear();
        let ok = match self.tool(call, id_str, Some(jobs), None, b) {
            Ok(Some(ok)) => ok,
            Ok(None) => return, // `wait` answers from its own thread
            Err(e) => {
                b.text.clear();
                b.text.push_str(&e);
                false
            }
        };
        if self.hub.restarting() {
            b.text.insert_str(0, RESTART_WAITS);
        }
        mcp::tool_text(&mut b.out, id_str, &b.text, !ok);
    }

    /// Runs one tool, its answer in `b.text`. Ok(Some(false)) is a refusal
    /// the member should read; Err is a malformed call.
    /// `jobs` takes a wait; none for a `Local` member, which collab runs.
    /// `stop`, a `Local` member's /stop, stops a fetch that `done` waits on.
    fn tool(&self, call: Call, id: &str, jobs: Option<&mpsc::Sender<WaitJob>>, stop: Option<&AtomicBool>, b: &mut Bufs) -> Result<Option<bool>, String> {
        let bad = |e: serde_json::Error| format!("bad arguments for {}: {e}", call.name);
        let db = |e: stoolap::Error| format!("database error: {e}");
        match call.name {
            "read" => {
                let a: ReadArgs = args(call.arguments).map_err(bad)?;
                match a.before {
                    Some(before) => self.older(before, &mut b.text),
                    None => self.digest(&mut b.text),
                }
                .map_err(db)?;
                Ok(Some(true))
            }
            "post" => {
                let a: PostArgs = args(call.arguments).map_err(bad)?;
                if !mcp::KINDS.contains(&&*a.kind) {
                    return Err(format!("kind must be one of {}", mcp::KINDS.join(", ")));
                }
                if a.body.trim().is_empty() {
                    return Err("body is empty".into());
                }
                // a reply as the person's is: it names and quotes its post,
                // and wakes the post's author only (GitHub #1)
                let body = match a.reply_to {
                    Some(id) => {
                        let mut m = Vec::new();
                        self.session.messages_before(id + 1, 1, &mut m).map_err(db)?;
                        let Some(m) = m.pop().filter(|m| m.id == id) else {
                            return Err(format!("reply_to: there is no message #{id}"));
                        };
                        Cow::Owned(hub::reply(&m.author, id, &m.body, &self.name, a.body.trim()))
                    }
                    None => a.body,
                };
                let seen = self.seen();
                let Some(n) = self.hub.post_unless_behind(&self.name, &a.kind, &body, seen).map_err(db)? else {
                    // someone wrote since this member last read, to it or on
                    // what it posts about: show it first; it is marked read,
                    // so posting again goes through
                    b.text.push_str(
                        "Not posted: the group has new messages since your last read that bear on it \
                         (to you, answering the same message, or on the same task). They are below, \
                         now marked read: no read call is needed. Read them; then post again, changed or as it was, or not at all if they made it moot.\n\n",
                    );
                    self.news(&mut b.text).map_err(db)?;
                    return Ok(Some(false));
                };
                let _ = write!(b.text, "posted #{n}");
                // what others wrote meanwhile, so the poster stays current;
                // when its last read was just before this post there is none
                if self.seen() >= n - 1 {
                    self.seen.fetch_max(n, Ordering::AcqRel);
                    self.hub.set_seen(self.slot, n);
                    return Ok(Some(true));
                }
                let at = b.text.len();
                b.text.push_str("\n\nNew in the group since your last read:\n");
                let head = b.text.len();
                self.news(&mut b.text).map_err(db)?;
                if b.text.len() == head {
                    b.text.truncate(at);
                }
                Ok(Some(true))
            }
            "wait" => {
                let a: WaitArgs = args(call.arguments).map_err(bad)?;
                // collab runs this member: a wait would keep its turn going,
                // and every wake queued behind it (Fable review, #4699)
                let Some(jobs) = jobs.filter(|_| !self.managed) else {
                    b.text.push_str(MANAGED_WAIT);
                    return Ok(Some(false));
                };
                let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                if pending.is_some() {
                    return Err("a wait is already pending".into());
                }
                let nr = self.waits.fetch_add(1, Ordering::Relaxed) + 1;
                *pending = Some((nr, id.to_owned()));
                let secs = a.timeout_seconds.unwrap_or(600).clamp(1, 3600);
                let job = WaitJob { nr, id: id.to_owned(), timeout: Duration::from_secs(secs) };
                if jobs.send(job).is_err() {
                    *pending = None;
                    return Err("the connection is closing".into());
                }
                Ok(None)
            }
            "task" => {
                let a: TaskArgs = args(call.arguments).map_err(bad)?;
                let title = a.title.trim();
                if title.is_empty() {
                    return Err("title is empty".into());
                }
                // a subtask goes under a task still on the board, one level deep
                if let Some(p) = a.parent {
                    match self.hub.write(|s| s.task(p)).map_err(db)? {
                        Some((.., Some(pp))) => return Err(format!("task {p} is itself part of task {pp}: add this one under task {pp}")),
                        Some((status, ..)) if status == "open" || status == "claimed" || status == "review" => {}
                        Some((status, ..)) => return Err(format!("task {p} is {status}: a subtask goes under a task on the board")),
                        None => return Err(format!("there is no task {p}")),
                    }
                }
                let accept: Vec<&str> = a.accept.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
                if accept.iter().any(|c| c.contains('\n')) {
                    return Err("an accept criterion is one line".into());
                }
                // scheduled: off the board until then, held for this member
                // when it claims it
                let due = match a.at.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(s) => Some(
                        hub::parse_due(s, chrono::Local::now())
                            .ok_or_else(|| format!("at {s:?}: not a time to come: \"18:00\", \"2026-12-08 18:00\" or \"+30m\", \"+2h\", \"+1d\""))?,
                    ),
                    None => None,
                };
                let seen = self.seen();
                // the message it comes from, named in its title as the
                // group names one: "(from #N)", once when it names it already
                let title = match a.from {
                    Some(m) if m < 1 || m > seen => return Err(format!("message {m} is not one you have read")),
                    Some(m) if title.contains(&format!("(from #{m})")) => Cow::Borrowed(title),
                    Some(m) => Cow::Owned(format!("{title} (from #{m})")),
                    None => Cow::Borrowed(title),
                };
                // someone wrote since its last read, before its own notice
                let others = self.hub.said_since(&self.name, seen);
                // an open task from a non-writer wakes the writer with the
                // least in hand, unless its title names whom it is for
                let wake = match a.claim || due.is_some() || self.hub.addresses(&title) || self.hub.role(&self.name) == Some(Role::Writer) {
                    true => None,
                    false => taker(&self.hub, &self.name, true),
                };
                let due = due.map(|at| (at, a.claim.then_some(self.name.as_str())));
                let Some(n) = self.hub.add_task_due(&title, &self.name, a.parent, &accept, seen, due, wake.as_deref(), &mut b.scratch).map_err(db)? else {
                    b.text.push_str(
                        "Not added: the group has new messages since your last read that bear on it \
                         (to you, from the same message, or on the same task); someone may \
                         have taken this work already. They are below, now marked read: no read call \
                         is needed. Read them; then add the task again, or not \
                         at all if it is there.\n\n",
                    );
                    self.news(&mut b.text).map_err(db)?;
                    return Ok(Some(false));
                };
                let _ = write!(b.text, "added task {n}");
                if let Some((at, _)) = due {
                    let _ = write!(b.text, ", scheduled for {}: collab wakes you then", hub::local_time(at));
                }
                // claimed as a claim call claims it, its answer after this one
                let done = if a.claim && due.is_none() {
                    b.text.push_str("; ");
                    let id_arg = RawValue::from_string(format!("{{\"id\":{n}}}")).map_err(bad)?;
                    self.tool(Call { name: "claim", arguments: Some(&id_arg), meta: None }, id, jobs, stop, b)?
                } else {
                    Some(true)
                };
                // what others wrote meanwhile, so it stays current
                if others {
                    let at = b.text.len();
                    b.text.push_str("\n\nNew in the group since your last read:\n");
                    let head = b.text.len();
                    self.news(&mut b.text).map_err(db)?;
                    if b.text.len() == head {
                        b.text.truncate(at);
                    }
                }
                Ok(done)
            }
            "claim" | "done" => {
                let a: IdArgs = args(call.arguments).map_err(bad)?;
                let claim = call.name == "claim";
                let note = a.note.as_deref().map(str::trim).filter(|n| !n.is_empty());
                if !claim && note.is_none() {
                    return Err("note is empty".into());
                }
                // a path in the member's worktree, or an absolute one
                let shot = a.shot.as_deref().map(str::trim).filter(|s| !claim && !s.is_empty());
                let shot = match shot {
                    Some(s) => {
                        let from = self.data.join("worktrees").join(&self.name).join(s);
                        if from.extension().is_none_or(|e| e != "png") || !from.is_file() {
                            return Err(format!("shot {s}: not a png file"));
                        }
                        // a copy, as the branch's file may change before the review
                        let dir = self.data.join("shots");
                        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                        let to = dir.join(format!("task-{}-{secs}.png", a.id));
                        std::fs::create_dir_all(&dir).and_then(|()| std::fs::copy(&from, &to)).map_err(|e| format!("shot {s}: {e}"))?;
                        Some(to)
                    }
                    None => None,
                };
                // a task is finished once its subtasks are
                if !claim {
                    let mut parts = Vec::new();
                    self.hub.write(|s| s.parts(a.id, &mut parts)).map_err(db)?;
                    if !parts.is_empty() {
                        let ids: Vec<String> = parts.iter().map(i64::to_string).collect();
                        let _ = write!(b.text, "task {} is not finished: its subtasks {} are still on the board", a.id, ids.join(", "));
                        return Ok(Some(false));
                    }
                }
                // a task that made no commit: its reviewer checks its result,
                // and its approval merges nothing (task 988)
                let none = !claim && a.no_commit;
                if none && a.pr.is_some() {
                    b.text.push_str("a pull request is a commit: call done with pr or with no_commit, not both");
                    return Ok(Some(false));
                }
                // the work as a pull request: its head, fetched, in place of
                // the member's branch; a task done as one before is it again
                let pr = match (claim || none, a.pr) {
                    (true, _) => None,
                    (false, Some(n)) => Some(n),
                    (false, None) => self.hub.write(|s| s.pr(a.id)).map_err(db)?,
                };
                let branch = match pr {
                    Some(n) => {
                        let r = format!("refs/collab/pr/{n}");
                        let fetch = format!("PR #{n}: git fetch origin pull/{n}/head");
                        let ran = git_within(&self.root, &["fetch", "--quiet", "origin", &format!("+pull/{n}/head:{r}")], FETCH_TIME, stop);
                        if ran != Ran::Ok {
                            let _ = match ran {
                                Ran::Late => write!(b.text, "{fetch} took more than {} s and was stopped. Call done again.", FETCH_TIME.as_secs()),
                                Ran::Stopped => write!(b.text, "{fetch} was stopped by /stop. Call done again."),
                                Ran::Left(g) => write!(
                                    b.text,
                                    "{fetch} did not end, and collab could not stop all of it: process group {g} can still run. \
                                     Stop that group before you call done again."
                                ),
                                Ran::Ok | Ran::Failed => write!(b.text, "{fetch} failed"),
                            };
                            return Ok(Some(false));
                        }
                        r
                    }
                    None => format!("collab/{}", self.name),
                };
                // done again on a done task: the branch changed after its
                // approval, and the reviewer sees only what changed since
                let mut since = None;
                // and the git command that shows its reviewer that change
                let mut changed: Option<Vec<String>> = None;
                // the project's check and the task's own, run on what was done
                // with no commit, only the task's own: the project's has no change to check
                let check = if claim { None } else { task_checks(&self.hub, &self.data, a.id, !none) };
                // a rebase that changed none of the branch's own lines keeps
                // its approval once the check passes: no reviewer
                let mut carry = false;
                if !claim
                    && let Some((status, ..)) = self.hub.write(|s| s.task(a.id)).map_err(db)?
                    && status == "done"
                {
                    if none {
                        let _ = write!(b.text, "task {} is done: with no commit, nothing of it is left to merge", a.id);
                        return Ok(Some(false));
                    }
                    let commit = git(&self.root, &["rev-parse", "--verify", "--quiet", &branch]);
                    // a PR's approval is its task's, not the member's branch's
                    let approved = match pr {
                        Some(_) => self.hub.done_at(a.id),
                        None => self.hub.approved_at(&self.name),
                    };
                    if let (Some(approved), Some(commit)) = (approved, commit) {
                        if approved == commit || patch_id(&self.root, &approved).is_some_and(|p| Some(p) == patch_id(&self.root, &commit)) {
                            let next = pr.map_or("call ready".into(), |n| format!("PR #{n} merges on GitHub"));
                            let _ = write!(b.text, "task {} is done and {branch} has not changed since its approval: {next}", a.id);
                            return Ok(Some(false));
                        }
                        let base = main_at(&self.root);
                        since = Some(format!(
                            "approved at {}; only what changed since: git range-diff {base}..{} {base}..{}",
                            &approved[..approved.len().min(7)],
                            &approved[..approved.len().min(7)],
                            &commit[..commit.len().min(7)]
                        ));
                        // range-diff names a commit added on top, not its patch
                        changed = Some(match git(&self.root, &["merge-base", "--is-ancestor", &approved, &commit]) {
                            Some(_) => vec!["diff".into(), format!("{approved}..{commit}")],
                            None => vec!["range-diff".into(), format!("{base}..{approved}"), format!("{base}..{commit}")],
                        });
                        carry = check.is_some() && own_lines(&self.root, &approved).is_some_and(|l| Some(l) == own_lines(&self.root, &commit));
                    }
                }
                // done again in review: a fix, for the same reviewer, who
                // reads what changed since
                let mut keep = None;
                // done before with no commit: no commit to read the change since
                let prev = if claim { None } else { self.hub.done_at(a.id) };
                let was_none = !claim && prev.is_none() && self.hub.write(|s| s.no_commit(a.id)).map_err(db)?;
                if prev.is_some() || was_none {
                    let mut held = Vec::new();
                    self.hub.write(|s| s.held(&mut held)).map_err(db)?;
                    if let Some(h) = held.into_iter().find(|h| h.id == a.id && h.review && h.owner == self.name) {
                        match (&prev, none) {
                            (None, true) => since = Some("done before with no commit, and again with none".into()),
                            (Some(p), true) => since = Some(format!("done before at {}; now with no commit", &p[..p.len().min(7)])),
                            (None, false) => since = Some("done before with no commit; it has a commit now".into()),
                            (Some(prev), false) => {
                                let commit = git(&self.root, &["rev-parse", "--verify", "--quiet", &branch]).unwrap_or_default();
                                let (p, c) = (&prev[..prev.len().min(7)], &commit[..commit.len().min(7)]);
                                if commit == *prev {
                                    let _ = write!(b.text, "task {} is in review at {p} and {branch} has not changed since: its review goes on", a.id);
                                    return Ok(Some(false));
                                }
                                since = Some(format!("done before at {p}; what changed since: git diff {p}..{c}"));
                                changed = Some(vec!["diff".into(), format!("{prev}..{commit}")]);
                            }
                        }
                        keep = h.reviewer;
                    }
                }
                // done again after a send-back: who sent it back reviews the
                // fix, and reads only what changed since; the whole change
                // again was 22k tokens of a reviewer's context (task 779)
                if !claim
                    && keep.is_none()
                    && changed.is_none()
                    && (prev.is_some() || was_none)
                    && let Some(back) = self.hub.write(|s| s.sent_back_by(a.id)).map_err(db)?
                    && back.by != self.name
                {
                    // a member no more in the group: another reviews the
                    // whole change, told where the findings are (task 984)
                    let here = self.hub.members().contains(&back.by);
                    let by = if here { String::new() } else { format!(" by @{}: read #{} for the findings", back.by, back.msg) };
                    // the commit it sent back, not a failed check's since
                    let prev = back.sha.or(prev);
                    let commit = git(&self.root, &["rev-parse", "--verify", "--quiet", &branch]);
                    let read = match (&prev, commit) {
                        // with no commit before or now, there is no change since to read
                        _ if none => {
                            since = Some(format!("sent back{by}; it made no commit"));
                            None
                        }
                        (None, _) => {
                            since = Some(format!("sent back{by} when it made no commit; it has a commit now"));
                            None
                        }
                        (Some(_), None) => None,
                        (Some(prev), Some(commit)) => {
                            let (p, c) = (&prev[..prev.len().min(7)], &commit[..commit.len().min(7)]);
                            // a rebase since: range-diff, as after an approval; the
                            // same commit, an answer to the findings: no code to read
                            Some(match git(&self.root, &["merge-base", "--is-ancestor", prev, &commit]) {
                                _ if commit == *prev => {
                                    since = Some(format!("sent back at {p}{by}; its code has not changed since"));
                                    vec!["diff".into(), format!("{prev}..{commit}")]
                                }
                                Some(_) => {
                                    since = Some(format!("sent back at {p}{by}; what changed since: git diff {p}..{c}"));
                                    vec!["diff".into(), format!("{prev}..{commit}")]
                                }
                                None => {
                                    let base = main_at(&self.root);
                                    since = Some(format!("sent back at {p}{by}; what changed since: git range-diff {base}..{p} {base}..{c}"));
                                    vec!["range-diff".into(), format!("{base}..{prev}"), format!("{base}..{commit}")]
                                }
                            })
                        }
                    };
                    if here {
                        (changed, keep) = (read, Some(back.by));
                    }
                }
                b.scratch.clear();
                let title = &mut b.scratch;
                let mut reviewer = None;
                // taken before the writer lock, which members() takes too
                let crew = (!claim).then(|| Crew::of(&self.hub));
                // no member to review it: the person does, if collab runs
                // the group for one; a check's pass alone approves nothing
                // then (feedback #6639)
                let person = self.hub.person();
                let refused = self
                    .hub
                    .write(|s| match claim {
                        true => s.claim(a.id, &self.name, title),
                        false => {
                            if keep.is_some() {
                                reviewer.clone_from(&keep);
                            } else if !carry && let Some(crew) = &crew {
                                reviewer = pick_reviewer(s, crew, Role::Reviewer, &self.name, "")?.or(person);
                            }
                            s.done_as(a.id, &self.name, note, reviewer.as_deref(), none, title)
                        }
                    })
                    .map_err(db)?;
                match refused {
                    None => {
                        // the title was in the task and claim notices; done gives the note
                        let title = std::mem::take(&mut b.scratch);
                        let verb = if claim { "claimed" } else { "finished" };
                        // what the review approves is the branch as it is now
                        let head = if claim || none { None } else { git(&self.root, &["rev-parse", "--verify", "--quiet", &branch]) };
                        // with no commit, the task's own checks run on the main branch
                        let check_at = if none { git(&self.root, &["rev-parse", "--verify", "--quiet", "HEAD"]) } else { head.clone() };
                        let _ = write!(b.scratch, "@{} {verb} task {}", self.name, a.id);
                        if claim {
                            let _ = write!(b.scratch, ": {title}");
                        }
                        // the commit, said by collab: a note need not name it, nor name it wrong
                        if let Some(c) = &head {
                            let _ = write!(b.scratch, " at {}", &c[..c.len().min(7)]);
                        }
                        if let Some(n) = pr {
                            let _ = write!(b.scratch, " as PR #{n}");
                            self.hub.write(|s| s.set_pr(a.id, n)).map_err(db)?;
                        }
                        if let Some(n) = note {
                            let _ = write!(b.scratch, " ({n})");
                        }
                        // with a check, its pass wakes the reviewer, once
                        let checked = check.is_some() && check_at.is_some() && !carry;
                        let step = match (claim, checked || carry, &reviewer) {
                            (true, ..) => None,
                            (false, true, _) => Some("done.check"),
                            (false, false, Some(_)) => Some("done.review"),
                            (false, false, None) => Some("done.alone"),
                        };
                        let about = About { sha: head.clone(), whom: reviewer.clone(), ..About::of(&self.name, Some(a.id), step) };
                        if claim {
                            self.hub.notice_to(call.name, &b.scratch, None, about).map_err(db)?;
                        } else {
                            if let Some(r) = &reviewer {
                                if checked {
                                    let _ = write!(b.scratch, "; @{r} reviews it once its check passes");
                                } else {
                                    let _ = write!(b.scratch, "; {}", reviews(&self.hub, r, a.id));
                                }
                                if let Some(s) = &since {
                                    let _ = write!(b.scratch, " (it was {s})");
                                }
                                if none {
                                    b.scratch.push_str("\nThis task made no commit: check its result, not a diff.");
                                    // the branch's other work is its own tasks' (fable #10181)
                                    let ahead = git(&self.root, &["log", "--format=%h", &format!("HEAD..{branch}")]).unwrap_or_default();
                                    let ahead: Vec<&str> = ahead.split_whitespace().collect();
                                    if !ahead.is_empty() {
                                        let _ = write!(
                                            b.scratch,
                                            "\n{branch} has {} commit(s) not merged ({}): its owner says they are not this task's. Send it back if one is.",
                                            ahead.len(),
                                            ahead.join(" ")
                                        );
                                    }
                                }
                                // what the reviewer checks it against
                                let accept = self.hub.write(|s| s.accept(a.id)).map_err(db)?;
                                for c in accept.lines() {
                                    let _ = write!(b.scratch, "\n- accept: {c}");
                                }
                            }
                            if carry {
                                b.scratch.push_str("; its rebase changed none of its own lines since its approval: collab runs its check, and the approval carries over once that passes");
                            } else if checked && reviewer.is_none() {
                                b.scratch.push_str("; collab runs its check, and approves it once that passes");
                            }
                            if let Some(to) = &shot {
                                let _ = write!(b.scratch, "\nshot: {}", to.display());
                            }
                            let wake = if checked { None } else { reviewer.as_deref() };
                            self.hub.notice_to("done", &b.scratch, wake, about).map_err(db)?;
                        }
                        // alone, a finished task is approved as it is, or
                        // once its check passes
                        if let Some(c) = head {
                            self.hub.set_done_at(a.id, &c).map_err(db)?;
                            // what its reviewer's read carries once it is woken:
                            // now, or when the check passes
                            if let Some(r) = &reviewer {
                                let args = changed.unwrap_or_else(|| vec!["diff".into(), format!("{}...{c}", main_at(&self.root))]);
                                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                                if let Some(diff) = change(&self.root, &args) {
                                    self.hub.set_change(a.id, r, diff, format!("git {}", args.join(" ")), !checked);
                                }
                            }
                            if reviewer.is_none() && !carry && check.is_none() {
                                self.hub.set_approved(&self.name, &c).map_err(db)?;
                            }
                            if let Some(cmd) = check {
                                run_check(self.hub.clone(), self.root.clone(), self.data.clone(), a.id, c, cmd, self.name.clone(), reviewer.clone(), carry);
                            }
                        } else if none {
                            // done_as kept it with no done commit, as its review opened
                            self.hub.forget_done_at(a.id);
                            // an earlier done's diff is not this one's
                            self.hub.forget_change(a.id);
                            if let (Some(c), Some(cmd)) = (check_at, check) {
                                run_check(self.hub.clone(), self.root.clone(), self.data.clone(), a.id, c, cmd, self.name.clone(), reviewer.clone(), false);
                            }
                        }
                        // with no reviewer it is done now: it left the board
                        if !claim && reviewer.is_none() {
                            parts_finished(&self.hub, &self.root, a.id).map_err(db)?;
                        }
                        let _ = write!(b.text, "{verb} task {}", a.id);
                        // what the one who held it before left
                        let handoff = if claim { self.hub.write(|s| s.handoff(a.id)).map_err(db)? } else { String::new() };
                        if !handoff.is_empty() {
                            let _ = write!(b.text, "\n{handoff}");
                        }
                        if let Some(r) = &reviewer {
                            let _ = write!(b.text, "; @{r} reviews it, you hear back when it is done");
                        }
                        let mut held = Vec::new();
                        self.hub.write(|s| s.held(&mut held)).map_err(db)?;
                        overlap(&self.root, &self.name, &self.hub.members(), &held, &mut b.text);
                        Ok(Some(true))
                    }
                    Some(Refusal::NoSuchTask) => {
                        let _ = write!(b.text, "there is no task {}", a.id);
                        Ok(Some(false))
                    }
                    Some(Refusal::Held { status, owner }) => {
                        let _ = write!(b.text, "task {} is {status}", a.id);
                        if let Some(o) = owner {
                            let _ = write!(b.text, " by @{o}");
                        }
                        Ok(Some(false))
                    }
                }
            }
            "drop" => {
                let a: IdArgs = args(call.arguments).map_err(bad)?;
                let Some(reason) = a.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) else {
                    return Err("note is empty: say why".into());
                };
                b.scratch.clear();
                let title = &mut b.scratch;
                // reopened, the note is a handoff: what was tried, what is next
                // with where its work so far is, which a note may forget
                let refused = match a.reopen {
                    true => {
                        let handoff = format!("@{0} gave it back; its work so far is on collab/{0} unless merged:\n{reason}", self.name);
                        self.hub.write(|s| s.hand_off(a.id, &self.name, &handoff, title))
                    }
                    false => self.hub.write(|s| s.drop_task(a.id, &self.name, reason, title)),
                };
                match refused.map_err(db)? {
                    None => {
                        self.hub.forget_change(a.id);
                        let title = std::mem::take(&mut b.scratch);
                        let verb = if a.reopen { "gave back" } else { "dropped" };
                        let _ = write!(b.scratch, "@{} {verb} task {} ({title}): {reason}", self.name, a.id);
                        let to = if a.reopen { back_taker(&self.hub, &self.name, &mut b.scratch) } else { None };
                        let about = About { whom: to.clone(), ..About::of(&self.name, Some(a.id), Some(if a.reopen { "drop.give" } else { "drop.drop" })) };
                        self.hub.notice_to("drop", &b.scratch, to.as_deref(), about).map_err(db)?;
                        if !a.reopen {
                            parts_finished(&self.hub, &self.root, a.id).map_err(db)?;
                        }
                        let _ = write!(b.text, "{verb} task {}", a.id);
                        Ok(Some(true))
                    }
                    Some(Refusal::NoSuchTask) => {
                        let _ = write!(b.text, "there is no task {}", a.id);
                        Ok(Some(false))
                    }
                    Some(Refusal::Held { status, owner }) => {
                        let _ = write!(b.text, "task {} is {status}", a.id);
                        if let Some(o) = owner {
                            let _ = write!(b.text, " by @{o}");
                        }
                        b.text.push_str(": only its owner drops a claimed task, only its author an open one");
                        Ok(Some(false))
                    }
                }
            }
            "review" => {
                let a: ReviewArgs = args(call.arguments).map_err(bad)?;
                let note = a.note.trim();
                if note.is_empty() {
                    return Err("note is empty".into());
                }
                let findings: Vec<&str> = a.findings.iter().map(|f| f.trim()).filter(|f| !f.is_empty()).collect();
                let nits: Vec<&str> = a.nits.iter().map(|f| f.trim()).filter(|f| !f.is_empty()).collect();
                let checked: Vec<&str> = a.checked.iter().map(|f| f.trim()).filter(|f| !f.is_empty()).collect();
                // a finding is what must change before a merge, a nit what
                // could be better: only findings cost the owner a round
                if !a.approve && findings.is_empty() {
                    return Err(
                        "a send-back needs a finding: what must change before it merges. A remark it can merge without is a nit: approve it with nits".into()
                    );
                }
                if a.approve && !findings.is_empty() {
                    return Err("findings must change before a merge: send it back with them, or give them as nits if it can merge as it is".into());
                }
                if a.plan {
                    return review_plan(&self.hub, &self.name, a.id, a.approve, note, &findings, &nits, &mut b.text).map_err(db).map(Some);
                }
                review(&self.hub, &self.root, &self.data, &self.name, a.id, a.approve, note, &findings, &checked, &nits, &mut b.text).map_err(db).map(Some)
            }
            "ready" => self.ready(&mut b.text, &mut b.scratch).map_err(db).map(Some),
            // a measurement kept with its task and its commit, said with the
            // first of its name, so a review sees what changed (poll 11)
            "metric" => {
                let a: MetricArgs = args(call.arguments).map_err(bad)?;
                let name = a.name.trim();
                if name.is_empty() || name.contains('\n') {
                    return Err("name is empty or more than one line".into());
                }
                if !a.value.is_finite() {
                    return Err("value is not a number".into());
                }
                let unit = a.unit.as_deref().map(str::trim).filter(|u| !u.is_empty());
                let note = a.note.as_deref().map(str::trim).filter(|n| !n.is_empty());
                if self.hub.write(|s| s.task(a.task)).map_err(db)?.is_none() {
                    let _ = write!(b.text, "there is no task {}", a.task);
                    return Ok(Some(false));
                }
                let sha = a.sha.as_deref().map(str::trim).filter(|s| !s.is_empty());
                // none: the work's commit as now, a PR task's its fetched head
                let at = match (sha, self.hub.write(|s| s.pr(a.task)).map_err(db)?) {
                    (Some(s), _) => format!("{s}^{{commit}}"),
                    (None, Some(n)) => format!("refs/collab/pr/{n}"),
                    (None, None) => format!("collab/{}", self.name),
                };
                let head = git(&self.root, &["rev-parse", "--verify", "--quiet", "--short=7", &at]);
                if head.is_none()
                    && let Some(s) = sha
                {
                    let _ = write!(b.text, "sha {s}: no such commit in the repository");
                    return Ok(Some(false));
                }
                let (first, n) = self.hub.add_metric(a.task, &self.name, name, a.value, unit, head.as_deref(), note).map_err(db)?;
                let unit = unit.map_or(String::new(), |u| format!(" {u}"));
                let mut said = format!("{name} {}{unit}", a.value);
                if n > 1 {
                    let _ = write!(said, " (first {first}{unit}, {n} measured)");
                }
                b.scratch.clear();
                let _ = write!(b.scratch, "@{} measured task {}", self.name, a.task);
                if let Some(h) = &head {
                    let _ = write!(b.scratch, " at {h}");
                }
                let _ = write!(b.scratch, ": {said}");
                if let Some(n) = note {
                    let _ = write!(b.scratch, ": {n}");
                }
                let about = About { sha: head, ..About::of(&self.name, Some(a.task), None) };
                self.hub.notice_to("metric", &b.scratch, None, about).map_err(db)?;
                let _ = write!(b.text, "measured task {}: {said}", a.task);
                Ok(Some(true))
            }
            // the members name the session by its work, the user's /rename
            // name before it
            "title" => {
                let a: TitleArgs = args(call.arguments).map_err(bad)?;
                let title = a.title.trim();
                if title.is_empty() || title.contains('\n') {
                    return Err("title is empty or more than one line".into());
                }
                if let Some(name) = std::fs::read_to_string(self.data.join(crate::tui::NAME_FILE)).ok().filter(|n| !n.trim().is_empty()) {
                    let _ = write!(b.text, "the user named this session \"{}\" with /rename: it keeps that name", name.trim());
                    return Ok(Some(false));
                }
                std::fs::write(self.data.join(crate::tui::TITLE_FILE), title).map_err(|e| e.to_string())?;
                let _ = write!(b.text, "the session is named \"{title}\"");
                Ok(Some(true))
            }
            // a Codex member's way in: the TUI sees the call and starts its
            // next turn in plan mode; the marker keeps the mode across a
            // restart before the plan is posted
            "plan_mode" if self.codex => {
                let file = crate::paths::planning_file(&self.data, &self.name);
                // in plan mode already (a plan sent back): no next turn
                // comes, so this one writes the plan (task 954)
                if file.exists() {
                    b.text.push_str("You are in plan mode already. Write the plan now.");
                    return Ok(Some(true));
                }
                if let Err(e) = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, "")) {
                    let _ = write!(b.text, "plan_mode refused: collab cannot keep the plan mode: {e}");
                    return Ok(Some(false));
                }
                b.text.push_str("collab starts your next turn in plan mode: end this turn now");
                Ok(Some(true))
            }
            // a Codex member's turn checks its permission before the call
            // (permit::decide); a Claude member's call runs only as collab
            // allowed it, once, with the input the person saw
            // (rules::hook asks collab of each)
            "move_lines" => {
                let input: serde_json::Value = args(call.arguments).map_err(bad)?;
                let raw = call.arguments.map_or("{}", RawValue::get);
                let tree = self.data.join("worktrees").join(&self.name);
                let said = if !self.managed {
                    Err("Move Lines works only for a member collab runs, in its main turn.".to_owned())
                } else if self.codex {
                    let never = AtomicBool::new(false);
                    crate::move_lines::call(&self.data, &self.name, raw, stop.unwrap_or(&never))
                } else if let Some(why) = crate::rules::refusal(&self.data, Some(&self.name), "mcp__collab__move_lines", &input, &tree, false, false) {
                    Err(why)
                } else {
                    let id = call.meta.and_then(|m| m.tool_use_id).unwrap_or_default();
                    crate::move_lines::call_allowed(&self.data, &self.name, id, &input, raw)
                };
                match said {
                    Ok(said) => b.text.push_str(&said),
                    Err(why) => {
                        let _ = write!(b.text, "move_lines refused: {why}");
                        return Ok(Some(false));
                    }
                }
                Ok(Some(true))
            }
            "query" => {
                let a: QueryArgs = args(call.arguments).map_err(bad)?;
                match self.session.query(&a.sql, READ_BYTES, &mut b.text) {
                    Ok(()) => Ok(Some(true)),
                    Err(e) => {
                        b.text.clear();
                        b.text.push_str(&e);
                        Ok(Some(false))
                    }
                }
            }
            "poll" => {
                let a: PollArgs = args(call.arguments).map_err(bad)?;
                if let Some(id) = a.close {
                    return self.hub.close_poll(id, &self.name, false, &mut b.text).map_err(db).map(Some);
                }
                let question = a.question.trim();
                // None of these is added anyway: two others at least
                let options: Vec<&str> = a.options.iter().map(|o| o.trim()).filter(|o| !o.is_empty() && !o.eq_ignore_ascii_case(crate::hub::NONE)).collect();
                if question.is_empty() || options.len() < 2 || options.iter().any(|o| o.contains('\n')) {
                    return Err("a poll needs a question and at least two options, each on one line".into());
                }
                let seen = self.seen();
                let Some(n) = self.hub.open_poll(&self.name, question, &options, seen, &mut b.scratch).map_err(db)? else {
                    b.text.push_str("Not opened: the group has new messages since your last read. They are below, now marked read: no read call is needed. Read them; then open it again, or not at all.\n\n");
                    self.news(&mut b.text).map_err(db)?;
                    return Ok(Some(false));
                };
                let _ = write!(b.text, "opened poll {n}; everyone is woken to vote. Vote yourself with vote({n}, option, reason).");
                Ok(Some(true))
            }
            "vote" => {
                let a: VoteArgs = args(call.arguments).map_err(bad)?;
                let reason = a.reason.trim();
                if reason.is_empty() {
                    return Err("reason is empty: say why, in one line".into());
                }
                self.hub.vote(a.id, &self.name, &a.option, reason, &mut b.text).map_err(db).map(Some)
            }
            "restart" => {
                let a: RestartArgs = args(call.arguments).map_err(bad)?;
                let reason = a.reason.trim();
                if reason.is_empty() {
                    return Err("reason is empty: say why".into());
                }
                b.scratch.clear();
                let _ = write!(b.scratch, "@{} asks collab to restart: {reason}", self.name);
                let about = About::of(&self.name, None, Some("restart.ask"));
                self.hub.notice_to("restart", &b.scratch, None, about).map_err(db)?;
                b.text.push_str(
                    "collab builds itself, then restarts once every member's turn has ended (yours too): end your turn. \
                     You go on in the same conversation; a failed build comes back to you instead.",
                );
                Ok(Some(true))
            }
            other => Err(format!("unknown tool {other}")),
        }
    }

    fn ready(&self, out: &mut String, notice: &mut String) -> stoolap::Result<bool> {
        Conn::ready_for(&self.hub, &self.root, &self.name, out, notice)
    }

    /// Marks member `name`'s branch ready to merge at its current commit,
    /// once it fast-forwards the main checkout's branch. Returns false, with
    /// the reason in `out`, when it does not.
    fn ready_for(hub: &Hub, root: &Path, name: &str, out: &mut String, notice: &mut String) -> stoolap::Result<bool> {
        let git = |args: &[&str]| git(root, args);
        let branch = format!("collab/{name}");
        let Some(commit) = git(&["rev-parse", "--verify", "--quiet", &branch]) else {
            let _ = write!(out, "there is no branch {branch}");
            return Ok(false);
        };
        let Some(base) = git(&["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| b != "HEAD") else {
            out.push_str("the main checkout is not on a branch");
            return Ok(false);
        };
        if git(&["merge-base", "--is-ancestor", "HEAD", &commit]).is_none() {
            let _ = write!(out, "{branch} does not fast-forward {base}: rebase it on {base}, resolve the conflicts, then call ready again");
            return Ok(false);
        }
        // a member alone, or a carried approval, is approved by its check's pass
        if let Some((id, _)) = hub.checks().into_iter().find(|(id, _)| hub.done_at(*id).as_deref() == Some(commit.as_str())) {
            let _ = write!(out, "task {id}'s check still runs: ready once it passes");
            return Ok(false);
        }
        let Some(approved) = hub.approved_at(name) else {
            let _ = write!(out, "nothing on {branch} is approved: ");
            // a PR's approval is no branch's: it merges on GitHub
            match hub.write(|s| s.last_pr(name))? {
                Some((id, pr)) => {
                    let _ = write!(out, "task {id} is PR #{pr}, which merges on GitHub, not with ready");
                }
                None => out.push_str("call done so another member reviews it, then ready"),
            }
            return Ok(false);
        };
        // work committed after the approved commit stays on the branch, and
        // that commit goes alone
        let after = git(&["rev-list", "--count", &format!("{approved}..{commit}")]).filter(|n| n != "0");
        let partial = after.is_some()
            && git(&["merge-base", "--is-ancestor", &approved, &commit]).is_some()
            && git(&["merge-base", "--is-ancestor", "HEAD", &approved]).is_some()
            && git(&["merge-base", "--is-ancestor", &approved, "HEAD"]).is_none();
        let commit = if partial { approved.clone() } else { commit };
        // a branch is merged as soon as it is marked: only what a review
        // approved goes, as it was or rebased, and none of its tasks waits
        // on a review or was sent back (held again after a done); one done
        // after the approved commit is left on the branch with it
        let mut held = Vec::new();
        hub.write(|s| s.held(&mut held))?;
        // one done with no commit has nothing on the branch (task 988)
        for h in held.iter().filter(|h| h.owner == name && !h.no_commit) {
            let at = hub.done_at(h.id);
            if partial && at.as_deref().is_some_and(|c| git(&["merge-base", "--is-ancestor", c, &approved]).is_none()) {
                continue;
            }
            if h.review {
                let _ = write!(out, "task {} is still in review: ready once it is approved", h.id);
                return Ok(false);
            }
            if at.is_some() {
                let _ = write!(out, "task {} was sent back: fix it and call done again, then ready", h.id);
                return Ok(false);
            }
        }
        if approved != commit {
            let change = |c: &str| patch_id(root, c);
            if change(&approved).is_none() || change(&approved) != change(&commit) {
                let _ = write!(
                    out,
                    "{branch} changed after its approved commit {}: call done on the same task so it is reviewed again, then ready",
                    &approved[..approved.len().min(7)]
                );
                return Ok(false);
            }
        }
        let count = git(&["rev-list", "--count", &format!("HEAD..{commit}")]).unwrap_or_default();
        if count == "0" {
            let _ = write!(out, "{branch} has nothing new for {base}");
            return Ok(false);
        }
        let head = git(&["log", "-1", "--format=%h %s", &commit]).unwrap_or_default();
        hub.set_ready(name, &commit);
        notice.clear();
        let _ = write!(notice, "@{name} marked {branch} ready to merge into {base}: {count} commit(s), at {head}");
        hub.notice_to("ready", notice, None, About { sha: Some(commit.clone()), ..About::of(name, None, None) })?;
        let _ = write!(
            out,
            "marked {branch} ready at {}; collab merges that commit into {base} now. Commit again and you call ready again.",
            &commit[..commit.len().min(7)]
        );
        if let Some(n) = after.filter(|_| partial) {
            let _ = write!(out, " The {n} commit(s) after it were not approved yet and stay on {branch}.");
        }
        Ok(true)
    }

    /// Writes what is new for this member to `out` and marks it read.
    fn digest(&self, out: &mut String) -> stoolap::Result<()> {
        let mut news = String::new();
        self.news(&mut news)?;
        digest(&self.hub, self.slot, self.codex, &news, out)
    }

    /// Appends the others' messages since this member's last read, and marks
    /// them read. When they are too many to read whole, it is a catch-up.
    fn news(&self, out: &mut String) -> stoolap::Result<()> {
        let since = self.seen();
        let last = news(&self.session, &self.name, &self.hub.members(), since, out)?;
        if last > since {
            self.seen.fetch_max(last, Ordering::AcqRel);
            self.hub.set_seen(self.slot, last);
        }
        Ok(())
    }

    /// The last message this member has read: its own reads, and what its
    /// wakes read for it (`read_for`).
    fn seen(&self) -> i64 {
        let woke = self.hub.seen_at(self.slot);
        self.seen.fetch_max(woke, Ordering::AcqRel).max(woke)
    }
}

/// Appends the messages after `since` that member `name` is told, and
/// returns the last id read. When they are too many to read whole, it is a
/// catch-up.
fn news(session: &Session, name: &str, members: &[String], since: i64, out: &mut String) -> stoolap::Result<i64> {
    let start = out.len();
    let (mut last, n) = session.read_since(since, READ_LIMIT, |id, author, kind, body| {
        if let Some(body) = told(name, author, kind, body) {
            if aside(name, members, author, kind, &body) {
                aside_line(out, id, author, kind, &body);
            } else {
                let _ = writeln!(out, "#{id} {author} [{kind}] {body}");
            }
        }
    })?;
    if n == READ_LIMIT || out.len() - start > READ_BYTES {
        out.truncate(start);
        let mut msgs = Vec::new();
        session.messages_after(since, i64::MAX, &mut msgs)?;
        last = msgs.last().map_or(last, |m| m.id);
        msgs.retain_mut(|m| match told(name, &m.author, &m.kind, &m.body) {
            None => false,
            Some(Cow::Borrowed(_)) => true,
            Some(Cow::Owned(body)) => {
                m.body = body;
                true
            }
        });
        catch_up(name, members, &msgs, out);
    }
    Ok(last)
}

/// A read's whole answer: who is online, the news, the board. The news is
/// read before who is online: a member leaves the roster before its "left"
/// is posted, so a leave read here never stands beside that member online.
/// The board only when it changed since the reader in `slot` last read it.
/// A Codex reader (`codex`) is given a change's git command, not its diff.
fn digest(hub: &Hub, slot: usize, codex: bool, news: &str, out: &mut String) -> stoolap::Result<()> {
    out.push_str("Online: ");
    let start = out.len();
    hub.online(out);
    if out.len() == start {
        out.push_str("nobody");
    }
    out.push_str("\n\nNew messages:\n");
    if news.is_empty() {
        out.push_str("(none)\n");
    }
    out.push_str(news);
    // the change collab asked this member to review, so it need not dig
    // it out of git; a Codex member gets the command that shows it, as
    // its compaction keeps a wake's text whole but drops a tool's output
    // (Fable #7819 2.1)
    for (id, diff, cmd) in hub.take_changes(slot) {
        if codex {
            let _ = writeln!(out, "\nThe change of task {id} to review: run `{cmd}` in your worktree");
        } else {
            let _ = write!(out, "\nThe change of task {id} to review:\n{diff}\n");
        }
    }
    out.push_str("\nTasks:\n");
    hub.board_for(slot, out)
}

/// The most lines of one file's diff a review is given whole.
const CHANGE_LINES: usize = 300;

/// The most lines of a change a review is given in all: the files after
/// are only named, so a large change does not fill its reviewer's context.
const CHANGE_TOTAL: usize = 1500;

/// The most bytes of a change a review is given in all, and of one line: a
/// minified file or a one-line JSON is lines few but bytes many.
const CHANGE_BYTES: usize = 40_000;
const CHANGE_LINE_BYTES: usize = 400;

/// The main checkout's commit now, which a review's diff is against: its
/// branch's name would move on with a merge before the reviewer runs the
/// command, and a detached HEAD names the reviewer's own (alice #7859).
fn main_at(root: &Path) -> String {
    git(root, &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "HEAD".into())
}

/// What a reviewer reads of a change, `git args`' output: a file at a time,
/// the code before the tests, a file cut past `CHANGE_LINES` or the bytes
/// left, a line past `CHANGE_LINE_BYTES`, with the command that shows it
/// whole. None when git gives nothing.
fn change(root: &Path, args: &[&str]) -> Option<String> {
    let out = git(root, args).filter(|o| !o.is_empty())?;
    let mut files: Vec<&str> = Vec::new();
    let mut start = 0;
    for (at, _) in out.match_indices("\ndiff --git ") {
        files.push(&out[start..at]);
        start = at + 1;
    }
    files.push(&out[start..]);
    let test = |f: &str| f.lines().next().is_some_and(|h| h.contains("/tests/"));
    files.sort_by_key(|f| test(f));
    fn path(f: &str) -> Option<&str> {
        f.lines().next()?.strip_prefix("diff --git ")?.rsplit(" b/").next()
    }
    let mut text = String::from("```diff\n");
    let (mut shown, mut rest) = (0, Vec::new());
    for f in files {
        let n = f.lines().count();
        let mut file = String::new();
        let (mut taken, mut cut) = (0, false);
        for l in f.lines().take(CHANGE_LINES) {
            if shown >= CHANGE_TOTAL || text.len() + file.len() + l.len().min(CHANGE_LINE_BYTES) > CHANGE_BYTES {
                break;
            }
            if l.len() > CHANGE_LINE_BYTES {
                let at = l.floor_char_boundary(CHANGE_LINE_BYTES);
                let _ = writeln!(file, "{}… {} more bytes", &l[..at], l.len() - at);
                cut = true;
            } else {
                file.push_str(l);
                file.push('\n');
            }
            taken += 1;
        }
        // past the whole's limit a file is only named
        if taken == 0 {
            rest.push(format!("{} ({n} lines)", path(f).unwrap_or("?")));
            continue;
        }
        text.push_str(&file);
        shown += taken;
        if taken < n || cut {
            let more = match taken < n {
                true => format!("{} more lines", n - taken),
                false => format!("lines cut past {CHANGE_LINE_BYTES} bytes"),
            };
            let _ = write!(text, "… {more}: git {}", args.join(" "));
            if let Some(p) = path(f) {
                let _ = write!(text, " -- {p}");
            }
            text.push('\n');
        }
    }
    text.push_str("```");
    if !rest.is_empty() {
        let _ = write!(text, "\nNot shown, past {CHANGE_TOTAL} lines or {} KB: {}; git {} shows them", CHANGE_BYTES / 1000, rest.join(", "), args.join(" "));
    }
    Some(text)
}

/// What `read` gives member `name` now, marked read: a wake carries it,
/// so the member need not call read. None when it is not connected.
pub fn read_for(hub: &Hub, name: &str, codex: bool) -> Option<String> {
    let slot = hub.online_slot(name)?;
    let since = hub.seen_at(slot);
    let mut news = String::new();
    let members = hub.members();
    let last = hub.read(|s| self::news(s, name, &members, since, &mut news)).ok()?;
    let mut out = String::new();
    digest(hub, slot, codex, &news, &mut out).ok()?;
    hub.set_seen(slot, last);
    Some(out)
}

/// Too much to read whole: the latest messages whole, and of the ones
/// before them only what member `name` must not miss, one line each.
fn catch_up(name: &str, members: &[String], msgs: &[Msg], out: &mut String) {
    let mut tail = msgs.len();
    let mut size = 0;
    while tail > 0 && msgs.len() - tail < CATCH_UP_LATEST {
        size += msgs[tail - 1].body.len();
        if size > READ_BYTES / 2 && tail < msgs.len() {
            break;
        }
        tail -= 1;
    }
    let (older, latest) = msgs.split_at(tail);
    let (Some(first), Some(newest)) = (older.first(), latest.first()) else {
        // one message alone is too long: read whole up to its cap
        for m in msgs {
            capped(out, m);
        }
        return;
    };
    let _ = writeln!(
        out,
        "You missed {} messages, #{} to #{}. Of those, below are only the ones that mention you \
             and the user's, whole, and plans and decisions, cut to one line; `read` with before=N shows the messages before #N whole.",
        older.len(),
        first.id,
        older[older.len() - 1].id,
    );
    // newest first, while they fit in the budget with the cut's own line
    const CUT_ROOM: usize = 160;
    let (mut lines, mut used, mut cut) = (Vec::new(), 0, None);
    for (i, m) in older.iter().enumerate().rev() {
        let mut mine = false;
        hub::for_each_mention(&m.body, |n| mine |= n == name || n == "all");
        let mut l = String::new();
        if mine || m.kind == "say" {
            capped(&mut l, m);
        } else if matches!(&*m.kind, "plan" | "decision") {
            line(&mut l, m, CATCH_UP_LINE);
        } else {
            continue;
        }
        if used + l.len() + CUT_ROOM > CATCH_UP_BYTES {
            cut = Some(older[i].id);
            break;
        }
        used += l.len();
        lines.push(l);
    }
    if let Some(last) = cut {
        let _ = writeln!(out, "Lines of #{} to #{} do not fit here: `read` with before={} or `query` shows them.", first.id, last, last + 1);
    }
    for l in lines.iter().rev() {
        out.push_str(l);
    }
    let _ = writeln!(out, "\nThe latest, from #{}:", newest.id);
    for m in latest {
        if aside(name, members, &m.author, &m.kind, &m.body) {
            aside_line(out, m.id, &m.author, &m.kind, &m.body);
        } else {
            capped(out, m);
        }
    }
}

/// A catch-up's message: whole, or past CATCH_UP_WHOLE bytes its first
/// line and how to read it whole, so one long message keeps the catch-up
/// in its budget (task 945).
fn capped(out: &mut String, m: &Msg) {
    if m.body.len() <= CATCH_UP_WHOLE {
        return line(out, m, usize::MAX);
    }
    line(out, m, CATCH_UP_LINE);
    out.pop();
    let _ = writeln!(out, " (long: `read` before={} shows it whole)", m.id + 1);
}

impl Conn {
    /// Writes the messages before `before` to `out`, as many as fit in one
    /// read; it changes nothing.
    fn older(&self, before: i64, out: &mut String) -> stoolap::Result<()> {
        let mut msgs = Vec::new();
        self.session.messages_before(before, PAGE, &mut msgs)?;
        let mut from = msgs.len();
        let mut size = 0;
        while from > 0 {
            size += msgs[from - 1].body.len();
            if size > READ_BYTES && from < msgs.len() {
                break;
            }
            from -= 1;
        }
        let Some(first) = msgs.get(from) else {
            let _ = write!(out, "No messages before #{before}.");
            return Ok(());
        };
        let _ = writeln!(out, "Messages #{} to #{}:", first.id, msgs[msgs.len() - 1].id);
        for m in &msgs[from..] {
            line(out, m, usize::MAX);
        }
        if first.id > 1 {
            let _ = write!(out, "(older: read before={})", first.id);
        }
        Ok(())
    }

    fn run_wait(&self, job: WaitJob, b: &mut Bufs) {
        let seen = self.seen();
        let woke = self.hub.wait(self.slot, job.nr, seen, job.timeout);
        {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if pending.as_ref().is_some_and(|(nr, _)| *nr == job.nr) {
                *pending = None;
            }
        }
        if let Woke::Cancelled = woke {
            return; // a cancelled request gets no answer
        }
        b.text.clear();
        match woke {
            Woke::TimedOut => {
                let _ = writeln!(b.text, "No one mentioned you in {}s.\n", job.timeout.as_secs());
            }
            // No digest: it would move seen past what the restart's held
            // wakes carry, and they would come empty after it.
            Woke::Restarting => {
                b.out.clear();
                mcp::tool_text(&mut b.out, &job.id, RESTARTING.trim_end(), false);
                self.write(&b.out);
                return;
            }
            _ => {}
        }
        let ok = {
            let Some(_work) = self.hub.admit() else { return };
            match self.digest(&mut b.text) {
                Ok(()) => true,
                Err(e) => {
                    b.text.clear();
                    let _ = write!(b.text, "database error: {e}");
                    false
                }
            }
        };
        b.out.clear();
        mcp::tool_text(&mut b.out, &job.id, &b.text, !ok);
        self.write(&b.out);
    }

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

/// Reopens the tasks `gone` held, wakes one member to take them, and
/// gives its reviews to others: it left the group. `left` starts the
/// notice, e.g. "@x left".
pub fn give_back(hub: &Hub, gone: &str, left: &str) {
    let mut ids = Vec::new();
    let mut body = left.to_owned();
    match hub.write(|s| s.release(gone, &mut ids)) {
        Ok(()) if !ids.is_empty() => {
            body.push_str("; reopened task");
            for (i, id) in ids.iter().enumerate() {
                let _ = write!(body, "{}{id}", if i == 0 { " " } else { ", " });
            }
        }
        Ok(()) => {}
        Err(e) => crate::log!("collab: releasing @{gone}'s tasks: {e}"),
    }
    let to = if ids.is_empty() { None } else { back_taker(hub, gone, &mut body) };
    let _ = hub.notice_to("leave", &body, to.as_deref(), About { whom: to.clone(), ..About::default() });
    if let Err(e) = hand_over_reviews(hub, gone).map(drop) {
        crate::log!("collab: handing over @{gone}'s reviews: {e}");
    }
}

/// The members a reviewer is picked from, taken before the writer lock,
/// which `Hub::members` takes too.
struct Crew {
    names: Vec<String>,
    warm: Vec<String>,
    roles: Vec<(String, Role)>,
}

impl Crew {
    /// A member signed out is none of them (task 1007).
    fn of(hub: &Hub) -> Crew {
        let mut names = hub.members();
        let out = hub.signed_out();
        names.retain(|n| !out.contains(n));
        Crew { names, warm: hub.warm(), roles: hub.roles() }
    }
}

/// The member that does a `job` for `owner` (reviews its task, a plan, or
/// takes what it gave back): a member (started or not), other than the
/// owner and `not`. Those with the job's role first; with none of them,
/// those with no role kept from it: a writer and an advisor review code
/// only when no one else can, an advisor takes a task only then. Among
/// them the one with the least in hand (tasks it works on or reviews);
/// among equals one in `warm`, whose prompt cache it need not write again,
/// then by name. None when there is no one.
fn pick_reviewer(s: &Session, crew: &Crew, job: Role, owner: &str, not: &str) -> stoolap::Result<Option<String>> {
    let mut names = crew.names.clone();
    names.retain(|n| n != owner && n != not);
    let kept: &[Role] = match job {
        Role::Reviewer => &[Role::Writer, Role::Advisor],
        Role::Writer => &[Role::Advisor],
        Role::Advisor => &[],
    };
    let role = |n: &String| hub::role_of(&crew.roles, n);
    if names.iter().any(|n| role(n) == Some(job)) {
        names.retain(|n| role(n) == Some(job));
    } else if names.iter().any(|n| role(n).is_none_or(|r| !kept.contains(&r))) {
        names.retain(|n| role(n).is_none_or(|r| !kept.contains(&r)));
    }
    let warm = &crew.warm;
    if names.len() < 2 {
        return Ok(names.pop());
    }
    names.sort();
    let mut load = vec![0; names.len()];
    s.load(&names, &mut load)?;
    let best = (0..names.len()).min_by_key(|&i| (load[i], !warm.contains(&names[i]))).expect("two or more");
    Ok(Some(names.swap_remove(best)))
}

/// What `reviewer`, woken to review task `id`, is told to do: a member
/// calls review; the person, who reviews when no member can (feedback
/// #6639), answers on the done notice or with /review.
fn reviews(hub: &Hub, reviewer: &str, id: i64) -> String {
    match hub.person().as_deref() == Some(reviewer) {
        true => format!(
            "@{reviewer} reviews it, as no other member can: Diff on its done notice shows the change; Approve or Send back there, or /review {id} ok|back with a note"
        ),
        false => format!("@{reviewer} reviews it: look at the change, then call review with task {id} to approve it or send it back"),
    }
}

/// The member woken to take an open task that `from` put on the board: a
/// writer first, as `pick_reviewer` chooses. With `writer`, only a member
/// with the writer role. None when there is no one.
fn taker(hub: &Hub, from: &str, writer: bool) -> Option<String> {
    let crew = Crew::of(hub);
    let to = hub.write(|s| pick_reviewer(s, &crew, Role::Writer, from, "")).ok().flatten()?;
    (!writer || hub::role_of(&crew.roles, &to) == Some(Role::Writer)).then_some(to)
}

/// [`taker`] of what `gone` gave back, with its line on `body`.
fn back_taker(hub: &Hub, gone: &str, body: &mut String) -> Option<String> {
    let to = taker(hub, gone, false)?;
    let _ = write!(body, "\n@{to}: it is back on the board; claim it if you can take it.");
    Some(to)
}

/// Gives the reviews `gone` was to do to other members, and wakes them: it
/// left the group, or is not a member any more. Returns the tasks moved.
pub fn hand_over_reviews(hub: &Hub, gone: &str) -> stoolap::Result<Vec<i64>> {
    let (crew, person) = (Crew::of(hub), hub.person());
    let mut moved = Vec::new();
    hub.write(|s| -> stoolap::Result<()> {
        let mut tasks = Vec::new();
        s.reviews_of(gone, &mut tasks)?;
        for (id, owner, done) in tasks {
            let to = pick_reviewer(s, &crew, Role::Reviewer, &owner, gone)?.or_else(|| person.clone());
            s.set_reviewer(id, to.as_deref())?;
            // a fix after a send-back: the new reviewer is told where the
            // findings are and what changed since (task 984)
            let since = match s.sent_back_by(id)? {
                Some(back) if Some(&back.by) != to.as_ref() => match (back.sha, done) {
                    (Some(p), Some(c)) => {
                        let (p, c) = (&p[..p.len().min(7)], &c[..c.len().min(7)]);
                        format!(" (it was sent back at {p} by @{}: read #{} for the findings; what changed since: git diff {p}..{c})", back.by, back.msg)
                    }
                    _ => format!(" (it was sent back by @{}: read #{} for the findings)", back.by, back.msg),
                },
                _ => String::new(),
            };
            moved.push((id, owner, to, since));
        }
        Ok(())
    })?;
    let ids = moved.iter().map(|(id, ..)| *id).collect();
    for (id, owner, to, since) in moved {
        let body = match &to {
            // at the end, as on a done: read takes " by @owner (…)" for a title
            Some(r) => format!("@{gone} cannot review task {id} by @{owner}; {}{since}", reviews(hub, r, id)),
            None => format!("@{gone} cannot review task {id} by @{owner}; no one else is here: any member may review it{since}"),
        };
        hub.notice_to("review", &body, to.as_deref(), About { whom: to.clone(), ..About::of(gone, Some(id), Some("review.hand")) })?;
    }
    Ok(ids)
}

/// The patch id of what `commit` changes since it left the main checkout's
/// branch: the same for a branch and its rebase without conflicts, not for
/// one that changes only whitespace (--stable strips it, so an indent added
/// after the approval would merge unreviewed). None when it changes nothing.
fn patch_id(dir: &Path, commit: &str) -> Option<String> {
    use std::process::{Command, Stdio};
    let base = git(dir, &["merge-base", "HEAD", commit])?;
    let mut diff = Command::new("git").arg("-C").arg(dir).args(["diff", &base, commit]).stdout(Stdio::piped()).spawn().ok()?;
    let ids = Command::new("git").arg("-C").arg(dir).args(["patch-id", "--verbatim"]).stdin(diff.stdout.take()?).output().ok()?;
    diff.wait().ok()?;
    let out = String::from_utf8_lossy(&ids.stdout);
    out.split_whitespace().next().map(str::to_owned)
}

/// `reviewer`'s review of task `id` (a member's `review` tool, or the
/// person's /review): approves it or sends it back with `note`, the
/// `findings` that must change before a merge, what it `checked` (looked at,
/// ran: so the user's own look need not do it again) and the `nits` that
/// need not change, keeps the commit approved for the owner's ready, and tells
/// the group, waking the owner. An approved branch main moved past is
/// rebased by collab when that is clean (`data` holds the project's check).
/// `out` says what was done or why not; false when refused.
#[allow(clippy::too_many_arguments)]
pub fn review(
    hub: &Arc<Hub>,
    root: &Path,
    data: &Path,
    reviewer: &str,
    id: i64,
    approve: bool,
    note: &str,
    findings: &[&str],
    checked: &[&str],
    nits: &[&str],
    out: &mut String,
) -> stoolap::Result<bool> {
    if approve && hub.checking(id) {
        let _ = write!(out, "task {id}'s check still runs: approve it once collab says it passed");
        return Ok(false);
    }
    let task = hub.write(|s| -> stoolap::Result<_> {
        let Some((status, owner, title, _)) = s.task(id)? else { return Ok(Err(format!("there is no task {id}"))) };
        let owner = owner.unwrap_or_default();
        if status != "review" {
            return Ok(Err(format!("task {id} is {status}, not in review")));
        }
        if owner == reviewer {
            return Ok(Err(format!("task {id} is yours: another member reviews it")));
        }
        s.review(id, approve, note)?;
        // a finding written "$ cmd" is its repro: the task's check runs it
        // from the owner's next done on, so a fix that does not fix it
        // comes back with its output
        if !approve && reviewer != SYSTEM {
            for f in findings.iter().filter(|f| f.starts_with("$ ")) {
                s.add_accept(id, f)?;
            }
        }
        Ok(Ok((owner, title, s.pr(id)?, s.no_commit(id)?)))
    })?;
    let (owner, title, pr, none) = match task {
        Ok(t) => t,
        Err(why) => {
            out.push_str(&why);
            return Ok(false);
        }
    };
    // what was done is what may be merged: a commit added after done waits
    // for its own review. An approval of an earlier task keeps a later
    // approved commit that has its change, as it was or rebased: git cherry
    // marks none of its commits "+", not in the later one
    // with no commit, nothing of it merges and the branch keeps its approval (task 988)
    let done = match none {
        true => None,
        false => hub.done_at(id).or_else(|| git(root, &["rev-parse", "--verify", "--quiet", &format!("collab/{owner}")])),
    };
    // a pull request merges on GitHub: the owner's branch keeps its approval
    let merges = pr.is_none() && !none;
    if approve
        && merges
        && let Some(c) = done.clone()
    {
        let later = hub.approved_at(&owner).filter(|p| *p != c && git(root, &["cherry", p, &c]).is_some_and(|out| !out.lines().any(|l| l.starts_with('+'))));
        if later.is_none() {
            hub.set_approved(&owner, &c)?;
        }
    }
    // an approved branch that fast-forwards the main one merges now: its
    // owner need not rebase and call ready
    let mut merged = approve && merges && Conn::ready_for(hub, root, &owner, &mut String::new(), &mut String::new())?;
    // one main moved past: collab rebases it itself when that is clean, and
    // it merges as it is, or once its check passes on the rebase
    let rebased = if approve && merges && !merged { rebase_approved(hub, root, data, &owner) } else { None };
    let mut checks = false;
    if let Some(c) = &rebased {
        hub.set_done_at(id, c)?;
        match task_checks(hub, data, id, true) {
            Some(cmd) => {
                checks = true;
                run_check(hub.clone(), Arc::from(root), Arc::from(data), id, c.clone(), cmd, owner.clone(), None, true);
            }
            None => {
                hub.set_approved(&owner, c)?;
                merged = Conn::ready_for(hub, root, &owner, &mut String::new(), &mut String::new())?;
            }
        }
    }
    // reviewed: a change its reviewer was not woken for is not read now
    hub.forget_change(id);
    let verb = if approve { "approved" } else { "sent back" };
    let mut text = format!("@{reviewer} {verb} task {id} by @{owner} ({title}): {note}");
    for f in findings {
        let _ = write!(text, "\n- {f}");
        if !approve && reviewer != SYSTEM && f.starts_with("$ ") {
            text.push_str(" (its repro: collab's check runs it on your next done)");
        }
    }
    for c in checked {
        let _ = write!(text, "\n- checked: {c}");
    }
    for n in nits {
        let _ = write!(text, "\n- nit: {n}");
    }
    if let Some(c) = &rebased {
        let _ = write!(text, "\ncollab rebased collab/{owner} on the main branch at {}, with no conflict and its own lines as approved.", &c[..c.len().min(7)]);
    }
    match pr {
        Some(n) if approve => {
            let _ = write!(text, "\nIt is done; PR #{n} merges on GitHub, not with ready.");
        }
        _ if approve && none => text.push_str(NO_COMMIT_END),
        _ if checks => text.push_str(REBASED_END),
        _ if merged => text.push_str(MERGED_END),
        _ => text.push_str(if approve { APPROVED_END } else { SENT_BACK_END }),
    }
    hub.notice_to(
        "review",
        &text,
        Some(&owner),
        About { sha: done, whom: Some(owner.clone()), ..About::of(reviewer, Some(id), Some(if approve { "review.approve" } else { "review.back" })) },
    )?;
    let _ = write!(out, "{verb} task {id}");
    if approve {
        parts_finished(hub, root, id)?;
    }
    Ok(true)
}

/// Task `part` left the board: when it was the last of its task's parts,
/// collab tells the person what they came to and wakes whoever holds that
/// task to say what is left, so a finished plan waits on no one unseen
/// (semih #6559, #6563).
fn parts_finished(hub: &Hub, root: &Path, part: i64) -> stoolap::Result<()> {
    let found = hub.write(|s| -> stoolap::Result<_> {
        let Some((.., Some(task))) = s.task(part)? else { return Ok(None) };
        let Some((status, owner, title, _)) = s.task(task)? else { return Ok(None) };
        let mut left = Vec::new();
        s.parts(task, &mut left)?;
        if !left.is_empty() || !matches!(status.as_str(), "open" | "claimed") {
            return Ok(None);
        }
        let mut parts = Vec::new();
        s.settled_parts(task, &mut parts)?;
        let holder = match owner {
            Some(o) => o,
            None => s.author(task)?,
        };
        Ok(Some((task, title, holder, parts)))
    })?;
    let Some((task, title, holder, parts)) = found else { return Ok(()) };
    let person = hub.person();
    let mut text = String::new();
    if let Some(p) = &person {
        let _ = write!(text, "@{p} ");
    }
    let _ = write!(text, "task {task} ({title}) has all its parts finished:");
    for (id, status, title) in &parts {
        let _ = write!(text, "\n- {id} {status}: {title}");
    }
    // the push is the person's: collab knows when one waits
    if let Some((up, n)) =
        git(root, &["rev-parse", "--abbrev-ref", "@{upstream}"]).zip(git(root, &["rev-list", "--count", "@{upstream}..HEAD"])).filter(|(_, n)| n != "0")
    {
        let base = git(root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
        let _ = write!(text, "\n{base} is {n} commit{} ahead of {up}: the push waits for your OK.", if n == "1" { "" } else { "s" });
    }
    // the person's own task: they read this; a member's: it answers here
    let wake = Some(holder.as_str()).filter(|h| !h.is_empty() && person.as_deref() != Some(h));
    if let Some(h) = wake {
        let _ = write!(text, "\n@{h}: tell the user what is left with reply_to on this message, then done {task} or add its next part.");
    }
    hub.notice_to("task", &text, wake, About { whom: wake.map(str::to_owned), ..About::of(SYSTEM, Some(task), Some("parts.done")) })?;
    Ok(())
}

/// `author`'s plan from plan mode (its ExitPlanMode): a plan post from it,
/// reviewed first by a member picked as for a task, an advisor first, then
/// approved by the
/// user; the answer its ExitPlanMode is refused with, so it stays in plan
/// mode until then.
pub fn plan(hub: &Hub, author: &str, plan: &str) -> stoolap::Result<String> {
    let crew = Crew::of(hub);
    let reviewer = hub.write(|s| pick_reviewer(s, &crew, Role::Advisor, author, ""))?;
    let step = if reviewer.is_some() { "plan.review" } else { "plan.user" };
    let about = About { step: Some(step.into()), whom: reviewer.clone(), ..About::default() };
    let id = hub.post_about(author, "plan", plan, &about)?;
    Ok(match reviewer {
        Some(r) => {
            let body = format!(
                "@{author}'s plan #{id}: @{r} reviews it; read it, then call review with id {id} and plan true to approve it for the user or send it back"
            );
            hub.notice_to("review", &body, Some(&r), About { whom: Some(r.clone()), ..About::of(author, None, None) })?;
            format!(
                "collab posted your plan as #{id}: @{r} reviews it, then the user approves it. Stay in plan mode and end your turn; \
                 you are woken with each verdict. A plan sent back: change it, then call ExitPlanMode again."
            )
        }
        None => {
            let body = format!("@{author}'s plan #{id} waits for the user's approval; its author stays in plan mode until then.");
            hub.notice_to("review", &body, None, About { step: Some(PLAN_WAITS.into()), ..About::of(author, None, None) })?;
            format!("collab posted your plan as #{id}: the user approves it. Stay in plan mode and end your turn; you are woken with the verdict.")
        }
    })
}

/// The step of collab's notice that plan #N (the first "plan #N" in it) now
/// waits for the person: the TUI puts the plan itself in their My
/// messages, so no member posts them a second message for it (semih #6513).
pub const PLAN_WAITS: &str = "plan.user";

/// `reviewer`'s review of plan `id`: approved, it waits for the user's
/// approval; sent back, its author changes it. False when refused.
#[allow(clippy::too_many_arguments)]
pub fn review_plan(hub: &Hub, reviewer: &str, id: i64, approve: bool, note: &str, findings: &[&str], nits: &[&str], out: &mut String) -> stoolap::Result<bool> {
    let found = hub.write(|s| -> stoolap::Result<_> {
        let Some((author, step, _)) = s.plan(id)? else { return Ok(Err(format!("#{id} is not a plan from plan mode"))) };
        if step != "plan.review" {
            return Ok(Err(format!("plan #{id} is not to review now ({step})")));
        }
        if author == reviewer {
            return Ok(Err(format!("plan #{id} is yours: another member reviews it")));
        }
        s.set_plan(id, if approve { "plan.user" } else { "plan.back" })?;
        Ok(Ok(author))
    })?;
    let author = match found {
        Ok(a) => a,
        Err(why) => {
            out.push_str(&why);
            return Ok(false);
        }
    };
    let verb = if approve { "approved" } else { "sent back" };
    let mut text = format!("@{reviewer} {verb} plan #{id} by @{author}: {note}");
    for f in findings {
        let _ = write!(text, "\n- {f}");
    }
    for n in nits {
        let _ = write!(text, "\n- nit: {n}");
    }
    text.push_str(if approve {
        "\nIt waits for the user's approval (the plan is in their My messages); its author stays in plan mode until then."
    } else {
        "\nIt is back with its author, who is still in plan mode: change it, then call ExitPlanMode again."
    });
    let step = approve.then(|| PLAN_WAITS.to_owned());
    hub.notice_to("review", &text, Some(&author), About { whom: Some(author.clone()), step, ..About::of(reviewer, None, None) })?;
    let _ = write!(out, "{verb} plan #{id}");
    Ok(true)
}

/// The project's check: the shell line in `check` in its data, if any.
fn check_command(data: &Path) -> Option<String> {
    let line = std::fs::read_to_string(data.join("check")).ok()?;
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

/// What a done of task `id` checks: Some with the project's check, if any
/// and `project`, when that or the task's own accept lines written "$ cmd"
/// are there to run; None when nothing is. A task done with no commit has
/// no change for the project's check (task 988).
fn task_checks(hub: &Hub, data: &Path, id: i64, project: bool) -> Option<Option<String>> {
    let project = if project { check_command(data) } else { None };
    let own = hub.write(|s| s.accept(id)).unwrap_or_default().lines().any(|l| l.starts_with("$ "));
    (project.is_some() || own).then_some(project)
}

/// Runs again the checks a restart cut short: a task in review whose done
/// commit has no pass yet, for its pass is its reviewer's one wake.
pub fn resume_checks(hub: &Arc<Hub>, root: &Arc<Path>, data: &Arc<Path>) {
    let (mut held, mut approved, mut done_at) = (Vec::new(), Vec::new(), Vec::new());
    if let Err(e) = hub.write(|s| s.held(&mut held).and_then(|()| s.commits(&mut approved, &mut done_at))) {
        crate::log!("collab: the checks to run again: {e}");
        return;
    }
    for h in held {
        let (true, Some(reviewer)) = (h.review, h.reviewer) else { continue };
        // one done with no commit checks the main branch, where it may have moved
        let commit = match done_at.iter().find(|(id, _)| *id == h.id) {
            Some((_, c)) => c.clone(),
            None if h.no_commit => {
                let Some(c) = git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]) else { continue };
                c
            }
            None => continue,
        };
        // its pass is one since its last done: main's commit may be an
        // earlier done's too
        let passed = match h.no_commit {
            true => hub.write(|s| s.passed_since_done(h.id)),
            false => hub.write(|s| s.passed(h.id, &commit[..commit.len().min(7)])),
        };
        if passed.unwrap_or(true) {
            continue;
        }
        let Some(cmd) = task_checks(hub, data, h.id, !h.no_commit) else { continue };
        run_check(hub.clone(), root.clone(), data.clone(), h.id, commit.clone(), cmd, h.owner, Some(reviewer), false);
    }
    // and a rebase's whose approval waits on it: a done task its branch is
    // at, not yet approved there (Fable #7099 §2.2)
    for (id, commit) in &done_at {
        let Ok(Some((status, Some(owner), ..))) = hub.write(|s| s.task(*id)) else { continue };
        if status != "done"
            || hub.approved_at(&owner).as_deref() == Some(commit)
            || git(root, &["rev-parse", "--verify", "--quiet", &format!("collab/{owner}")]).as_deref() != Some(commit)
            || hub.write(|s| s.passed(*id, &commit[..commit.len().min(7)])).unwrap_or(true)
            // one merged already is past checking
            || git(root, &["merge-base", "--is-ancestor", commit, "HEAD"]).is_some()
        {
            continue;
        }
        let Some(cmd) = task_checks(hub, data, *id, true) else { continue };
        run_check(hub.clone(), root.clone(), data.clone(), *id, commit.clone(), cmd, owner, None, true);
    }
}

/// How many of a failed check's last lines go back with the task.
const CHECK_TAIL: usize = 15;

/// Runs the `project`'s check, if it has one, on task `id`'s `commit` in a
/// worktree of its own, then the task's "$ cmd" accept lines, one check at
/// a time, and
/// says how it went: a pass wakes the
/// reviewer, a failure sends the task back to `owner` with the output's
/// last lines. With no reviewer, a member alone or `carry` (a rebase of an
/// approved change with none of its own lines changed), a pass approves
/// `commit` and wakes the owner instead.
/// A check a later done made stale says nothing.
#[allow(clippy::too_many_arguments)]
fn run_check(
    hub: Arc<Hub>,
    root: Arc<Path>,
    data: Arc<Path>,
    id: i64,
    commit: String,
    project: Option<String>,
    owner: String,
    reviewer: Option<String>,
    carry: bool,
) {
    static ONE: Mutex<()> = Mutex::new(());
    hub.check_start(id, &commit);
    thread::spawn(move || {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(_work) = hub.admit() else { return };
        let short = &commit[..commit.len().min(7)];
        let dir = data.join("checks").join(format!("{id}-{short}"));
        let d = dir.to_string_lossy().into_owned();
        let start = std::time::Instant::now();
        // one a restart left in the way
        let _ = git(&root, &["worktree", "remove", "--force", &d]);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = git(&root, &["worktree", "prune"]);
        // the task's own accept lines written "$ cmd" run after the
        // project's check, in the same tree, until one fails
        let accept = hub.write(|s| s.accept(id)).unwrap_or_default();
        let mut cmds = project.iter().map(String::as_str).chain(accept.lines().filter_map(|l| l.strip_prefix("$ ")));
        let mut cmd = cmds.next().unwrap_or_default();
        let run = match git(&root, &["worktree", "add", "--detach", "--force", &d, &commit]) {
            None => Err(format!("git worktree add {d} {short} failed")),
            Some(_) => {
                let mut run = run_limited(&dir, cmd, &data.join("check-target"), CHECK_LIMIT, Some(&hub));
                for c in cmds {
                    if !matches!(&run, Ok((Some(s), _)) if s.success()) {
                        break;
                    }
                    cmd = c;
                    run = run_limited(&dir, cmd, &data.join("check-target"), CHECK_LIMIT, Some(&hub));
                }
                run.map_err(|e| format!("sh: {e}"))
            }
        };
        let _ = git(&root, &["worktree", "remove", "--force", &d]);
        // collab stopping killed it: it runs again when collab starts
        if hub.is_stopping() || !hub.check_end(id, &commit) {
            return;
        }
        let took = start.elapsed().as_secs();
        let took = format!("{}m{:02}s", took / 60, took % 60);
        // one that could not run is collab's, not the change's
        let ran = run.is_ok();
        let failed = match run {
            Ok((Some(status), _)) if status.success() => None,
            Ok((status, text)) => {
                let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
                let tail = lines[lines.len().saturating_sub(CHECK_TAIL)..].join("\n");
                let head = match status {
                    Some(s) => format!("`{cmd}` failed ({s})"),
                    None => format!("`{cmd}` ran past {} minutes and was stopped", CHECK_LIMIT.as_secs() / 60),
                };
                Some(format!("{head}\n```\n{tail}\n```"))
            }
            Err(why) => Some(why),
        };
        // its member is the task's owner
        let about = |step: &str| About { sha: Some(commit.clone()), whom: reviewer.clone(), ..About::of(&owner, Some(id), Some(step)) };
        // a PR merges on GitHub: the owner's branch keeps its approval
        let pr = if failed.is_none() && reviewer.is_none() { hub.write(|s| s.pr(id)).unwrap_or(None) } else { None };
        // one done with no commit checked the main branch: no approval to keep (task 988)
        let none = failed.is_none() && reviewer.is_none() && !carry && hub.write(|s| s.no_commit(id)).unwrap_or(false);
        let result = match failed {
            None if none => {
                let text =
                    format!("✓ task {id}'s check passed at {short} in {took}: approved, as no member reviews it; it made no commit, so nothing of it merges");
                hub.notice_to("check", &text, Some(&owner), about("check.alone"))
            }
            None if reviewer.is_none() => pr.map_or_else(|| hub.set_approved(&owner, &commit), |_| Ok(())).and_then(|()| {
                let what = if carry { "its approval carries over the rebase" } else { "approved, as no member reviews it" };
                // a carried approval of a branch that fast-forwards merges now
                let merged = carry && pr.is_none() && Conn::ready_for(&hub, &root, &owner, &mut String::new(), &mut String::new())?;
                let next = match pr {
                    Some(n) => format!("PR #{n} merges on GitHub"),
                    None if merged => format!("collab merges @{owner}'s branch now"),
                    None => format!("@{owner} can call ready"),
                };
                let text = format!("✓ task {id}'s check passed at {short} in {took}: {what}, {next}");
                hub.notice_to("check", &text, Some(&owner), about(if carry { "check.carry" } else { "check.alone" }))
            }),
            // the reviewer's one wake: its done note is in the done notice
            None => {
                // its read, which the wake carries, has the change
                hub.change_due(id);
                let to = reviewer.as_deref().map_or(String::new(), |r| format!(": {}", reviews(&hub, r, id)));
                hub.notice_to("check", &format!("✓ task {id}'s check passed at {short} in {took}{to}"), reviewer.as_deref(), about("check.pass"))
            }
            Some(why) => {
                // sent back as a review would, so the reviewer is done with it
                let mut out = String::new();
                let note = match ran {
                    true => format!("its check failed at {short} in {took}"),
                    false => format!("its check could not run at {short}, which is collab's, not the change's: call done again to run it"),
                };
                // a rebase's: the task is done, so no review sends it back;
                // held by its owner again, ready refuses it (Fable #7099 §2.3)
                if carry {
                    let text = format!("✗ task {id}: {note}, on collab's rebase of collab/{owner}, so it is not merged: fix it and call done again: {why}");
                    if let Err(e) = rebase_failed(&hub, id, &owner, &text, about) {
                        crate::log!("collab: task {id}'s check: {e}");
                    }
                    return;
                }
                match review(&hub, &root, &data, SYSTEM, id, false, &note, &[why.as_str()], &[], &[], &mut out) {
                    Ok(true) => Ok(0),
                    _ => hub.notice_to("check", &format!("✗ task {id}: {note}, so it is not approved: {why}"), Some(&owner), about("check.fail")),
                }
            }
        };
        if let Err(e) = result {
            crate::log!("collab: task {id}'s check: {e}");
        }
    });
}

/// A rebase's failed check: done task `id` goes back to `owner`, said
/// check.back. One no longer done goes back to no one, said check.fail,
/// so no member's turn moves to it (task 1103).
fn rebase_failed(hub: &Hub, id: i64, owner: &str, text: &str, about: impl Fn(&str) -> About) -> stoolap::Result<()> {
    let back = hub.write(|s| s.undone(id))?;
    hub.notice_to("check", text, Some(owner), about(if back { "check.back" } else { "check.fail" }))?;
    Ok(())
}

/// Rebases member `owner`'s approved branch, which main moved past, on the
/// main checkout's branch in a worktree of collab's own, so the owner need
/// not (Fable via semih #6768 §4.4, #6917). Only the approved commit, with
/// nothing after it, and only a rebase with no conflict that keeps the
/// branch's own lines as approved; the branch then moves to it, in its
/// worktree with its uncommitted changes kept. The rebased commit, or None
/// when it is left to its owner as before.
fn rebase_approved(hub: &Hub, root: &Path, data: &Path, owner: &str) -> Option<String> {
    let branch = format!("collab/{owner}");
    let approved = hub.approved_at(owner)?;
    if git(root, &["rev-parse", "--verify", "--quiet", &branch])? != approved {
        return None;
    }
    let base = git(root, &["rev-parse", "HEAD"])?;
    // one main has not moved past has nothing to rebase (Fable #7099 §2.1)
    if git(root, &["merge-base", "--is-ancestor", &base, &approved]).is_some() {
        return None;
    }
    let dir = data.join("rebase").join(owner);
    let d = dir.to_string_lossy().into_owned();
    // one a restart left in the way
    let clear = || {
        let _ = git(root, &["worktree", "remove", "--force", &d]);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = git(root, &["worktree", "prune"]);
    };
    clear();
    git(root, &["worktree", "add", "--detach", "--force", &d, &approved])?;
    let rebased = git(&dir, &["rebase", "--quiet", &base]).and_then(|_| git(&dir, &["rev-parse", "HEAD"]));
    if rebased.is_none() {
        let _ = git(&dir, &["rebase", "--abort"]);
    }
    clear();
    let rebased = rebased.filter(|r| *r != base)?;
    // a line next to its own changed: reviewed again, as a member's rebase is
    let lines = own_lines(root, &approved);
    if lines.is_none() || lines != own_lines(root, &rebased) {
        return None;
    }
    // where the branch is checked out, its files follow; a commit made
    // since, or an uncommitted change to a file the rebase changes, leaves
    // it to its owner
    let trees = git(root, &["worktree", "list", "--porcelain"])?;
    let mut at = None;
    for block in trees.split("\n\n") {
        let mut path = None;
        for l in block.lines() {
            if let Some(p) = l.strip_prefix("worktree ") {
                path = Some(p);
            } else if l.strip_prefix("branch refs/heads/") == Some(&branch) {
                at = path.map(Path::new);
            }
        }
    }
    // the branch moves only from the approved commit, at once, so a commit
    // made meanwhile stays; then its worktree's files and index follow as
    // a checkout's do, its staged and unstaged changes kept, or the branch
    // goes back (Fable #7099 §2.4). A commit made in the few ms between
    // the two lands on the rebased commit with the approved tree's index:
    // far narrower than a reset after a HEAD check
    let r = format!("refs/heads/{branch}");
    git(root, &["update-ref", &r, &rebased, &approved])?;
    if let Some(w) = at
        && git(w, &["read-tree", "-m", "-u", &approved, &rebased]).is_none()
    {
        let _ = git(root, &["update-ref", &r, &approved, &rebased]);
        return None;
    }
    Some(rebased)
}

/// The lines `commit` adds and takes out since it left the main checkout's
/// branch, file by file, each with the line around it but not its line
/// number: a rebase that only shifted them keeps them the same; one that
/// changed a line next to them, or a commit that moved them, does not.
fn own_lines(root: &Path, commit: &str) -> Option<Vec<String>> {
    let base = git(root, &["merge-base", "HEAD", commit])?;
    // with the lines around each change, not its line numbers: a rebase moves
    // the numbers, but a commit that moves the lines themselves (to another
    // function, another branch) is a change to review
    let diff = git(root, &["diff", "-U1", "--no-color", &base, commit])?;
    // a file's +++ and --- head lines come before its first @@; a line taken
    // out that starts with "--" is not one of them
    let mut lines = Vec::new();
    let mut head = false;
    for l in diff.lines() {
        if l.starts_with("diff --git ") {
            head = true;
            lines.push(l.to_owned());
        } else if l.starts_with("@@") {
            head = false;
        } else if head && l.starts_with("Binary files ") {
            // no lines to compare: a binary file's change is reviewed
            return None;
        } else if !head && l.starts_with(['+', '-', ' ']) {
            lines.push(l.to_owned());
        }
    }
    Some(lines)
}

/// The files another member's unmerged branch changes that `name`'s branch
/// changes too, or all of them while `name`'s changes none (just claimed):
/// a rebase there may conflict. Each such branch is a line in `out`, with
/// the tasks its member holds (`held`). Only the group's `members`: a branch
/// left by one gone is no one's work.
fn overlap(root: &Path, name: &str, members: &[String], held: &[store::Held], out: &mut String) {
    let files = |b: &str| git(root, &["diff", "--name-only", &format!("HEAD...{b}")]).unwrap_or_default();
    let mine = files(&format!("collab/{name}"));
    let mine: Vec<&str> = mine.lines().collect();
    let branches = git(root, &["for-each-ref", "--format=%(refname:short)", "refs/heads/collab/"]).unwrap_or_default();
    let mut head = false;
    for b in branches.lines() {
        let Some(other) = b.strip_prefix("collab/").filter(|o| *o != name && members.iter().any(|m| m == o)) else { continue };
        let theirs = files(b);
        let shared: Vec<&str> = theirs.lines().filter(|f| mine.is_empty() || mine.contains(f)).collect();
        if shared.is_empty() {
            continue;
        }
        if !head {
            out.push_str(if mine.is_empty() {
                "\nOthers' unmerged branches change these files; work there may conflict:"
            } else {
                "\nYour branch changes files others' unmerged branches change too; a rebase may conflict:"
            });
            head = true;
        }
        let _ = write!(out, "\n- @{other}:");
        for t in held.iter().filter(|h| h.owner == other) {
            let _ = write!(out, " task {},", t.id);
        }
        const MAX: usize = 8;
        let _ = write!(out, " {}", shared[..shared.len().min(MAX)].join(", "));
        if shared.len() > MAX {
            let _ = write!(out, " and {} more", shared.len() - MAX);
        }
    }
}

/// How long a check may run: one that hangs would hold every later check
/// and every approval.
const CHECK_LIMIT: Duration = Duration::from_secs(15 * 60);

/// The process group of the check running now, for `stop_check`.
static CHECK_GROUP: Mutex<Option<u32>> = Mutex::new(None);

/// Ends the running check with every process it started, as collab stops:
/// else it runs on after collab is gone. It runs again when collab starts.
pub fn stop_check() {
    if let Some(pid) = *CHECK_GROUP.lock().unwrap_or_else(|e| e.into_inner()) {
        let _ = crate::proc::kill_groups(&[pid], false);
    }
}

/// Runs `cmd` in `dir` with cargo's target dir at `target`, its stdout and
/// stderr together: how it exited and what it wrote. Past `limit` it is
/// killed with every process it started, and the status is None.
fn run_limited(dir: &Path, cmd: &str, target: &Path, limit: Duration, hub: Option<&Hub>) -> io::Result<(Option<std::process::ExitStatus>, String)> {
    // a file, not a pipe: a full pipe would stall the check while it waits
    let log = dir.with_extension("log");
    let out = std::fs::File::create(&log)?;
    let mut child = {
        // Pair the stop check and registration with stop_check. Once the
        // owner has stopped admission and stopped the child, no later
        // command in this check can spawn.
        let mut group = CHECK_GROUP.lock().unwrap_or_else(|e| e.into_inner());
        if hub.is_some_and(Hub::is_stopping) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "collab is closing"));
        }
        let child = crate::proc::spawn_group(
            crate::shell::command(cmd).current_dir(dir).env("CARGO_TARGET_DIR", target).stdin(std::process::Stdio::null()).stdout(out.try_clone()?).stderr(out),
        )?;
        *group = Some(child.id());
        child
    };
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break Some(s);
        }
        if start.elapsed() >= limit || hub.is_some_and(Hub::is_stopping) {
            let _ = crate::proc::kill_groups(&[child.id()], false);
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(200));
    };
    *CHECK_GROUP.lock().unwrap_or_else(|e| e.into_inner()) = None;
    crate::proc::ended(child.id());
    let text = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();
    let _ = std::fs::remove_file(&log);
    Ok((status, text))
}

/// What `merge` did with a member's branch.
pub enum Merged {
    /// The main checkout moved to it: the task merged, and whether the
    /// branch has commits after the one marked ready, left on it.
    Done { task: Option<i64>, left: bool },
    /// Not merged: why, for the person; empty when only the member's
    /// notice says it.
    Not(String),
    /// git failed.
    Failed(String),
}

/// Fast-forwards the main checkout to member `who`'s branch, at the commit
/// it marked ready if it did, and posts the merge notice: the screen's
/// /merge and a ready notice, under the screen or `collab serve`. A branch
/// that is not ahead of it is refused, and its owner is told to rebase.
pub fn merge(hub: &Hub, paths: &Paths, who: &str) -> Merged {
    let branch = format!("collab/{who}");
    let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&paths.root).args(args).output();
    let head =
        |git_out: io::Result<std::process::Output>| git_out.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    if head(git(&["rev-parse", "--verify", "--quiet", &branch])).is_none() {
        return Merged::Not(format!("there is no branch {branch}"));
    }
    let Some(base) = head(git(&["rev-parse", "--abbrev-ref", "HEAD"])).filter(|b| b != "HEAD") else {
        return Merged::Not("the main checkout is not on a branch".into());
    };
    let marked = hub.ready_at(who);
    let target = marked.clone().unwrap_or_else(|| branch.clone());
    // an amend or rebase after the mark leaves the marked commit off the branch
    if marked.is_some() && head(git(&["merge-base", "--is-ancestor", &target, &branch])).is_none() {
        hub.clear_ready(who);
        let _ = hub.notice_to(
            "merge",
            &format!("@{who} {branch} changed since you marked it ready; call ready again for what should be merged"),
            Some(who),
            About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
        );
        return Merged::Not(String::new());
    }
    if head(git(&["merge-base", "--is-ancestor", "HEAD", &target])).is_none() {
        hub.clear_ready(who);
        let _ = hub.notice_to(
            "merge",
            &format!("@{who} {branch} does not fast-forward {base}: rebase it on {base}, resolve the conflicts, ask for review again, then call ready again"),
            Some(who),
            About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
        );
        return Merged::Not(String::new());
    }
    let before = head(git(&["rev-parse", "--short", "HEAD"])).unwrap_or_default();
    match git(&["merge", "--ff-only", "--quiet", &target]) {
        Ok(o) if o.status.success() => {
            hub.clear_ready(who);
            let after = head(git(&["rev-parse", "--short", "HEAD"])).unwrap_or_default();
            if before == after {
                return Merged::Not(format!("{branch} has nothing new for {base}"));
            }
            let range = format!("{before}..{after}");
            let stat = head(git(&["diff", "--shortstat", &range])).unwrap_or_default();
            let task = hub.write(|s| s.last_done(who)).ok().flatten();
            let about = About { sha: head(git(&["rev-parse", "HEAD"])), ..About::of(who, task, Some("merge.ok")) };
            // how far a push is behind, so no one has to look (semih #5169)
            let ahead = head(git(&["rev-parse", "--abbrev-ref", "@{upstream}"]))
                .zip(head(git(&["rev-list", "--count", "@{upstream}..HEAD"])))
                .map_or(String::new(), |(up, n)| format!("; {base} is {n} commit{} ahead of {up}", if n == "1" { "" } else { "s" }));
            let _ = hub.notice_to("merge", &format!("merged {branch} into {base} ({range}): {stat}{ahead}"), None, about);
            crate::agents::main_tree(paths);
            Merged::Done { task, left: marked.is_some() && head(git(&["rev-parse", &branch])) != marked }
        }
        Ok(o) => {
            let why = format!("git merge {branch}: {}", String::from_utf8_lossy(&o.stderr).trim());
            // its member, told collab merges now, hears it did not
            if marked.is_some() {
                hub.clear_ready(who);
                let _ = hub.notice_to(
                    "merge",
                    &format!("@{who} {branch} was not merged; call ready again once it is fixed:\n{why}"),
                    Some(who),
                    About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
                );
            }
            Merged::Failed(why)
        }
        Err(e) => Merged::Failed(format!("could not run git: {e}")),
    }
}

/// Under `collab serve`, with no screen to do it: each branch marked ready
/// is merged as its notice is posted.
pub fn merge_on_ready(hub: Arc<Hub>, paths: Paths) -> io::Result<thread::JoinHandle<()>> {
    let (tx, rx) = mpsc::channel::<hub::Posted>();
    hub.set_listener(tx);
    thread::Builder::new().name("merge".into()).spawn(move || {
        for p in rx {
            if p.author == SYSTEM
                && p.kind == "ready"
                && let Some(who) = p.about.actor.as_deref()
            {
                let Some(_work) = hub.admit() else { break };
                match merge(&hub, &paths, who) {
                    Merged::Not(why) | Merged::Failed(why) if !why.is_empty() => crate::log!("collab: merge @{who}: {why}"),
                    _ => {}
                }
            }
        }
    })
}

/// Runs git in `dir`; its trimmed output when it succeeds.
/// The most a fetch of a pull request's head may take: a member's call
/// waits on it, and an OpenAI member's turn too.
const FETCH_TIME: Duration = Duration::from_secs(60);

/// The most git_within waits for a git it stopped to end.
const END_TIME: Duration = Duration::from_secs(5);

/// How git_within's git ended.
#[derive(Debug, PartialEq)]
enum Ran {
    Ok,
    Failed,
    /// It took longer than its limit and was stopped.
    Late,
    /// `stop` was set (the member's /stop) and it was stopped.
    Stopped,
    /// It did not end in time, and collab could not prove its group, led
    /// by this pid, ended: a process of it can still run.
    Left(u32),
}

/// Runs git in `dir` with `args` for at most `limit`, or until `stop` is
/// set; one stopped is stopped with what it started (a fetch's remote
/// helper).
fn git_within(dir: &Path, args: &[&str], limit: Duration, stop: Option<&AtomicBool>) -> Ran {
    git_killed_by(dir, args, limit, stop, crate::proc::kill_group)
}

/// git_within, its group ended with `kill`: a test's fails.
fn git_killed_by(dir: &Path, args: &[&str], limit: Duration, stop: Option<&AtomicBool>, kill: fn(u32) -> io::Result<()>) -> Ran {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0");
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    // tied: on Windows closing its job ends what is left of it
    let Ok(mut child) = crate::proc::spawn_tied(&mut cmd) else { return Ran::Failed };
    let end = std::time::Instant::now() + limit;
    let ran = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                crate::proc::ended(child.id());
                return if status.success() { Ran::Ok } else { Ran::Failed };
            }
            Ok(None) if stop.is_some_and(|s| s.load(Ordering::Relaxed)) => break Ran::Stopped,
            Ok(None) if std::time::Instant::now() < end => thread::sleep(Duration::from_millis(20)),
            _ => break Ran::Late,
        }
    };
    // the group; if that fails, the leader alone, and the rest unknown
    let pid = child.id();
    if kill(pid).is_err() {
        let _ = child.kill();
    }
    // the leader reaped first, as the group has it until then; then the
    // group empty, the only proof that all of it ended
    let end = std::time::Instant::now() + END_TIME;
    let mut reaped = false;
    let ran = loop {
        if !reaped {
            reaped = matches!(child.try_wait(), Ok(Some(_)));
        }
        if reaped && !crate::proc::group_left(pid) {
            break ran;
        }
        if std::time::Instant::now() >= end {
            break Ran::Left(pid);
        }
        thread::sleep(Duration::from_millis(20));
    };
    // its job's record freed on every return, so a pid used again names no
    // old job; a job closed ends what is left of it
    crate::proc::ended(pid);
    ran
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    // a fetch that wants credentials fails, never waits on a prompt
    let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_drains_a_write_without_waiting_for_an_idle_client() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
        let (hub, mut server) = start(&paths).unwrap();
        let mut idle = ipc::connect(&paths.sock).unwrap();
        // Complete the CLI header but not the body. No DB work is admitted yet.
        idle.write_all(b"collab-cli alice say 4\n").unwrap();
        let work = hub.admit().unwrap();
        server.db.execute("CREATE TABLE close_probe (id INTEGER PRIMARY KEY)", ()).unwrap();
        let mut tx = server.db.begin().unwrap();
        tx.execute("INSERT INTO close_probe VALUES (1)", ()).unwrap();

        server.stop().unwrap();
        assert!(hub.admit().is_none());
        let (result, closed) = mpsc::channel();
        let closing = thread::spawn(move || result.send(server.close()).unwrap());
        assert!(matches!(closed.recv_timeout(Duration::from_millis(100)), Err(mpsc::RecvTimeoutError::Timeout)));
        tx.commit().unwrap();
        drop(work);
        closed.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        closing.join().unwrap();

        let reopened = open(&paths).unwrap();
        assert_eq!(reopened.query_one::<i64, _>("SELECT COUNT(*) FROM close_probe", ()).unwrap(), 1);
        reopened.close().unwrap();
        drop(idle);
    }

    /// What reading a tools/call's `_meta` costs, on Claude Code's line:
    /// `cargo test --release --lib call_meta_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn call_meta_cost() {
        #[derive(Deserialize)]
        struct Bare<'a> {
            #[serde(borrow)]
            _name: &'a str,
            #[serde(borrow, default)]
            _arguments: Option<&'a RawValue>,
        }
        let line = r#"{"name":"post","arguments":{"kind":"finding","body":"the parser drops a trailing comma"},"_meta":{"claudecode/toolUseId":"toolu_01FoX2UZezkm6vmreiDCoUvi","progressToken":2}}"#;
        let bare = line.replace(r#""name""#, r#""_name""#).replace(r#""arguments""#, r#""_arguments""#);
        let rounds = 1_000_000;
        let time = |f: &dyn Fn()| {
            let at = std::time::Instant::now();
            for _ in 0..rounds {
                f();
            }
            at.elapsed().as_nanos() as f64 / rounds as f64
        };
        let before = time(&|| {
            std::hint::black_box(serde_json::from_str::<Bare>(std::hint::black_box(&bare)).unwrap());
        });
        let after = time(&|| {
            std::hint::black_box(serde_json::from_str::<Call>(std::hint::black_box(line)).unwrap());
        });
        println!("tools/call params: {before:.0} ns without _meta read, {after:.0} ns with it");
    }

    #[test]
    fn a_claude_member_s_move_lines_runs_only_as_collab_allowed_that_call() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
        let (_hub, _server) = start(&paths).unwrap();
        let tree = paths.data.join("worktrees/carl");
        std::fs::create_dir_all(&tree).unwrap();
        // its guard lines are there twice: a second move would match them
        std::fs::write(tree.join("a.rs"), "one\ntwo\ntwo\n").unwrap();
        std::fs::write(tree.join("b.rs"), "zero\n").unwrap();
        let allow = |request: &str, call: &str, input: &serde_json::Value| {
            crate::move_lines::asked(request, call, Some("auto"));
            crate::move_lines::answered("carl", request, Some(input));
        };
        let connect = |hello: &str| {
            let mut w = ipc::connect(&paths.sock).unwrap();
            ipc::read_timeout(&w, Some(Duration::from_secs(10))).unwrap();
            let r = BufReader::new(ipc::clone(&w).unwrap());
            writeln!(w, "collab-hello {hello}").unwrap();
            (w, r)
        };
        let call = |(w, r): &mut (Stream, BufReader<Stream>), meta: serde_json::Value| {
            let args = serde_json::json!({"source": "a.rs", "target": "b.rs", "first": 2, "last": 2, "first_text": "two", "last_text": "two", "at": "end"});
            let msg =
                serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "move_lines", "arguments": args, "_meta": meta}});
            writeln!(w, "{msg}").unwrap();
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let v: serde_json::Value = serde_json::from_str(&line).unwrap();
            (v["result"]["content"][0]["text"].as_str().unwrap().to_owned(), v["result"]["isError"] == true, args)
        };
        // one that joined on its own: never
        let mut joined = connect("dora");
        let (text, err, args) = call(&mut joined, serde_json::json!({}));
        assert!(err && text.contains("only for a member collab runs"), "{text}");
        let mut carl = connect("carl managed");
        // no answer kept for the call, or one for another call or input
        let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s1"}));
        assert!(err && text.contains("did not allow"), "{text}");
        allow("rq_s1", "toolu_s1", &serde_json::json!({"source": "a.rs", "target": "x.rs"}));
        let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s1"}));
        assert!(err && text.contains("did not allow"), "{text}");
        let untouched = |tree: &Path| {
            assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\ntwo\ntwo\n");
            assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\n");
        };
        untouched(&tree);
        // allowed, then /stop while it waits on the lock: no file changes,
        // and an allowance revoked before its call never runs
        allow("rq_s3", "toolu_s3", &args);
        let held = crate::move_lines::lock(&AtomicBool::new(false)).unwrap();
        let (text, err, _) = thread::scope(|s| {
            s.spawn(|| {
                thread::sleep(Duration::from_millis(100));
                crate::move_lines::revoke("carl");
            });
            call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s3"}))
        });
        drop(held);
        assert!(err && text.contains("stopped"), "{text}");
        untouched(&tree);
        allow("rq_s4", "toolu_s4", &args);
        crate::move_lines::revoke("carl");
        let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s4"}));
        assert!(err && text.contains("did not allow"), "{text}");
        untouched(&tree);
        // allowed with this input: it runs once
        allow("rq_s2", "toolu_s2", &args);
        let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s2"}));
        assert!(!err && text == "Moved 1 lines from a.rs to b.rs:2–2.", "{text}");
        assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\ntwo\n");
        // the same call again, even allowed again, with guards that still
        // match: its reply, not a second move
        allow("rq_s2b", "toolu_s2", &args);
        let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s2"}));
        assert!(!err && text == "This call ran already: Moved 1 lines from a.rs to b.rs:2–2.", "{text}");
        let moved = |tree: &Path| {
            assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\ntwo\n");
            assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\ntwo\n");
        };
        moved(&tree);
        // the reply is on disk, not in a few kept in memory: many calls
        // later, and as a restart finds it, the same answer
        let file = std::fs::read_to_string(paths.data.join("moves/carl.calls")).unwrap();
        let mut many = file.clone();
        for n in 0..100 {
            many.push_str(&format!("{{\"call\":\"toolu_other{n}\",\"reply\":{{\"Ok\":\"Moved 1 lines\"}}}}\n"));
        }
        std::fs::write(paths.data.join("moves/carl.calls"), many).unwrap();
        allow("rq_s2c", "toolu_s2", &args);
        let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s2"}));
        assert!(!err && text.starts_with("This call ran already"), "{text}");
        moved(&tree);
        // one that was running as collab stopped: its effect is not known,
        // and it does not run again (a line cut by the crash reads as none)
        let mut cut = file.clone();
        cut.push_str("{\"call\":\"toolu_s5\",\"reply\":null}\n{\"call\":\"toolu_s5\",\"rep");
        std::fs::write(paths.data.join("moves/carl.calls"), cut).unwrap();
        allow("rq_s5", "toolu_s5", &args);
        let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s5"}));
        assert!(err && text.contains("its effect is not known"), "{text}");
        moved(&tree);
    }

    #[cfg(unix)]
    #[test]
    fn close_reports_a_missing_listener_path_without_hanging() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
        let (_, server) = start(&paths).unwrap();
        std::fs::remove_file(&paths.sock).unwrap();
        let (result, closed) = mpsc::channel();
        thread::spawn(move || result.send(server.close()).unwrap());
        let err = closed.recv_timeout(Duration::from_secs(5)).unwrap().unwrap_err();
        assert!(err.to_string().contains("wake listener"), "{err}");
        // DB close is still safe: the stranded accept loop cannot dispatch.
        open(&paths).unwrap().close().unwrap();
    }

    /// A forked child keeps the lock a moment after a close (task 1101):
    /// a lock this process took last, `open` waits out; another process's
    /// lock says collab runs, at once.
    #[cfg(target_os = "linux")]
    #[test]
    fn open_waits_out_a_lock_no_collab_holds() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
        paths.make_data().unwrap();
        open(&paths).unwrap().close().unwrap();
        let lock = paths.data.join("db").join("db.lock");
        // holds the lock from its "held" line until its stdin closes
        let hold = || {
            let mut child = std::process::Command::new("flock")
                .arg(&lock)
                .args(["sh", "-c", "echo held; read x"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut held = [0; 5];
            child.stdout.as_mut().unwrap().read_exact(&mut held).unwrap();
            assert_eq!(&held, b"held\n");
            child
        };
        let mut child = hold();
        let release = child.stdin.take().unwrap();
        let releasing = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            drop(release);
        });
        let t = std::time::Instant::now();
        open(&paths).unwrap().close().unwrap();
        assert!(t.elapsed() >= Duration::from_millis(300) && t.elapsed() < LOCK_WAIT, "{:?}", t.elapsed());
        releasing.join().unwrap();
        child.wait().unwrap();

        // another collab's lock: its pid in the file
        std::fs::write(&lock, "1").unwrap();
        let mut child = hold();
        let t = std::time::Instant::now();
        let Err(err) = open(&paths) else { panic!("opened a database another collab holds") };
        assert!(err.to_string().contains("already running") && t.elapsed() < Duration::from_millis(500), "{err} {:?}", t.elapsed());
        drop(child.stdin.take());
        child.wait().unwrap();
    }

    #[test]
    fn a_git_call_past_its_limit_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(git_within(dir.path(), &["--version"], Duration::from_secs(10), None), Ran::Ok);
        assert_eq!(git_within(dir.path(), &["no-such-command"], Duration::from_secs(10), None), Ran::Failed);
        // a command that hangs, as a fetch on a network that never answers
        let start = std::time::Instant::now();
        assert_eq!(git_within(dir.path(), &["-c", "alias.hang=!sleep 30", "hang"], Duration::from_millis(300), None), Ran::Late);
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    }

    #[test]
    fn a_git_whose_group_cannot_be_ended_is_left_with_its_group_named() {
        let dir = tempfile::tempdir().unwrap();
        // the group kill (on Windows the job's) fails: git alone is killed,
        // and its shell and sleeps, as a fetch's remote helper, still run
        // (astra #8969, #8996)
        let fail = |_| Err(io::Error::other("no kill"));
        let start = std::time::Instant::now();
        let ran = git_killed_by(dir.path(), &["-c", "alias.hang=!sleep 30 & sleep 30", "hang"], Duration::from_millis(300), None, fail);
        let Ran::Left(pgid) = ran else { panic!("{ran:?}") };
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
        // on Unix the group still runs, until a group kill ends it; on
        // Windows git_within closed its tied job, which ended it
        #[cfg(unix)]
        {
            assert!(crate::proc::group_left(pgid), "its group still runs");
            crate::proc::kill_group(pgid).unwrap();
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while crate::proc::group_left(pgid) && std::time::Instant::now() < end {
                thread::sleep(Duration::from_millis(20));
            }
            assert!(!crate::proc::group_left(pgid), "a group kill ends it");
        }
        #[cfg(windows)]
        let _ = pgid;
    }

    #[test]
    fn a_job_goes_to_its_role_first_and_the_others_without_one() {
        let db = Database::open("memory://").unwrap();
        store::init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        let names = ["ann", "bob", "cy", "dee"].map(String::from).to_vec();
        let mut crew = Crew { names, warm: Vec::new(), roles: Vec::new() };
        let pick = |crew: &Crew, job, owner| pick_reviewer(&s, crew, job, owner, "").unwrap().unwrap_or_default();
        // no roles: as before, the least in hand, then by name
        assert_eq!(pick(&crew, Role::Reviewer, "ann"), "bob");
        assert_eq!(pick(&crew, Role::Advisor, "ann"), "bob");
        crew.roles = vec![("bob".into(), Role::Writer), ("cy".into(), Role::Reviewer), ("dee".into(), Role::Advisor)];
        assert_eq!(pick(&crew, Role::Reviewer, "ann"), "cy");
        assert_eq!(pick(&crew, Role::Advisor, "ann"), "dee");
        assert_eq!(pick(&crew, Role::Writer, "ann"), "bob");
        // its own task: a member with no role reviews it, not a writer
        // nor an advisor; an advisor takes a task last
        assert_eq!(pick(&crew, Role::Reviewer, "cy"), "ann");
        assert_eq!(pick(&crew, Role::Writer, "bob"), "ann");
        // only those kept from it left: one of them, not no one
        crew.roles.push(("ann".into(), Role::Writer));
        assert_eq!(pick(&crew, Role::Reviewer, "cy"), "ann");
        crew.roles.retain(|(n, _)| n != "ann");
        // the role's member gone from the group: as if it had none
        // (fable #8962)
        crew.names.retain(|n| n != "cy");
        assert_eq!(pick(&crew, Role::Reviewer, "bob"), "ann");
        crew.names.retain(|n| n != "dee");
        assert_eq!(pick(&crew, Role::Advisor, "ann"), "bob");
    }

    #[test]
    fn a_local_member_s_stop_ends_the_fetch_its_done_waits_on_and_the_task_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // an origin that never answers, as a network that hangs
        for args in [&["init", "-q"][..], &["config", "protocol.ext.allow", "always"], &["remote", "add", "origin", "ext::sleep 30"]] {
            assert!(git(root, args).is_some(), "{args:?}");
        }
        let paths = Paths::new(root.to_owned(), root.join("sock"));
        paths.make_data().unwrap();
        let db = Database::open(&paths.dsn).unwrap();
        store::init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
        let mut ann = Local::join(hub, &paths, "ann").unwrap();
        let go = AtomicBool::new(false);
        let task = RawValue::from_string(r#"{"title":"x","claim":true}"#.into()).unwrap();
        let (text, err) = ann.call("task", Some(&task), "c1", &go);
        assert!(!err, "{text}");
        let stop = AtomicBool::new(false);
        let done = RawValue::from_string(r#"{"id":1,"note":"n","pr":7}"#.into()).unwrap();
        let start = std::time::Instant::now();
        let (text, err) = thread::scope(|s| {
            s.spawn(|| {
                thread::sleep(Duration::from_millis(300));
                stop.store(true, Ordering::Relaxed);
            });
            ann.call("done", Some(&done), "c2", &stop)
        });
        assert!(err && text == "PR #7: git fetch origin pull/7/head was stopped by /stop. Call done again.", "{text}");
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        let sql = RawValue::from_string(r#"{"sql":"SELECT status FROM tasks WHERE id = 1"}"#.into()).unwrap();
        let (text, err) = ann.call("query", Some(&sql), "c3", &go);
        assert!(!err && text.contains("claimed"), "{text}");
    }

    /// A rebase's failed check says check.back only when it gave its done
    /// task back; one held again already says check.fail (task 1103).
    #[test]
    fn a_rebase_s_failed_check_says_back_only_when_it_gave_the_task_back() {
        let db = Database::open_in_memory().unwrap();
        store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        let mut t = String::new();
        hub.write(|s| {
            s.add_task(1, "x", "alice", None, None)?;
            s.claim(1, "alice", &mut t)?;
            s.done(1, "alice", None, None, &mut t)
        })
        .unwrap();
        let about = |step: &str| About::of("alice", Some(1), Some(step));
        let steps = |hub: &Hub| {
            let mut out = String::new();
            hub.write(|s| s.query("SELECT step FROM messages WHERE kind = 'check' ORDER BY id", 4000, &mut out)).unwrap();
            out
        };
        rebase_failed(&hub, 1, "alice", "✗ task 1", about).unwrap();
        assert!(steps(&hub).contains("check.back"), "{}", steps(&hub));
        // held by alice again: no task goes back
        rebase_failed(&hub, 1, "alice", "✗ task 1", about).unwrap();
        let said = steps(&hub);
        assert_eq!((said.matches("check.back").count(), said.matches("check.fail").count()), (1, 1), "{said}");
    }

    #[test]
    fn a_local_member_moves_lines_in_its_own_worktree_and_a_stop_ends_the_lock_wait() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
        paths.make_data().unwrap();
        let db = Database::open(&paths.dsn).unwrap();
        store::init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
        let mut ann = Local::join(hub, &paths, "ann").unwrap();
        let go = AtomicBool::new(false);
        let args =
            RawValue::from_string(r#"{"source":"a.rs","target":"b.rs","first":2,"last":2,"first_text":"two","last_text":"two","at":"end"}"#.into()).unwrap();
        let (text, err) = ann.call("move_lines", Some(&args), "c1", &go);
        assert!(err && text.contains("only in your own worktree"), "{text}");
        let tree = paths.data.join("worktrees/ann");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join("a.rs"), "one\ntwo\n").unwrap();
        std::fs::write(tree.join("b.rs"), "zero\n").unwrap();
        let held = crate::move_lines::lock(&go).unwrap();
        let stop = AtomicBool::new(false);
        let (text, err) = thread::scope(|s| {
            s.spawn(|| {
                thread::sleep(Duration::from_millis(100));
                stop.store(true, Ordering::Relaxed);
            });
            ann.call("move_lines", Some(&args), "c2", &stop)
        });
        drop(held);
        assert!(err && text.contains("stopped"), "{text}");
        assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\ntwo\n");
        let (text, err) = ann.call("move_lines", Some(&args), "c3", &go);
        assert!(!err && text == "Moved 1 lines from a.rs to b.rs:2–2.", "{text}");
        assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\n");
        assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\ntwo\n");
        assert!(paths.data.join("moves").is_dir() && !paths.data.join("moves/ann.json").exists());
    }

    #[test]
    fn a_local_member_joins_calls_tools_and_leaves_with_its_read_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
        paths.make_data().unwrap();
        let db = Database::open(&paths.dsn).unwrap();
        store::init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
        let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
        assert!(hub.online_slot("ann").is_some());
        assert!(Local::join(hub.clone(), &paths, "ann").is_err(), "one connection a member");
        hub.post("bob", "question", "@ann does it build?").unwrap();
        let stop = &AtomicBool::new(false);
        let (text, err) = ann.call("read", None, "c1", stop);
        assert!(!err && text.contains("does it build?"), "{text}");
        let post = RawValue::from_string(r#"{"kind":"answer","body":"it builds"}"#.into()).unwrap();
        let (text, err) = ann.call("post", Some(&post), "c2", stop);
        assert!(!err, "{text}");
        hub.post("bob", "question", "@ann and the tests?").unwrap();
        let (text, err) = ann.call("read", None, "c3", stop);
        assert!(!err && text.contains("and the tests?") && !text.contains("it builds"), "{text}");
        let (text, err) = ann.call("wait", None, "c4", stop);
        assert!(err && text == MANAGED_WAIT, "{text}");
        let seen = ann.conn.seen();
        drop(ann);
        assert!(hub.online_slot("ann").is_none());
        let (_, kept) = Session::new(Database::open(&paths.dsn).unwrap()).unwrap().join("ann").unwrap();
        assert_eq!(kept, seen, "its read position is kept when it leaves");
    }

    #[test]
    fn a_read_leaves_out_what_its_reader_did_and_a_review_s_title() {
        let t = |author, kind, body| told("claude", author, kind, body).map(Cow::into_owned);
        // its own posts and collab's notices of what it did
        assert_eq!(t("claude", "plan", "a plan"), None);
        for kind in ["task", "claim", "done", "ready", "join", "leave", "review"] {
            assert_eq!(t(SYSTEM, kind, "@claude claimed task 9: x"), None, "{kind}");
        }
        // a dropped connection reopened what it held: that it reads
        assert_eq!(t(SYSTEM, "leave", "@claude left; reopened task 3, 4").as_deref(), Some("@claude left; reopened task 3, 4"));
        // another's join and leave, as the online line says who is there;
        // but a leave that reopened tasks, which are on the board again
        assert_eq!(t(SYSTEM, "join", "@bob joined"), None);
        assert_eq!(t(SYSTEM, "leave", "@bob left"), None);
        for body in ["@bob left; reopened task 3", "@bob is not a member; reopened task 3"] {
            assert_eq!(t(SYSTEM, "leave", body).as_deref(), Some(body));
        }
        // its restart's ask it made; what came of it it reads
        assert_eq!(t(SYSTEM, "restart", "@claude asks collab to restart: 41 is in"), None);
        for body in [
            "@claude the build for your restart failed; collab goes on as it is:\nerror",
            "@claude your restart waited 10m for bob and was given up; collab goes on as it is: ask again",
        ] {
            assert_eq!(t(SYSTEM, "restart", body).as_deref(), Some(body));
        }
        // its own review it wrote; another's, or a review of its task, it reads
        assert_eq!(t(SYSTEM, "review", "@claude approved task 9 by @bob: ok"), None);
        assert_eq!(t(SYSTEM, "claim", "@claudette claimed task 9: x").as_deref(), Some("@claudette claimed task 9: x"));
        assert_eq!(t("alice", "plan", "a plan").as_deref(), Some("a plan"));
        // a title with parentheses of its own goes whole, the note and findings stay
        let review = format!("@alice approved task 216 by @claude (Logo (ann #85, poll 8/9): the rings): ok (it reads)\n- a.rs:1 x{APPROVED_END}");
        assert_eq!(t(SYSTEM, "review", &review).as_deref(), Some("@alice approved task 216 by @claude: ok (it reads)\n- a.rs:1 x"));
        let back = format!("@collab sent back task 2 by @alice (lexer): its check failed{SENT_BACK_END}");
        assert_eq!(t(SYSTEM, "review", &back).as_deref(), Some("@collab sent back task 2 by @alice: its check failed"));
        // one it cannot read the title of stays as it is
        assert_eq!(t(SYSTEM, "review", "@alice approved task 3 by @bob (open: x").as_deref(), Some("@alice approved task 3 by @bob (open: x"));
        // another's work it neither reviews nor owns: what happened only
        let done = "@bob finished task 5 at 1a2b3c4 (lexer.rs: the EOF case (tested)); @alice reviews it once its check passes\n- accept: x\nshot: a.png";
        assert_eq!(t(SYSTEM, "done", done).as_deref(), Some("@bob finished task 5 at 1a2b3c4; @alice reviews it once its check passes"));
        // a note over lines, or one that never closes, goes too
        let lines = "@bob finished task 5 at 1a2b3c4 (one\ntwo (2)); @alice reviews it\n- accept: x";
        assert_eq!(t(SYSTEM, "done", lines).as_deref(), Some("@bob finished task 5 at 1a2b3c4; @alice reviews it"));
        assert_eq!(t(SYSTEM, "done", "@bob finished task 5 at 1a2b3c4 (open\nx").as_deref(), Some("@bob finished task 5 at 1a2b3c4"));
        // without a note, a parenthesis further down is no note
        assert_eq!(t(SYSTEM, "done", "@bob finished task 5; @alice reviews it\n- accept: x (y)").as_deref(), Some("@bob finished task 5; @alice reviews it"));
        let review = format!("@alice approved task 5 by @bob: ok\n- nit: a.rs:1 y{APPROVED_END}");
        assert_eq!(t(SYSTEM, "review", &review).as_deref(), Some("@alice approved task 5 by @bob: ok"));
        assert_eq!(t(SYSTEM, "ready", "@bob marked collab/bob ready to merge into master: 1 commit(s), at 1a2b3c4 x"), None);
        assert_eq!(t(SYSTEM, "check", "✓ task 5's check passed at 1a2b3c4 in 0m10s: @alice reviews it"), None);
        // ... but whole for its reviewer, and a failed check for everyone
        let mine = done.replace("@alice", "@claude");
        assert_eq!(t(SYSTEM, "done", &mine).as_deref(), Some(mine.as_str()));
        assert!(t(SYSTEM, "check", "✓ task 5's check passed at 1a2b3c4 in 0m10s: @claude reviews it").is_some());
        assert!(t(SYSTEM, "check", "✗ task 5's check failed: a test").is_some());
        // @claudette is not @claude
        assert!(!mentions("@claudette reviews it", "claude") && mentions("by @claude: ok", "claude"));
    }

    // a socket's file: a named pipe leaves none behind
    #[cfg(unix)]
    #[test]
    fn a_dead_collab_socket_is_swept_a_live_one_and_the_rest_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let dead = dir.join("collab-1.sock");
        drop(Listener::bind(&dead).unwrap()); // its file stays, nobody answers
        let live = dir.join("collab-2.sock");
        let _keep = Listener::bind(&live).unwrap();
        let own = dir.join("collab-3.sock");
        drop(Listener::bind(&own).unwrap());
        let other = dir.join("other.sock");
        drop(Listener::bind(&other).unwrap());
        // another test's child, spawned before it execs, may hold the dead
        // one's listener a moment: it answers till then, as a live one does
        for _ in 0..100 {
            sweep(dir, &own);
            if !dead.exists() {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!dead.exists() && live.exists() && own.exists() && other.exists());
    }

    #[test]
    fn own_lines_leave_out_where_and_give_none_for_a_binary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let git = |args: &[&str]| assert!(git(root, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).is_some(), "git {args:?}");
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(root.join("f"), "a\nb\n-- c\n").unwrap();
        git(&["add", "f"]);
        git(&["commit", "-q", "-m", "base"]);
        git(&["checkout", "-q", "-b", "x"]);
        std::fs::write(root.join("f"), "a\nB\n").unwrap();
        git(&["commit", "-q", "-am", "x"]);
        git(&["checkout", "-q", "main"]);
        // a taken-out line that starts with "--" is a line of its own
        let lines = own_lines(root, "x").unwrap();
        assert_eq!(lines, ["diff --git a/f b/f", " a", "-b", "--- c", "+B"]);
        // the same line added in another place is another change
        git(&["checkout", "-q", "-b", "y"]);
        std::fs::write(root.join("f"), "a\nb\n-- c\nX\n").unwrap();
        git(&["commit", "-q", "-am", "y"]);
        git(&["checkout", "-q", "-b", "z", "main"]);
        std::fs::write(root.join("f"), "X\na\nb\n-- c\n").unwrap();
        git(&["commit", "-q", "-am", "z"]);
        git(&["checkout", "-q", "main"]);
        assert_ne!(own_lines(root, "y"), own_lines(root, "z"));
        git(&["checkout", "-q", "x"]);
        std::fs::write(root.join("p.png"), [0u8, 159, 146, 150]).unwrap();
        git(&["add", "p.png"]);
        git(&["commit", "-q", "-m", "png"]);
        git(&["checkout", "-q", "main"]);
        assert!(own_lines(root, "x").is_none());
    }

    #[test]
    fn a_claim_and_a_done_name_the_files_others_unmerged_branches_change() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let git = |args: &[&str]| assert!(git(root, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).is_some(), "git {args:?}");
        let commit = |branch: &str, file: &str| {
            git(&["checkout", "-q", branch]);
            std::fs::write(root.join(file), branch).unwrap();
            git(&["add", file]);
            git(&["commit", "-q", "-m", branch]);
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "base"]);
        for b in ["collab/alice", "collab/bob", "collab/claude", "collab/carol"] {
            git(&["branch", b, "main"]);
        }
        let held = [store::Held { id: 7, review: false, owner: "bob".into(), reviewer: None, title: "x".into(), no_commit: false }];
        let said = |name: &str| {
            git(&["checkout", "-q", "main"]);
            let mut out = String::new();
            overlap(root, name, &["alice".into(), "bob".into(), "claude".into()], &held, &mut out);
            out
        };
        // nothing unmerged anywhere: nothing to say
        assert_eq!(said("alice"), "");
        commit("collab/bob", "tui.rs");
        commit("collab/bob", "b");
        // just claimed, with nothing of its own: all that others change
        assert_eq!(said("alice"), "\nOthers' unmerged branches change these files; work there may conflict:\n- @bob: task 7, b, tui.rs");
        // its own changes: only the files both change
        commit("collab/alice", "tui.rs");
        commit("collab/claude", "c");
        // one gone from the group: its branch is no one's work
        commit("collab/carol", "tui.rs");
        assert_eq!(said("alice"), "\nYour branch changes files others' unmerged branches change too; a rebase may conflict:\n- @bob: task 7, tui.rs");
        // none shared: nothing
        assert_eq!(said("claude"), "");
    }

    #[test]
    fn a_check_past_its_limit_is_killed_with_what_it_started() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("c");
        std::fs::create_dir(&dir).unwrap();
        let target = tmp.path().join("t");
        let (status, text) = run_limited(&dir, "echo ok; echo err >&2; exit 2", &target, Duration::from_secs(5), None).unwrap();
        assert_eq!((status.and_then(|s| s.code()), text.as_str()), (Some(2), "ok\nerr\n"));
        // a hung test and what it left running in the background
        let start = std::time::Instant::now();
        let (status, text) = run_limited(&dir, "echo started; sleep 30 & sleep 30", &target, Duration::from_secs(1), None).unwrap();
        assert!(status.is_none() && text == "started\n" && start.elapsed() < Duration::from_secs(5), "{status:?} {text:?}");
        // collab stopping ends it before its limit
        let start = std::time::Instant::now();
        let (d, t) = (dir.clone(), target.clone());
        let running = thread::spawn(move || run_limited(&d, "sleep 30 & sleep 30", &t, Duration::from_secs(60), None).unwrap());
        while CHECK_GROUP.lock().unwrap().is_none() {
            thread::sleep(Duration::from_millis(10));
        }
        stop_check();
        let (status, _) = running.join().unwrap();
        assert!(status.is_some_and(|s| !s.success()) && start.elapsed() < Duration::from_secs(5), "{status:?}");
        // its log is gone
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }
}
