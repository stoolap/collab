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

//! The screen's start and close: what a stopped collab left, the roles and
//! picks kept, the event threads, the loop and the closing.

use super::*;
use close_screen::{Outcome, Progress};
use unicode_segmentation::UnicodeSegmentation;

/// Finishes the /rename a stopped collab left half done:
/// its branch, worktree, env file, rows and kept members and picks all
/// under the new name. The rename, (old, new); none when none was left.
/// One that cannot be finished stops the start, its record kept for the
/// next: no member starts half moved.
pub(super) fn finish_rename(paths: &Paths, hub: &Hub) -> io::Result<Option<(String, String)>> {
    let Some((old, new)) = paths.pending_rename()? else {
        return Ok(None);
    };
    // its rows under the new name already when the old has none
    worktree::finish_tree(paths, &old, &new)
        .and_then(|()| hub.write(|s| if s.known(&old)? { s.rename_member(&old, &new, false) } else { Ok(()) }).map_err(|e| e.to_string()))
        .and_then(|()| paths.rename_kept(&old, &new).map_err(|e| e.to_string()))
        .map_err(|e| io::Error::other(format!("finishing the rename of @{old} to @{new}, which collab stopped in: {e}")))?;
    paths.end_rename();
    agents::keep_renamed(paths, &old, &new);
    rename_context(paths, &old, &new);
    crate::log!("collab: finished renaming @{old} to @{new}");
    Ok(Some((old, new)))
}

/// Whether member `n` starts in plan mode: a plan of its own waits, or
/// it called plan_mode and a restart came before its plan post.
pub(super) fn kept_planning(paths: &Paths, hub: &Hub, n: &str) -> bool {
    let waits = hub.write(|s| s.planning(n)).unwrap_or_else(|e| {
        crate::log!("collab: @{n}'s plan: {e}");
        false
    });
    waits || crate::platform::paths::planning_file(&paths.data, n).exists()
}

/// Runs the screen until the user quits. Returns whether the user asked
/// for /restart.
/// The roles the person set, kept in the data, into the hub: a start does
/// it, as a test of a restarted collab does.
pub(super) fn load_roles(paths: &Paths, hub: &Hub) {
    hub.set_roles(paths.roles().into_iter().filter_map(|(n, r)| Some((n, Role::parse(&r)?))).collect());
}

/// The model, effort and speed mode the person picked for member `a`,
/// before a restart, and its program by them (`default`: `--model`).
pub(super) fn kept_pick(a: &mut Agent, paths: &Paths, default: Option<&str>) {
    let pick = paths.pick(&a.name);
    // a word this collab does not know is no mode
    (a.model, a.effort, a.speed) = (pick.model, pick.effort, pick.speed.as_deref().and_then(harness::Speed::parse));
    // the start sets its task's effort (`sync_efforts`)
    a.auto_effort = pick.auto;
    a.harness = harness::Kind::of(a.model.as_deref().or(default));
}

