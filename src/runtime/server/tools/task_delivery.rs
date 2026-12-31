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

//! Task claims and delivery for review.

use super::*;
use crate::rules::task_gate;
use crate::runtime::task_context;
#[cfg(test)]
thread_local! {
    /// Runs in done just before the write that finishes the task: a test's
    /// subtask added meanwhile.
    pub(in crate::runtime::server) static BEFORE_DONE_WRITE: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
    /// Runs in done after it chose the check's commands and before that write.
    pub(in crate::runtime::server) static AFTER_CHECK_CHOICE: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
    /// Cut the delivery after its task write and before publishing its notice.
    pub(in crate::runtime::server) static CUT_AFTER_DONE_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Why task `id` is not finished yet: its subtasks still on the board.
fn open_parts(s: &Session, id: i64) -> stoolap::Result<Option<String>> {
    let mut parts = Vec::new();
    s.parts(id, &mut parts)?;
    if parts.is_empty() {
        return Ok(None);
    }
    let ids: Vec<String> = parts.iter().map(i64::to_string).collect();
    Ok(Some(format!("task {id} is not finished: its subtasks {} are still on the board", ids.join(", "))))
}

/// The most each git read of wrong_delivery takes.
const GUARD_GIT_TIME: Duration = Duration::from_secs(5);

/// The most uncommitted files a refused done names.
const FILES_SHOWN: usize = 5;

/// Another task of a done's owner that was sent back: done last at `sha`.
#[derive(Debug)]
pub(in crate::runtime::server) struct SentBack {
    pub id: i64,
    pub sha: String,
}

/// Why task `id`'s done is refused before its check and review start:
/// tracked files in `tree` that are not committed, or an `others` task in
/// `branch`: all its commits main has not, as they are or rebased. One
/// only partly there is not refused: its owner may have taken it out from
/// above this task's commits. None when there is neither, or when git does
/// not answer in time: the done goes on as before. A rebase whose
/// conflicts were resolved by hand changes the patch: it is not seen.
pub(in crate::runtime::server) fn wrong_delivery(
    root: &Path,
    tree: &Path,
    branch: &str,
    id: i64,
    others: &[SentBack],
    flow: MainFlow,
    stop: &dyn Fn() -> bool,
) -> Option<String> {
    // the index against HEAD, then the work tree against HEAD: a staged
    // change undone in the work tree is only in the first
    let changed: Vec<String> = if tree.is_dir() {
        ["--cached", "HEAD"].iter().filter_map(|to| hub::git_out_within(tree, &["diff", "--name-only", to], GUARD_GIT_TIME, stop)).collect()
    } else {
        Vec::new()
    };
    let mut files: Vec<&str> = Vec::new();
    for f in changed.iter().flat_map(|out| out.lines()) {
        if !files.contains(&f) {
            files.push(f);
        }
    }
    if !files.is_empty() {
        let mut said = files[..files.len().min(FILES_SHOWN)].join(", ");
        if files.len() > FILES_SHOWN {
            let _ = write!(said, " and {} more", files.len() - FILES_SHOWN);
        }
        return Some(format!(
            "Task {id} has uncommitted changes in tracked files: {said}. The check and the review read only commits. \
             Commit or restore these files, then call done again."
        ));
    }
    if others.is_empty() {
        return None;
    }
    let main = hub::git_out_within(root, &["rev-parse", "HEAD"], GUARD_GIT_TIME, stop)?;
    for o in others {
        // o's commits whose patch main has not ("+"): a merge may have
        // rebased the rest. After a move of the stack, only those that o
        // had past the old one
        let fork = fork_point(&|args: &[&str]| hub::git_out_within(root, args, GUARD_GIT_TIME, stop), &o.sha, flow).filter(|fork| fork.moved);
        let from = fork.as_ref().map_or(main.as_str(), |fork| &fork.at);
        let Some(unmerged) = hub::git_out_within(root, &["cherry", &main, &o.sha, from], GUARD_GIT_TIME, stop) else { continue };
        let unmerged: Vec<&str> = unmerged.lines().filter_map(|l| l.strip_prefix("+ ")).collect();
        if unmerged.is_empty() {
            continue;
        }
        // those of them branch has not, as they are (left out) or as a
        // patch ("-"): "+"
        let Some(missing) = hub::git_out_within(root, &["cherry", branch, &o.sha, from], GUARD_GIT_TIME, stop) else { continue };
        if missing.lines().filter_map(|l| l.strip_prefix("+ ")).any(|c| unmerged.contains(&c)) {
            continue;
        }
        return Some(format!(
            "Branch {branch} contains task {} ({}), which was sent back. An approval would merge it too. \
             Keep its commits on another branch, rebase {branch} on main with only the commits of task {id}, then call done again.",
            o.id,
            &o.sha[..o.sha.len().min(7)]
        ));
    }
    None
}

impl Conn {
    /// The tasks of this member, other than `id`, its parent and its
    /// parts, that it holds again with a done commit: sent back. One in
    /// review is not: an approval of it keeps a later one on top of it.
    fn sent_back(&self, id: i64) -> stoolap::Result<Vec<SentBack>> {
        let held = self.hub.write(|s| {
            let mut held = Vec::new();
            s.held(&mut held)?;
            let parent = s.task(id)?.and_then(|t| t.3);
            let mut own = Vec::new();
            for h in held.into_iter().filter(|h| h.owner == self.name && !h.review && h.id != id && !h.no_commit && Some(h.id) != parent) {
                if s.task(h.id)?.and_then(|t| t.3) != Some(id) {
                    own.push(h.id);
                }
            }
            stoolap::Result::Ok(own)
        })?;
        // done_at takes the hub's lock, which write holds
        Ok(held.into_iter().filter_map(|id| self.hub.done_at(id).map(|sha| SentBack { id, sha })).collect())
    }

    fn copy_delivery_shot(&self, id: i64, label: &str, from: &Path, stopped: &dyn Fn() -> bool) -> Result<PathBuf, String> {
        // a copy, as the branch's file may change before the review
        let dir = self.data.join("shots");
        let copy = || -> std::io::Result<PathBuf> {
            std::fs::create_dir_all(&dir)?;
            let mut to = tempfile::Builder::new().prefix(&format!("task-{id}-")).suffix(".png").tempfile_in(&dir)?;
            std::io::copy(&mut File::open(from)?, &mut to)?;
            Ok(to.keep()?.1)
        };
        let path = copy().map_err(|e| format!("shot {label}: {e}"))?;
        if let Err(why) = crate::runtime::media::shots::delivery_preview(&path, stopped) {
            crate::log!("collab: cannot make preview of shot {}: {why}", path.display());
        }
        Ok(path)
    }

    /// Refuses a done for evidence that is missing: the group sees `why`,
    /// as its member does.
    fn refuse_evidence(&self, id: i64, why: &str, b: &mut Bufs) -> stoolap::Result<Option<bool>> {
        let about = About::of(&self.name, Some(id), Some("done.refused"));
        self.hub.notice_to("refused", &format!("@{}'s done of task {id} was refused: {why}", self.name), None, about)?;
        b.text.push_str(why);
        Ok(Some(false))
    }

    /// What the reply to a claim says of `collab verify`: nothing to a member
    /// that has no worktree of collab's. No one claims a quick task.
    fn verify_hint(&self, id: i64) -> stoolap::Result<String> {
        if !self.data.join("worktrees").join(&self.name).is_dir() {
            return Ok(String::new());
        }
        let commands = self.hub.read(|s| s.accept(id))?.lines().any(|l| l.starts_with("$ "));
        let end = if commands { ", which does not run a $ line again that passed at the same commit." } else { "." };
        Ok(format!("\nCommit your change first. Then run its tests as `collab verify -- COMMAND`. Collab keeps each result for `done`{end}"))
    }

    pub(super) fn claim_or_done(&self, call: Call, stop: Option<&AtomicBool>, b: &mut Bufs) -> Result<Option<bool>, String> {
        let bad = |e: serde_json::Error| format!("bad arguments for {}: {e}", call.name);
        let db = |e: stoolap::Error| format!("database error: {e}");
        let a: IdArgs = args(call.arguments).map_err(bad)?;
        let claim = call.name == "claim";
        let note = a.note.as_deref().map(str::trim).filter(|n| !n.is_empty());
        if !claim && note.is_none() {
            return Err("note is empty".into());
        }
        if self.hub.pr_main_flow() && !claim && !a.no_commit && a.pr.is_none() && self.hub.read(|s| s.pr(a.id)).map_err(db)?.is_none() {
            b.text.push_str(PR_MAIN_FLOW);
            return Ok(Some(false));
        }
        // a path in the member's worktree, or an absolute one
        let shot = a.shot.as_deref().map(str::trim).filter(|s| !claim && !s.is_empty());
        let shot = match shot {
            Some(s) => {
                let from = self.data.join("worktrees").join(&self.name).join(s);
                if from.extension().is_none_or(|e| e != "png") || !from.is_file() {
                    return Err(format!("shot {s}: not a png file"));
                }
                Some((s, from))
            }
            None => None,
        };
        // what its accept asks for is missing: back before a copy, a
        // check or a review spends anything on it
        let accept = if claim { String::new() } else { self.hub.write(|s| s.accept(a.id)).map_err(db)? };
        let mut evidence = match done_evidence(&self.hub, a.id, &self.name, shot.is_some(), &accept).map_err(db)? {
            Ok(evidence) => evidence,
            Err(why) => return self.refuse_evidence(a.id, &why, b).map_err(db),
        };
        // a task is finished once its subtasks are: refused here
        // before a fetch or a check spends anything on it
        if !claim && let Some(why) = self.hub.write(|s| open_parts(s, a.id)).map_err(db)? {
            b.text.push_str(&why);
            return Ok(Some(false));
        }
        // a task that made no commit: its reviewer checks its result,
        // and its approval merges nothing
        let none = !claim && a.no_commit;
        if none && a.pr.is_some() {
            b.text.push_str("a pull request is a commit: call done with pr or with no_commit, not both");
            return Ok(Some(false));
        }
        // the work as a pull request: its head, fetched, in place of
        // the member's branch; a task done as one before is it again
        let pr = match (claim || none, a.pr) {
            (true, _) => None,
            (false, Some(n)) => Some(n),
            (false, None) => self.hub.write(|s| s.pr(a.id)).map_err(db)?,
        };
        // what the check and the review would read wrong: refused before
        // they start
        if !claim && !none && pr.is_none() {
            let others = self.sent_back(a.id).map_err(db)?;
            let tree = self.data.join("worktrees").join(&self.name);
            let stopped = || stop.is_some_and(|s| s.load(Ordering::Relaxed)) || self.hub.is_stopping();
            if let Some(why) = wrong_delivery(&self.root, &tree, &worktree::branch(&self.name).to_string(), a.id, &others, self.hub.main_flow, &stopped) {
                b.text.push_str(&why);
                return Ok(Some(false));
            }
        }
        let stopped = || self.hub.is_stopping() || stop.is_some_and(|s| s.load(Ordering::Acquire));
        let target = match pr.map(|n| super::super::pr_flow::delivery_target(&self.root, n, &stopped)).transpose() {
            Ok(target) => target,
            Err(why) => {
                b.text.push_str(&why);
                return Ok(Some(false));
            }
        };
        let flow = self.hub.main_flow;
        // what a range to this commit starts at
        let base_of = |commit: &str| target.as_ref().map_or_else(|| range_base(&self.root, &main_at(&self.root), commit, flow), |t| t.base.clone());
        let branch = pr.map_or_else(|| worktree::branch(&self.name).to_string(), |n| format!("refs/collab/pr/{n}"));
        let read_head = || target.as_ref().map(|t| t.head.clone()).or_else(|| git(&self.root, &["rev-parse", "--verify", "--quiet", &branch]));
        // done again on a done task: the branch changed after its
        // approval, and the reviewer sees only what changed since
        let mut since = None;
        // and the git command that shows its reviewer that change
        let mut changed: Option<Vec<String>> = None;
        // a rebase that changed none of the branch's own lines keeps
        // its approval once the check passes: no reviewer
        let mut same_lines = false;
        if !claim
            && let Some((status, ..)) = self.hub.write(|s| s.task(a.id)).map_err(db)?
            && status == "done"
        {
            if none {
                let _ = write!(b.text, "task {} is done: with no commit, nothing of it is left to merge", a.id);
                return Ok(Some(false));
            }
            let commit = read_head();
            // a PR's approval is its task's, not the member's branch's
            let approved = match pr {
                Some(_) => self.hub.done_at(a.id),
                None => self.hub.approved_at(&self.name),
            };
            if let (Some(approved), Some(commit)) = (approved, commit) {
                if approved == commit || patch_id(&self.root, &approved, flow).is_some_and(|p| Some(p) == patch_id(&self.root, &commit, flow)) {
                    let next = pr.map_or("call ready".into(), |n| format!("PR #{n} merges on GitHub"));
                    let _ = write!(b.text, "task {} is done and {branch} has not changed since its approval: {next}", a.id);
                    return Ok(Some(false));
                }
                let (before, now) = (base_of(&approved), base_of(&commit));
                // range-diff names a commit added on top, not its patch
                let ahead = git(&self.root, &["merge-base", "--is-ancestor", &approved, &commit]).is_some();
                since = Some(format!(
                    "approved at {}; only what changed since: git range-diff {before}..{} {now}..{}{}",
                    &approved[..approved.len().min(7)],
                    &approved[..approved.len().min(7)],
                    &commit[..commit.len().min(7)],
                    new_commits(&self.root, &format!("{before}..{approved}"), &format!("{now}..{commit}"), &|| self.hub.is_stopping())
                ));
                changed = Some(match ahead {
                    true => vec!["diff".into(), format!("{approved}..{commit}")],
                    false => vec!["range-diff".into(), format!("{before}..{approved}"), format!("{now}..{commit}")],
                });
                same_lines = own_lines(&self.root, &approved, flow).is_some_and(|l| Some(l) == own_lines(&self.root, &commit, flow));
            }
        }
        // done again in review: a fix, for the same reviewer, who
        // reads what changed since
        let mut keep = None;
        // done before with no commit: no commit to read the change since
        let prev = if claim { None } else { self.hub.done_at(a.id) };
        let was_none = !claim && prev.is_none() && self.hub.write(|s| s.no_commit(a.id)).map_err(db)?;
        if prev.is_some() || was_none {
            let mut held = Vec::new();
            self.hub.write(|s| s.held(&mut held)).map_err(db)?;
            if let Some(h) = held.into_iter().find(|h| h.id == a.id && h.review && h.owner == self.name) {
                match (&prev, none) {
                    (None, true) => since = Some("done before with no commit, and again with none".into()),
                    (Some(p), true) => since = Some(format!("done before at {}; now with no commit", &p[..p.len().min(7)])),
                    (None, false) => since = Some("done before with no commit; it has a commit now".into()),
                    (Some(prev), false) => {
                        let commit = read_head().unwrap_or_default();
                        let (p, c) = (&prev[..prev.len().min(7)], &commit[..commit.len().min(7)]);
                        if commit == *prev
                            && (self.hub.checking(a.id) || self.hub.write(|s| check_allows_review(s, &self.data, a.id, Some(prev), false)).map_err(db)?)
                        {
                            let _ = write!(b.text, "task {} is in review at {p} and {branch} has not changed since: its review goes on", a.id);
                            return Ok(Some(false));
                        }
                        since = Some(format!("done before at {p}; what changed since: git diff {p}..{c}"));
                        changed = Some(vec!["diff".into(), format!("{prev}..{commit}")]);
                    }
                }
                keep = h.reviewer;
            }
        }
        // done again after a send-back: who sent it back reviews the
        // fix, and reads only what changed since; the whole change
        // again was 22k tokens of a reviewer's context
        if !claim
            && keep.is_none()
            && changed.is_none()
            && (prev.is_some() || was_none)
            && let Some(back) = self.hub.write(|s| s.sent_back_by(a.id)).map_err(db)?
            && back.by != self.name
        {
            // a member no more in the group: another reviews the
            // whole change, told where the findings are
            let here = self.hub.members().contains(&back.by);
            let by = if here { String::new() } else { format!(" by @{}: read #{} for the findings", back.by, back.msg) };
            // the commit it sent back, not a failed check's since
            let prev = back.sha.or(prev);
            let commit = read_head();
            let read = match (&prev, commit) {
                // with no commit before or now, there is no change since to read
                _ if none => {
                    since = Some(format!("sent back{by}; it made no commit"));
                    None
                }
                (None, _) => {
                    since = Some(format!("sent back{by} when it made no commit; it has a commit now"));
                    None
                }
                (Some(_), None) => None,
                (Some(prev), Some(commit)) => {
                    let (p, c) = (&prev[..prev.len().min(7)], &commit[..commit.len().min(7)]);
                    // a rebase since: range-diff, as after an approval; the
                    // same commit, an answer to the findings: no code to read
                    Some(match git(&self.root, &["merge-base", "--is-ancestor", prev, &commit]) {
                        _ if commit == *prev => {
                            since = Some(format!("sent back at {p}{by}; its code has not changed since"));
                            vec!["diff".into(), format!("{prev}..{commit}")]
                        }
                        Some(_) => {
                            since = Some(format!("sent back at {p}{by}; what changed since: git diff {p}..{c}"));
                            vec!["diff".into(), format!("{prev}..{commit}")]
                        }
                        None => {
                            let (before, now) = (base_of(prev), base_of(&commit));
                            let ranges = [format!("{before}..{prev}"), format!("{now}..{commit}")];
                            let new = new_commits(&self.root, &ranges[0], &ranges[1], &|| self.hub.is_stopping());
                            since = Some(format!("sent back at {p}{by}; what changed since: git range-diff {before}..{p} {now}..{c}{new}"));
                            ["range-diff".into()].into_iter().chain(ranges).collect()
                        }
                    })
                }
            };
            if here {
                (changed, keep) = (read, Some(back.by));
            }
        }
        b.scratch.clear();
        let title = &mut b.scratch;
        let mut reviewer = None;
        // taken before the writer lock, which members() takes too
        let crew = (!claim).then(|| Crew::of(&self.hub));
        // no member to review it: the person does, if collab runs
        // the group for one; a check's pass alone approves nothing
        // then
        let person = self.hub.person();
        // Fix the commit before accepting the done. A check on a
        // no-commit delivery runs on the main checkout's commit.
        let head = if claim || none { None } else { read_head() };
        let is_quick = !claim && self.hub.read(|s| s.quick_kind(a.id)).map_err(db)? == Some(true);
        // what the person's rules ask for the changed paths, also before a
        // copy, a check or a review
        if let Some(c) = &head {
            let (needs, bad) = super::super::evidence::needs(&self.root, &self.data, &base_of(c), c, is_quick, &stopped);
            if stopped() {
                b.text.push_str("Done was stopped before it was accepted. Call done again.");
                return Ok(Some(false));
            }
            let met = evidence.meet(&self.hub, a.id, &self.name, shot.is_some(), c, note.unwrap_or_default(), &accept, needs, bad);
            if let Err(why) = met.map_err(db)? {
                return self.refuse_evidence(a.id, &why, b).map_err(db);
            }
        }
        let given = shot.as_ref().map(|(label, _)| (*label).to_owned());
        let shot = shot.map(|(label, from)| self.copy_delivery_shot(a.id, label, &from, &stopped)).transpose()?;
        let (quick, ordinary) = if is_quick {
            let diff = match &head {
                Some(c) => {
                    let range = format!("{}...{c}", base_of(c));
                    super::super::review::quick_change(&self.root, &range, &stopped).map(|diff| (diff, format!("git diff {range}")))
                }
                None => Err("collab cannot give the reviewer the whole diff as text".into()),
            };
            if stopped() {
                b.text.push_str("Done was stopped before it was accepted. Call done again.");
                return Ok(Some(false));
            }
            match diff {
                Ok(diff) => (Some(diff), None),
                Err(reason) => (None, Some(reason)),
            }
        } else {
            (None, None)
        };
        let check_at =
            if none && accept.lines().any(|l| l.starts_with("$ ")) { git(&self.root, &["rev-parse", "--verify", "--quiet", "HEAD"]) } else { head.clone() };
        #[cfg(test)]
        BEFORE_DONE_WRITE.with(|f| f.borrow().as_ref().map(|f| f()));
        let check_result = if claim {
            None
        } else {
            let Some(guard) = self.hub.lock_check_result(|| stop.is_some_and(|s| s.load(Ordering::Acquire))) else {
                b.text.push_str("Done was stopped before it was accepted. Call done again.");
                return Ok(Some(false));
            };
            Some(guard)
        };
        // Choose the command only now: the person can save it while Git runs.
        // Leave out what passed at this commit in the member's worktree. A
        // rebase that keeps its approval has only its check to look at it.
        let left_out = match &head {
            Some(c) if !same_lines => self.hub.read(|s| super::super::verify::left_out(s, a.id, c, &accept)).map_err(db)?,
            _ => Vec::new(),
        };
        let to_run: Vec<&str> = accept.lines().filter(|l| !left_out.iter().any(|done| done == l)).collect();
        let check = (!claim).then(|| Checks::new(&self.data, !none, to_run.join("\n"))).flatten();
        let carry = same_lines && check.is_some();
        let offer_check = head.is_some()
            && !matches!(&check, Some(Checks::Commands { project: Some(_), .. }))
            && matches!(project_check::inspect(&self.data), Ok(project_check::CheckFile::Empty | project_check::CheckFile::Missing));
        let record = match (&check, &check_at) {
            (Some(cmd), Some(c)) => Some((c.as_str(), cmd.record(carry)?)),
            (Some(_), None) => {
                b.text.push_str(if none {
                    "This task has check commands, but the main checkout has no commit to check. Make the first commit, then call done again."
                } else {
                    "This task has check commands, but its branch has no commit to check. Commit your changes, then call done again."
                });
                return Ok(Some(false));
            }
            _ => None,
        };
        // with no commit, the one its commands run at
        let sha = record.as_ref().map(|(sha, _)| *sha).or(head.as_deref());
        let tree = sha.and_then(|c| tree_of(&self.root, c));
        let mut delivery = None;
        #[cfg(test)]
        AFTER_CHECK_CHOICE.with(|f| f.borrow().as_ref().map(|f| f()));
        let context_trial = claim && self.managed && !self.acp && !self.codex && self.program.is_some() && task_context::enabled(&self.data, &self.name);
        let context_start = if context_trial && self.hub.read(|s| s.latest_claim(&self.name)).map_err(db)?.is_none() {
            let worktree = self.data.join("worktrees").join(&self.name);
            let cancelled = || self.hub.is_stopping() || stop.is_some_and(|s| s.load(Ordering::Acquire));
            let head = task_context::clean_head(&worktree, cancelled);
            if cancelled() {
                b.text.push_str("Claim stopped before the task was taken. Call claim again.");
                return Ok(Some(false));
            }
            let identities = |head| -> std::io::Result<_> { Ok((crate::platform::uuid()?, crate::platform::uuid()?, head)) };
            head.map(identities).transpose().map_err(|e| e.to_string())?
        } else {
            None
        };
        // Closed before the claim is written: with no gate, the member's next
        // calls would run in a turn that is to end, so the task starts as old.
        // The app opens the gate when this turn ends.
        let context_start = context_start.filter(|_| match task_gate::close(&self.data, &self.name, a.id) {
            Ok(()) => true,
            Err(e) => {
                crate::log!("collab: could not close @{}'s task gate: {e}", self.name);
                false
            }
        });
        let mut staged = false;
        let written = self
            .hub
            .write(|s| -> stoolap::Result<_> {
                if claim {
                    return if context_trial {
                        let fresh =
                            context_start.as_ref().map(|(session, message, head)| (store::task_context::StartIds { session, message }, Some(head.as_str())));
                        let (refused, start) = s.claim_with_task_context(a.id, &self.name, title, fresh)?;
                        staged = start;
                        Ok(Ok(refused))
                    } else {
                        s.claim(a.id, &self.name, title).map(Ok)
                    };
                }
                if !store::task_criteria(&s.accept(a.id)?).eq(store::task_criteria(&accept)) {
                    return Ok(Err("Acceptance criteria changed during `done`. Read the new criteria and call `done` again.".to_owned()));
                }
                // the check leaves these out, and the person's rules are met,
                // only for what the receipt shows
                let relied: Vec<&str> = left_out.iter().chain(&evidence.runs).map(String::as_str).collect();
                if let Some(c) = head.as_deref().filter(|_| !relied.is_empty()) {
                    let now = s.passed_lines(a.id, c, &relied.join("\n"), crate::rules::command_words)?;
                    if let Some(line) = relied.iter().find(|line| !now.iter().any(|l| l == *line)) {
                        return Ok(Err(format!("A new `collab verify` of `{line}` started during `done`. Wait for its result, then call `done` again.")));
                    }
                }
                // read again in the write that finishes it, so a
                // subtask added since is not left on the board
                if let Some(why) = open_parts(s, a.id)? {
                    return Ok(Err(why));
                }
                if keep.is_some() {
                    reviewer.clone_from(&keep);
                } else if !carry && let Some(crew) = &crew {
                    reviewer = pick_reviewer(s, crew, Role::Reviewer, &self.name, "")?.or(person);
                }
                let mut rows = check_receipt(check.as_ref(), none);
                rows.extend(evidence.receipt(s, a.id, &self.name, given.as_deref(), head.as_deref(), &accept)?);
                let receipt = store::ReceiptRows { sha, tree: tree.as_deref(), rows: &rows };
                let refused = s.done_delivery(
                    a.id,
                    &self.name,
                    note,
                    reviewer.as_deref(),
                    none,
                    head.as_deref(),
                    Some((record.as_ref().map(|(sha, commands)| (*sha, commands.as_str())), &receipt)),
                    pr,
                    target.as_ref(),
                    offer_check,
                    ordinary.is_some(),
                    title,
                )?;
                if refused.is_none() && record.is_some() {
                    delivery = s.delivery(a.id)?.map(|(number, _)| number);
                }
                Ok(Ok(refused))
            })
            .map_err(db);
        if context_start.is_some() && !staged {
            task_gate::open(&self.data, &self.name);
        }
        let refused = written??;
        #[cfg(test)]
        if !claim && refused.is_none() && CUT_AFTER_DONE_WRITE.with(|cut| cut.replace(false)) {
            return Err("Test cut after the task write".into());
        }
        let pending = if !claim && refused.is_none() {
            self.hub.receipt_changed(a.id);
            match (check_at, check) {
                (Some(c), Some(cmd)) => Some((PendingCheck::new(self.hub.clone(), a.id, c, self.name.clone(), delivery), cmd)),
                _ => {
                    self.hub.forget_check(a.id);
                    None
                }
            }
        } else {
            None
        };
        // kept with the review's opening, read by its approval,
        // which waits on check_result
        if !claim
            && refused.is_none()
            && let Some(c) = &head
        {
            self.hub.kept_done_at(a.id, c);
        }
        drop(check_result);
        match refused {
            None => {
                // the title was in the task and claim notices; done gives the note
                let title = std::mem::take(&mut b.scratch);
                let verb = if claim { "claimed" } else { "finished" };
                let _ = write!(b.scratch, "@{} {verb} task {}", self.name, a.id);
                if claim {
                    let _ = write!(b.scratch, ": {title}");
                }
                // the commit, said by collab: a note need not name it, nor name it wrong
                if let Some(c) = &head {
                    let _ = write!(b.scratch, " at {}", &c[..c.len().min(7)]);
                }
                if let Some(n) = pr {
                    let _ = write!(b.scratch, " as PR #{n}");
                }
                if let Some(n) = note {
                    let _ = write!(b.scratch, " ({n})");
                }
                // with a check, its pass wakes the reviewer, once
                let checked = pending.is_some() && !carry;
                let step = match (claim, checked || carry, &reviewer) {
                    (true, ..) if staged => Some(task_context::CLAIM_START),
                    (true, ..) => None,
                    (false, true, _) => Some("done.check"),
                    (false, false, Some(_)) => Some("done.review"),
                    (false, false, None) => Some("done.alone"),
                };
                let about = About { sha: head.clone(), whom: reviewer.clone(), ..About::of(&self.name, Some(a.id), step) };
                let mut branch_warning = None;
                if claim {
                    let tree = self.data.join("worktrees").join(&self.name);
                    match worktree::advance_member_branch(&self.root, &tree, &self.name, self.hub.main_flow, &stopped) {
                        Ok(Some((old, new))) if staged => {
                            if let Err(e) = self.hub.write(|s| s.advance_task_context_head(a.id, &self.name, &old, &new)) {
                                crate::log!("collab: could not update the starting HEAD of task {}: {e}", a.id);
                            }
                        }
                        Ok(_) => {}
                        Err(why) => branch_warning = Some(if stopped() { "stopped" } else { why }),
                    }
                    self.hub.notice_to(call.name, &b.scratch, None, about).map_err(db)?;
                    self.hub.await_effort(&self.name, a.id, self.program.as_ref(), stop);
                } else {
                    // The wake can run as soon as the notice is published.
                    // Keep its diff first, even when there is no check.
                    if let Some(r) = &reviewer {
                        let (diff, cmd) = quick
                            .or_else(|| {
                                let base = || head.as_deref().map(|head| vec!["diff".into(), format!("{}...{head}", base_of(head))]);
                                let args = changed.filter(|_| target.is_none() && head.is_some()).or_else(base)?;
                                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                                Some((change(&self.root, &args)?, format!("git {}", args.join(" "))))
                            })
                            // no diff to show: its wake still carries the receipt
                            .unwrap_or_default();
                        if let Some(sha) = &head
                            && target.is_none()
                        {
                            super::super::review::keep_review_delta(&self.hub, &self.root, a.id, r, sha, &cmd, &stopped);
                        }
                        self.hub.set_change(a.id, r, diff, cmd, !checked);
                    }
                    if let Some(r) = &reviewer {
                        if checked {
                            let _ = write!(b.scratch, "; @{r} reviews it once its check passes");
                        } else {
                            let _ = write!(b.scratch, "; {}", reviews(&self.hub, r, a.id));
                        }
                        if let Some(s) = &since
                            && target.is_none()
                        {
                            let _ = write!(b.scratch, " (it was {s})");
                        }
                        if none {
                            b.scratch.push_str("\nThis task made no commit: check its result, not a diff.");
                            // the branch's other work is its own tasks'
                            let ahead = own_commits(&|args: &[&str]| git(&self.root, args), &branch, self.hub.main_flow).unwrap_or_default();
                            let ahead: Vec<&str> = ahead.split_whitespace().collect();
                            if !ahead.is_empty() {
                                let _ = write!(b.scratch, "\n{branch} has {} commit(s) not merged: ", ahead.len());
                                super::super::review::push_commits(&mut b.scratch, &ahead);
                                b.scratch.push_str(". Its owner says they are not this task's. Send it back if one is.");
                            }
                        }
                        // what the reviewer checks it against
                        for c in store::task_criteria(&accept) {
                            let _ = write!(b.scratch, "\n- accept: {c}");
                        }
                        parts_review(&self.hub, &self.root, a.id, &mut b.scratch).map_err(db)?;
                    }
                    if carry {
                        b.scratch.push_str(CARRY_END);
                    } else if checked && reviewer.is_none() {
                        b.scratch.push_str(CHECK_END);
                    }
                    if let Some(to) = &shot {
                        let _ = write!(b.scratch, "\nshot: {}", to.display());
                    }
                    evidence.write_sources(&mut b.scratch);
                    if let Some(reason) = ordinary {
                        let text = format!("Task {} needs ordinary review: {reason}.", a.id);
                        self.hub.notice_to("task", &text, None, About::of(SYSTEM, Some(a.id), Some("task.quick.ordinary"))).map_err(db)?;
                    }
                    let wake = if checked { None } else { reviewer.as_deref() };
                    self.hub.notice_to("done", &b.scratch, wake, about).map_err(db)?;
                }
                // alone, a finished task is approved as it is, or
                // once its check passes
                if let Some(c) = head {
                    if pr.is_none() && reviewer.is_none() && !carry && pending.is_none() {
                        self.hub.set_approved(&self.name, &c).map_err(db)?;
                    }
                } else if none {
                    // done_as kept it with no done commit, as its review opened
                    self.hub.forget_done_at(a.id);
                    if reviewer.is_none() {
                        self.hub.forget_change(a.id);
                    }
                }
                if let Some((pending, cmd)) = pending {
                    pending.start(self.root.clone(), self.data.clone(), cmd, reviewer.clone(), carry);
                }
                // with no reviewer it is done now: it left the board
                if !claim && reviewer.is_none() {
                    super::super::task_waits::task_wait_closed(&self.hub, a.id).map_err(db)?;
                    parts_finished(&self.hub, &self.root, a.id).map_err(db)?;
                }
                let _ = write!(b.text, "{verb} task {}", a.id);
                if claim && self.hub.pr_main_flow() {
                    self.hub.pr_poll.wake(true);
                }
                // its directory for files it can make again, made now
                if claim
                    && let Ok(root) = crate::platform::scratch::root(&self.data)
                    && let Ok(dir) = crate::platform::scratch::task_dir(&root, &self.name, a.id)
                {
                    let _ = write!(b.text, "\nscratch: {}", dir.display());
                }
                if claim {
                    if let Some(why) = branch_warning {
                        let _ = write!(b.text, "\nMember branch fast-forward did not complete: {why}.");
                    }
                    super::super::builds::after_claim(&self.hub, &self.data, &self.name);
                    b.text.push_str(&self.verify_hint(a.id).map_err(db)?);
                    let follows = self.hub.read(|s| s.follows_line(a.id)).map_err(db)?;
                    if !follows.is_empty() {
                        let _ = write!(b.text, "\n{follows}");
                    }
                }
                // what the one who held it before left
                let handoff = if claim { self.hub.write(|s| s.handoff(a.id)).map_err(db)? } else { String::new() };
                if !handoff.is_empty() {
                    let _ = write!(b.text, "\n{handoff}");
                }
                if let Some(r) = &reviewer {
                    let _ = write!(b.text, "; @{r} reviews it, you hear back when it is done");
                }
                let mut held = Vec::new();
                self.hub.write(|s| s.held(&mut held)).map_err(db)?;
                overlap(&self.root, &self.data, &self.name, self.hub.main_flow, &self.hub.members(), &held, &stopped, &mut b.text);
                if staged {
                    b.text.push_str(task_context::END_TURN);
                }
                Ok(Some(true))
            }
            Some(Refusal::NoSuchTask) => {
                let _ = write!(b.text, "there is no task {}", a.id);
                Ok(Some(false))
            }
            Some(Refusal::Held { status, owner, why }) => {
                if claim && let Some(why) = self.hub.claim_wait_reason(a.id).map_err(db)? {
                    b.text.push_str(&why);
                    return Ok(Some(false));
                }
                let _ = write!(b.text, "task {} is {status}", a.id);
                if let Some(o) = owner {
                    let _ = write!(b.text, " by @{o}");
                }
                if let Some(w) = why {
                    let _ = write!(b.text, ": {w}");
                }
                Ok(Some(false))
            }
        }
    }
}
