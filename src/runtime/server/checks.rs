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

//! A done's checks: the project's check and the task's "$ cmd" lines, run
//! one at a time in a worktree of their own.

use super::*;

/// The project's check: the shell line in `check` in its data, if any.
fn check_command(data: &Path) -> Option<String> {
    let line = std::fs::read_to_string(data.join("check")).ok()?;
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

/// What a done of task `id` checks: Some with the project's check, if any
/// and `project`, when that or the task's own accept lines written "$ cmd"
/// are there to run; None when nothing is. A task done with no commit has
/// no change for the project's check.
pub(super) fn task_checks(hub: &Hub, data: &Path, id: i64, project: bool) -> Option<Option<String>> {
    let project = if project { check_command(data) } else { None };
    let own = hub.write(|s| s.accept(id)).unwrap_or_default().lines().any(|l| l.starts_with("$ "));
    (project.is_some() || own).then_some(project)
}

/// Why `owner`'s done of task `id` goes back before its check and review
/// spend a round on it, with what to do; None to go on. An accept line
/// written "shot: …" wants a shot on this done or an earlier one, one
/// written "metric: …" a metric of `owner`'s on the task. Lines without
/// either prefix ask for nothing here.
pub(super) fn refusal(hub: &Hub, id: i64, owner: &str, shot: bool) -> stoolap::Result<Option<String>> {
    let accept = hub.write(|s| s.accept(id))?;
    if let Some(l) = accept.lines().find(|l| l.starts_with("shot:"))
        && !shot
        && !hub.write(|s| s.shot_given(id))?
    {
        return Ok(Some(format!("task {id}'s accept asks for a shot (\"{l}\"). Call done again with shot, a png in your worktree.")));
    }
    if let Some(l) = accept.lines().find(|l| l.starts_with("metric:"))
        && !hub.write(|s| s.measured(id, owner))?
    {
        return Ok(Some(format!("task {id}'s accept asks for a measurement (\"{l}\"). Record it with metric on task {id}, then call done again.")));
    }
    Ok(None)
}

/// Runs again the checks a restart cut short: a task in review whose done
/// commit has no pass yet, for its pass is its reviewer's one wake.
pub fn resume_checks(hub: &Arc<Hub>, root: &Arc<Path>, data: &Arc<Path>) {
    let (mut held, mut approved, mut done_at) = (Vec::new(), Vec::new(), Vec::new());
    if let Err(e) = hub.write(|s| s.held(&mut held).and_then(|()| s.commits(&mut approved, &mut done_at))) {
        crate::log!("collab: the checks to run again: {e}");
        return;
    }
    for h in held {
        let (true, Some(reviewer)) = (h.review, h.reviewer) else { continue };
        // one done with no commit checks the main branch, where it may have moved
        let commit = match done_at.iter().find(|(id, _)| *id == h.id) {
            Some((_, c)) => c.clone(),
            None if h.no_commit => {
                let Some(c) = git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]) else { continue };
                c
            }
            None => continue,
        };
        // its pass is one since its last done: main's commit may be an
        // earlier done's too
        let passed = match h.no_commit {
            true => hub.write(|s| s.passed_since_done(h.id)),
            false => hub.write(|s| s.passed(h.id, &commit[..commit.len().min(7)])),
        };
        if passed.unwrap_or(true) {
            continue;
        }
        let Some(cmd) = task_checks(hub, data, h.id, !h.no_commit) else { continue };
        run_check(hub.clone(), root.clone(), data.clone(), h.id, commit.clone(), cmd, h.owner, Some(reviewer), false);
    }
    // and a rebase's whose approval waits on it: a done task its branch is
    // at, not yet approved there
    for (id, commit) in &done_at {
        let Ok(Some((status, Some(owner), ..))) = hub.write(|s| s.task(*id)) else { continue };
        if status != "done"
            || hub.approved_at(&owner).as_deref() == Some(commit)
            || git(root, &["rev-parse", "--verify", "--quiet", &format!("collab/{owner}")]).as_deref() != Some(commit)
            || hub.write(|s| s.passed(*id, &commit[..commit.len().min(7)])).unwrap_or(true)
            // one merged already is past checking
            || git(root, &["merge-base", "--is-ancestor", commit, "HEAD"]).is_some()
        {
            continue;
        }
        let Some(cmd) = task_checks(hub, data, *id, true) else { continue };
        run_check(hub.clone(), root.clone(), data.clone(), *id, commit.clone(), cmd, owner, None, true);
    }
}

