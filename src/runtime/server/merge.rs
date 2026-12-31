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

//! A member's branch into the main checkout, and the git calls the server
//! makes.

use super::*;

/// What `merge` did with a member's branch.
pub enum Merged {
    /// The main checkout moved to it: the task merged, and whether the
    /// branch has commits after the one marked ready, left on it.
    Done { task: Option<i64>, left: bool, on_main: bool },
    /// Not merged: why, for the person; empty when only the member's
    /// notice says it.
    Not(String),
    /// git failed.
    Failed(String),
}

/// Fast-forwards the main checkout to member `who`'s branch, at the commit
/// it marked ready if it did, and posts the merge notice: the screen's
/// /merge and a ready notice, under the screen or `collab serve`. A branch
/// that is not ahead of it is refused, and its owner is told to rebase.
/// `notice` is the commit a ready notice marked: it merges that commit
/// while it is still marked, or, with no mark (a restart keeps none), while
/// it is the branch's approved one. The person's /merge has none and
/// merges the branch's tip when nothing is marked.
pub fn merge(hub: &Hub, paths: &Paths, who: &str, notice: Option<&str>) -> Merged {
    merge_within(hub, paths, who, notice, MERGE_TIME, &|| hub.is_stopping())
}

/// The most `git merge` and its post-merge hook may take.
pub const MERGE_TIME: Duration = Duration::from_secs(120);

