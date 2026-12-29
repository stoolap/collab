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

//! The Stoolap side: the schema and one session's prepared statements.
//!
//! Every connection gets its own `Session` on a `Database::clone()` of the
//! one engine, so each has its own executor and transaction state. All SQL is
//! prepared once per session; rows are read in place with `advance()` and
//! `current_row()`, never cloned. Each statement is the cheapest form measured
//! by `examples/sql.rs` (allocations and instructions per call).
//!
//! Message and task ids come from the hub, which inserts them one at a time:
//! cheaper than AUTO_INCREMENT with RETURNING.

use std::collections::HashMap;
use std::fmt::Write;

use serde_json::value::RawValue;
use stoolap::{Database, Result, Row, Rows, Statement, Value};

use crate::openai_accounting::{Usage, pricing::Ledger};

mod asks;
mod mcp_offers;
mod member_palette;
pub(crate) mod open_questions;
pub(crate) use mcp_offers::{ACP_CALL, acp_scope};
pub use mcp_offers::{Offered, mcp_calls, move_calls};
mod openai;
pub(crate) use openai::{CallClass, ToolCall, ToolCalls, effort_item, effort_of};
pub(crate) mod openai_migration;
#[cfg(test)]
mod openai_plans;
pub mod openai_retention;
pub(crate) mod performance;
mod plan_delegation;
mod project_check;
mod query;
pub(crate) mod questions;
pub(crate) mod receipts;
pub(crate) mod refusals;
mod report;
mod schema;
pub mod task_context;
mod task_effort;
mod task_panel;
mod tasks;
pub(crate) use openai_migration::backup::BACKUP;
pub(crate) use plan_delegation::PLAN_MEMBER;
pub(crate) use project_check::CheckOffer;
pub(crate) use questions::QuestionDelivery;
pub(crate) use receipts::{Receipt, ReceiptKind, ReceiptLine, ReceiptResult, ReceiptRows};
pub use report::{ReportBatch, ReportTask};
#[cfg(test)]
use schema::SCHEMA;
pub use schema::{MESSAGES_WARN, create, init_schema, table_rows};
pub(crate) use task_effort::{TaskEffort, changed_effort, effort_change, effort_refused, effort_value, take_effort, task_criteria, task_effort, with_effort};
pub use task_panel::{PanelTask, PanelTaskDetail, PanelTaskEvent, PanelTaskStage, PanelTasks};
pub(crate) use tasks::DeliveryCommands;
pub(crate) use tasks::{
    DROP_QUICK, IDLE_TASK_ADVISOR, IDLE_TASK_WAKE, NewQuick, PR_WAIT_CHANGE, PrObservation, QUICK_TAKEN, TaskWait, WAIT_RELEASE, WAIT_REPLY, WaitTarget,
};
pub(crate) use tasks::{NO_COMMIT_CHECK_END, NO_COMMIT_END, PR_APPROVAL_END, PR_APPROVAL_START, finished_without_commit};
pub(crate) use tasks::{PlanState, PlanStep, PrWaits, TapeNotice};
pub use tasks::{TaskState, task_states};

macro_rules! board_sql {
    ($extra:literal) => {
        concat!(
            "SELECT id, status, owner, title, reviewer, parent, pr, due, w.target_task, w.question",
            $extra,
            " FROM tasks LEFT JOIN task_waits w ON w.task = tasks.id \
             WHERE status = 'open' OR status = 'claimed' OR status = 'review' OR status = 'scheduled' ORDER BY COALESCE(parent, id), id"
        )
    };
}
const BOARD: &str = board_sql!(", w.reply, CASE WHEN w.reply IS NOT NULL THEN tasks.author END, tasks.follows");
const BOARD_BEFORE_FOLLOWS: &str = board_sql!(", w.reply, CASE WHEN w.reply IS NOT NULL THEN tasks.author END");
const BOARD_LEGACY: &str = board_sql!("");

pub use crate::names::SYSTEM;

/// The name the recaps' usage is kept under in `turns`: no member's, as a
/// member's name has no parenthesis (`hub::valid_name`).
pub const RECAP: &str = "(recap)";
/// The kind of a message from a member of another project (its author is a
/// `names::foreign_author`). It is no one's word of this group: it wakes the
/// members it names and approves, answers and opens nothing. The numbers in
/// it are of the other project.
pub const FOREIGN: &str = "external";
/// The kind of collab's record of a member's message to another project.
pub(crate) const SENT: &str = "sent";

/// Whether the numbers in a message of `kind` can be another project's: they
/// name no task and no message here.
pub(crate) fn outside_numbers(kind: &str) -> bool {
    matches!(kind, FOREIGN | SENT)
}

/// The kind of a message that holds the result of the person's `$` command.
/// They are its author, but it is not their word: it wakes no one and
/// answers nothing, and the stream shows the command's own card.
pub(crate) const SHELL: &str = "shell";
/// The step of a `SHELL` message for the advisors alone.
pub(crate) const SHELL_ADVISOR: &str = "shell.advisor";
/// The step of a `SHELL` message for every member.
pub(crate) const SHELL_ALL: &str = "shell.all";
const MOVED_OPENAI_TABLES: [&str; 8] =
    ["openai_items", "openai_prompts", "openai_requests", "openai_web", "calls", "openai_session_summary", "openai_rejected_images", "openai_tool_calls"];
const WEB_OFFER: &str = "INSERT INTO openai_web (sign_in, state, session) VALUES ($1, 'trying', $2)";
const WEB_STATE: &str = "SELECT state, session FROM openai_web WHERE sign_in = $1";
const WEB_TOOK: &str = "UPDATE openai_web SET state = 'ok' WHERE sign_in = $1 AND state = 'trying'";
const WEB_REFUSE: &str = "UPDATE openai_web SET state = 'refused', why = $2 WHERE sign_in = $1";
const WEB_ADD_REFUSAL: &str = "INSERT INTO openai_web (sign_in, state, why) VALUES ($1, 'refused', $2)";
const API_SPEND: &str = "SELECT name, model, api, COUNT(*), SUM(input), SUM(CASE WHEN cached > input THEN input ELSE cached END), SUM(output), MAX(input), tier \
                         FROM openai_requests GROUP BY name, model, api, tier";

/// The tasks not finished.
macro_rules! held {
    () => {
        "SELECT id FROM tasks WHERE status IN ('open', 'claimed', 'review')"
    };
}
const HELD: &str = held!();
/// The claims, give-backs, dones and send-backs of the tasks not finished,
/// and of every other task since the first of those claims: what each of
/// their owners, now and before, worked on meanwhile
/// (Session::held_claims). One read at a start: `messages` has no index
/// on kind or task, so it scans it.
const HELD_EVENTS: &str = concat!(
    "SELECT task, kind, step, actor, whom, at FROM messages WHERE (kind IN ('claim', 'assign', 'drop', 'done') OR step IN ('review.back', 'check.back')) AND (task IN (",
    held!(),
    ") OR id >= (SELECT MIN(id) FROM messages WHERE kind IN ('claim', 'assign') AND task IN (",
    held!(),
    "))) ORDER BY id"
);

fn move_openai_rows(table: &str) -> String {
    format!("UPDATE {table} SET session = $1 WHERE session = $2")
}

/// How long a member's own query may run, in ms.
const QUERY_MS: u64 = 10_000;

/// A message from before: who, its kind, its text and when (UTC).
pub struct Recent {
    pub id: i64,
    pub author: String,
    pub kind: String,
    pub body: String,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    pub about: About,
}

pub(crate) struct InboxSearchPost<'a> {
    pub id: i64,
    pub author: &'a str,
    pub kind: &'a str,
    pub body: &'a str,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    pub task: Option<i64>,
    pub step: &'a str,
}

/// What a notice of collab's is about: its member (the one who claimed,
/// finished, reviewed, measured or asked, or whose branch it merged or
/// did not), its task and its commit, the step it tells of and the other
/// member it concerns. Empty for a member's post, and for a notice from
/// before collab stored it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct About {
    pub actor: Option<String>,
    pub task: Option<i64>,
    pub sha: Option<String>,
    /// What came of it, where a kind has more than one outcome: done.check
    /// (a check runs first), done.review (its reviewer is woken now),
    /// done.alone (approved as it is); check.pass (its reviewer is woken),
    /// check.carry (an approval carries over a rebase), check.alone
    /// (approved, as no one reviews it), check.fail (its task's state is
    /// as it was), check.back (a rebase's fail gives its task back to its
    /// owner); assign.busy (the user's /assign came in its member's turn);
    /// review.approve,
    /// review.back, review.hand (a review handed to another member);
    /// merge.ok, merge.fail; rebase.left (a rebase's move a stop cut, its
    /// worktree's files not moved); drop.drop, drop.give, drop.quick (an advisor
    /// gets the request), drop.reopen; restart.ask,
    /// restart.wait (whose turns it waits for), restart.failed (its build),
    /// restart.giveup (it waited too long).
    pub step: Option<String>,
    /// The other member: the reviewer a done or a check's pass wakes, the
    /// owner a review goes to, the member a review is handed to, the advisor
    /// a quick request goes to, or the former owner when the user drops or reopens a task.
    pub whom: Option<String>,
    /// For a live merge or review return, the same timestamp as messages.at.
    #[serde(skip)]
    pub recorded_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl About {
    /// The notice of `actor` on `task`, at `step`.
    pub fn of(actor: &str, task: Option<i64>, step: Option<&str>) -> About {
        About { actor: Some(actor.to_owned()), task, step: step.map(str::to_owned), ..About::default() }
    }
}

/// A task's status, owner, title and the task it is part of.
pub type TaskRow = (String, Option<String>, String, Option<i64>);

const INSERT_MESSAGE: &str = "INSERT INTO messages (id, author, kind, body, actor, task, sha, step, whom) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)";
const SET_TASK_ACCEPT: &str = "UPDATE tasks SET accept = $2, review_accept = $3 WHERE id = $1";

/// A member's send-back of a task: who, at which commit, in which message.
pub struct SentBack {
    pub by: String,
    pub sha: Option<String>,
    pub msg: i64,
}

/// A task someone holds: claimed by its owner, or waiting for its review.
pub struct Held {
    pub id: i64,
    pub review: bool,
    pub owner: String,
    pub reviewer: Option<String>,
    pub title: String,
    /// done with no commit: no branch waits on it
    pub no_commit: bool,
}

/// A task's part, as the review of the task reads it.
pub struct Part {
    pub id: i64,
    pub status: String,
    pub title: String,
    /// its review's or its drop's note; empty without one
    pub note: String,
    /// its acceptance criteria, one per line
    pub accept: String,
    pub no_commit: bool,
}

/// A task's measurements by one name (poll 11).
#[derive(Clone)]
pub struct Measured {
    pub task: i64,
    pub name: String,
    pub first: f64,
    pub last: f64,
    pub unit: String,
    pub n: i64,
    /// Every value, first to last, for a chart.
    pub values: Vec<f64>,
    /// A `cost`'s last row by collab with a route in its note: the route
    /// and the value, for the budget's median.
    pub paid: Option<(Paid, f64)>,
}