/// Member `n` as a start finds it: its saved session, picks, spend and
/// what it was told before a restart.
pub(super) fn kept_agent(paths: &Paths, hub: &Hub, opts: &Options, route: harness::provider::Route, n: &str) -> (Agent, bool) {
    let saved = hub.write(|s| s.saved_session(n)).unwrap_or_else(|e| {
        crate::log!("collab: @{n}'s saved session: {e}");
        None
    });
    // --resume with the session a member was forked from goes on
    // with that member's own session; another one forks anew
    let (origin, session) = match (opts.resume.iter().find(|(r, _)| r == n), saved) {
        (Some((_, r)), Some((s, Some(o)))) if *r == o => (Some(o), Some(s)),
        (Some((_, r)), _) => (Some(r.clone()), None),
        (None, Some((s, o))) => (o, Some(s)),
        // one /spawn --resume added goes on with its copy once it starts
        (None, None) => (
            hub.read(|s| s.waiting_origin(n)).unwrap_or_else(|e| {
                crate::log!("collab: the session @{n} goes on with: {e}");
                None
            }),
            None,
        ),
    };
    let mut a = Agent::new(n, paths.root.clone(), origin, session);
    kept_pick(&mut a, paths, opts.model.as_deref());
    let model = a.model.as_deref().or(opts.model.as_deref());
    let moves = a.session.as_deref().into_iter().chain(a.origin.as_deref()).any(|s| !harness::others::member::session_matches(s, model));
    if moves {
        a.session = None;
        a.origin = None;
        if let Err(e) = hub.write(|s| s.forget_session(n)) {
            crate::log!("collab: could not forget @{n}'s session: {e}");
        }
    }
    // a session belongs to the directory it began in
    if a.origin.is_none() {
        a.dir = worktree::workdir_for(paths, n, Some(hub));
    }
    // its spend and contexts before a restart
    a.other_address = harness::claude::address::member_other(&a.launch(paths, opts, "", None));
    if a.price_unknown()
        && let Ok(used) = hub.read(|s| s.turns_used(n, crate::store::CLAUDE_OTHER))
    {
        a.tokens = used;
    }
    match hub.write(|s| stoolap::Result::Ok((s.turns(n, agents::CONTEXTS)?, s.turn_cost(n, a.harness.provider())?, s.turn_api(n)?))) {
        Ok((turns, (base, reported_usd), api)) => {
            a.carry(&turns, base);
            a.reported_usd = reported_usd;
            a.api_spent = api;
            openai_card(&mut a, hub, opts.model.as_deref(), route);
        }
        Err(e) => crate::log!("collab: @{n}'s turns: {e}"),
    }
    a.planning = kept_planning(paths, hub, n);
    // told its new name, as /rename tells it
    // (kept: a restart before its next start does not lose it)
    a.renamed_from = agents::kept_renamed(paths, n);
    (a, moves)
}

/// The server while collab starts: a start that fails or panics before
/// the screen takes it stops, drains and closes it, so the database's
/// lock and checkpoint do not wait on the threads that hold the hub.
pub(super) struct Starting(pub(super) Option<server::Server>);

impl Drop for Starting {
    fn drop(&mut self) {
        if let Some(server) = self.0.take() {
            let log = server.log.clone();
            let _scope = log.enter();
            if let Err(e) = server.close() {
                crate::log!("collab: closing the database after a failed start: {e}");
            }
        }
    }
}

const CLAUDE: u8 = 1 << 0;
const OPENAI: u8 = 1 << 1;
const ANTIGRAVITY: u8 = 1 << 2;
const DATABASE: u8 = 1 << 3;
const FINISHED: u8 = 1 << 4;
const ABANDONED: u8 = 1 << 5;

pub(crate) struct Closing {
    phase: Arc<AtomicU8>,
    members: u8,
    steps: Vec<close_screen::Step>,
    /// How many members' processes the close stops.
    pub(crate) stopping: usize,
    outcomes: Receiver<(close_screen::Step, Outcome)>,
    pub(super) result: Receiver<io::Result<()>>,
    worker: std::cell::RefCell<Option<thread::JoinHandle<()>>>,
}

impl Closing {
    pub(crate) fn progress(&self) -> Progress {
        Progress::new(&self.steps)
    }

    pub(crate) fn update(&self, progress: &mut Progress) {
        for (step, outcome) in self.outcomes.try_iter() {
            progress.set(step, outcome);
        }
    }

    pub(crate) fn line(&self) -> &'static str {
        let phase = self.phase.load(Ordering::Acquire);
        match (phase & DATABASE != 0, self.members & !phase) {
            (true, _) => "Closing the database. Ctrl+C to exit without waiting.",
            (false, pending) if pending & CLAUDE != 0 => "Closing Claude Code. Ctrl+C to exit without waiting.",
            (false, pending) if pending & OPENAI != 0 => "Closing OpenAI members. Ctrl+C to exit without waiting.",
            (false, pending) if pending & ANTIGRAVITY != 0 => "Closing Antigravity members. Ctrl+C to exit without waiting.",
            _ => "Closing the MCP server. Ctrl+C to exit without waiting.",
        }
    }

    pub(crate) fn abort(&self, k: KeyEvent) -> bool {
        close_screen::force_key(k)
            && self.phase.try_update(Ordering::AcqRel, Ordering::Acquire, |p| (p & (FINISHED | ABANDONED) == 0).then_some(p | ABANDONED)).is_ok()
    }

    pub(crate) fn wait(self) -> io::Result<()> {
        self.finish(self.result.recv().map_err(io::Error::other).and_then(|r| r))
    }

    pub(crate) fn poll(&self) -> Option<io::Result<()>> {
        match self.result.try_recv() {
            Ok(result) => Some(self.finish(result)),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(e) => Some(self.finish(Err(io::Error::other(e)))),
        }
    }

    fn finish(&self, result: io::Result<()>) -> io::Result<()> {
        if let Some(worker) = self.worker.borrow_mut().take() {
            worker.join().map_err(|_| io::Error::other("The project close worker panicked"))?;
        }
        result
    }
}

