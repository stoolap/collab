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
    Done { task: Option<i64>, left: bool },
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
pub fn merge(hub: &Hub, paths: &Paths, who: &str) -> Merged {
    let branch = format!("collab/{who}");
    let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&paths.root).args(args).output();
    let head =
        |git_out: io::Result<std::process::Output>| git_out.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    if head(git(&["rev-parse", "--verify", "--quiet", &branch])).is_none() {
        return Merged::Not(format!("there is no branch {branch}"));
    }
    let Some(base) = head(git(&["rev-parse", "--abbrev-ref", "HEAD"])).filter(|b| b != "HEAD") else {
        return Merged::Not("the main checkout is not on a branch".into());
    };
    let marked = hub.ready_at(who);
    let target = marked.clone().unwrap_or_else(|| branch.clone());
    // an amend or rebase after the mark leaves the marked commit off the branch
    if marked.is_some() && head(git(&["merge-base", "--is-ancestor", &target, &branch])).is_none() {
        hub.clear_ready(who);
        let _ = hub.notice_to(
            "merge",
            &format!("@{who} {branch} changed since you marked it ready; call ready again for what should be merged"),
            Some(who),
            About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
        );
        return Merged::Not(String::new());
    }
    if head(git(&["merge-base", "--is-ancestor", "HEAD", &target])).is_none() {
        hub.clear_ready(who);
        let _ = hub.notice_to(
            "merge",
            &format!("@{who} {branch} does not fast-forward {base}: rebase it on {base}, resolve the conflicts, ask for review again, then call ready again"),
            Some(who),
            About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
        );
        return Merged::Not(String::new());
    }
    let before = head(git(&["rev-parse", "--short", "HEAD"])).unwrap_or_default();
    match git(&["merge", "--ff-only", "--quiet", &target]) {
        Ok(o) if o.status.success() => {
            hub.clear_ready(who);
            let after = head(git(&["rev-parse", "--short", "HEAD"])).unwrap_or_default();
            if before == after {
                return Merged::Not(format!("{branch} has nothing new for {base}"));
            }
            let range = format!("{before}..{after}");
            let stat = head(git(&["diff", "--shortstat", &range])).unwrap_or_default();
            let task = hub.write(|s| s.last_done(who)).ok().flatten();
            let about = About { sha: head(git(&["rev-parse", "HEAD"])), ..About::of(who, task, Some("merge.ok")) };
            // how far a push is behind, so no one has to look (semih #5169)
            let ahead = head(git(&["rev-parse", "--abbrev-ref", "@{upstream}"]))
                .zip(head(git(&["rev-list", "--count", "@{upstream}..HEAD"])))
                .map_or(String::new(), |(up, n)| format!("; {base} is {n} commit{} ahead of {up}", if n == "1" { "" } else { "s" }));
            let _ = hub.notice_to("merge", &format!("merged {branch} into {base} ({range}): {stat}{ahead}"), None, about);
            crate::runtime::agents::main_tree(paths);
            Merged::Done { task, left: marked.is_some() && head(git(&["rev-parse", &branch])) != marked }
        }
        Ok(o) => {
            let why = format!("git merge {branch}: {}", String::from_utf8_lossy(&o.stderr).trim());
            // its member, told collab merges now, hears it did not
            if marked.is_some() {
                hub.clear_ready(who);
                let _ = hub.notice_to(
                    "merge",
                    &format!("@{who} {branch} was not merged; call ready again once it is fixed:\n{why}"),
                    Some(who),
                    About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
                );
            }
            Merged::Failed(why)
        }
        Err(e) => Merged::Failed(format!("could not run git: {e}")),
    }
}

/// Under `collab serve`, with no screen to do it: each branch marked ready
/// is merged as its notice is posted.
pub fn merge_on_ready(hub: Arc<Hub>, paths: Paths) -> io::Result<thread::JoinHandle<()>> {
    let (tx, rx) = mpsc::channel::<hub::Posted>();
    hub.set_listener(tx);
    thread::Builder::new().name("merge".into()).spawn(move || {
        for p in rx {
            if p.author == SYSTEM
                && p.kind == "ready"
                && let Some(who) = p.about.actor.as_deref()
            {
                let Some(_work) = hub.admit() else { break };
                match merge(&hub, &paths, who) {
                    Merged::Not(why) | Merged::Failed(why) if !why.is_empty() => crate::log!("collab: merge @{who}: {why}"),
                    _ => {}
                }
            }
        }
    })
}

/// Runs git in `dir`; its trimmed output when it succeeds.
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
pub(super) fn git_within(dir: &Path, args: &[&str], limit: Duration, stop: Option<&AtomicBool>) -> Ran {
    git_killed_by(dir, args, limit, stop, crate::platform::proc::kill_group)
}

/// git_within, its group ended with `kill`: a test's fails.
pub(super) fn git_killed_by(dir: &Path, args: &[&str], limit: Duration, stop: Option<&AtomicBool>, kill: fn(u32) -> io::Result<()>) -> Ran {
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
            Ok(None) if stop.is_some_and(|s| s.load(Ordering::Relaxed)) => break Ran::Stopped,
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

pub(crate) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    // a fetch that wants credentials fails, never waits on a prompt
    let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}
