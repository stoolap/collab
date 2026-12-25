//! A project runtime, started by the CLI in a terminal or a desktop worker:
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

/// What the project does now and what needs the person's attention.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectStatus {
    /// The members that work, ask, join or compact.
    pub working: Vec<String>,
    /// Oldest first in each kind: permissions, questions, plans, then polls.
    pub waiting: Vec<Waiting>,
    /// The person's `/rename` name, as typed. Never the members' title.
    #[serde(default)]
    pub name: Option<String>,
    /// The failures still in My messages, in entry serial order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<FailedMember>,
    /// The last message to the person or failed turn that came in this run,
    /// while it is unread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<UnreadMessage>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UnreadMessage {
    /// Its entry's serial, stable within this project instance.
    pub serial: u64,
    /// Who and the first line, with the count of the other unread messages.
    pub text: String,
    /// A failed turn: `failures` lists it too.
    pub failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FailedMember {
    /// The entry's serial, stable within this project instance.
    pub serial: u64,
    pub member: String,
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
    /// Every member finished its turn: once for each stretch of work.
    Idle { text: String },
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
    /// The message told, and the unread count in its text.
    message: Option<(UnreadMessage, usize)>,
}

impl StatusFeed {
    pub(in crate::app) fn task_notice(&mut self, task: i64) {
        self.pending.push(task);
    }

    /// A plan or a poll changed: read them again at the next publish.
    pub(in crate::app) fn stale(&mut self) {
        self.kept = None;
    }

    fn prepare_kept(&mut self, plans: &HashMap<i64, bool>, entries: &[Entry], hub: &Hub, person: &str) {
        self.kept.get_or_insert_with(|| {
            let mut plans: Vec<i64> = plans.iter().filter(|&(_, &waits)| waits).map(|(&post, _)| post).collect();
            plans.sort_unstable();
            let mut kept: Vec<_> = plans
                .into_iter()
                .filter_map(|post| entries.iter().rev().find(|e| e.post == post && super::super::is_plan(e)))
                .map(|e| {
                    let text = e.text.strip_prefix("[plan] ").unwrap_or(&e.text);
                    (WaitKind::Plan, e.post, e.who.clone(), text.lines().next().unwrap_or("").to_owned())
                })
                .collect();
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
    }
}

impl ProjectStatus {
    /// Make this the given items. Allocates only when they differ: true then.
    fn set<'a, 'b, 'c>(
        &mut self,
        name: Option<&str>,
        working: impl Iterator<Item = &'a str> + Clone,
        waiting: impl Iterator<Item = (WaitKind, i64, &'b str, &'b str)> + Clone,
        failures: Option<impl Iterator<Item = (u64, &'c str)> + Clone>,
        message: Option<&UnreadMessage>,
    ) -> bool {
        let mut now = working.clone();
        let mut same = self.name.as_deref() == name && self.working.iter().all(|name| now.next() == Some(name.as_str())) && now.next().is_none();
        if same {
            let mut now = waiting.clone();
            same = self.waiting.iter().all(|w| now.next() == Some((w.kind, w.key, w.member.as_str(), w.text.as_str()))) && now.next().is_none();
        }
        if same {
            let unchanged = match &failures {
                None => self.failures.is_empty(),
                Some(failures) => self.same_failures(failures.clone()),
            };
            if unchanged && self.message.as_ref() == message {
                return false;
            }
        }
        self.message = message.cloned();
        self.name = name.map(str::to_owned);
        self.working = working.map(str::to_owned).collect();
        self.waiting = waiting.map(|(kind, key, member, text)| Waiting { kind, key, member: member.into(), text: text.into() }).collect();
        self.failures = failures.into_iter().flatten().map(|(serial, member)| FailedMember { serial, member: member.into() }).collect();
        self.failures.sort_unstable_by_key(|f| f.serial);
        true
    }

    fn same_failures<'a>(&self, mut failures: impl Iterator<Item = (u64, &'a str)>) -> bool {
        let mut count = 0;
        let known = failures.all(|(serial, member)| {
            count += 1;
            self.failures.binary_search_by_key(&serial, |f| f.serial).is_ok_and(|i| self.failures[i].member == member)
        });
        known && count == self.failures.len()
    }
}

/// Stops the instance or attaches a screen to it, from any thread.
#[derive(Clone, Default)]
pub struct Control(Arc<Shared>);

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    /// `Outcome::reopen` of a start that ended.
    reopen: AtomicBool,
    events: Mutex<Option<Sender<Ev>>>,
    inbox: WebScreenInbox,
    local_files: OnceLock<LocalFiles>,
    status: Mutex<ProjectStatus>,
    watch: OnceLock<Box<dyn Fn(StatusEvent) + Send + Sync>>,
}

