//! The long runs that members start in their shells (`runtime::runs`), each
//! as one live row. A run of a background job shows on that job's row. Each
//! other run gets a row of its own in `Agent::runs`. A CI run or pull request
//! goes on without the call that asks for it: collab reads it itself while
//! the shell that asked lives.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{App, Ev, RUN_EVERY, ci, tsp::job_ref};
use crate::nextest;
use crate::runtime::member::Job;
use crate::runtime::runs::{Ci, Progress, Run, WATCHED};

/// A run that ends sooner opens no row.
const SHOWN_AFTER: Duration = Duration::from_secs(3);
/// How often a shell that asks for a CI run is looked for.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// The least time between two updates that the runs' reports cause.
pub(super) const UPDATE_EVERY: Duration = Duration::from_millis(500);
/// What the closer look at a run says in place of an output.
pub(crate) const NO_OUTPUT: &str = "Collab shows only the progress of this run.";

pub(crate) struct LiveRuns {
    /// By the row's ref.
    views: HashMap<String, View>,
    /// A timer will send `Ev::Runs(true)`.
    timed: bool,
    /// Members' shells report their runs, with the folder of each.
    pub(crate) reported: bool,
    pub(crate) gh: OsString,
}

impl Default for LiveRuns {
    fn default() -> Self {
        Self { views: HashMap::new(), timed: false, reported: WATCHED, gh: "gh".into() }
    }
}

#[cfg(all(test, unix))]
impl LiveRuns {
    pub(crate) fn queries(&self) -> usize {
        self.views.values().filter(|view| view.query.is_some()).count()
    }

    /// As if the time between two queries had passed.
    pub(crate) fn make_due(&mut self) {
        self.views.values_mut().filter_map(|view| view.query.as_mut()).for_each(|query| query.due = Some(Instant::now()));
    }
}

#[derive(Default)]
struct View {
    tests: Option<nextest::Progress>,
    ask: Option<Ask>,
    /// Of the member's views that ask for one CI run, one has the query.
    query: Option<Query>,
}

impl View {
    /// Asks for nothing from now on. Its query is `free` for another view,
    /// with the `jobs` that it read last.
    fn leave(&mut self, jobs: Option<&Vec<ci::Job>>, free: &mut Vec<Free>) {
        if let (Some(ask), Some(query)) = (self.ask.take(), self.query.take()) {
            free.push(Free { ask, due: query.due, jobs: jobs.cloned() });
        }
    }
}

/// What a query leaves for the view that goes on with it.
struct Free {
    ask: Ask,
    due: Option<Instant>,
    jobs: Option<Vec<ci::Job>>,
}

/// A CI run or pull request, and how gh reads it.
struct Ask {
    member: String,
    ci: Ci,
    args: Vec<String>,
    /// None: the project's folder.
    folder: Option<PathBuf>,
}

impl Ask {
    fn new(member: &str, ci: Ci, repo: Option<&str>, folder: Option<PathBuf>) -> Self {
        Self { member: member.to_owned(), args: ci::query(&ci, repo), ci, folder }
    }

    fn is(&self, other: &Ask) -> bool {
        self.member == other.member && self.ci == other.ci
    }
}

/// Its end stops the gh that reads for the query.
#[derive(Default)]
struct Left(Arc<AtomicBool>);