/// `merge`, its `git merge` stopped after `limit` or once `stop` says so.
/// A git stopped after HEAD moved merged: only its hook was cut.
pub(super) fn merge_within(hub: &Hub, paths: &Paths, who: &str, notice: Option<&str>, limit: Duration, stop: &dyn Fn() -> bool) -> Merged {
    if hub.pr_main_flow() {
        return Merged::Not(PR_MAIN_FLOW.into());
    }
    // stopped before it starts: no git runs, and the mark stays for /merge
    let branch = worktree::branch(who).to_string();
    let secs = limit.as_secs();
    let late = || format!("{branch} was not merged: git merge did not end in {secs} s, so collab stopped it. /merge @{who} tries again.");
    if stop() {
        return Merged::Failed(stopped(who));
    }
    if limit.is_zero() {
        return Merged::Failed(late());
    }
    let start = std::time::Instant::now();
    // the stack does not move meanwhile
    let Some(_main) = hub.lock_main(|| stop() || start.elapsed() >= limit) else {
        return Merged::Failed(if start.elapsed() >= limit { late() } else { stopped(who) });
    };
    let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&paths.root).args(args).output();
    let head =
        |git_out: io::Result<std::process::Output>| git_out.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    if head(git(&["rev-parse", "--verify", "--quiet", &branch])).is_none() {
        return Merged::Not(format!("there is no branch {branch}"));
    }
    let Some(base) = head(git(&["rev-parse", "--abbrev-ref", "HEAD"])).filter(|b| b != "HEAD") else {
        return Merged::Not("the main checkout is not on a branch".into());
    };
    let mark = hub.ready_at(who);
    // a ready notice merges its own commit, never the branch's tip
    let marked = match notice {
        None => mark,
        // the same notice again: its commit is in already
        Some(sha) if on_main(hub, &paths.root, sha, Asked::Itself, limit.saturating_sub(start.elapsed()), stop) == Some(true) => {
            return Merged::Not(String::new());
        }
        // a later mark, whose own notice comes after this one
        Some(sha) if mark.as_deref().is_some_and(|m| m != sha) => return Merged::Not(String::new()),
        // no mark, as after a restart: the approval kept in the store
        Some(sha) if mark.is_none() && hub.approved_at(who).as_deref() != Some(sha) => {
            let _ = hub.notice_to(
                "merge",
                &format!("@{who} {branch} was not merged: {} is not its approved commit. Call ready again.", &sha[..sha.len().min(7)]),
                Some(who),
                About { sha: Some(sha.to_owned()), ..About::of(who, None, Some("merge.fail")) },
            );
            return Merged::Not(String::new());
        }
        Some(sha) => Some(sha.to_owned()),
    };
    // a commit, so a branch that moves meanwhile changes nothing
    let Some(target) = marked.clone().or_else(|| head(git(&["rev-parse", "--verify", "--quiet", &branch]))) else {
        return Merged::Not(format!("there is no branch {branch}"));
    };
    // an amend or rebase after the mark leaves the marked commit off the branch
    if marked.is_some() && head(git(&["merge-base", "--is-ancestor", &target, &branch])).is_none() {
        hub.clear_ready(who, marked.as_deref());
        let _ = hub.notice_to(
            "merge",
            &format!("@{who} {branch} changed since you marked it ready; call ready again for what should be merged"),
            Some(who),
            About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
        );
        return Merged::Not(String::new());
    }
    if head(git(&["merge-base", "--is-ancestor", "HEAD", &target])).is_none() {
        hub.clear_ready(who, marked.as_deref());
        let how = rebase_how(&paths.root, &base, &branch, hub.main_flow);
        let _ = hub.notice_to(
            "merge",
            &format!("@{who} {branch} does not fast-forward {base}: {how}, resolve the conflicts, ask for review again, then call ready again"),
            Some(who),
            About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
        );
        return Merged::Not(String::new());
    }
    let before = head(git(&["rev-parse", "--short", "HEAD"])).unwrap_or_default();
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(&paths.root).args(["merge", "--ff-only", "--quiet", &target]).env("GIT_TERMINAL_PROMPT", "0");
    // its member, told collab merges now, hears it did not
    let fail = |why: String| {
        if marked.is_some() {
            hub.clear_ready(who, marked.as_deref());
            let _ = hub.notice_to(
                "merge",
                &format!("@{who} {branch} was not merged; call ready again once it is fixed:\n{why}"),
                Some(who),
                About { sha: marked.clone(), ..About::of(who, None, Some("merge.fail")) },
            );
        }
        Merged::Failed(why)
    };
    // a lock there now is another git's, never one collab's stop left
    let locked = has_lock(&paths.root);
    let cut = match run_limited(&mut cmd, limit.saturating_sub(start.elapsed()), stop) {
        Ok((End::Exit(s), _)) if s.success() => String::new(),
        Ok((End::Exit(_), out)) => return fail(format!("git merge {branch}: {}", out.trim())),
        Err(e) => return Merged::Failed(format!("could not run git: {e}")),
        // stopped: merged if HEAD got to the commit, and only its hook was cut
        Ok((end, _)) => {
            let is_late = matches!(end, End::Late);
            match head(git(&["rev-parse", "HEAD"])).as_deref() == Some(target.as_str()) {
                true if is_late => format!("; its post-merge hook did not end in {secs} s, so collab stopped it half way"),
                true => "; /stop @all stopped its post-merge hook half way".to_owned(),
                false => {
                    let why = if is_late { late() } else { stopped(who) };
                    return fail(why + &left_behind(&paths.root, locked));
                }
            }
        }
    };
    hub.clear_ready(who, marked.as_deref());
    let after = head(git(&["rev-parse", "--short", "HEAD"])).unwrap_or_default();
    if before == after {
        return Merged::Not(format!("{branch} has nothing new for {base}"));
    }
    let range = format!("{before}..{after}");
    let stat = head(git(&["diff", "--shortstat", &range])).unwrap_or_default();
    let (task, quick) = hub.read(|s| s.done_with(who, &target)).unwrap_or_default();
    let about = About { sha: head(git(&["rev-parse", "HEAD"])), ..About::of(who, task, Some("merge.ok")) };
    // how far a push is behind, so no one has to look
    let ahead = head(git(&["rev-parse", "--abbrev-ref", "@{upstream}"]))
        .zip(head(git(&["rev-list", "--count", "@{upstream}..HEAD"])))
        .map_or(String::new(), |(up, n)| format!("; {base} is {n} commit{} ahead of {up}", if n == "1" { "" } else { "s" }));
    // The folded notice shows the head and range, but not the stats.
    let task_label = task.filter(|_| quick).map_or_else(String::new, |id| format!("; quick task {id}"));
    let text = format!("merged {branch} into {base}{task_label} ({range}): {stat}{ahead}{cut}");
    let _ = hub.notice_to("merge", &text, None, about);
    if let Err(e) = super::stack::record(hub, &paths.root, &|| stop() || start.elapsed() >= limit) {
        crate::log!("collab: could not record the merge in the stack: {e}");
    }
    if let Err(e) = super::task_waits::task_wait_merges(hub, &paths.root, &|| stop() || start.elapsed() >= limit, true) {
        crate::log!("collab: could not update waits after merge: {e}");
    }
    // its post-checkout hook can hang as well: it gets the time left
    if let Some((mut cmd, dir, head)) = crate::runtime::worktree::main_tree_git(paths) {
        let why = match run_limited(&mut cmd, limit.saturating_sub(start.elapsed()), stop) {
            Ok((End::Exit(s), _)) if s.success() => None,
            Ok((End::Exit(_), out)) => Some(out.trim().to_owned()),
            Ok((End::Late, _)) => Some(format!("git did not end in {secs} s")),
            Ok((End::Stopped, _)) => Some("/stop @all stopped git".to_owned()),
            Err(e) => Some(format!("could not run git: {e}")),
        };
        if let Some(why) = why {
            crate::log!("collab: {} could not be put at {head}: {why}", dir.display());
        }
    }
    Merged::Done { task, left: marked.is_some() && head(git(&["rev-parse", &branch])) != marked, on_main: base == "main" }
}