impl Control {
    /// Give the plain screen a transport. A later attach replaces it.
    /// `wake` interrupts the terminal's read. Return false if a newer
    /// attach took its place first.
    pub fn attach(&self, terminal: Box<dyn Terminal + Send>, wake: Arc<dyn Fn() + Send + Sync>) -> bool {
        if self.0.stop.load(Ordering::Acquire) {
            return false;
        }
        let inbox = &self.0.inbox;
        let generation = inbox.reserve();
        !self.0.stop.load(Ordering::Acquire) && inbox.attach(generation, terminal, wake)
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
            (local.emit)(event);
        }
    }

    /// The latest published status; empty before the start, and only a name after the close.
    pub fn status(&self) -> ProjectStatus {
        self.0.status.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(in crate::app) fn watched(&self) -> bool {
        self.0.watch.get().is_some()
    }

    fn emit(&self, event: StatusEvent) {
        if let Some(watch) = self.0.watch.get() {
            watch(event);
        }
    }

    pub(in crate::app) fn members_idle(&self, text: String) {
        self.emit(StatusEvent::Idle { text });
    }

    /// Store the status: true if it changed.
    fn set_status<'a, 'b, 'c>(
        &self,
        name: Option<&str>,
        working: impl Iterator<Item = &'a str> + Clone,
        waiting: impl Iterator<Item = (WaitKind, i64, &'b str, &'b str)> + Clone,
        failures: Option<impl Iterator<Item = (u64, &'c str)> + Clone>,
        message: Option<&UnreadMessage>,
    ) -> bool {
        self.0.status.lock().unwrap_or_else(PoisonError::into_inner).set(name, working, waiting, failures, message)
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
        // The project keeps its name while it closes or restarts.
        let changed = {
            let mut status = self.0.status.lock().unwrap_or_else(PoisonError::into_inner);
            let name = status.name.take();
            let had = std::mem::replace(&mut *status, ProjectStatus { name, ..ProjectStatus::default() });
            had != ProjectStatus::default()
        };
        if changed {
            self.emit(StatusEvent::Changed);
        }
    }

    pub(super) fn prepare_files(&self, paths: &Paths) -> io::Result<()> {
        if let Some(local) = self.0.local_files.get() {
            let _ = local.service.set(Arc::new(ProjectFiles::prepare(&paths.root, &paths.data)?));
        }
        Ok(())
    }

    pub(super) fn reopen(&self) {
        self.0.reopen.store(true, Ordering::Release);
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
    pub(in crate::app) fn person_wait_count(&mut self) -> usize {
        self.status_feed.prepare_kept(&self.review.formal_plans, &self.entries, &self.hub, &self.opts.human);
        self.asks.len() + self.questions.len() + self.status_feed.kept.as_deref().unwrap_or_default().len()
    }

    /// After each event batch: the desktop project's status from the
    /// members, the permission cards, the saved questions, the plans and
    /// the open polls. Plans and polls are read again only after `stale`.
    pub(crate) fn publish_status(&mut self) {
        let Some(control) = self.project_control.as_ref().filter(|c| c.watched()) else {
            self.status_feed.pending.clear();
            return;
        };
        let (hub, entries) = (&self.hub, &self.entries);
        let unread = self.unread.len();
        match self.local_news() {
            None => self.status_feed.message = None,
            Some((_, serial, _)) if self.status_feed.message.as_ref().is_some_and(|(told, n)| (told.serial, *n) == (serial, unread)) => {}
            Some((ix, serial, failed)) => {
                let mut text = String::new();
                self.news_line(ix, unread, &mut text);
                self.status_feed.message = Some((UnreadMessage { serial, text, failed }, unread));
            }
        }
        self.status_feed.prepare_kept(&self.review.formal_plans, entries, hub, &self.opts.human);
        let working = self.agents.iter().filter(|a| crate::runtime::hub::MemberState::is_busy(*a)).map(|a| a.name.as_str());
        let permissions = self.asks.iter().map(|&i| {
            let e = &entries[i];
            (WaitKind::Permission, e.serial as i64, e.who.as_str(), e.text.lines().next().unwrap_or(""))
        });
        let questions = self
            .questions
            .iter()
            .map(|q| (WaitKind::Question, q.id, q.member.as_str(), q.questions.first().map_or("", |q| q.question.lines().next().unwrap_or(""))));
        let kept = self.status_feed.kept.as_deref().unwrap_or_default().iter().map(|(kind, key, who, text)| (*kind, *key, who.as_str(), text.as_str()));
        let failures = if self.surface.unseen_failures.is_empty() {
            None
        } else {
            Some(self.unseen_failures().map(|(member, entry, _)| (entries[entry].serial, self.agents[member].name.as_str())))
        };
        let message = self.status_feed.message.as_ref().map(|(message, _)| message);
        let changed = control.set_status(self.opts.name.as_deref(), working, permissions.chain(questions).chain(kept), failures, message);
        let done = |id| match hub.read(|s| s.task(id)) {
            Ok(Some((status, _, title, _))) if status == "done" => Some(title),
            _ => None,
        };
        control.tell(changed, &mut self.status_feed, done);
    }
}

/// How the instance shows the group and takes its start decisions.
pub enum Screen<'a> {
    /// The page asks each decision without an HTTP listener.
    /// Attach through `Prepared::control` from another thread;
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
    /// Reopen this project after cleanup. A desktop worker reports the
    /// outcome so its supervisor can wait for exit before opening it again.
    pub restart: bool,
    /// The browser connection to hand to the restarted program.
    pub web: Option<crate::web::RestartGuard>,
    /// This run made the repository in a container, and no member started:
    /// the program ends with `REOPEN`.
    pub reopen: bool,
}

