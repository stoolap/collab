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
mod members;
mod messages;
pub(crate) mod open_questions;
mod outside_posts;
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
mod spend;
mod stack;
pub mod task_context;
mod task_effort;
mod task_panel;
mod tasks;
pub(crate) mod tool_moves;
pub use messages::{About, Msg, Poll, Recent};
pub(crate) use messages::{InboxSearchPost, OpenPoll};
pub(crate) use openai_migration::backup::BACKUP;
pub(crate) use outside_posts::OutsidePost;
pub(crate) use plan_delegation::PLAN_MEMBER;
pub(crate) use project_check::CheckOffer;
pub(crate) use questions::QuestionDelivery;
pub(crate) use receipts::{Receipt, ReceiptKind, ReceiptLine, ReceiptResult, ReceiptRows};
pub use report::{ReportBatch, ReportTask};
#[cfg(test)]
use schema::SCHEMA;
pub use schema::{MESSAGES_WARN, create, init_schema, table_rows};
#[cfg(test)]
use spend::HELD_EVENTS;
pub use spend::{CLAUDE_OTHER, COST_PART, CostParts, HeldClaim, HeldKind, Measured, Paid, TurnEnd, measured_of, paid_of};
use spend::{HELD, sums};
#[cfg(all(test, unix))]
pub(crate) use stack::MergeNotice;
pub(crate) use stack::{Carried, Fate, Moved, Shown, StackBranch, StackBuild, StackMove, StackTask, StackWait, WaitKind};
pub(crate) use task_effort::{TaskEffort, changed_effort, effort_change, effort_refused, effort_value, take_effort, task_criteria, task_effort, with_effort};
pub use task_panel::{PanelTask, PanelTaskDetail, PanelTaskEvent, PanelTaskStage, PanelTasks};
pub(crate) use tasks::DeliveryCommands;
pub(crate) use tasks::PrDelivery;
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

fn move_openai_rows(table: &str) -> String {
    format!("UPDATE {table} SET session = $1 WHERE session = $2")
}

/// How long a member's own query may run, in ms.
const QUERY_MS: u64 = 10_000;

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
    turns_unpriced: Statement,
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

pub type At = chrono::DateTime<chrono::Utc>;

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
                "INSERT INTO turns (name, cost, base, context, requests, input, cached, output, api, provider, reported_usd, at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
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
            turns_unpriced: db
                .prepare(&format!("SELECT id FROM turns WHERE name = $1 AND at > $2 AND at <= $3 AND provider = '{}' LIMIT 1", spend::CLAUDE_OTHER))?,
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

#[cfg(test)]
mod tests;
