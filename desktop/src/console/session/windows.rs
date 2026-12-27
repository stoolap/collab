//! A shell in the pseudoconsole of Windows. Its pipes and its process can only be waited for one by one.
//! So a thread reads, one writes and one waits for the end of the shell, and the session's own thread waits for them and for the page.

use std::error::Error;
use std::io::{self, Read, Write};
use std::sync::{Condvar, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use collab::platform::proc::{self, Family};
use portable_pty::{Child, CommandBuilder, native_pty_system};
use tauri::ipc::InvokeResponseBody;
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, SetDefaultDllDirectories};

use super::{BLOCK, EARLY, End, Flow, GRACE, Last, Shared, Work};

/// The shell and what it started. None when the system does not count them.
pub(super) type Watched = Option<Family>;

#[derive(Default)]
pub(super) struct Bell(Condvar);

impl Bell {
    pub(super) fn new() -> io::Result<Self> {
        Ok(Self::default())
    }

    pub(super) fn ring(&self) {
        self.0.notify_all();
    }

    fn wait<'a>(&self, shared: MutexGuard<'a, Shared>) -> MutexGuard<'a, Shared> {
        self.0.wait(shared).unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
pub(super) struct Pipe {
    output: Vec<u8>,
    /// The console is gone, and `output` has its last bytes.
    read: bool,
    /// How the shell ended, and whether that was too early.
    ended: Option<(End, bool)>,
}

impl Flow {
    /// A command that PowerShell runs in its own process starts none, so it is not seen.
    pub(in crate::console) fn work(&self) -> Work {
        match &self.lock().shell {
            None => Work::Idle,
            Some(None) => Work::Unknown,
            Some(Some(family)) => Work::behind(family.count().map(|count| count > 1)),
        }
    }

    fn read_from(&self, mut console: impl Read) {
        let mut bytes = [0; 32 * 1024];
        loop {
            let room = {
                let mut shared = self.lock();
                // After a close the console can end only when it has written everything, so its output is read and thrown away.
                while shared.pipe.output.len() == BLOCK && !shared.closed {
                    shared = self.bell.wait(shared);
                }
                if shared.closed { bytes.len() } else { bytes.len().min(BLOCK - shared.pipe.output.len()) }
            };
            let count = console.read(&mut bytes[..room]).unwrap_or(0);
            let mut shared = self.lock();
            if count == 0 {
                shared.pipe.read = true;
            } else if !shared.closed {
                shared.pipe.output.extend_from_slice(&bytes[..count]);
            }
            drop(shared);
            self.bell.ring();
            if count == 0 {
                return;
            }
        }
    }

    fn write_to(&self, mut console: impl Write) {
        loop {
            let bytes: Vec<u8> = {
                let mut shared = self.lock();
                while shared.input.is_empty() && !shared.closed && shared.pipe.ended.is_none() {
                    shared = self.bell.wait(shared);
                }
                if shared.closed || shared.pipe.ended.is_some() {
                    return;
                }
                std::mem::take(&mut shared.input).into()
            };
            if console.write_all(&bytes).is_err() {
                return;
            }
        }
    }

    fn wait_for(&self, mut shell: Box<dyn Child + Send + Sync>, started: Instant) {
        let code = shell.wait().map_or(-1, |status| status.exit_code().cast_signed());
        let mut shared = self.lock();
        shared.pipe.ended = Some((End::Code(code), started.elapsed() < EARLY));
        shared.shell = None;
        drop(shared);
        self.bell.ring();
    }

    /// Carry the bytes until the shell ends or the session closes. `close` closes the console and does not wait for that.
    fn carry(&self, close: impl Fn(&mut Shared)) -> Last {
        let mut shared = self.lock();
        loop {
            if shared.closed {
                return Last::Closed;
            }
            // The tab closes at once, also when its page hangs.
            if shared.pipe.ended == Some((End::Code(0), false)) {
                return Last::Leave;
            }
            if shared.pipe.ended.is_some() {
                // The console gives its last output only when it closes.
                close(&mut shared);
            }
            if shared.asked && !shared.pipe.output.is_empty() {
                shared.asked = false;
                let bytes = std::mem::take(&mut shared.pipe.output);
                let output = shared.page.as_ref().map(|(output, _)| output.clone());
                drop(shared);
                // The reader has room again.
                self.bell.ring();
                if let Some(output) = output {
                    let _ = output.send(InvokeResponseBody::Raw(bytes));
                }
                shared = self.lock();
                continue;
            }
            // The page asks again when it has drawn the last block. The two channels have no order between them.
            if shared.asked
                && shared.pipe.read
                && let Some((end, _)) = &shared.pipe.ended
            {
                return Last::Show(end.clone());
            }
            shared = self.bell.wait(shared);
        }
    }
}

/// Look for a library that has no path only in the folder of the app and of the system, for the whole process and until it ends.
/// portable-pty prefers any `conpty.dll` that it finds, and another terminal can have its own on the PATH.
///
/// The app does this at its start, so every later load is the same. No terminal opens without it.
pub(crate) fn trust_only_own_and_system_libraries() -> ::windows::core::Result<()> {
    // SAFETY: the call takes only a flag.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) }
}

pub(super) fn run(flow: &Flow, command: CommandBuilder) -> Result<Last, Box<dyn Error>> {
    trust_only_own_and_system_libraries()?;
    let size = flow.lock().size;
    // The console's own process starts here too. It ends the programs in it when its other end is gone, also after a crash of the app.
    let start = || {
        let pair = native_pty_system().openpty(size)?;
        // When the shell does not start, these close before the console, which would wait for them.
        let (reader, writer) = (pair.master.try_clone_reader()?, pair.master.take_writer()?);
        let shell = pair.slave.spawn_command(command)?;
        Ok::<_, Box<dyn Error>>((pair.master, reader, writer, shell))
    };
    let (master, reader, writer, shell) = proc::outside_ui_job(|| flow.lock().closed, start)??;
    let started = Instant::now();
    let mut killer = shell.clone_killer();
    let family = shell.process_id().ok_or_else(io::Error::last_os_error).and_then(Family::of);
    {
        let mut shared = flow.lock();
        if shared.size != size {
            let _ = master.resize(shared.size);
        }
        shared.master = Some(master);
        shared.shell = Some(family.inspect_err(|error| eprintln!("Could not count the processes of a Collab terminal: {error}")).ok());
    }
    // Every thread ends before this returns.
    Ok(thread::scope(|scope| {
        scope.spawn(|| flow.read_from(reader));
        scope.spawn(|| flow.write_to(writer));
        scope.spawn(|| flow.wait_for(shell, started));
        let close = |shared: &mut Shared| {
            // Before Windows 11 24H2 this waits until the console is gone.
            if let Some(master) = shared.master.take() {
                scope.spawn(move || drop(master));
            }
        };
        let last = flow.carry(close);

        // The console tells each program in it to end, and ends it when it does not. A program with its own window lives on.
        let mut shared = flow.lock();
        shared.closed = true;
        close(&mut shared);
        flow.bell.ring();
        let (shared, _) = flow.bell.0.wait_timeout_while(shared, GRACE, |shared| shared.pipe.ended.is_none()).unwrap_or_else(PoisonError::into_inner);
        if shared.pipe.ended.is_none() {
            let _ = killer.kill();
        }
        last
    }))
}