/// How a member pays for what a task cost, kept in the note
/// of collab's `cost` and COST_PART rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paid {
    /// A plan: its dollars are the harness's estimate.
    Plan,
    /// An API key: real dollars.
    Api,
    /// Both, in one task or one part.
    Mixed,
    /// Not known: a Claude member before its init, a claim before a start.
    /// Its rows have no note.
    Unknown,
}

impl Paid {
    /// The note of a row it paid; none when not known.
    pub fn note(self) -> Option<&'static str> {
        match self {
            Paid::Plan => Some("plan"),
            Paid::Api => Some("api"),
            Paid::Mixed => Some("mixed"),
            Paid::Unknown => None,
        }
    }

    /// A row's note read back; Unknown for any other note.
    pub fn of(note: &str) -> Paid {
        match note {
            "plan" => Paid::Plan,
            "api" => Paid::Api,
            "mixed" => Paid::Mixed,
            _ => Paid::Unknown,
        }
    }

    /// Two spans of spend paid as `self` and `other`, as one.
    pub fn and(self, other: Paid) -> Paid {
        match (self, other) {
            (a, b) if a == b => a,
            (Paid::Unknown, _) | (_, Paid::Unknown) => Paid::Unknown,
            _ => Paid::Mixed,
        }
    }
}

/// What collab's `cost` row with `note` by `author` says of its route:
/// none for a member's row, which changes nothing; Some(None) for one of
/// collab's with no route known, which takes the task out of each median.
pub fn paid_of(name: &str, author: &str, note: &str, value: f64) -> Option<Option<(Paid, f64)>> {
    if name != "cost" || author != SYSTEM {
        return None;
    }
    let paid = Paid::of(note);
    Some((paid != Paid::Unknown).then_some((paid, value)))
}

/// Task `task`'s measurements in `all`, which is in task order.
pub fn measured_of(all: &[Measured], task: i64) -> &[Measured] {
    let from = all.partition_point(|m| m.task < task);
    let to = from + all[from..].partition_point(|m| m.task == task);
    &all[from..to]
}

pub struct Session {
    // Statements hold a weak reference to their handle, so it lives here.
    db: Database,
    api_spend: Option<std::sync::Arc<Ledger>>,
    retained: (i64, Option<At>),
    folded: Vec<(String, Option<At>)>,
    insert_msg: Statement,
    delete_msg: Statement,
    read_msgs: Statement,
    news_msgs: Statement,
    older_msgs: Statement,
    recent_msgs: Statement,
    last_msg: Statement,
    last_task: Statement,
    open_leaves: Statement,
    prs: Statement,
    merges: Statement,
    flow: Statement,
    kept_get: Statement,
    set_kept: Statement,
    kept: Statement,
    agent_add: Statement,
    agent_seen: Statement,
    set_seen: Statement,
    keep_seen: Statement,
    task_add: Statement,
    task_accept: Statement,
    set_accept: Statement,
    task_handoff: Statement,
    task_pr: Statement,
    task_author: Statement,
    last_pr: Statement,
    claim: Statement,
    task_get: Statement,
    done: Statement,
    parts: Statement,
    settled_parts: Statement,
    all_parts: Statement,
    approval: Statement,
    done_notice: Statement,
    finished: Statement,
    due_tasks: Statement,
    open_due: Statement,
    undone: Statement,
    release: Statement,
    release_scheduled: Statement,
    scheduled_for: Statement,
    board: Statement,
    held: Statement,
    review: Statement,
    reviews_of: Statement,
    set_reviewer: Statement,
    drop_task: Statement,
    drop_unfinished: Statement,
    hand_off: Statement,
    session_get: Statement,
    session_set: Statement,
    call_get: Statement,
    call_start: Statement,
    call_group: Statement,
    call_finish: Statement,
    calls_open: Statement,
    job_start: Statement,
    job_told: Statement,
    jobs_move: Statement,
    jobs_left: Statement,
    jobs_untold: Statement,
    item_add: Statement,
    items_get: Statement,
    rejected_images_get: Statement,
    rejected_images_set: Statement,
    items_drop: Statement,
    prompt_get: Statement,
    prompt_add: Statement,
    prompt_update: Statement,
    prompt_route: Statement,
    prompt_drop: Statement,
    request_add: Statement,
    tool_call_add: Statement,
    request_route: Statement,
    request_move_summary: Statement,
    request_kept: Statement,
    side_refused: Statement,
    requests_between: Statement,
    requests_in: Statement,
    turn_requests: Statement,
    last_in: Statement,
    set_done_at: Statement,
    delivery: Statement,
    pass_delivery: Statement,
    no_commit: Statement,
    passed_since_done: Statement,
    set_approved: Statement,
    approved: Statement,
    done_ats: Statement,
    passed: Statement,
    shot_given: Statement,
    measured: Statement,
    part_shots: Statement,
    part_metrics: Statement,
    metric_add: Statement,
    metric_runs: Statement,
    metric_all: Statement,
    turn_add: Statement,
    antigravity_tokens_add: Statement,
    antigravity_tokens_of: Statement,
    turns_of: Statement,
    turns_between: Statement,
    turns_used: Statement,
    turns_from: Statement,
    turn_base_of: Statement,
    turn_api_of: Statement,
    turns_spent: Statement,
    use_add: Statement,
    uses_all: Statement,
    last_done: Statement,
    done_with: Statement,
    last_review: Statement,
    plan_get: Statement,
    plan_set: Statement,
    plan_last: Statement,
    plan_next: Statement,
    last_poll: Statement,
    poll_add: Statement,
    poll_get: Statement,
    poll_close: Statement,
    poll_cards: Statement,
    vote_add: Statement,
    votes: Statement,
}

/// An OpenAI member's request to the model's service, as it ended.
pub struct Request<'a> {
    pub name: &'a str,
    pub session: &'a str,
    /// The turn's start, unix ms.
    pub turn: i64,
    /// Its place in the turn, from 0.
    pub seq: i64,
    /// turn, compact or btw.
    pub kind: &'a str,
    pub model: &'a str,
    pub effort: Option<&'a str>,
}

/// The metric that keeps what an owner spent on a task it gave back: no
/// measurement, so the views of a task's metrics leave it out.
/// collab writes it as its author, a name no member has: a member's own
/// metric of that name is a measurement as any.
pub const COST_PART: &str = "cost_part";

/// COST_PART rows: each one's task, value and route.
pub type CostParts = Vec<(i64, f64, Paid)>;

/// What came of a task in a HeldClaim.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HeldKind {
    /// A claim, or the user's /assign to a member between turns.
    Claim,
    /// The user's /assign to a member in a turn (assign.busy): its part
    /// opens as a claim's, and that turn stays with the task it had.
    Busy,
    /// Given back or dropped.
    Drop,
    Done,
    /// Sent back to its owner.
    Back,
}

pub type At = chrono::DateTime<chrono::Utc>;

/// A turn end: the member's spend in all then, and when.
pub type TurnEnd = (f64, At);

/// A claim, give-back, done or send-back (Session::held_claims).
pub struct HeldClaim {
    pub task: i64,
    pub kind: HeldKind,
    /// Its member: the owner of a task sent back.
    pub who: String,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    /// Its member's last turn end at or before it; none for a member with
    /// no turn before.
    pub before: Option<TurnEnd>,
    /// Its member's first turn end after it: the end of the turn it came
    /// in; none before a restart ended it.
    pub after: Option<TurnEnd>,
}

/// The last successful request of the main conversation.
#[derive(Default)]
pub struct LastRequest {
    pub compact: bool,
    pub tokens: [u64; 4],
    /// When the request ended, in Unix milliseconds.
    pub at: Option<i64>,
}

/// How an OpenAI member's request ended.
#[derive(Clone, Copy)]
pub struct Ended<'a> {
    pub usage: &'a Usage,
    /// The last try's HTTP status; none when no answer came.
    pub status: Option<u16>,
    /// The error's code, as the service named it, else collab's word
    /// for it; none when it went well.
    pub error: Option<&'a str>,
    pub tries: u32,
    pub ms: u64,
}

/// An OpenAI member's tool call as kept: started, with its command's group
/// (pgid, its leader's start) once known, or done with its result.
#[derive(Debug, PartialEq, Eq)]
pub enum Call {
    Started(Option<(i64, i64)>),
    Done { text: String, is_error: bool },
}

/// A call kept as started and never done: its session, its id and its
/// command's group, if kept.
pub type OpenCall = (String, String, Option<(i64, i64)>);

/// A message as stored.
pub struct Msg {
    pub id: i64,
    pub author: String,
    pub kind: String,
    pub body: String,
}

/// A poll as stored: who opened it, its question, its options one per
/// line, and whether it is still open.
pub struct Poll {
    pub author: String,
    pub question: String,
    pub options: String,
    pub open: bool,
}

pub(crate) struct OpenPoll {
    pub id: i64,
    pub author: String,
    pub question: String,
    pub options: String,
    pub voters: Vec<String>,
}

/// What `claim` and `done` found when they changed nothing.
pub enum Refusal {
    NoSuchTask,
    /// The task's status and owner; a dropped one's note says why.
    Held {
        status: String,
        owner: Option<String>,
        why: Option<String>,
    },
}

impl Session {
    pub(crate) fn database(&self) -> Database {
        self.db.clone()
    }

