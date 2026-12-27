//! One shell in its pty, and the thread that carries its bytes.

use std::collections::VecDeque;
use std::error::Error;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use collab::text::plain;
use portable_pty::{CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use tauri::ipc::Channel;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
use unix as system;
#[cfg(windows)]
use windows as system;

#[cfg(all(test, unix))]
pub(super) use unix::work;
#[cfg(windows)]
pub(crate) use windows::trust_only_own_and_system_libraries;

/// The most output that waits for the page, which is also the largest block that it gets.
pub(super) const BLOCK: usize = 128 * 1024;
/// The most input that waits for the shell.
pub(super) const INPUT: usize = 256 * 1024;
/// A shell that ends sooner after its start did not work, whatever its exit code.
pub(super) const EARLY: Duration = Duration::from_secs(2);
/// The time that a shell has to end after its terminal closed.
const GRACE: Duration = Duration::from_secs(1);
pub(super) const CLOSED: &str = "This terminal session is closed";

/// How a shell ended, for the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum End {
    Code(i32),
    #[cfg(unix)]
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
    /// Of a shell that has the terminal. `children` tells whether something that it started runs.
    fn behind(children: io::Result<bool>) -> Self {
        children.map_or(Self::Unknown, |some| if some { Self::Running } else { Self::Idle })
    }
}

/// What the page and the thread of a session share. No lock is held while a channel sends or drops: both call the web view.
pub(super) struct Flow {
    shared: Mutex<Shared>,
    /// Each change of `shared` that a thread of the session can wait for rings it.
    bell: system::Bell,
}

struct Shared {
    closed: bool,
    /// The page drew the last block and wants the next one.
    asked: bool,
    input: VecDeque<u8>,
    size: PtySize,
    master: Option<Box<dyn MasterPty + Send>>,
    /// What tells of the shell's processes, until the shell ended.
    shell: Option<system::Watched>,
    /// What the threads of the session tell each other.
    #[cfg(windows)]
    pipe: system::Pipe,
    page: Option<(Channel, Channel<End>)>,
}

impl Flow {
    pub(super) fn new(size: PtySize, output: Channel, ended: Channel<End>) -> io::Result<Arc<Self>> {
        let shared = Shared {
            closed: false,
            asked: false,
            input: VecDeque::new(),
            size,
            master: None,
            shell: None,
            #[cfg(windows)]
            pipe: system::Pipe::default(),
            page: Some((output, ended)),
        };
        Ok(Arc::new(Self { shared: Mutex::new(shared), bell: system::Bell::new()? }))
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn close(&self) {
        // The page's channels drop here, before Tauri removes its web view.
        let _page = {
            let mut shared = self.lock();
            shared.closed = true;
            shared.page.take()
        };
        self.bell.ring();
    }

    pub(super) fn next(&self) {
        self.lock().asked = true;
        self.bell.ring();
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
            self.bell.ring();
        }
        Ok(fits)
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
    command: impl FnOnce(&dyn Fn() -> bool) -> Option<CommandBuilder> + Send + 'static,
    leave: impl FnOnce() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new().name("console".into()).spawn(move || {
        let Some(command) = command(&|| flow.lock().closed) else { return };
        let last = system::run(&flow, command).unwrap_or_else(|error| Last::Show(End::Error(one_line(&*error))));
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