impl App {
    pub(super) fn set_terminal_title(&self, title: &str) {
        if let Some(set_title) = self.terminal_title {
            set_title(title);
        }
    }

    /// Waits for the close and keeps how its steps ended, which the Web's
    /// last frame tells.
    pub(super) fn wait_closed(&mut self, closing: Closing) -> io::Result<()> {
        let result = closing.finish(closing.result.recv().map_err(io::Error::other).and_then(|r| r));
        let mut progress = closing.progress();
        closing.update(&mut progress);
        progress.finish();
        self.close_screen.steps = progress.steps;
        result
    }

    pub(crate) fn begin_close(&mut self, mut server: server::Server) -> io::Result<Closing> {
        // what members hold stays theirs, to go on with when collab starts again
        if let Some(control) = &self.project_control {
            // a page that comes during the close gets no screen and no files
            control.stop();
            control.file_event(FileEvent::Close);
        }
        let sign_in = self.sign_in.take();
        let endpoints = self.other_endpoints.take();
        self.stop_branch_preview(false);
        self.stop_branch_read();
        self.hub.stop();
        self.event_workers.cancel();
        self.logout_stop.store(true, Ordering::Relaxed);
        self.picker.stop_external_models();
        let quota = self.end_antigravity_quota();
        let codex_read = self.end_codex_limits();
        let mut members = 0;
        let mut present = 0;
        let mut processes = Vec::new();
        for a in &mut self.agents {
            let kind = match a.harness {
                harness::Kind::Claude => CLAUDE,
                // in-process threads, stopped as OpenAI's are
                harness::Kind::OpenAi | harness::Kind::Wrapper | harness::Kind::Others => OPENAI,
                harness::Kind::Antigravity => ANTIGRAVITY,
            };
            if !a.removed && a.harness != harness::Kind::Wrapper {
                present |= kind;
            }
            if let Some(process) = a.take_process() {
                members |= kind;
                present |= kind;
                processes.push((kind, process));
            }
        }
        let member_steps: Vec<_> = [(close_screen::Step::Claude, CLAUDE), (close_screen::Step::OpenAi, OPENAI), (close_screen::Step::Antigravity, ANTIGRAVITY)]
            .into_iter()
            .filter(|&(_, kind)| present & kind != 0)
            .collect();
        let mut steps: Vec<_> = member_steps.iter().map(|&(step, _)| step).collect();
        steps.extend([close_screen::Step::Mcp, close_screen::Step::Database]);
        let shells = std::mem::take(&mut self.shells);
        let shell_workers = std::mem::take(&mut self.shell_workers);
        let merges = self.merges.take();
        let catalog = self.picker.external_worker.take();
        let stopping = processes.len();
        let side_runs = std::mem::take(&mut self.commands.side_runs);
        let ask_writer = self.ask_log.close();
        if self.restart && !self.input.is_empty() {
            let _ = std::fs::write(self.paths.data.join(DRAFT_FILE), self.input.text());
        }
        if self.restart {
            self.keep_stopped_jobs();
        }
        // the stream too, also on /quit: the next start shows it again
        if let Err(e) = self.keep() {
            crate::log!("collab: keeping the stream: {e}");
        }
        // also on /quit: the next start delivers them
        if !self.held.is_empty() {
            let lines: Vec<String> = self.held.iter().filter_map(|h| serde_json::to_string(h).ok()).collect();
            let _ = std::fs::write(self.paths.data.join(WAKES_FILE), lines.join("\n"));
        }
        let (tx, result) = mpsc::channel();
        let (report, outcomes) = mpsc::channel();
        let phase = Arc::new(AtomicU8::new(0));
        let worker = phase.clone();
        let events = self.tx.clone();
        let mut event_workers = std::mem::take(&mut self.event_workers);
        let handle = crate::platform::log::spawn(thread::Builder::new().name("close".into()), move || {
            let stop = server.stop();
            for (_, process) in &mut processes {
                process.kill();
            }
            let shell_signals = shells.into_iter().filter(|&pid| crate::platform::proc::signal_group(pid).unwrap_or(false)).count();
            drop(sign_in);
            drop(endpoints);
            let mut all_waited = true;
            for (step, kind) in member_steps {
                let (mut stopped, mut all_stopped) = (0, true);
                for (_, process) in processes.iter_mut().filter(|(k, _)| *k == kind) {
                    if process.wait() {
                        stopped += 1;
                    } else {
                        all_stopped = false;
                        all_waited = false;
                        crate::log!("collab: could not wait for a member during shutdown");
                    }
                }
                let _ = report.send((step, Outcome::Members { stopped, all_stopped }));
                worker.fetch_or(kind, Ordering::Release);
            }
            for (worker, _) in shell_workers.into_values() {
                all_waited &= worker.join().unwrap_or(false);
            }
            // the hub stops: each /btw kills its process and ends
            for run in side_runs {
                let _ = run.thread.join();
            }
            // stopped, it ends within one poll, its codex killed and reaped
            if let Some(read) = codex_read {
                let _ = read.join();
            }
            if let Some(read) = quota {
                let _ = read.join();
            }
            // the asks rows and answers still queued, before the database closes
            if let Some(writer) = ask_writer {
                let _ = writer.join();
            }
            drop(merges);
            if let Some(worker) = catalog {
                let _ = worker.join();
            }
            event_workers.stop();
            let close = server.close_with(
                |mcp_stopped| {
                    let _ = report.send((close_screen::Step::Mcp, Outcome::Mcp { shell_signals, stopped: mcp_stopped && stop.is_ok() }));
                    worker.fetch_or(DATABASE, Ordering::AcqRel) & ABANDONED == 0
                },
                |took, ok| {
                    let _ = report.send((close_screen::Step::Database, if ok { Outcome::Database(took) } else { Outcome::Failed }));
                },
            );
            worker.fetch_or(FINISHED, Ordering::Release);
            let waited = if all_waited { Ok(()) } else { Err(io::Error::other("Could not wait for all project children")) };
            let _ = tx.send(stop.and(close).and(waited));
            if let Some(events) = events {
                let _ = events.send(Ev::Redraw);
            }
        })?;
        Ok(Closing { phase, members, steps, stopping, outcomes, result, worker: std::cell::RefCell::new(Some(handle)) })
    }
}

