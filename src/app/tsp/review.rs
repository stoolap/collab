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

//! Review in tern: the state the Diff, Plan and Branch panels share, their
//! notes, the way back to My messages, and a review's buttons.

mod branch;
mod diff;
mod plan;

use super::*;
use crate::app::commands::ReviewDraft;
use crate::app::{Pr, Prompt};
use crate::runtime::worktree;
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// The way out of the `Cancel plan` question: it has the focus, not the
/// action that ends the plan.
pub(super) const KEEP_ID: &str = "layer.cancel-plan.setup.step.actions.tail.back";

const LINE_STEP: &str = "Click a line to add a note.";
const NOTE_STEP: &str = "Enter adds the note · Esc drops it";

/// The footer bar of Plan and Diff: the hint at the left, the verdicts at
/// the right.
fn review_foot(step: Option<&'static str>) -> ui::Row<Msg> {
    let step = step.map(|step| ui::text(ui::span(step).style(ui::Token::Dim)).key("step").prop("grow", 1));
    ui::row().gap(ui::Gap::Sm).prop("justify", "end").prop("wrap", true).children(step)
}

struct InboxReturn {
    scroll: u16,
    panel: Option<Panel>,
    draft: Prompt,
    // A task verdict uses the group editor without losing the inbox draft.
    command: Option<String>,
}

/// The Branch panel's pull requests and commits, the git read, and the
/// plans that wait for the person.
#[derive(Default)]
pub(crate) struct State {
    /// The pull requests members opened, newest first, for the Branch panel:
    /// on GitHub each is the person's, so whose is said here.
    pub(in crate::app) prs: Vec<Pr>,
    /// Each pull request's title and state (OPEN, MERGED, CLOSED) as gh
    /// read them, by url; an open one is read again as the panel opens.
    pub(in crate::app) pr_seen: HashMap<String, (String, String)>,
    /// The pull requests gh is reading now, by url.
    pub(in crate::app) pr_reading: HashSet<String>,
    /// The Branch picker lists every commit, not the first few.
    pub(in crate::app) branch_all: bool,
    pub(in crate::app) branch_query: String,
    pub(super) preview: super::branch_preview::State,
    branch_stop: Option<Arc<AtomicBool>>,
    branch_next: bool,
    /// The 15 s git read runs on its thread: the next waits for it.
    pub(in crate::app) reading_git: bool,
    /// Whether a newer build is ready to run. Refreshed by the git read.
    pub(in crate::app) stale: Option<&'static str>,
    /// Plans from plan mode, and whether each waits for the person.
    pub(in crate::app) formal_plans: HashMap<i64, bool>,
    pub(in crate::app) plan_verdicts: HashMap<i64, bool>,
    pub(in crate::app) closed_plans: HashMap<i64, crate::store::PlanStep>,
    pub(crate) cancellable_plans: HashSet<i64>,
    pub(crate) cancel_plan: Option<i64>,
    /// A plan's `b` came before its keys work: when the last key after it
    /// came, and whether one was a letter of the reason. See
    /// `App::early_back`.
    pub(in crate::app) early_back: Option<(crate::app::decision::Decision, Instant, bool)>,
    inbox_return: Option<InboxReturn>,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(stop) = &self.branch_stop {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

/// Said on the done card of a member that works in the root.
pub(crate) const IN_ROOT: &str = "Its change is already in this directory: Approve closes the task, nothing merges.";

#[derive(Default)]
pub(crate) struct TaskReview {
    pub(crate) id: i64,
    pub(crate) owner: String,
    pub(crate) title: String,
    pub(crate) commit: String,
    pub(crate) base: Option<String>,
    pub(crate) stat: String,
    pub(crate) summary: String,
    pub(crate) reviewer: Option<String>,
}

impl TaskReview {
    fn range(&self) -> String {
        format!("{}...{}", self.base.as_deref().unwrap_or("HEAD"), self.commit)
    }

    pub(super) fn web_state(&self, human: &str) -> &'static str {
        if self.reviewer.as_deref() == Some(human) { "yours" } else { "review" }
    }
}

/// The tasks in review, each with what its commit (the one done, else the
/// owner's branch) changes against the main checkout. Runs git: read with
/// `stale`, not on every frame.
pub(super) fn in_review(hub: &crate::runtime::hub::Hub, root: &std::path::Path) -> Vec<TaskReview> {
    let mut board = String::new();
    let _ = hub.board(&mut board);
    let mut out = Vec::new();
    for (id, state, title) in board.lines().filter_map(board_item) {
        let (Ok(id), Some((owner, rest))) = (id.parse::<i64>(), state.split_once(", in review")) else { continue };
        let owner = owner.trim_start_matches('@');
        let reviewer = rest.strip_prefix(" by @").filter(|name| !name.is_empty()).map(str::to_owned);
        let title = title.to_owned();
        // done with no commit: in review, with no change to show
        if hub.write(|s| s.no_commit(id)).unwrap_or(false) {
            out.push(TaskReview { id, owner: owner.into(), title, commit: "HEAD".into(), reviewer, ..TaskReview::default() });
            continue;
        }
        let target = hub.read(|s| s.pr_delivery(id)).ok().flatten();
        let (base, commit) = match target {
            Some(t) => (t.base, t.head),
            None => {
                let commit = hub.done_at(id).unwrap_or_else(|| worktree::branch(owner).to_string());
                (crate::runtime::server::stack::range_base(root, "HEAD", &commit, hub.main_flow), commit)
            }
        };
        let base = Some(base).filter(|base| base != "HEAD");
        let mut review = TaskReview { id, owner: owner.into(), title, base, commit, reviewer, ..TaskReview::default() };
        (review.stat, review.summary) = crate::runtime::server::git(root, &["diff", "--numstat", &review.range()]).map(|o| numstat(&o)).unwrap_or_default();
        out.push(review);
    }
    out
}

impl App {
    fn remember_review_panel(&mut self, panel: Option<Panel>) {
        if let Some((Panel::Inbox, scroll)) = self.panel {
            self.review.inbox_return = Some(InboxReturn { scroll, panel, draft: std::mem::take(&mut self.input), command: None });
        } else if panel.is_none()
            && let Some(back) = &mut self.review.inbox_return
        {
            back.panel = panel;
        }
    }