/// What a `git merge` collab stopped can leave in the main checkout at
/// `root`, and what the person does about it. Only after such a stop.
/// `locked`: a lock was there before collab's git started, so it is another
/// git's and not named. No `git status` runs here: its hooks (fsmonitor)
/// can hang too, so the person runs it.
pub(super) fn left_behind(root: &Path, locked: bool) -> String {
    if !locked && has_lock(root) {
        return " The main checkout has .git/index.lock left: remove it before the next merge.".into();
    }
    " Run git status in the main checkout before the next merge.".into()
}

/// Whether the checkout at `root` has its index locked.
fn has_lock(root: &Path) -> bool {
    git(root, &["rev-parse", "--git-path", "index.lock"]).is_some_and(|p| root.join(p).exists())
}

/// Under `collab serve`, with no screen to do it: each branch marked ready
/// is merged as its notice is posted.
pub fn merge_on_ready(hub: Arc<Hub>, paths: Paths) -> io::Result<thread::JoinHandle<()>> {
    let (tx, rx) = mpsc::channel::<hub::Posted>();
    hub.set_listener(tx);
    let merges = Merges::start(hub, paths, MERGE_TIME, |news| match news {
        MergeNews::Slow(who) => crate::log!("collab: {}", slow(&who)),
        MergeNews::Ended { who, merged: Merged::Not(why) | Merged::Failed(why), .. } if !why.is_empty() => crate::log!("collab: merge @{who}: {why}"),
        MergeNews::Ended { .. } => {}
    })?;
    crate::platform::log::spawn(thread::Builder::new().name("ready".into()), move || {
        for p in rx {
            if p.author == SYSTEM
                && p.kind == "ready"
                && let Some(who) = p.about.actor.as_deref()
            {
                // a ready notice has its commit; one without merges nothing
                merges.queue(who, Some(p.about.sha.as_deref().unwrap_or_default()));
            }
        }
    })
}

/// How long a merge runs before the person is told it still runs.
pub const SLOW: Duration = Duration::from_secs(2);

/// The line that says member `who`'s merge still runs.
pub fn slow(who: &str) -> String {
    format!("merging {}: git has run {} s; /stop @all stops it and every member's turn", worktree::branch(who), SLOW.as_secs())
}

/// What the merge worker tells of its jobs.
pub enum MergeNews {
    /// Member `who`'s merge has run for `SLOW`: said once.
    Slow(String),
    /// Member `who`'s merge ended, with what came of it.
    Ended { who: String, merged: Merged, requested: bool },
}

struct Job {
    who: String,
    notice: Option<String>,
    /// The `/stop` count when it was queued: a later /stop drops it.
    era: u64,
}

#[derive(Default)]
struct Queue {
    jobs: std::collections::VecDeque<Job>,
    era: u64,
    closed: bool,
}

type Shared = Arc<(Mutex<Queue>, std::sync::Condvar)>;

/// The merges of members' branches into the main checkout, one at a time
/// in the order queued, so no two change it together: the screen's and the
/// ready notices'. Dropped, it ends after the merge that runs.
pub struct Merges {
    queue: Shared,
    worker: Option<thread::JoinHandle<()>>,
}