/// How often `watch_sign_in` looks at the kept sign-in.
pub(super) const SIGN_EVERY: Duration = Duration::from_secs(1);

/// Owns the screen's forwarders and sign-in watcher, including on a failed start.
#[derive(Default)]
pub(crate) struct EventWorkers {
    stop: Arc<AtomicBool>,
    threads: std::cell::RefCell<Vec<thread::JoinHandle<()>>>,
}

impl EventWorkers {
    pub(super) fn spawn(&self, name: &str, work: impl FnOnce(Arc<AtomicBool>) + Send + 'static) -> io::Result<()> {
        let mut threads = self.threads.borrow_mut();
        threads.retain(|worker| !worker.is_finished());
        let stop = self.stop.clone();
        let worker = crate::platform::log::spawn(thread::Builder::new().name(name.into()), move || {
            if !stop.load(Ordering::Acquire) {
                work(stop);
            }
        })?;
        threads.push(worker);
        Ok(())
    }

    pub(super) fn after(&self, name: &str, delay: Duration, work: impl FnOnce(Arc<AtomicBool>) + Send + 'static) -> io::Result<()> {
        self.spawn(name, move |stop| {
            if event_delay(&stop, delay) {
                work(stop);
            }
        })
    }

    pub(super) fn after_event(&self, name: &str, delay: Duration, tx: Sender<Ev>, ev: Ev) -> io::Result<()> {
        self.after(name, delay, move |_| {
            let _ = tx.send(ev);
        })
    }

