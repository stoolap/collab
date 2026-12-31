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

//! Reviews of tasks and plans: who reviews, the verdict, and what a member
//! who left held.

use super::*;
use crate::runtime::hub::{MemberPlanVerdict, git_out_within, named_plan_task};
use crate::store::Part;

/// Reopens the tasks `gone` held, wakes one member to take them, and
/// gives its reviews to others: it left the group. `left` starts the
/// notice, e.g. "@x left".
pub fn give_back(hub: &Hub, gone: &str, left: &str) {
    let mut ids = Vec::new();
    let mut body = left.to_owned();
    match hub.write(|s| s.release(gone, &mut ids)) {
        Ok(()) if !ids.is_empty() => {
            body.push_str("; reopened task");
            for (i, id) in ids.iter().enumerate() {
                let _ = write!(body, "{}{id}", if i == 0 { " " } else { ", " });
            }
        }
        Ok(()) => {}
        Err(e) => crate::log!("collab: releasing @{gone}'s tasks: {e}"),
    }
    let to = if ids.is_empty() { None } else { back_taker(hub, gone, &mut body) };
    let _ = hub.notice_to("leave", &body, to.as_deref(), About { whom: to.clone(), ..About::default() });
    if let Err(e) = hand_over_reviews(hub, gone).map(drop) {
        crate::log!("collab: handing over @{gone}'s reviews: {e}");
    }
}

/// The members a reviewer is picked from, taken before the writer lock,
/// which `Hub::members` takes too.
pub(crate) struct Crew {
    pub(crate) names: Vec<String>,
    pub(crate) warm: Vec<String>,
    pub(crate) plan: Vec<String>,
    pub(crate) roles: Vec<(String, Role)>,
}

impl Crew {
    /// A member signed out is none of them.
    pub(super) fn of(hub: &Hub) -> Crew {
        let mut names = hub.members();
        let out = hub.signed_out();
        names.retain(|n| !out.contains(n));
        Crew { names, warm: hub.warm(), plan: hub.on_plan(), roles: hub.roles() }
    }
}

/// The member that does a `job` for `owner` (reviews its task, a plan, or
/// takes what it gave back): a member (started or not), other than the
/// owner and `not`. Those with the job's role first; with none of them,
/// those with no role kept from it: a writer and an advisor review code
/// only when no one else can, an advisor takes a task only then. Among
/// them the one with the least in hand (tasks it works on or reviews);
/// among equals one in `plan`, whose turns cost no API dollars,
/// then one in `warm`, whose prompt cache it need not write again,
/// then by name. None when there is no one.
pub(crate) fn pick_reviewer(s: &Session, crew: &Crew, job: Role, owner: &str, not: &str) -> stoolap::Result<Option<String>> {
    let mut names = crew.names.clone();
    names.retain(|n| n != owner && n != not);
    let kept: &[Role] = match job {
        Role::Reviewer => &[Role::Writer, Role::Advisor],
        Role::Writer => &[Role::Advisor],
        Role::Advisor => &[],
    };
    let role = |n: &String| hub::role_of(&crew.roles, n);
    if names.iter().any(|n| role(n) == Some(job)) {
        names.retain(|n| role(n) == Some(job));
    } else if names.iter().any(|n| role(n).is_none_or(|r| !kept.contains(&r))) {
        names.retain(|n| role(n).is_none_or(|r| !kept.contains(&r)));
    }
    if names.len() < 2 {
        return Ok(names.pop());
    }
    names.sort();
    let mut load = vec![0; names.len()];
    s.load(&names, &mut load)?;
    let key = |i: usize| (load[i], !crew.plan.contains(&names[i]), !crew.warm.contains(&names[i]));
    let best = (0..names.len()).min_by_key(|&i| key(i)).expect("two or more");
    Ok(Some(names.swap_remove(best)))
}

/// What `reviewer`, woken to review task `id`, is told to do: a member
/// calls review; the person, who reviews when no member can, answers on the done notice or with /review.
pub(super) fn reviews(hub: &Hub, reviewer: &str, id: i64) -> String {
    match hub.person().as_deref() == Some(reviewer) {
        true => format!(
            "@{reviewer} reviews it, as no other member can: Diff shows the change. Approve, then press Enter; a note is optional. Send back needs a reason."
        ),
        false => format!("@{reviewer} reviews it: look at the change, then call review with task {id} to approve it or send it back"),
    }
}

/// Collect the path list during `done`, not while the app sends a wake.
pub(super) fn keep_review_delta(hub: &Hub, root: &Path, id: i64, reviewer: &str, sha: &str, command: &str, stop: &dyn Fn() -> bool) {
    let save = || -> stoolap::Result<()> {
        let Some(base) = hub.read(|s| s.review_base(id, reviewer))? else { return Ok(()) };
        let Some(before) = base.sha.filter(|c| c != sha) else { return Ok(()) };
        let limit = Duration::from_secs(2);
        // A tree diff across a rebase can list main's unrelated paths. Keep the
        // range-diff command, and list paths only for a confirmed linear update.
        if command.starts_with("git range-diff ") || hub::git_out_within(root, &["merge-base", "--is-ancestor", &before, sha], limit, stop).is_none() {
            let command = if command.starts_with("git range-diff ") { command.to_owned() } else { format!("git range-diff {before}...{sha}") };
            return hub.write(|s| s.keep_review_delta(id, base.delivery, sha, &command, ""));
        }
        let range = format!("{before}..{sha}");
        let command = if command.is_empty() || command.starts_with("git diff ") {
            let args = ["log", "--format=%h", "--no-walk=unsorted", &before, sha, "--"];
            let abbreviations = hub::git_out_within(root, &args, limit, stop);
            let mut names = abbreviations.as_deref().unwrap_or_default().lines();
            match (names.next(), names.next()) {
                (Some(a), Some(b)) => format!("git diff {a}..{b}"),
                _ => format!("git diff {range}"),
            }
        } else {
            command.to_owned()
        };
        let args = ["diff", "--name-only", "--no-ext-diff", &range, "--"];
        let text = match hub::git_text_within(root, &args, 256 * 1024, limit, stop) {
            Some(paths) => {
                let mut text = String::new();
                for file in paths.lines().take(20) {
                    let _ = writeln!(text, "- File: {file}");
                }
                let rest = paths.lines().count().saturating_sub(20);
                if rest > 0 {
                    let _ = writeln!(text, "- {rest} more paths.");
                }
                text
            }
            None => "- Paths unavailable. Run the git command above.\n".to_owned(),
        };
        hub.write(|s| s.keep_review_delta(id, base.delivery, sha, &command, &text))
    };
    if let Err(e) = save() {
        crate::log!("collab: could not keep the path list of task {id}: {e}");
    }
}

