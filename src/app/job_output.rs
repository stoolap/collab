//! Progress read from a background shell's own output, not from its command.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use super::{App, Ev, ci};
use crate::nextest::{Nextest, Progress};
use crate::rules::{Word, shell_words};
use crate::runtime::member::{Job, JobOutcome, JobResult, JobSource, NativeJob};
use crate::runtime::runs::{self, Step};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Runner {
    Watch,
    Nextest,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub(super) runner: Option<Runner>,
    pub(super) path: PathBuf,
}

impl Source {
    pub(super) fn plain(path: PathBuf) -> Self {
        Self { runner: None, path }
    }
}

/// A watch refresh can include all steps of several jobs. Read at most 64
/// KiB, even if the shell keeps writing while this read is in progress.
const TAIL: u64 = 64 << 10;

fn read_log(path: &Path, since: SystemTime, cursor: Option<u64>) -> Option<(u64, u64, Vec<u8>)> {
    let mut opts = std::fs::OpenOptions::new();
    crate::platform::files::nonblocking_no_follow(opts.read(true));
    // Refuse devices and pipes before opening. Check the open handle too:
    // the path may have changed since the first check.
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut f = opts.open(path).ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.modified().ok()? < since {
        return None;
    }
    let len = meta.len();
    let start = len.saturating_sub(TAIL);
    let skip = cursor.filter(|&at| at <= len).map_or(start, |at| at.max(start));
    f.seek(SeekFrom::Start(skip)).ok()?;
    let mut bytes = Vec::new();
    f.take(len - skip).read_to_end(&mut bytes).ok()?;
    let end = skip + bytes.len() as u64;
    if skip > 0 && cursor != Some(skip) {
        let end = bytes.iter().position(|b| *b == b'\n')?;
        bytes.drain(..=end);
    }
    Some((skip, end, bytes))
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Readout {
    Ci(Vec<ci::Job>),
    Tests(Progress, Vec<String>),
    Tail(Vec<String>),
}

impl Readout {
    pub(super) fn progress(&self) -> Option<Progress> {
        match self {
            Self::Ci(jobs) => ci_progress(jobs),
            Self::Tests(progress, _) => Some(*progress),
            Self::Tail(_) => None,
        }
    }

    fn outcome(&self) -> Option<JobOutcome> {
        match self {
            Self::Ci(jobs) => ci_outcome(jobs),
            Self::Tests(progress, _) if progress.failed > 0 => Some(JobOutcome::Failed),
            Self::Tests(progress, _) if progress.total > 0 && progress.done == progress.total => Some(JobOutcome::Passed),
            _ => None,
        }
    }

    pub(super) fn web_log(&self) -> String {
        match self {
            Self::Tail(lines) | Self::Tests(_, lines) => web_log(&lines.join("\n")),
            Self::Ci(_) => String::new(),
        }
    }
}

/// How far a job or run is, as each screen writes it.
pub(crate) struct Place {
    /// `3/9`, `3 tests` when no total is known, `checking app · 1 warning`.
    pub(crate) text: String,
    /// ` · 1 failed`, the part in red.
    pub(crate) failures: Option<String>,
}

/// `1 test`, `3 tests`
fn counted(n: u32, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

impl Place {
    fn new(text: String, failed: u32) -> Self {
        Self { text, failures: (failed > 0).then(|| format!(" · {failed} failed")) }
    }

    fn building(step: Option<Step>, name: Option<&str>, warnings: u32, errors: u32) -> Self {
        let step = match step {
            Some(Step::Compiling) => "compiling",
            Some(Step::Checking) => "checking",
            Some(Step::Finished) => "finished",
            Some(Step::Failed) => "failed",
            None => "building",
        };
        let name = name.map(|name| format!(" {name}"));
        let part = |n, what| (n > 0).then(|| format!(" · {}", counted(n, what)));
        let text = [Some(step.to_owned()), name, part(warnings, "warning")].into_iter().flatten().collect();
        Self { text, failures: part(errors, "error") }
    }
}

impl From<Progress> for Place {
    fn from(Progress { done, total, failed }: Progress) -> Self {
        Self::new(format!("{done}/{total}"), failed)
    }
}

impl From<&runs::Progress> for Place {
    fn from(progress: &runs::Progress) -> Self {
        match *progress {
            runs::Progress::Testing { done, total: Some(total), failed } => Progress { done, total, failed }.into(),
            runs::Progress::Testing { done, total: None, failed } => Self::new(counted(done, "test"), failed),
            runs::Progress::Packages { done, failed } => Self::new(counted(done, "package"), failed),
            runs::Progress::Building { step, ref name, warnings, errors } => Self::building(step, name.as_deref(), warnings, errors),
        }
    }
}

fn ci_progress(jobs: &[ci::Job]) -> Option<Progress> {
    if jobs.is_empty() {
        return None;
    }
    let (mut done, mut failed) = (0, 0);
    for j in jobs {
        done += u32::from(matches!(j.state, ci::State::Pass | ci::State::Fail | ci::State::Skipped));
        failed += u32::from(j.state == ci::State::Fail);
    }
    Some(Progress { done, total: jobs.len() as u32, failed })
}

fn ci_outcome(jobs: &[ci::Job]) -> Option<JobOutcome> {
    if jobs.iter().any(|j| j.state == ci::State::Fail) {
        Some(JobOutcome::Failed)
    } else if !jobs.is_empty() && jobs.iter().all(|j| matches!(j.state, ci::State::Pass | ci::State::Skipped)) {
        Some(JobOutcome::Passed)
    } else {
        None
    }
}

// The agent's session index stays the same when the member is renamed.
pub(super) type Completed = (JobOutcome, Job, Duration, Option<Readout>, Option<i32>, usize);
type JobEnd = (String, JobResult);

const LINES: usize = 200;
const WEB_LOG_BYTES: usize = 16 << 10;
// Count from when collab records the outcome, including outcomes inferred from CI or a log.
pub(super) const COMPLETED_JOB_LINGER: Duration = Duration::from_secs(120);

/// Keep terminal controls out of the Web log without changing the member's notice.
pub(super) fn web_log(log: &str) -> String {
    let mut plain = String::with_capacity(log.len());
    let mut chars = log.chars().peekable();
    while let Some(c) = chars.next() {
        let escape = match c {
            '\x1b' => match chars.next() {
                Some('[') => '\u{9b}',
                Some(']') => '\u{9d}',
                Some('P' | 'X' | '^' | '_') => '\u{90}',
                Some(' '..='/') => {
                    while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
                    chars.next_if(|c| ('0'..='~').contains(c));
                    continue;
                }
                _ => continue,
            },
            _ => c,
        };
        match escape {
            '\u{9b}' => {
                while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
                chars.next_if(|c| ('@'..='~').contains(c));
            }
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => {
                while let Some(c) = chars.next() {
                    if c == '\u{9c}' || (escape == '\u{9d}' && c == '\x07') || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            '\n' | '\t' => plain.push(c),
            _ if !c.is_control() => plain.push(c),
            _ => {}
        }
    }
    plain.truncate(plain.trim_end_matches('\n').len());
    let line_start = plain.rmatch_indices('\n').nth(LINES - 1).map_or(0, |(at, _)| at + 1);
    let byte_start = plain.ceil_char_boundary(plain.len().saturating_sub(WEB_LOG_BYTES));
    plain.drain(..line_start.max(byte_start));
    plain
}

fn tail_lines(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines: Vec<_> =
        text.lines().rev().map(|line| line.rsplit('\r').next().unwrap_or(line)).filter(|line| !line.trim().is_empty()).take(LINES).map(str::to_owned).collect();
    lines.reverse();
    lines
}

fn plain_tail(bytes: &[u8]) -> Option<Readout> {
    let lines = tail_lines(bytes);
    (!lines.is_empty()).then_some(Readout::Tail(lines))
}

struct Scan {
    source: Source,
    begun: Instant,
    since: SystemTime,
    shown: Option<Readout>,
    cursor: u64,
    nextest: Nextest,
    ambiguous: bool,
}

impl Scan {
    fn read(&mut self) -> Option<Readout> {
        let path = &self.source.path;
        match self.source.runner {
            Some(Runner::Watch) => {
                let (_, _, bytes) = read_log(path, self.since, None)?;
                let text = String::from_utf8_lossy(&bytes);
                let text = text.replace("\r\n", "\n");
                ci::read_watch_tail(&text).map(Readout::Ci).or_else(|| plain_tail(&bytes))
            }
            Some(Runner::Nextest) => {
                let (start, end, bytes) = read_log(path, self.since, Some(self.cursor))?;
                if start != self.cursor {
                    self.nextest = if start == 0 { Nextest::default() } else { Nextest::after_gap() };
                }
                self.cursor = end;
                self.nextest.feed(&bytes);
                let (_, _, bytes) = read_log(path, self.since, None)?;
                if let Some(progress) = self.nextest.progress() {
                    return Some(Readout::Tests(progress, tail_lines(&bytes)));
                }
                plain_tail(&bytes)
            }
            None => plain_tail(&read_log(path, self.since, None)?.2),
        }
    }
}

pub(super) enum Request {
    Watch(String, Instant, SystemTime, Source),
    End(String),
}

/// One disposable reader for the UI. Closing its inbox cancels the wait;
/// a job's completion removes its source before the next scan.
pub(super) fn start(events: mpsc::Sender<Ev>) -> Option<mpsc::Sender<Request>> {
    use std::collections::HashMap;
    let (tx, rx) = mpsc::channel();
    crate::platform::log::spawn(std::thread::Builder::new().name("job-output".into()), move || {
        let mut scans = HashMap::<String, Scan>::new();
        loop {
            let poll = Duration::from_millis(500);
            let request = if scans.is_empty() { rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected) } else { rx.recv_timeout(poll) };
            let mut apply = |request| match request {
                Request::Watch(key, begun, since, source) => {
                    scans.insert(key, Scan { source, begun, since, shown: None, cursor: 0, nextest: Nextest::default(), ambiguous: false });
                }
                Request::End(key) => {
                    scans.remove(&key);
                }
            };
            match request {
                Ok(request) => apply(request),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            loop {
                match rx.try_recv() {
                    Ok(request) => apply(request),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
            let mut counts = HashMap::new();
            let keys: Vec<_> = scans
                .iter_mut()
                .map(|(key, scan)| {
                    let id = log_id(&scan.source.path);
                    *counts.entry(id.clone()).or_insert(0) += 1;
                    (key, scan, id)
                })
                .collect();
            for (key, scan, id) in keys {
                scan.ambiguous |= counts[&id] > 1;
                let got = if scan.ambiguous { None } else { scan.read() };
                if got != scan.shown {
                    scan.shown.clone_from(&got);
                    if events.send(Ev::JobOutput(key.clone(), scan.begun, got)).is_err() {
                        return;
                    }
                }
            }
        }
    })
    .ok()?;
    Some(tx)
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum LogId {
    Path(PathBuf),
    File(u64, u64),
}

fn log_id(path: &Path) -> LogId {
    if let Some((dev, ino)) = crate::platform::files::unix_regular_id(path) {
        return LogId::File(dev, ino);
    }
    LogId::Path(path.canonicalize().unwrap_or_else(|_| path.to_owned()))
}

/// The id and the output file of the background job that a Bash result
/// names: a call that started one, or one that Claude Code or the person
/// moved to the background while it ran.
pub(super) fn moved(result: &str) -> Option<(&str, &str)> {
    let (head, out) = result.strip_prefix("Command ")?.split_once(". Output is being written to: ")?;
    let (_, id) = head.split_once("ID: ").filter(|_| head.contains("background"))?;
    let id = id.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_')).next()?;
    Some((id, out.split(". ").next().unwrap_or(out).trim_end_matches('.')))
}

impl App {
    pub(super) fn update_native_jobs(&mut self, i: usize, now: Vec<NativeJob>, finished: Option<JobEnd>) {
        self.update_live_jobs(i, now.into_iter().map(|job| (job.id, job.label, Some(job.source))), finished);
    }

    /// Keep starts for jobs that stay live. Only a known result survives removal.
    pub(super) fn update_live_jobs(&mut self, i: usize, now: impl IntoIterator<Item = (String, String, Option<JobSource>)>, mut finished: Option<JobEnd>) {
        if !self.agents[i].harness.features().jobs {
            return;
        }
        let a = &mut self.agents[i];
        let mut before = std::mem::take(&mut a.jobs);
        a.jobs = now
            .into_iter()
            .map(|(id, what, source)| match before.iter().position(|j| j.id == id) {
                Some(k) => {
                    let mut job = before.swap_remove(k);
                    job.what = what;
                    if source.is_some() {
                        job.source = source;
                    }
                    job
                }
                None => Job { source, ..Job::new(id, what) },
            })
            .collect();
        self.tell_jobs();
        for mut job in before {
            let key = super::tsp::job_ref(&self.agents[i], &job);
            let readout = self.finish_job_output(key.clone());
            let ci = self.watched.get(&key).and_then(Option::as_ref);
            let (outcome, exit_code, native) = if let Some((_, result)) = finished.take_if(|(id, _)| *id == job.id) {
                match result {
                    JobResult::Finished { outcome, exit_code, log } => {
                        job.web_log = web_log(&log);
                        (Some(outcome), exit_code, true)
                    }
                    JobResult::Stopped => (None, None, true),
                }
            } else {
                (ci.and_then(|jobs| ci_outcome(jobs)).or_else(|| readout.as_ref().and_then(Readout::outcome)), None, false)
            };
            if let Some(outcome) = outcome {
                let elapsed = job.since.elapsed();
                // A native completion has the final lines. Keep only structured evidence alongside it.
                let readout = ci.cloned().map(Readout::Ci).or(readout).filter(|value| !native || !matches!(value, Readout::Tail(_)));
                self.completed_jobs.insert(key, (outcome, job, elapsed, readout, exit_code, i));
            }
        }
        self.update_runs();
    }

    /// Keep completed rows while the browser card is open. Otherwise return the next expiry.
    pub(crate) fn expire_completed_jobs(&mut self, now: Instant, background_open: bool) -> (bool, Option<Instant>) {
        let mut dirty = false;
        let mut next: Option<Instant> = None;
        if !background_open && !self.completed_jobs.is_empty() {
            let idle = !self.has_background_jobs();
            self.completed_jobs.retain(|_, (outcome, job, elapsed, ..)| {
                let due = job.since + *elapsed + COMPLETED_JOB_LINGER;
                if due <= now || (idle && *outcome == JobOutcome::Passed) {
                    dirty = true;
                    return false;
                }
                next = Some(next.map_or(due, |first| first.min(due)));
                true
            });
        }
        (dirty, next)
    }

    fn has_background_jobs(&self) -> bool {
        self.agents.iter().any(|a| !a.removed && !a.jobs.is_empty()) || self.running_subs().next().is_some()
    }

    pub(super) fn member_jobs_exited(&mut self, i: usize) {
        self.finish_member_job_outputs(i);
        self.agents[i].jobs.clear();
        self.tell_jobs();
        self.update_runs();
    }

    pub(super) fn watch_job_output(&mut self, key: String, begun: Instant, since: SystemTime, source: Source) {
        if self.job_reader.is_none() {
            self.job_reader = self.tx.clone().and_then(start);
        }
        if let Some(tx) = &self.job_reader
            && tx.send(Request::Watch(key.clone(), begun, since, source)).is_ok()
        {
            self.job_readouts.insert(key, None);
        }
    }

    fn finish_job_output(&mut self, key: String) -> Option<Readout> {
        let readout = self.job_readouts.remove(&key);
        if readout.is_some()
            && let Some(tx) = &self.job_reader
        {
            let _ = tx.send(Request::End(key));
        }
        readout.flatten()
    }

    pub(super) fn finish_member_job_outputs(&mut self, i: usize) {
        let a = &self.agents[i];
        let keys: Vec<_> = a.jobs.iter().map(|j| super::tsp::job_ref(a, j)).collect();
        for key in keys {
            let _ = self.finish_job_output(key);
        }
    }

    pub(crate) fn job_ci(&self, key: &str) -> Option<&[ci::Job]> {
        self.watched.get(key).and_then(|jobs| jobs.as_deref()).or_else(|| match self.job_readouts.get(key)?.as_ref()? {
            Readout::Ci(jobs) => Some(jobs.as_slice()),
            _ => None,
        })
    }

    pub(super) fn job_tests(&self, key: &str) -> Option<Place> {
        match self.job_readouts.get(key).and_then(Option::as_ref) {
            Some(Readout::Tests(tests, _)) => Some((*tests).into()),
            _ => self.run_place(key),
        }
    }

    pub(crate) fn job_tail(&self, key: &str) -> &[String] {
        match self.job_readouts.get(key).and_then(Option::as_ref) {
            Some(Readout::Tail(lines) | Readout::Tests(_, lines)) => lines,
            _ => &[],
        }
    }

    pub(super) fn job_progress(&self, key: &str) -> Option<Place> {
        self.job_ci(key).and_then(ci_progress).map(Place::from).or_else(|| self.job_tests(key))
    }

    /// Oldest first, with ties ordered by job reference. The dock keeps
    /// the last two and opens the first hidden job from its overflow row.
    pub(crate) fn progress_jobs(&self) -> Vec<ProgressJob<'_>> {
        let has_readouts = !self.job_readouts.is_empty() || !self.watched.is_empty();
        let mut rows = Vec::new();
        for a in self.agents.iter().filter(|a| !a.removed) {
            for job in a.job_rows() {
                if !job.show_progress && !has_readouts {
                    continue;
                }
                let key = super::tsp::job_ref(a, job);
                let progress = self.job_progress(&key);
                if progress.is_none() && !job.show_progress {
                    continue;
                }
                rows.push(ProgressJob { key, job, member: &a.name, progress });
            }
        }
        rows.sort_unstable_by(|a, b| (a.job.since, &a.key).cmp(&(b.job.since, &b.key)));
        rows
    }
}

pub(crate) const SHOWN_JOBS: usize = 2;

pub(crate) struct ProgressJob<'a> {
    pub(crate) key: String,
    pub(crate) job: &'a Job,
    pub(super) member: &'a str,
    pub(crate) progress: Option<Place>,
}

impl ProgressJob<'_> {
    pub(crate) fn label(&self) -> String {
        let what = &self.job.what;
        if what.contains(['\n', '\r', '\t']) {
            format!("{} @{}", what.replace(['\n', '\r', '\t'], " "), self.member)
        } else {
            format!("{what} @{}", self.member)
        }
    }
}

/// Recognize a runner for the dock even when its output cannot be read.
pub(super) fn classify(command: &str, output: &Path) -> (bool, Option<Source>) {
    if command.contains('`') {
        return (false, None);
    }
    let words = shell_words(command);
    let mut calls = Vec::new();
    let mut depth = 0usize;
    let mut from = 0;
    let mut readable = true;
    for (i, word) in words.iter().enumerate() {
        if let Word::Op(op) = word {
            match op.as_str() {
                "(" => depth += 1,
                ")" if depth == 0 => return (false, None),
                ")" => depth -= 1,
                ";" | "\n" | "&&" if depth == 0 => {
                    calls.push(&words[from..i]);
                    from = i + 1;
                }
                "|" | "&" | "||" => {
                    readable = false;
                    if depth == 0 {
                        calls.push(&words[from..i]);
                        from = i + 1;
                    }
                }
                _ => {}
            }
        }
    }
    if depth != 0 {
        return (false, None);
    }
    calls.push(&words[from..]);

    let mut runners = calls.iter().enumerate().filter_map(|(i, call)| {
        // `NAME=value` before a command sets its environment; a quoted or
        // expanded one is left as it is, and no runner follows it
        let program = call.iter().position(|word| !matches!(word, Word::Text(w, false) if is_assignment(w))).unwrap_or(call.len());
        match &call[program..] {
            [Word::Text(a, _), Word::Text(b, _), Word::Text(c, _), ..] => match (a.as_str(), b.as_str(), c.as_str()) {
                ("gh", "run", "watch") => Some((i, Runner::Watch)),
                ("cargo", "nextest", "run") => Some((i, Runner::Nextest)),
                _ => None,
            },
            _ => None,
        }
    });
    let Some((at, runner)) = runners.next() else { return (false, None) };
    let source = if readable && runners.next().is_none() { read_source(&calls, at, runner, output) } else { None };
    (true, source)
}

/// Use only the runner's unambiguous file. Do not expand words or execute
/// shell code. Claude may keep its cwd between calls and does not report it.
fn read_source(calls: &[&[Word]], at: usize, runner: Runner, output: &Path) -> Option<Source> {
    if calls[at].iter().any(|word| matches!(word, Word::Op(op) if matches!(op.as_str(), "(" | ")"))) {
        return None;
    }
    let mut matched = None;
    let mut redirects = 0;
    for (call_idx, call) in calls.iter().enumerate() {
        // another call may drop its own output, as a helper's `2>/dev/null`;
        // `exec` would drop the shell's, the runner's too
        let quiet_helper = call_idx != at && !call.iter().any(|word| matches!(word, Word::Text(w, _) if w == "exec"));
        for (i, word) in call.iter().enumerate() {
            if let Word::Op(op) = word
                && let Some(Word::Text(path, _)) = call.get(i + 1)
                && matches!(op.as_str(), ">" | "&>" | ">>" | "&>>" | ">&" | ">|")
            {
                if quiet_helper && path == "/dev/null" {
                    continue;
                }
                redirects += 1;
                // An old complete block can survive in an append log. The
                // shell expands only a `~` that starts the word; one inside
                // is kept, as in Windows' short names (RUNNER~1).
                if !matches!(op.as_str(), ">" | "&>" | ">|")
                    || path.starts_with('~')
                    || path.starts_with("/dev/")
                    || path.contains(['$', '`', '*', '?', '[', '{', '}'])
                {
                    return None;
                }
                if call_idx == at {
                    matched = Some(path);
                }
            }
        }
    }
    if redirects != usize::from(matched.is_some()) {
        return None;
    }
    let path = matched.map_or(output, Path::new);
    if !path.is_absolute() || path.starts_with("/dev") {
        return None;
    }
    Some(Source { runner: Some(runner), path: path.to_owned() })
}

/// A plain environment assignment: a name, `=`, a value with no expansion.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, value)| {
        name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !value.contains(['$', '`', '*', '?', '[', '{', '}', '~'])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_log_keeps_plain_utf8_and_caps_both_lines_and_bytes() {
        let decorated = "\x1b[31mred\x1b[0m\t\x1b]8;;https://example.test\x07link\x1b]8;;\x1b\\\x00\r\n\x1bPprivate\x1b\\end\n";
        assert_eq!(web_log(decorated), "red\tlink\nend");
        let many = (0..260).map(|n| format!("L{n}\n")).collect::<String>();
        let lines = web_log(&many);
        assert_eq!(lines.lines().count(), LINES);
        assert_eq!(lines.lines().next(), Some("L60"));
        assert_eq!(lines.lines().last(), Some("L259"));
        let long = "🐦".repeat(WEB_LOG_BYTES / 4 + 10) + "!";
        let bytes = web_log(&long);
        assert_eq!(bytes.len(), WEB_LOG_BYTES - 3);
        assert_eq!(bytes.chars().next(), Some('🐦'));
        assert!(bytes.ends_with('!'));
    }

    fn read_tail(path: &Path, since: SystemTime) -> Option<Vec<u8>> {
        read_log(path, since, None).map(|(_, _, bytes)| bytes)
    }

    #[test]
    fn reads_only_fresh_regular_file_bytes_from_the_end() {
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let mut body = vec![b'x'; TAIL as usize];
        body.extend(b"\nlast complete line\n");
        std::fs::write(&log, body).unwrap();
        let modified = log.metadata().unwrap().modified().unwrap();
        assert_eq!(read_tail(&log, modified).unwrap(), b"last complete line\n");
        assert_eq!(read_tail(&log, modified + Duration::from_millis(1)), None);
        assert_eq!(read_tail(dir.path(), modified), None);
        assert_eq!(read_tail(&dir.path().join("missing"), modified), None);
    }

    #[test]
    fn a_new_nextest_run_recovers_progress_after_skipped_output() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.log");
        let mut out = std::fs::File::create(&path).unwrap();
        out.write_all(&vec![b'x'; TAIL as usize]).unwrap();
        out.write_all(b"\nFAIL [ 0.1s] (2/3) c second\n").unwrap();
        let mut scan = Scan {
            source: Source { runner: Some(Runner::Nextest), path },
            begun: Instant::now(),
            since: SystemTime::UNIX_EPOCH,
            shown: None,
            cursor: 0,
            nextest: Nextest::default(),
            ambiguous: false,
        };
        assert!(matches!(scan.read(), Some(Readout::Tail(_))));
        out.write_all(b"Starting server\nStarting many tests across 1 binary\nPASS [ 0.1s] (3/4) c third\n").unwrap();
        assert!(matches!(scan.read(), Some(Readout::Tail(_))));
        out.write_all(b"Summary [ 0.1s] 3 tests run\nStarting 4 tests across 1 binary\nPASS [ 0.1s] (1/4) c first\n").unwrap();
        assert!(matches!(scan.read(), Some(Readout::Tests(Progress { done: 1, total: 4, failed: 0 }, _))));
    }

    #[test]
    fn concurrent_watches_do_not_share_reads_and_stop_when_their_job_ends() {
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("ci");
        let second = dir.path().join("tests");
        std::fs::write(&first, "\nJOBS\n✓ Build in 21s (ID 1)\n* Test (ID 2)\n\n").unwrap();
        std::fs::write(&second, "PASS [ 0.1s] (1/3) c test\n").unwrap();
        let (events, rx) = mpsc::channel();
        let tx = start(events).unwrap();
        let begun = Instant::now();
        let watch = |key: &str, runner, path: &Path| {
            tx.send(Request::Watch(key.into(), begun, SystemTime::UNIX_EPOCH, Source { runner: Some(runner), path: path.to_owned() })).unwrap();
        };
        watch("alice/ci", Runner::Watch, &first);
        watch("alice/test", Runner::Nextest, &second);
        let recv = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let mut seen = std::collections::HashMap::new();
        for _ in 0..2 {
            let Ev::JobOutput(key, started, Some(got)) = recv() else { panic!("expected a job's readout") };
            assert_eq!(started, begun);
            seen.insert(key, got);
        }
        assert!(matches!(&seen["alice/ci"], Readout::Ci(jobs) if jobs.len() == 2 && jobs[0].name == "Build"));
        assert_eq!(seen["alice/test"], Readout::Tests(Progress { done: 1, total: 3, failed: 0 }, vec!["PASS [ 0.1s] (1/3) c test".into()]));

        watch("bob/ci", Runner::Watch, &first);
        assert!(matches!(recv(), Ev::JobOutput(key, _, None) if key == "alice/ci"));
        tx.send(Request::End("alice/test".into())).unwrap();
        tx.send(Request::End("bob/ci".into())).unwrap();
        // This watch is queued after both End requests. Its first readout
        // shows that the worker has applied both before the next write.
        let probe = dir.path().join("probe");
        std::fs::write(&probe, "PASS [ 0.1s] (1/2) c first\n").unwrap();
        watch("bob/test", Runner::Nextest, &probe);
        assert!(matches!(recv(), Ev::JobOutput(key, _, Some(Readout::Tests(Progress { done: 1, total: 2, .. }, _))) if key == "bob/test"));
        for (path, line) in [(&second, "PASS [ 0.1s] (2/3) c second\n"), (&probe, "PASS [ 0.1s] (2/2) c second\n")] {
            std::fs::OpenOptions::new().append(true).open(path).unwrap().write_all(line.as_bytes()).unwrap();
        }
        assert!(matches!(recv(), Ev::JobOutput(key, _, Some(Readout::Tests(Progress { done: 2, total: 2, .. }, _))) if key == "bob/test"));
        drop(tx);
        assert!(matches!(rx.recv_timeout(Duration::from_secs(3)), Err(mpsc::RecvTimeoutError::Disconnected)));
    }

    #[test]
    #[cfg(unix)]
    fn refuses_a_fifo_or_device() {
        let dir = tempfile::tempdir().unwrap();
        let pipe = dir.path().join("pipe");
        let name = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(pipe.as_os_str())).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(read_tail(&pipe, SystemTime::UNIX_EPOCH), None);
        assert_eq!(read_tail(Path::new("/dev/null"), SystemTime::UNIX_EPOCH), None);
    }

    #[test]
    fn finds_only_the_runners_own_literal_output() {
        let work = std::env::temp_dir().join("worktree");
        let own = work.join("shell-output");
        let found = |c| classify(c, &own).1;
        let watch = |path| Some(Source { runner: Some(Runner::Watch), path });
        let named = work.join("two words");
        let command = format!(r#"id=$(gh run list -q '.[0].databaseId'); gh run watch "$id" --exit-status > '{}' 2>&1"#, named.display());
        assert_eq!(found(&command), watch(named));
        // a `~` the shell keeps, as in Windows' short names (RUNNER~1)
        let short = work.join("RUNNER~1").join("ci~log");
        let command = format!("gh run watch 5 > '{}'", short.display());
        assert_eq!(found(&command), watch(short));
        assert_eq!(found("gh run watch 5"), watch(own.clone()));
        assert_eq!(found("cargo nextest run"), Some(Source { runner: Some(Runner::Nextest), path: own.clone() }));
        // assignments before the runner set its environment
        assert_eq!(
            found("CARGO_TERM_COLOR=never CARGO_TARGET_DIR=/tmp/t cargo nextest run"),
            Some(Source { runner: Some(Runner::Nextest), path: own.clone() })
        );
        // a helper that drops only its own stderr leaves the runner's output
        assert_eq!(found(r#"id=$(gh run list -L 1 -q '.[0].databaseId' 2>/dev/null); gh run watch "$id""#), watch(own.clone()));
        for command in [
            "gh run watch $id > $LOG",
            "gh run watch $id > ~/log",
            "gh run watch $id > ~robin/log",
            "gh run watch $id >> old-log",
            "gh run watch $id | tail -10",
            "gh run watch $id > /dev/null",
            "gh run watch $id > relative-log",
            "gh run watch $id > one; gh run watch $id > two",
            "gh run watch $id > one; cat other > one",
            "cd other && gh run watch $id > relative-log",
            "echo $(gh run watch $id > not-its-output)",
            "CARGO_TERM_COLOR=never cargo nextest run > /dev/null",
            "CARGO_TERM_COLOR=never cargo nextest run | tail",
            "\"A=1\" cargo nextest run",
            "A=$(date) cargo nextest run",
            "exec > /dev/null; gh run watch $id",
            // the runner's own stderr: words keep no fd, so `2>` reads as `>`
            "gh run watch $id 2>/dev/null",
        ] {
            assert_eq!(found(command), None, "{command}");
        }
    }

    #[test]
    fn recognizes_a_runner_separately_from_its_output() {
        let own = std::env::temp_dir().join("shell-output");
        let found = |c| classify(c, &own);
        let wait = r#"until id=$(gh run list -q '.[0].databaseId' 2>/dev/null); do sleep 1; done; gh run watch "$id""#;
        assert_eq!(found(wait), (true, Some(Source { runner: Some(Runner::Watch), path: own.clone() })));
        for command in [
            "CARGO_TERM_COLOR=never cargo nextest run | tail",
            "gh run watch $id > /dev/null",
            "gh run watch $id > relative.log",
            "gh run watch $id > $LOG",
            "gh run watch 1; gh run watch 2",
        ] {
            assert_eq!(found(command), (true, None), "{command}");
        }
        for command in ["echo $(gh run watch $id)", "echo $(echo wait; gh run watch $id | tail)", "sleep 2", "echo 'cargo nextest run'"] {
            assert_eq!(found(command), (false, None), "{command}");
        }
    }
}