impl Merges {
    /// Starts its thread; each merge's `git merge` takes at most `limit`.
    pub fn start(hub: Arc<Hub>, paths: Paths, limit: Duration, news: impl Fn(MergeNews) + Send + 'static) -> io::Result<Merges> {
        let queue = Shared::default();
        let q = queue.clone();
        let worker = crate::platform::log::spawn(thread::Builder::new().name("merge".into()), move || {
            while let Some(job) = next(&q) {
                let Some(_work) = hub.admit() else { break };
                let (start, told) = (std::time::Instant::now(), std::cell::Cell::new(false));
                let stop = || {
                    if !told.get() && start.elapsed() >= SLOW {
                        told.set(true);
                        news(MergeNews::Slow(job.who.clone()));
                    }
                    hub.is_stopping() || q.0.lock().unwrap_or_else(PoisonError::into_inner).era != job.era
                };
                let merged = merge_within(&hub, &paths, &job.who, job.notice.as_deref(), limit, &stop);
                if let Merged::Done { task: Some(task), .. } = &merged {
                    let (h, q, era) = (hub.clone(), q.clone(), job.era);
                    let stopped = move || h.is_stopping() || q.0.lock().unwrap_or_else(PoisonError::into_inner).era != era;
                    scratch_notice(hub.clone(), &paths.data, &job.who, *task, stopped);
                }
                if matches!(merged, Merged::Done { .. }) {
                    let (h, q, era) = (hub.clone(), q.clone(), job.era);
                    let stopped = move || h.is_stopping() || q.0.lock().unwrap_or_else(PoisonError::into_inner).era != era;
                    super::builds::after_merge(hub.clone(), &paths.data, &job.who, stopped);
                }
                // the stack's move waits until no branch is marked ready,
                // and a merge that failed took its mark back
                if hub.main_flow == MainFlow::Stack {
                    hub.pr_poll.wake(false);
                }
                news(MergeNews::Ended { who: job.who, merged, requested: job.notice.is_none() });
            }
        })?;
        Ok(Merges { queue, worker: Some(worker) })
    }

    /// Queues member `who`'s merge, at the ready notice's commit `notice`;
    /// the same one already waiting is not queued twice.
    pub fn queue(&self, who: &str, notice: Option<&str>) {
        let mut q = self.queue.0.lock().unwrap_or_else(PoisonError::into_inner);
        if q.jobs.iter().any(|j| j.who == who && j.notice.as_deref() == notice) {
            return;
        }
        let era = q.era;
        q.jobs.push_back(Job { who: who.to_owned(), notice: notice.map(str::to_owned), era });
        self.queue.1.notify_one();
    }

    /// /stop @all: the merge that runs and those waiting stop; those queued
    /// after it run. Returns whose waiting merges were dropped.
    pub fn stop(&self) -> Vec<String> {
        let mut q = self.queue.0.lock().unwrap_or_else(PoisonError::into_inner);
        q.era += 1;
        q.jobs.drain(..).map(|j| j.who).collect()
    }
}

impl Drop for Merges {
    fn drop(&mut self) {
        {
            let mut queue = self.queue.0.lock().unwrap_or_else(PoisonError::into_inner);
            queue.closed = true;
            queue.era += 1;
        }
        self.queue.1.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The next merge, once there is one; none once its `Merges` is dropped.
fn next(q: &Shared) -> Option<Job> {
    let mut g = q.0.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        if g.closed {
            return None;
        }
        if let Some(job) = g.jobs.pop_front() {
            return Some(job);
        }
        g = q.1.wait(g).unwrap_or_else(PoisonError::into_inner);
    }
}

/// The most the size of a merged task's scratch is measured for.
const SCRATCH_TIME: Duration = Duration::from_secs(10);

/// Tells member `who` the size of merged task `task`'s scratch, measured on
/// a thread of its own: a build tree takes seconds and the merge does not
/// wait. Past `SCRATCH_TIME` or once `stopped` (a /stop, a shutdown), the
/// notice has no size; a closing collab posts none.
pub(super) fn scratch_notice(hub: Arc<Hub>, data: &Path, who: &str, task: i64, stopped: impl Fn() -> bool + Send + 'static) {
    let Ok(root) = crate::platform::scratch::root(data) else { return };
    let dir = root.join(who).join(task.to_string());
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let who = who.to_owned();
    let _ = crate::platform::log::spawn(thread::Builder::new().name("scratch".into()), move || {
        let size = crate::platform::scratch::size(&dir, false, std::time::Instant::now() + SCRATCH_TIME, stopped);
        let Some(body) = scratch_body(&dir, size) else { return };
        let Some(_work) = hub.admit() else { return };
        let about = About { whom: Some(who.clone()), ..About::of(&who, Some(task), None) };
        let _ = hub.notice_to("scratch", &body, None, about);
    });
}

pub(super) fn scratch_body(dir: &Path, size: Option<u64>) -> Option<String> {
    // A count of zero can also mean entries the counter could not read.
    if size == Some(0) && std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none()) {
        return None;
    }
    let size = size.map_or_else(String::new, |n| format!(": {}", crate::platform::scratch::bytes(n)));
    Some(format!("scratch {}{size}. `collab scratch --clean` deletes the scratch of every finished task.", dir.display()))
}