/// The member woken to take an open task that `from` put on the board: a
/// writer first, as `pick_reviewer` chooses. With `writer`, only a member
/// with the writer role. None when there is no one.
pub(crate) fn taker(hub: &Hub, from: &str, writer: bool) -> Option<String> {
    let crew = Crew::of(hub);
    let to = hub.write(|s| pick_reviewer(s, &crew, Role::Writer, from, "")).ok().flatten()?;
    (!writer || hub::role_of(&crew.roles, &to) == Some(Role::Writer)).then_some(to)
}

/// [`taker`] of what `gone` gave back, with its line on `body`.
pub(super) fn back_taker(hub: &Hub, gone: &str, body: &mut String) -> Option<String> {
    let to = taker(hub, gone, false)?;
    let _ = write!(body, "\n@{to}: it is back on the board; claim it if you can take it.");
    Some(to)
}

pub(super) fn back_advisor(hub: &Hub, from: &str) -> Option<String> {
    let crew = Crew::of(hub);
    let to = hub.write(|s| pick_reviewer(s, &crew, Role::Advisor, from, "")).ok().flatten()?;
    (hub::role_of(&crew.roles, &to) == Some(Role::Advisor)).then_some(to)
}

/// Gives the reviews `gone` was to do to other members, and wakes them: it
/// left the group, or is not a member any more. Returns the tasks moved.
pub fn hand_over_reviews(hub: &Hub, gone: &str) -> stoolap::Result<Vec<i64>> {
    let (crew, person) = (Crew::of(hub), hub.person());
    let mut moved = Vec::new();
    hub.write(|s| -> stoolap::Result<()> {
        let mut tasks = Vec::new();
        s.reviews_of(gone, &mut tasks)?;
        for (id, owner, done) in tasks {
            let to = pick_reviewer(s, &crew, Role::Reviewer, &owner, gone)?.or_else(|| person.clone());
            // the person reviews when no member can, and keeps it then
            if to.as_deref() == Some(gone) {
                continue;
            }
            s.set_reviewer(id, to.as_deref())?;
            // a fix after a send-back: the new reviewer is told where the
            // findings are and what changed since
            let since = match s.sent_back_by(id)? {
                Some(back) if Some(&back.by) != to.as_ref() => match (back.sha, done) {
                    (Some(p), Some(c)) => {
                        let (p, c) = (&p[..p.len().min(7)], &c[..c.len().min(7)]);
                        format!(" (it was sent back at {p} by @{}: read #{} for the findings; what changed since: git diff {p}..{c})", back.by, back.msg)
                    }
                    _ => format!(" (it was sent back by @{}: read #{} for the findings)", back.by, back.msg),
                },
                _ => String::new(),
            };
            moved.push((id, owner, to, since));
        }
        Ok(())
    })?;
    let ids = moved.iter().map(|(id, ..)| *id).collect();
    for (id, owner, to, since) in moved {
        if let Some(r) = to.as_deref().filter(|_| !hub.checking(id)) {
            hub.forget_change(id);
            hub.change_due(id, r);
        }
        let body = match &to {
            // at the end, as on a done: read takes " by @owner (…)" for a title
            Some(r) => format!("@{gone} cannot review task {id} by @{owner}; {}{since}", reviews(hub, r, id)),
            None => format!("@{gone} cannot review task {id} by @{owner}; no one else is here: any member may review it{since}"),
        };
        hub.notice_to("review", &body, to.as_deref(), About { whom: to.clone(), ..About::of(gone, Some(id), Some("review.hand")) })?;
    }
    Ok(ids)
}

/// The patch id of what `commit` changes since it left the main checkout's
/// branch: the same for a branch and its rebase without conflicts, not for
/// one that changes only whitespace (--stable strips it, so an indent added
/// after the approval would merge unreviewed). None when it changes nothing.
pub(super) fn patch_id(dir: &Path, commit: &str) -> Option<String> {
    use std::process::{Command, Stdio};
    let base = fork_point(&|args: &[&str]| git(dir, args), commit)?.at;
    let mut diff = Command::new("git").arg("-C").arg(dir).args(["diff", &base, commit]).stdout(Stdio::piped()).spawn().ok()?;
    let ids = Command::new("git").arg("-C").arg(dir).args(["patch-id", "--verbatim"]).stdin(diff.stdout.take()?).output().ok()?;
    diff.wait().ok()?;
    let out = String::from_utf8_lossy(&ids.stdout);
    out.split_whitespace().next().map(str::to_owned)
}