/// How many of a failed check's last lines go back with the task.
const CHECK_TAIL: usize = 15;

/// Runs the `project`'s check, if it has one, on task `id`'s `commit` in a
/// worktree of its own, then the task's "$ cmd" accept lines, one check at
/// a time, and
/// says how it went: a pass wakes the
/// reviewer, a failure sends the task back to `owner` with the output's
/// last lines. With no reviewer, a member alone or `carry` (a rebase of an
/// approved change with none of its own lines changed), a pass approves
/// `commit` and wakes the owner instead.
/// A check a later done made stale says nothing.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_check(
    hub: Arc<Hub>,
    root: Arc<Path>,
    data: Arc<Path>,
    id: i64,
    commit: String,
    project: Option<String>,
    owner: String,
    reviewer: Option<String>,
    carry: bool,
) {
    static ONE: Mutex<()> = Mutex::new(());
    hub.check_start(id, &commit);
    thread::spawn(move || {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(_work) = hub.admit() else { return };
        let short = &commit[..commit.len().min(7)];
        let dir = data.join("checks").join(format!("{id}-{short}"));
        let d = dir.to_string_lossy().into_owned();
        let start = std::time::Instant::now();
        // one a restart left in the way
        let _ = git(&root, &["worktree", "remove", "--force", &d]);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = git(&root, &["worktree", "prune"]);
        // the task's own accept lines written "$ cmd" run after the
        // project's check, in the same tree, until one fails
        let accept = hub.write(|s| s.accept(id)).unwrap_or_default();
        let mut cmds = project.iter().map(String::as_str).chain(accept.lines().filter_map(|l| l.strip_prefix("$ ")));
        let mut cmd = cmds.next().unwrap_or_default();
        let run = match git(&root, &["worktree", "add", "--detach", "--force", &d, &commit]) {
            None => Err(format!("git worktree add {d} {short} failed")),
            Some(_) => {
                let mut run = run_limited(&dir, cmd, &data.join("check-target"), CHECK_LIMIT, Some(&hub));
                for c in cmds {
                    if !matches!(&run, Ok((Some(s), _)) if s.success()) {
                        break;
                    }
                    cmd = c;
                    run = run_limited(&dir, cmd, &data.join("check-target"), CHECK_LIMIT, Some(&hub));
                }
                run.map_err(|e| format!("sh: {e}"))
            }
        };
        let _ = git(&root, &["worktree", "remove", "--force", &d]);
        // collab stopping killed it: it runs again when collab starts
        if hub.is_stopping() || !hub.check_end(id, &commit) {
            return;
        }
        let took = start.elapsed().as_secs();
        let took = format!("{}m{:02}s", took / 60, took % 60);
        // one that could not run is collab's, not the change's
        let ran = run.is_ok();
        let failed = match run {
            Ok((Some(status), _)) if status.success() => None,
            Ok((status, text)) => {
                let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
                let tail = lines[lines.len().saturating_sub(CHECK_TAIL)..].join("\n");
                let head = match status {
                    Some(s) => format!("`{cmd}` failed ({s})"),
                    None => format!("`{cmd}` ran past {} minutes and was stopped", CHECK_LIMIT.as_secs() / 60),
                };
                Some(format!("{head}\n```\n{tail}\n```"))
            }
            Err(why) => Some(why),
        };
        // its member is the task's owner
        let about = |step: &str| About { sha: Some(commit.clone()), whom: reviewer.clone(), ..About::of(&owner, Some(id), Some(step)) };
        // a PR merges on GitHub: the owner's branch keeps its approval
        let pr = if failed.is_none() && reviewer.is_none() { hub.write(|s| s.pr(id)).unwrap_or(None) } else { None };
        // one done with no commit checked the main branch: no approval to keep
        let none = failed.is_none() && reviewer.is_none() && !carry && hub.write(|s| s.no_commit(id)).unwrap_or(false);
        let result = match failed {
            None if none => {
                let text =
                    format!("✓ task {id}'s check passed at {short} in {took}: approved, as no member reviews it; it made no commit, so nothing of it merges");
                hub.notice_to("check", &text, Some(&owner), about("check.alone"))
            }
            None if reviewer.is_none() => pr.map_or_else(|| hub.set_approved(&owner, &commit), |_| Ok(())).and_then(|()| {
                let what = if carry { "its approval carries over the rebase" } else { "approved, as no member reviews it" };
                // a carried approval of a branch that fast-forwards merges now
                let merged = carry && pr.is_none() && Conn::ready_for(&hub, &root, &owner, &mut String::new(), &mut String::new())?;
                let next = match pr {
                    Some(n) => format!("PR #{n} merges on GitHub"),
                    None if merged => format!("collab merges @{owner}'s branch now"),
                    None => format!("@{owner} can call ready"),
                };
                let text = format!("✓ task {id}'s check passed at {short} in {took}: {what}, {next}");
                hub.notice_to("check", &text, Some(&owner), about(if carry { "check.carry" } else { "check.alone" }))
            }),
            // the reviewer's one wake: its done note is in the done notice
            None => {
                // its read, which the wake carries, has the change
                hub.change_due(id);
                let to = reviewer.as_deref().map_or(String::new(), |r| format!(": {}", reviews(&hub, r, id)));
                hub.notice_to("check", &format!("✓ task {id}'s check passed at {short} in {took}{to}"), reviewer.as_deref(), about("check.pass"))
            }
            Some(why) => {
                // sent back as a review would, so the reviewer is done with it
                let mut out = String::new();
                let note = match ran {
                    true => format!("its check failed at {short} in {took}"),
                    false => format!("its check could not run at {short}, which is collab's, not the change's: call done again to run it"),
                };
                // a rebase's: the task is done, so no review sends it back;
                // held by its owner again, ready refuses it
                if carry {
                    let text = format!("✗ task {id}: {note}, on collab's rebase of collab/{owner}, so it is not merged: fix it and call done again: {why}");
                    if let Err(e) = rebase_failed(&hub, id, &owner, &text, about) {
                        crate::log!("collab: task {id}'s check: {e}");
                    }
                    return;
                }
                match review(&hub, &root, &data, SYSTEM, id, false, &note, &[why.as_str()], &[], &[], &mut out) {
                    Ok(true) => Ok(0),
                    _ => hub.notice_to("check", &format!("✗ task {id}: {note}, so it is not approved: {why}"), Some(&owner), about("check.fail")),
                }
            }
        };
        if let Err(e) = result {
            crate::log!("collab: task {id}'s check: {e}");
        }
    });
}

