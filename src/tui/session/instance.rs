//! One group per process, started by the CLI or by an embedding app:
//! prepare, start, attach, wait and stop.

use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc::Sender};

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
    events: Mutex<Option<Sender<Ev>>>,
    inbox: WebScreenInbox,
    local_files: OnceLock<LocalFiles>,
}

impl Control {
    /// Give the plain screen a transport. A later attach replaces it.
    /// `wake` interrupts the terminal's read. Return false if a newer
    /// attach took its place first.
    pub fn attach(&self, terminal: Box<dyn Terminal + Send>, wake: Arc<dyn Fn() + Send + Sync>) -> bool {
        let inbox = &self.0.inbox;
        inbox.attach(inbox.reserve(), terminal, wake)
    }

    /// Cancel the start, or end the screen loop as /quit does. `wait`
    /// then closes the group.
    pub fn stop(&self) {
        let events = self.0.events.lock().unwrap_or_else(PoisonError::into_inner);
        self.0.stop.store(true, Ordering::Relaxed);
        if let Some(events) = &*events {
            let _ = events.send(Ev::Stop);
        }
    }

    /// End this single-project process without waiting for a stalled close.
    pub fn force_stop(&self) -> ! {
        crate::platform::proc::exit_without_waiting()
    }

    pub fn project_files(&self) -> Option<Arc<ProjectFiles>> {
        self.0.local_files.get()?.service.get().cloned()
    }

    pub(in crate::tui) fn is_attachment(&self, path: &Path) -> bool {
        self.0.local_files.get().and_then(|local| local.service.get()).is_some_and(|files| files.is_attachment(path))
    }

    pub(in crate::tui) fn file_event(&self, event: FileEvent) {
        if let Some(local) = self.0.local_files.get() {
            (local.emit)(event);
        }
    }

    pub(super) fn prepare_files(&self, paths: &Paths) -> io::Result<()> {
        if let Some(local) = self.0.local_files.get() {
            let _ = local.service.set(Arc::new(ProjectFiles::prepare(&paths.root, &paths.data)?));
        }
        Ok(())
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
    /// The person asked for a restart: run the program again.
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
        let Some(started) = self.started else { return Ok(Outcome { restart: false, web: None }) };
        let (restart, web) = started.run(self.resume)?;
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
                let restart = crate::web::take_restart(&paths.data, expected_restart)?;
                let screen = super::Screen::Browser { headless, restart, allowed, port };
                (begin(paths, names, opts, setup, screen, decisions::Input::Screen, &control)?, resume)
            }
            Screen::Plain(decisions) => {
                let input = decisions::Input::Values { decisions, stop: &control.0.stop };
                (begin(paths, names, opts, setup, super::Screen::Plain(control.0.inbox.clone()), input, &control)?, None)
            }
        };
        Ok(Instance { started, resume, control })
    }
}

#[cfg(test)]
mod tests;