#[cfg(test)]
thread_local! {
    /// Runs in review once it has let check_result go: a test's later done.
    pub(super) static AFTER_WRITE: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

/// `reviewer`'s review of task `id` (a member's `review` tool, or the
/// person's /review): approves it or sends it back with `note`, the
/// `findings` that must change before a merge, what it `checked` (looked at,
/// ran: so the user's own look need not do it again) and the `nits` that
/// need not change, keeps the commit approved for the owner's ready, and tells
/// the group, waking the owner. An approved branch main moved past is
/// rebased by collab when that is clean (`data` holds the project's check).
/// `out` says what was done or why not; false when refused.
#[allow(clippy::too_many_arguments)]
pub fn review(
    hub: &Arc<Hub>,
    root: &Path,
    data: &Path,
    reviewer: &str,
    id: i64,
    approve: bool,
    note: &str,
    findings: &[&str],
    checked: &[&str],
    nits: &[&str],
    stop: Option<&AtomicBool>,
    out: &mut String,
) -> stoolap::Result<bool> {
    review_delivery(hub, root, data, reviewer, id, approve, note, findings, checked, nits, stop, None, out)
}

/// The person's draft may have stayed open while a different commit arrived.
#[allow(clippy::too_many_arguments)]
pub(crate) fn review_user(
    hub: &Arc<Hub>,
    root: &Path,
    data: &Path,
    reviewer: &str,
    id: i64,
    approve: bool,
    note: &str,
    findings: &[&str],
    nits: &[&str],
    expected: Option<&str>,
    out: &mut String,
) -> stoolap::Result<bool> {
    review_delivery(hub, root, data, reviewer, id, approve, note, findings, &[], nits, None, Some(expected), out)
}

#[allow(clippy::too_many_arguments)]
fn review_delivery(
    hub: &Arc<Hub>,
    root: &Path,
    data: &Path,
    reviewer: &str,
    id: i64,
    approve: bool,
    note: &str,
    findings: &[&str],
    checked: &[&str],
    nits: &[&str],
    stop: Option<&AtomicBool>,
    expected: Option<Option<&str>>,
    out: &mut String,
) -> stoolap::Result<bool> {
    // a check that has ended gives its result under check_result: an
    // user decision waits for it, or for `stop`, the member's /stop. A
    // check's own send-back already holds it.
    let result = if approve || reviewer != SYSTEM {
        let stopped = || stop.is_some_and(|s| s.load(Ordering::Acquire));
        let Some(guard) = hub.lock_check_result(stopped) else {
            out.push_str(match stopped() {
                true => "Review was stopped before it was accepted. Call review again.",
                false => "Collab is stopping. Call review again after it starts.",
            });
            return Ok(false);
        };
        Some(guard)
    } else {
        None
    };
    if approve && hub.checking(id) {
        let _ = write!(out, "Task {id}'s check is still running for this delivery. Wait for its result.");
        return Ok(false);
    }
    let delivered = hub.done_at(id);
    if expected.is_some_and(|expected| expected != delivered.as_deref()) {
        let _ = write!(out, "Task {id}'s delivery changed. Open the review again before sending a verdict.");
        return Ok(false);
    }
    let task = hub.write(|s| -> stoolap::Result<_> {
        let Some((status, owner, title, _)) = s.task(id)? else { return Ok(Err(format!("there is no task {id}"))) };
        let owner = owner.unwrap_or_default();
        if status != "review" {
            return Ok(Err(format!("task {id} is {status}, not in review")));
        }
        if owner == reviewer {
            return Ok(Err(format!("task {id} is yours: another member reviews it")));
        }
        // a finding written "$ cmd" is its repro: the task's check runs it
        // from the owner's next done on, so a fix that does not fix it
        // comes back with its output
        let review_base = (!approve && reviewer != SYSTEM).then(|| s.accept(id)).transpose()?;
        if review_base.is_some() {
            for f in findings.iter().filter(|f| f.starts_with("$ ")) {
                s.add_accept(id, f)?;
            }
        }
        // Do not approve work whose criteria cannot be read.
        let none = s.no_commit(id)?;
        let pr = s.pr(id)?;
        if approve && hub.pr_main_flow() && !none && pr.is_none() {
            return Ok(Err(PR_MAIN_FLOW.into()));
        }
        if approve && !check_allows_review(s, data, id, delivered.as_deref(), none)? {
            return Ok(Err(format!("Task {id}'s check has not passed for this delivery. Call done again to run it.")));
        }
        if let Some(criteria) = review_base {
            s.send_back(id, note, reviewer, delivered.as_deref(), &criteria)?;
        } else {
            s.review(id, approve, note)?;
        }
        Ok(Ok((owner, title, pr, none)))
    })?;
    // what was done is what may be merged: read under check_result, which a
    // later done takes before it moves done_at. A commit added after done
    // waits for its own review; a task with no done commit approves none
    let done = task.as_ref().ok().filter(|t| !t.3).and_then(|_| hub.done_at(id));
    drop(result);
    #[cfg(test)]
    AFTER_WRITE.with(|f| f.borrow().as_ref().map(|f| f()));
    let (owner, title, pr, none) = match task {
        Ok(t) => t,
        Err(why) => {
            out.push_str(&why);
            return Ok(false);
        }
    };
    // An approval of an earlier task keeps a later approved commit that has
    // its change, as it was or rebased: git cherry marks none of its commits
    // "+", not in the later one. With no commit, nothing of it merges and the
    // branch keeps its approval
    // a pull request merges on GitHub: the owner's branch keeps its approval
    let merges = pr.is_none() && !none;
    if approve
        && merges
        && let Some(c) = done.clone()
    {
        // after a move, the old stack below it is not its change
        let moved = fork_point(&|args: &[&str]| git(root, args), &c).filter(|fork| fork.moved);
        let has = |p: &str| {
            let args = ["cherry", p, &c].into_iter().chain(moved.as_ref().map(|fork| fork.at.as_str()));
            git(root, &args.collect::<Vec<_>>())
        };
        let later = hub.approved_at(&owner).filter(|p| *p != c && has(p).is_some_and(|out| !out.lines().any(|l| l.starts_with('+'))));
        if later.is_none() {
            hub.set_approved(&owner, &c)?;
        }
    }
    // an approved branch that fast-forwards the main one merges now: its
    // owner need not rebase and call ready
    let mut merged = approve && merges && Conn::ready_for(hub, root, &owner, &mut String::new(), &mut String::new())?;
    // one main moved past: collab rebases it itself when that is clean, and
    // it merges as it is, or once its check passes on the rebase
    let carried = if approve && merges && !merged {
        carry_approved(hub, root, data, &owner, id, &|| hub.is_stopping() || stop.is_some_and(|s| s.load(Ordering::Acquire)))?
    } else {
        None
    };
    merged |= carried.as_ref().is_some_and(|c| c.ready);
    let checks = carried.as_ref().is_some_and(|c| c.checks);
    // reviewed: a change its reviewer was not woken for is not read now
    hub.forget_change(id);
    let verb = if approve { "approved" } else { "sent back" };
    let mut text = format!("@{reviewer} {verb} task {id} by @{owner} ({title})");
    if let Some(c) = done.as_deref().filter(|_| approve) {
        let _ = write!(text, " at {}", &c[..c.len().min(7)]);
    }
    if !note.is_empty() {
        let _ = write!(text, ": {note}");
    }
    for f in findings {
        let _ = write!(text, "\n- {f}");
        if !approve && reviewer != SYSTEM && f.starts_with("$ ") {
            text.push_str(" (its repro: collab's check runs it on your next done)");
        }
    }
    for c in checked {
        let _ = write!(text, "\n- checked: {c}");
    }
    for n in nits {
        let _ = write!(text, "\n- nit: {n}");
    }
    if let Some(Carry { commit: c, .. }) = &carried {
        let branch = worktree::branch(&owner);
        let _ = write!(text, "\ncollab rebased {branch} on the main branch at {}, with no conflict and its own lines as approved.", &c[..c.len().min(7)]);
    }
    match pr {
        Some(n) if approve => {
            let _ = write!(text, "{}{n}{}", store::PR_APPROVAL_START, store::PR_APPROVAL_END);
        }
        _ if approve && none => text.push_str(NO_COMMIT_END),
        _ if checks => text.push_str(REBASED_END),
        _ if merged => text.push_str(MERGED_END),
        _ => text.push_str(if approve { APPROVED_END } else { SENT_BACK_END }),
    }
    hub.notice_to(
        "review",
        &text,
        Some(&owner),
        About { sha: done, whom: Some(owner.clone()), ..About::of(reviewer, Some(id), Some(if approve { "review.approve" } else { "review.back" })) },
    )?;
    let _ = write!(out, "{verb} task {id}");
    if approve {
        super::task_waits::task_wait_closed(hub, id)?;
        parts_finished(hub, root, id)?;
    }
    Ok(true)
}

/// An approved branch that collab rebased.
pub(super) struct Carry {
    /// Its commit now.
    pub commit: String,
    /// The task's check runs on it, and its pass marks it ready.
    pub checks: bool,
    /// It is marked ready.
    pub ready: bool,
}

/// Rebases `owner`'s approved branch, of task `id`, on the main checkout's
/// branch (`rebase_approved`), and starts what its merge needs then. None:
/// it is left to its owner.
pub(super) fn carry_approved(hub: &Arc<Hub>, root: &Path, data: &Path, owner: &str, id: i64, stop: &dyn Fn() -> bool) -> stoolap::Result<Option<Carry>> {
    let Some(commit) = rebase_approved(hub, root, data, owner, stop) else { return Ok(None) };
    let Some(mut cmd) = task_checks(hub, data, id, true) else {
        hub.set_done_at(id, &commit)?;
        hub.set_approved(owner, &commit)?;
        let ready = Conn::ready_for(hub, root, owner, &mut String::new(), &mut String::new())?;
        return Ok(Some(Carry { commit, checks: false, ready }));
    };
    let record = cmd
        .record(true)
        .or_else(|why| {
            cmd = Checks::Unreadable(why);
            cmd.record(true)
        })
        .map_err(stoolap::Error::internal)?;
    let number = arm_check(hub, root, id, &commit, &cmd, &record, true)?;
    hub.kept_done_at(id, &commit);
    PendingCheck::new(hub.clone(), id, commit.clone(), owner.to_owned(), Some(number)).start(Arc::from(root), Arc::from(data), cmd, None, true);
    Ok(Some(Carry { commit, checks: true, ready: false }))
}

/// Task `part` left the board: when it was the last of its task's parts,
/// collab tells the person what they came to and wakes whoever holds that
/// task to say what is left, so a finished plan waits on no one unseen.
pub(crate) fn parts_finished(hub: &Hub, root: &Path, part: i64) -> stoolap::Result<()> {
    let found = hub.write(|s| -> stoolap::Result<_> {
        let Some((.., Some(task))) = s.task(part)? else { return Ok(None) };
        let Some((status, owner, title, _)) = s.task(task)? else { return Ok(None) };
        let mut left = Vec::new();
        s.parts(task, &mut left)?;
        if !left.is_empty() || !matches!(status.as_str(), "open" | "claimed") {
            return Ok(None);
        }
        // `parts` was empty: every part is off the board
        let mut parts = Vec::new();
        s.all_parts(task, &mut parts)?;
        let holder = match owner {
            Some(o) => o,
            None => s.author(task)?,
        };
        Ok(Some((task, title, holder, parts)))
    })?;
    let Some((task, title, holder, parts)) = found else { return Ok(()) };
    let person = hub.person();
    let mut text = String::new();
    if let Some(p) = &person {
        let _ = write!(text, "@{p} ");
    }
    let _ = write!(text, "task {task} ({title}) has all its parts finished:");
    for p in &parts {
        let _ = write!(text, "\n- {} {}: {}", p.id, part_status(hub, root, p, true), p.title);
    }
    // This compares local refs. It says nothing about permission to push.
    if let Some((up, n)) =
        git(root, &["rev-parse", "--abbrev-ref", "@{upstream}"]).zip(git(root, &["rev-list", "--count", "@{upstream}..HEAD"])).filter(|(_, n)| n != "0")
    {
        let base = git(root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
        let _ = write!(text, "\n{base} is {n} commit{} ahead of {up}.", if n == "1" { "" } else { "s" });
    }
    // the person's own task: they read this; a member's: it answers here
    let wake = Some(holder.as_str()).filter(|h| !h.is_empty() && person.as_deref() != Some(h));
    if let Some(h) = wake {
        let _ = write!(
            text,
            "\n@{h}: If you have not told the user what is left, use post with reply_to to tell them. Call done {task} or add a part. Put new findings in separate tasks."
        );
    }
    hub.notice_to("task", &text, wake, About { whom: wake.map(str::to_owned), ..About::of(SYSTEM, Some(task), Some("parts.done")) })?;
    Ok(())
}

/// A part's status. A completion notice also says which merges are known to
/// be pending or already in main.
fn part_status<'a>(hub: &Hub, root: &Path, p: &'a Part, completion: bool) -> &'a str {
    match p.status.as_str() {
        "done" if p.no_commit => "done, no commit",
        "done" => {
            let Some(c) = hub.done_at(p.id) else { return "done" };
            let pending = completion && (hub.commit_is_ready(&c) || hub.checking(p.id));
            match on_main(hub, root, &c, Asked::Change, HINT_GIT_TIME, &|| hub.is_stopping()) {
                Some(true) if completion => "done, merged into the main checkout",
                Some(false) if pending => "done, merge pending",
                Some(false) => "done, not merged yet",
                _ => "done",
            }
        }
        "review" => "in review",
        s => s,
    }
}