impl Outcome {
    /// The exit code that asks Collab Desktop for a new container, with the
    /// new repository's git config and hooks read-only.
    pub const REOPEN: i32 = 76;
}

impl Instance<'_> {
    /// `setup` offers the first-run setup when the group needs it.
    pub fn prepare(paths: Paths, names: Vec<String>, opts: Options, setup: bool) -> Prepared {
        Prepared { paths, names, opts, setup, control: Control::default() }
    }

    #[cfg(test)]
    fn control(&self) -> Control {
        self.control.clone()
    }

    #[cfg(all(test, unix))]
    pub(super) fn app(&mut self) -> &mut App {
        &mut self.started.as_mut().unwrap().app
    }

    /// Run the screen loop until the person quits or `Control::stop`, then
    /// close the group.
    pub fn wait(self) -> io::Result<Outcome> {
        let Some(started) = self.started else {
            self.control.retire();
            return Ok(Outcome { restart: false, web: None, reopen: self.control.0.reopen.load(Ordering::Acquire) });
        };
        let result = started.run(self.resume);
        self.control.retire();
        let (restart, web) = result?;
        Ok(Outcome { restart, web, reopen: false })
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
            Screen::Page => decisions::Input::Page { inbox: &control.0.inbox, stop, pending: None },
            Screen::LocalPage(pending) => decisions::Input::Page { inbox: &control.0.inbox, stop, pending: Some(pending) },
        };
        let started = begin(paths, names, opts, setup, super::Screen::Plain(control.0.inbox.clone()), input, &control).inspect_err(|_| control.retire())?;
        Ok(Instance { started, resume: None, control })
    }

    pub(crate) fn start_terminal<'a>(
        self,
        resume: Option<&'a ResumeToken>,
        browser: BrowserOptions,
        terminal: &'static TerminalDriver,
    ) -> io::Result<Instance<'a>> {
        let Self { paths, names, opts, setup, control } = self;
        let no_terminal = browser.no_terminal();
        let BrowserOptions { headless, attended: _, expected_restart, allowed, port } = browser;
        let screen = super::Screen::Browser { headless, expected_restart, allowed, port };
        let input = if no_terminal {
            // `docker stop` and a service manager send it.
            crate::platform::proc::catch_terminate()?;
            decisions::Input::Page { inbox: &control.0.inbox, stop: &control.0.stop, pending: None }
        } else {
            decisions::Input::Screen(terminal)
        };
        let started = begin(paths, names, opts, setup, screen, input, &control)?;
        Ok(Instance { started, resume, control })
    }

    /// Start the group and wait for its end. A start that SIGTERM stopped has
    /// not failed, and no restart or new container follows SIGTERM.
    pub(crate) fn run_terminal(self, resume: Option<&ResumeToken>, browser: BrowserOptions, terminal: &'static TerminalDriver) -> io::Result<Outcome> {
        let catches = browser.no_terminal();
        let result = self.start_terminal(resume, browser, terminal).and_then(Instance::wait);
        // In a terminal the signal's action is as the caller set it.
        after(result, catches && crate::platform::proc::end_terminate())
    }
}

fn after(result: io::Result<Outcome>, terminated: bool) -> io::Result<Outcome> {
    match result {
        Err(error) if error.kind() != io::ErrorKind::Interrupted => Err(error),
        _ if terminated => Ok(Outcome { restart: false, web: None, reopen: false }),
        result => result,
    }
}

#[test]
fn sigterm_ends_a_restart_and_a_start_but_hides_no_failure() {
    let again = |terminated| after(Ok(Outcome { restart: true, web: None, reopen: true }), terminated).map(|outcome| (outcome.restart, outcome.reopen));
    let failed = |kind: io::ErrorKind| Err(io::Error::from(kind));
    assert_eq!((again(false).unwrap(), again(true).unwrap()), ((true, true), (false, false)));
    assert!(after(failed(io::ErrorKind::Interrupted), false).is_err() && after(failed(io::ErrorKind::Interrupted), true).is_ok());
    assert!(after(failed(io::ErrorKind::Other), true).is_err());
}

#[cfg(test)]
mod tests;