/// A rebase's failed check: done task `id` goes back to `owner`, said
/// check.back. One no longer done goes back to no one, said check.fail,
/// so no member's turn moves to it.
pub(super) fn rebase_failed(hub: &Hub, id: i64, owner: &str, text: &str, about: impl Fn(&str) -> About) -> stoolap::Result<()> {
    let back = hub.write(|s| s.undone(id))?;
    hub.notice_to("check", text, Some(owner), about(if back { "check.back" } else { "check.fail" }))?;
    Ok(())
}

/// Rebases member `owner`'s approved branch, which main moved past, on the
/// main checkout's branch in a worktree of collab's own, so the owner need
/// not. Only the approved commit, with
/// nothing after it, and only a rebase with no conflict that keeps the
/// branch's own lines as approved; the branch then moves to it, in its
/// worktree with its uncommitted changes kept. The rebased commit, or None
/// when it is left to its owner as before.
pub(super) fn rebase_approved(hub: &Hub, root: &Path, data: &Path, owner: &str) -> Option<String> {
    let branch = format!("collab/{owner}");
    let approved = hub.approved_at(owner)?;
    if git(root, &["rev-parse", "--verify", "--quiet", &branch])? != approved {
        return None;
    }
    let base = git(root, &["rev-parse", "HEAD"])?;
    // one main has not moved past has nothing to rebase
    if git(root, &["merge-base", "--is-ancestor", &base, &approved]).is_some() {
        return None;
    }
    let dir = data.join("rebase").join(owner);
    let d = dir.to_string_lossy().into_owned();
    // one a restart left in the way
    let clear = || {
        let _ = git(root, &["worktree", "remove", "--force", &d]);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = git(root, &["worktree", "prune"]);
    };
    clear();
    git(root, &["worktree", "add", "--detach", "--force", &d, &approved])?;
    let rebased = git(&dir, &["rebase", "--quiet", &base]).and_then(|_| git(&dir, &["rev-parse", "HEAD"]));
    if rebased.is_none() {
        let _ = git(&dir, &["rebase", "--abort"]);
    }
    clear();
    let rebased = rebased.filter(|r| *r != base)?;
    // a line next to its own changed: reviewed again, as a member's rebase is
    let lines = own_lines(root, &approved);
    if lines.is_none() || lines != own_lines(root, &rebased) {
        return None;
    }
    // where the branch is checked out, its files follow; a commit made
    // since, or an uncommitted change to a file the rebase changes, leaves
    // it to its owner
    let trees = git(root, &["worktree", "list", "--porcelain"])?;
    let mut at = None;
    for block in trees.split("\n\n") {
        let mut path = None;
        for l in block.lines() {
            if let Some(p) = l.strip_prefix("worktree ") {
                path = Some(p);
            } else if l.strip_prefix("branch refs/heads/") == Some(&branch) {
                at = path.map(Path::new);
            }
        }
    }
    // the branch moves only from the approved commit, at once, so a commit
    // made meanwhile stays; then its worktree's files and index follow as
    // a checkout's do, its staged and unstaged changes kept, or the branch
    // goes back. A commit made in the few ms between
    // the two lands on the rebased commit with the approved tree's index:
    // far narrower than a reset after a HEAD check
    let r = format!("refs/heads/{branch}");
    git(root, &["update-ref", &r, &rebased, &approved])?;
    if let Some(w) = at
        && git(w, &["read-tree", "-m", "-u", &approved, &rebased]).is_none()
    {
        let _ = git(root, &["update-ref", &r, &approved, &rebased]);
        return None;
    }
    Some(rebased)
}

