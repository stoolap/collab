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

//! A local MCP server: a command collab starts with no shell, one
//! JSON-RPC message a line on its stdin and stdout. The process runs in a
//! group of its own, in the server's own directory under collab's private
//! directory, with only the inherited variables below and those
//! the person gave. Every write and read waits at most until the idle or
//! total limit, or /stop; then the process and what it started end.

use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{BODY_MAX, EVENTS_MAX, Why};
use crate::platform::proc;

/// The variables a server inherits from collab, as the MCP SDKs have
/// them; no key of collab's or of a provider's.
#[cfg(unix)]
pub const INHERITED: &[&str] = &["PATH", "HOME", "USER", "LOGNAME", "SHELL", "TERM", "LANG", "TMPDIR"];
#[cfg(windows)]
pub const INHERITED: &[&str] = &[
    "APPDATA",
    "HOMEDRIVE",
    "HOMEPATH",
    "LOCALAPPDATA",
    "PATH",
    "PROCESSOR_ARCHITECTURE",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "USERNAME",
    "USERPROFILE",
    "PROGRAMFILES",
];
#[cfg(not(any(unix, windows)))]
pub const INHERITED: &[&str] = &[];

/// The most arguments a command may have.
pub const ARGS_MAX: usize = 64;
/// The most bytes a command's program and arguments may have in all: the
/// person sees each byte before it runs.
pub const COMMAND_MAX: usize = 8 << 10;
/// How long a closed stdin has to end the process before it is killed.
const CLOSE: Duration = Duration::from_millis(300);
/// How often a wait looks at /stop.
pub(super) const POLL: Duration = Duration::from_millis(20);
/// The most lines read and not yet taken: the reader waits for the rest,
/// so a fast server holds `LINES` times `BODY_MAX` bytes at most.
const LINES: usize = 4;

/// How to start a server.
pub struct Launch<'a> {
    /// An absolute path, as `add` resolved it.
    pub program: &'a str,
    pub args: &'a [String],
    pub env: &'a [(String, String)],
    /// The process's working directory, `mcp_config::work_dir`: one path
    /// for each server, so a tool that names it stays as approved. It is
    /// made if it is missing, and kept between processes.
    pub dir: &'a Path,
    /// Whether the server's stderr reaches the person's terminal: only
    /// while `add` runs.
    pub stderr: bool,
}

/// `command` as an absolute path: a name without a path separator from
/// the absolute directories of `path` only, else the path made absolute.
/// The file must be one collab can start with no shell.
pub fn resolve(command: &str, path: Option<&OsStr>) -> Result<String, String> {
    if command.is_empty() {
        return Err("Name the server's command after --.".into());
    }
    let named = Path::new(command);
    let found = if named.components().count() == 1 && !command.contains(['/', '\\']) {
        let dirs = path.map(std::env::split_paths).into_iter().flatten().filter(|d| d.is_absolute());
        dirs.map(|d| d.join(command)).find(|p| runnable(p)).ok_or_else(|| format!("No program named {} is in PATH.", command.escape_debug()))?
    } else {
        let full = std::path::absolute(named).map_err(|_| format!("Cannot find the program {}.", command.escape_debug()))?;
        if !runnable(&full) {
            return Err(format!("{} is not a program collab can start.", command.escape_debug()));
        }
        full
    };
    shellless(&found)?;
    found.into_os_string().into_string().map_err(|_| "Use a program path that is UTF-8.".into())
}

/// Whether `path` is a file this user may run.
pub fn runnable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    meta.is_file()
}

/// Windows runs a `.cmd` or `.bat` file only through its shell.
fn shellless(path: &Path) -> Result<(), String> {
    let ext = path.extension().and_then(OsStr::to_str).unwrap_or_default().to_ascii_lowercase();
    if cfg!(windows) && matches!(ext.as_str(), "cmd" | "bat") {
        return Err("A .cmd or .bat file needs a shell; collab starts no shell. Name the program it runs.".into());
    }
    Ok(())
}

