//! A project runtime, started by the CLI or by an embedding app:
//! prepare, start, attach, wait and stop.

use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, mpsc::Sender};

use tern_sdk::term::Terminal;

use super::*;
use crate::web::ProjectFiles;

pub enum FileEvent {
    Cancel,
    Close,
}

struct LocalFiles {
    emit: Box<dyn Fn(FileEvent) + Send + Sync>,
    service: OnceLock<Arc<ProjectFiles>>,
}

/// Stops the instance or attaches a screen to it, from any thread.
#[derive(Clone, Default)]
pub struct Control(Arc<Shared>);

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    failed: OnceLock<String>,
    forced_at: OnceLock<Instant>,
    cleaning: Mutex<bool>,
    cleaned: Condvar,
    events: Mutex<Option<Sender<Ev>>>,
    inbox: WebScreenInbox,
    local_files: OnceLock<LocalFiles>,
    #[cfg(test)]
    checkpoint: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Control {
    fn fail(&self, message: String) {
        let _ = self.0.failed.set(message);
        self.stop();
    }

    pub(super) fn worker_panic(&self) -> crate::platform::log::WorkerPanic {
        let shared = Arc::downgrade(&self.0);
        Box::new(move |message| {
            if let Some(shared) = shared.upgrade() {
                Control(shared).fail(message);
            }
        })
    }

    pub(super) fn runtime<T>(&self, run: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
            Ok(result) => result,
            Err(panic) => {
                let message = format!("Collab runtime panicked: {}", crate::platform::log::panic_text(&*panic));
                self.fail(message.clone());
                Err(io::Error::other(message))
            }
        }
    }

    pub(super) fn failure(&self) -> Option<io::Error> {
        self.0.failed.get().map(|message| io::Error::other(message.clone()))
    }

    fn wake(&self, wake: Arc<dyn Fn() + Send + Sync>, fallback: Option<tern_sdk::term::Waker>) -> Arc<dyn Fn() + Send + Sync> {
        let shared = Arc::downgrade(&self.0);
        let failed = AtomicBool::new(false);
        Arc::new(move || {
            if !failed.load(Ordering::Acquire) {
                let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wake())) else { return };
                failed.store(true, Ordering::Release);
                if let Some(shared) = shared.upgrade() {
                    Control(shared).fail(format!("Screen wake panicked: {}", crate::platform::log::panic_text(&*panic)));
                }
            }
            if let Some(fallback) = &fallback {
                fallback.wake();
            }
        })
    }

    /// Give the plain screen a transport. A later attach replaces it.
    /// `wake` interrupts the terminal's read. Return false if a newer
    /// attach took its place first.
    pub fn attach(&self, terminal: Box<dyn Terminal + Send>, wake: Arc<dyn Fn() + Send + Sync>) -> bool {
        if self.0.stop.load(Ordering::Acquire) {
            return false;
        }
        let Ok(fallback) = self.runtime(|| Ok(terminal.waker())) else { return false };
        let inbox = &self.0.inbox;
        let generation = inbox.reserve();
        !self.0.stop.load(Ordering::Acquire) && inbox.attach(generation, terminal, self.wake(wake, fallback))
    }

    /// Cancel the start, or end the screen loop as /quit does. `wait`
    /// then closes the group.
    pub fn stop(&self) {
        let events = self.0.events.lock().unwrap_or_else(PoisonError::into_inner);
        self.0.stop.store(true, Ordering::Release);
        if let Some(events) = &*events {
            let _ = events.send(Ev::Stop);
        }
    }

    /// Bound the wait to five seconds. Cleanup still owns the project and
    /// continues if the caller gets a timeout.
    pub fn force_stop(&self) {
        self.0.forced_at.get_or_init(Instant::now);
        self.stop();
    }

    pub(in crate::tui) fn force_deadline(&self) -> Option<Instant> {
        self.0.forced_at.get().map(|at| *at + Duration::from_secs(5))
    }

    pub(in crate::tui) fn cleaning(&self) -> Cleanup {
        *self.0.cleaning.lock().unwrap_or_else(PoisonError::into_inner) = true;
        Cleanup(self.clone())
    }

    #[cfg(test)]
    pub(in crate::tui) fn take_checkpoint(&self) -> Option<Box<dyn FnOnce() + Send>> {
        self.0.checkpoint.lock().unwrap().take()
    }

    /// After a forced-close timeout, wait for the remaining cleanup before
    /// the host quits. This does not imply that cleanup succeeded.
    pub fn wait_for_cleanup(&self) {
        let cleaning = self.0.cleaning.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.0.cleaned.wait_while(cleaning, |cleaning| *cleaning).unwrap_or_else(PoisonError::into_inner));
    }

    pub fn project_files(&self) -> Option<Arc<ProjectFiles>> {
        if self.0.stop.load(Ordering::Acquire) {
            return None;
        }
        self.0.local_files.get()?.service.get().cloned()
    }

    pub(in crate::tui) fn is_attachment(&self, path: &Path) -> bool {
        self.0.local_files.get().and_then(|local| local.service.get()).is_some_and(|files| files.is_attachment(path))
    }

    pub(in crate::tui) fn file_event(&self, event: FileEvent) {
        if let Some(local) = self.0.local_files.get() {
            if matches!(event, FileEvent::Close)
                && let Some(files) = local.service.get()
                && !files.close()
            {
                return;
            }
            let _ = self.runtime(|| {
                (local.emit)(event);
                Ok(())
            });
        }
    }

    pub(super) fn retire(&self) {
        self.0.stop.store(true, Ordering::Release);
        self.0.events.lock().unwrap_or_else(PoisonError::into_inner).take();
        self.0.inbox.reserve();
        self.file_event(FileEvent::Close);
    }

    pub(super) fn prepare_files(&self, paths: &Paths) -> io::Result<()> {
        if let Some(local) = self.0.local_files.get() {
            let _ = local.service.set(Arc::new(ProjectFiles::prepare(&paths.root, &paths.data)?));
        }
        Ok(())
    }

    pub(super) fn start_stop(&self) -> &AtomicBool {
        &self.0.stop
    }

    /// The screen loop's events: a stop before this call still reaches it.
    pub(super) fn listen(&self, events: Sender<Ev>) {
        let mut slot = self.0.events.lock().unwrap_or_else(PoisonError::into_inner);
        if self.0.stop.load(Ordering::Relaxed) {
            let _ = events.send(Ev::Stop);
        }
        *slot = Some(events);
    }
}

