//! One shell in its pty, and the thread that carries its bytes.

use std::collections::VecDeque;
use std::error::Error;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use collab::platform::proc;
use collab::text::plain;
use filedescriptor::{FileDescriptor, POLLIN, POLLOUT, pollfd};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};

/// The most output that waits for the page, which is also the largest block that it gets.
pub(super) const BLOCK: usize = 128 * 1024;
/// The most input that waits for the shell.
pub(super) const INPUT: usize = 256 * 1024;
/// A shell that ends sooner after its start did not work, whatever its exit code.
pub(super) const EARLY: Duration = Duration::from_secs(2);
/// The time that a shell has to hang up its jobs while its terminal is still open.
const HANG_UP: Duration = Duration::from_millis(200);
/// The time that a shell has to end after its terminal closed.
const GRACE: Duration = Duration::from_secs(1);
/// A process that left the session can hold the pty open. So the end of the shell is also looked for this often.
const WATCH: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(10);
pub(super) const CLOSED: &str = "This terminal session is closed";

/// How a shell ended, for the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum End {
    Code(i32),
    Signal(i32),
    /// It did not start.
    Error(String),
}

/// What a session does now, for the question before its tab closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Work {
    /// The shell waits for a command, or none runs.
    Idle,
    /// A command runs in front, or a job behind.
    Running,
    /// The system does not tell.
    Unknown,
}

impl Work {
    /// `front` is the process group that has the terminal. A job behind leaves it to the shell, and is a child of the shell.
    pub(super) fn of(shell: u32, front: Option<i32>, children: impl FnOnce() -> io::Result<bool>) -> Self {
        match front.map(u32::try_from) {
            Some(Ok(front)) if front == shell => children().map_or(Self::Unknown, |some| if some { Self::Running } else { Self::Idle }),
            Some(Ok(_)) => Self::Running,
            _ => Self::Unknown,
        }
    }
}

/// What the page and the thread of a session share. No lock is held while a channel sends or drops: both call the web view.
pub(super) struct Flow {
    shared: Mutex<Shared>,
    /// A byte here ends the thread's wait.
    wake: UnixStream,
}

struct Shared {
    closed: bool,
    /// The page drew the last block and wants the next one.
    asked: bool,
    input: VecDeque<u8>,
    size: PtySize,
    master: Option<Box<dyn MasterPty + Send>>,
    /// The process of the shell until it ended.
    shell: Option<u32>,
    page: Option<(Channel, Channel<End>)>,
}

impl Flow {
    /// The second value is the end that wakes the session's thread.
    pub(super) fn new(size: PtySize, output: Channel, ended: Channel<End>) -> io::Result<(Arc<Self>, UnixStream)> {
        let (wake, woken) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        woken.set_nonblocking(true)?;
        let shared = Shared { closed: false, asked: false, input: VecDeque::new(), size, master: None, shell: None, page: Some((output, ended)) };
        Ok((Arc::new(Self { shared: Mutex::new(shared), wake }), woken))
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        // A full socket wakes the thread too.
        let _ = (&self.wake).write(&[0]);
    }

    pub(super) fn close(&self) {
        // The page's channels drop here, before Tauri removes its web view.
        let _page = {
            let mut shared = self.lock();
            shared.closed = true;
            shared.page.take()
        };
        self.wake();
    }

    pub(super) fn next(&self) {
        self.lock().asked = true;
        self.wake();
    }

    /// False when there is no room: the page sends the same bytes again later.
    pub(super) fn input(&self, bytes: &[u8]) -> Result<bool, &'static str> {
        let mut shared = self.lock();
        if shared.closed || bytes.len() > INPUT {
            return Err(CLOSED);
        }
        let fits = shared.input.len() + bytes.len() <= INPUT;
        if fits {
            shared.input.extend(bytes);
            drop(shared);
            self.wake();
        }
        Ok(fits)
    }

    pub(super) fn work(&self) -> Work {
        let (shell, front) = {
            let shared = self.lock();
            let (Some(shell), Some(master)) = (shared.shell, &shared.master) else { return Work::Idle };
            (shell, master.process_group_leader())
        };
        Work::of(shell, front, || proc::has_children(shell))
    }

    pub(super) fn resize(&self, size: PtySize) -> Result<(), String> {
        let mut shared = self.lock();
        shared.size = size;
        // Before the shell starts there is no pty. It then starts with this size.
        shared.master.as_ref().map_or(Ok(()), |master| master.resize(size)).map_err(|error| error.to_string())
    }
}

