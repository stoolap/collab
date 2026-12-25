//! Own the process separately from the page and its pipe.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use collab::platform::ipc::project::{self, Kind, Queue, Reader, Record};
use collab::platform::proc::PROJECT_FORCE_GRACE;
use collab::platform::search_path::{Found, Search, SearchPath};

#[cfg(unix)]
type Owner = std::process::ChildStdin;
#[cfg(windows)]
type Owner = u32;

const POLL: Duration = Duration::from_millis(20);
const DRAIN: Duration = Duration::from_secs(1);
const ERROR_BYTES: usize = 4096;

/// The PATH of every project process, found once per app run.
static SEARCH_PATH: OnceLock<OsString> = OnceLock::new();

/// Start to find it. The app stops the search when it ends.
pub(super) fn find_search_path(done: impl FnOnce(&Found, &AtomicBool) + Send + 'static) -> io::Result<Search> {
    SearchPath::from_env().find(move |found, stopped| {
        // first: projects wait for it
        let _ = SEARCH_PATH.set(found.path.clone());
        done(&found, stopped);
    })
}

/// Wait for it; none once `stopped`.
pub(super) fn search_path(stopped: impl Fn() -> bool) -> Option<&'static OsStr> {
    loop {
        if stopped() {
            return None;
        }
        if let Some(path) = SEARCH_PATH.get() {
            return Some(path);
        }
        thread::sleep(POLL);
    }
}

pub(super) struct Signal {
    pub(super) out: Queue,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) pid: u32,
    owner: Mutex<Option<Owner>>,
    forced: AtomicBool,
}

impl Signal {
    pub(super) fn new(_pid: u32, owner: Option<Owner>) -> Self {
        Self {
            out: Queue::default(),
            #[cfg(all(test, target_os = "linux"))]
            pid: _pid,
            owner: Mutex::new(owner),
            forced: AtomicBool::new(false),
        }
    }

    pub(super) fn stop(&self) {
        let _ = self.out.send(Record::new(Kind::Stop, 0, Vec::new()));
    }

    pub(super) fn force(self: &Arc<Self>) {
        if self.forced.swap(true, Ordering::Relaxed) {
            return;
        }
        let _ = self.out.send(Record::new(Kind::ForceStop, 0, Vec::new()));
        #[cfg(unix)]
        {
            use collab::platform::proc::project::ARM_FORCE;
            use std::io::Write;

            let mut owner = self.owner.lock().unwrap_or_else(PoisonError::into_inner);
            if owner.as_mut().is_some_and(|pipe| pipe.write_all(&[ARM_FORCE]).is_err()) {
                owner.take();
            }
        }
        #[cfg(windows)]
        {
            let worker = Arc::downgrade(self);
            if thread::Builder::new()
                .name("project-deadline".into())
                .spawn(move || {
                    thread::sleep(PROJECT_FORCE_GRACE);
                    if let Some(worker) = worker.upgrade() {
                        worker.terminate();
                    }
                })
                .is_err()
            {
                self.terminate();
            }
        }
    }

    fn terminate(&self) {
        let mut owner = self.owner.lock().unwrap_or_else(PoisonError::into_inner);
        #[cfg(unix)]
        owner.take();
        #[cfg(windows)]
        if let Some(pid) = owner.take() {
            let _ = collab::platform::proc::kill_group(pid);
        }
    }
}

enum Event {
    Hello,
    Record(Record),
    End(io::Result<()>),
}

pub(super) struct Worker {
    process: Child,
    pub(super) signal: Arc<Signal>,
    records: mpsc::Receiver<Event>,
    stderr: Arc<Mutex<Vec<u8>>>,
    stderr_done: mpsc::Receiver<()>,
    exited: bool,
}

impl Worker {
    pub(super) fn start(cli: &Path, root: &Path, path: &OsStr) -> io::Result<Self> {
        let mut command = Command::new(cli);
        command.current_dir(root).env("PATH", path).stderr(Stdio::piped());
        #[cfg(unix)]
        let spawn = {
            command.arg(project::SUPERVISOR_ARG).stdin(Stdio::piped());
            Command::spawn
        };
        #[cfg(windows)]
        let spawn = {
            command.arg(project::WORKER_ARG);
            collab::platform::proc::spawn_project_worker
        };
        let (process, input, output) = project::start(&mut command, spawn)?;
        #[cfg(unix)]
        let mut process = process;
        let (send, records) = mpsc::sync_channel(1);
        let (stderr_done, stderr_wait) = mpsc::channel();
        #[cfg(unix)]
        let owner = process.stdin.take();
        #[cfg(windows)]
        let owner = Some(process.id());
        let signal = Arc::new(Signal::new(process.id(), owner));
        let mut worker = Self { process, signal, records, stderr: Arc::default(), stderr_done: stderr_wait, exited: false };
        if let Some(mut input) = worker.process.stderr.take() {
            let tail = worker.stderr.clone();
            thread::Builder::new().name("project-stderr".into()).spawn(move || {
                let mut buf = [0; ERROR_BYTES];
                while let Ok(n @ 1..) = input.read(&mut buf) {
                    let mut tail = tail.lock().unwrap_or_else(PoisonError::into_inner);
                    let discard = (tail.len() + n).saturating_sub(ERROR_BYTES);
                    tail.drain(..discard);
                    tail.extend_from_slice(&buf[..n]);
                }
                let _ = stderr_done.send(());
            })?;
        }
        let out = worker.signal.out.clone();
        thread::Builder::new().name("project-output".into()).spawn(move || out.write_to(output))?;
        thread::Builder::new().name("project-input".into()).spawn(move || {
            let result = (|| {
                let mut input = match Reader::open(input) {
                    Ok(input) => input,
                    Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                    Err(error) => return Err(error),
                };
                if send.send(Event::Hello).is_err() {
                    return Ok(());
                }
                while let Some(record) = input.record()? {
                    if send.send(Event::Record(record)).is_err() {
                        break;
                    }
                }
                Ok(())
            })();
            let _ = send.send(Event::End(result));
        })?;
        Ok(worker)
    }