pub(in crate::tui) struct Cleanup(Control);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let Control(shared) = &self.0;
        *shared.cleaning.lock().unwrap_or_else(PoisonError::into_inner) = false;
        shared.cleaned.notify_all();
    }
}

/// How the instance shows the group and takes its start decisions.
pub enum Screen<'a> {
    /// The terminal, Tern or the browser, as the CLI runs. The screen asks
    /// for each missing decision.
    Terminal { resume: Option<&'a ResumeToken>, browser: BrowserOptions },
    /// No terminal, Tern or HTTP server. A missing decision ends the start
    /// with a `NeedsDecision` error; `attach` supplies the screen.
    Plain(Decisions<'a>),
}

/// The group's inputs, before its start.
pub struct Prepared {
    paths: Paths,
    names: Vec<String>,
    opts: Options,
    setup: bool,
    control: Control,
}

/// A started group. The screen loop runs in `wait`, on the caller's thread.
pub struct Instance<'a> {
    started: Option<Started>,
    resume: Option<&'a ResumeToken>,
    control: Control,
}

/// How the group ended.
pub struct Outcome {
    /// Reopen this project after cleanup. The CLI restarts the process;
    /// an embedding app can start a new instance for the project.
    pub restart: bool,
    /// The browser connection to hand to the restarted program.
    pub web: Option<crate::web::RestartGuard>,
}

impl Instance<'_> {
    /// `setup` offers the first-run setup when the group needs it.
    pub fn prepare(paths: Paths, names: Vec<String>, opts: Options, setup: bool) -> Prepared {
        Prepared { paths, names, opts, setup, control: Control::default() }
    }

    pub fn control(&self) -> Control {
        self.control.clone()
    }

    pub fn attach(&self, terminal: Box<dyn Terminal + Send>, wake: Arc<dyn Fn() + Send + Sync>) -> bool {
        self.control.attach(terminal, wake)
    }

    /// Run the screen loop until the person quits or `Control::stop`, then
    /// close the group.
    pub fn wait(self) -> io::Result<Outcome> {
        let Some(started) = self.started else {
            self.control.retire();
            return Ok(Outcome { restart: false, web: None });
        };
        let result = started.run(self.resume);
        self.control.retire();
        if let Some(error) = self.control.failure() {
            if let Err(timeout) = &result
                && timeout.kind() == io::ErrorKind::TimedOut
            {
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{timeout} {error}")));
            }
            return Err(error);
        }
        let (restart, web) = result?;
        Ok(Outcome { restart, web })
    }

    /// End the screen loop and close the group as `wait` does.
    pub fn stop(self) -> io::Result<Outcome> {
        self.control.stop();
        self.wait()
    }
}

impl Prepared {
    /// Stops the start too.
    pub fn control(&self) -> Control {
        self.control.clone()
    }

    /// Enable the app-local file service for a plain screen. No HTTP listener is started.
    pub fn with_local_files(self, emit: impl Fn(FileEvent) + Send + Sync + 'static) -> Self {
        self.control.0.local_files.get_or_init(|| LocalFiles { emit: Box::new(emit), service: OnceLock::new() });
        self
    }

    /// Take the start decisions and start the runtime on this thread. A
    /// decision that ends the start gives an instance whose `wait` returns
    /// at once.
    pub fn start(self, screen: Screen<'_>) -> io::Result<Instance<'_>> {
        let Self { paths, names, opts, setup, control } = self;
        let (started, resume) = match screen {
            Screen::Terminal { resume, browser: BrowserOptions { headless, expected_restart, allowed, port } } => {
                let screen = super::Screen::Browser { headless, expected_restart, allowed, port };
                (begin(paths, names, opts, setup, screen, decisions::Input::Screen, &control)?, resume)
            }
            Screen::Plain(decisions) => {
                let input = decisions::Input::Values { decisions, stop: &control.0.stop };
                let started = control.runtime(|| begin(paths, names, opts, setup, super::Screen::Plain(control.0.inbox.clone()), input, &control));
                (
                    started.map_err(|error| {
                        control.retire();
                        control.failure().unwrap_or(error)
                    })?,
                    None,
                )
            }
        };
        Ok(Instance { started, resume, control })
    }
}

#[cfg(test)]
mod tests;