    /// A sign-in elsewhere moves the members without a message. Take the
    /// first stamp before spawning so even a late thread sees the change.
    pub(super) fn watch_sign_in<T: PartialEq + Send + 'static>(
        &mut self,
        tx: Sender<Ev>,
        every: Duration,
        stamp: impl Fn() -> T + Send + 'static,
    ) -> io::Result<()> {
        if self.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut last = stamp();
        self.spawn("sign-in", move |stop| {
            while !stop.load(Ordering::Acquire) {
                thread::park_timeout(every);
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let now = stamp();
                if now != last {
                    last = now;
                    if tx.send(Ev::SignChanged).is_err() {
                        break;
                    }
                }
            }
        })
    }

    pub(crate) fn forward<T: Send + 'static>(&mut self, rx: Receiver<T>, tx: Sender<Ev>, f: impl Fn(T) -> Ev + Send + 'static) -> io::Result<()> {
        self.forward_and_wake(rx, tx, f, || ())
    }

    pub(super) fn forward_and_wake<T: Send + 'static>(
        &self,
        rx: Receiver<T>,
        tx: Sender<Ev>,
        f: impl Fn(T) -> Ev + Send + 'static,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<()> {
        self.spawn("screen-forward", move |stop| {
            while !stop.load(Ordering::Acquire) {
                // A producer may still hold its sender when the screen closes.
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(v) if !stop.load(Ordering::Acquire) => {
                        if tx.send(f(v)).is_err() {
                            break;
                        }
                        wake();
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    _ => break,
                }
            }
        })
    }

    fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        for worker in self.threads.borrow().iter() {
            worker.thread().unpark();
        }
    }

    fn stop(&mut self) {
        self.cancel();
        for worker in self.threads.get_mut().drain(..) {
            if worker.join().is_err() {
                crate::log!("collab: a screen event worker panicked");
            }
        }
    }
}

/// Wait for a project worker's timer, or for its owner to cancel and unpark it.
pub(super) fn event_delay(stop: &AtomicBool, delay: Duration) -> bool {
    let start = Instant::now();
    while !stop.load(Ordering::Acquire) {
        let remaining = delay.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return true;
        }
        thread::park_timeout(remaining);
    }
    false
}

impl Drop for EventWorkers {
    fn drop(&mut self) {
        self.stop();
    }
}

#[test]
fn screen_workers_stop_before_start_and_join_with_live_senders() {
    let (events, rx) = mpsc::channel();
    let (tx, input) = mpsc::channel();
    let mut workers = EventWorkers::default();
    workers.forward(input, events.clone(), |()| Ev::Redraw).unwrap();
    workers.watch_sign_in(events.clone(), Duration::from_secs(60), || ()).unwrap();
    tx.send(()).unwrap();
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Ev::Redraw)));
    workers.stop();
    assert!(tx.send(()).is_err());

    let (tx, input) = mpsc::channel();
    tx.send(()).unwrap();
    workers.forward(input, events.clone(), |()| Ev::Redraw).unwrap();
    workers.watch_sign_in::<()>(events, Duration::from_secs(60), || panic!("read the stamp after stop")).unwrap();
    workers.stop();
    assert!(tx.send(()).is_err());
    assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
}

#[test]
#[ignore = "measure on a quiet core"]
fn screen_forward_event_cost() {
    let (sender, input) = mpsc::channel();
    let (events, output) = mpsc::channel();
    let mut workers = EventWorkers::default();
    workers.forward(input, events, |()| Ev::Redraw).unwrap();
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    sender.send(()).unwrap();
    assert!(matches!(output.recv().unwrap(), Ev::Redraw));
    let (allocs, bytes) = (crate::ALLOCS.load(Ordering::Relaxed), crate::ALLOC_BYTES.load(Ordering::Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        sender.send(()).unwrap();
        assert!(matches!(output.recv().unwrap(), Ev::Redraw));
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Ordering::Relaxed) - allocs, crate::ALLOC_BYTES.load(Ordering::Relaxed) - bytes);
}

/// The start's line when the group has more than store::MESSAGES_WARN
/// messages.
pub(super) fn many_messages(n: i64) -> Option<String> {
    (n > crate::store::MESSAGES_WARN)
        .then(|| format!("The group has {n} messages. collab deletes none of them; `collab doctor` shows the size of the database."))
}