/// The lines `commit` adds and takes out since it left the main checkout's
/// branch, file by file, each with the line around it but not its line
/// number: a rebase that only shifted them keeps them the same; one that
/// changed a line next to them, or a commit that moved them, does not.
pub(super) fn own_lines(root: &Path, commit: &str) -> Option<Vec<String>> {
    let base = git(root, &["merge-base", "HEAD", commit])?;
    // with the lines around each change, not its line numbers: a rebase moves
    // the numbers, but a commit that moves the lines themselves (to another
    // function, another branch) is a change to review
    let diff = git(root, &["diff", "-U1", "--no-color", &base, commit])?;
    // a file's +++ and --- head lines come before its first @@; a line taken
    // out that starts with "--" is not one of them
    let mut lines = Vec::new();
    let mut head = false;
    for l in diff.lines() {
        if l.starts_with("diff --git ") {
            head = true;
            lines.push(l.to_owned());
        } else if l.starts_with("@@") {
            head = false;
        } else if head && l.starts_with("Binary files ") {
            // no lines to compare: a binary file's change is reviewed
            return None;
        } else if !head && l.starts_with(['+', '-', ' ']) {
            lines.push(l.to_owned());
        }
    }
    Some(lines)
}

/// The files another member's unmerged branch changes that `name`'s branch
/// changes too, or all of them while `name`'s changes none (just claimed):
/// a rebase there may conflict. Each such branch is a line in `out`, with
/// the tasks its member holds (`held`). Only the group's `members`: a branch
/// left by one gone is no one's work.
pub(super) fn overlap(root: &Path, name: &str, members: &[String], held: &[store::Held], out: &mut String) {
    let files = |b: &str| git(root, &["diff", "--name-only", &format!("HEAD...{b}")]).unwrap_or_default();
    let mine = files(&format!("collab/{name}"));
    let mine: Vec<&str> = mine.lines().collect();
    let branches = git(root, &["for-each-ref", "--format=%(refname:short)", "refs/heads/collab/"]).unwrap_or_default();
    let mut head = false;
    for b in branches.lines() {
        let Some(other) = b.strip_prefix("collab/").filter(|o| *o != name && members.iter().any(|m| m == o)) else { continue };
        let theirs = files(b);
        let shared: Vec<&str> = theirs.lines().filter(|f| mine.is_empty() || mine.contains(f)).collect();
        if shared.is_empty() {
            continue;
        }
        if !head {
            out.push_str(if mine.is_empty() {
                "\nOthers' unmerged branches change these files; work there may conflict:"
            } else {
                "\nYour branch changes files others' unmerged branches change too; a rebase may conflict:"
            });
            head = true;
        }
        let _ = write!(out, "\n- @{other}:");
        for t in held.iter().filter(|h| h.owner == other) {
            let _ = write!(out, " task {},", t.id);
        }
        const MAX: usize = 8;
        let _ = write!(out, " {}", shared[..shared.len().min(MAX)].join(", "));
        if shared.len() > MAX {
            let _ = write!(out, " and {} more", shared.len() - MAX);
        }
    }
}