/// For the review of task `task`, each part: its status, its done or drop
/// note, its approval's checked lines as they are, and the criteria no
/// review covered. collab marks no criterion verified: a checked line need
/// not match one. Nothing for a task with no parts.
pub(super) fn parts_review(hub: &Hub, root: &Path, task: i64, out: &mut String) -> stoolap::Result<()> {
    let mut parts = Vec::new();
    hub.read(|s| s.all_parts(task, &mut parts))?;
    if parts.is_empty() {
        return Ok(());
    }
    let start = out.len();
    out.push_str("\nParts (what their reviews say; the verdict on this task is yours):");
    // room for the line that names the parts left out: at most all of them,
    // from the last id, the longest
    let more_line = |n: usize, id: i64| format!("\n- {n} more parts: query SELECT id, status, note FROM tasks WHERE parent = {task} AND id >= {id}");
    let room = more_line(parts.len(), parts[parts.len() - 1].id).len();
    let mut block = String::new();
    for (i, p) in parts.iter().enumerate() {
        let (done, approval) = hub.read(|s| -> stoolap::Result<_> {
            let approval = if p.status == "done" { s.approval(p.id)? } else { String::new() };
            Ok((s.done_notice(p.id)?, approval))
        })?;
        block.clear();
        let (note, whole) = match p.status.as_str() {
            "dropped" => (Some(p.note.as_str()), format!("SELECT note FROM tasks WHERE id = {}", p.id)),
            _ => (
                done.as_ref().and_then(|(body, whom)| done_note(body, whom.as_deref())),
                format!("SELECT body FROM messages WHERE task = {} AND kind = 'done' ORDER BY id DESC LIMIT 1", p.id),
            ),
        };
        let mut lines = Vec::new();
        if let Some(n) = note.filter(|n| !n.is_empty()) {
            // its lines are data: indented under it, the indent counted
            let (mut cut, mut size) = (0, 0);
            for (at, c) in n.char_indices() {
                size += if c == '\n' { INDENT.len() } else { c.len_utf8() };
                if size > NOTE_BYTES {
                    break;
                }
                cut = at + c.len_utf8();
            }
            let mut line = format!("  note: {}", n[..cut].replace('\n', INDENT));
            if cut < n.len() {
                let _ = write!(line, "…\n  … the whole note: query {whole}");
            }
            lines.push(line);
        }
        let checked: Vec<&str> = approval.lines().filter_map(|l| l.strip_prefix("- checked: ")).collect();
        // the rest, as `query` reads it
        let more = if checked.is_empty() {
            for c in store::task_criteria(&p.accept) {
                lines.push(format!("  not reviewed: {c}"));
            }
            format!("SELECT accept FROM tasks WHERE id = {}", p.id)
        } else {
            for c in checked {
                lines.push(format!("  checked: {c}"));
            }
            format!("SELECT body FROM messages WHERE task = {} AND step = 'review.approve' ORDER BY id DESC LIMIT 1", p.id)
        };
        let rest = format!("\n  … the rest: query {more}");
        // a title past its share is cut, leaving room for one line and the rest
        let head = format!("\n- task {} {}: ", p.id, part_status(hub, root, p, false));
        let title = &p.title[..p.title.floor_char_boundary(HEAD_BYTES.saturating_sub(head.len()))];
        block.push_str(&head);
        block.push_str(title);
        if title.len() < p.title.len() {
            block.push('…');
        }
        // all lines when they fit; else cut at a line, with room for the rest:
        // a line cut half way can say what it did not
        let all = block.len() + lines.iter().map(|l| 1 + l.len()).sum::<usize>();
        let share = if all <= PART_BYTES { PART_BYTES } else { PART_BYTES - rest.len() };
        for l in &lines {
            if block.len() + 1 + l.len() > share {
                block.push_str(&rest);
                break;
            }
            block.push('\n');
            block.push_str(l);
        }
        // the last part needs no room for the line after it
        let after = if i + 1 < parts.len() { room } else { 0 };
        if out.len() - start + block.len() + after > PARTS_BYTES {
            out.push_str(&more_line(parts.len() - i, p.id));
            break;
        }
        out.push_str(&block);
    }
    Ok(())
}

