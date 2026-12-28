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

//! Review in tern: the Diff, Plan and Branch panels, their notes, and a
//! review's buttons.

use super::web_screen::{StartDialog, StartScreen};
use super::*;
use crate::app::commands::ReviewDraft;
use crate::app::{BranchLog, Commit, Pr, Prompt};
use crate::runtime::worktree;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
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

/// The tasks in review, each with what its commit (the one done, else the
/// owner's branch) changes against the main checkout. Runs git: read with
/// `stale`, not on every frame.
/// Said on the done card of a member that works in the root.
pub(crate) const IN_ROOT: &str = "Its change is already in this directory: Approve closes the task, nothing merges.";

#[derive(Default)]
pub(crate) struct TaskReview {
    pub(crate) id: i64,
    pub(crate) owner: String,
    pub(crate) title: String,
    pub(crate) commit: String,
    pub(crate) stat: String,
    pub(crate) summary: String,
    pub(crate) reviewer: Option<String>,
}

impl TaskReview {
    pub(super) fn web_state(&self, human: &str) -> &'static str {
        if self.reviewer.as_deref() == Some(human) { "yours" } else { "review" }
    }
}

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
        let commit = hub.done_at(id).unwrap_or_else(|| worktree::branch(owner).to_string());
        let (stat, summary) = crate::runtime::server::git(root, &["diff", "--numstat", &format!("HEAD...{commit}")]).map(|o| numstat(&o)).unwrap_or_default();
        out.push(TaskReview { id, owner: owner.into(), title, commit, stat, summary, reviewer });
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
            Ev::Git(newer, super::super::branches(&root, &names, &|| hub.is_stopping()), in_review(&hub, &root))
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

    /// Task `id`'s change for the Diff panel, a file at a time: read from
    /// git once, as it opens.
    pub(in crate::app) fn open_diff(&mut self, id: i64) {
        let Some(TaskReview { commit, .. }) = self.reviews.iter().find(|review| review.id == id) else { return };
        let out = crate::runtime::server::git(&self.paths.root, &["diff", &format!("HEAD...{commit}")]).unwrap_or_default();
        // notes on an earlier done of it: its lines are others now
        self.notes.retain(|x| x.task != id || x.commit == *commit);
        if !matches!(self.panel, Some((Panel::Diff, _))) || self.diff.as_ref().is_none_or(|d| d.0 != Some(id)) {
            self.abandon_review_return();
        }
        self.diff = Some((Some(id), format!("task {id}"), split_diff(&out), 0));
        self.remember_review_panel(Some(Panel::Diff));
        self.panel = Some((Panel::Diff, 0));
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

    /// Review on plan post `i`: the Plan panel, with the notes written on
    /// it before; another plan's go.
    pub(in crate::app) fn open_plan(&mut self, i: usize) {
        if self.review.cancel_plan != Some(self.entries[i].post) {
            self.review.cancel_plan = None;
        }
        if !matches!(self.panel, Some((Panel::Plan, _))) || self.plan.as_ref().is_none_or(|p| p.0 != i) {
            self.abandon_review_return();
        }
        if self.plan.as_ref().is_none_or(|p| p.0 != i) {
            self.plan = Some((i, Vec::new()));
        }
        self.remember_review_panel(Some(Panel::Plan));
        self.panel = Some((Panel::Plan, 0));
    }

    /// Under a plan, or the notice that it waits: Approve at once while
    /// the person has not answered it, Review to note its rows.
    pub(super) fn with_plan_buttons(&self, message: ui::Message<Msg>, p: usize) -> ui::Message<Msg> {
        let review = ui::button("Review").key("review").size(ui::ButtonSize::Sm).on_click(Msg::Plan(p));
        let row = buttons_row("plan");
        if let Some(reason) = self.closed_plan(self.entries[p].post) {
            return message.child(row.child(ui::text(reason)));
        }
        if self.plan_waiting(p) {
            let e = &self.entries[p];
            if self.surface.browser {
                return message.prop("approvalPending", true).child(
                    ui::row().key("plan").role("collab.view.plan.approval").child(ui::text("Needs your approval").key("status")).child(
                        ui::row()
                            .key("actions")
                            .child(review.variant(ui::ButtonVariant::Quiet))
                            .child(ui::button("Send back").key("back").on_click(Msg::PlanBack(e.serial)))
                            .child(
                                ui::button("Approve")
                                    .key("approve")
                                    .variant(ui::ButtonVariant::Primary)
                                    .keys(vec!["enter"])
                                    .on_click(Msg::PlanApprove(e.serial)),
                            ),
                    ),
                );
            }
            // tern's own approval card, as a member's permission ask has
            // (tern docs elements/work): Send back opens the plan with its
            // field for why
            let ask = ui::node("tool")
                .key(format!("approve{}", e.serial))
                .prop("name", "plan")
                .prop("title", format!("@{}'s plan #{}", e.who, e.post))
                .prop("status", "ask")
                .prop("confirm", "card")
                .prop("ask", serde_json::json!({ "allow": "Approve", "deny": "Send back", "always": false }))
                .on_action("allow", Msg::PlanApprove(e.serial))
                .on_action("deny", Msg::PlanBack(e.serial));
            return message.child(ui::col().key("plan").child(ask).child(row.child(review)));
        }
        message.child(row.child(review))
    }

    /// The plan to review from this post or its approval notice.
    pub(crate) fn plan_review_at(&self, p: usize) -> Option<usize> {
        let e = &self.entries[p];
        if !super::super::is_plan(e) {
            return self.approval_plan(e);
        }
        if self.review.closed_plans.contains_key(&e.post) || self.review.cancellable_plans.contains(&e.post) {
            return Some(p);
        }
        if self.plan_waiting(p) || (e.kind == Kind::Post { to_me: true } && self.review.formal_plans.contains_key(&e.post)) {
            return Some(p);
        }
        let mut named = false;
        // as the hub addresses: a name in a quote or code is an example
        crate::runtime::hub::for_each_addressed(&e.text, |m| named |= m == self.opts.human);
        (named || self.answers_mine(&e.who, &e.text)).then_some(p)
    }

    /// Plan entry `p` waits for the person's verdict, not a chat reply.
    pub(crate) fn plan_waiting(&self, p: usize) -> bool {
        self.entries.get(p).is_some_and(|e| super::super::is_plan(e) && self.review.formal_plans.get(&e.post) == Some(&true))
    }

    /// The 15 s git read brought what it read: the next one may start.
    pub(in crate::app) fn git_read(&mut self) {
        self.review.reading_git = false;
    }

    /// gh read pull request `url`: its title and state, if it could.
    pub(in crate::app) fn pr_read(&mut self, url: String, read: Option<(String, String)>) {
        self.review.pr_reading.remove(&url);
        if let Some(read) = read {
            self.review.pr_seen.insert(url, read);
        }
    }

    /// The pull requests members opened, newest first.
    pub(crate) fn prs(&self) -> &[Pr] {
        &self.review.prs
    }

    /// Pull request number `n`, as its row id says it.
    pub(crate) fn pr(&self, n: &str) -> Option<&Pr> {
        self.review.prs.iter().find(|p| p[0] == n)
    }

    /// Pull request `url` of `who`: its title and its state in lower case,
    /// both empty until gh read them.
    pub(crate) fn pr_said(&self, url: &str, who: &str) -> (String, String) {
        self.review.pr_seen.get(url).map_or((String::new(), String::new()), |(t, s)| (pr_title(t, who), s.to_lowercase()))
    }

    /// How many of the Branch picker's `len` commits it lists.
    pub(crate) fn commits_shown(&self, len: usize) -> usize {
        if self.review.branch_all { len } else { len.min(COMMITS_SHOWN) }
    }

    /// The Plan panel's verdict: one post to the plan's author answering
    /// it, each noted row quoted with its note; Send back needs a note.
    pub(in crate::app) fn plan_verdict(&mut self, ok: bool) {
        if self.review.cancel_plan.is_some() || !self.plan.as_ref().is_some_and(|(p, _)| self.plan_waiting(*p)) {
            return;
        }
        // Send back first opens its field under the plan, with the note on
        // the whole plan written before; a line's note being written is kept
        let back = self.noting.as_ref().is_some_and(|n| n.0 == Self::PLAN_BACK);
        if !ok && !back {
            let Some((_, notes)) = &mut self.plan else { return };
            let before = notes.iter().position(|n| n.0 == Self::PLAN_BACK).map(|k| notes.remove(k).1);
            if self.noting.is_some() {
                self.add_note();
            }
            self.note_at(Self::PLAN_BACK);
            self.input.set(before.unwrap_or_default());
            return;
        }
        // an empty field sends nothing back without a line's note
        if !ok && self.input.text().trim().is_empty() && self.plan.as_ref().is_none_or(|p| p.1.is_empty()) {
            return;
        }
        self.reply_to_plan(Some(ok));
    }

    pub(in crate::app) fn send_plan_notes(&mut self) {
        if self.plan.as_ref().is_some_and(|(p, _)| !self.plan_waiting(*p)) {
            self.reply_to_plan(None);
        }
    }

    pub(in crate::app) fn plan_cancel_action(&mut self, post: i64, confirm: Option<bool>) {
        if !matches!(self.panel, Some((Panel::Plan, _))) || !self.plan.as_ref().is_some_and(|(i, _)| self.entries[*i].post == post) {
            return;
        }
        match confirm {
            None if self.noting.is_none() && self.review.cancellable_plans.contains(&post) => self.review.cancel_plan = Some(post),
            Some(ok) if self.review.cancel_plan == Some(post) => {
                self.review.cancel_plan = None;
                if ok {
                    self.cancel_plan(post);
                }
            }
            _ => {}
        }
    }

    fn reply_to_plan(&mut self, verdict: Option<bool>) {
        // a note written but not yet added goes with them
        if self.noting.is_some() {
            self.add_note();
        }
        let Some((i, mut notes)) = self.plan.take_if(|p| verdict == Some(true) || !p.1.is_empty()) else { return };
        // the note on the whole plan first, then the lines' in their order
        notes.sort_by_key(|n| n.0 != Self::PLAN_BACK);
        // one from plan mode approved already, whose author went on with
        // it: not approved again
        let post = self.entries[i].post;
        let formal = if verdict.is_some() {
            match self.hub.read(|s| s.parsed_plan(post)) {
                Ok(Some(crate::store::PlanState { author, step, .. })) => {
                    let closed = step.closed_message().or_else(|| {
                        (step == crate::store::PlanStep::Approved).then(|| format!("plan #{post} is approved already: @{author} left plan mode with it"))
                    });
                    if let Some(closed) = closed {
                        self.close_review_panel();
                        return self.info(closed);
                    }
                    true
                }
                Ok(None) => false,
                Err(e) => return self.error(format!("Could not read plan #{post}: {e}")),
            }
        } else {
            false
        };
        let e = &self.entries[i];
        let rows = plan_rows(&e.detail);
        let mut text = format!("@{} re://{}", e.who, e.post);
        if verdict == Some(true) {
            text.push_str(if notes.is_empty() { " approved." } else { " approved, with notes:" });
        }
        for (row, note) in &notes {
            let quoted: String = rows.get(*row).into_iter().flat_map(|r| r.lines()).map(|l| format!("> {l}\n")).collect();
            text.push_str(&format!("\n\n{quoted}{note}"));
        }
        // a plan from plan mode: approved, its author leaves plan mode
        if let Some(ok) = verdict
            && formal
            && !self.plan_followup(post, ok, &mut text)
        {
            self.close_review_panel();
            return;
        }
        self.close_review_panel();
        self.submit_text(&text, false);
    }

    /// The Plan panel: the plan's rows, a click on one writes a note on
    /// it, shown under it; Approve and Send back answer it.
    pub(super) fn plan_panel(&self) -> Option<Node<Msg>> {
        let (i, notes) = self.plan.as_ref()?;
        let e = &self.entries[*i];
        if self.review.cancel_plan == Some(e.post) {
            let heading = plan_rows(&e.detail).into_iter().next().and_then(|row| Some(format!(" · {}", row.strip_prefix("# ")?)));
            let keep = Msg::PlanCancel(e.post, Some(false));
            let parts = StartDialog {
                title: &format!("Cancel plan #{}?", e.post),
                context: Some(ui::text(format!("Plan of @{}{}", e.who, heading.unwrap_or_default())).key("of").into()),
                notice: None,
                content: vec![ui::text(format!("@{} will not start this work or submit a revised plan.", e.who)).key("lost").into()],
                main: Some(ui::button("Cancel plan").key("confirm").on_click(Msg::PlanCancel(e.post, Some(true)))),
                danger: true,
                secondary: Vec::new(),
                exit: keyed("Keep plan", KeyEvent::from(KeyCode::Esc)).key("back").on_click(keep.clone()),
                foot: None,
                wide: false,
            };
            return Some(StartScreen::overlay("cancel-plan", parts, keep, self.surface.browser));
        }
        let waiting = self.plan_waiting(*i);
        let web = self.surface.browser;
        let back = self.noting.as_ref().is_some_and(|n| n.0 == Self::PLAN_BACK);
        let mut items: Vec<Node<Msg>> = Vec::new();
        // the note on the whole plan, kept when a line was clicked meanwhile
        for (k, (_, note)) in notes.iter().filter(|x| x.0 == Self::PLAN_BACK).enumerate() {
            items.push(ui::item(note.clone()).key(format!("back{k}")).disabled(true).prop("icon", "pen").prop("tone", "warning").into());
        }
        for (n, row) in plan_rows(&e.detail).into_iter().enumerate() {
            let item = if web {
                ui::item(row).value((n + 1).to_string())
            } else {
                // a code block's lines, not its fences
                let label = if row.trim_start().starts_with("```") {
                    vec![Span::new(row.lines().filter(|l| !l.trim_start().starts_with("```")).collect::<Vec<_>>().join("\n")).style(ui::Token::Code)]
                } else {
                    md_spans(&row)
                };
                ui::item(label)
            };
            items.push(item.key(format!("l{n}")).on_click(Msg::PlanLine(n)).into());
            for (k, (_, note)) in notes.iter().filter(|x| x.0 == n).enumerate() {
                items.push(ui::item(note.clone()).key(format!("n{n}.{k}")).disabled(true).prop("icon", "pen").prop("tone", "warning").into());
            }
        }
        let mut lines = ui::list().key("lines").prop("grow", 1).children(items);
        if web {
            lines = lines.role("collab.view.review.plan.lines");
        }
        if let Some((row, _)) = self.noting
            && !back
        {
            lines = lines.selected(format!("layer.plan.body.lines.l{row}"));
        }
        let mut body = ui::col().key("body").prop("grow", 1).gap(ui::Gap::Md).child(lines);
        if let Some((row, _)) = self.noting {
            let post = e.post;
            let placeholder = match back {
                true => "Why it goes back: Enter sends it back, Esc cancels".to_owned(),
                false if web => format!("A note on line {}", row + 1),
                false => format!("A note on line {}: Enter adds it, Esc drops it", row + 1),
            };
            let mut field = ui::editor()
                .key(format!("note{post}"))
                .text(self.input.text().to_owned())
                .cursor(self.input.text()[..self.input.cursor()].encode_utf16().count())
                .placeholder(placeholder)
                .variant(ui::InputVariant::Field)
                .max_lines(4u32)
                .sendable(true)
                .on_send(move |t| if back { Msg::PlanSendBack(post, t.to_owned()) } else { Msg::Send(t.to_owned()) })
                .on_focus(Msg::FocusField(PLAN_NOTE))
                .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len))
                .on_undo(Msg::Undo(self.draft_field()));
            if web {
                field = field.prop("reviewTarget", if back { "Whole plan".to_owned() } else { format!("Line {}", row + 1) });
            }
            body = body.child(field);
        }
        let with = match notes.len() {
            0 => String::new(),
            1 => " · 1 note".to_owned(),
            n => format!(" · {n} notes"),
        };
        // what to do now, in one line
        let step = match &self.noting {
            Some(_) if back => "Write why it goes back, then Send back · Esc cancels",
            Some(_) => NOTE_STEP,
            None => LINE_STEP,
        };
        // in the Send back field, sending needs its text or a line's note
        let empty = back && self.input.text().trim().is_empty() && notes.is_empty();
        let mut acts = review_foot(Some(step));
        if self.review.cancellable_plans.contains(&e.post) {
            acts = acts.child(
                ui::button("Cancel plan…")
                    .key(format!("cancel{}", e.post))
                    .variant(ui::ButtonVariant::Quiet)
                    .tone(Tone::Error)
                    .disabled(self.noting.is_some())
                    .on_click(Msg::PlanCancel(e.post, None)),
            );
        }
        acts = if waiting {
            let send = ui::button(format!("Send back{with}")).key(format!("back{}", e.post)).disabled(empty).on_click(Msg::PlanVerdict(e.post, false));
            let approve = ui::button(format!("Approve{with}")).key(format!("ok{}", e.post)).on_click(Msg::PlanVerdict(e.post, true));
            // Enter in its field sends it back. The two keep their places:
            // a second press on Send back must not find Approve there.
            if back {
                acts.child(send.keys(vec!["enter"]).variant(ui::ButtonVariant::Primary)).child(approve)
            } else {
                acts.child(send).child(approve.variant(ui::ButtonVariant::Primary))
            }
        } else {
            let send = ui::button(format!("Send notes{with}")).key("notes").disabled(notes.is_empty()).on_click(Msg::PlanNotes);
            acts.child(send.variant(ui::ButtonVariant::Primary))
        };
        if let Some(closed) = self.closed_plan(e.post) {
            body = body.child(ui::text(closed));
        }
        let mut panel = ui::overlay()
            .key("plan")
            .head(format!("Plan · @{} · #{}", e.who, e.post))
            .size(ui::OverlaySize::Full)
            .modal(true)
            .prop("actions", serde_json::json!({"outside": "close"}))
            .on_action("close", Msg::ClosePanel)
            .child(body)
            .foot(acts)
            .end(close_x(self.noting.is_none()));
        if web {
            use crate::store::PlanStep;
            panel = panel.role("collab.view.review.plan").prop("actor", self.member_mark(&e.who)).prop("reviewTitle", format!("Plan #{}", e.post));
            let state = match self.review.closed_plans.get(&e.post) {
                Some(PlanStep::Cancelled) => Some("cancelled"),
                Some(PlanStep::Replaced(_)) => Some("replaced"),
                _ if waiting => Some("yours"),
                _ => self.review.plan_verdicts.get(&e.post).map(|&ok| if ok { "approved" } else { "back" }),
            };
            if let Some(state) = state {
                panel = panel.prop("reviewState", state);
            }
        }
        Some(panel.into())
    }

    /// Esc in the note's field, or the panel closed: no note, the draft back.
    pub(crate) fn drop_note(&mut self) {
        if let Some((_, draft)) = self.noting.take() {
            self.input.set(draft);
        }
    }

    pub(super) fn read_branch(
        root: &Path,
        head: &str,
        members: &[(String, PathBuf)],
        merges: &[(String, crate::store::About)],
        stop: &AtomicBool,
    ) -> Option<BranchLog> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let stopped = || stop.load(Ordering::Relaxed) || Instant::now() >= deadline;
        if stopped() {
            return None;
        }
        // Unlike a short-output Git read, status can exceed a pipe's buffer.
        let git = |dir: &Path, args: &[&str]| super::branch_preview::git(dir, args, false, &stopped).ok();
        let out = git(root, &["log", "-20", "--format=%H%x1f%h%x1f%an%x1f%ct%x1f%s"]).unwrap_or_default();
        let mut commits: Vec<Commit> = out
            .lines()
            .filter_map(|l| {
                let mut f = l.splitn(5, '\x1f').map(str::to_owned);
                Some(Commit { full: f.next()?, short: f.next()?, who: f.next()?, when: f.next()?, subject: f.next()? })
            })
            .collect();
        // whose each is: every git author is the person, but collab's merge
        // notices say whose branch brought which commits
        let mut left = commits.len();
        for (m, about) in merges {
            if left == 0 || stopped() {
                break;
            }
            // whose, from what it is about; from its text before collab kept that
            let Some((who, range)) = m
                .strip_prefix("merged ")
                .and_then(worktree::branch_member)
                .and_then(|r| r.split_once(" into "))
                .and_then(|(w, r)| Some((about.actor.as_deref().unwrap_or(w), r.split_once(" (")?.1.split_once(')')?.0)))
            else {
                continue;
            };
            let brought = git(root, &["rev-list", range]).unwrap_or_default();
            let mut listed = false;
            for h in brought.lines() {
                if let Some(commit) = commits.iter_mut().find(|commit| commit.full == h) {
                    listed = true;
                    if !commit.who.starts_with('@') {
                        commit.who = format!("@{who}");
                        left -= 1;
                    }
                }
            }
            // a merge older than every listed commit: the rest are older still,
            // even with a commit no merge brought among them
            if !listed && !brought.is_empty() {
                break;
            }
        }
        // what each member changed and did not commit yet
        let mut dirty = HashMap::new();
        for (name, dir) in members {
            if stopped() {
                return None;
            }
            if let Some(out) = git(dir, &["status", "--porcelain"]) {
                dirty.insert(name.clone(), out.lines().count());
            }
        }
        // the main checkout's own state in the head
        let status = git(root, &["status", "--porcelain=v2", "--branch"])?;
        (!stopped()).then(|| (commits, dirty, checkout_state(head, &status)))
    }

    /// A newer request replaces the queued one. Wait for the old Git
    /// processes to stop before starting the next read.
    pub(in crate::app) fn refresh_branch(&mut self) {
        if !matches!(self.panel, Some((Panel::Branch, _))) {
            return;
        }
        self.stop_branch_read();
        self.review.branch_next = true;
        self.start_branch_read();
    }

    fn start_branch_read(&mut self) {
        if self.review.branch_stop.is_some() || !std::mem::take(&mut self.review.branch_next) {
            return;
        }
        let mut merges = Vec::new();
        let _ = self.hub.write(|s| s.merges(40, &mut merges));
        let members: Vec<_> = self.agents.iter().filter(|a| !a.removed).map(|a| (a.name.clone(), a.dir.clone())).collect();
        let (root, head) = (self.paths.root.clone(), self.head.clone());
        let stop = Arc::new(AtomicBool::new(false));
        self.review.branch_stop = Some(stop.clone());
        let read = move || Self::read_branch(&root, &head, &members, &merges, &stop);
        let Some(tx) = self.tx.clone() else {
            // A static screen fixture does not have an event loop.
            return self.branch_read_ready(read());
        };
        if crate::platform::log::spawn(thread::Builder::new().name("branch status".into()), move || {
            let _ = tx.send(Ev::BranchRead(read()));
        })
        .is_err()
        {
            self.branch_read_ready(None);
        }
    }

    pub(in crate::app) fn branch_read_ready(&mut self, log: Option<BranchLog>) {
        let active = self.review.branch_stop.take();
        if matches!(self.panel, Some((Panel::Branch, _))) {
            if active.is_some_and(|stop| !stop.load(Ordering::Relaxed)) {
                self.log = log;
                if !self.review.branch_query.is_empty() {
                    self.sync_branch_search();
                }
            }
            self.start_branch_read();
        } else {
            self.stop_branch_read();
        }
    }

    pub(crate) fn stop_branch_read(&mut self) {
        self.review.branch_next = false;
        if let Some(stop) = &self.review.branch_stop {
            stop.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn branch_reading(&self) -> bool {
        self.review.branch_next || self.review.branch_stop.as_ref().is_some_and(|stop| !stop.load(Ordering::Relaxed))
    }

    /// The branch seg's click: open the panel and start the read, or close it.
    pub(in crate::app) fn open_branch(&mut self) {
        if self.panel.is_some_and(|(p, _)| p == Panel::Branch) {
            self.panel = None;
            self.stop_branch_preview(false);
            self.stop_branch_read();
            return;
        }
        // whose each pull request is: on GitHub every one is the person's
        let mut said = Vec::new();
        let _ = self.hub.write(|s| s.prs(20, &mut said));
        // a pull request said twice is one row: its number is the row's id,
        // and tern draws rows of one id over each other
        let mut seen = std::collections::HashSet::new();
        self.review.prs = said
            .into_iter()
            .filter_map(|(body, at, about)| {
                let (who, rest) = body.strip_prefix('@')?.split_once(" opened PR #")?;
                let who = about.actor.as_deref().unwrap_or(who);
                let (n, url) = rest.split_once(": ")?;
                // unix seconds, said short as the commits' are
                let when = at.map_or(String::new(), |t| t.timestamp().to_string());
                Some([n.to_owned(), who.to_owned(), url.to_owned(), when])
            })
            .filter(|p| seen.insert(p[0].clone()))
            .collect();
        // each one's title and state from gh, in the background: one merged or
        // closed is not read again, nor one still being read; each shows as
        // soon as it is read; without gh the rows stay as they are
        let urls: Vec<String> = self
            .review
            .prs
            .iter()
            .map(|p| p[2].clone())
            .filter(|u| !self.review.pr_reading.contains(u) && self.review.pr_seen.get(u).is_none_or(|(_, s)| s == "OPEN"))
            .collect();
        if let Some(tx) = self.tx.clone().filter(|_| !urls.is_empty()) {
            self.review.pr_reading.extend(urls.iter().cloned());
            let root = self.paths.root.clone();
            let _ = self.event_workers.spawn("prs", move |stop| {
                for url in urls {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let read = crate::harness::provider::external_output(
                        std::process::Command::new("gh")
                            .args(["pr", "view", &url, "--json", "title,state", "--jq", r#".state + "\t" + .title"#])
                            .current_dir(&root),
                        &stop,
                        crate::app::refs::READ_LIMIT,
                    )
                    .ok()
                    .and_then(|bytes| {
                        let out = String::from_utf8(bytes).ok()?;
                        let (state, title) = out.trim_end().split_once('\t')?;
                        Some((title.to_owned(), state.to_owned()))
                    });
                    let _ = tx.send(Ev::Pr(url, read));
                }
            });
        }
        self.panel = Some((Panel::Branch, 0));
        self.log = None;
        self.refresh_branch();
        // the first member's change in the preview, as the picker opens on it
        self.review.branch_all = false;
        self.review.branch_query.clear();
        self.diff = None;
        let first = self.agents.iter().find(|a| !a.removed).map(|a| format!("m:{}", a.name)).unwrap_or_default();
        self.pick_branch_row(&first);
    }

    /// The Branch panel, as tern's picker: the
    /// members' branches, the main checkout's last commits (the first few,
    /// "N more" for the rest) and the pull requests members opened, each a
    /// row of an avatar or icon, badges for its state and aligned columns
    /// for whose and when; the picked one's change, or a pull request's
    /// summary, in the preview beside; Merge for a branch that waits.
    pub(super) fn branch_picker(&self) -> Node<Msg> {
        use std::collections::BTreeMap;
        use ui::{BadgeSpec, OrderEntry, PickerAction, PickerColumn, PickerItem, Tone};
        let (commits, dirty, head) = match &self.log {
            Some((c, d, h)) => (c.as_slice(), Some(d), h.as_str()),
            None => (&[][..], None, self.head.as_str()),
        };
        let now = chrono::Utc::now().timestamp();
        let age = |at: &str| at.parse::<i64>().map_or(String::new(), |t| short_age(now - t));
        let badge = |text: String, tone: Tone| BadgeSpec::new(text).tone(tone);
        fn facts<const N: usize>(pairs: [(&str, String); N]) -> BTreeMap<String, serde_json::Value> {
            pairs.into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.to_owned(), serde_json::Value::String(v))).collect()
        }
        let ready = self.hub.ready();
        let mut items = Vec::new();
        let mut order = Vec::new();
        // the members' branches: what each did, ahead and behind, not committed, ready
        let searching = !self.review.branch_query.is_empty();
        let members: Vec<_> = self.agents.iter().filter(|a| !searching && !a.removed).collect();
        if !searching {
            order.push(OrderEntry::Group { group: "members".into(), label: "Members".into(), count: Some(members.len() as u64) });
        }
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let tasks: Vec<_> = board.lines().filter_map(board_item).collect();
        for a in members {
            let id = format!("m:{}", a.name);
            let me = format!("@{}", a.name);
            let mut item = PickerItem::new(&id, me.clone());
            // what it works on, not its branch, which is its tooltip:
            // the task it holds, else the one it reviews
            let held: Vec<_> = tasks.iter().filter(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str())).collect();
            let reviews = tasks.iter().find(|(_, state, _)| state.ends_with(&format!("in review by {me}")));
            let holds = held.first();
            item.detail = Some(
                match (holds, reviews) {
                    // more than one: how many more
                    (Some((n, _, title)), _) if held.len() > 1 => format!("task {n} · {} +{}", part_of(title).1, held.len() - 1),
                    (Some((n, _, title)), _) => format!("task {n} · {}", part_of(title).1),
                    (None, Some((n, state, _))) => format!("reviews task {n} of {}", state.split(',').next().unwrap_or_default()),
                    (None, None) => "no task".into(),
                }
                .into(),
            );
            // the tooltip: its branch, then each task it holds and the one it
            // reviews in full, as a narrow row cuts the detail short
            let mut tip = worktree::branch(&a.name).to_string();
            for (n, _, title) in &held {
                tip.push_str(&format!("\ntask {n} · {}", part_of(title).1));
            }
            if let Some((n, state, _)) = reviews {
                tip.push_str(&format!("\nreviews task {n} of {}", state.split(',').next().unwrap_or_default()));
            }
            item.title = Some(tip);
            if let Some((_, by)) = holds.and_then(|(_, state, _)| state.split_once(", in review by ")) {
                item.badges.push(badge(format!("review {by}"), Tone::Info));
            }
            // one it holds and one it reviews: the review as a badge
            if let (Some(_), Some((n, _, _))) = (holds, reviews) {
                item.badges.push(badge(format!("reviews {n}"), Tone::Info));
            }
            item.mark = Some(self.member_mark(&a.name));
            let (ahead, behind) = self.branches.get(&a.name).copied().unwrap_or_default();
            if ahead > 0 {
                item.badges.push(badge(format!("↑{ahead}"), Tone::Success));
            }
            if behind > 0 {
                item.badges.push(badge(format!("↓{behind}"), Tone::Warning));
            }
            let edited = dirty.and_then(|d| d.get(&a.name)).copied();
            if let Some(n) = edited.filter(|&n| n > 0) {
                item.badges.push(badge(format!("{n} edited"), Tone::Warning));
            }
            if ready.iter().any(|(n, _)| *n == a.name) {
                item.badges.push(badge("ready".into(), Tone::Success));
            }
            if item.badges.is_empty() && edited == Some(0) {
                // a state, not whose: by its name, not in the who column
                item.badges.push(badge("up to date".into(), Tone::Muted));
            }
            order.push(OrderEntry::Item(id));
            items.push(item);
        }
        // the main checkout's last commits: whose, which task, how long ago
        let shown = if searching { commits.len() } else { self.commits_shown(commits.len()) };
        let matches = commits[..shown].iter().filter(|commit| self.branch_commit_matches(commit));
        let count = if searching { matches.clone().count() } else { commits.len() };
        if !searching || count > 0 {
            order.push(OrderEntry::Group { group: "commits".into(), label: "Recent commits".into(), count: Some(count as u64) });
        }
        for Commit { short, who, when, subject, .. } in matches {
            let id = format!("c:{short}");
            let (subject, task) = commit_parts(subject);
            let mut item = PickerItem::new(&id, subject);
            item.icon = Some("git-commit".into());
            item.facts = facts([("sha", short.clone()), ("who", task.map_or_else(|| who.clone(), |t| format!("{who} · {t}"))), ("when", age(when))]);
            item.title = Some(short.clone());
            order.push(OrderEntry::Item(id));
            items.push(item);
        }
        if shown < commits.len() {
            let mut more = PickerItem::new("c:more", format!("{} more", commits.len() - shown));
            more.icon = Some("chevron-down".into());
            order.push(OrderEntry::Item("c:more".into()));
            items.push(more);
        }
        // the pull requests members opened, out on GitHub: last
        if !searching && !self.review.prs.is_empty() {
            order.push(OrderEntry::Group { group: "prs".into(), label: "Pull requests".into(), count: Some(self.review.prs.len() as u64) });
        }
        for [n, who, url, when] in self.review.prs.iter().filter(|_| !searching) {
            let id = format!("p:{n}");
            let (title, state) = self.pr_said(url, who);
            let mut item = PickerItem::new(&id, if title.is_empty() { format!("#{n}") } else { format!("#{n} {title}") });
            item.icon = Some("git-pull-request".into());
            if !state.is_empty() {
                let tone = match state.as_str() {
                    "open" => Tone::Success,
                    "merged" => Tone::Accent,
                    _ => Tone::Error,
                };
                item.badges.push(badge(state, tone));
            }
            item.facts = facts([("who", format!("@{who}")), ("when", age(when))]);
            item.title = Some(url.clone());
            order.push(OrderEntry::Item(id));
            items.push(item);
        }
        let columns = vec![
            PickerColumn {
                id: "sha".into(),
                format: Some(ui::ColumnFormat::Dim),
                priority: Some(3.0),
                min: commits.iter().map(|commit| commit.short.len() as u32).max(),
                ..Default::default()
            },
            PickerColumn { id: "who".into(), priority: Some(2.0), ..Default::default() },
            PickerColumn { id: "when".into(), format: Some(ui::ColumnFormat::Dim), priority: Some(1.0), min: Some(3), ..Default::default() },
        ];
        // Merge for a branch that waits for it, GitHub for a pull request
        let mut actions = Vec::new();
        if let Some(name) = self.branch_pick.strip_prefix("m:").filter(|n| ready.iter().any(|(r, _)| r == n)) {
            actions.push(PickerAction { id: "merge".into(), label: Some(format!("Merge @{name}")), primary: Some(true), ..Default::default() });
        }
        let (name, state) = head.split_once(" · ").unwrap_or((head, ""));
        let reading = self.branch_reading();
        let state = if reading { "Reading changes…" } else { state };
        let rows = items.len();
        let count = format!("{rows} {}", if rows == 1 { "row" } else { "rows" });
        let meta = if state.is_empty() { count } else { format!("{state} · {count}") };
        let picker = ui::picker()
            .key("branch")
            .role("collab.branch")
            .size(ui::PickerSize::Screen)
            .preview(ui::PickerPreview::None)
            .title("History")
            // no head row of its own: the panel's head has the close button
            .prop("search", "list")
            .prop("query", self.review.branch_query.clone())
            .prop("placeholder", "Search commit id")
            .noun("rows")
            .items(items)
            .order(order)
            .columns(columns)
            .selected(self.branch_pick.clone())
            .actions(actions)
            .on_select(|id| Msg::BranchPick(id.to_owned()))
            .on_activate(|id| Msg::BranchPick(id.to_owned()))
            .on_action("clear", Msg::BranchClearSearch)
            .on_action("merge", Msg::BranchMerge)
            .on_action("close", Msg::ClosePanel);
        // Give the list 42 cells and the diff 60. Leave room for the divider
        // and both pane bodies' padding before putting them side by side.
        let narrow = self.surface.cols != 0 && self.surface.cols < 110;
        let (dir, min) = if narrow {
            (ui::SplitDir::Col, [ui::Extent::Lines(5.0), ui::Extent::Lines(3.0)])
        } else {
            (ui::SplitDir::Row, [ui::Extent::Ch(42.0), ui::Extent::Ch(60.0)])
        };
        let web = self.surface.browser;
        let body: Node<Msg> = if web && rows == 0 && !searching {
            ui::empty(if reading { "Reading changes…" } else { crate::app::empty::BRANCHES }).key("none").into()
        } else {
            let detail = ui::scroll().key(self.branch_scroll_key()).grow(1.0).child(self.branch_preview());
            ui::split()
                .key("branch-split")
                .dir(dir)
                .sizes(vec![0.4, 0.6])
                .min(ui::PaneMin::Each(min.map(Some).to_vec()))
                .grow(1.0)
                .child(picker)
                .child(detail)
                .into()
        };
        ui::overlay()
            .key("branch-screen")
            .role(screen_role!(self.surface.browser, "app.screen"))
            .size(ui::OverlaySize::Full)
            .modal(true)
            .head(if web && name.is_empty() { "Branches".to_owned() } else { name.to_owned() })
            .icon("git-branch")
            .meta(meta)
            .prop("actions", serde_json::json!({"outside": "close"}))
            .on_action("close", Msg::ClosePanel)
            .child(body)
            .end(close_x(true))
            .into()
    }

    pub(super) fn branch_scroll_key(&self) -> String {
        format!("change:{}", self.branch_pick)
    }

    pub(in crate::app) fn branch_commit_matches(&self, commit: &Commit) -> bool {
        commit.full.starts_with(&self.review.branch_query)
    }

    pub(in crate::app) fn sync_branch_search(&mut self) {
        let commits = self.log.as_ref().map_or(&[][..], |log| log.0.as_slice());
        let shown = if self.review.branch_query.is_empty() { self.commits_shown(commits.len()) } else { commits.len() };
        let mut matching = commits[..shown].iter().filter(|commit| self.branch_commit_matches(commit));
        if let Some(picked) = self.branch_pick.strip_prefix("c:")
            && matching.clone().any(|commit| commit.short == picked)
        {
            return;
        }
        let pick = matching.next().map_or_else(String::new, |commit| format!("c:{}", commit.short));
        if self.branch_pick != pick {
            self.pick_branch_row(&pick);
        }
    }

    pub(super) fn picked_commit(&self) -> Option<&Commit> {
        let short = self.branch_pick.strip_prefix("c:")?;
        self.log.as_ref()?.0.iter().find(|commit| commit.short == short)
    }

    /// The Branch picker's preview: the picked branch's or commit's change,
    /// file by file, or a pull request's summary with its link.
    fn branch_preview(&self) -> Node<Msg> {
        if self.branch_pick.is_empty() && !self.review.branch_query.is_empty() {
            return ui::empty("No matching commits").key("content").into();
        }
        if let Some(n) = self.branch_pick.strip_prefix("p:") {
            let Some([_, who, url, _]) = self.pr(n) else { return ui::empty("").key("content").into() };
            let (title, state) = self.pr_said(url, who);
            return ui::col()
                .key("content")
                .gap(ui::Gap::Sm)
                .child(ui::text(ui::span(format!("#{n} {title}")).style(ui::Token::Strong)).key("title"))
                .child(ui::text(if state.is_empty() { format!("@{who}") } else { format!("@{who} · {state}") }).key("who"))
                .child(ui::text(ui::span(url.clone()).href(url.clone())).key("url"))
                .into();
        }
        let commit = self.picked_commit();
        let mut content = ui::col().key("content").gap(ui::Gap::Md);
        if let Some(commit) = commit {
            let (_, task) = commit_parts(&commit.subject);
            let age = commit.when.parse::<i64>().map_or(String::new(), |at| short_age(chrono::Utc::now().timestamp() - at));
            let mut meta = commit.who.clone();
            if let Some(task) = task {
                meta.push_str(" · ");
                meta.push_str(task);
            }
            if !age.is_empty() {
                meta.push_str(" · ");
                meta.push_str(&age);
            }
            content = content.child(
                ui::col().key("commit").gap(ui::Gap::Sm).child(ui::text(ui::span(commit.subject.clone()).style(ui::Token::Strong)).key("subject")).child(
                    ui::row()
                        .key("meta")
                        .gap(ui::Gap::Sm)
                        .prop("wrap", true)
                        .child(
                            ui::button(commit.short.clone())
                                .key("sha")
                                .size(ui::ButtonSize::Sm)
                                .prop("title", "Copy commit id")
                                .prop("aria", "Copy commit id")
                                .on_click(Msg::CopyCommit(commit.full.clone())),
                        )
                        .child(ui::text(ui::span(meta).style(ui::Token::Dim)).key("details")),
                ),
            );
        }
        let files = self.diff.as_ref().map_or(&[][..], |d| d.2.as_slice());
        let empty = || if self.branch_pick.starts_with("m:") { "Nothing changed against the main checkout" } else { "This commit changes no file" };
        if let Some(note) = self.branch_preview_note().or_else(|| files.is_empty().then(empty)) {
            return if commit.is_some() { content.child(ui::empty(note).key("state")).into() } else { ui::empty(note).key("content").into() };
        }
        // each file's name over its change
        let diffs = files.iter().enumerate().map(|(i, (path, patch, lines))| {
            let name = ui::text(vec![ui::span(path.clone()).style(ui::Token::Path), ui::span(format!("  {lines}")).style(ui::Token::Dim)]).key("name");
            let name = if self.surface.browser { name.role("collab.view.review.path") } else { name };
            ui::col().key(i).gap(ui::Gap::Sm).child(name).child(ui::diff().key("d").text(patch.clone()).path(path.clone()))
        });
        content.children(diffs).into()
    }

    /// The Diff panel: the files at the left with their +/− lines, the
    /// picked one's diff at the right, Approve and Send back under them.
    pub(super) fn diff_panel(&self) -> Option<Node<Msg>> {
        let (id, head, files, pick) = self.diff.as_ref()?;
        let paths: Vec<_> = files.iter().map(|(path, ..)| path.clone()).collect();
        let task = *id;
        let web_task = task.filter(|_| self.surface.browser);
        let notes = self.notes.iter().filter(|note| Some(note.task) == task);
        let caption = head.clone();
        let items = files.iter().enumerate().map(|(n, (path, _, lines))| {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let item = ui::item(name.to_owned()).key(n).detail(dir.to_owned()).value(lines.clone());
            if web_task.is_some() && notes.clone().any(|note| note.path == *path) { item.prop("icon", "pen") } else { item }
        });
        let list = ui::list().key("files").selected(format!("layer.diff.body.split.files.{pick}")).children(items).on_select(move |s| {
            s.rsplit('.')
                .next()
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| paths.get(n))
                .map_or(Msg::Ignore, |path| Msg::DiffPath(task, caption.clone(), path.clone()))
        });
        let mut note_line = None;
        let shown: Node<Msg> = match (files.get(*pick), task) {
            // a task in review's lines, as omp's code review: a click on
            // one writes a note on it, shown under it
            (Some((path, patch, _)), Some(task)) => {
                let target = std::sync::Arc::new(DiffTarget { task, path: path.clone(), patch: patch.clone() });
                let mut items: Vec<Node<Msg>> = Vec::new();
                let file_notes = notes.clone().filter(|x| x.path == *path);
                for (n, (mark, num, text)) in patch_rows(patch).into_iter().enumerate() {
                    let Some(num) = num else {
                        items.push(ui::item(vec![Span::new(text).style("mono")]).key(format!("r{n}")).disabled(true).prop("tone", "info").into());
                        continue;
                    };
                    let tone = match mark {
                        '+' => "toolDiffAdded mono",
                        '-' => "toolDiffRemoved mono",
                        _ => "toolDiffContext mono",
                    };
                    let label = vec![Span::new(format!("{mark} ")).style(tone), Span::new(text).style("mono")];
                    if self.noting.as_ref().is_some_and(|(row, _)| *row == n) {
                        note_line = Some(num);
                    }
                    // its own click: the list's select reaches collab only with the next key
                    items.push(
                        ui::item(label)
                            .key(format!("l{n}"))
                            .value(vec![Span::new(num.to_string()).style("muted mono")])
                            .on_click(Msg::DiffLine(target.clone(), n))
                            .into(),
                    );
                    for note in file_notes.clone().filter(|x| x.row == n) {
                        items.push(
                            ui::item(note.text.clone()).key(format!("n{n}.{}", items.len())).disabled(true).prop("icon", "pen").prop("tone", "warning").into(),
                        );
                    }
                }
                let mut lines = ui::list().key("lines").role(screen_role!(self.surface.browser, "review.diff")).prop("grow", 1).children(items);
                if let Some((row, _)) = self.noting {
                    lines = lines.selected(format!("layer.diff.body.split.lines.l{row}"));
                }
                lines.into()
            }
            (Some((path, patch, _)), None) => {
                ui::scroll().key("patch").prop("grow", true).child(ui::diff().key("d").text(patch.clone()).path(path.clone())).into()
            }
            (None, _) => {
                let empty = ui::empty(crate::app::empty::DIFF).key("none");
                if web_task.is_some() { empty.prop("icon", "diff").into() } else { empty.into() }
            }
        };
        // As in Branch: in a narrow window the files go over the diff, not beside it.
        let dir = if self.surface.cols != 0 && self.surface.cols < 110 { ui::SplitDir::Col } else { ui::SplitDir::Row };
        let split = ui::split().key("split").dir(dir).sizes(vec![0.28, 0.72]).prop("grow", 1).child(list).child(shown);
        let mut body = ui::col().key("body").prop("grow", 1).gap(ui::Gap::Md).child(split);
        // the note on the line picked, Enter adds it
        if let (Some((row, _)), Some((path, patch, _))) = (&self.noting, files.get(*pick)) {
            let num = if task.is_some() { note_line } else { patch_rows(patch).get(*row).and_then(|r| r.1) };
            let at = num.map_or(String::new(), |n| format!("{path}:{n}"));
            let mut field = ui::editor()
                .key("note")
                .text(self.input.text().to_owned())
                .cursor(self.input.text()[..self.input.cursor()].encode_utf16().count())
                .placeholder(format!("A note on {at}: Enter adds it, Esc drops it"))
                .variant(ui::InputVariant::Field)
                .max_lines(4u32)
                .sendable(true)
                .on_send(|t| Msg::Send(t.to_owned()))
                .on_focus(Msg::FocusField(NOTE))
                .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len))
                .on_undo(Msg::Undo(self.draft_field()));
            if web_task.is_some() {
                field = field.placeholder(format!("A note on {at}")).prop("reviewTarget", at);
            }
            body = body.child(field);
        }
        // a task in review's verdict; a commit has none. Its notes go with
        // the note the composer then asks for
        let review = web_task.and_then(|id| self.task_review(id));
        let acts = task.map(|id| {
            let noted = notes.count();
            let with = match noted {
                0 => String::new(),
                1 => " · 1 note".to_owned(),
                n => format!(" · {n} notes"),
            };
            let approve = ui::button(format!("Approve{with}")).key("ok").on_click(Msg::Review(id, "ok".into()));
            let back = ui::button(format!("Send back{with}")).key("back").on_click(Msg::Review(id, "back".into()));
            let step = if self.noting.is_some() { NOTE_STEP } else { LINE_STEP };
            review_foot((!files.is_empty()).then_some(step)).child(back).child(approve.variant(ui::ButtonVariant::Primary))
        });
        let mut panel = ui::overlay()
            .key("diff")
            .head(format!("{head} · {} file{}", files.len(), if files.len() == 1 { "" } else { "s" }))
            .size(ui::OverlaySize::Full)
            .modal(true)
            .prop("actions", serde_json::json!({"outside": "close"}))
            .on_action("close", Msg::ClosePanel)
            .child(body)
            .end(close_x(self.noting.is_none()));
        if let Some(acts) = acts {
            panel = panel.foot(acts);
        }
        if let Some(id) = web_task {
            panel = panel.role("collab.view.review.task").prop("reviewTitle", format!("Task {id}"));
            if let Some(review) = review {
                panel = panel
                    .prop("actor", self.member_mark(&review.owner))
                    .prop("reviewSubject", review.title.clone())
                    .prop("reviewState", review.web_state(&self.opts.human))
                    .prop("meta", if files.is_empty() { "0 files +0 −0" } else { &review.summary });
                if let Some(reviewer) = &review.reviewer {
                    panel = panel.prop("reviewer", reviewer.clone());
                }
            }
        }
        Some(panel.into())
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