/// `s` in quotes with every byte visible: escapes, as `escape_debug`
/// has them, and each space but U+0020 as `\u{..}`.
pub fn quoted(s: &str) -> String {
    let mut out = String::from('"');
    for c in s.chars() {
        if c.is_whitespace() && !matches!(c, ' ' | '\n' | '\t' | '\r') {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.extend(c.escape_debug());
        }
    }
    out.push('"');
    out
}

/// A command as the person approved it and a call's card shows it: the
/// program and each argument `quoted`, one space apart.
pub fn shown(program: &str, args: &[String]) -> String {
    let mut out = quoted(program);
    for arg in args {
        out.push(' ');
        out.push_str(&quoted(arg));
    }
    out
}

/// How long one piece of work on a server may wait: until /stop, the
/// server sending nothing for `idle`, or `until`.
#[derive(Clone, Copy)]
pub(crate) struct Limits<'a> {
    pub stop: &'a AtomicBool,
    pub idle: Duration,
    pub until: Instant,
}

/// Ends a server's process from any thread, at once, while a call on it
/// waits: the call then reads that the process ended. The child is taken
/// out as it ends, so its pid is never signalled after it is reaped.
#[derive(Clone)]
pub(crate) struct Killer(Arc<Mutex<Option<Child>>>);

impl Killer {
    pub(crate) fn kill(&self) {
        let child = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut child) = child {
            end(&mut child);
        }
    }

    /// Whether the process has ended, or was ended.
    fn ended(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut().is_none_or(|c| !matches!(c.try_wait(), Ok(None)))
    }
}

/// A running server. It outlives a call: each piece of work brings its
/// own `Limits`.
pub(crate) struct Process {
    child: Killer,
    #[cfg(unix)]
    stop_pipes: Arc<AtomicBool>,
    /// To the writer: each message, then none to close stdin.
    jobs: Option<Sender<Vec<u8>>>,
    written: Receiver<io::Result<()>>,
    lines: Option<Receiver<Result<Vec<u8>, Why>>>,
    pipes: Option<[thread::JoinHandle<()>; 2]>,
}