impl Drop for Left {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct Query {
    /// When gh reads it next; none while gh reads it.
    due: Option<Instant>,
    left: Left,
}

fn is_of(run: &Run, job: &Job) -> bool {
    job.source.as_ref().is_some_and(|source| source.session == run.session) || job.log.is_some_and(|log| [run.log, run.report.out].contains(&Some(log)))
}

fn sooner(next: &mut Option<Instant>, at: Instant) {
    *next = Some(next.map_or(at, |next| next.min(at)));
}

impl App {
    /// Brings the rows and the CI queries to the runs of now. False when no
    /// screen shows a difference.
    pub(crate) fn update_runs(&mut self) -> bool {
        let runs = self.hub.runs.list();
        if runs.is_empty() && self.live_runs.views.is_empty() {
            return false;
        }
        let now = Instant::now();
        let mut next = None;
        let mut changed = false;
        // each view's newest run, and the CI runs that have a view
        let mut wanted: HashMap<String, &Run> = HashMap::new();
        let mut asked: Vec<(usize, Ci)> = Vec::new();
        let mut alone = Vec::new();
        for run in &runs {
            let Some(i) = self.agents.iter().position(|a| !a.removed && a.name == run.report.member) else { continue };
            let a = &mut self.agents[i];
            let Some(k) = a.jobs.iter().position(|job| is_of(run, job)) else {
                alone.push((i, run));
                continue;
            };
            changed |= !std::mem::replace(&mut a.jobs[k].show_progress, true);
            wanted.insert(job_ref(a, &a.jobs[k]), run);
            asked.extend(run.ci().map(|ci| (i, ci)));
        }
        let mut rows: Vec<Vec<Job>> = self.agents.iter().map(|_| Vec::new()).collect();
        for (i, run) in alone {
            if let Some(ci) = run.ci() {
                let ci = (i, ci);
                if run.over || asked.contains(&ci) {
                    continue;
                }
                asked.push(ci);
            }
            let shown = run.since + SHOWN_AFTER;
            if shown > now {
                sooner(&mut next, shown);
                continue;
            }
            let row = Job { since: run.since, show_progress: true, run: true, ..Job::new(format!("run-{}", run.id), run.label()) };
            wanted.insert(job_ref(&self.agents[i], &row), run);
            rows[i].push(row);
        }
        for (a, rows) in self.agents.iter_mut().zip(rows) {
            changed |= !a.runs.iter().map(|job| &job.id).eq(rows.iter().map(|job| &job.id));
            a.runs = rows;
        }

        let mut before = std::mem::take(&mut self.live_runs.views);
        let mut free = Vec::new();
        for (key, run) in wanted {
            let mut view = before.remove(&key).unwrap_or_default();
            let tests = run.progress.map(|Progress::Testing { done, total, failed }| nextest::Progress { done, total, failed });
            changed |= view.tests != tests;
            view.tests = tests;
            let ci = run.ci().filter(|_| !run.over);
            if view.ask.as_ref().map(|ask| &ask.ci) != ci.as_ref() {
                view.leave(self.watched.get(&key).and_then(Option::as_ref), &mut free);
                view.ask = ci.map(|ci| Ask::new(&run.report.member, ci, run.report.repo.as_deref(), run.folder.clone()));
            }
            self.live_runs.views.insert(key, view);
        }
        // a job keeps what its runs showed last until it ends
        for (key, mut view) in before {
            let lives = self.agents.iter().any(|a| !a.removed && a.jobs.iter().any(|job| job_ref(a, job) == key));
            if !lives || self.live_runs.reported {
                view.leave(self.watched.get(&key).and_then(Option::as_ref), &mut free);
            }
            if lives {
                self.live_runs.views.insert(key, view);
            } else {
                self.watched.remove(&key);
            }
        }
        changed |= self.share_queries(free, now);

        let mut due = Vec::new();
        for (key, view) in &mut self.live_runs.views {
            let (Some(ask), Some(query)) = (&view.ask, &mut view.query) else { continue };
            sooner(&mut next, now + LOOK_EVERY);
            match query.due {
                Some(at) if at <= now => {
                    query.due = None;
                    due.push((key.clone(), ask.args.clone(), ask.folder.clone(), query.left.0.clone()));
                }
                Some(at) => sooner(&mut next, at),
                None => {}
            }
        }
        for (key, args, folder, left) in due {
            self.read_run(key, args, folder, left);
        }
        if let (Some(next), Some(tx), false) = (next, &self.tx, self.live_runs.timed) {
            let delay = next.saturating_duration_since(now);
            self.live_runs.timed = self.event_workers.after_event("runs", delay, tx.clone(), Ev::Runs(true)).is_ok();
        }
        changed
    }