    pub(super) fn wait(&mut self, mut receive: impl FnMut(Record) -> io::Result<()>) -> io::Result<bool> {
        let mut hello = Some(Instant::now() + PROJECT_FORCE_GRACE);
        let mut exit_by = None;
        let mut drain_by = None;
        let mut exit = None;
        let mut ended = false;
        let mut state = Sequence::default();
        loop {
            if exit.is_none()
                && let Some(status) = self.process.try_wait()?
            {
                exit = Some(status);
                self.reaped();
                drain_by = Some(Instant::now() + DRAIN);
            }
            let now = Instant::now();
            if let Some(status) = exit
                && (ended || drain_by.is_some_and(|end| now >= end))
            {
                return self.outcome(status, state.outcome);
            }
            if hello.is_some_and(|end| now >= end) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "The project process did not reply. Restart Collab."));
            }
            if exit_by.is_some_and(|end| now >= end) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "The project process did not exit."));
            }
            if ended {
                thread::sleep(POLL);
                continue;
            }
            match self.records.recv_timeout(POLL) {
                Ok(Event::Hello) => hello = None,
                Ok(Event::Record(record)) => {
                    state.accept(&record)?;
                    if state.outcome.is_some() {
                        exit_by.get_or_insert_with(|| Instant::now() + PROJECT_FORCE_GRACE);
                    }
                    receive(record)?;
                }
                Ok(Event::End(Err(error))) if !self.signal.forced.load(Ordering::Relaxed) => return Err(error),
                Ok(Event::End(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    ended = true;
                    hello = None;
                    exit_by.get_or_insert_with(|| Instant::now() + PROJECT_FORCE_GRACE);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn outcome(&self, status: ExitStatus, outcome: Option<bool>) -> io::Result<bool> {
        if self.signal.forced.load(Ordering::Relaxed) {
            return Ok(false);
        }
        if status.success()
            && let Some(restart) = outcome
        {
            return Ok(restart);
        }
        let _ = self.stderr_done.recv_timeout(DRAIN);
        let tail = self.stderr.lock().unwrap_or_else(PoisonError::into_inner);
        let detail = String::from_utf8_lossy(&tail);
        Err(io::Error::other(format!("The project process ended without a clean outcome ({status}).\n{}", detail.trim())))
    }

    fn reaped(&mut self) {
        self.exited = true;
        self.signal.owner.lock().unwrap_or_else(PoisonError::into_inner).take();
        #[cfg(windows)]
        collab::platform::proc::ended(self.process.id());
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.signal.out.close();
        if !self.exited {
            self.signal.terminate();
            let _ = self.process.wait();
            self.reaped();
        }
    }
}

#[derive(Default)]
struct Sequence {
    pending: bool,
    running: bool,
    outcome: Option<bool>,
}

impl Sequence {
    fn accept(&mut self, record: &Record) -> io::Result<()> {
        match record.kind {
            Kind::StartupPending if record.body.is_empty() && !self.pending && !self.running && self.outcome.is_none() => self.pending = true,
            Kind::Running if record.body.is_empty() && !self.running && self.outcome.is_none() => self.running = true,
            Kind::Outcome if self.outcome.is_none() => match record.body.as_slice() {
                &[end @ (0 | 1)] => self.outcome = Some(end == 1),
                _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid project outcome")),
            },
            Kind::FilesEnded if matches!(record.body.as_slice(), [0 | 1]) => {}
            Kind::PageEnded if record.page != 0 && record.body.is_empty() => {}
            Kind::Frame | Kind::Reply | Kind::Status | Kind::TaskFinished | Kind::Idle => {}
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "Unexpected project record")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_pending_is_once_and_before_running() {
        let pending = Record::new(Kind::StartupPending, 0, Vec::new());
        let running = Record::new(Kind::Running, 0, Vec::new());
        let mut state = Sequence::default();
        state.accept(&pending).unwrap();
        assert!(state.accept(&pending).is_err());
        state.accept(&running).unwrap();

        let mut state = Sequence::default();
        state.accept(&running).unwrap();
        assert!(state.accept(&pending).is_err());
    }
}