/// The note of a done notice, "@ann finished task 12 at 1a2b3c4 (note);
/// @bob reviews it…", when it has one, all its lines; `whom` is the
/// reviewer it woke.
pub(crate) fn done_note<'a>(body: &'a str, whom: Option<&str>) -> Option<&'a str> {
    // what comes before the note has no " (": no title, a commit, a PR number
    let (head, rest) = body.split_once(" (")?;
    if head.contains('\n') {
        return None;
    }
    match whom {
        // the last: the note may say it too
        Some(r) => Some(&rest[..rest.rfind(&format!("); @{r} reviews it"))?]),
        // after it, only collab's words: its lines, then the end of its line
        None => {
            let mut rest = rest;
            while let Some((before, last)) = rest.rsplit_once('\n')
                && (last.starts_with("shot: ") || last.starts_with("Evidence: "))
            {
                rest = before;
            }
            let rest = [CARRY_END, CHECK_END].iter().find_map(|e| rest.strip_suffix(e)).unwrap_or(rest);
            rest.strip_suffix(')')
        }
    }
}

/// What a done notice with no reviewer says after its note: its approval
/// carries over a rebase, or comes once its check passes.
pub(super) const CARRY_END: &str =
    "; its rebase changed none of its own lines since its approval: collab runs its check, and the approval carries over once that passes";
