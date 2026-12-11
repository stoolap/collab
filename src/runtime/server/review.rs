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
pub(super) struct Crew {
    pub(super) names: Vec<String>,
    pub(super) warm: Vec<String>,
    pub(super) plan: Vec<String>,
    pub(super) roles: Vec<(String, Role)>,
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
pub(super) fn pick_reviewer(s: &Session, crew: &Crew, job: Role, owner: &str, not: &str) -> stoolap::Result<Option<String>> {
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
            "@{reviewer} reviews it, as no other member can: Diff on its done notice shows the change; Approve or Send back there, or /review {id} ok|back with a note"
        ),
        false => format!("@{reviewer} reviews it: look at the change, then call review with task {id} to approve it or send it back"),
    }
}

/// The member woken to take an open task that `from` put on the board: a
/// writer first, as `pick_reviewer` chooses. With `writer`, only a member
/// with the writer role. None when there is no one.
pub(super) fn taker(hub: &Hub, from: &str, writer: bool) -> Option<String> {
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
    let base = git(dir, &["merge-base", "HEAD", commit])?;
    let mut diff = Command::new("git").arg("-C").arg(dir).args(["diff", &base, commit]).stdout(Stdio::piped()).spawn().ok()?;
    let ids = Command::new("git").arg("-C").arg(dir).args(["patch-id", "--verbatim"]).stdin(diff.stdout.take()?).output().ok()?;
    diff.wait().ok()?;
    let out = String::from_utf8_lossy(&ids.stdout);
    out.split_whitespace().next().map(str::to_owned)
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
    out: &mut String,
) -> stoolap::Result<bool> {
    if approve && hub.checking(id) {
        let _ = write!(out, "task {id}'s check still runs: approve it once collab says it passed");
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
        if !approve && reviewer != SYSTEM {
            for f in findings.iter().filter(|f| f.starts_with("$ ")) {
                s.add_accept(id, f)?;
            }
        }
        let accept = if approve {
            s.accept(id).map_err(|e| stoolap::Error::internal(format!("Could not read acceptance criteria for task {id}: {e}")))?
        } else {
            String::new()
        };
        s.review(id, approve, note)?;
        Ok(Ok((owner, title, s.pr(id)?, s.no_commit(id)?, accept)))
    })?;
    let (owner, title, pr, none, accept) = match task {
        Ok(t) => t,
        Err(why) => {
            out.push_str(&why);
            return Ok(false);
        }
    };
    // what was done is what may be merged: a commit added after done waits
    // for its own review. An approval of an earlier task keeps a later
    // approved commit that has its change, as it was or rebased: git cherry
    // marks none of its commits "+", not in the later one
    // with no commit, nothing of it merges and the branch keeps its approval
    let done = match none {
        true => None,
        false => hub.done_at(id).or_else(|| git(root, &["rev-parse", "--verify", "--quiet", &format!("collab/{owner}")])),
    };
    // a pull request merges on GitHub: the owner's branch keeps its approval
    let merges = pr.is_none() && !none;
    if approve
        && merges
        && let Some(c) = done.clone()
    {
        let later = hub.approved_at(&owner).filter(|p| *p != c && git(root, &["cherry", p, &c]).is_some_and(|out| !out.lines().any(|l| l.starts_with('+'))));
        if later.is_none() {
            hub.set_approved(&owner, &c)?;
        }
    }
    // an approved branch that fast-forwards the main one merges now: its
    // owner need not rebase and call ready
    let mut merged = approve && merges && Conn::ready_for(hub, root, &owner, &mut String::new(), &mut String::new())?;
    // one main moved past: collab rebases it itself when that is clean, and
    // it merges as it is, or once its check passes on the rebase
    let rebased = if approve && merges && !merged { rebase_approved(hub, root, data, &owner) } else { None };
    let mut checks = false;
    if let Some(c) = &rebased {
        hub.set_done_at(id, c)?;
        match task_checks(hub, data, id, true) {
            Some(cmd) => {
                checks = true;
                run_check(hub.clone(), Arc::from(root), Arc::from(data), id, c.clone(), cmd, owner.clone(), None, true);
            }
            None => {
                hub.set_approved(&owner, c)?;
                merged = Conn::ready_for(hub, root, &owner, &mut String::new(), &mut String::new())?;
            }
        }
    }
    // reviewed: a change its reviewer was not woken for is not read now
    hub.forget_change(id);
    let verb = if approve { "approved" } else { "sent back" };
    let mut text = format!("@{reviewer} {verb} task {id} by @{owner} ({title}): {note}");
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
    if !accept.is_empty() {
        text.push_str("\nAcceptance criteria:");
        for line in accept.lines() {
            let _ = write!(text, "\n- {line}");
        }
    }
    if let Some(c) = &rebased {
        let _ = write!(text, "\ncollab rebased collab/{owner} on the main branch at {}, with no conflict and its own lines as approved.", &c[..c.len().min(7)]);
    }
    match pr {
        Some(n) if approve => {
            let _ = write!(text, "\nIt is done; PR #{n} merges on GitHub, not with ready.");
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
        parts_finished(hub, root, id)?;
    }
    Ok(true)
}