/// How long a check may run: one that hangs would hold every later check
/// and every approval.
const CHECK_LIMIT: Duration = Duration::from_secs(15 * 60);

/// The process group of the check running now, for `stop_check`.
pub(super) static CHECK_GROUP: Mutex<Option<u32>> = Mutex::new(None);

/// Ends the running check with every process it started, as collab stops:
/// else it runs on after collab is gone. It runs again when collab starts.
pub fn stop_check() {
    if let Some(pid) = *CHECK_GROUP.lock().unwrap_or_else(|e| e.into_inner()) {
        let _ = crate::platform::proc::kill_groups(&[pid], false);
    }
}

/// Runs `cmd` in `dir` with cargo's target dir at `target`, its stdout and
/// stderr together: how it exited and what it wrote. Past `limit` it is
/// killed with every process it started, and the status is None.
pub(super) fn run_limited(dir: &Path, cmd: &str, target: &Path, limit: Duration, hub: Option<&Hub>) -> io::Result<(Option<std::process::ExitStatus>, String)> {
    // a file, not a pipe: a full pipe would stall the check while it waits
    let log = dir.with_extension("log");
    let out = std::fs::File::create(&log)?;
    let mut child = {
        // Pair the stop check and registration with stop_check. Once the
        // owner has stopped admission and stopped the child, no later
        // command in this check can spawn.
        let mut group = CHECK_GROUP.lock().unwrap_or_else(|e| e.into_inner());
        if hub.is_some_and(Hub::is_stopping) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "collab is closing"));
        }
        let child = crate::platform::proc::spawn_group(
            crate::platform::command_shell::command(cmd)
                .current_dir(dir)
                .env("CARGO_TARGET_DIR", target)
                .stdin(std::process::Stdio::null())
                .stdout(out.try_clone()?)
                .stderr(out),
        )?;
        *group = Some(child.id());
        child
    };
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break Some(s);
        }
        if start.elapsed() >= limit || hub.is_some_and(Hub::is_stopping) {
            let _ = crate::platform::proc::kill_groups(&[child.id()], false);
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(200));
    };
    *CHECK_GROUP.lock().unwrap_or_else(|e| e.into_inner()) = None;
    crate::platform::proc::ended(child.id());
    let text = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();
    let _ = std::fs::remove_file(&log);
    Ok((status, text))
}