pub(super) const CHECK_END: &str = "; collab runs its check, and approves it once that passes";

/// The most of a part's done or drop note the review of its task shows,
/// its indents counted.
const NOTE_BYTES: usize = 300;
const INDENT: &str = "\n    ";
/// The most of a part's first line, its title cut to fit: with its note
/// and the line that names the rest, it stays within `PART_BYTES`.
const HEAD_BYTES: usize = 384;
/// The most of one part, and of all the parts, the review of a task shows.
const PART_BYTES: usize = 1024;
const PARTS_BYTES: usize = 6 * 1024;

/// A plan from plan mode. A member reviews it first, with preference for
/// an advisor. Without the user's delegation the user makes the decision.
pub fn plan(hub: &Hub, author: &str, plan: &str) -> stoolap::Result<String> {
    let crew = Crew::of(hub);
    let named = named_plan_task(plan);
    let (reviewer, scope, delegated) = hub.read(|s| -> stoolap::Result<_> {
        let reviewer = pick_reviewer(s, &crew, Role::Advisor, author, "")?;
        let scope = match (named, &reviewer) {
            (Some(task), Some(_)) => s.plan_scope(task, author)?,
            _ => None,
        };
        let delegated = scope.is_some() || !s.plan_delegations()?.is_empty();
        Ok((reviewer, scope, delegated))
    })?;
    let step = if reviewer.is_some() { "plan.review" } else { "plan.user" };
    let about = About { task: scope.as_ref().map(|s| s.root), step: Some(step.into()), whom: reviewer.clone(), ..About::default() };
    let id = hub.post_about(author, "plan", plan, &about)?;
    if let (Some(task), Some(scope), Some(r)) = (named, scope, reviewer.as_deref()) {
        let root = scope.root;
        let title: String = scope.title.lines().next().unwrap_or_default().chars().take(100).collect();
        let mut body = if task == root {
            format!("@{author}'s plan #{id} names task {root} ({title:?}).")
        } else {
            format!("@{author}'s plan #{id} names task {task} under task {root} ({title:?}).")
        };
        let _ = write!(body, " The user delegated plan approval for task {root}: your approval takes @{author} out of plan mode.");
        if let Some(by) = scope.added_late_by {
            let _ = write!(body, " @{by} added task {task} after the delegation.");
        }
        let _ = write!(
            body,
            " Set user true if the plan goes beyond task {root}, sends anything outside this machine or cannot be undone. Use review with id {id} and plan true."
        );
        hub.notice_to("review", &body, Some(r), About { whom: Some(r.to_owned()), ..About::of(author, Some(root), None) })?;
        return Ok(format!(
            "Collab posted plan #{id}. @{r} reviews it under task {root}. Stay in plan mode until the verdict. Submit a new plan if it comes back."
        ));
    }
    let has_reviewer = reviewer.is_some();
    let mut answer = match reviewer {
        Some(r) => {
            let body = format!(
                "@{author}'s plan #{id}: @{r} reviews it; read it, then call review with id {id} and plan true to approve it for the user or send it back"
            );
            hub.notice_to("review", &body, Some(&r), About { whom: Some(r.clone()), ..About::of(author, None, None) })?;
            format!(
                "collab posted your plan as #{id}: @{r} reviews it, then the user approves it. Stay in plan mode and end your turn; \
                 you are woken with each verdict. If the plan comes back, submit the revised plan."
            )
        }
        None => {
            let body = format!("@{author}'s plan #{id} waits for the user's approval; its author stays in plan mode until then.");
            hub.notice_to("review", &body, None, About { step: Some(PLAN_WAITS.into()), ..About::of(author, None, None) })?;
            format!("collab posted your plan as #{id}: the user approves it. Stay in plan mode and end your turn; you are woken with the verdict.")
        }
    };
    if delegated {
        answer.push('\n');
        answer.push_str(if !has_reviewer {
            "No other member can review this plan. The user must approve it."
        } else if named.is_some() || plan.starts_with("Task:") {
            "Collab could not verify the task named on the first line. The user must approve this plan."
        } else {
            "Add Task: N on the first line to name the task you hold. The user must approve this plan."
        });
    }
    Ok(answer)
}