/// Task `part` left the board: when it was the last of its task's parts,
/// collab tells the person what they came to and wakes whoever holds that
/// task to say what is left, so a finished plan waits on no one unseen.
pub(super) fn parts_finished(hub: &Hub, root: &Path, part: i64) -> stoolap::Result<()> {
    let found = hub.write(|s| -> stoolap::Result<_> {
        let Some((.., Some(task))) = s.task(part)? else { return Ok(None) };
        let Some((status, owner, title, _)) = s.task(task)? else { return Ok(None) };
        let mut left = Vec::new();
        s.parts(task, &mut left)?;
        if !left.is_empty() || !matches!(status.as_str(), "open" | "claimed") {
            return Ok(None);
        }
        let mut parts = Vec::new();
        s.settled_parts(task, &mut parts)?;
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
    for (id, status, title) in &parts {
        let _ = write!(text, "\n- {id} {status}: {title}");
    }
    // the push is the person's: collab knows when one waits
    if let Some((up, n)) =
        git(root, &["rev-parse", "--abbrev-ref", "@{upstream}"]).zip(git(root, &["rev-list", "--count", "@{upstream}..HEAD"])).filter(|(_, n)| n != "0")
    {
        let base = git(root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
        let _ = write!(text, "\n{base} is {n} commit{} ahead of {up}: the push waits for your OK.", if n == "1" { "" } else { "s" });
    }
    // the person's own task: they read this; a member's: it answers here
    let wake = Some(holder.as_str()).filter(|h| !h.is_empty() && person.as_deref() != Some(h));
    if let Some(h) = wake {
        let _ = write!(text, "\n@{h}: tell the user what is left with reply_to on this message, then done {task} or add its next part.");
    }
    hub.notice_to("task", &text, wake, About { whom: wake.map(str::to_owned), ..About::of(SYSTEM, Some(task), Some("parts.done")) })?;
    Ok(())
}

/// A plan from plan mode. A member reviews it first, with preference for
/// an advisor. The author stays in plan mode until the user approves it.
pub fn plan(hub: &Hub, author: &str, plan: &str) -> stoolap::Result<String> {
    let crew = Crew::of(hub);
    let reviewer = hub.write(|s| pick_reviewer(s, &crew, Role::Advisor, author, ""))?;
    let step = if reviewer.is_some() { "plan.review" } else { "plan.user" };
    let about = About { step: Some(step.into()), whom: reviewer.clone(), ..About::default() };
    let id = hub.post_about(author, "plan", plan, &about)?;
    Ok(match reviewer {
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
    })
}

/// The step of collab's notice that plan #N (the first "plan #N" in it) now
/// waits for the person: the TUI puts the plan itself in their My
/// messages, so no member posts them a second message for it.
pub const PLAN_WAITS: &str = "plan.user";

/// `reviewer`'s review of plan `id`: approved, it waits for the user's
/// approval; sent back, its author changes it. False when refused.
#[allow(clippy::too_many_arguments)]
pub fn review_plan(hub: &Hub, reviewer: &str, id: i64, approve: bool, note: &str, findings: &[&str], nits: &[&str], out: &mut String) -> stoolap::Result<bool> {
    let found = hub.write(|s| -> stoolap::Result<_> {
        let Some((author, step, _)) = s.plan(id)? else { return Ok(Err(format!("#{id} is not a plan from plan mode"))) };
        if step != "plan.review" {
            return Ok(Err(format!("plan #{id} is not to review now ({step})")));
        }
        if author == reviewer {
            return Ok(Err(format!("plan #{id} is yours: another member reviews it")));
        }
        s.set_plan(id, if approve { "plan.user" } else { "plan.back" })?;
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
    let mut text = format!("@{reviewer} {verb} plan #{id} by @{author}: {note}");
    for f in findings {
        let _ = write!(text, "\n- {f}");
    }
    for n in nits {
        let _ = write!(text, "\n- nit: {n}");
    }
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

/// The main checkout's commit now, which a review's diff is against: its
/// branch's name would move on with a merge before the reviewer runs the
/// command, and a detached HEAD names the reviewer's own.
pub(super) fn main_at(root: &Path) -> String {
    git(root, &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "HEAD".into())
}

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