impl Process {
    pub(crate) fn start(launch: &Launch, limits: &Limits) -> Result<Self, Why> {
        live(limits)?;
        let refused = |e| Why::Refused(format!("cannot use its working directory: {e}"));
        let dir = crate::platform::run::absolute(launch.dir).map_err(refused)?;
        crate::mcp_config::work_dir_ready(&dir).map_err(refused)?;
        let mut cmd = Command::new(launch.program);
        cmd.args(launch.args).current_dir(dir).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(if launch.stderr {
            Stdio::inherit()
        } else {
            Stdio::null()
        });
        for name in INHERITED {
            if let Some(value) = crate::platform::run::var_os(name) {
                cmd.env(name, value);
            }
        }
        cmd.envs(launch.env.iter().map(|(k, v)| (k, v)));
        let mut child = proc::spawn_group(&mut cmd).map_err(|e| Why::Start(e.kind()))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            end(&mut child);
            return Err(Why::Start(io::ErrorKind::BrokenPipe));
        };
        #[cfg(unix)]
        let stop_pipes = Arc::new(AtomicBool::new(false));
        #[cfg(unix)]
        let (stdin, stdout) = match Pipe::new(stdin, &stop_pipes).and_then(|stdin| Pipe::new(stdout, &stop_pipes).map(|stdout| (stdin, stdout))) {
            Ok(pipes) => pipes,
            Err(e) => {
                end(&mut child);
                return Err(Why::Start(e.kind()));
            }
        };
        let mut stdin = stdin;
        let (jobs, todo) = mpsc::channel::<Vec<u8>>();
        let (done, written) = mpsc::channel();
        let writer = crate::platform::log::spawn(thread::Builder::new().name("mcp-write".into()), move || {
            for job in todo {
                let result = stdin.write_all(&job).and_then(|()| stdin.flush());
                let failed = result.is_err();
                if done.send(result).is_err() || failed {
                    return;
                }
            }
        });
        let writer = match writer {
            Ok(writer) => writer,
            Err(e) => {
                end(&mut child);
                return Err(Why::Start(e.kind()));
            }
        };
        let (line, lines) = mpsc::sync_channel(LINES);
        let reader = match crate::platform::log::spawn(thread::Builder::new().name("mcp-read".into()), move || read_lines(BufReader::new(stdout), &line)) {
            Ok(reader) => reader,
            Err(e) => {
                drop(jobs);
                end(&mut child);
                let _ = writer.join();
                return Err(Why::Start(e.kind()));
            }
        };
        Ok(Self {
            child: Killer(Arc::new(Mutex::new(Some(child)))),
            #[cfg(unix)]
            stop_pipes,
            jobs: Some(jobs),
            written,
            lines: Some(lines),
            pipes: Some([writer, reader]),
        })
    }

    pub(crate) fn killer(&self) -> Killer {
        self.child.clone()
    }

    /// Sends `body`, and reads the answer to its id, or none for a
    /// notification. Answers to other ids and notifications are dropped,
    /// `EVENTS_MAX` at most; the server's requests get "method not found".
    pub(crate) fn exchange(&mut self, body: &[u8], limits: &Limits) -> Result<Option<Value>, Why> {
        let id = serde_json::from_slice::<Value>(body).ok().and_then(|v| v.get("id").cloned());
        self.write(body, limits)?;
        let Some(id) = id else { return Ok(None) };
        self.answer_to(&id, limits).map(Some)
    }

    /// The answer to request `id`, sent already, as `exchange` reads it.
    pub(crate) fn answer_to(&mut self, id: &Value, limits: &Limits) -> Result<Value, Why> {
        for _ in 0..=EVENTS_MAX {
            let lines = self.lines.as_ref().ok_or(Why::Protocol("the server's process ended"))?;
            let line = Self::wait(lines, limits)??;
            let message: Value = serde_json::from_slice(&line).map_err(|_| Why::Protocol("a line of the server's output is not JSON"))?;
            match (message.get("method"), message.get("id")) {
                (Some(_), Some(theirs)) => {
                    let refusal = json!({"jsonrpc": "2.0", "id": theirs, "error": {"code": -32601, "message": "collab takes no request from a server"}});
                    self.write(refusal.to_string().as_bytes(), limits)?;
                }
                (None, Some(theirs)) if theirs == id => return Ok(message),
                // a notification, or the answer to another request
                _ => {}
            }
        }
        Err(Why::TooLong)
    }

    fn write(&mut self, body: &[u8], limits: &Limits) -> Result<(), Why> {
        let mut line = Vec::with_capacity(body.len() + 1);
        line.extend_from_slice(body);
        line.push(b'\n');
        live(limits)?;
        let sent = self.jobs.as_ref().is_some_and(|jobs| jobs.send(line).is_ok());
        if !sent {
            return Err(Why::Protocol("the server's process ended"));
        }
        Self::wait(&self.written, limits)?.map_err(|e| Why::Io(e.kind()))
    }

    /// The next item of `rx`, waiting until the idle or total limit or /stop.
    fn wait<T>(rx: &Receiver<T>, limits: &Limits) -> Result<T, Why> {
        let idle = Instant::now() + limits.idle;
        loop {
            live(limits)?;
            let now = Instant::now();
            if now >= idle {
                return Err(Why::Idle);
            }
            match rx.recv_timeout(POLL.min(limits.until.saturating_duration_since(now)).min(idle - now)) {
                Ok(item) => return Ok(item),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Why::Protocol("the server's process ended")),
            }
        }
    }
}

impl Drop for Process {
    /// Closes stdin, gives the process `CLOSE` to end, then ends its tree.
    fn drop(&mut self) {
        self.jobs = None;
        self.lines = None;
        #[cfg(unix)]
        self.stop_pipes.store(true, Ordering::Release);
        let until = Instant::now() + CLOSE;
        while Instant::now() < until && !self.child.ended() {
            thread::sleep(POLL);
        }
        self.child.kill();
        if let Some(pipes) = self.pipes.take() {
            for worker in pipes {
                let _ = worker.join();
            }
        }
    }
}