/// The step of collab's notice that plan #N (the first "plan #N" in it) now
/// waits for the person: the TUI puts the plan itself in their My
/// messages, so no member posts them a second message for it.
pub const PLAN_WAITS: &str = "plan.user";

/// Why a member in plan mode cannot run `task`, `ready` or `restart`, after
/// the tool's name.
pub const IN_PLAN_MODE: &str = "cannot run in plan mode. The plan's approval ends plan mode. Call it after the approval.";

/// `reviewer`'s review of plan `id`. Without delegation or with `user`, an
/// approval goes to the user. A send-back always returns it to the author.
#[allow(clippy::too_many_arguments)]
pub fn review_plan(
    hub: &Hub,
    reviewer: &str,
    id: i64,
    approve: bool,
    user: bool,
    note: &str,
    findings: &[&str],
    nits: &[&str],
    stop: Option<&AtomicBool>,
    out: &mut String,
) -> stoolap::Result<bool> {
    let mut detail = format!(": {note}");
    for f in findings {
        let _ = write!(detail, "\n- {f}");
    }
    for n in nits {
        let _ = write!(detail, "\n- nit: {n}");
    }
    if approve && !user {
        match hub.approve_member_plan(id, reviewer, &detail, || stop.is_some_and(|s| s.load(Ordering::Acquire)))? {
            MemberPlanVerdict::Approved => {
                let _ = write!(out, "approved plan #{id} under the user's delegation");
                return Ok(true);
            }
            MemberPlanVerdict::Stopped => {
                out.push_str("The plan review stopped before Collab saved it.");
                return Ok(false);
            }
            MemberPlanVerdict::UserDecides => {}
        }
    }
    let found = hub.write(|s| -> stoolap::Result<_> {
        let Some(crate::store::PlanState { author, step, raw, .. }) = s.parsed_plan(id)? else {
            return Ok(Err(format!("#{id} is not a submitted plan. Ask its author to submit it in plan mode. Then review the new plan message.")));
        };
        if step != crate::store::PlanStep::Review {
            return Ok(Err(step.closed_message().unwrap_or_else(|| format!("plan #{id} is not to review now ({raw})"))));
        }
        if author == reviewer {
            return Ok(Err(format!("plan #{id} is yours: another member reviews it")));
        }
        if !s.transition_plan(id, &raw, if approve { "plan.user" } else { "plan.back" })? {
            return Ok(Err(format!("Plan #{id} changed. Read it again.")));
        }
        Ok(Ok(author))
    })?;
    let author = match found {
        Ok(a) => a,
        Err(why) => {
            out.push_str(&why);
            return Ok(false);
        }
    };
    let verb = if approve { "approved" } else { "sent back" };
    let mut text = format!("@{reviewer} {verb} plan #{id} by @{author}{detail}");
    text.push_str(if approve {
        "\nIt waits for the user's approval (the plan is in their My messages); its author stays in plan mode until then."
    } else {
        "\nIt is back with its author, who is still in plan mode: submit the revised plan."
    });
    let step = approve.then(|| PLAN_WAITS.to_owned());
    hub.notice_to("review", &text, Some(&author), About { whom: Some(author.clone()), step, ..About::of(reviewer, None, None) })?;
    let _ = write!(out, "{verb} plan #{id}");
    Ok(true)
}

/// The most lines of one file's diff a review is given whole.
const CHANGE_LINES: usize = 300;

/// The most lines of a change a review is given in all: the files after
/// are only named, so a large change does not fill its reviewer's context.
const CHANGE_TOTAL: usize = 1500;

/// The most bytes of a change a review is given in all, and of one line: a
/// minified file or a one-line JSON is lines few but bytes many.
const CHANGE_BYTES: usize = 40_000;
const CHANGE_LINE_BYTES: usize = 400;

/// Read the whole task diff, not just the fix when this is a second delivery.
/// It must fit the same bounds as the diff in an ordinary review.
pub(super) fn quick_change(root: &Path, range: &str, stop: &dyn Fn() -> bool) -> Result<String, String> {
    const MISSING: &str = "collab cannot give the reviewer the whole diff as text";
    // Match the stats and patch. In particular, never hide a submodule
    // change or let a text converter replace a binary change.
    let args = ["diff", "--no-ext-diff", "--no-textconv", "--ignore-submodules=none", "--submodule=short", "--no-color", "-M"];
    let read = |mode: &[&str]| {
        let mut cmd = args.to_vec();
        cmd.extend(mode.iter().copied());
        cmd.extend([range, "--"]);
        hub::git_text_within(root, &cmd, CHANGE_BYTES as u64, HINT_GIT_TIME, stop).ok_or_else(|| MISSING.to_owned())
    };
    let stats = read(&["--numstat", "-z"])?;
    let mut rows = stats.strip_suffix('\0').ok_or_else(|| MISSING.to_owned())?.split('\0');
    let (mut files, mut lines, mut guarded, mut binary) = (0, 0usize, false, false);
    while let Some(row) = rows.next() {
        let Some((added, rest)) = row.split_once('\t') else { return Err(MISSING.into()) };
        let Some((removed, path)) = rest.split_once('\t') else { return Err(MISSING.into()) };
        let guarded_path = |p: &str| p.starts_with(".github/workflows/");
        guarded |= if path.is_empty() {
            let Some((from, to)) = rows.next().zip(rows.next()) else { return Err(MISSING.into()) };
            guarded_path(from) || guarded_path(to)
        } else {
            guarded_path(path)
        };
        files += 1;
        if added == "-" && removed == "-" {
            binary = true;
        } else {
            let Some((a, d)) = added.parse::<usize>().ok().zip(removed.parse::<usize>().ok()) else { return Err(MISSING.into()) };
            lines = lines.saturating_add(a).saturating_add(d);
        }
    }
    let reasons: Vec<_> = [
        (lines > 40, "its diff changes more than 40 lines"),
        (files > 4, "its diff changes more than 4 files"),
        (guarded, "its diff touches .github/workflows/"),
        (binary, "its diff changes a binary file"),
    ]
    .into_iter()
    .filter_map(|(yes, reason)| yes.then_some(reason))
    .collect();
    if !reasons.is_empty() {
        return Err(reasons.join("; "));
    }
    let diff = read(&["--patch", "--src-prefix=a/", "--dst-prefix=b/"])?;
    if !diff.starts_with("diff --git ")
        || diff.contains('\0')
        || diff.len() + 11 > CHANGE_BYTES
        || diff.lines().any(|line| line.len() > CHANGE_LINE_BYTES)
        || diff.split("\ndiff --git ").any(|file| file.lines().count() > CHANGE_LINES)
        || diff.lines().count() > CHANGE_TOTAL
    {
        return Err(MISSING.into());
    }
    Ok(format!("```diff\n{diff}```"))
}

