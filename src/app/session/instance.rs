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

/// What the project does now and what waits for the person.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectStatus {
    /// The members that work, ask, join or compact.
    pub working: Vec<String>,
    /// Oldest first in each kind: permissions, questions, plans, then polls.
    pub waiting: Vec<Waiting>,
}

/// One item that waits for the person's answer.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Waiting {
    pub kind: WaitKind,
    /// Unique in its kind while the instance runs: the permission card's
    /// stream serial, the question's id, the plan's message id or the poll's id.
    pub key: i64,
    /// The member that asks, or the author of the plan or the poll.
    pub member: String,
    /// The first line of the request.
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WaitKind {
    Permission,
    Question,
    Plan,
    Poll,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusEvent {
    /// `Control::status` has a new value.
    Changed,
    /// A task became done: approved, or finished with no reviewer. Each
    /// task comes once. It is not part of `ProjectStatus`.
    TaskFinished { id: i64, title: String },
}

/// The screen loop's side of the status: what it keeps between batches.
#[derive(Default)]
pub(in crate::app) struct StatusFeed {
    /// The task notices that came since the last publish.
    pending: Vec<i64>,
    /// The tasks already told as finished.
    told: std::collections::HashSet<i64>,
    /// The plans and polls that wait for the person, read again only
    /// after `stale`: none until then.
    kept: Option<Vec<(WaitKind, i64, String, String)>>,
}

impl StatusFeed {
    pub(in crate::app) fn task_notice(&mut self, task: i64) {
        self.pending.push(task);
    }

    /// A plan or a poll changed: read them again at the next publish.
    pub(in crate::app) fn stale(&mut self) {
        self.kept = None;
    }
}

impl ProjectStatus {
    /// Make this the given items. Allocates only when they differ: true then.
    fn set<'a, 'b>(
        &mut self,
        working: impl Iterator<Item = &'a str> + Clone,
        waiting: impl Iterator<Item = (WaitKind, i64, &'b str, &'b str)> + Clone,
    ) -> bool {
        let mut now = working.clone();
        let mut same = self.working.iter().all(|name| now.next() == Some(name.as_str())) && now.next().is_none();
        if same {
            let mut now = waiting.clone();
            same = self.waiting.iter().all(|w| now.next() == Some((w.kind, w.key, w.member.as_str(), w.text.as_str()))) && now.next().is_none();
        }
        if same {
            return false;
        }
        self.working = working.map(str::to_owned).collect();
        self.waiting = waiting.map(|(kind, key, member, text)| Waiting { kind, key, member: member.into(), text: text.into() }).collect();
        true
    }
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
    status: Mutex<ProjectStatus>,
    watch: OnceLock<Box<dyn Fn(StatusEvent) + Send + Sync>>,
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

    pub(crate) fn force_deadline(&self) -> Option<Instant> {
        self.0.forced_at.get().map(|at| *at + Duration::from_secs(5))
    }

    pub(crate) fn cleaning(&self) -> Cleanup {
        *self.0.cleaning.lock().unwrap_or_else(PoisonError::into_inner) = true;
        Cleanup(self.clone())
    }

    #[cfg(test)]
    pub(crate) fn take_checkpoint(&self) -> Option<Box<dyn FnOnce() + Send>> {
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

    pub(in crate::app) fn is_attachment(&self, path: &Path) -> bool {
        self.0.local_files.get().and_then(|local| local.service.get()).is_some_and(|files| files.is_attachment(path))
    }

    pub(in crate::app) fn file_event(&self, event: FileEvent) {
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

    /// The latest published status; empty before the start and after the close.
    pub fn status(&self) -> ProjectStatus {
        self.0.status.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(in crate::app) fn watched(&self) -> bool {
        self.0.watch.get().is_some()
    }

    fn emit(&self, event: StatusEvent) {
        if let Some(watch) = self.0.watch.get() {
            let _ = self.runtime(|| {
                watch(event);
                Ok(())
            });
        }
    }

    /// Store the status: true if it changed.
    fn set_status<'a, 'b>(
        &self,
        working: impl Iterator<Item = &'a str> + Clone,
        waiting: impl Iterator<Item = (WaitKind, i64, &'b str, &'b str)> + Clone,
    ) -> bool {
        self.0.status.lock().unwrap_or_else(PoisonError::into_inner).set(working, waiting)
    }

    /// Tell a changed status and each task that became done. The caller
    /// holds no lock: `emit` may read the status.
    fn tell(&self, changed: bool, tasks: &mut StatusFeed, done: impl Fn(i64) -> Option<String>) {
        if changed {
            self.emit(StatusEvent::Changed);
        }
        for id in std::mem::take(&mut tasks.pending) {
            if !tasks.told.contains(&id)
                && let Some(title) = done(id)
            {
                tasks.told.insert(id);
                self.emit(StatusEvent::TaskFinished { id, title });
            }
        }
    }

    pub(super) fn retire(&self) {
        self.0.stop.store(true, Ordering::Release);
        self.0.events.lock().unwrap_or_else(PoisonError::into_inner).take();
        self.0.inbox.reserve();
        self.file_event(FileEvent::Close);
        let had = std::mem::take(&mut *self.0.status.lock().unwrap_or_else(PoisonError::into_inner));
        if had != ProjectStatus::default() {
            self.emit(StatusEvent::Changed);
        }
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

impl App {
    /// After each event batch: the embedding app's status from the
    /// members, the permission cards, the saved questions, the plans and
    /// the open polls. Plans and polls are read again only after `stale`.
    pub(crate) fn publish_status(&mut self) {
        let Some(control) = self.project_control.as_ref().filter(|c| c.watched()) else {
            self.status_feed.pending.clear();
            return;
        };
        let feed = &mut self.status_feed;
        let (hub, entries) = (&self.hub, &self.entries);
        let kept = feed.kept.get_or_insert_with(|| {
            let mut plans: Vec<i64> = self.review.formal_plans.iter().filter(|&(_, &waits)| waits).map(|(&post, _)| post).collect();
            plans.sort_unstable();
            let mut kept: Vec<_> = plans
                .into_iter()
                .filter_map(|post| entries.iter().rev().find(|e| e.post == post && super::super::is_plan(e)))
                .map(|e| {
                    let text = e.text.strip_prefix("[plan] ").unwrap_or(&e.text);
                    (WaitKind::Plan, e.post, e.who.clone(), text.lines().next().unwrap_or("").to_owned())
                })
                .collect();
            let person = self.opts.human.as_str();
            hub.with_open_polls(|polls| {
                kept.extend(
                    polls
                        .iter()
                        .filter(|p| !p.voters.iter().any(|v| v == person))
                        .map(|p| (WaitKind::Poll, p.id, p.author.clone(), p.question.lines().next().unwrap_or("").to_owned())),
                );
            });
            kept
        });
        let working = self.agents.iter().filter(|a| crate::runtime::hub::MemberState::is_busy(*a)).map(|a| a.name.as_str());
        let permissions = self.asks.iter().map(|&i| {
            let e = &entries[i];
            (WaitKind::Permission, e.serial as i64, e.who.as_str(), e.text.lines().next().unwrap_or(""))
        });
        let questions = self
            .questions
            .iter()
            .map(|q| (WaitKind::Question, q.id, q.member.as_str(), q.questions.first().map_or("", |q| q.question.lines().next().unwrap_or(""))));
        let kept = kept.iter().map(|(kind, key, who, text)| (*kind, *key, who.as_str(), text.as_str()));
        let changed = control.set_status(working, permissions.chain(questions).chain(kept));
        let done = |id| match hub.read(|s| s.task(id)) {
            Ok(Some((status, _, title, _))) if status == "done" => Some(title),
            _ => None,
        };
        control.tell(changed, feed, done);
    }
}

pub(crate) struct Cleanup(Control);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let Control(shared) = &self.0;
        *shared.cleaning.lock().unwrap_or_else(PoisonError::into_inner) = false;
        shared.cleaned.notify_all();
    }
}

/// How the instance shows the group and takes its start decisions.
pub enum Screen<'a> {
    /// No terminal, Tern or HTTP server. A missing decision ends the start
    /// with a `NeedsDecision` error; `attach` supplies the screen.
    Plain(Decisions<'a>),
    /// As `Plain`, but the attached page asks the person each missing
    /// decision. Attach through `Prepared::control` from another thread;
    /// `Control::stop` cancels a decision that waits.
    Page,
    /// A local page whose owner must reveal it when a decision is needed.
    LocalPage(&'a dyn Fn() -> io::Result<()>),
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

    /// Publish `Control::status` and call `emit` on each change and each
    /// finished task, on the instance's thread, with no lock held. `emit`
    /// must return at once: the screen loop waits for it. It may call
    /// `Control::status`. A start with items that wait sends a first
    /// `Changed`; the close sends a last one when the status was not empty.
    /// The status of an instance without it stays empty.
    pub fn with_status(self, emit: impl Fn(StatusEvent) + Send + Sync + 'static) -> Self {
        let _ = self.control.0.watch.set(Box::new(emit));
        self
    }

    /// Take the start decisions and start the runtime on this thread. A
    /// decision that ends the start gives an instance whose `wait` returns
    /// at once.
    pub fn start(self, screen: Screen<'_>) -> io::Result<Instance<'_>> {
        let Self { paths, names, opts, setup, control } = self;
        let stop = &control.0.stop;
        let input = match screen {
            Screen::Plain(decisions) => decisions::Input::Values { decisions, stop },
            Screen::Page => decisions::Input::Page { inbox: &control.0.inbox, stop, pending: None },
            Screen::LocalPage(pending) => decisions::Input::Page { inbox: &control.0.inbox, stop, pending: Some(pending) },
        };
        let started =
            control.runtime(|| begin(paths, names, opts, setup, super::Screen::Plain(control.0.inbox.clone()), input, &control)).map_err(|error| {
                control.retire();
                control.failure().unwrap_or(error)
            })?;
        Ok(Instance { started, resume: None, control })
    }

    pub(crate) fn start_terminal<'a>(
        self,
        resume: Option<&'a ResumeToken>,
        BrowserOptions { headless, expected_restart, allowed, port }: BrowserOptions,
        terminal: &'static TerminalDriver,
    ) -> io::Result<Instance<'a>> {
        let Self { paths, names, opts, setup, control } = self;
        let screen = super::Screen::Browser { headless, expected_restart, allowed, port };
        let started = begin(paths, names, opts, setup, screen, decisions::Input::Screen(terminal), &control)?;
        Ok(Instance { started, resume, control })
    }
}

#[cfg(test)]
mod tests;