    pub fn new(db: Database) -> Result<Session> {
        Ok(Session {
            api_spend: None,
            retained: (0, None),
            folded: Vec::new(),
            insert_msg: db.prepare(INSERT_MESSAGE)?,
            delete_msg: db.prepare("DELETE FROM messages WHERE id = $1 AND author = $2")?,
            read_msgs: db.prepare("SELECT id, author, kind, body FROM messages WHERE id > $1 ORDER BY id LIMIT $2")?,
            news_msgs: db.prepare("SELECT id, author, kind, body, step, whom FROM messages WHERE id > $1 ORDER BY id LIMIT $2")?,
            older_msgs: db.prepare("SELECT id, author, kind, body FROM messages WHERE id < $1 ORDER BY id DESC LIMIT $2")?,
            recent_msgs: db.prepare("SELECT id, author, kind, body, at, actor, task, sha, step, whom FROM messages WHERE kind <> 'join' AND kind <> 'leave' AND kind <> 'shell' AND kind <> 'effort' ORDER BY id DESC LIMIT $1")?,
            last_msg: db.prepare("SELECT MAX(id) FROM messages")?,
            last_task: db.prepare("SELECT MAX(id) FROM tasks")?,
            open_leaves: db.prepare("SELECT COUNT(*) FROM tasks t WHERE t.status = 'open' AND (t.quick IS NULL OR t.quick = FALSE) AND NOT EXISTS (SELECT 1 FROM tasks p WHERE p.parent = t.id) AND NOT EXISTS (SELECT 1 FROM task_waits w WHERE w.task = t.id)")?,
            prs: db.prepare("SELECT body, at, actor, task, sha, step, whom FROM messages WHERE kind = 'pr' ORDER BY id DESC LIMIT $1")?,
            merges: db.prepare("SELECT body, actor, task, sha, step, whom FROM messages WHERE kind = 'merge' AND body LIKE 'merged %' ORDER BY id DESC LIMIT $1")?,
            flow: db.prepare(
                "SELECT kind, body, at, actor, task, sha, step, whom FROM messages WHERE author = 'collab' AND kind IN ('claim', 'done', 'check', 'review', 'merge', 'drop') ORDER BY id DESC LIMIT $1",
            )?,
            kept_get: db.prepare("SELECT kept FROM messages WHERE id = $1")?,
            set_kept: db.prepare("UPDATE messages SET kept = $2 WHERE id = $1")?,
            kept: db.prepare("SELECT id, author, kind, body FROM messages WHERE kept = true ORDER BY id")?,
            last_poll: db.prepare("SELECT MAX(id) FROM polls")?,
            poll_add: db.prepare("INSERT INTO polls (id, author, question, options) VALUES ($1, $2, $3, $4)")?,
            poll_get: db.prepare("SELECT author, question, options, status FROM polls WHERE id = $1")?,
            poll_close: db.prepare("UPDATE polls SET status = 'closed' WHERE id = $1 AND status = 'open'")?,
            poll_cards: db.prepare(
                "SELECT p.id, p.author, p.question, p.options, v.voter FROM polls p LEFT JOIN votes v ON v.poll = p.id WHERE p.status = 'open' ORDER BY p.id",
            )?,
            vote_add: db.prepare("INSERT INTO votes (poll, voter, choice, reason) VALUES ($1, $2, $3, $4)")?,
            votes: db.prepare("SELECT voter, choice, reason FROM votes WHERE poll = $1 ORDER BY id")?,
            agent_add: db.prepare("INSERT INTO agents (name) VALUES ($1) ON CONFLICT (name) DO NOTHING")?,
            agent_seen: db.prepare("SELECT id, seen FROM agents WHERE name = $1")?,
            set_seen: db.prepare("UPDATE agents SET seen = $1 WHERE name = $2")?,
            keep_seen: db.prepare("UPDATE agents SET seen = $1 WHERE name = $2 AND seen < $1")?,
            task_add: db.prepare(
                "INSERT INTO tasks (id, title, author, parent, accept, review_accept, status, due, owner, follows) \
                 VALUES ($1, $2, $3, $4, $5, '', $6, $7, $8, $9)",
            )?,
            task_accept: db.prepare("SELECT accept FROM tasks WHERE id = $1")?,
            set_accept: db.prepare(SET_TASK_ACCEPT)?,
            task_handoff: db.prepare("SELECT handoff FROM tasks WHERE id = $1")?,
            task_pr: db.prepare("SELECT pr FROM tasks WHERE id = $1")?,
            task_author: db.prepare("SELECT author FROM tasks WHERE id = $1")?,
            last_pr: db.prepare("SELECT id, pr FROM tasks WHERE owner = $1 AND pr IS NOT NULL ORDER BY id DESC LIMIT 1")?,
            claim: db.prepare("UPDATE tasks SET status = 'claimed', owner = $1, idle_wake = NULL WHERE id = $2 AND status = 'open' AND (quick IS NULL OR quick = FALSE) AND id NOT IN (SELECT task FROM task_waits)")?,
            task_get: db.prepare("SELECT status, owner, title, reviewer, parent, note FROM tasks WHERE id = $1")?,
            // to review when there is a reviewer, else done; a done task
            // goes to review again when its branch changed after approval,
            // one in review when its owner adds a fix
            // with no commit, no done commit either, else its commit ($7), in
            // the same step as its review opens: an approval never reads one
            // half
            done: db.prepare(&format!(
                "UPDATE tasks SET status = $4, note = $1, reviewer = $5, no_commit = $6, done_at = CASE WHEN $6 THEN NULL ELSE COALESCE($7, done_at) END, \
                 delivery = CASE WHEN $8 THEN {} ELSE NULL END, check_sha = $9, check_commands = $10, check_passed = false, \
                 pr = COALESCE($11, pr), quick = CASE WHEN $12 AND quick = TRUE THEN FALSE ELSE quick END, \
                 plan_delegate_through = CASE WHEN $4 = 'done' THEN NULL ELSE plan_delegate_through END, \
                 report_seq = CASE WHEN $4 = 'done' AND status <> 'done' THEN (SELECT COALESCE(MAX(report_seq), 0) + 1 FROM tasks) ELSE report_seq END \
                 WHERE id = $2 AND owner = $3 AND (status = 'claimed' OR status = 'done' OR status = 'review')",
                tasks::NEXT_DELIVERY
            ))?,
            parts: db.prepare(
                "SELECT id FROM tasks WHERE parent = $1 AND (status = 'open' OR status = 'claimed' OR status = 'review' OR status = 'scheduled') ORDER BY id",
            )?,
            settled_parts: db.prepare(
                "SELECT id, status, title FROM tasks WHERE parent = $1 AND status <> 'open' AND status <> 'claimed' AND status <> 'review' \
                 AND status <> 'scheduled' ORDER BY id",
            )?,
            all_parts: db.prepare("SELECT id, status, title, note, accept, no_commit FROM tasks WHERE parent = $1 ORDER BY id")?,
            // a task's approvals and done notices, the newest taken by the
            // caller: with ORDER BY id DESC LIMIT 1 the planner walks all
            // messages from the newest rather than the task's few by index
            approval: db.prepare("SELECT id, body FROM messages WHERE task = $1 AND step = 'review.approve'")?,
            done_notice: db.prepare("SELECT id, body, whom FROM messages WHERE task = $1 AND kind = 'done'")?,
            finished: db.prepare("SELECT id, title, owner FROM tasks WHERE status = 'done' AND parent IS NULL ORDER BY id DESC LIMIT $1")?,
            // a scheduled task waits off the board until `due`, then is
            // open, or claimed by the owner it was given
            due_tasks: db.prepare("SELECT id, title, owner, author FROM tasks WHERE status = 'scheduled' AND due <= $1 ORDER BY id")?,
            open_due: db.prepare("UPDATE tasks SET status = $1 WHERE id = $2 AND status = 'scheduled'")?,
            undone: db.prepare("UPDATE tasks SET status = 'claimed' WHERE id = $1 AND status = 'done'")?,
            release: db.prepare("UPDATE tasks SET status = 'open', owner = NULL WHERE owner = $1 AND status = 'claimed' RETURNING id")?,
            // one scheduled for it still waits, then comes on open
            release_scheduled: db.prepare("UPDATE tasks SET owner = NULL WHERE owner = $1 AND status = 'scheduled'")?,
            scheduled_for: db.prepare("SELECT owner FROM tasks WHERE status = 'scheduled' AND owner IS NOT NULL ORDER BY id")?,
            board: db.prepare(BOARD)?,
            held: db.prepare("SELECT id, status, owner, reviewer, title, no_commit FROM tasks WHERE status = 'claimed' OR status = 'review' ORDER BY id")?,
            // approved: done; returned: back to its owner
            review: db.prepare(
                "UPDATE tasks SET status = $1, note = $2, \
                 plan_delegate_through = CASE WHEN $1 = 'done' THEN NULL ELSE plan_delegate_through END, \
                 report_seq = CASE WHEN $1 = 'done' THEN (SELECT COALESCE(MAX(report_seq), 0) + 1 FROM tasks) ELSE report_seq END \
                 WHERE id = $3 AND status = 'review'",
            )?,
            reviews_of: db.prepare("SELECT id, owner, done_at FROM tasks WHERE reviewer = $1 AND status = 'review' ORDER BY id")?,
            set_reviewer: db.prepare("UPDATE tasks SET reviewer = $1 WHERE id = $2 AND status = 'review'")?,
            // its owner drops a claimed task, its author an open one; a
            // scheduled one, its author or the member it is held for
            drop_task: db.prepare(
                "UPDATE tasks SET status = 'dropped', note = $1, plan_delegate_through = NULL, report_seq = (SELECT COALESCE(MAX(report_seq), 0) + 1 FROM tasks) WHERE id = $2 \
                 AND ((status = 'claimed' AND owner = $3) OR (status = 'open' AND author = $3) \
                 OR (status = 'scheduled' AND (author = $3 OR owner = $3)))",
            )?,
            drop_unfinished: db.prepare(
                "UPDATE tasks SET status = 'dropped', note = $1, plan_delegate_through = NULL, report_seq = (SELECT COALESCE(MAX(report_seq), 0) + 1 FROM tasks) \
                 WHERE status = 'open' OR status = 'claimed' OR status = 'scheduled' RETURNING id",
            )?,
            hand_off: db.prepare(
                "UPDATE tasks SET status = 'open', owner = NULL, handoff = $1 WHERE id = $2 AND status = 'claimed' AND owner = $3",
            )?,
            session_get: db.prepare("SELECT session, origin FROM sessions WHERE name = $1")?,
            session_set: db.prepare(
                "INSERT INTO sessions (name, session, origin, cwd, cwd_session) VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (name) DO UPDATE SET session = $2, origin = $3, cwd = $4, cwd_session = $5",
            )?,
            call_get: db.prepare("SELECT status, result, pgid, started, is_error FROM calls WHERE session = $1 AND call = $2")?,
            call_start: db.prepare("INSERT INTO calls (session, call, tool, status) VALUES ($1, $2, $3, 'started')")?,
            call_group: db.prepare("UPDATE calls SET pgid = $3, started = $4 WHERE session = $1 AND call = $2")?,
            call_finish: db.prepare("UPDATE calls SET status = 'done', result = $3, is_error = $4 WHERE session = $1 AND call = $2 AND status = 'started'")?,
            calls_open: db.prepare("SELECT session, call, pgid, started FROM calls WHERE status = 'started' AND tool = $1")?,
            job_start: db.prepare("INSERT INTO calls (session, call, tool, status, result) VALUES ($1, $2, 'job', 'started', $3)")?,
            job_told: db.prepare(JOB_TOLD)?,
            jobs_move: db.prepare("UPDATE calls SET session = $1 WHERE session = $2 AND tool = 'job'")?,
            jobs_left: db.prepare("UPDATE calls SET status = 'told' WHERE session = $1 AND tool = 'job' AND status IN ('started', 'done')")?,
            jobs_untold: db.prepare("SELECT call, result FROM calls WHERE session = $1 AND tool = 'job' AND status = 'done' ORDER BY id")?,
            item_add: db.prepare("INSERT INTO openai_items (session, item) VALUES ($1, $2)")?,
            items_get: db.prepare("SELECT item, effort FROM openai_items WHERE session = $1 ORDER BY id")?,
            rejected_images_get: db.prepare("SELECT images FROM openai_rejected_images WHERE session = $1")?,
            rejected_images_set: db.prepare(
                "INSERT INTO openai_rejected_images (session, images) VALUES ($1, $2) ON CONFLICT (session) DO UPDATE SET images = EXCLUDED.images",
            )?,
            items_drop: db.prepare("DELETE FROM openai_items WHERE session = $1")?,
            prompt_get: db.prepare("SELECT instructions, tools FROM openai_prompts WHERE session = $1")?,
            prompt_add: db.prepare("INSERT INTO openai_prompts (session, instructions, tools) VALUES ($1, $2, $3)")?,
            prompt_update: db.prepare(
                "INSERT INTO openai_prompts (session, instructions, tools) VALUES ($1, $2, $3) \
                 ON CONFLICT (session) DO UPDATE SET instructions = $2, tools = $3",
            )?,
            prompt_route: db.prepare("UPDATE openai_prompts SET api = $2 WHERE session = $1")?,
            prompt_drop: db.prepare("DELETE FROM openai_prompts WHERE session = $1")?,
            request_add: db.prepare(
                "INSERT INTO openai_requests (name, session, turn, seq, kind, model, effort, input, cached, output, reasoning, status, error, tries, ms, api, tier) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17) RETURNING id",
            )?,
            tool_call_add: db.prepare(
                "INSERT INTO openai_tool_calls (at, member, session, task, class, bytes, failed, request) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )?,
            request_route: db.prepare(
                "SELECT api FROM openai_prompts WHERE session = $1",
            )?,
            request_move_summary: db.prepare(
                "UPDATE openai_requests SET session = $2, error = NULL WHERE id = $1 AND session = $3 AND kind = 'transition' AND error = 'unkept'",
            )?,
            request_kept: db.prepare("UPDATE openai_requests SET error = NULL WHERE id = $1 AND kind = 'compact' AND error = 'unkept'")?,
            side_refused: db.prepare("SELECT id FROM openai_requests WHERE session = $1 AND kind = 'btw' AND error = $2 AND turn >= $3 LIMIT 1")?,
            // a member's between two turn ends, as a task's
            requests_between: db.prepare(
                "SELECT COUNT(*), SUM(input), SUM(cached), SUM(output) FROM openai_requests WHERE name = $1 AND at > $2 AND at <= $3",
            )?,
            // the id's range first: the session's index alone reads all its
            // rows, 374 µs at 50k
            requests_in: db.prepare(
                "SELECT COUNT(*), SUM(input), SUM(cached), SUM(output), MAX(id) FROM openai_requests WHERE id > $2 AND session = $1",
            )?,
            turn_requests: db.prepare(
                "SELECT turn, input, cached, output FROM openai_requests \
                 WHERE id > $2 AND session = $1 AND kind IN ('turn', 'compact', 'transition') ORDER BY id",
            )?,
            last_in: db.prepare(
                "SELECT kind, input, cached, output, reasoning, at FROM openai_requests \
                 WHERE session = $1 AND kind IN ('turn', 'compact') AND error IS NULL ORDER BY id DESC LIMIT 1",
            )?,
            set_done_at: db.prepare("UPDATE tasks SET done_at = $1, no_commit = false WHERE id = $2")?,
            delivery: db.prepare("SELECT delivery, check_sha, check_commands, check_passed FROM tasks WHERE id = $1")?,
            pass_delivery: db.prepare(tasks::PASS_DELIVERY)?,
            no_commit: db.prepare("SELECT no_commit FROM tasks WHERE id = $1")?,
            set_approved: db.prepare(tasks::SET_APPROVED)?,
            approved: db.prepare("SELECT name, approved FROM agents WHERE approved IS NOT NULL")?,
            done_ats: db.prepare("SELECT id, done_at FROM tasks WHERE done_at IS NOT NULL")?,
            passed: db.prepare(
                "SELECT id FROM messages WHERE task = $1 AND kind = 'check' AND sha = $2 AND step IN ('check.pass', 'check.alone', 'check.carry') \
                 AND id > (SELECT MAX(id) FROM messages WHERE task = $1 AND (kind = 'done' OR step = 'review.back')) LIMIT 1",
            )?,
            passed_since_done: db.prepare(
                "SELECT id FROM messages WHERE kind = 'check' AND task = $1 AND step IN ('check.pass', 'check.alone') \
                 AND id > (SELECT MAX(id) FROM messages WHERE kind = 'done' AND task = $1) LIMIT 1",
            )?,
            // a done notice names its shot on a line of its own
            shot_given: db.prepare("SELECT id FROM messages WHERE kind = 'done' AND task = $1 AND body LIKE $2 LIMIT 1")?,
            measured: db.prepare("SELECT id FROM metrics WHERE task = $1 AND author = $2 LIMIT 1")?,
            part_shots: db.prepare(
                "SELECT DISTINCT t.id FROM tasks t JOIN messages m ON m.task = t.id \
                 WHERE t.parent = $1 AND t.status = 'done' AND m.kind = 'done' AND m.body LIKE $2 ORDER BY t.id",
            )?,
            part_metrics: db.prepare(
                "SELECT DISTINCT t.id FROM tasks t JOIN metrics m ON m.task = t.id AND m.author = t.owner \
                 WHERE t.parent = $1 AND t.status = 'done' ORDER BY t.id",
            )?,
            metric_add: db.prepare("INSERT INTO metrics (task, author, name, value, unit, sha, note) VALUES ($1, $2, $3, $4, $5, $6, $7)")?,
            // a given-back part is collab's bookkeeping, no measurement:
            // neither the first nor the count of a member's own of the name
            metric_runs: db.prepare(
                "SELECT value FROM metrics WHERE task = $1 AND name = $2 AND NOT (name = 'cost_part' AND author = 'collab') ORDER BY id",
            )?,
            // a cost's author and note: its route, for the budget; plain
            // columns, as a CASE for each row cost 25% more
            metric_all: db.prepare(
                "SELECT task, name, value, unit, author, note FROM metrics WHERE NOT (name = 'cost_part' AND author = 'collab') \
                 ORDER BY task, name, id",
            )?,
            turn_add: db.prepare(
                "INSERT INTO turns (name, cost, base, context, requests, input, cached, output, api, provider, reported_usd, at, \
                 subagent_input, subagent_cached, subagent_output) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
            )?,
            antigravity_tokens_add: db.prepare(
                "INSERT INTO agents (name, antigravity_input, antigravity_cached, antigravity_output) VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (name) DO UPDATE SET antigravity_input = COALESCE(antigravity_input, 0) + $2, \
                 antigravity_cached = COALESCE(antigravity_cached, 0) + $3, \
                 antigravity_output = COALESCE(antigravity_output, 0) + $4",
            )?,
            antigravity_tokens_of: db.prepare(
                "SELECT antigravity_input, antigravity_cached, antigravity_output FROM agents WHERE name = $1",
            )?,
            turns_between: db.prepare("SELECT SUM(requests), SUM(input), SUM(cached), SUM(output) FROM turns WHERE name = $1 AND at > $2 AND at <= $3")?,
            turns_used: db.prepare("SELECT SUM(requests), SUM(input), SUM(cached), SUM(output) FROM turns WHERE name = $1 AND provider = $2")?,
            // a member's turn ends from the last at or before a time on
            turns_from: db.prepare(
                "SELECT cost, at FROM turns WHERE name = $1 AND id >= COALESCE((SELECT MAX(id) FROM turns WHERE name = $1 AND at <= $2), 0) ORDER BY id",
            )?,
            turns_of: db.prepare("SELECT cost, context FROM turns WHERE name = $1 ORDER BY id DESC LIMIT $2")?,
            turn_base_of: db.prepare("SELECT base, provider, reported_usd FROM turns WHERE name = $1 ORDER BY id DESC LIMIT 1")?,
            // a turn on another provider writes NULL: the Claude total
            // before it holds
            turn_api_of: db.prepare("SELECT api FROM turns WHERE name = $1 AND api IS NOT NULL ORDER BY id DESC LIMIT 1")?,
            // a turn's spend is its member's spend in all less its turn
            // before, or all of it when that fell (a member removed and
            // added again starts at $0); by the hour, so the days can be the
            // clock's own
            turns_spent: db.prepare(
                "WITH p AS (SELECT cost, LAG(cost, 1, cost) OVER (PARTITION BY name ORDER BY id) AS before, at FROM turns), \
                 d AS (SELECT CASE WHEN cost < before THEN 0 ELSE cost - before END AS spent, at FROM p) \
                 SELECT DATE_TRUNC('hour', at) AS hour, SUM(spent) FROM d WHERE at >= $1 GROUP BY DATE_TRUNC('hour', at) ORDER BY hour",
            )?,
            use_add: db.prepare("INSERT INTO uses (name, n) VALUES ($1, 1) ON CONFLICT (name) DO UPDATE SET n = n + 1")?,
            uses_all: db.prepare("SELECT name, n FROM uses ORDER BY n DESC, name")?,
            last_done: db.prepare("SELECT id FROM tasks WHERE owner = $1 AND status = 'done' ORDER BY id DESC LIMIT 1")?,
            done_with: db.prepare("SELECT id, quick IS NOT NULL FROM tasks WHERE owner = $1 AND status = 'done' AND done_at = $2 ORDER BY id DESC LIMIT 1")?,
            // a member's verdict: collab's send-back of a failed check reviews
            // no code, and a review handed over is no verdict
            last_review: db.prepare(
                "SELECT actor, step, sha, id FROM messages WHERE task = $1 AND kind = 'review' AND step IN ('review.approve', 'review.back') AND actor <> $2 ORDER BY id DESC LIMIT 1",
            )?,
            // a plan from plan mode: its step says where it is, whom who reviews it
            plan_get: db.prepare("SELECT author, step, whom FROM messages WHERE id = $1 AND kind = 'plan' AND step IS NOT NULL")?,
            plan_set: db.prepare("UPDATE messages SET step = $2 WHERE id = $1 AND kind = 'plan' AND step = $3")?,
            plan_last: db.prepare("SELECT step FROM messages WHERE author = $1 AND kind = 'plan' AND step IS NOT NULL ORDER BY id DESC LIMIT 1")?,
            // the author's next plan from plan mode: the step range keeps
            // the read on the plans' rows of the step index
            plan_next: db.prepare("SELECT MIN(id) FROM messages WHERE id > $1 AND author = $2 AND kind = 'plan' AND step >= 'plan.' AND step < 'plan/'")?,
            db,
        })
    }

    /// A member's own SELECT on the group's history, as rows
    /// of " | "-joined values under the column names, up to `max` bytes; a
    /// value's line ends show as ⏎. It runs in a transaction rolled back,
    /// one statement, with only the listed history and usage tables open.
    /// Err(text) is a refusal or the engine's error.
    pub fn query(&self, sql: &str, max: usize, out: &mut String) -> std::result::Result<(), String> {
        let sql = sql.trim().trim_end_matches(';');
        // its own handle: its own executor, apart from this
        // session's statements, and a time limit for a query that runs away
        let db = self.db.clone();
        query::check(sql, &db)?;
        db.execute("BEGIN", ()).map_err(|e| e.to_string())?;
        let rows = db.query_with_timeout(sql, (), QUERY_MS).map_err(|e| e.to_string());
        let done = rows.and_then(|mut rows| {
            out.push_str(&rows.columns().join(" | "));
            let mut n = 0;
            while rows.advance() {
                let r = rows.current_row();
                let at = out.len();
                out.push('\n');
                for i in 0..r.len() {
                    if i > 0 {
                        out.push_str(" | ");
                    }
                    match r.get(i) {
                        Some(v) if !v.is_null() => {
                            let _ = write!(out, "{v}");
                        }
                        _ => out.push_str("NULL"),
                    }
                }
                let v = out.split_off(at + 1).replace('\n', "⏎");
                out.push_str(&v);
                if out.len() > max {
                    out.truncate(at);
                    let _ = write!(out, "\n… cut after {n} rows: narrow it with WHERE or LIMIT");
                    return Ok(());
                }
                n += 1;
            }
            rows.error().map_or(Ok(()), |e| Err(e.to_string()))
        });
        let _ = db.execute("ROLLBACK", ());
        done
    }

    #[cfg(test)]
    pub(crate) fn archived_items(&self, thread: &str) -> Result<Vec<(String, i64)>> {
        self.db
            .query("SELECT session, COUNT(*) FROM openai_items WHERE session LIKE $1 GROUP BY session", (format!("{thread}~openai-%"),))?
            .map(|row| row.and_then(|r| Ok((r.get(0)?, r.get(1)?))))
            .collect()
    }

    pub fn post(&self, id: i64, author: &str, kind: &str, body: &str, about: &About) -> Result<()> {
        let About { actor, task, sha, step, whom, recorded_at } = about;
        if let Some(at) = recorded_at {
            self.db.execute(
                "INSERT INTO messages (id, author, kind, body, actor, task, sha, step, whom, at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                (id, author, kind, body, actor.as_deref(), *task, sha.as_deref(), step.as_deref(), whom.as_deref(), *at),
            )?;
        } else {
            self.insert_msg.execute((id, author, kind, body, actor.as_deref(), *task, sha.as_deref(), step.as_deref(), whom.as_deref()))?;
        }
        Ok(())
    }

    pub(crate) fn post_plan(&self, id: i64, author: &str, body: &str, about: &About) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute(
            "UPDATE messages SET step = $1 WHERE step IN ('plan.review', 'plan.user', 'plan.member', 'plan.back') AND kind = 'plan' AND author = $2",
            (format!("plan.replaced:{id}"), author),
        )?;
        let About { actor, task, sha, step, whom, .. } = about;
        self.insert_msg.execute_in(&mut tx, (id, author, "plan", body, actor.as_deref(), *task, sha.as_deref(), step.as_deref(), whom.as_deref()))?;
        tx.commit()
    }