/// The main checkout's commit now, which a review's diff is against: its
/// branch's name would move on with a merge before the reviewer runs the
/// command, and a detached HEAD names the reviewer's own.
pub(super) fn main_at(root: &Path) -> String {
    git(root, &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "HEAD".into())
}

/// What `git range-diff base..before base..after` names but does not show,
/// the commits new in `after`, as the hint's end that shows them; empty
/// when there are none. A move of the stack gives each its own base.
pub(super) fn new_commits(root: &Path, base: &str, before: &str, after: &str, stop: &dyn Fn() -> bool) -> String {
    let range = |commit: &str| format!("{}..{commit}", range_base(root, base, commit));
    let out = git_out_within(root, &["range-diff", "--no-color", "--no-patch", &range(before), &range(after)], HINT_GIT_TIME, stop).unwrap_or_default();
    // "-:  ------- > 2:  29c439b subject": a commit only after has
    let new: Vec<&str> = out
        .lines()
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().take(5).collect();
            (w.len() == 5 && w[0] == "-:" && w[2] == ">").then_some(w[4])
        })
        .collect();
    let mut hint = String::new();
    if !new.is_empty() {
        hint.push_str("; new commits: git show ");
        push_commits(&mut hint, &new);
    }
    hint
}

/// Adds the first `COMMITS_SHOWN` of `commits` to `out`, then how many more.
pub(super) fn push_commits(out: &mut String, commits: &[&str]) {
    out.push_str(&commits[..commits.len().min(COMMITS_SHOWN)].join(" "));
    if commits.len() > COMMITS_SHOWN {
        let _ = write!(out, " (and {} more)", commits.len() - COMMITS_SHOWN);
    }
}

/// The most commits a list in a notice names.
const COMMITS_SHOWN: usize = 5;

/// The most a git read for a hint (merged parts, new commits) takes.
const HINT_GIT_TIME: Duration = Duration::from_secs(5);

/// What a reviewer reads of a change, `git args`' output: a file at a time,
/// the code before the tests, a file cut past `CHANGE_LINES` or the bytes
/// left, a line past `CHANGE_LINE_BYTES`, with the command that shows it
/// whole. None when git gives nothing.
pub(super) fn change(root: &Path, args: &[&str]) -> Option<String> {
    let out = git(root, args).filter(|o| !o.is_empty())?;
    let mut files: Vec<&str> = Vec::new();
    let mut start = 0;
    for (at, _) in out.match_indices("\ndiff --git ") {
        files.push(&out[start..at]);
        start = at + 1;
    }
    files.push(&out[start..]);
    let test = |f: &str| f.lines().next().is_some_and(|h| h.contains("/tests/"));
    files.sort_by_key(|f| test(f));
    fn path(f: &str) -> Option<&str> {
        f.lines().next()?.strip_prefix("diff --git ")?.rsplit(" b/").next()
    }
    let mut text = String::from("```diff\n");
    let (mut shown, mut rest) = (0, Vec::new());
    for f in files {
        let n = f.lines().count();
        let mut file = String::new();
        let (mut taken, mut cut) = (0, false);
        for l in f.lines().take(CHANGE_LINES) {
            if shown >= CHANGE_TOTAL || text.len() + file.len() + l.len().min(CHANGE_LINE_BYTES) > CHANGE_BYTES {
                break;
            }
            if l.len() > CHANGE_LINE_BYTES {
                let at = l.floor_char_boundary(CHANGE_LINE_BYTES);
                let _ = writeln!(file, "{}… {} more bytes", &l[..at], l.len() - at);
                cut = true;
            } else {
                file.push_str(l);
                file.push('\n');
            }
            taken += 1;
        }
        // past the whole's limit a file is only named
        if taken == 0 {
            rest.push(format!("{} ({n} lines)", path(f).unwrap_or("?")));
            continue;
        }
        text.push_str(&file);
        shown += taken;
        if taken < n || cut {
            let more = match taken < n {
                true => format!("{} more lines", n - taken),
                false => format!("lines cut past {CHANGE_LINE_BYTES} bytes"),
            };
            let _ = write!(text, "… {more}: git {}", args.join(" "));
            if let Some(p) = path(f) {
                let _ = write!(text, " -- {p}");
            }
            text.push('\n');
        }
    }
    text.push_str("```");
    if !rest.is_empty() {
        let _ = write!(text, "\nNot shown, past {CHANGE_TOTAL} lines or {} KB: {}; git {} shows them", CHANGE_BYTES / 1000, rest.join(", "), args.join(" "));
    }
    Some(text)
}
