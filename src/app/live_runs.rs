//! The long runs that members start in their shells (`runtime::runs`), each
//! as one live row. A run of a background job shows on that job's row. Each
//! other run gets a row of its own in `Agent::runs`. A CI run or pull request
//! goes on without the call that asks for it: collab reads it itself while
//! the shell that asked lives.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::{App, Ev, RUN_EVERY, ci, tsp::job_ref};
use crate::nextest;
use crate::runtime::member::Job;
use crate::runtime::runs::{Ci, Progress, Run};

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
    pub(crate) gh: OsString,
}

impl Default for LiveRuns {
    fn default() -> Self {
        Self { views: HashMap::new(), timed: false, gh: "gh".into() }
    }
}

#[cfg(all(test, unix))]
impl LiveRuns {
    pub(crate) fn queries(&self) -> usize {
        self.views.values().filter(|view| view.query.is_some()).count()
    }
}

#[derive(Default)]
struct View {
    tests: Option<nextest::Progress>,
    query: Option<Query>,
    /// Its CI jobs in `App::watched` come from `query`, not from the
    /// command of a background job.
    owns_jobs: bool,
}

struct Query {
    member: String,
    ci: Ci,
    args: Vec<String>,
    /// None: the project's folder.
    folder: Option<PathBuf>,
    /// When gh reads it next; none while gh reads it.
    due: Option<Instant>,
}

impl Query {
    fn of(run: &Run, ci: Ci, now: Instant) -> Self {
        let args = ci::query(ci.pull_request, &ci.number.to_string(), run.report.repo.as_deref());
        Self { member: run.report.member.clone(), ci, args, folder: run.folder.clone(), due: Some(now) }
    }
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
        for (key, run) in wanted {
            let mut view = before.remove(&key).unwrap_or_default();
            let tests = run.progress.map(|Progress::Testing { done, total, failed }| nextest::Progress { done, total, failed });
            changed |= view.tests != tests;
            view.tests = tests;
            match run.ci().filter(|_| !run.over) {
                Some(ci) if view.query.as_ref().is_some_and(|query| query.ci == ci) => {}
                // the job's command names the run: `read_run` goes on with it
                Some(_) if !view.owns_jobs && self.watched.contains_key(&key) => {}
                Some(ci) => {
                    self.watched.insert(key.clone(), None);
                    (view.query, view.owns_jobs) = (Some(Query::of(run, ci, now)), true);
                }
                None => view.query = None,
            }
            self.live_runs.views.insert(key, view);
        }
        // a job keeps what its runs showed last until it ends
        for (key, mut view) in before {
            if self.agents.iter().any(|a| !a.removed && a.jobs.iter().any(|job| job_ref(a, job) == key)) {
                view.query = None;
                self.live_runs.views.insert(key, view);
            } else if view.owns_jobs {
                self.watched.remove(&key);
            }
        }

        let mut due = Vec::new();
        for (key, view) in &mut self.live_runs.views {
            let Some(query) = &mut view.query else { continue };
            sooner(&mut next, now + LOOK_EVERY);
            match query.due {
                Some(at) if at <= now => {
                    query.due = None;
                    due.push((key.clone(), query.args.clone(), query.folder.clone()));
                }
                Some(at) => sooner(&mut next, at),
                None => {}
            }
        }
        for (key, args, folder) in due {
            self.read_run(key, args, Duration::ZERO, folder);
        }
        if let (Some(next), Some(tx), false) = (next, &self.tx, self.live_runs.timed) {
            let delay = next.saturating_duration_since(now);
            self.live_runs.timed = self.event_workers.after_event("runs", delay, tx.clone(), Ev::Runs(true)).is_ok();
        }
        changed
    }

    /// `Ev::Runs`: `timed` when `update_runs` asked for it itself.
    pub(super) fn runs_changed(&mut self, timed: bool) -> bool {
        self.live_runs.timed &= !timed;
        self.update_runs()
    }

    /// Takes what gh read for the row `key`; false when the query is not one
    /// of a run.
    pub(super) fn run_answer(&mut self, key: &str, args: &[String], answer: &mut Option<(Vec<ci::Job>, bool)>) -> bool {
        let Some(view) = self.live_runs.views.get_mut(key).filter(|view| view.owns_jobs) else { return false };
        // of a run that the row has left
        let Some(query) = view.query.as_mut().filter(|query| query.args == args) else { return true };
        query.due = Some(Instant::now() + RUN_EVERY);
        if let Some((jobs, ended)) = answer.take() {
            self.watched.insert(key.to_owned(), Some(jobs));
            if ended {
                self.hub.runs.end_ci(&query.member, &query.ci);
            }
            self.update_runs();
        }
        true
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