    /// Removes `author`'s message `id`: a post taken back before it reached
    /// the members it waited for.
    pub fn unpost(&self, id: i64, author: &str) -> Result<()> {
        self.delete_msg.execute((id, author))?;
        Ok(())
    }

    /// The last `limit` messages, oldest first, but for joins and leaves
    /// (every restart has its own) and the results of `$` commands: author,
    /// kind, body and when it was posted.
    pub fn recent(&self, limit: i64, out: &mut Vec<Recent>) -> Result<()> {
        let mut rows = self.recent_msgs.query((limit,))?;
        while rows.advance() {
            out.push(recent(rows.current_row()));
        }
        out.reverse();
        rows.error().map_or(Ok(()), Err)
    }

    /// Stored post links, oldest first. Only the primary key bounds the read
    /// so the store can use its ordered keyset path.
    pub(crate) fn inbox_links(&self, mut after: i64, mut each: impl FnMut(i64, &str, &str, &str) -> bool) -> Result<()> {
        const PAGE: i64 = 2048;
        let select = self.db.prepare("SELECT id, author, kind, body FROM messages WHERE id > $1 ORDER BY id LIMIT $2")?;
        loop {
            let mut rows = select.query((after, PAGE))?;
            let mut count = 0;
            while rows.advance() {
                let r = rows.current_row();
                after = int(r, 0);
                if text(r, 2) != SHELL && !each(after, text(r, 1), text(r, 2), text(r, 3)) {
                    return Ok(());
                }
                count += 1;
            }
            if let Some(error) = rows.error() {
                return Err(error);
            }
            if count < PAGE {
                return Ok(());
            }
        }
    }