    /// Take the return path once, after the verdict or an explicit close.
    pub(in crate::app) fn close_review_panel(&mut self) {
        self.review.cancel_plan = None;
        self.drop_note();
        let back = self.take_review_return();
        self.panel = back.map(|scroll| (Panel::Inbox, scroll));
        if back.is_some() && self.reading.is_none() {
            self.left_post();
        }
    }

    /// The draft of My messages while a review opened from there shows.
    pub(in crate::app) fn review_draft_aside(&self) -> Option<&str> {
        self.review.inbox_return.as_ref().map(|back| back.draft.text())
    }

    fn take_review_return(&mut self) -> Option<u16> {
        let back = self.review.inbox_return.take()?;
        self.input = back.draft;
        Some(back.scroll)
    }

    /// Opening a panel other than the active review abandons the return path.
    pub(in crate::app) fn settle_review_navigation(&mut self) {
        if !matches!(self.panel, Some((Panel::Plan, _))) {
            self.review.cancel_plan = None;
        }
        if self.review.inbox_return.as_ref().is_some_and(|back| back.panel != self.panel.map(|(p, _)| p)) {
            self.abandon_review_return();
        }
    }

    fn abandon_review_return(&mut self) {
        if self.review.inbox_return.is_none() {
            return;
        }
        self.drop_note();
        self.take_review_return();
        self.reading = None;
        self.left_post();
    }

    pub(crate) fn keeps_inbox_open(&self) -> bool {
        matches!(self.panel, Some((Panel::Inbox, _))) || self.review.inbox_return.is_some()
    }

    pub(super) fn inbox_review_open(&self) -> bool {
        self.review.inbox_return.as_ref().is_some_and(|back| back.panel.is_some())
    }

    pub(super) fn parked_reply(&self) -> bool {
        self.reading.is_some() && self.review.inbox_return.as_ref().is_some_and(|back| !back.draft.is_empty())
    }

    pub(in crate::app) fn start_task_verdict(&mut self, id: i64, verdict: &str) {
        if self.task_verdict_open() {
            return;
        }
        self.drop_note();
        let command = format!("/review task:{id} {verdict} ");
        self.remember_review_panel(None);
        if let Some(back) = &mut self.review.inbox_return {
            back.command = Some(command.clone());
        }
        self.panel = None;
        self.input.set(command);
        self.bind_review_draft();
    }

    pub(in crate::app) fn task_verdict_open(&self) -> bool {
        self.review.inbox_return.as_ref().is_some_and(|back| back.command.is_some())
    }

    /// Only the selected verdict completes this composer step.
    pub(in crate::app) fn finish_task_verdict(&mut self) {
        let original = self.review.inbox_return.as_ref().and_then(|back| back.command.as_deref()).and_then(ReviewDraft::parse);
        let draft = ReviewDraft::parse(self.input.text());
        if !original.zip(draft).is_some_and(|(original, draft)| original.same_verdict(&draft)) {
            self.info("Keep the review command, or press Esc to leave this review draft.".into());
            return;
        }
        self.submit_review_draft();
    }