/// Start the thread of a session. `command` runs on it, as it can wait for the PATH. It gives none once the session closed.
/// `leave` runs there when the shell ended as the person asked it to, so that its tab closes.
pub(super) fn start(
    flow: Arc<Flow>,
    woken: UnixStream,
    command: impl FnOnce(&dyn Fn() -> bool) -> Option<CommandBuilder> + Send + 'static,
    leave: impl FnOnce() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new().name("console".into()).spawn(move || {
        let Some(command) = command(&|| flow.lock().closed) else { return };
        let last = match Shell::start(&flow, command) {
            Ok(shell) => shell.run(&flow, &woken),
            Err(error) => Last::Show(End::Error(one_line(&*error))),
        };
        let page = {
            let mut shared = flow.lock();
            shared.closed = true;
            shared.page.take()
        };
        match (last, page) {
            (Last::Leave, _) => leave(),
            (Last::Show(end), Some((_, ended))) => _ = ended.send(end),
            _ => {}
        }
    })
}

fn one_line(error: &dyn Error) -> String {
    plain(&error.to_string().replace('\n', " "), 200)
}

/// What the end of a session means for its tab.
enum Last {
    /// The page is gone already.
    Closed,
    /// The tab closes.
    Leave,
    /// The tab stays and shows this.
    Show(End),
}

struct Shell {
    child: Box<std::process::Child>,
    pty: FileDescriptor,
    started: Instant,
    /// How the shell ended, and whether that was too early.
    ended: Option<(End, bool)>,
}

impl Shell {
    fn start(flow: &Flow, command: CommandBuilder) -> Result<Self, Box<dyn Error>> {
        let size = flow.lock().size;
        let pair = native_pty_system().openpty(size)?;
        // Not `take_writer`: at its end it types a line break into the pty, and that would run a line that the person did not send.
        let mut pty = FileDescriptor::dup(&pair.master.as_raw_fd().ok_or("The pty has no descriptor")?)?;
        pty.set_non_blocking(true)?;
        let child: Box<dyn Child> = pair.slave.spawn_command(command)?;
        let child: Box<std::process::Child> = child.downcast().map_err(|_| "The pty started no process")?;
        let mut shared = flow.lock();
        if shared.size != size {
            let _ = pair.master.resize(shared.size);
        }
        shared.master = Some(pair.master);
        shared.shell = Some(child.id());
        drop(shared);
        Ok(Self { child, pty, started: Instant::now(), ended: None })
    }

    fn run(mut self, flow: &Flow, woken: &UnixStream) -> Last {
        let last = self.carry(flow, woken).unwrap_or_else(|error| Last::Show(End::Error(one_line(&error))));
        // The pty closes with its last descriptor. That hangs up the program in front.
        flow.lock().master = None;
        self.hang_up();
        last
    }