impl App {
    /// The tab shows the terminal's title, else the command line: the
    /// person's /rename name, else what a member's `title` named the
    /// session by its work, else Collab; in tern and
    /// outside it.
    pub(crate) fn retitle(&mut self) {
        let title = match &self.opts.name {
            Some(n) => n.clone(),
            None => std::fs::read_to_string(self.paths.data.join(TITLE_FILE))
                .ok()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "collab".into()),
        };
        if title != self.surface.title {
            self.set_terminal_title(&title);
            self.surface.title = title;
        }
    }

    /// Writes an OSC 7501 record to `out`: collab's `state`, under the
    /// person's /rename name if `named`, with `msg` as base64.
    fn status_record(&self, state: &str, named: bool, msg: &str, out: &mut String) {
        out.clear();
        out.push_str("\x1b]7501;state=");
        out.push_str(state);
        out.push_str(":app=collab");
        if let Some(n) = self.opts.name.as_ref().filter(|_| named) {
            out.push_str(":title=");
            base64(n, out);
        }
        if !msg.is_empty() {
            // the protocol takes at most 2048 bytes
            out.push_str(":msg=");
            base64(&msg[..msg.floor_char_boundary(1024)], out);
        }
        out.push_str("\x1b\\");
    }

    /// The one-time record that all members finished their turns, as `text`
    /// says it. Only the page's is `named`: Tern puts the tab's title, the
    /// same name, over the banner it draws.
    pub(crate) fn done_status(&self, text: &str, named: bool, out: &mut String) {
        self.status_record("done", named, text, out);
    }

    /// Writes the OSC 7501 program status report to `out`: blocked on a
    /// permission ask or plan, a turn failure, then a message for the person,
    /// working while a member works, else idle. What came last leads the
    /// text of the one that holds the status. The message is base64.
    pub(crate) fn program_status(&mut self, out: &mut String, msg: &mut StatusMsg) {
        use std::fmt::Write as _;
        let kept = msg.line.take();
        msg.question = None;
        let held = self.held_message();
        // read, but still open where Tern brought it: the same wait
        let message = self.unread.iter().copied().max().max(held);
        let failure = || self.unseen_failures().map(|(_, entry, _)| entry).max();
        let base = self.asks.front().copied().or_else(|| (0..self.entries.len()).rev().find(|&p| self.plan_waiting(p)));
        let (base, mut state) = match base.or_else(failure) {
            Some(ix) => (Some(ix), if base.is_some() { "blocked:kind=permission" } else { "error" }),
            None => (message, "blocked:kind=question"),
        };
        let lead = self.leading(base, held);
        let state = if let Some(ix) = base {
            let lead_is_message = lead.is_some_and(|lead| Some(lead) == held || self.unread.contains(&lead) && !self.plan_waiting(lead));
            // a failed turn does not hide the message that came after it
            if state == "error" && lead_is_message {
                state = "blocked:kind=question";
            }
            if state == "blocked:kind=question" {
                msg.question = lead.or(base);
            }
            let unread = self.unread.len() + usize::from(held.is_some_and(|h| message == Some(h) && !self.unread.contains(&h)));
            // written again only when what waits changes
            let line = (state, self.entries[ix].serial, lead.map(|lead| self.entries[lead].serial), unread);
            if kept != Some(line) {
                msg.text.clear();
                if let Some(lead) = lead {
                    self.news_line(lead, unread, &mut msg.text);
                    msg.text.push_str(" · ");
                }
                self.news_line(ix, unread, &mut msg.text);
            }
            msg.line = Some(line);
            state
        } else if self.agents.iter().any(|a| a.since.is_some()) {
            msg.text.clear();
            for a in self.agents.iter().filter(|a| a.since.is_some()) {
                let _ = write!(msg.text, "@{} ", a.name);
            }
            msg.text.push_str("working");
            "working"
        } else {
            msg.text.clear();
            "idle"
        };
        self.status_record(state, true, &msg.text, out);
    }
}

/// The message of tern's status, kept between loops: `line` names what
/// `text` tells of (the state, the entry that holds it, the one that leads
/// the text and how many messages wait), none when nothing waits.
#[derive(Default)]
pub(crate) struct StatusMsg {
    pub(crate) text: String,
    line: Option<(&'static str, u64, Option<u64>, usize)>,
    question: Option<usize>,
}

impl StatusMsg {
    /// What the page's notice says once all members are idle: what still
    /// waits for the person goes before `idle`, as the page shows one notice.
    /// The page cuts a notice's end, so what waits is cut here to leave room.
    pub(super) fn with_idle(&self, idle: String) -> String {
        // notify.ts's bodyLimit, in UTF-16 units
        const SHOWN: usize = 120;
        const SEP: &str = " · ";
        let units = |s: &str| s.chars().map(char::len_utf16).sum::<usize>();
        if self.line.is_none() {
            return idle;
        }
        let room = SHOWN.saturating_sub(units(SEP) + units(&idle));
        if units(&self.text) <= room {
            return [&self.text, SEP, &idle].concat();
        }
        let mut used = 1; // the …
        let kept = self.text.graphemes(true).take_while(|g| {
            used += units(g);
            used <= room
        });
        let end = kept.map(str::len).sum();
        [self.text[..end].trim_end(), "…", SEP, &idle].concat()
    }