    /// Every 15 s, on either screen: whether a newer collab waits, the main
    /// checkout's branch, the members' branches and the tasks in review.
    /// git runs on a thread of its own, one at a time, so the screen never
    /// waits on it; Ev::Git brings what it read.
    pub(crate) fn refresh_git(&mut self) {
        self.head = head(&self.paths.root);
        if self.log.is_some() && self.review.branch_stop.is_none() {
            self.refresh_branch();
        }
        let (root, hub) = (self.paths.root.clone(), self.hub.clone());
        let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| a.name.clone()).collect();
        let supervised = self.project_control.is_some();
        let read = move || {
            let newer = restart_hint(supervised, || stale(&root));
            Ev::Git(newer, super::super::branches(&root, &names, hub.main_flow, &|| hub.is_stopping()), in_review(&hub, &root))
        };
        match self.tx.clone() {
            Some(tx) if !self.review.reading_git => {
                self.review.reading_git = true;
                self.clear_reads = self.clear_reads.map(|_| true);
                let _ = crate::platform::log::spawn(thread::Builder::new().name("git".into()), move || {
                    let _ = tx.send(read());
                });
            }
            Some(_) => {}
            None => {
                self.clear_reads = self.clear_reads.map(|_| true);
                self.handle(read());
            }
        }
    }

    /// A git read that started after a /clear ended: its notice names each
    /// member branch that keeps unmerged commits.
    pub(in crate::app) fn cleared_branches(&mut self) {
        self.clear_reads = None;
        let mut text = String::new();
        for a in self.agents.iter().filter(|a| !a.removed) {
            if let Some(&(ahead, _)) = self.branches.get(&a.name).filter(|b| b.0 > 0) {
                text.push_str(&format!(" @{}'s branch keeps {ahead} unmerged commit{}.", a.name, if ahead == 1 { "" } else { "s" }));
            }
        }
        if let Some(e) = self.entries.iter_mut().rev().find(|e| e.topic == "cleared") {
            e.text.push_str(&text);
        }
    }

    /// A line of a task's diff picked: a note on it is written in the
    /// panel's field, the composer's draft put aside meanwhile. A hunk's
    /// head takes none.
    pub(in crate::app) fn note_on(&mut self, row: usize) {
        let Some((Some(_), _, files, pick)) = &self.diff else { return };
        if !files.get(*pick).is_some_and(|(_, patch, _)| patch_rows(patch).get(row).is_some_and(|r| r.1.is_some())) {
            return;
        }
        self.note_at(row);
    }

    /// A note on row `row` is written in the open panel's field, the
    /// composer's draft put aside meanwhile.
    pub(in crate::app) fn note_at(&mut self, row: usize) {
        // the Send back field's text is kept, as a note on the whole plan
        if self.noting.as_ref().is_some_and(|n| n.0 == Self::PLAN_BACK) {
            self.add_note();
        }
        let draft = match self.noting.take() {
            Some((_, draft)) => draft,
            None => self.input.text().to_owned(),
        };
        self.input.clear();
        self.noting = Some((row, draft));
    }

    /// The Send back field's row in `App::noting` and the plan's notes: a
    /// note on the whole plan, not on one of its lines.
    pub(crate) const PLAN_BACK: usize = usize::MAX;

    /// Enter in the note's field: the note goes on its line, for the
    /// task's next /review; the draft comes back.
    pub(in crate::app) fn add_note(&mut self) {
        let text = self.input.text().trim().to_owned();
        // a plan's row: its notes in row order
        if let (Some((Panel::Plan, _)), Some((row, _)), Some((_, notes))) = (self.panel, &self.noting, &mut self.plan) {
            if !text.is_empty() {
                let at = notes.partition_point(|n| n.0 <= *row);
                notes.insert(at, (*row, text));
            }
            return self.drop_note();
        }
        if let (Some((row, _)), Some((Some(task), _, files, pick))) = (&self.noting, &self.diff)
            && let Some((path, patch, _)) = files.get(*pick)
            && let Some((mark, Some(n), _)) = patch_rows(patch).get(*row).cloned()
            && !text.is_empty()
            // a task no longer in review takes no note: its /review would drop it
            && let Some(commit) = self.task_review(*task).map(|r| r.commit.clone())
        {
            let at = if mark == '-' { format!("{path}:{n} (a line taken out)") } else { format!("{path}:{n}") };
            self.notes.push(super::super::DiffNote { task: *task, commit, path: path.clone(), row: *row, at, text });
        }
        self.drop_note();
    }

    /// The 15 s git read brought what it read: the next one may start.
    pub(in crate::app) fn git_read(&mut self) {
        self.review.reading_git = false;
    }

    /// Esc in the note's field, or the panel closed: no note, the draft back.
    pub(crate) fn drop_note(&mut self) {
        if let Some((_, draft)) = self.noting.take() {
            self.input.set(draft);
        }
    }

