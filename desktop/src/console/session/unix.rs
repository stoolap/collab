//! A shell in a pty of Unix. One thread waits for the pty and for the page together.

use std::collections::VecDeque;
use std::error::Error;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::thread;
use std::time::{Duration, Instant};

use collab::platform::proc;
use filedescriptor::{FileDescriptor, POLLIN, POLLOUT, pollfd};
use portable_pty::{Child, ChildKiller, CommandBuilder, native_pty_system};
use tauri::ipc::InvokeResponseBody;

use super::{BLOCK, EARLY, End, Flow, GRACE, Last, Work, one_line};

/// The time that a shell has to hang up its jobs while its terminal is still open.
const HANG_UP: Duration = Duration::from_millis(200);
/// A process that left the session can hold the pty open. So the end of the shell is also looked for this often.
const WATCH: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(10);

/// The process of the shell.
pub(super) type Watched = u32;

/// A byte in it ends the wait of the session's thread.
pub(super) struct Bell {
    wake: UnixStream,
    woken: UnixStream,
}

impl Bell {
    pub(super) fn new() -> io::Result<Self> {
        let (wake, woken) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        woken.set_nonblocking(true)?;
        Ok(Self { wake, woken })
    }

    pub(super) fn ring(&self) {
        // A full socket wakes the thread too.
        let _ = (&self.wake).write(&[0]);
    }
}

impl Flow {
    pub(in crate::console) fn work(&self) -> Work {
        let (shell, front) = {
            let shared = self.lock();
            let (Some(shell), Some(master)) = (shared.shell, &shared.master) else { return Work::Idle };
            (shell, master.process_group_leader())
        };
        work(shell, front, || proc::has_children(shell))
    }
}

/// `front` is the process group that has the terminal. A job behind leaves it to the shell, and is a child of the shell.
pub(in crate::console) fn work(shell: u32, front: Option<i32>, children: impl FnOnce() -> io::Result<bool>) -> Work {
    match front.map(u32::try_from) {
        Some(Ok(front)) if front == shell => Work::behind(children()),
        Some(Ok(_)) => Work::Running,
        _ => Work::Unknown,
    }
}

pub(super) fn run(flow: &Flow, command: CommandBuilder) -> Result<Last, Box<dyn Error>> {
    Ok(Shell::start(flow, command)?.run(flow))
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

    fn run(mut self, flow: &Flow) -> Last {
        let last = self.carry(flow).unwrap_or_else(|error| Last::Show(End::Error(one_line(&error))));
        // The pty closes with its last descriptor. That hangs up the program in front.
        flow.lock().master = None;
        self.hang_up();
        last
    }

    /// Carry the bytes until the shell ends or the session closes.
    fn carry(&mut self, flow: &Flow) -> io::Result<Last> {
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
            wait(&flow.bell.woken, (open && events != 0).then_some((&self.pty, events)), time)?;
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