    /// The message that a question state tells of.
    pub(super) fn question_entry(&self) -> Option<usize> {
        self.question
    }
}

/// Writes the newest of `n` unread messages, `e`, to `out` as a
/// notification says it: `@lark: its first line (+2 more)`. The line is
/// the first that says something, as plain text: no names or re://N
/// before it, no table row or code, no ** or ` marks, cut at 120 characters.
pub(super) fn unread_line(e: &Entry, n: usize, out: &mut String) {
    use std::fmt::Write as _;
    const SHOWN: usize = 120;
    // a reply's head goes before the fence scan: a table or fence may follow it on its line
    let body = tsp::reply_parts(&e.detail).map_or(e.detail.as_str(), |(_, _, body)| body);
    let s = prose_lines(body).map(said).find(|s| !s.is_empty() && !s.starts_with('|')).unwrap_or("");
    let _ = write!(out, "@{}: ", e.who);
    let mut chars = notice_chars(s);
    out.extend(chars.by_ref().take(SHOWN));
    if chars.next().is_some() {
        out.push('…');
    }
    if n > 1 {
        let _ = write!(out, " (+{} more)", n - 1);
    }
}

/// What a post's `line` says without the names it is for, the message it
/// answers (`re #5 ("…"):`, re://5) and a heading's marks: empty for a
/// line of those alone.
fn said(line: &str) -> &str {
    let mut s = hub::own_words(line.trim());
    loop {
        s = if let Some(r) = s.strip_prefix("re://") {
            r.trim_start_matches(|c: char| c.is_ascii_digit())
        } else if s.starts_with('@') {
            s.split_once(' ').map_or("", |(_, r)| r)
        } else {
            break;
        }
        .trim_start();
    }
    // a reply's head alone, with a quote or not: own_words keeps it when nothing follows
    if let Some(head) = s.strip_prefix("re #")
        && (head.ends_with("\"):") || head.strip_suffix(':').is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())))
    {
        return "";
    }
    notice_line(s)
}

/// The lines of `text` outside code, trimmed at the start: a fence and
/// what it holds are left out. Only a fence of the open one's mark, at
/// least as long and alone on its line, closes it.
pub(super) fn prose_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut fence: Option<(u8, usize)> = None;
    text.lines().map(str::trim_start).filter(move |l| {
        let mark = l.bytes().next().filter(|&b| b == b'`' || b == b'~');
        let run = mark.map_or(0, |m| l.bytes().take_while(|&b| b == m).count());
        match (fence, mark) {
            (None, Some(m)) if run >= 3 => fence = Some((m, run)),
            (Some((open, len)), Some(m)) if m == open && run >= len && l[run..].trim().is_empty() => fence = None,
            (None, _) => return true,
            _ => {}
        }
        false
    })
}

pub(super) fn notice_line(s: &str) -> &str {
    // "## Result" is a heading, "#1216 is done" a task
    let h = s.trim_start_matches('#');
    if h.len() < s.len() && (h.is_empty() || h.starts_with(' ')) { h.trim_start() } else { s }
}

pub(super) fn notice_chars(s: &str) -> impl Iterator<Item = char> + '_ {
    s.split("**").flat_map(str::chars).filter(|&c| c != '`')
}
impl App {
    /// Tells the hub what each member is doing, for the others' `read`.
    pub(crate) fn publish(&self) {
        for a in self.agents.iter().filter(|a| !a.removed) {
            self.hub.set_doing(&a.name, &activity(a), a.doing_for());
            self.hub.set_warm(&a.name, a.cache.map(|(t, ttl)| t + ttl));
        }
        let unread: Vec<i64> = self.unread.iter().map(|&i| self.entries[i].post).collect();
        self.hub.set_unread(&unread);
    }
}
