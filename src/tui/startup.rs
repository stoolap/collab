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
use close_screen::{LogSize, Outcome, Progress, Step};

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

/// The model and effort the person picked for member `a`, before a
/// restart, and its program by them (`default`: `--model`).
pub(super) fn kept_pick(a: &mut Agent, paths: &Paths, default: Option<&str>) {
    (a.model, a.effort) = paths.picks(&a.name);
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
        (None, None) => (None, None),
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

pub(super) struct Closing {
    phase: Arc<AtomicU8>,
    members: u8,
    steps: Vec<close_screen::Step>,
    pub(super) log_size: LogSize,
    outcomes: Receiver<(close_screen::Step, Outcome)>,
    pub(super) result: Receiver<io::Result<()>>,
    worker: std::cell::RefCell<Option<thread::JoinHandle<()>>>,
}

impl Closing {
    pub(super) fn progress(&self) -> Progress {
        Progress::new(&self.steps)
    }

    pub(super) fn update(&self, progress: &mut Progress) {
        for (step, outcome) in self.outcomes.try_iter() {
            progress.set(step, outcome);
        }
    }

    pub(super) fn line(&self) -> &'static str {
        let phase = self.phase.load(Ordering::Acquire);
        match (phase & DATABASE != 0, self.members & !phase) {
            (true, _) => "Closing the database. Ctrl+C to exit without waiting.",
            (false, pending) if pending & CLAUDE != 0 => "Closing Claude Code. Ctrl+C to exit without waiting.",
            (false, pending) if pending & OPENAI != 0 => "Closing OpenAI members. Ctrl+C to exit without waiting.",
            (false, pending) if pending & ANTIGRAVITY != 0 => "Closing Antigravity members. Ctrl+C to exit without waiting.",
            _ => "Closing the MCP server. Ctrl+C to exit without waiting.",
        }
    }

    pub(super) fn abort(&self, k: KeyEvent) -> bool {
        close_screen::force_key(k)
            && self.phase.try_update(Ordering::AcqRel, Ordering::Acquire, |p| (p & (FINISHED | ABANDONED) == 0).then_some(p | ABANDONED)).is_ok()
    }

    pub(super) fn wait(self) -> io::Result<()> {
        self.finish(self.result.recv().map_err(io::Error::other).and_then(|r| r))
    }

    pub(super) fn wait_project(self, control: Option<&Control>) -> io::Result<()> {
        let Some(control) = control else { return self.wait() };
        loop {
            let tick = Duration::from_millis(50);
            let wait = control.force_deadline().map_or(tick, |at| at.saturating_duration_since(Instant::now()).min(tick));
            match self.result.recv_timeout(wait) {
                Ok(result) => return self.finish(result),
                Err(mpsc::RecvTimeoutError::Disconnected) => return self.finish(Err(io::Error::other("The project close worker ended without a result"))),
                Err(mpsc::RecvTimeoutError::Timeout) if control.force_deadline().is_some_and(|at| Instant::now() >= at) => {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "The project did not close within five seconds. Cleanup is still running."));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    pub(super) fn poll(&self) -> Option<io::Result<()>> {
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
    pub(super) fn begin_close(&mut self, server: server::Server) -> io::Result<Closing> {
        #[cfg(test)]
        if let Some(checkpoint) = self.project_control.as_ref().and_then(Control::take_checkpoint) {
            return self.begin_close_with(server, checkpoint);
        }
        self.begin_close_with(server, || ())
    }

    pub(super) fn begin_close_with(&mut self, mut server: server::Server, at_database: impl FnOnce() + Send + 'static) -> io::Result<Closing> {
        // what members hold stays theirs, to go on with when collab starts again
        if let Some(control) = &self.project_control {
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
        let planned = member_steps
            .iter()
            .map(|&(step, kind)| (step, Outcome::Members { stopped: processes.iter().filter(|(k, _)| *k == kind).count(), all_stopped: true }))
            .chain([
                (Step::Mcp, Outcome::Mcp { shell_signals: shells.len(), stopped: true }),
                // Allow three digits for an ordinary database close.
                (Step::Database, Outcome::Database(Duration::from_millis(999))),
            ]);
        let log_size = LogSize::new(planned, self.close_summary().usage);
        let side_runs = std::mem::take(&mut self.commands.side_runs);
        let ask_writer = self.ask_log.close();
        if self.restart && !self.input.is_empty() {
            let _ = std::fs::write(self.paths.data.join(DRAFT_FILE), self.input.text());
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
        let cleanup = self.project_control.as_ref().map(Control::cleaning);
        let handle = crate::platform::log::spawn(thread::Builder::new().name("close".into()), move || {
            let cleanup = cleanup;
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
            for worker in shell_workers.into_values() {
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
                    if worker.fetch_or(DATABASE, Ordering::AcqRel) & ABANDONED != 0 {
                        return false;
                    }
                    at_database();
                    true
                },
                |took, ok| {
                    let _ = report.send((close_screen::Step::Database, if ok { Outcome::Database(took) } else { Outcome::Failed }));
                },
            );
            worker.fetch_or(FINISHED, Ordering::Release);
            drop(cleanup);
            let waited = if all_waited { Ok(()) } else { Err(io::Error::other("Could not wait for all project children")) };
            let _ = tx.send(stop.and(close).and(waited));
            if let Some(events) = events {
                let _ = events.send(Ev::Redraw);
            }
        })?;
        Ok(Closing { phase, members, steps, log_size, outcomes, result, worker: std::cell::RefCell::new(Some(handle)) })
    }

    pub(super) fn close_term(
        &mut self,
        term: &mut ratatui::DefaultTerminal,
        rx: &Receiver<Ev>,
        server: &mut Option<server::Server>,
        forced: &mut bool,
    ) -> io::Result<()> {
        let closing = self.begin_close(server.take().ok_or_else(|| io::Error::other("missing server"))?)?;
        let start = Instant::now();
        let mut animate = self.close_screen.confirmed && !self.restart;
        let mut result = None;
        let mut progress = closing.progress();
        let mut last = None;
        loop {
            if result.is_none() {
                result = closing.poll();
                closing.update(&mut progress);
                if result.is_some() {
                    progress.finish();
                    self.close_screen.steps.clone_from(&progress.steps);
                }
            }
            let elapsed = start.elapsed();
            let frame = animate.then(|| progress.frame(elapsed, result.is_some()));
            let completed = result.as_ref().filter(|_| frame.as_ref().is_some_and(|frame| frame.lit == 0));
            let line = if animate { completed.map_or("Closing Collab…", |r| progress.result_title(r)) } else { closing.line() };
            if !animate && result.is_some() {
                return result.unwrap_or(Ok(()));
            }
            let shown = (frame.as_ref().map(|f| (f.lit, f.visible)), line, result.is_some());
            if last != Some(shown) {
                let draw = term.draw(|f| {
                    if let Some(frame) = &frame {
                        let lines = progress.terminal_lines(frame.visible, line, completed.map(|_| self.close_summary().usage), result.is_none());
                        close_screen::draw(f, lines, frame.lit, Some(closing.log_size.cells));
                    } else {
                        f.render_widget(Paragraph::new(line).wrap(Wrap { trim: true }), f.area());
                    }
                });
                if let Err(e) = draw {
                    return result.unwrap_or_else(|| closing.wait()).and(Err(e));
                }
                last = Some(shown);
            }
            if frame.as_ref().is_some_and(|f| f.lit == 0)
                && let Some(result) = result
            {
                return result;
            }
            let wait = frame.and_then(|f| f.next).map_or(Duration::from_millis(100), |at| at.saturating_sub(start.elapsed()));
            match rx.recv_timeout(wait) {
                Ok(Ev::Key(k)) if close_screen::force_key(k) => {
                    if closing.abort(k) {
                        *forced = true;
                        return Ok(());
                    }
                    // The workers are done. Do not wait out the animation.
                    animate = false;
                }
                Ok(Ev::Redraw | Ev::TerminalResize) => last = None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return result.unwrap_or_else(|| closing.wait()),
                _ => {}
            }
        }
    }
}

/// The terminal's keys, pastes, clicks and wheel as events, on a thread.
pub(super) fn read_keys(tx: Sender<Ev>) -> io::Result<()> {
    read_keys_using(tx, event::read)
}

pub(super) fn read_keys_using(tx: Sender<Ev>, mut read: impl FnMut() -> io::Result<TermEvent> + Send + 'static) -> io::Result<()> {
    thread::Builder::new().name("keys".into()).spawn(move || {
        loop {
            let e = match read() {
                Ok(e) => e,
                Err(e) => {
                    let _ = tx.send(Ev::KeyReadFailed(e));
                    return;
                }
            };
            let ev = match e {
                TermEvent::Key(k) => match terminal_input::terminal_key(k) {
                    Some(key) => Ev::Key(key),
                    None => continue,
                },
                TermEvent::Paste(s) => Ev::Paste(s),
                TermEvent::Resize(..) => Ev::TerminalResize,
                TermEvent::Mouse(m) => match m.kind {
                    MouseEventKind::ScrollUp => Ev::Scroll(-1),
                    MouseEventKind::ScrollDown => Ev::Scroll(1),
                    kind if mouse::left(kind) => Ev::Mouse(m),
                    _ => continue,
                },
                _ => continue,
            };
            if tx.send(ev).is_err() {
                break;
            }
        }
    })?;
    Ok(())
}

/// How often `watch_sign_in` looks at the kept sign-in.
pub(super) const SIGN_EVERY: Duration = Duration::from_secs(1);

/// Owns the screen's forwarders and sign-in watcher, including on a failed start.
#[derive(Default)]
pub(super) struct EventWorkers {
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

    pub(super) fn forward<T: Send + 'static>(&mut self, rx: Receiver<T>, tx: Sender<Ev>, f: impl Fn(T) -> Ev + Send + 'static) -> io::Result<()> {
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

/// Sets the terminal's title; not from tests, which run in someone's
/// terminal, nor in an embedding app, which has none.
pub(super) fn set_title(t: &str) {
    if !cfg!(test) && crate::platform::run::get().mode == crate::platform::run::Mode::Cli {
        let _ = crossterm::execute!(io::stdout(), crossterm::terminal::SetTitle(t));
    }
}

impl App {
    /// The tab shows the terminal's title, else the command line: the
    /// person's /rename name, else what a member's `title` named the
    /// session by its work, else Collab; in tern and
    /// outside it.
    pub(super) fn retitle(&mut self) {
        let title = match &self.opts.name {
            Some(n) => n.clone(),
            None => std::fs::read_to_string(self.paths.data.join(TITLE_FILE))
                .ok()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "collab".into()),
        };
        if title != self.surface.title {
            set_title(&title);
            self.surface.title = title;
        }
    }

    pub(super) fn run<W: io::Write>(&mut self, term: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<W>>, rx: &Receiver<Ev>) -> io::Result<()> {
        // in tern, what collab waits on shows in its tab, inbox and Agents widget
        let tern = crate::platform::run::get().tern;
        let (mut reported, mut status, mut scratch) = (String::new(), String::new(), StatusMsg::default());
        // the last events changed nothing drawn: the next frame waits for
        // the tick, not the same frame drawn again
        let (mut drawn_at, mut skip) = (std::time::Instant::now(), false);
        self.prepare_report(tern);
        while !self.quit {
            if !matches!(self.panel, Some((Panel::Branch, _))) {
                self.stop_branch_preview(false);
                self.stop_branch_read();
            }
            self.poll_sign_in();
            self.poll_endpoints();
            self.poll_project_check();
            self.tick_api_waits();
            skip &= !self.tick_spend_history();
            self.publish();
            if tern {
                if self.take_finished_status(&mut status) {
                    let mut out = io::stdout();
                    let _ = out.write_all(status.as_bytes());
                    let _ = out.flush();
                    reported.clear();
                }
                self.program_status(&mut status, &mut scratch);
                if status != reported {
                    let mut out = io::stdout();
                    let _ = out.write_all(status.as_bytes());
                    let _ = out.flush();
                    std::mem::swap(&mut status, &mut reported);
                }
            }
            if self.checked.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) {
                self.announce_update();
                self.refresh_git();
                self.retitle();
                self.check_rules();
                // kept as it goes too, so a crash loses no more than this
                let _ = self.keep();
                self.checked = Some(std::time::Instant::now());
            }
            // My messages closed, however: it opens on its list again
            if !self.keeps_inbox_open() && self.reading.take().is_some() {
                self.left_post();
            }
            // a note half written goes with the Diff or Plan panel, the
            // draft back, as in tern
            if !matches!(self.panel, Some((Panel::Diff | Panel::Plan, _))) {
                self.drop_note();
            }
            // an armed recap wakes the loop when the group has been settled
            // long enough; one due now is written before this frame
            let now = Instant::now();
            let recap = self.recap_tick(now);
            let (expired, suggestion) = self.suggestion_tick(now);
            let (_, job_expiry) = self.expire_failed_jobs(now, false);
            skip &= !expired;
            if !skip {
                term.draw(|f| {
                    if self.close_screen.confirming {
                        self.show_decisions([None; 3], std::time::Instant::now());
                        self.draw_close_prompt(f);
                    } else {
                        self.draw(f);
                    }
                })?;
                drawn_at = std::time::Instant::now();
                #[cfg(test)]
                {
                    self.surface.frames += 1;
                }
            }
            // a working member's spinner and turn time move on their own,
            // and a check's bar
            // the welcome's logo blooms in frames of 34ms
            let bloom = self.blooming().is_some();
            let ticks = self.sign_in.is_some()
                || self.checking_endpoint()
                || self.spend_history_loading()
                || self.agents.iter().any(|a| a.since.is_some())
                || !self.hub.checks().is_empty()
                || bloom;
            let tick = drawn_at + Duration::from_millis(if bloom { 34 } else { 100 });
            // Recheck the local day even if Spend stays open with no active turns.
            let spend_redraw = matches!(self.panel, Some((Panel::Spend, _))).then(|| drawn_at + Duration::from_secs(30));
            let wake = ticks.then_some(tick).into_iter().chain(spend_redraw).chain(recap.map(|left| now + left)).chain(suggestion).chain(job_expiry).min();
            let ev = if let Some(at) = wake {
                match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(ev) => ev,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if ticks {
                            // a waiting restart gives up on time, with no event
                            self.restart_if_idle();
                        }
                        skip = false;
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                let Ok(ev) = rx.recv() else { break };
                ev
            };
            let drawn = self.terminal_batch(ev, rx);
            self.write_selection(term.backend_mut());
            self.restart_if_idle();
            self.prepare_report(tern);
            // with no tick, nothing would draw what waits
            skip = ticks && !drawn && std::time::Instant::now() < tick;
        }
        if tern {
            let _ = io::stdout().write_all(b"\x1b]7501;state=idle:app=collab\x1b\\");
        }
        self.events.key_error.take().map_or(Ok(()), Err)
    }

    pub(super) fn write_selection(&mut self, out: &mut impl io::Write) {
        if matches!(self.layout.selection_clipboard.write(out), Ok(true)) {
            self.terminal_hint = Some(selection::SENT);
        }
    }

    pub(super) fn terminal_batch(&mut self, mut ev: Ev, rx: &Receiver<Ev>) -> bool {
        let mut drawn = false;
        loop {
            // Mouse cells refer to the previous frame. A scroll under a
            // held pointer needs its own frame before the next drag or up.
            let redraw_first = matches!(ev, Ev::TerminalResize)
                || matches!(ev, Ev::Scroll(_))
                    && (self.layout.stream_selection.get_mut().pressed()
                        || self.layout.input_selection.get_mut().pressed()
                        || self.layout.overlay_selection.get_mut().pressed());
            drawn |= self.handle_drawn(ev);
            if redraw_first || self.quit {
                return drawn;
            }
            let Ok(next) = rx.try_recv() else { return drawn };
            ev = next;
        }
    }

    /// The terminal draws the success banner from a root OSC 7501 done record.
    pub(super) fn take_finished_status(&mut self, out: &mut String) -> bool {
        let Some(count) = self.finished.take() else { return false };
        let noun = if count == 1 { "task" } else { "tasks" };
        out.clear();
        out.push_str("\x1b]7501;state=done:app=collab:msg=");
        base64(format!("All work finished · {count} {noun}"), out);
        out.push_str("\x1b\\");
        true
    }

    /// Writes the OSC 7501 program status report to `out`: blocked on a
    /// permission ask or plan, a turn failure, then a message for the person,
    /// working while a member works, else idle. The message is base64.
    pub(super) fn program_status(&mut self, out: &mut String, msg: &mut StatusMsg) {
        use std::fmt::Write as _;
        let kept = msg.unread.take();
        // its conversation left, however: Tern's wait is over for good
        let holding = self.holding();
        if holding.is_none() {
            self.surface.held = None;
        }
        let state = if let Some(&i) = self.asks.front() {
            let e = &self.entries[i];
            msg.text.clear();
            let _ = write!(msg.text, "@{} asks: {}", e.who, e.text.lines().next().unwrap_or(""));
            "blocked:kind=permission"
        } else if let Some(p) = (0..self.entries.len()).rev().find(|&p| self.plan_waiting(p)) {
            // an approval, as a member's ask is, not one more message
            let e = &self.entries[p];
            msg.text.clear();
            let _ = write!(msg.text, "@{}'s plan #{} waits for your approval", e.who, e.post);
            "blocked:kind=permission"
        } else if let Some((i, _, why)) = self.unseen_failures().max_by_key(|&(_, entry, _)| entry) {
            msg.text.clear();
            let _ = write!(msg.text, "@{}'s turn failed: {why}", self.agents[i].name);
            "error"
        } else if let Some(&i) = self.unread.iter().max() {
            // the newest message, written again only when the unread change
            let key = (i, self.entries[i].post, self.unread.len());
            if kept != Some(key) {
                msg.text.clear();
                unread_line(&self.entries[i], key.2, &mut msg.text);
            }
            msg.unread = Some(key);
            "blocked:kind=question"
        } else if let Some(r) = holding {
            // read, but still open where Tern brought it: the same wait,
            // the same text, so no second notification (#22912); after an
            // ask or a failure took the text, its line again
            if kept.is_none() {
                msg.text.clear();
                unread_line(&self.entries[r], 1, &mut msg.text);
            }
            msg.unread = kept.or(Some((r, self.entries[r].post, 1)));
            "blocked:kind=question"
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
        let msg = &msg.text;
        out.clear();
        out.push_str("\x1b]7501;state=");
        out.push_str(state);
        out.push_str(":app=collab");
        if let Some(n) = &self.opts.name {
            out.push_str(":title=");
            base64(n, out);
        }
        if !msg.is_empty() {
            // the protocol takes at most 2048 bytes
            let mut end = msg.len().min(1024);
            while !msg.is_char_boundary(end) {
                end -= 1;
            }
            out.push_str(":msg=");
            base64(&msg[..end], out);
        }
        out.push_str("\x1b\\");
    }
}

/// The message of tern's status, kept between loops: `unread` names the
/// unread messages `text` tells of (the newest's entry and post, and how
/// many), none when it tells of something else.
#[derive(Default)]
pub(super) struct StatusMsg {
    pub(super) text: String,
    unread: Option<(usize, i64, usize)>,
}

impl StatusMsg {
    pub(super) fn question_entry(&self) -> Option<usize> {
        self.unread.map(|(i, _, _)| i)
    }
}

/// Writes the newest of `n` unread messages, `e`, to `out` as a
/// notification says it: `@luna: its first line (+2 more)`. The line is
/// the first that says something, as plain text: no names or re://N
/// before it, no table row or code, no ** or ` marks, cut at 120 characters.
fn unread_line(e: &Entry, n: usize, out: &mut String) {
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