    /// Gives each CI run that views ask for one query. The view that has it
    /// keeps it; the next one goes on with a `free` one, at its time and with
    /// its jobs. True when a row shows a difference.
    fn share_queries(&mut self, mut free: Vec<Free>, now: Instant) -> bool {
        let views = &mut self.live_runs.views;
        let mut asking: Vec<(&String, &mut View)> = views.iter_mut().filter(|(_, view)| view.ask.is_some()).collect();
        asking.sort_unstable_by(|(a, x), (b, y)| (x.query.is_none(), a).cmp(&(y.query.is_none(), b)));
        let mut changed = false;
        let mut read: Vec<&Ask> = Vec::new();
        for (key, view) in asking {
            let View { ask: Some(ask), query, .. } = view else { continue };
            if read.iter().any(|other| other.is(ask)) {
                // what it showed is of a run that it asked for before
                changed |= self.watched.remove(key).is_some();
                continue;
            }
            if query.is_none() {
                let left = free.iter().position(|left| left.ask.is(ask)).map(|at| free.swap_remove(at));
                let (due, jobs) = left.map_or((None, None), |left| (left.due, left.jobs));
                changed |= jobs.is_some();
                self.watched.insert(key.clone(), jobs);
                *query = Some(Query { due: Some(due.unwrap_or(now)), left: Left::default() });
            }
            read.push(ask);
        }
        changed
    }

    /// `Ev::Runs`: `timed` when `update_runs` asked for it itself.
    pub(super) fn runs_changed(&mut self, timed: bool) -> bool {
        self.live_runs.timed &= !timed;
        self.update_runs()
    }

    /// Reads the CI run that the command of the background job `key` names,
    /// where no run is reported: only the project's folder is known there.
    pub(super) fn watch_command(&mut self, key: &str, member: &str, command: &str) {
        if self.live_runs.reported || self.live_runs.views.contains_key(key) {
            return;
        }
        let Some((ci, repo)) = ci::watched(command) else { return };
        let ask = Some(Ask::new(member, ci, repo.as_deref(), None));
        self.live_runs.views.insert(key.to_owned(), View { ask, ..View::default() });
    }

    /// Has gh read what `args` name for the row `key`, until `left`.
    fn read_run(&self, key: String, args: Vec<String>, folder: Option<PathBuf>, left: Arc<AtomicBool>) {
        let Some(tx) = self.tx.clone() else { return };
        let folder = folder.unwrap_or_else(|| self.paths.root.clone());
        let gh = self.live_runs.gh.clone();
        let _ = self.event_workers.spawn("run", move |stop| {
            let mut cmd = std::process::Command::new(gh);
            // A collab that a member starts has the PATH of the member's
            // shell: its query is no run of that member.
            cmd.args(&args).current_dir(folder).env(crate::runtime::runs::INSIDE, "1");
            let cancelled = || stop.load(Ordering::Acquire) || left.load(Ordering::Acquire);
            let out = crate::harness::provider::external_output_until(&mut cmd, cancelled, super::refs::READ_LIMIT);
            let answer = out.ok().and_then(|o| String::from_utf8(o).ok()).and_then(|o| ci::answer(&o));
            if !cancelled() {
                let _ = tx.send(Ev::Run(key, args, answer));
            }
        });
    }

    /// Takes what gh read for the row `key`, unless the row has left the run.
    pub(super) fn run_answer(&mut self, key: String, args: &[String], answer: Option<(Vec<ci::Job>, bool)>) {
        let Some(view) = self.live_runs.views.get_mut(&key) else { return };
        let (Some(ask), Some(query)) = (&view.ask, &mut view.query) else { return };
        if ask.args != args {
            return;
        }
        query.due = Some(Instant::now() + RUN_EVERY);
        let Some((jobs, ended)) = answer else { return };
        if ended {
            self.hub.runs.end_ci(&ask.member, &ask.ci);
            view.query = None;
            let ask = view.ask.take();
            // no other view reads it again
            for view in self.live_runs.views.values_mut() {
                view.ask.take_if(|other| ask.as_ref().is_some_and(|ask| ask.is(other)));
            }
        }
        self.watched.insert(key, Some(jobs));
        self.update_runs();
    }

    pub(crate) fn run_tests(&self, key: &str) -> Option<nextest::Progress> {
        self.live_runs.views.get(key)?.tests
    }
}

/// What the closer look at a run shows: its counter, then `NO_OUTPUT`.
pub(crate) fn no_output(tests: Option<nextest::Progress>) -> String {
    match tests {
        Some(nextest::Progress { done, total, failed: 0 }) => format!("{done}/{total}\n{NO_OUTPUT}"),
        Some(nextest::Progress { done, total, failed }) => format!("{done}/{total} · {failed} failed\n{NO_OUTPUT}"),
        None => NO_OUTPUT.to_owned(),
    }
}