    /// Whether `e` is the done notice of a task that waits for the person's
    /// own review, as no member can do it: theirs in My messages until they
    /// answer it, so it does not wait unseen.
    pub(super) fn review_for_me(&self, e: &super::super::Entry) -> bool {
        e.topic == "done" && e.about.whom.as_deref() == Some(self.opts.human.as_str()) && self.review_of(e).is_some()
    }

    /// The review of the task a done notice is of, while it waits for one.
    pub(crate) fn review_of(&self, e: &super::super::Entry) -> Option<&TaskReview> {
        let task = done_task(e)?;
        let review = self.task_review(task)?;
        self.latest_done(task, e).then_some(review)
    }

    /// Whether no later done notice of `task` follows `e`: a task sent back
    /// and done again shows its state on its latest notice only.
    fn latest_done(&self, task: i64, e: &super::super::Entry) -> bool {
        self.entries.iter().rev().find(|x| x.topic == "done" && done_task(x) == Some(task)).is_none_or(|x| std::ptr::eq(x, e))
    }

    /// The receipt of the delivery that done notice `e` is of; None for one
    /// from before collab kept receipts.
    pub(crate) fn receipt_of(&self, e: &super::super::Entry) -> Option<Arc<[crate::store::ReceiptLine]>> {
        let task = done_task(e).filter(|_| e.topic == "done")?;
        let rows = self.hub.receipt(task).ok().filter(|rows| !rows.is_empty())?;
        self.latest_done(task, e).then_some(rows)
    }

    pub(super) fn task_review(&self, id: i64) -> Option<&TaskReview> {
        self.reviews.iter().find(|r| r.id == id)
    }

    /// Whether the owner of done notice `e` works in the root, with no
    /// branch of its own: its change is in the directory, and an approval
    /// merges nothing.
    pub(crate) fn in_root(&self, e: &super::super::Entry) -> bool {
        let owner = e.about.actor.as_deref().or_else(|| e.text.split_once(" finished task ").map(|(who, _)| who.trim_start_matches('@')));
        owner.is_some_and(|o| self.agents.iter().any(|a| a.name == o && a.dir == self.paths.root))
    }

    /// A done notice of a task still in review: its card's head gets the
    /// files its commit changes and Approve and Send back, which write
    /// /review in the composer for the note. In the stream, where the
    /// notice is, so nothing over the composer comes and goes.
    pub(super) fn with_review(&self, e: &super::super::Entry, card: ui::Card<Msg>) -> ui::Card<Msg> {
        let Some(TaskReview { id, stat, .. }) = self.review_of(e) else { return card };
        let card = if stat.is_empty() { card } else { card.meta(stat.clone()) };
        // A static note, as the shared directory's question shows it: `collab.tip` is the welcome line and rises in late.
        let card = if self.in_root(e) { card.child(ui::text(IN_ROOT).key("in-root").role("collab.setup.note")) } else { card };
        card.end(self.review_buttons(*id))
    }

    /// Diff, Approve and Send back for task `id` in review.
    pub(super) fn review_buttons(&self, id: i64) -> ui::Row<Msg> {
        self.task_review_buttons(id, None)
    }

    pub(super) fn handover_buttons(&self, id: i64, yours: bool) -> ui::Row<Msg> {
        self.task_review_buttons(id, Some(yours))
    }

    fn task_review_buttons(&self, id: i64, handover: Option<bool>) -> ui::Row<Msg> {
        let picked = self.picked_task_verdict(id);
        let button = |label: &str, verdict: &str| {
            let b = ui::button(label.to_owned()).key(verdict.to_owned()).on_click(Msg::Review(id, verdict.to_owned()));
            b.size(ui::ButtonSize::Sm).on(picked == Some(verdict == "ok"))
        };
        // the change itself, file by file, before a verdict
        let diff = ui::button("Diff").key("diff").size(ui::ButtonSize::Sm).on_click(Msg::Diff(id));
        let approve = button("Approve", "ok");
        let back = button("Send back", "back");
        let row = buttons_row("review").child(diff);
        if let Some(yours) = handover {
            let approve = if yours { approve.variant(ui::ButtonVariant::Primary) } else { approve };
            row.child(back).child(approve)
        } else {
            row.child(approve).child(back)
        }
    }
}

fn restart_hint(supervised: bool, stale: impl FnOnce() -> Option<&'static str>) -> Option<&'static str> {
    if supervised { None } else { stale() }
}

#[test]
fn a_stale_build_only_offers_a_restart_outside_the_desktop() {
    for hint in ["New build: /restart", "Code is newer: /restart builds it"] {
        assert_eq!(restart_hint(false, || Some(hint)), Some(hint));
        assert_eq!(restart_hint(true, || Some(hint)), None);
    }
}