/// Why member `who`'s merge, running or waiting, did not merge: /stop.
pub fn stopped(who: &str) -> String {
    format!("{} was not merged: /stop @all stopped git merge. /merge @{who} tries again.", worktree::branch(who))
}

/// The most a fetch of a pull request's head may take: a member's call
/// waits on it, and an OpenAI member's turn too.
pub(super) const FETCH_TIME: Duration = Duration::from_secs(60);

/// The most git_within waits for a git it stopped to end.
const END_TIME: Duration = Duration::from_secs(5);

/// How git_within's git ended.
#[derive(Debug, PartialEq)]
pub(super) enum Ran {
    Ok,
    Failed,
    /// It took longer than its limit and was stopped.
    Late,
    /// `stop` was set (the member's /stop) and it was stopped.
    Stopped,
    /// It did not end in time, and collab could not prove its group, led
    /// by this pid, ended: a process of it can still run.
    Left(u32),
}

/// Runs git in `dir` with `args` for at most `limit`, or until `stop` is
/// set; one stopped is stopped with what it started (a fetch's remote
/// helper).
pub(super) fn git_within(dir: &Path, args: &[&str], limit: Duration, stop: &dyn Fn() -> bool) -> Ran {
    git_killed_by(dir, args, limit, stop, crate::platform::proc::kill_group)
}

/// git_within, its group ended with `kill`: a test's fails.
pub(super) fn git_killed_by(dir: &Path, args: &[&str], limit: Duration, stop: &dyn Fn() -> bool, kill: fn(u32) -> io::Result<()>) -> Ran {
    if stop() {
        return Ran::Stopped;
    }
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0");
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    // tied: on Windows closing its job ends what is left of it
    let Ok(mut child) = crate::platform::proc::spawn_tied(&mut cmd) else { return Ran::Failed };
    let end = std::time::Instant::now() + limit;
    let ran = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                crate::platform::proc::ended(child.id());
                return if status.success() { Ran::Ok } else { Ran::Failed };
            }
            Ok(None) if stop() => break Ran::Stopped,
            Ok(None) if std::time::Instant::now() < end => thread::sleep(Duration::from_millis(20)),
            _ => break Ran::Late,
        }
    };
    // the group; if that fails, the leader alone, and the rest unknown
    let pid = child.id();
    if kill(pid).is_err() {
        let _ = child.kill();
    }
    // the leader reaped first, as the group has it until then; then the
    // group empty, the only proof that all of it ended
    let end = std::time::Instant::now() + END_TIME;
    let mut reaped = false;
    let ran = loop {
        if !reaped {
            reaped = matches!(child.try_wait(), Ok(Some(_)));
        }
        if reaped && !crate::platform::proc::group_left(pid) {
            break ran;
        }
        if std::time::Instant::now() >= end {
            break Ran::Left(pid);
        }
        thread::sleep(Duration::from_millis(20));
    };
    // its job's record freed on every return, so a pid used again names no
    // old job; a job closed ends what is left of it
    crate::platform::proc::ended(pid);
    ran
}

/// Runs git in `dir`; its trimmed output when it succeeds.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    if !crate::platform::git::apple_tools_available(&|| false) {
        return None;
    }
    // a fetch that wants credentials fails, never waits on a prompt
    let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}