/// An escaped descendant can keep a Unix pipe open after the group's leader
/// was reaped. Do not depend on EOF to join the reader or writer.
#[cfg(unix)]
struct Pipe<T>(T, Arc<AtomicBool>);

#[cfg(unix)]
impl<T: AsRawFd> Pipe<T> {
    fn new(pipe: T, stop: &Arc<AtomicBool>) -> io::Result<Self> {
        // SAFETY: pipe owns this descriptor and flags apply only to its end.
        if unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(pipe, stop.clone()))
    }

    fn run(&mut self, events: libc::c_short, mut call: impl FnMut(&mut T) -> io::Result<usize>) -> io::Result<usize> {
        while !self.1.load(Ordering::Acquire) {
            match call(&mut self.0) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                result => return result,
            }
            let mut fd = libc::pollfd { fd: self.0.as_raw_fd(), events, revents: 0 };
            // SAFETY: fd is initialized, and the pipe stays open while poll waits.
            if unsafe { libc::poll(&mut fd, 1, POLL.as_millis() as _) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

#[cfg(unix)]
impl<T: Read + AsRawFd> Read for Pipe<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.run(libc::POLLIN, |pipe| pipe.read(buf))
    }
}

#[cfg(unix)]
impl<T: Write + AsRawFd> Write for Pipe<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.run(libc::POLLOUT, |pipe| pipe.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// `Why::Stopped` after /stop, `Why::TooLong` from `until`: then nothing
/// more starts or is sent.
pub(super) fn live(limits: &Limits) -> Result<(), Why> {
    if limits.stop.load(Ordering::Relaxed) {
        return Err(Why::Stopped);
    }
    if Instant::now() >= limits.until {
        return Err(Why::TooLong);
    }
    Ok(())
}

/// Ends `child`, what it started, and what is left in its group.
fn end(child: &mut Child) {
    let pid = child.id();
    proc::kill_tree(child);
    let _ = proc::kill_group(pid);
    proc::ended(pid);
}

/// Each line of `out`, `BODY_MAX` bytes at most, read as it comes: a
/// longer line ends the reading, and so does a dropped receiver, which
/// also frees a full channel's wait.
fn read_lines(mut out: impl BufRead, line: &SyncSender<Result<Vec<u8>, Why>>) {
    loop {
        let mut buf = Vec::new();
        let read = out.by_ref().take(BODY_MAX as u64 + 1).read_until(b'\n', &mut buf);
        let item = match read {
            Ok(0) => return,
            Ok(_) if buf.last() != Some(&b'\n') && buf.len() > BODY_MAX => Err(Why::TooLong),
            Ok(_) => Ok(buf),
            Err(e) => Err(Why::Io(e.kind())),
        };
        let last = item.is_err();
        if line.send(item).is_err() || last {
            return;
        }
    }
}

/// While held, Ctrl+C sets `flag()` instead of ending collab, so the
/// server's group, which the terminal's signal misses, is ended too.
pub struct Interrupt(());

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

impl Interrupt {
    pub fn catch() -> Self {
        INTERRUPTED.store(false, Ordering::Relaxed);
        #[cfg(unix)]
        // SAFETY: the handler only stores to an atomic.
        unsafe {
            libc::signal(libc::SIGINT, interrupted as *const () as libc::sighandler_t);
        }
        #[cfg(windows)]
        // SAFETY: the static handler only sets an atomic on Ctrl+C.
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(console_interrupt), 1);
        }
        Self(())
    }

    pub fn flag(&self) -> &'static AtomicBool {
        &INTERRUPTED
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        #[cfg(unix)]
        // SAFETY: restores the default action.
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
        }
        #[cfg(windows)]
        // SAFETY: removes the same static handler installed by catch.
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(console_interrupt), 0);
        }
    }
}

#[cfg(unix)]
extern "C" fn interrupted(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

#[cfg(windows)]
unsafe extern "system" fn console_interrupt(event: u32) -> i32 {
    if event != windows_sys::Win32::System::Console::CTRL_C_EVENT {
        return 0;
    }
    INTERRUPTED.store(true, Ordering::Relaxed);
    1
}

#[cfg(all(test, unix))]
mod tests;