    /// One bounded page for a search that releases the session between pages.
    pub(crate) fn inbox_search_page(&self, after: i64, through: i64, mut each: impl FnMut(InboxSearchPost<'_>) -> bool) -> Result<Option<i64>> {
        const PAGE: i64 = 2048;
        // Keep one SQL bound so the engine can use its ordered keyset path.
        let mut rows = self.db.query("SELECT id, author, kind, body, at, task, step FROM messages WHERE id > $1 ORDER BY id LIMIT $2", (after, PAGE))?;
        let (mut last, mut count) = (after, 0);
        while rows.advance() {
            let r = rows.current_row();
            last = int(r, 0);
            if last > through {
                return Ok(None);
            }
            count += 1;
            if text(r, 2) == SHELL {
                continue;
            }
            if !each(InboxSearchPost {
                id: last,
                author: text(r, 1),
                kind: text(r, 2),
                body: text(r, 3),
                at: r.get(4).and_then(Value::as_timestamp),
                task: r.get(5).and_then(Value::as_int64),
                step: text(r, 6),
            }) {
                return Ok(None);
            }
        }
        rows.error().map_or(Ok((count == PAGE && last < through).then_some(last)), Err)
    }

    /// Loads the full posts selected by the inbox's link pass.
    pub(crate) fn inbox_posts(&self, ids: &[i64], mut each: impl FnMut(Recent) -> bool) -> Result<()> {
        for ids in ids.chunks(256) {
            use std::fmt::Write as _;
            let mut sql = String::from("SELECT id, author, kind, body, at, actor, task, sha, step, whom FROM messages WHERE id IN (0");
            for id in ids {
                let _ = write!(sql, ",{id}");
            }
            sql.push_str(") ORDER BY id");
            let mut rows = self.db.query(&sql, ())?;
            while rows.advance() {
                if !each(recent(rows.current_row())) {
                    return Ok(());
                }
            }
            if let Some(error) = rows.error() {
                return Err(error);
            }
        }
        Ok(())
    }

    /// The messages that wait for `person`'s decision, oldest first: a plan
    /// for their approval, the last done notice of a task only they review,
    /// and a question a task waits on. Read once at a start. A plan waits
    /// as `plan` reads it: one its author's later plan follows does not.
    pub fn waiting_for(&self, person: &str, out: &mut Vec<Recent>) -> Result<()> {
        let mut rows = self.db.query(
            "SELECT id, author, kind, body, at, actor, task, sha, step, whom FROM messages WHERE (kind = 'plan' AND step = 'plan.user') \
             OR id IN (SELECT question FROM task_waits WHERE question IS NOT NULL) \
             OR id IN (SELECT MAX(m.id) FROM messages m JOIN tasks t ON t.id = m.task WHERE m.kind = 'done' AND t.status = 'review' AND t.reviewer = $1 GROUP BY m.task) \
             ORDER BY id",
            (person,),
        )?;
        let mut found = Vec::new();
        while rows.advance() {
            found.push(recent(rows.current_row()));
        }
        rows.error().map_or(Ok(()), Err)?;
        drop(rows);
        for m in found {
            if m.kind != "plan" || self.plan_step(m.id)? == Some(PlanStep::User) {
                out.push(m);
            }
        }
        Ok(())
    }

    /// The highest message and task ids.
    pub fn last_ids(&self) -> Result<(i64, i64, i64)> {
        let max = |s: &Statement| Ok::<_, stoolap::Error>(s.query_opt::<Option<i64>, _>(())?.flatten().unwrap_or(0));
        Ok((max(&self.last_msg)?, max(&self.last_task)?, max(&self.last_poll)?))
    }

    /// How many open tasks a member could take: not a larger task, which is
    /// done through its parts.
    pub fn open_leaves(&self) -> Result<i64> {
        Ok(self.open_leaves.query_opt::<i64, _>(())?.unwrap_or(0))
    }

    /// Keeps message `id` as a standing decision, or no longer if it was:
    /// whether it is kept now; None when there is no such message.
    pub fn toggle_kept(&self, id: i64) -> Result<Option<bool>> {
        let mut rows = self.kept_get.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let kept = !rows.current_row().get(0).and_then(Value::as_boolean).unwrap_or(false);
        drop(rows);
        self.set_kept.execute((id, kept))?;
        Ok(Some(kept))
    }

    /// The messages kept as standing decisions, oldest first.
    pub fn kept(&self, out: &mut Vec<Msg>) -> Result<()> {
        let mut rows = self.kept.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            out.push(Msg { id: int(r, 0), author: text(r, 1).to_owned(), kind: text(r, 2).to_owned(), body: text(r, 3).to_owned() });
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// The last `limit` pull requests members opened, newest first: the
    /// "@x opened PR #N: url" notice, when it was said and what it is about.
    pub fn prs(&self, limit: i64, out: &mut Vec<(String, Option<chrono::DateTime<chrono::Utc>>, About)>) -> Result<()> {
        let mut rows = self.prs.query((limit,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((text(r, 0).to_owned(), r.get(1).and_then(Value::as_timestamp), about(r, 2)));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// The last `limit` merges into the main checkout's branch, newest
    /// first: "merged collab/x into master (a..b): …" and what it is about.
    pub fn merges(&self, limit: i64, out: &mut Vec<(String, About)>) -> Result<()> {
        let mut rows = self.merges.query((limit,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((text(r, 0).to_owned(), about(r, 1)));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// collab's last `limit` notices of a task's way to the main checkout
    /// (claim, done, check, review, merge, drop), oldest first: kind, body,
    /// when, in ms since the epoch, and what it is about.
    pub fn flow(&self, limit: i64, out: &mut Vec<(String, String, i64, About)>) -> Result<()> {
        let mut rows = self.flow.query((limit,))?;
        while rows.advance() {
            let r = rows.current_row();
            let at = r.get(2).and_then(Value::as_timestamp).map_or(0, |t| t.timestamp_millis());
            out.push((text(r, 0).to_owned(), text(r, 1).to_owned(), at, about(r, 3)));
        }
        out.reverse();
        rows.error().map_or(Ok(()), Err)
    }

    pub fn add_poll(&self, id: i64, author: &str, question: &str, options: &str) -> Result<()> {
        self.poll_add.execute((id, author, question, options))?;
        Ok(())
    }

    pub fn poll(&self, id: i64) -> Result<Option<Poll>> {
        let mut rows = self.poll_get.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some(Poll { author: text(r, 0).to_owned(), question: text(r, 1).to_owned(), options: text(r, 2).to_owned(), open: text(r, 3) == "open" }))
    }

    /// Closes poll `id`; false when it was not open.
    pub fn close_poll(&self, id: i64) -> Result<bool> {
        Ok(self.poll_close.execute((id,))? == 1)
    }

    pub fn add_vote(&self, poll: i64, voter: &str, choice: i64, reason: &str) -> Result<()> {
        self.vote_add.execute((poll, voter, choice, reason))?;
        Ok(())
    }

    /// Poll `id`'s votes, in the order given: voter, choice, reason.
    pub fn votes(&self, id: i64, out: &mut Vec<(String, usize, String)>) -> Result<()> {
        let mut rows = self.votes.query((id,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((text(r, 0).to_owned(), int(r, 1) as usize, text(r, 2).to_owned()));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// All open polls and the names of those who voted, in one query.
    pub(crate) fn poll_cards(&self) -> Result<Vec<OpenPoll>> {
        let mut open = Vec::new();
        let mut rows = self.poll_cards.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            let id = int(r, 0);
            if open.last().is_none_or(|p: &OpenPoll| p.id != id) {
                open.push(OpenPoll { id, author: text(r, 1).to_owned(), question: text(r, 2).to_owned(), options: text(r, 3).to_owned(), voters: Vec::new() });
            }
            if let Some(voter) = r.get(4).and_then(Value::as_str)
                && let Some(p) = open.last_mut()
            {
                p.voters.push(voter.to_owned());
            }
        }
        rows.error().map_or(Ok(open), Err)
    }

    /// Registers the agent if it is new; returns its id and the last message
    /// id it read. A known agent's row is only read: `ON CONFLICT DO NOTHING`
    /// fails when another session's write of the row commits meanwhile.
    pub fn join(&self, name: &str) -> Result<(i64, i64)> {
        let mut rows = self.agent_seen.query((name,))?;
        if rows.advance() {
            let r = rows.current_row();
            return Ok((int(r, 0), int(r, 1)));
        }
        rows.error().map_or(Ok(()), Err)?;
        self.agent_add.execute((name,))?;
        let mut rows = self.agent_seen.query((name,))?;
        if !rows.advance() {
            return Err(rows.error().unwrap_or_else(|| stoolap::Error::internal("agent row missing")));
        }
        let r = rows.current_row();
        Ok((int(r, 0), int(r, 1)))
    }

    /// The last message member `name` has read, as stored: 0 if it never joined.
    pub fn seen_of(&self, name: &str) -> Result<i64> {
        let mut rows = self.agent_seen.query((name,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(0), Err);
        }
        Ok(int(rows.current_row(), 1))
    }

    pub fn set_seen(&self, name: &str, seen: i64) -> Result<()> {
        self.set_seen.execute((seen, name))?;
        Ok(())
    }

    /// Stores a wake's read position `seen` for member `name`, never one
    /// before what is stored: a later read may have stored more.
    pub fn keep_seen(&self, name: &str, seen: i64) -> Result<()> {
        self.keep_seen.execute((seen, name))?;
        Ok(())
    }

    /// Keeps a native wake's user `item` in conversation `session` and, in
    /// the same transaction, the background jobs `told` as taken by it and
    /// its read position `seen` when it has one.
    pub(crate) fn keep_item_seen(&self, session: &str, item: &serde_json::value::RawValue, told: &[&str], seen: Option<(&str, i64)>) -> Result<()> {
        let mut tx = self.db.begin()?;
        item_seen(&mut tx, session, item, told, seen)?;
        tx.commit()
    }

    /// The session member `name` goes on with, and the one it was forked from.
    pub fn saved_session(&self, name: &str) -> Result<Option<(String, Option<String>)>> {
        Ok(self.session_row(name)?.filter(|(session, _)| !session.is_empty()))
    }

    /// Keeps the outside session `origin` that member `name` goes on with a
    /// copy of once it starts: its row has no session until then.
    pub(crate) fn save_origin(&self, name: &str, origin: &str) -> Result<()> {
        self.save_session(name, "", Some(origin))
    }

    /// The outside session that member `name`, not started yet, goes on
    /// with a copy of.
    pub(crate) fn waiting_origin(&self, name: &str) -> Result<Option<String>> {
        Ok(self.session_row(name)?.filter(|(session, _)| session.is_empty()).and_then(|(_, origin)| origin))
    }

    fn session_row(&self, name: &str) -> Result<Option<(String, Option<String>)>> {
        let mut rows = self.session_get.query((name,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((text(r, 0).to_owned(), r.get(1).and_then(Value::as_str).map(str::to_owned))))
    }

    pub fn save_session(&self, name: &str, session: &str, origin: Option<&str>) -> Result<()> {
        self.save_session_at(name, session, origin, None)
    }

    pub(crate) fn save_session_at(&self, name: &str, session: &str, origin: Option<&str>, cwd: Option<&str>) -> Result<()> {
        self.db.execute("BEGIN", ())?;
        let write = (|| {
            self.keep_session(name, session, origin, cwd)?;
            self.db.execute("COMMIT", ()).map(drop)
        })();
        if write.is_err() {
            let _ = self.db.execute("ROLLBACK", ());
        }
        write
    }

    /// `save_session_at`, inside a transaction its caller holds.
    pub(crate) fn keep_session(&self, name: &str, session: &str, origin: Option<&str>, cwd: Option<&str>) -> Result<()> {
        self.leave_session(name, Some(session))?;
        self.session_set.execute((name, session, origin, cwd, cwd.map(|_| session)))?;
        Ok(())
    }

    /// Member `name` leaves its saved session for `to` (none: it forgets
    /// it): the jobs that session kept unread are told, as no turn reads
    /// them. Their processes ended with the member that ran them; a
    /// cleanup removes the session.
    pub(crate) fn leave_session(&self, name: &str, to: Option<&str>) -> Result<()> {
        if let Some((old, _)) = self.saved_session(name)?
            && to != Some(&*old)
        {
            self.jobs_left.execute((old.as_str(),))?;
        }
        Ok(())
    }

    pub(crate) fn session_cwd(&self, name: &str, session: &str) -> Result<Option<String>> {
        let mut rows = self.db.query("SELECT cwd FROM sessions WHERE name = $1 AND session = $2 AND cwd_session = $2", (name, session))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        Ok(rows.current_row().get(0).and_then(Value::as_str).map(str::to_owned))
    }

    /// Why member `name` cannot be renamed now, if it cannot: a plan of its
    /// own or one it reviews waits, which its messages' names carry, or one
    /// of the tasks in `checking` (their checks run) is its, whose result
    /// goes to the name the check began with.
    pub fn rename_held(&self, name: &str, checking: &[i64]) -> Result<Option<String>> {
        if self.planning(name)? {
            return Ok(Some(format!("@{name}'s plan waits for its approval")));
        }
        let db = self.db.clone();
        let mut plans = db.query("SELECT id FROM messages WHERE kind = 'plan' AND step = 'plan.review' AND whom = $1 LIMIT 1", (name,))?;
        if plans.advance() {
            return Ok(Some(format!("@{name} reviews plan #{}", int(plans.current_row(), 0))));
        }
        for &id in checking {
            let mut rows = db.query("SELECT 1 FROM tasks WHERE id = $1 AND (owner = $2 OR reviewer = $2)", (id, name))?;
            if rows.advance() {
                return Ok(Some(format!("task {id}'s check runs for @{name}")));
            }
        }
        Ok(None)
    }

    /// Member `old` is called `new` from now on (/rename @old new): what it
    /// holds, its read, session, spend, measurements and votes go with it.
    /// Log the rename in the same transaction, or remove its entry when
    /// undoing it. What it wrote stays as written. Refused when `new` was
    /// a member here before.
    pub(crate) fn rename_member(&self, old: &str, new: &str, undo: bool) -> Result<()> {
        if self.known(new)? {
            return Err(stoolap::Error::internal(format!("@{new} was a member here before")));
        }
        let db = self.db.clone();
        db.execute("BEGIN", ())?;
        let moved = [
            "UPDATE agents SET name = $2 WHERE name = $1",
            // The destination may have a dormant colour without a read or session.
            "DELETE FROM member_palette WHERE name = $2 AND name <> $1",
            "UPDATE member_palette SET name = $2 WHERE name = $1",
            "UPDATE sessions SET name = $2 WHERE name = $1",
            "UPDATE mcp_offers SET name = $2 WHERE name = $1",
            "UPDATE tasks SET owner = $2 WHERE owner = $1",
            "UPDATE task_context_starts SET member = $2 WHERE member = $1",
            "UPDATE tasks SET task_context_member = $2 WHERE task_context_member = $1",
            "UPDATE tasks SET author = $2 WHERE author = $1",
            "UPDATE tasks SET reviewer = $2 WHERE reviewer = $1",
            "UPDATE turns SET name = $2 WHERE name = $1",
            "UPDATE openai_requests SET name = $2 WHERE name = $1",
            "UPDATE openai_tool_calls SET member = $2 WHERE member = $1",
            "UPDATE metrics SET author = $2 WHERE author = $1",
            "UPDATE votes SET voter = $2 WHERE voter = $1",
            "UPDATE polls SET author = $2 WHERE author = $1",
            "UPDATE pending_questions SET member = $2 WHERE member = $1",
            "UPDATE open_questions SET asker = $2 WHERE asker = $1",
            "UPDATE messages SET whom = $2 WHERE kind = 'ask' AND whom = $1",
            if undo {
                "DELETE FROM renames WHERE id = (SELECT MAX(id) FROM renames WHERE old = $2 AND new = $1)"
            } else {
                "INSERT INTO renames (old, new) VALUES ($1, $2)"
            },
        ]
        .iter()
        .try_for_each(|sql| db.execute(sql, (old, new)).map(drop))
        // its calls of the person's MCP tools and of Move Lines: a call
        // that ran is not run again after the rename
        .and_then(|()| {
            [mcp_calls, move_calls]
                .iter()
                .try_for_each(|session| db.execute("UPDATE calls SET session = $2 WHERE session = $1", (session(old), session(new))).map(drop))
        })
        // and a warning of an unknown result still shows on its next card
        .and_then(|()| mcp_offers::mcp_warnings_rename(&db, old, new))
        .and_then(|()| openai_retention::rename_spend(&db, old, new));
        match moved {
            Ok(()) => db.execute("COMMIT", ()).map(drop),
            Err(e) => {
                let _ = db.execute("ROLLBACK", ());
                Err(e)
            }
        }
    }

    /// Whether `name` has a read or a session here.
    pub fn known(&self, name: &str) -> Result<bool> {
        let mut rows = self.db.query("SELECT 1 FROM agents WHERE name = $1 UNION ALL SELECT 1 FROM sessions WHERE name = $1", (name,))?;
        Ok(rows.advance())
    }

    /// Gives `each` the messages after `since` (id, author, kind, body), at
    /// most `limit`: `wake` names the member whose wake carries them, and a
    /// `SHELL` message for the advisors goes to an `advisor` alone. Returns
    /// the last id read and how many were read.
    pub(crate) fn news_since(
        &self,
        since: i64,
        limit: i64,
        wake: Option<&str>,
        advisor: bool,
        mut each: impl FnMut(i64, &str, &str, &str),
    ) -> Result<(i64, i64)> {
        let mut rows = self.news_msgs.query((since, limit))?;
        let (mut last, mut n) = (since, 0);
        while rows.advance() {
            let r = rows.current_row();
            last = int(r, 0);
            n += 1;
            // A targeted answer goes in its own tracked wake, not in an
            // unrelated turn's automatic digest or a later automatic retry.
            if wake.is_some_and(|name| text(r, 4) == questions::ANSWER && text(r, 5) == name) {
                continue;
            }
            if !advisor && text(r, 4) == SHELL_ADVISOR {
                continue;
            }
            each(last, text(r, 1), text(r, 2), text(r, 3));
        }
        if let Some(e) = rows.error() {
            return Err(e);
        }
        Ok((last, n))
    }

    /// Appends the first `limit` messages after `since`, oldest first, to `out`.
    pub fn messages_after(&self, since: i64, limit: i64, out: &mut Vec<Msg>) -> Result<()> {
        msgs(self.read_msgs.query((since, limit))?, out)
    }

    pub(crate) fn news_after(&self, since: i64, wake: Option<&str>, advisor: bool, out: &mut Vec<Msg>) -> Result<i64> {
        let (last, _) = self.news_since(since, i64::MAX, wake, advisor, |id, author, kind, body| {
            out.push(Msg { id, author: author.to_owned(), kind: kind.to_owned(), body: body.to_owned() });
        })?;
        Ok(last)
    }

    /// How many messages the group has, from Stoolap's row count.
    pub fn message_count(&self) -> Result<i64> {
        self.db.query_one("SELECT COUNT(*) FROM messages", ())
    }

    /// Appends the last `limit` messages before `before`, oldest first, to `out`.
    pub fn messages_before(&self, before: i64, limit: i64, out: &mut Vec<Msg>) -> Result<()> {
        let rows = self.older_msgs.query((before, limit))?;
        let start = out.len();
        msgs(rows, out)?;
        out[start..].reverse();
        Ok(())
    }

    /// Writes the last `limit` messages, the same as `messages_before` gives,
    /// oldest first, each as a line of JSON with its time and its task.
    pub fn messages_json(&self, limit: i64, out: &mut String) -> Result<()> {
        #[derive(serde::Serialize)]
        struct Line<'a> {
            id: i64,
            author: &'a str,
            kind: &'a str,
            at: Option<String>,
            task: Option<i64>,
            body: &'a str,
        }
        let mut rows = self.db.query("SELECT id, author, kind, body, at, task FROM messages ORDER BY id DESC LIMIT $1", (limit,))?;
        let mut lines = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            let at = r.get(4).and_then(Value::as_timestamp).map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
            let line = Line { id: int(r, 0), author: text(r, 1), kind: text(r, 2), at, task: r.get(5).and_then(Value::as_int64), body: text(r, 3) };
            lines.push(serde_json::to_string(&line).expect("strings and numbers are always JSON"));
        }
        rows.error().map_or(Ok(()), Err)?;
        for line in lines.iter().rev() {
            out.push_str(line);
            out.push('\n');
        }
        Ok(())
    }

    /// Records a measurement on task `task` and returns the first value
    /// measured by that name on it and how many there are, this one too.
    #[allow(clippy::too_many_arguments)]
    pub fn add_metric(&self, task: i64, author: &str, name: &str, value: f64, unit: Option<&str>, sha: Option<&str>, note: Option<&str>) -> Result<(f64, i64)> {
        self.metric_add.execute((task, author, name, value, unit, sha, note))?;
        let mut rows = self.metric_runs.query((task, name))?;
        let (mut first, mut n) = (value, 0);
        while rows.advance() {
            if n == 0 {
                first = rows.current_row().get(0).and_then(Value::as_float64).unwrap_or(value);
            }
            n += 1;
        }
        rows.error().map_or(Ok((first, n)), Err)
    }

    /// Work Tape uses the recorded end when a turn's start is not known.
    pub(crate) fn tape_turn_ends(&self, from: At, before: At, mut each: impl FnMut(&str, i64)) -> Result<()> {
        let mut rows = self.db.query("SELECT name, at FROM turns WHERE at >= $1 AND at < $2 ORDER BY at, id", (from, before))?;
        while rows.advance() {
            let row = rows.current_row();
            if let Some(at) = row.get(1).and_then(Value::as_timestamp) {
                each(text(row, 0), at.timestamp_millis());
            }
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Records member `name`'s turn as it ended: its spend in all, what of
    /// it was in the sessions it left, its context, and what its requests
    /// used (AgentEvent::Used). Returns the turn's spend as days counts
    /// it: its cost less its turn before, none for its first turn or a
    /// cost that fell. With `api`, a Claude member's: whether
    /// the turn paid the API, which adds its spend to the member's API
    /// spend in all, returned with it; none keeps none. `keep_tokens`: its
    /// tokens are also added to the member's totals (`kept_tokens`).
    #[allow(clippy::too_many_arguments)]
    pub fn add_turn(
        &self,
        name: &str,
        cost: f64,
        base: f64,
        context: u64,
        used: [u64; 4],
        api: Option<bool>,
        provider: Option<&str>,
        reported_usd: Option<f64>,
        keep_tokens: bool,
    ) -> Result<(f64, Option<f64>, At)> {
        self.add_turn_with_subagent(name, cost, base, context, used, api, provider, reported_usd, keep_tokens, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_turn_with_subagent(
        &self,
        name: &str,
        cost: f64,
        base: f64,
        context: u64,
        used: [u64; 4],
        api: Option<bool>,
        provider: Option<&str>,
        reported_usd: Option<f64>,
        keep_tokens: bool,
        subagent: Option<[u64; 3]>,
    ) -> Result<(f64, Option<f64>, At)> {
        let before = self.turns(name, 1)?.first().map_or(cost, |t| t.0);
        let turn = if cost < before { 0.0 } else { cost - before };
        let api = match api {
            Some(paid) => Some(self.turn_api(name)? + if paid { turn } else { 0.0 }),
            None => None,
        };
        let [n, input, cached, output] = used.map(|v| i64::try_from(v).unwrap_or(i64::MAX));
        let [subagent_input, subagent_cached, subagent_output] = subagent
            .map_or([Value::null_unknown(), Value::null_unknown(), Value::null_unknown()], |u| u.map(|v| Value::Integer(i64::try_from(v).unwrap_or(i64::MAX))));
        let at = chrono::Utc::now();
        let row = [
            Value::text(name),
            Value::Float(cost),
            Value::Float(base),
            Value::Integer(context as i64),
            Value::Integer(n),
            Value::Integer(input),
            Value::Integer(cached),
            Value::Integer(output),
            api.map_or_else(Value::null_unknown, Value::Float),
            provider.map_or_else(Value::null_unknown, Value::text),
            reported_usd.map_or_else(Value::null_unknown, Value::Float),
            Value::Timestamp(at),
            subagent_input,
            subagent_cached,
            subagent_output,
        ];
        if keep_tokens && (input > 0 || cached > 0 || output > 0) {
            self.db.execute("BEGIN", ())?;
            let kept = self.turn_add.execute(row).and_then(|_| self.antigravity_tokens_add.execute((name, input, cached, output)));
            match kept {
                Ok(_) => self.db.execute("COMMIT", ())?,
                Err(e) => {
                    let _ = self.db.execute("ROLLBACK", ());
                    return Err(e);
                }
            };
        } else {
            self.turn_add.execute(row)?;
        }
        Ok((turn, api, at))
    }

    /// One recap request's usage, kept under [`RECAP`], no member's name:
    /// its cost goes on the recaps' running total, so its spend is what
    /// the request cost. `api`: it was paid by the API. The first opens the
    /// total with a row at $0, as a name's first row counts no spend. The
    /// total is read and its rows written in one transaction.
    pub fn add_recap(&self, cost: f64, used: [u64; 4], api: Option<bool>, provider: Option<&str>) -> Result<()> {
        self.atomic(|| {
            let before = match self.turns(RECAP, 1)?.first() {
                Some(t) => t.0,
                None => {
                    self.add_turn(RECAP, 0.0, 0.0, 0, [0; 4], None, provider, None, false)?;
                    0.0
                }
            };
            self.add_turn(RECAP, before + cost, 0.0, 0, used, api, provider, None, false).map(drop)
        })
    }

    /// `f` in one transaction: all of its writes, or none when it fails.
    fn atomic<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.db.execute("BEGIN", ())?;
        match f() {
            Ok(v) => self.db.execute("COMMIT", ()).map(|_| v),
            Err(e) => {
                let _ = self.db.execute("ROLLBACK", ());
                Err(e)
            }
        }
    }

    /// The claims, give-backs, dones and send-backs of the tasks not
    /// finished, and of the other tasks of their owners since the first of
    /// those claims, oldest first, each with its member's turn ends around
    /// it; and the parts kept of those given back (COST_PART): a start
    /// rebuilds each task's cost from them.
    pub fn held_claims(&self) -> Result<(Vec<HeldClaim>, CostParts)> {
        let mut rows = self.db.query(HELD_EVENTS, ())?;
        let mut held = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            let kind = match (text(r, 1), text(r, 2)) {
                ("assign", "assign.busy") => HeldKind::Busy,
                ("claim" | "assign", _) => HeldKind::Claim,
                ("drop", _) => HeldKind::Drop,
                ("done", _) => HeldKind::Done,
                // a rebase's failed check gives a task back as a review does
                (_, "review.back" | "check.back") => HeldKind::Back,
                _ => continue,
            };
            // an /assign from before it kept its task
            let Some(task) = r.get(0).and_then(Value::as_int64) else { continue };
            // A member's drop.give can name the next owner, not the one leaving.
            let whom = text(r, 4);
            let who = match (text(r, 1), text(r, 2)) {
                ("review", _) => whom,
                ("drop", "drop.drop" | "drop.reopen") if !whom.is_empty() => whom,
                _ => text(r, 3),
            };
            held.push(HeldClaim { task, kind, who: who.to_owned(), at: r.get(5).and_then(Value::as_timestamp), before: None, after: None });
        }
        rows.error().map_or(Ok(()), Err)?;
        // each member's turn ends from the last before its first event on,
        // one read each
        let mut names: Vec<&str> = held.iter().map(|h| h.who.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        let mut ends: HashMap<String, Vec<TurnEnd>> = HashMap::new();
        for name in names {
            let Some(first) = held.iter().filter(|h| h.who == name).find_map(|h| h.at) else { continue };
            let mut rows = self.turns_from.query((name, first))?;
            let mut mine = Vec::new();
            while rows.advance() {
                let r = rows.current_row();
                if let Some(at) = r.get(1).and_then(Value::as_timestamp) {
                    mine.push((r.get(0).and_then(Value::as_float64).unwrap_or(0.0), at));
                }
            }
            rows.error().map_or(Ok(()), Err)?;
            ends.insert(name.to_owned(), mine);
        }
        for h in &mut held {
            let (Some(at), Some(mine)) = (h.at, ends.get(&h.who)) else { continue };
            let n = mine.partition_point(|t| t.1 <= at);
            (h.before, h.after) = (n.checked_sub(1).map(|n| mine[n]), mine.get(n).copied());
        }
        let mut rows =
            self.db.query(&format!("SELECT task, value, note FROM metrics WHERE name = '{COST_PART}' AND author = '{SYSTEM}' AND task IN ({HELD})"), ())?;
        let mut parts = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            parts.push((int(r, 0), r.get(1).and_then(Value::as_float64).unwrap_or(0.0), Paid::of(text(r, 2))));
        }
        rows.error().map_or(Ok((held, parts)), Err)
    }

    /// What member `name`'s turns ended after `from` to `to` used, as
    /// requests_between counts an OpenAI member's requests.
    pub fn turns_between(&self, name: &str, from: At, to: At) -> Result<[u64; 4]> {
        sums(self.turns_between.query((name, from, to))?)
    }

    /// What member `name`'s turns under `provider` used, all of them, as
    /// each turn kept it.
    pub fn turns_used(&self, name: &str, provider: &str) -> Result<[u64; 4]> {
        sums(self.turns_used.query((name, provider))?)
    }

    /// Cumulative tokens recorded on `agents` for member `name` by turns
    /// that kept them (`[0, input, cached, output]`); `[0; 4]` when none
    /// are recorded.
    pub fn kept_tokens(&self, name: &str) -> Result<[u64; 4]> {
        let mut rows = self.antigravity_tokens_of.query((name,))?;
        let mut out = [0; 4];
        if rows.advance() {
            let r = rows.current_row();
            for (i, slot) in out[1..].iter_mut().enumerate() {
                *slot = u64::try_from(int(r, i)).unwrap_or(0);
            }
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// Restore the base for historical accounting and reported USD for the
    /// active harness. A different harness's latest turn has no report here.
    pub fn turn_cost(&self, name: &str, provider: Option<&str>) -> Result<(Option<f64>, Option<f64>)> {
        let mut rows = self.turn_base_of.query((name,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok((None, None)), Err);
        }
        let row = rows.current_row();
        let base = row.get(0).and_then(Value::as_float64);
        let usd = if provider.is_some() && row.get(1).and_then(Value::as_str) == provider { row.get(2).and_then(Value::as_float64) } else { None };
        rows.error().map_or(Ok((base, usd)), Err)
    }

    /// What Claude member `name` had spent on the API in all, as its last
    /// turn ended: 0 for a turn from before it was kept.
    pub fn turn_api(&self, name: &str) -> Result<f64> {
        let mut rows = self.turn_api_of.query((name,))?;
        let api = if rows.advance() { rows.current_row().get(0).and_then(Value::as_float64) } else { None };
        rows.error().map_or(Ok(api.unwrap_or(0.0)), Err)
    }

    /// Member `name`'s last `n` turns, oldest first: its spend in all and its
    /// context at each.
    pub fn turns(&self, name: &str, n: usize) -> Result<Vec<(f64, u64)>> {
        let mut rows = self.turns_of.query((name, n as i64))?;
        let mut out = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            out.push((r.get(0).and_then(Value::as_float64).unwrap_or(0.0), int(r, 1) as u64));
        }
        out.reverse();
        rows.error().map_or(Ok(out), Err)
    }

    /// Counts one use of the person's command or button `name`.
    pub fn used(&self, name: &str) -> Result<()> {
        self.use_add.execute((name,))?;
        Ok(())
    }

    /// Each command and button the person used, and how often, the most
    /// used first.
    pub fn uses(&self) -> Result<Vec<(String, i64)>> {
        let mut rows = self.uses_all.query(())?;
        let mut out = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            out.push((text(r, 0).to_owned(), int(r, 1)));
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// What the group spent on each of the last `n` days by the local
    /// clock, oldest first, today last: the sum of its turns' spend, a
    /// member's first turn counting none. A turn whose cost is below the
    /// one before counts none too: a killed process resumes its session at
    /// the cost it last saved, and the rest counts on from there.
    pub fn days(&self, n: usize) -> Result<Vec<f64>> {
        use chrono::{Days, Local, TimeZone};
        let today = Local::now().date_naive();
        let first = today - Days::new(n as u64 - 1);
        let since = Local.from_local_datetime(&first.and_hms_opt(0, 0, 0).unwrap()).earliest().map_or(chrono::Utc::now(), |t| t.to_utc());
        let mut rows = self.turns_spent.query((since,))?;
        let mut out = vec![0.0; n];
        while rows.advance() {
            let r = rows.current_row();
            let (Some(hour), Some(spent)) = (r.get(0).and_then(Value::as_timestamp), r.get(1).and_then(Value::as_float64)) else { continue };
            if let Some(slot) = out.get_mut((hour.with_timezone(&Local).date_naive() - first).num_days() as usize) {
                *slot += spent;
            }
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// Count recorded member turns by local day, not by tool call or provider request.
    pub fn activity_days<T: chrono::TimeZone>(
        &self,
        first: chrono::NaiveDate,
        today: chrono::NaiveDate,
        zone: &T,
    ) -> Result<std::collections::BTreeMap<chrono::NaiveDate, u64>> {
        let since = |day: chrono::NaiveDate, fallback: chrono::TimeDelta| {
            let midnight = day.and_time(chrono::NaiveTime::MIN);
            zone.from_local_datetime(&midnight).earliest().map_or_else(|| midnight.and_utc() + fallback, |at| at.to_utc())
        };
        // At a skipped midnight, read an extra day and filter by local date below.
        let start = since(first, chrono::TimeDelta::days(-1));
        let end = since(today + chrono::Days::new(1), chrono::TimeDelta::days(1));
        // Quarter hours preserve local day boundaries in current civil time zones,
        // including half-hour and quarter-hour UTC offsets.
        let mut rows = self.db.query_with_timeout(
            "SELECT TIME_TRUNC('15m', at) AS bucket, COUNT(*) FROM turns \
             WHERE at >= $1 AND at < $2 AND name <> $3 GROUP BY TIME_TRUNC('15m', at)",
            (start, end, RECAP),
            750,
        )?;
        let mut out = std::collections::BTreeMap::new();
        while rows.advance() {
            let row = rows.current_row();
            if let Some(at) = row.get(0).and_then(Value::as_timestamp) {
                let day = at.with_timezone(zone).date_naive();
                if (first..=today).contains(&day) {
                    *out.entry(day).or_default() += int(row, 1) as u64;
                }
            }
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// Each task's measurements by name: its first and last value, the
    /// last one's unit, how many, and all of them.
    pub fn metrics(&self, out: &mut Vec<Measured>) -> Result<()> {
        Self::read_metrics(self.metric_all.query(())?, out)
    }

    fn read_metrics(mut rows: Rows, out: &mut Vec<Measured>) -> Result<()> {
        while rows.advance() {
            let r = rows.current_row();
            let (task, name, value) = (int(r, 0), text(r, 1), r.get(2).and_then(Value::as_float64).unwrap_or(0.0));
            let paid = paid_of(name, text(r, 4), text(r, 5), value);
            match out.last_mut() {
                Some(m) if m.task == task && m.name == name => {
                    m.last = value;
                    m.unit = text(r, 3).to_owned();
                    m.n += 1;
                    m.values.push(value);
                    // collab's last row decides
                    if let Some(paid) = paid {
                        m.paid = paid;
                    }
                }
                _ => {
                    let paid = paid.flatten();
                    out.push(Measured { task, name: name.to_owned(), first: value, last: value, unit: text(r, 3).to_owned(), n: 1, values: vec![value], paid })
                }
            }
        }
        rows.error().map_or(Ok(()), Err)
    }
}

fn msgs(mut rows: Rows, out: &mut Vec<Msg>) -> Result<()> {
    while rows.advance() {
        let r = rows.current_row();
        out.push(Msg { id: int(r, 0), author: text(r, 1).to_owned(), kind: text(r, 2).to_owned(), body: text(r, 3).to_owned() });
    }
    rows.error().map_or(Ok(()), Err)
}

/// The context a last request (`Session::last_in`) leaves: its input and
/// output, none after a compaction.
pub fn context_of(LastRequest { compact, tokens: [input, _, output, _], .. }: LastRequest) -> u64 {
    if compact { 0 } else { input + output }
}

fn last_request(mut rows: Rows) -> Result<Option<LastRequest>> {
    if !rows.advance() {
        return rows.error().map_or(Ok(None), Err);
    }
    let r = rows.current_row();
    Ok(Some(LastRequest {
        compact: text(r, 0) == "compact",
        tokens: std::array::from_fn(|i| u64::try_from(int(r, i + 1)).unwrap_or_default()),
        at: r.get(5).and_then(Value::as_timestamp).map(|t| t.timestamp_millis()),
    }))
}

/// The one row of a COUNT and three SUMs, as counts; none summed is 0.
fn sums(mut rows: Rows) -> Result<[u64; 4]> {
    let mut sums = [0; 4];
    if rows.advance() {
        let r = rows.current_row();
        for (i, s) in sums.iter_mut().enumerate() {
            *s = u64::try_from(int(r, i)).unwrap_or(0);
        }
    }
    rows.error().map_or(Ok(sums), Err)
}

/// A background job's end goes in its member's conversation. One whose
/// end was not kept done (the store failed) is told from started: no
/// restart's sweep says it ended again.
const JOB_TOLD: &str = "UPDATE calls SET status = 'told' WHERE session = $1 AND call = $2 AND tool = 'job' AND status IN ('started', 'done')";

/// Whether `JOB_TOLD` changed job `call`'s row, `rows` of them.
fn job_told(rows: i64, session: &str, call: &str) -> Result<()> {
    match rows {
        1 => Ok(()),
        _ => Err(stoolap::Error::internal(format!("background job {call} is not kept in session {session}"))),
    }
}

/// Adds a native wake's user `item` to conversation `session`, keeps the
/// background jobs `told` as taken by it and stores its read position
/// `seen`, if any, never back, in transaction `tx`.
fn item_seen(tx: &mut stoolap::ApiTransaction, session: &str, item: &serde_json::value::RawValue, told: &[&str], seen: Option<(&str, i64)>) -> Result<()> {
    tx.execute("INSERT INTO openai_items (session, item) VALUES ($1, $2)", (session, item.get()))?;
    for &call in told {
        job_told(tx.execute(JOB_TOLD, (session, call))?, session, call)?;
    }
    if let Some((name, seen)) = seen {
        tx.execute("UPDATE agents SET seen = $1 WHERE name = $2 AND seen < $1", (seen, name))?;
    }
    Ok(())
}

fn int(r: &Row, i: usize) -> i64 {
    r.get(i).and_then(Value::as_int64).unwrap_or(0)
}

fn text(r: &Row, i: usize) -> &str {
    r.get(i).and_then(Value::as_str).unwrap_or("")
}

/// The `tier` column `i`.
fn tier(r: &Row, i: usize) -> crate::openai_accounting::Tier {
    crate::openai_accounting::Tier::of_kept(r.get(i).and_then(Value::as_str))
}

/// The actor, task, sha, step and whom columns from `i` on.
/// A row of id, author, kind, body, at and the About columns.
fn recent(r: &Row) -> Recent {
    Recent {
        id: int(r, 0),
        author: text(r, 1).to_owned(),
        kind: text(r, 2).to_owned(),
        body: text(r, 3).to_owned(),
        at: r.get(4).and_then(Value::as_timestamp),
        about: about(r, 5),
    }
}

fn about(r: &Row, i: usize) -> About {
    let text = |at: usize| r.get(at).and_then(Value::as_str).map(str::to_owned);
    About { actor: text(i), task: r.get(i + 1).and_then(Value::as_int64), sha: text(i + 2), step: text(i + 3), whom: text(i + 4), recorded_at: None }
}

#[cfg(test)]
mod tests;