    /// Carry the bytes until the shell ends or the session closes.
    fn carry(&mut self, flow: &Flow, woken: &UnixStream) -> io::Result<Last> {
        let mut pending = Vec::with_capacity(BLOCK);
        // Whether the pty can still give or take bytes.
        let mut open = true;
        // A shell whose pty closed ends soon, so its end is looked for more often until then.
        let mut soon = None;
        loop {
            if self.ended.is_none() {
                let early = self.started.elapsed() < EARLY;
                self.ended = self.child.try_wait()?.map(|status| (end(status), early));
                if self.ended.is_some() {
                    flow.lock().shell = None;
                }
            }
            // The tab closes at once, also when its page hangs.
            if self.ended == Some((End::Code(0), false)) {
                return Ok(Last::Leave);
            }
            if open {
                let limit = (BLOCK - pending.len()) as u64;
                open = match (&mut self.pty).take(limit).read_to_end(&mut pending) {
                    Ok(_) => pending.len() == BLOCK,
                    // After the shell ended, nothing more is to come once the pty is empty.
                    Err(error) => error.kind() == ErrorKind::WouldBlock && self.ended.is_none(),
                };
                if !open {
                    soon = Some(Instant::now() + GRACE);
                }
            }

            let mut shared = flow.lock();
            if shared.closed {
                return Ok(Last::Closed);
            }
            if open {
                self.type_in(&mut shared.input);
            } else {
                shared.input.clear();
            }
            if shared.asked && !pending.is_empty() {
                shared.asked = false;
                let output = shared.page.as_ref().map(|(output, _)| output.clone());
                drop(shared);
                if let Some(output) = output {
                    let _ = output.send(InvokeResponseBody::Raw(pending.as_slice().into()));
                }
                pending.clear();
                continue;
            }
            // The page asks again when it has drawn the last block. The two channels have no order between them.
            if shared.asked
                && !open
                && let Some((end, _)) = &self.ended
            {
                return Ok(Last::Show(end.clone()));
            }
            let events = if pending.len() < BLOCK { POLLIN } else { 0 } | if shared.input.is_empty() { 0 } else { POLLOUT };
            drop(shared);

            let time = match (&self.ended, soon) {
                (Some(_), _) => None,
                (None, Some(soon)) if Instant::now() < soon => Some(POLL),
                (None, _) => Some(WATCH),
            };
            // A pty with nothing to wait for stays out: one that hung up would end each wait at once.
            wait(woken, (open && events != 0).then_some((&self.pty, events)), time)?;
        }
    }

    /// Give the shell what it takes now of `input`.
    fn type_in(&mut self, input: &mut VecDeque<u8>) {
        while !input.is_empty() {
            match self.pty.write(input.as_slices().0) {
                Ok(count) => _ = input.drain(..count),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    if error.kind() != ErrorKind::WouldBlock {
                        input.clear();
                    }
                    return;
                }
            }
        }
    }

    /// End a shell that still runs, as a terminal window does that closes. The shell hangs up its own jobs.
    /// A process that left the session lives on.
    fn hang_up(self) {
        let Self { mut child, pty, ended, .. } = self;
        if ended.is_some() {
            return;
        }
        // Until `try_wait` tells its end, no other process can have this id.
        let _ = ChildKiller::clone_killer(&*child).kill();
        // A shell that finds its terminal gone before it takes the signal can end without a word to its jobs.
        // One that waits to write there goes on only when the pty is closed.
        let ended = ends(&mut child, HANG_UP);
        drop(pty);
        if !ended && !ends(&mut child, GRACE) {
            let _ = proc::kill_group(child.id());
            if !ends(&mut child, GRACE) {
                eprintln!("A shell of a Collab terminal did not end");
            }
        }
    }
}

fn ends(child: &mut std::process::Child, time: Duration) -> bool {
    let until = Instant::now() + time;
    loop {
        // An error means that the process is not ours any more.
        if !matches!(child.try_wait(), Ok(None)) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        thread::sleep(POLL);
    }
}

fn end(status: ExitStatus) -> End {
    // A process has a code or a signal.
    status.code().map(End::Code).unwrap_or_else(|| End::Signal(status.signal().unwrap_or_default()))
}

/// Wait for `woken`, for `events` of the pty or for the end of `time`.
fn wait(woken: &UnixStream, pty: Option<(&FileDescriptor, i16)>, time: Option<Duration>) -> io::Result<()> {
    let mut waits = [pollfd { fd: woken.as_raw_fd(), events: POLLIN, revents: 0 }; 2];
    if let Some((pty, events)) = pty {
        waits[1] = pollfd { fd: pty.as_raw_fd(), events, revents: 0 };
    }
    if let Err(error) = filedescriptor::poll(&mut waits[..1 + usize::from(pty.is_some())], time) {
        use filedescriptor::Error::{Io, Poll};
        let error = if let Io(error) | Poll(error) = error { error } else { io::Error::other(error) };
        if error.kind() != ErrorKind::Interrupted {
            return Err(error);
        }
    }
    let mut bytes = [0; 64];
    while (&*woken).read(&mut bytes).is_ok_and(|count| count == bytes.len()) {}
    Ok(())
}
