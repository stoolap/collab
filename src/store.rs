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

#[cfg(test)]
mod openai_plans;
pub(crate) mod openai_rename;
mod openai_retention;
mod query;
mod rename_backup;
pub(crate) use rename_backup::BACKUP;

const MOVED_OPENAI_TABLES: [&str; 6] = ["openai_items", "openai_prompts", "openai_requests", "openai_web", "calls", "openai_session_summary"];
const WEB_OFFER: &str = "INSERT INTO openai_web (sign_in, state, session) VALUES ($1, 'trying', $2)";
const WEB_STATE: &str = "SELECT state, session FROM openai_web WHERE sign_in = $1";
const WEB_TOOK: &str = "UPDATE openai_web SET state = 'ok' WHERE sign_in = $1 AND state = 'trying'";
const WEB_REFUSE: &str = "UPDATE openai_web SET state = 'refused', why = $2 WHERE sign_in = $1";
const WEB_ADD_REFUSAL: &str = "INSERT INTO openai_web (sign_in, state, why) VALUES ($1, 'refused', $2)";
const API_SPEND: &str = "SELECT name, model, api, COUNT(*), SUM(input), SUM(CASE WHEN cached > input THEN input ELSE cached END), SUM(output), MAX(input) \
                         FROM openai_requests GROUP BY name, model, api";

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

const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS agents (id INTEGER PRIMARY KEY AUTO_INCREMENT, name TEXT NOT NULL UNIQUE, seen INTEGER NOT NULL DEFAULT 0)",
    "CREATE TABLE IF NOT EXISTS messages (id INTEGER PRIMARY KEY, author TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL, at TIMESTAMP DEFAULT NOW())",
    "CREATE TABLE IF NOT EXISTS tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open', owner TEXT, author TEXT NOT NULL, note TEXT)",
    "CREATE INDEX IF NOT EXISTS tasks_status ON tasks (status)",
    "CREATE INDEX IF NOT EXISTS tasks_owner ON tasks (owner)",
    // the Claude Code session a member collab runs goes on with, and the
    // outside session it was forked from, if any
    "CREATE TABLE IF NOT EXISTS sessions (id INTEGER PRIMARY KEY AUTO_INCREMENT, name TEXT NOT NULL UNIQUE, session TEXT NOT NULL, origin TEXT)",
    // a poll's options are one per line; a vote's choice counts from 0
    "CREATE TABLE IF NOT EXISTS polls (id INTEGER PRIMARY KEY, author TEXT NOT NULL, question TEXT NOT NULL, options TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open')",
    "CREATE TABLE IF NOT EXISTS votes (id INTEGER PRIMARY KEY AUTO_INCREMENT, poll INTEGER NOT NULL, voter TEXT NOT NULL, choice INTEGER NOT NULL, reason TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS votes_poll ON votes (poll)",
    // a member's measurement on a task, at its branch's commit (poll 11)
    "CREATE TABLE IF NOT EXISTS metrics (id INTEGER PRIMARY KEY AUTO_INCREMENT, task INTEGER NOT NULL, author TEXT NOT NULL, name TEXT NOT NULL, \
     value FLOAT NOT NULL, unit TEXT, sha TEXT, note TEXT, at TIMESTAMP DEFAULT NOW())",
    "CREATE INDEX IF NOT EXISTS metrics_task ON metrics (task)",
    // a member's turn as it ended: what it had spent in all and the tokens
    // its context held, so the Spend window carries on across a restart
    "CREATE TABLE IF NOT EXISTS turns (id INTEGER PRIMARY KEY AUTO_INCREMENT, name TEXT NOT NULL, cost FLOAT NOT NULL, context INTEGER NOT NULL, \
     at TIMESTAMP DEFAULT NOW())",
    "CREATE INDEX IF NOT EXISTS turns_name ON turns (name)",
    // how often the person used each slash command and button, kept here
    // only, so what nobody uses can be cut
    "CREATE TABLE IF NOT EXISTS uses (id INTEGER PRIMARY KEY AUTO_INCREMENT, name TEXT NOT NULL UNIQUE, n INTEGER NOT NULL)",
    // an OpenAI member's tool call by its session and the model's id for
    // it: 'started' before its effect, 'done' with its result after, so
    // the same call delivered again is answered, not run again (plan
    // #8608); a command's group (pgid, its leader's start) once it runs;
    // is_error: what the tool answered was an error (done is not success)
    "CREATE TABLE IF NOT EXISTS calls (id INTEGER PRIMARY KEY AUTO_INCREMENT, session TEXT NOT NULL, call TEXT NOT NULL, tool TEXT NOT NULL, \
     status TEXT NOT NULL, result TEXT, is_error BOOLEAN, pgid INTEGER, started INTEGER)",
    "CREATE UNIQUE INDEX IF NOT EXISTS calls_key ON calls (session, call)",
    // an OpenAI member's conversation, an item a row in its order, as the
    // model's service gave it or collab sent it (task 872): resumed from
    // here, as the request's input
    "CREATE TABLE IF NOT EXISTS openai_items (id INTEGER PRIMARY KEY AUTO_INCREMENT, session TEXT NOT NULL, item TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS openai_items_session ON openai_items (session)",
    // an OpenAI session's instructions, kept as its first request sent
    // them: each request after sends the same bytes, over a /rename or a
    // restart, until a compaction moves it to new ones (task 950)
    "CREATE TABLE IF NOT EXISTS openai_prompts (id INTEGER PRIMARY KEY AUTO_INCREMENT, session TEXT NOT NULL, instructions TEXT NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS openai_prompts_session ON openai_prompts (session)",
    // what the service said of the web_search tool for a sign-in (task
    // 985, fable #10448): trying in `session`, the one session offered it
    // until an answer; ok; or refused, with why. No row: not tried yet.
    // A new sign-in has a new key, so only it tries again
    "CREATE TABLE IF NOT EXISTS openai_web (id INTEGER PRIMARY KEY AUTO_INCREMENT, sign_in TEXT NOT NULL, state TEXT NOT NULL, session TEXT, why TEXT)",
    "CREATE UNIQUE INDEX IF NOT EXISTS openai_web_sign_in ON openai_web (sign_in)",
    // an OpenAI member's request to the model's service, as it ended (task
    // 943): its turn (the turn's start, unix ms) and its place in it,
    // kind turn, compact or btw, the tokens, the last try's HTTP status
    // (none: no answer), the error's code (none: it went well; unkept: a
    // compaction's answer whose summary did not become the conversation,
    // its status still 200), the tries and how long they took; no body,
    // text or credential
    "CREATE TABLE IF NOT EXISTS openai_requests (id INTEGER PRIMARY KEY AUTO_INCREMENT, at TIMESTAMP DEFAULT NOW(), name TEXT NOT NULL, \
     session TEXT NOT NULL, turn INTEGER NOT NULL, seq INTEGER NOT NULL, kind TEXT NOT NULL, model TEXT NOT NULL, effort TEXT, \
     input INTEGER NOT NULL, cached INTEGER NOT NULL, output INTEGER NOT NULL, reasoning INTEGER NOT NULL, status INTEGER, error TEXT, \
     tries INTEGER NOT NULL, ms INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS openai_requests_name ON openai_requests (name)",
    "CREATE INDEX IF NOT EXISTS openai_requests_session ON openai_requests (session)",
];

/// Creates the tables and indexes if they are missing.
pub fn init_schema(db: &Database) -> Result<()> {
    for sql in SCHEMA {
        db.execute(sql, ())?;
    }
    // added later: the member that reviews a finished task, the task a
    // subtask is part of, the commit a task was done at and the commit of
    // a member's branch last approved
    for sql in [
        "ALTER TABLE tasks ADD COLUMN reviewer TEXT",
        "ALTER TABLE tasks ADD COLUMN parent INTEGER",
        "ALTER TABLE tasks ADD COLUMN done_at TEXT",
        "ALTER TABLE agents ADD COLUMN approved TEXT",
        // a task's acceptance criteria, one per line
        "ALTER TABLE tasks ADD COLUMN accept TEXT",
        // a message the person keeps as a standing decision
        "ALTER TABLE messages ADD COLUMN kept BOOLEAN",
        // what its last owner left for the next one
        "ALTER TABLE tasks ADD COLUMN handoff TEXT",
        // what a notice of collab's is about, read as fields, not from its text
        "ALTER TABLE messages ADD COLUMN actor TEXT",
        "ALTER TABLE messages ADD COLUMN task INTEGER",
        "ALTER TABLE messages ADD COLUMN sha TEXT",
        "ALTER TABLE messages ADD COLUMN step TEXT",
        "ALTER TABLE messages ADD COLUMN whom TEXT",
        // the pull request a task was done as
        "ALTER TABLE tasks ADD COLUMN pr INTEGER",
        // when a scheduled task comes on the board, in unix seconds
        "ALTER TABLE tasks ADD COLUMN due INTEGER",
        // what a turn's requests used, as AgentEvent::Used says (task 952)
        "ALTER TABLE turns ADD COLUMN requests INTEGER",
        "ALTER TABLE turns ADD COLUMN input INTEGER",
        "ALTER TABLE turns ADD COLUMN cached INTEGER",
        "ALTER TABLE turns ADD COLUMN output INTEGER",
        // an OpenAI session's tools' JSON, kept with its instructions (task
        // 983); none: a session from before, sent the tools of then
        "ALTER TABLE openai_prompts ADD COLUMN tools TEXT",
        // a task done with no commit: nothing of it merges (task 988)
        "ALTER TABLE tasks ADD COLUMN no_commit BOOLEAN",
        // NULL identifies an older request made with a ChatGPT plan.
        "ALTER TABLE openai_requests ADD COLUMN api BOOLEAN",
        "ALTER TABLE openai_prompts ADD COLUMN api BOOLEAN",
        // what a Claude member spent on the API in all, as its turn ended
        // (task 1112); NULL for another member and a turn from before
        "ALTER TABLE turns ADD COLUMN api FLOAT",
    ] {
        match db.execute(sql, ()) {
            Ok(_) | Err(stoolap::Error::DuplicateColumn) => {}
            Err(e) => return Err(e),
        }
    }
    // what a member spent in the sessions it left, as its turn ended; as it
    // is added, the spend kept before it is corrected
    match db.execute("ALTER TABLE turns ADD COLUMN base FLOAT", ()) {
        Ok(_) => correct_spend(db),
        Err(stoolap::Error::DuplicateColumn) => Ok(()),
        Err(e) => Err(e),
    }?;
    openai_retention::init(db)
}

/// Above this many messages collab says so once a start; it deletes none
/// (task 1078).
pub const MESSAGES_WARN: i64 = 100_000;

/// Each table of the database with its rows, by name. Stoolap answers a
/// bare COUNT(*) from its row counts, not a scan (task 1078).
pub fn table_rows(db: &Database) -> Result<Vec<(String, i64)>> {
    let mut tables = db.query("SHOW TABLES", ())?.map(|row| row?.get::<String>(0)).collect::<Result<Vec<_>>>()?;
    tables.sort();
    tables
        .into_iter()
        .map(|t| {
            let n = db.query_one::<i64, _>(&format!("SELECT COUNT(*) FROM {t}"), ())?;
            Ok((t, n))
        })
        .collect()
}

/// A turn that adds this much is no turn's spend: before turns kept a base,
/// a member's first turn after a restart added its session's whole spend
/// again (#6834), $5 to $75, where a turn costs cents to a dollar or two.
const JUMP: f64 = 5.0;

/// Takes the restart jumps out of the spend kept before turns had a base,
/// once: each member's turns, then the task and group costs measured on
/// them since the first turn kept. What was there stays in
/// turns_uncorrected and metrics_uncorrected.
fn correct_spend(db: &Database) -> Result<()> {
    type At = chrono::DateTime<chrono::Utc>;
    let mut turns: Vec<(i64, String, f64, At)> = Vec::new();
    let mut rows = db.query("SELECT id, name, cost, at FROM turns ORDER BY id", ())?;
    while rows.advance() {
        let r = rows.current_row();
        if let Some(at) = r.get(3).and_then(Value::as_timestamp) {
            turns.push((int(r, 0), text(r, 1).to_owned(), r.get(2).and_then(Value::as_float64).unwrap_or(0.0), at));
        }
    }
    rows.error().map_or(Ok(()), Err)?;
    let Some(first) = turns.first().map(|t| t.3) else { return Ok(()) };
    db.execute("CREATE TABLE turns_uncorrected AS SELECT * FROM turns", ())?;
    db.execute("CREATE TABLE metrics_uncorrected AS SELECT * FROM metrics", ())?;
    // each member's spend in all at each of its turns, the jumps left out
    let mut spend: HashMap<String, Vec<(At, f64)>> = HashMap::new();
    let mut kept: HashMap<String, f64> = HashMap::new();
    for (id, name, cost, at) in turns {
        let before = kept.insert(name.clone(), cost).unwrap_or(0.0);
        // less than before: a member removed and added again starts at $0
        let turn = if cost < before { cost } else { cost - before };
        let line = spend.entry(name).or_default();
        let sum = line.last().map_or(0.0, |l| l.1) + if turn < JUMP { turn } else { 0.0 };
        line.push((at, sum));
        if sum != cost {
            db.execute("UPDATE turns SET cost = $1 WHERE id = $2", (sum, id))?;
        }
    }
    let spent = |name: &str, t: At| spend.get(name).and_then(|l| l.iter().rev().find(|p| p.0 <= t)).map(|p| p.1);
    // who claimed each task first and when, who finished it and when
    let mut claimed: HashMap<i64, At> = HashMap::new();
    let mut done: Vec<(i64, String, At)> = Vec::new();
    let mut rows = db.query("SELECT kind, task, actor, body, at FROM messages WHERE kind IN ('claim', 'done') ORDER BY id", ())?;
    while rows.advance() {
        let r = rows.current_row();
        let Some(at) = r.get(4).and_then(Value::as_timestamp) else { continue };
        // a notice from before collab kept its task and actor: "@bob claimed task 7…"
        let body = text(r, 3);
        let actor = r.get(2).and_then(Value::as_str).or_else(|| body.strip_prefix('@')?.split(' ').next());
        let task = r.get(1).and_then(Value::as_int64).or_else(|| body.split(" task ").nth(1)?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
        let (Some(actor), Some(task)) = (actor, task) else { continue };
        if text(r, 0) == "claim" {
            claimed.entry(task).or_insert(at);
        } else {
            done.push((task, actor.to_owned(), at));
        }
    }
    rows.error().map_or(Ok(()), Err)?;
    // a task's cost: what its finisher spent from its first claim to the
    // done; a merge's group cost: what all spent since the merge before
    let mut fixed = Vec::new();
    let mut merged: Option<At> = None;
    let mut rows = db.query("SELECT id, task, name, at FROM metrics WHERE name IN ('cost', 'group cost') ORDER BY id", ())?;
    while rows.advance() {
        let r = rows.current_row();
        let (id, task) = (int(r, 0), int(r, 1));
        let Some(at) = r.get(3).and_then(Value::as_timestamp) else { continue };
        let value = if text(r, 2) == "cost" {
            let owner = done.iter().rev().find(|d| d.0 == task && d.2 <= at).map(|d| d.1.as_str());
            match (owner, claimed.get(&task).filter(|&&c| c >= first)) {
                (Some(owner), Some(&claim)) => spent(owner, at).zip(spent(owner, claim)).map(|(a, b)| a - b),
                _ => None,
            }
        } else {
            let since = merged.replace(at).filter(|&m| m >= first);
            since.map(|since| spend.keys().map(|n| spent(n, at).unwrap_or(0.0) - spent(n, since).unwrap_or(0.0)).sum())
        };
        if let Some(value) = value {
            fixed.push((value.max(0.0), id));
        }
    }
    rows.error().map_or(Ok(()), Err)?;
    for (value, id) in fixed {
        db.execute("UPDATE metrics SET value = $1 WHERE id = $2", (value, id))?;
    }
    Ok(())
}

/// A message from before: who, its kind, its text and when (UTC).
pub struct Recent {
    pub id: i64,
    pub author: String,
    pub kind: String,
    pub body: String,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    pub about: About,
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
    /// owner, task 1103); assign.busy (the user's /assign came in its
    /// member's turn, task 1105); review.approve,
    /// review.back, review.hand (a review handed to another member);
    /// merge.ok, merge.fail; drop.drop, drop.give; restart.ask,
    /// restart.failed (its build), restart.giveup (it waited too long).
    pub step: Option<String>,
    /// The other member: the reviewer a done or a check's pass wakes, the
    /// owner a review goes to, the member a review is handed to.
    pub whom: Option<String>,
}

impl About {
    /// The notice of `actor` on `task`, at `step`.
    pub fn of(actor: &str, task: Option<i64>, step: Option<&str>) -> About {
        About { actor: Some(actor.to_owned()), task, step: step.map(str::to_owned), ..About::default() }
    }
}

/// A task's status, owner, title and the task it is part of.
pub type TaskRow = (String, Option<String>, String, Option<i64>);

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
    /// done with no commit: no branch waits on it (task 988)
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
    /// and the value, for the budget's median (task 1094).
    pub paid: Option<(Paid, f64)>,
}

/// How a member pays for what a task cost (task 1094), kept in the note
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
    if name != "cost" || author != crate::hub::SYSTEM {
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
    api_spend: Option<std::sync::Arc<crate::harness::openai::pricing::Ledger>>,
    retained: (i64, Option<At>),
    insert_msg: Statement,
    delete_msg: Statement,
    read_msgs: Statement,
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
    task_add: Statement,
    task_accept: Statement,
    set_accept: Statement,
    task_handoff: Statement,
    task_pr: Statement,
    task_author: Statement,
    last_pr: Statement,
    set_pr: Statement,
    claim: Statement,
    task_get: Statement,
    done: Statement,
    parts: Statement,
    settled_parts: Statement,
    finished: Statement,
    schedule: Statement,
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
    hand_off: Statement,
    session_get: Statement,
    session_set: Statement,
    session_drop: Statement,
    call_get: Statement,
    call_start: Statement,
    call_group: Statement,
    call_finish: Statement,
    calls_open: Statement,
    item_add: Statement,
    items_get: Statement,
    items_drop: Statement,
    prompt_get: Statement,
    prompt_add: Statement,
    prompt_update: Statement,
    prompt_route: Statement,
    prompt_drop: Statement,
    request_add: Statement,
    request_route: Statement,
    request_move_summary: Statement,
    request_kept: Statement,
    side_refused: Statement,
    requests_between: Statement,
    requests_in: Statement,
    last_in: Statement,
    set_done_at: Statement,
    no_commit: Statement,
    passed_since_done: Statement,
    set_approved: Statement,
    approved: Statement,
    done_ats: Statement,
    passed: Statement,
    metric_add: Statement,
    metric_runs: Statement,
    metric_all: Statement,
    turn_add: Statement,
    turns_of: Statement,
    turns_between: Statement,
    turns_from: Statement,
    turn_base_of: Statement,
    turn_api_of: Statement,
    turns_spent: Statement,
    use_add: Statement,
    uses_all: Statement,
    last_done: Statement,
    last_review: Statement,
    plan_get: Statement,
    plan_set: Statement,
    plan_last: Statement,
    last_poll: Statement,
    poll_add: Statement,
    poll_get: Statement,
    poll_close: Statement,
    polls_open: Statement,
    vote_add: Statement,
    votes: Statement,
}

/// An OpenAI member's request to the model's service, as it ended (task 943).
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
/// measurement, so the views of a task's metrics leave it out (task 1093).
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
    /// opens as a claim's, and that turn stays with the task it had
    /// (task 1105).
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
pub struct Ended<'a> {
    pub usage: &'a crate::harness::openai::responses::Usage,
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

/// What `claim` and `done` found when they changed nothing.
pub enum Refusal {
    NoSuchTask,
    /// The task's status and owner.
    Held {
        status: String,
        owner: Option<String>,
    },
}

impl Session {
    pub fn new(db: Database) -> Result<Session> {
        Ok(Session {
            api_spend: None,
            retained: (0, None),
            insert_msg: db.prepare("INSERT INTO messages (id, author, kind, body, actor, task, sha, step, whom) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)")?,
            delete_msg: db.prepare("DELETE FROM messages WHERE id = $1 AND author = $2")?,
            read_msgs: db.prepare("SELECT id, author, kind, body FROM messages WHERE id > $1 ORDER BY id LIMIT $2")?,
            older_msgs: db.prepare("SELECT id, author, kind, body FROM messages WHERE id < $1 ORDER BY id DESC LIMIT $2")?,
            recent_msgs: db.prepare("SELECT id, author, kind, body, at, actor, task, sha, step, whom FROM messages WHERE kind <> 'join' AND kind <> 'leave' ORDER BY id DESC LIMIT $1")?,
            last_msg: db.prepare("SELECT MAX(id) FROM messages")?,
            last_task: db.prepare("SELECT MAX(id) FROM tasks")?,
            open_leaves: db.prepare("SELECT COUNT(*) FROM tasks t WHERE t.status = 'open' AND NOT EXISTS (SELECT 1 FROM tasks p WHERE p.parent = t.id)")?,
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
            polls_open: db.prepare("SELECT id, question FROM polls WHERE status = 'open' ORDER BY id")?,
            vote_add: db.prepare("INSERT INTO votes (poll, voter, choice, reason) VALUES ($1, $2, $3, $4)")?,
            votes: db.prepare("SELECT voter, choice, reason FROM votes WHERE poll = $1 ORDER BY id")?,
            agent_add: db.prepare("INSERT INTO agents (name) VALUES ($1) ON CONFLICT (name) DO NOTHING")?,
            agent_seen: db.prepare("SELECT id, seen FROM agents WHERE name = $1")?,
            set_seen: db.prepare("UPDATE agents SET seen = $1 WHERE name = $2")?,
            task_add: db.prepare("INSERT INTO tasks (id, title, author, parent, accept) VALUES ($1, $2, $3, $4, $5)")?,
            task_accept: db.prepare("SELECT accept FROM tasks WHERE id = $1")?,
            set_accept: db.prepare("UPDATE tasks SET accept = $2 WHERE id = $1")?,
            task_handoff: db.prepare("SELECT handoff FROM tasks WHERE id = $1")?,
            task_pr: db.prepare("SELECT pr FROM tasks WHERE id = $1")?,
            task_author: db.prepare("SELECT author FROM tasks WHERE id = $1")?,
            last_pr: db.prepare("SELECT id, pr FROM tasks WHERE owner = $1 AND pr IS NOT NULL ORDER BY id DESC LIMIT 1")?,
            set_pr: db.prepare("UPDATE tasks SET pr = $2 WHERE id = $1")?,
            claim: db.prepare("UPDATE tasks SET status = 'claimed', owner = $1 WHERE id = $2 AND status = 'open'")?,
            task_get: db.prepare("SELECT status, owner, title, reviewer, parent FROM tasks WHERE id = $1")?,
            // to review when there is a reviewer, else done; a done task
            // goes to review again when its branch changed after approval,
            // one in review when its owner adds a fix
            // with no commit, no done commit either, in the same step as
            // its review opens: an approval never reads one half (task 988)
            done: db.prepare(
                "UPDATE tasks SET status = $4, note = $1, reviewer = $5, no_commit = $6, done_at = CASE WHEN $6 THEN NULL ELSE done_at END \
                 WHERE id = $2 AND owner = $3 AND (status = 'claimed' OR status = 'done' OR status = 'review')",
            )?,
            parts: db.prepare(
                "SELECT id FROM tasks WHERE parent = $1 AND (status = 'open' OR status = 'claimed' OR status = 'review' OR status = 'scheduled') ORDER BY id",
            )?,
            settled_parts: db.prepare(
                "SELECT id, status, title FROM tasks WHERE parent = $1 AND status <> 'open' AND status <> 'claimed' AND status <> 'review' \
                 AND status <> 'scheduled' ORDER BY id",
            )?,
            finished: db.prepare("SELECT id, title, owner FROM tasks WHERE status = 'done' AND parent IS NULL ORDER BY id DESC LIMIT $1")?,
            // a scheduled task waits off the board until `due`, then is
            // open, or claimed by the owner it was given
            schedule: db.prepare("UPDATE tasks SET status = 'scheduled', due = $1, owner = $2 WHERE id = $3")?,
            due_tasks: db.prepare("SELECT id, title, owner, author FROM tasks WHERE status = 'scheduled' AND due <= $1 ORDER BY id")?,
            open_due: db.prepare("UPDATE tasks SET status = $1 WHERE id = $2 AND status = 'scheduled'")?,
            undone: db.prepare("UPDATE tasks SET status = 'claimed' WHERE id = $1 AND status = 'done'")?,
            release: db.prepare("UPDATE tasks SET status = 'open', owner = NULL WHERE owner = $1 AND status = 'claimed' RETURNING id")?,
            // one scheduled for it still waits, then comes on open
            release_scheduled: db.prepare("UPDATE tasks SET owner = NULL WHERE owner = $1 AND status = 'scheduled'")?,
            scheduled_for: db.prepare("SELECT owner FROM tasks WHERE status = 'scheduled' AND owner IS NOT NULL ORDER BY id")?,
            board: db.prepare(
                "SELECT id, status, owner, title, reviewer, parent, pr, due FROM tasks \
                 WHERE status = 'open' OR status = 'claimed' OR status = 'review' OR status = 'scheduled' ORDER BY COALESCE(parent, id), id",
            )?,
            held: db.prepare("SELECT id, status, owner, reviewer, title, no_commit FROM tasks WHERE status = 'claimed' OR status = 'review' ORDER BY id")?,
            // approved: done; returned: back to its owner
            review: db.prepare("UPDATE tasks SET status = $1, note = $2 WHERE id = $3 AND status = 'review'")?,
            reviews_of: db.prepare("SELECT id, owner, done_at FROM tasks WHERE reviewer = $1 AND status = 'review' ORDER BY id")?,
            set_reviewer: db.prepare("UPDATE tasks SET reviewer = $1 WHERE id = $2 AND status = 'review'")?,
            // its owner drops a claimed task, its author an open one; a
            // scheduled one, its author or the member it is held for
            drop_task: db.prepare(
                "UPDATE tasks SET status = 'dropped', note = $1 WHERE id = $2 \
                 AND ((status = 'claimed' AND owner = $3) OR (status = 'open' AND author = $3) \
                 OR (status = 'scheduled' AND (author = $3 OR owner = $3)))",
            )?,
            hand_off: db.prepare(
                "UPDATE tasks SET status = 'open', owner = NULL, handoff = $1 WHERE id = $2 AND status = 'claimed' AND owner = $3",
            )?,
            session_get: db.prepare("SELECT session, origin FROM sessions WHERE name = $1")?,
            session_set: db.prepare(
                "INSERT INTO sessions (name, session, origin) VALUES ($1, $2, $3) \
                 ON CONFLICT (name) DO UPDATE SET session = $2, origin = $3",
            )?,
            session_drop: db.prepare("DELETE FROM sessions WHERE name = $1")?,
            call_get: db.prepare("SELECT status, result, pgid, started, is_error FROM calls WHERE session = $1 AND call = $2")?,
            call_start: db.prepare("INSERT INTO calls (session, call, tool, status) VALUES ($1, $2, $3, 'started')")?,
            call_group: db.prepare("UPDATE calls SET pgid = $3, started = $4 WHERE session = $1 AND call = $2")?,
            call_finish: db.prepare("UPDATE calls SET status = 'done', result = $3, is_error = $4 WHERE session = $1 AND call = $2 AND status = 'started'")?,
            calls_open: db.prepare("SELECT session, call, pgid, started FROM calls WHERE status = 'started' AND tool = $1")?,
            item_add: db.prepare("INSERT INTO openai_items (session, item) VALUES ($1, $2)")?,
            items_get: db.prepare("SELECT item FROM openai_items WHERE session = $1 ORDER BY id")?,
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
                "INSERT INTO openai_requests (name, session, turn, seq, kind, model, effort, input, cached, output, reasoning, status, error, tries, ms, api) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16) RETURNING id",
            )?,
            request_route: db.prepare(
                "SELECT api FROM openai_prompts WHERE session = $1",
            )?,
            request_move_summary: db.prepare(
                "UPDATE openai_requests SET session = $2, error = NULL WHERE id = $1 AND session = $3 AND kind = 'transition' AND error = 'unkept'",
            )?,
            request_kept: db.prepare("UPDATE openai_requests SET error = NULL WHERE id = $1 AND kind = 'compact' AND error = 'unkept'")?,
            side_refused: db.prepare("SELECT id FROM openai_requests WHERE session = $1 AND kind = 'btw' AND error = $2 AND turn >= $3 LIMIT 1")?,
            // a member's between two turn ends, as a task's (task 1103)
            requests_between: db.prepare(
                "SELECT COUNT(*), SUM(input), SUM(cached), SUM(output) FROM openai_requests WHERE name = $1 AND at > $2 AND at <= $3",
            )?,
            // the id's range first: the session's index alone reads all its
            // rows, 374 µs at 50k (task 1004)
            requests_in: db.prepare(
                "SELECT COUNT(*), SUM(input), SUM(cached), SUM(output), MAX(id) FROM openai_requests WHERE id > $2 AND session = $1",
            )?,
            last_in: db.prepare(
                "SELECT kind, input, cached, output, reasoning, at FROM openai_requests \
                 WHERE session = $1 AND kind IN ('turn', 'compact') AND error IS NULL ORDER BY id DESC LIMIT 1",
            )?,
            set_done_at: db.prepare("UPDATE tasks SET done_at = $1, no_commit = false WHERE id = $2")?,
            no_commit: db.prepare("SELECT no_commit FROM tasks WHERE id = $1")?,
            set_approved: db.prepare("INSERT INTO agents (name, approved) VALUES ($1, $2) ON CONFLICT (name) DO UPDATE SET approved = $2")?,
            approved: db.prepare("SELECT name, approved FROM agents WHERE approved IS NOT NULL")?,
            done_ats: db.prepare("SELECT id, done_at FROM tasks WHERE done_at IS NOT NULL")?,
            passed: db.prepare("SELECT id FROM messages WHERE kind = 'check' AND body LIKE $1 LIMIT 1")?,
            passed_since_done: db.prepare(
                "SELECT id FROM messages WHERE kind = 'check' AND task = $1 AND step IN ('check.pass', 'check.alone') \
                 AND id > (SELECT MAX(id) FROM messages WHERE kind = 'done' AND task = $1) LIMIT 1",
            )?,
            metric_add: db.prepare("INSERT INTO metrics (task, author, name, value, unit, sha, note) VALUES ($1, $2, $3, $4, $5, $6, $7)")?,
            // a given-back part is collab's bookkeeping, no measurement:
            // neither the first nor the count of a member's own of the name
            metric_runs: db.prepare(
                "SELECT value FROM metrics WHERE task = $1 AND name = $2 AND NOT (name = 'cost_part' AND author = 'collab') ORDER BY id",
            )?,
            // a cost's author and note: its route, for the budget (task
            // 1094); plain columns, as a CASE for each row cost 25% more
            metric_all: db.prepare(
                "SELECT task, name, value, unit, author, note FROM metrics WHERE NOT (name = 'cost_part' AND author = 'collab') \
                 ORDER BY task, name, id",
            )?,
            turn_add: db.prepare(
                "INSERT INTO turns (name, cost, base, context, requests, input, cached, output, api) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )?,
            turns_between: db.prepare("SELECT SUM(requests), SUM(input), SUM(cached), SUM(output) FROM turns WHERE name = $1 AND at > $2 AND at <= $3")?,
            // a member's turn ends from the last at or before a time on
            turns_from: db.prepare(
                "SELECT cost, at FROM turns WHERE name = $1 AND id >= COALESCE((SELECT MAX(id) FROM turns WHERE name = $1 AND at <= $2), 0) ORDER BY id",
            )?,
            turns_of: db.prepare("SELECT cost, context FROM turns WHERE name = $1 ORDER BY id DESC LIMIT $2")?,
            turn_base_of: db.prepare("SELECT base FROM turns WHERE name = $1 ORDER BY id DESC LIMIT 1")?,
            // a turn on another provider writes NULL: the Claude total
            // before it holds (task 1112)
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
            // a member's verdict: collab's send-back of a failed check reviews
            // no code, and a review handed over is no verdict (task 984)
            last_review: db.prepare(
                "SELECT actor, step, sha, id FROM messages WHERE task = $1 AND kind = 'review' AND step IN ('review.approve', 'review.back') AND actor <> $2 ORDER BY id DESC LIMIT 1",
            )?,
            // a plan from plan mode: its step says where it is, whom who reviews it
            plan_get: db.prepare("SELECT author, step, whom FROM messages WHERE id = $1 AND kind = 'plan' AND step IS NOT NULL")?,
            plan_set: db.prepare("UPDATE messages SET step = $2 WHERE id = $1 AND kind = 'plan' AND step IS NOT NULL")?,
            plan_last: db.prepare("SELECT step FROM messages WHERE author = $1 AND kind = 'plan' AND step IS NOT NULL ORDER BY id DESC LIMIT 1")?,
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
        let About { actor, task, sha, step, whom } = about;
        self.insert_msg.execute((id, author, kind, body, actor.as_deref(), *task, sha.as_deref(), step.as_deref(), whom.as_deref()))?;
        Ok(())
    }

    /// Removes `author`'s message `id`: a post taken back before it reached
    /// the members it waited for.
    pub fn unpost(&self, id: i64, author: &str) -> Result<()> {
        self.delete_msg.execute((id, author))?;
        Ok(())
    }

    /// The last `limit` messages, oldest first, but for joins and leaves
    /// (every restart has its own): author, kind, body and when it was posted.
    pub fn recent(&self, limit: i64, out: &mut Vec<Recent>) -> Result<()> {
        let mut rows = self.recent_msgs.query((limit,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push(Recent {
                id: int(r, 0),
                author: text(r, 1).to_owned(),
                kind: text(r, 2).to_owned(),
                body: text(r, 3).to_owned(),
                at: r.get(4).and_then(Value::as_timestamp),
                about: about(r, 5),
            });
        }
        out.reverse();
        rows.error().map_or(Ok(()), Err)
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

    /// The open polls' ids, appended to `out`.
    pub fn open_polls(&self, out: &mut Vec<i64>) -> Result<()> {
        let mut rows = self.polls_open.query(())?;
        while rows.advance() {
            out.push(int(rows.current_row(), 0));
        }
        rows.error().map_or(Ok(()), Err)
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

    /// Appends a line for each open poll, with how many of `voters` voted
    /// ("poll 3 (open, 1 of 3 voted) question"); returns how many.
    pub fn poll_board(&self, voters: &[String], out: &mut String) -> Result<usize> {
        let mut open = Vec::new();
        let mut rows = self.polls_open.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            open.push((int(r, 0), text(r, 1).to_owned()));
        }
        if let Some(e) = rows.error() {
            return Err(e);
        }
        for (id, question) in &open {
            let mut voted = 0;
            let mut rows = self.votes.query((*id,))?;
            while rows.advance() {
                voted += usize::from(voters.iter().any(|v| v == text(rows.current_row(), 0)));
            }
            let _ = writeln!(out, "poll {id} (open, {voted} of {} voted) {question}", voters.len());
        }
        Ok(open.len())
    }

    /// Registers the agent if it is new; returns its id and the last message
    /// id it read.
    pub fn join(&self, name: &str) -> Result<(i64, i64)> {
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

    /// The session member `name` goes on with, and the one it was forked from.
    pub fn saved_session(&self, name: &str) -> Result<Option<(String, Option<String>)>> {
        let mut rows = self.session_get.query((name,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((text(r, 0).to_owned(), r.get(1).and_then(Value::as_str).map(str::to_owned))))
    }

    pub fn save_session(&self, name: &str, session: &str, origin: Option<&str>) -> Result<()> {
        self.session_set.execute((name, session, origin))?;
        Ok(())
    }

    /// OpenAI call `call` of `session` as it was kept, if it was.
    pub fn call_of(&self, session: &str, call: &str) -> Result<Option<Call>> {
        let mut rows = self.call_get.query((session, call))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        let group = r.get(2).and_then(Value::as_int64).map(|pgid| (pgid, int(r, 3)));
        Ok(Some(match text(r, 0) {
            "done" => Call::Done { text: text(r, 1).to_owned(), is_error: r.get(4).and_then(Value::as_boolean).unwrap_or(false) },
            _ => Call::Started(group),
        }))
    }

    /// OpenAI call `call` of `session`, a `tool`'s, is about to take
    /// effect: kept before it does. A call kept already is an error, and
    /// stays as it was: of two deliveries at once, one is kept.
    pub fn call_started(&self, session: &str, call: &str, tool: &str) -> Result<()> {
        self.call_start.execute((session, call, tool))?;
        Ok(())
    }

    /// The group its command runs in: `pgid`, and when its leader started.
    pub fn call_group(&self, session: &str, call: &str, pgid: i64, started: i64) -> Result<()> {
        self.call_group.execute((session, call, pgid, started))?;
        Ok(())
    }

    /// Keeps a started call's result; whether it did: a call never started,
    /// or done already, keeps the result it had (the first stays).
    pub fn call_done(&self, session: &str, call: &str, result: &str, is_error: bool) -> Result<bool> {
        Ok(self.call_finish.execute((session, call, result, is_error))? == 1)
    }

    /// The `tool` calls kept as started and never done: (session, call,
    /// group), for collab's start to look at before members resume.
    pub fn calls_started(&self, tool: &str, out: &mut Vec<OpenCall>) -> Result<()> {
        let mut rows = self.calls_open.query((tool,))?;
        while rows.advance() {
            let r = rows.current_row();
            let group = r.get(2).and_then(Value::as_int64).map(|pgid| (pgid, int(r, 3)));
            out.push((text(r, 0).to_owned(), text(r, 1).to_owned(), group));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Adds `items` to `session`'s conversation, all or none.
    pub fn items_add(&self, session: &str, items: &[Box<RawValue>]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        self.db.execute("BEGIN", ())?;
        let added = items.iter().try_for_each(|i| self.item_add.execute((session, i.get())).map(drop));
        match added {
            Ok(()) => self.db.execute("COMMIT", ()).map(drop),
            Err(e) => {
                let _ = self.db.execute("ROLLBACK", ());
                Err(e)
            }
        }
    }

    /// `session`'s conversation, in its order, added to `out`; an item
    /// kept that is not JSON is an error, not skipped.
    pub fn items_of(&self, session: &str, out: &mut Vec<Box<RawValue>>) -> Result<()> {
        let mut rows = self.items_get.query((session,))?;
        while rows.advance() {
            let item = RawValue::from_string(text(rows.current_row(), 0).to_owned())
                .map_err(|e| stoolap::Error::internal(format!("a kept item of {session} is not JSON: {e}")))?;
            out.push(item);
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Moves OpenAI session `from`'s rows, in each table that keeps them,
    /// to session `to`, all or none: a codex thread's own name is then free
    /// for its next import (task 964). Nothing is removed.
    pub fn openai_move(&self, from: &str, to: &str) -> Result<()> {
        self.db.execute("BEGIN", ())?;
        let moved = MOVED_OPENAI_TABLES.iter().try_for_each(|t| self.db.execute(&move_openai_rows(t), (to, from)).map(drop));
        match moved {
            Ok(()) => self.db.execute("COMMIT", ()).map(drop),
            Err(e) => {
                let _ = self.db.execute("ROLLBACK", ());
                Err(e)
            }
        }
    }

    /// Runs `sql` as it is: a test breaks or mends the store with it.
    #[cfg(test)]
    pub fn exec(&self, sql: &str) -> Result<()> {
        self.db.execute(sql, ()).map(drop)
    }

    /// Puts `items` in place of `session`'s conversation (a compaction),
    /// and `prefix`, its instructions and tools, if any, in place of its
    /// own, and marks the compaction's request `from` (its row's id), if
    /// any, kept: all or none.
    pub fn items_set(&self, session: &str, items: &[Box<RawValue>], prefix: Option<(&str, &str)>, from: Option<i64>) -> Result<()> {
        self.items_set_on(session, items, prefix, from, None)
    }

    pub(crate) fn items_set_on(
        &self,
        session: &str,
        items: &[Box<RawValue>],
        prefix: Option<(&str, &str)>,
        from: Option<i64>,
        route: Option<crate::harness::openai::auth::Route>,
    ) -> Result<()> {
        self.db.execute("BEGIN", ())?;
        let set = self
            .items_drop
            .execute((session,))
            .map(drop)
            .and_then(|()| from.map_or(Ok(()), |id| self.request_kept.execute((id,)).map(drop)))
            .and_then(|()| items.iter().try_for_each(|i| self.item_add.execute((session, i.get())).map(drop)))
            .and_then(|()| match prefix {
                Some((text, tools)) => self.prompt_update.execute((session, text, tools)).map(drop),
                None => Ok(()),
            })
            .and_then(|()| route.map_or(Ok(()), |route| self.set_prompt_route(session, route)));
        match set {
            Ok(()) => self.db.execute("COMMIT", ()).map(drop),
            Err(e) => {
                let _ = self.db.execute("ROLLBACK", ());
                Err(e)
            }
        }
    }

    /// Installs the summary of a credential transition without editing the
    /// previous conversation or its tools. A rewind can still use that session.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rotate_openai_session(
        &self,
        name: &str,
        old: &str,
        new: &str,
        items: &[Box<RawValue>],
        prefix: (&str, &str),
        row: i64,
        route: crate::harness::openai::auth::Route,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<()> {
        self.db.execute("BEGIN", ())?;
        let write = (|| {
            let Some((current, origin)) = self.saved_session(name)? else {
                return Err(stoolap::Error::internal("the member has no saved session"));
            };
            if current != old || new == old {
                return Err(stoolap::Error::internal("the member's session changed"));
            }
            if self.request_move_summary.execute((row, new, old))? != 1 {
                return Err(stoolap::Error::internal("the summary's request was not saved"));
            }
            self.prompt_add.execute((new, prefix.0, prefix.1))?;
            self.set_prompt_route(new, route)?;
            for item in items {
                self.item_add.execute((new, item.get()))?;
            }
            self.save_session(name, new, origin.as_deref())?;
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(stoolap::Error::internal("stopped"));
            }
            self.db.execute("COMMIT", ()).map(drop)
        })();
        if write.is_err() {
            let _ = self.db.execute("ROLLBACK", ());
        }
        write
    }

    /// Forgets `session`'s conversation (/clear, or its end), its
    /// instructions too.
    pub fn items_drop(&self, session: &str) -> Result<()> {
        self.items_drop.execute((session,))?;
        self.prompt_drop.execute((session,))?;
        Ok(())
    }

    /// The instructions and tools `session` keeps sending; none before its
    /// first. Its tools are none if it kept none (before task 983).
    pub fn prompt_of(&self, session: &str) -> Result<Option<(String, Option<String>)>> {
        let mut rows = self.prompt_get.query((session,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((text(r, 0).to_owned(), r.get(1).and_then(Value::as_str).map(str::to_owned))))
    }

    /// Whether a new prefix of `session` gets the web_search tool under
    /// `sign_in` (task 985): yes once the service took it; yes for the
    /// first session to ask, which then tries it alone; no after a refusal.
    pub fn web_offer(&self, sign_in: &str, session: &str) -> Result<bool> {
        let add = self.db.execute(WEB_OFFER, (sign_in, session));
        match add {
            Ok(_) => return Ok(true),
            Err(stoolap::Error::UniqueConstraint { .. }) => {}
            Err(e) => return Err(e),
        }
        let mut rows = self.db.query(WEB_STATE, (sign_in,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(false), Err);
        }
        let r = rows.current_row();
        Ok(match text(r, 0) {
            "ok" => true,
            "trying" => r.get(1).and_then(Value::as_str) == Some(session),
            _ => false,
        })
    }

    /// The service took the web_search tool under `sign_in`: every new
    /// session gets it from now on.
    pub fn web_took(&self, sign_in: &str) -> Result<()> {
        self.db.execute(WEB_TOOK, (sign_in,)).map(drop)
    }

    /// The service refused the web_search tool under `sign_in` for `why`:
    /// no session gets it again until a new sign-in.
    pub fn web_refused(&self, sign_in: &str, why: &str) -> Result<()> {
        let n = self.db.execute(WEB_REFUSE, (sign_in, why))?;
        if n == 0 {
            self.db.execute(WEB_ADD_REFUSAL, (sign_in, why))?;
        }
        Ok(())
    }

    /// Keeps `text` as `session`'s instructions and `tools` as its tools
    /// (none: the tools of before task 983), in place of any before.
    pub fn prompt_set(&self, session: &str, text: &str, tools: Option<&str>) -> Result<()> {
        self.prompt_update.execute((session, text, tools)).map(drop)
    }

    pub(crate) fn set_prompt_route(&self, session: &str, route: crate::harness::openai::auth::Route) -> Result<()> {
        if self.prompt_route.execute((session, route == crate::harness::openai::auth::Route::Api))? != 1 {
            return Err(stoolap::Error::internal("the session's prompt was not saved"));
        }
        Ok(())
    }

    /// Keeps an OpenAI member's request as it ended, a row of
    /// openai_requests: its id.
    pub fn request_add(&self, r: &Request, e: &Ended) -> Result<i64> {
        self.request_add_on(r, e, crate::harness::openai::auth::Route::Plan)
    }

    pub fn request_add_on(&self, r: &Request, e: &Ended, route: crate::harness::openai::auth::Route) -> Result<i64> {
        let id = self.insert_request(r, e, route)?;
        self.record_openai_usage(r, e, route);
        Ok(id)
    }

    fn insert_request(&self, r: &Request, e: &Ended, route: crate::harness::openai::auth::Route) -> Result<i64> {
        let n = |v: u64| Value::Integer(i64::try_from(v).unwrap_or(i64::MAX));
        let text = |s: Option<&str>| s.map_or_else(Value::null_unknown, Value::text);
        let row = [
            Value::text(r.name),
            Value::text(r.session),
            Value::Integer(r.turn),
            Value::Integer(r.seq),
            Value::text(r.kind),
            Value::text(r.model),
            text(r.effort),
            n(e.usage.input),
            n(e.usage.cached),
            n(e.usage.output),
            n(e.usage.reasoning),
            e.status.map_or_else(Value::null_unknown, |s| Value::Integer(s.into())),
            text(e.error),
            Value::Integer(e.tries.into()),
            n(e.ms),
            Value::Boolean(route == crate::harness::openai::auth::Route::Api),
        ];
        let mut rows = self.request_add.query(row)?;
        if rows.advance() {
            return Ok(int(rows.current_row(), 0));
        }
        Err(rows.error().unwrap_or_else(|| stoolap::Error::internal("the request's row has no id")))
    }

    pub(crate) fn request_add_with_route(&self, r: &Request, e: &Ended, route: crate::harness::openai::auth::Route) -> Result<i64> {
        self.db.execute("BEGIN", ())?;
        let write = (|| {
            let id = self.insert_request(r, e, route)?;
            self.set_prompt_route(r.session, route)?;
            self.db.execute("COMMIT", ())?;
            Ok(id)
        })();
        if write.is_err() {
            let _ = self.db.execute("ROLLBACK", ());
        } else {
            self.record_openai_usage(r, e, route);
        }
        write
    }

    pub(crate) fn with_api_spend(mut self, ledger: Option<&std::sync::Arc<crate::harness::openai::pricing::Ledger>>) -> Self {
        self.api_spend = ledger.cloned();
        self
    }

    pub(crate) fn api_ledger(&self) -> Option<&crate::harness::openai::pricing::Ledger> {
        self.api_spend.as_deref()
    }

    fn record_openai_usage(&self, r: &Request, e: &Ended, route: crate::harness::openai::auth::Route) {
        use crate::harness::openai::pricing::{Estimate, Total};
        let Some(ledger) = &self.api_spend else { return };
        let usage = e.usage;
        let total = if route == crate::harness::openai::auth::Route::Api {
            Total { api: Estimate::count(r.model, 1, [usage.input, usage.cached, usage.output], usage.input), ..Total::default() }
        } else {
            Total { plan_requests: 1, ..Total::default() }
        };
        ledger.record(r.name, total);
    }

    /// Startup totals for the paid API. `api IS NULL` is legacy
    /// plan usage. Prices depend on each request's model, not the member's
    /// current model. A summary moved to another session is still one row.
    pub(crate) fn api_spend(&self) -> Result<std::collections::BTreeMap<String, crate::harness::openai::pricing::Total>> {
        let mut totals = self.api_spend_detail()?;
        openai_retention::add_spend(&self.db, &mut totals)?;
        Ok(totals)
    }

    fn api_spend_detail(&self) -> Result<std::collections::BTreeMap<String, crate::harness::openai::pricing::Total>> {
        use crate::harness::openai::pricing::{Estimate, Total};
        let mut rows = self.db.query(API_SPEND, ())?;
        let mut totals = std::collections::BTreeMap::<String, Total>::new();
        while rows.advance() {
            let r = rows.current_row();
            let n = |i| u64::try_from(int(r, i)).unwrap_or_default();
            let total = totals.entry(text(r, 0).to_owned()).or_default();
            if matches!(r.get(2), Some(Value::Boolean(true))) {
                total.api.add(Estimate::count(text(r, 1), n(3), [n(4), n(5), n(6)], n(7)));
            } else {
                total.plan_requests = total.plan_requests.saturating_add(n(3));
            }
        }
        rows.error().map_or(Ok(totals), Err)
    }

    /// The latest successful main-conversation request, not a side question,
    /// refusal, or compaction whose summary was never installed.
    pub fn request_route(&self, session: &str) -> Result<Option<crate::harness::openai::auth::Route>> {
        use crate::harness::openai::auth::Route;
        let mut rows = self.request_route.query((session,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let api = rows.current_row().get(0).and_then(Value::as_boolean).unwrap_or(false);
        Ok(Some(if api { Route::Api } else { Route::Plan }))
    }

    /// Member `name`'s requests after `from` to `to`: how many, and their
    /// input, cached and output tokens.
    pub fn requests_between(&self, name: &str, from: At, to: At) -> Result<[u64; 4]> {
        sums(self.requests_between.query((name, from, to))?)
    }

    /// Refresh the reader boundary after startup and after a committed fold.
    pub(crate) fn refresh_retention(&mut self) -> Result<()> {
        self.retained = openai_retention::boundary(&self.db)?;
        Ok(())
    }

    pub(crate) fn request_span_known(&self, from: At) -> bool {
        openai_retention::span_known(self.retained.1, from)
    }

    /// Returns the cursor, usage, and whether usage replaces the live total.
    /// A cursor beyond the folded prefix needs only the existing detail read.
    pub(crate) fn request_usage(&self, session: &str, after: i64) -> Result<(i64, [u64; 4], bool)> {
        if after < self.retained.0
            && let Some((through, mut usage)) = openai_retention::session_totals(&self.db, session)?
            && after < through
        {
            let (last, detail) = self.requests_in(session, through)?;
            for (sum, new) in usage.iter_mut().zip(detail) {
                *sum = sum.saturating_add(new);
            }
            return Ok((last, usage, true));
        }
        let (last, detail) = self.requests_in(session, after)?;
        Ok((last, detail, false))
    }

    /// Whether a side question of `session` from `since` (unix ms) on was
    /// refused with `code`: a turn that began before it sends no more.
    pub fn side_refused(&self, session: &str, code: &str, since: i64) -> Result<bool> {
        let mut rows = self.side_refused.query((session, code, since))?;
        let any = rows.advance();
        rows.error().map_or(Ok(any), Err)
    }

    /// The requests of `session` after its request `after` (0: all), as
    /// requests_since, and the last one's id (`after` when none).
    pub fn requests_in(&self, session: &str, after: i64) -> Result<(i64, [u64; 4])> {
        let mut rows = self.requests_in.query((session, after))?;
        let mut sums = (after, [0; 4]);
        if rows.advance() {
            let r = rows.current_row();
            for (i, s) in sums.1.iter_mut().enumerate() {
                *s = u64::try_from(int(r, i)).unwrap_or(0);
            }
            sums.0 = int(r, 4).max(after);
        }
        rows.error().map_or(Ok(sums), Err)
    }

    /// The last answered request of `session`'s main conversation (a side
    /// question's is not the conversation's): whether it was a compaction,
    /// and its input, cached, output and reasoning tokens (tasks 966, 992).
    pub fn last_in(&self, session: &str) -> Result<LastRequest> {
        if let Some(last) = last_request(self.last_in.query((session,))?)? {
            // Detail is newer by id than the folded prefix.
            return Ok(last);
        }
        Ok(openai_retention::last(&self.db, session)?.unwrap_or_default())
    }

    /// The context of `session` after its last answered request of the main
    /// conversation, as the turn says it live: 0 after a kept compaction (its
    /// request held the context before it) or before any.
    pub fn context_in(&self, session: &str) -> Result<u64> {
        self.last_in(session).map(context_of)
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
    /// holds, its read, session, spend, measurements and votes go with it,
    /// in one transaction; what it wrote stays as written. Refused when
    /// `new` was a member here before.
    pub fn rename_member(&self, old: &str, new: &str) -> Result<()> {
        if self.known(new)? {
            return Err(stoolap::Error::internal(format!("@{new} was a member here before")));
        }
        let db = self.db.clone();
        db.execute("BEGIN", ())?;
        let moved = [
            "UPDATE agents SET name = $2 WHERE name = $1",
            "UPDATE sessions SET name = $2 WHERE name = $1",
            "UPDATE tasks SET owner = $2 WHERE owner = $1",
            "UPDATE tasks SET author = $2 WHERE author = $1",
            "UPDATE tasks SET reviewer = $2 WHERE reviewer = $1",
            "UPDATE turns SET name = $2 WHERE name = $1",
            "UPDATE metrics SET author = $2 WHERE author = $1",
            "UPDATE votes SET voter = $2 WHERE voter = $1",
            "UPDATE polls SET author = $2 WHERE author = $1",
        ]
        .iter()
        .try_for_each(|sql| db.execute(sql, (old, new)).map(drop));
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

    pub fn set_done_at(&self, id: i64, commit: &str) -> Result<()> {
        self.set_done_at.execute((commit, id))?;
        Ok(())
    }

    /// Whether task `id` was last done with no commit.
    pub fn no_commit(&self, id: i64) -> Result<bool> {
        let mut rows = self.no_commit.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(false), Err);
        }
        Ok(rows.current_row().get(0).and_then(Value::as_boolean).unwrap_or(false))
    }

    pub fn set_approved(&self, name: &str, commit: &str) -> Result<()> {
        self.set_approved.execute((name, commit))?;
        Ok(())
    }

    /// The commits kept across restarts: each member's last approved one
    /// and each task's done one.
    pub fn commits(&self, approved: &mut Vec<(String, String)>, done_at: &mut Vec<(i64, String)>) -> Result<()> {
        let mut rows = self.approved.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            approved.push((text(r, 0).to_owned(), text(r, 1).to_owned()));
        }
        if let Some(e) = rows.error() {
            return Err(e);
        }
        let mut rows = self.done_ats.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            done_at.push((int(r, 0), text(r, 1).to_owned()));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Whether task `id`'s check passed at the commit starting `short`.
    /// Whether task `id`'s check passed since its last done: one done with
    /// no commit checks main, which a pass of an earlier done may name too
    /// (task 988).
    pub fn passed_since_done(&self, id: i64) -> Result<bool> {
        let mut rows = self.passed_since_done.query((id,))?;
        let any = rows.advance();
        rows.error().map_or(Ok(any), Err)
    }

    pub fn passed(&self, id: i64, short: &str) -> Result<bool> {
        let mut rows = self.passed.query((format!("✓ task {id}'s check passed at {short}%"),))?;
        let any = rows.advance();
        rows.error().map_or(Ok(any), Err)
    }

    pub fn forget_session(&self, name: &str) -> Result<()> {
        self.session_drop.execute((name,))?;
        Ok(())
    }

    /// Gives `each` the messages after `since` (id, author, kind, body), at
    /// most `limit`. Returns the last id read and how many were read.
    pub fn read_since(&self, since: i64, limit: i64, mut each: impl FnMut(i64, &str, &str, &str)) -> Result<(i64, i64)> {
        let mut rows = self.read_msgs.query((since, limit))?;
        let (mut last, mut n) = (since, 0);
        while rows.advance() {
            let r = rows.current_row();
            last = int(r, 0);
            n += 1;
            each(last, text(r, 1), text(r, 2), text(r, 3));
        }
        if let Some(e) = rows.error() {
            return Err(e);
        }
        Ok((last, n))
    }

    /// Appends the first `limit` messages after `since`, oldest first, to `out`.
    pub fn messages_after(&self, since: i64, limit: i64, out: &mut Vec<Msg>) -> Result<()> {
        let rows = self.read_msgs.query((since, limit))?;
        msgs(rows, out)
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

    /// Appends the open and claimed tasks to `out`; returns how many.
    pub fn board(&self, out: &mut String) -> Result<usize> {
        let mut rows = self.board.query(())?;
        let mut n = 0;
        while rows.advance() {
            let r = rows.current_row();
            n += 1;
            let _ = write!(out, "task {} ", int(r, 0));
            if text(r, 1) == "scheduled" {
                let at = r.get(7).and_then(Value::as_int64).map(crate::hub::local_time).unwrap_or_default();
                let _ = write!(out, "(scheduled for {at}");
                if let Some(owner) = r.get(2).and_then(Value::as_str) {
                    let _ = write!(out, ", @{owner}");
                }
                let _ = writeln!(out, ") {}", text(r, 3));
                continue;
            }
            match (r.get(2).and_then(Value::as_str), text(r, 1) == "review") {
                (Some(owner), false) => {
                    let _ = write!(out, "(@{owner})");
                }
                (Some(owner), true) => {
                    let _ = write!(out, "(@{owner}, in review");
                    if let Some(rv) = r.get(4).and_then(Value::as_str) {
                        let _ = write!(out, " by @{rv}");
                    }
                    out.push(')');
                }
                (None, _) => out.push_str("(open)"),
            }
            if let Some(p) = r.get(5).and_then(Value::as_int64) {
                let _ = write!(out, " [part of {p}]");
            }
            if let Some(n) = r.get(6).and_then(Value::as_int64) {
                let _ = write!(out, " [PR #{n}]");
            }
            let _ = writeln!(out, " {}", text(r, 3));
        }
        if let Some(e) = rows.error() {
            return Err(e);
        }
        Ok(n)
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

    /// Records member `name`'s turn as it ended: its spend in all, what of
    /// it was in the sessions it left, its context, and what its requests
    /// used (AgentEvent::Used). Returns the turn's spend as days counts
    /// it: its cost less its turn before, none for its first turn or a
    /// cost that fell. With `api`, a Claude member's (task 1112): whether
    /// the turn paid the API, which adds its spend to the member's API
    /// spend in all, returned with it; none keeps none.
    pub fn add_turn(&self, name: &str, cost: f64, base: f64, context: u64, used: [u64; 4], api: Option<bool>) -> Result<(f64, Option<f64>)> {
        let before = self.turns(name, 1)?.first().map_or(cost, |t| t.0);
        let turn = if cost < before { 0.0 } else { cost - before };
        let api = match api {
            Some(paid) => Some(self.turn_api(name)? + if paid { turn } else { 0.0 }),
            None => None,
        };
        let [n, input, cached, output] = used.map(|v| i64::try_from(v).unwrap_or(i64::MAX));
        let api_value = api.map_or_else(Value::null_unknown, Value::Float);
        self.turn_add.execute((name, cost, base, context as i64, n, input, cached, output, api_value))?;
        Ok((turn, api))
    }

    /// The claims, give-backs, dones and send-backs of the tasks not
    /// finished, and of the other tasks of their owners since the first of
    /// those claims, oldest first, each with its member's turn ends around
    /// it; and the parts kept of those given back (COST_PART): a start
    /// rebuilds each task's cost from them (tasks 1093, 1103).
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
            // an /assign from before it kept its task (task 1105)
            let Some(task) = r.get(0).and_then(Value::as_int64) else { continue };
            // a review's goes to its owner; a check's is about its owner
            let who = if text(r, 1) == "review" { text(r, 4) } else { text(r, 3) };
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
        let mut rows = self.db.query(
            &format!("SELECT task, value, note FROM metrics WHERE name = '{COST_PART}' AND author = '{}' AND task IN ({HELD})", crate::hub::SYSTEM),
            (),
        )?;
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

    /// What member `name` had spent in the sessions it left, as its last
    /// turn ended: none for a turn from before it was kept.
    pub fn turn_base(&self, name: &str) -> Result<Option<f64>> {
        let mut rows = self.turn_base_of.query((name,))?;
        let base = if rows.advance() { rows.current_row().get(0).and_then(Value::as_float64) } else { None };
        rows.error().map_or(Ok(base), Err)
    }

    /// What Claude member `name` had spent on the API in all, as its last
    /// turn ended (task 1112): 0 for a turn from before it was kept.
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

    /// Each task's measurements by name: its first and last value, the
    /// last one's unit, how many, and all of them.
    pub fn metrics(&self, out: &mut Vec<Measured>) -> Result<()> {
        let mut rows = self.metric_all.query(())?;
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

    pub fn add_task(&self, id: i64, title: &str, author: &str, parent: Option<i64>, accept: Option<&str>) -> Result<()> {
        self.task_add.execute((id, title, author, parent, accept))?;
        Ok(())
    }

    /// Task `id`'s acceptance criteria, one per line; empty without any.
    pub fn accept(&self, id: i64) -> Result<String> {
        let mut rows = self.task_accept.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(String::new()), Err);
        }
        Ok(text(rows.current_row(), 0).to_owned())
    }

    /// Who added task `id`; empty without it.
    pub fn author(&self, id: i64) -> Result<String> {
        let mut rows = self.task_author.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(String::new()), Err);
        }
        Ok(text(rows.current_row(), 0).to_owned())
    }

    /// The pull request task `id` was done as, if any.
    pub fn pr(&self, id: i64) -> Result<Option<i64>> {
        let mut rows = self.task_pr.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        Ok(rows.current_row().get(0).and_then(Value::as_int64))
    }

    /// `owner`'s last task done as a pull request: its id and the PR's.
    pub fn last_pr(&self, owner: &str) -> Result<Option<(i64, i64)>> {
        let mut rows = self.last_pr.query((owner,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((int(r, 0), int(r, 1))))
    }

    pub fn set_pr(&self, id: i64, pr: i64) -> Result<()> {
        self.set_pr.execute((id, pr))?;
        Ok(())
    }

    /// Adds `line`'s first line to task `id`'s acceptance criteria, once:
    /// true if it was not there.
    pub fn add_accept(&self, id: i64, line: &str) -> Result<bool> {
        let line = line.lines().next().unwrap_or_default();
        let accept = self.accept(id)?;
        if accept.lines().any(|l| l == line) {
            return Ok(false);
        }
        let joined = if accept.is_empty() { line.to_owned() } else { format!("{accept}\n{line}") };
        self.set_accept.execute((id, joined))?;
        Ok(true)
    }

    /// What task `id`'s last owner left for the next one; empty without it.
    pub fn handoff(&self, id: i64) -> Result<String> {
        let mut rows = self.task_handoff.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(String::new()), Err);
        }
        Ok(text(rows.current_row(), 0).to_owned())
    }

    /// Takes an open task. The UPDATE's own condition decides between
    /// concurrent claimers: exactly one of them changes the row.
    pub fn claim(&self, id: i64, owner: &str, title: &mut String) -> Result<Option<Refusal>> {
        let changed = self.claim.execute((owner, id))?;
        self.describe(id, title, changed == 1)
    }

    /// Finishes a claimed task, or a done one again: it waits for
    /// `reviewer`'s review, or is done when there is no reviewer.
    pub fn done(&self, id: i64, owner: &str, note: Option<&str>, reviewer: Option<&str>, title: &mut String) -> Result<Option<Refusal>> {
        self.done_as(id, owner, note, reviewer, false, title)
    }

    /// [`Self::done`], with `no_commit`: the task made no commit, so it
    /// keeps no done commit (task 988).
    pub fn done_as(&self, id: i64, owner: &str, note: Option<&str>, reviewer: Option<&str>, no_commit: bool, title: &mut String) -> Result<Option<Refusal>> {
        let status = if reviewer.is_some() { "review" } else { "done" };
        let changed = self.done.execute((note, id, owner, status, reviewer, no_commit))?;
        self.describe(id, title, changed == 1)
    }

    /// Task `id`'s subtasks still on the board, appended to `out`.
    pub fn parts(&self, id: i64, out: &mut Vec<i64>) -> Result<()> {
        let mut rows = self.parts.query((id,))?;
        while rows.advance() {
            out.push(int(rows.current_row(), 0));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Task `id`'s subtasks off the board (done, dropped, closed), appended
    /// to `out`: id, status, title.
    pub fn settled_parts(&self, id: i64, out: &mut Vec<(i64, String, String)>) -> Result<()> {
        let mut rows = self.settled_parts.query((id,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((int(r, 0), text(r, 1).to_owned(), text(r, 2).to_owned()));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// The last `n` tasks done that are no task's part, newest first,
    /// appended to `out`: id, title, owner.
    pub fn finished(&self, n: usize, out: &mut Vec<(i64, String, Option<String>)>) -> Result<()> {
        let mut rows = self.finished.query((n as i64,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((int(r, 0), text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned)));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Puts task `id` off the board until `due` (unix seconds), held for
    /// `owner` if one is given.
    pub fn schedule(&self, id: i64, due: i64, owner: Option<&str>) -> Result<()> {
        self.schedule.execute((due, owner, id))?;
        Ok(())
    }

    /// The scheduled tasks due by `now` (unix seconds), appended to `out`:
    /// id, title, owner, author.
    pub fn due_tasks(&self, now: i64, out: &mut Vec<(i64, String, Option<String>, String)>) -> Result<()> {
        let mut rows = self.due_tasks.query((now,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((int(r, 0), text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned), text(r, 3).to_owned()));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Gives done task `id` back to its owner, held as a sent-back one is:
    /// a rebase of it whose check failed. False when it was not done.
    pub fn undone(&self, id: i64) -> Result<bool> {
        Ok(self.undone.execute((id,))? == 1)
    }

    /// Brings scheduled task `id` on the board: claimed with an owner,
    /// else open. False when it was not scheduled.
    pub fn open_due(&self, id: i64, owned: bool) -> Result<bool> {
        Ok(self.open_due.execute((if owned { "claimed" } else { "open" }, id))? == 1)
    }

    /// The members scheduled tasks wait for, appended to `out`, once each.
    pub fn scheduled_for(&self, out: &mut Vec<String>) -> Result<()> {
        let mut rows = self.scheduled_for.query(())?;
        while rows.advance() {
            let o = text(rows.current_row(), 0);
            if !out.iter().any(|n| n == o) {
                out.push(o.to_owned());
            }
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// The tasks being worked on or reviewed.
    pub fn held(&self, out: &mut Vec<Held>) -> Result<()> {
        let mut rows = self.held.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            out.push(Held {
                id: int(r, 0),
                review: text(r, 1) == "review",
                owner: text(r, 2).to_owned(),
                reviewer: r.get(3).and_then(Value::as_str).map(str::to_owned),
                title: text(r, 4).to_owned(),
                no_commit: r.get(5).and_then(Value::as_boolean).unwrap_or(false),
            });
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Adds to `load[i]` how many tasks `names[i]` has in hand: claimed, or
    /// to review. Reads the rows in place.
    pub fn load(&self, names: &[String], load: &mut [usize]) -> Result<()> {
        let mut rows = self.held.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            let who = match text(r, 1) {
                "review" => r.get(3).and_then(Value::as_str),
                _ => r.get(2).and_then(Value::as_str),
            };
            if let Some(i) = who.and_then(|w| names.iter().position(|n| n == w)) {
                load[i] += 1;
            }
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Drops task `id`: `who` holds it, or wrote it and no one took it.
    pub fn drop_task(&self, id: i64, who: &str, reason: &str, title: &mut String) -> Result<Option<Refusal>> {
        let changed = self.drop_task.execute((reason, id, who))?;
        self.describe(id, title, changed == 1)
    }

    /// Gives task `id`, which `who` holds, back to the board with `note`
    /// for whoever claims it next.
    pub fn hand_off(&self, id: i64, who: &str, note: &str, title: &mut String) -> Result<Option<Refusal>> {
        let changed = self.hand_off.execute((note, id, who))?;
        self.describe(id, title, changed == 1)
    }

    /// The tasks `reviewer` is to review: id, owner and the commit done, if any.
    pub fn reviews_of(&self, reviewer: &str, out: &mut Vec<(i64, String, Option<String>)>) -> Result<()> {
        let mut rows = self.reviews_of.query((reviewer,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((int(r, 0), text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned)));
        }
        rows.error().map_or(Ok(()), Err)
    }

    pub fn set_reviewer(&self, id: i64, reviewer: Option<&str>) -> Result<()> {
        self.set_reviewer.execute((reviewer, id))?;
        Ok(())
    }

    /// Plan `id` from plan mode: its author, step (plan.review, plan.user,
    /// plan.back, plan.approved) and reviewer. None for any other message.
    pub fn plan(&self, id: i64) -> Result<Option<(String, String, Option<String>)>> {
        let mut rows = self.plan_get.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((text(r, 0).to_owned(), text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned))))
    }

    pub fn set_plan(&self, id: i64, step: &str) -> Result<()> {
        self.plan_set.execute((id, step))?;
        Ok(())
    }

    /// Whether `author` waits in plan mode: its last plan from plan mode is
    /// not approved yet.
    pub fn planning(&self, author: &str) -> Result<bool> {
        Ok(self.plan_last.query_opt::<String, _>((author,))?.is_some_and(|s| s != "plan.approved"))
    }

    /// The task `owner` finished last, if any: its newest done one (done_at
    /// is a commit, no time to order by).
    pub fn last_done(&self, owner: &str) -> Result<Option<i64>> {
        let mut rows = self.last_done.query((owner,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        Ok(rows.current_row().get(0).and_then(Value::as_int64))
    }

    /// Who sent task `id` back, when its last member's review did: that
    /// reviewer read its change, so a fix shows it only what changed since.
    /// With the commit it sent back and the review's message.
    pub fn sent_back_by(&self, id: i64) -> Result<Option<SentBack>> {
        let mut rows = self.last_review.query((id, crate::hub::SYSTEM))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        if text(r, 1) != "review.back" {
            return Ok(None);
        }
        let sha = r.get(2).and_then(Value::as_str).map(str::to_owned);
        Ok(Some(SentBack { by: text(r, 0).to_owned(), sha, msg: int(r, 3) }))
    }

    /// Task `id`'s status, owner, title and the task it is part of, if it exists.
    pub fn task(&self, id: i64) -> Result<Option<TaskRow>> {
        let mut rows = self.task_get.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((text(r, 0).to_owned(), r.get(1).and_then(Value::as_str).map(str::to_owned), text(r, 2).to_owned(), r.get(4).and_then(Value::as_int64))))
    }

    /// Ends the review of task `id`: approved it is done, else it goes back
    /// to its owner. False when it was not in review.
    pub fn review(&self, id: i64, approved: bool, note: &str) -> Result<bool> {
        let status = if approved { "done" } else { "claimed" };
        Ok(self.review.execute((status, note, id))? == 1)
    }

    /// Puts the title of task `id` in `title`; when `ok` is false, also says
    /// why the change was refused.
    fn describe(&self, id: i64, title: &mut String, ok: bool) -> Result<Option<Refusal>> {
        let mut rows = self.task_get.query((id,))?;
        if !rows.advance() {
            return Ok(Some(Refusal::NoSuchTask));
        }
        let r = rows.current_row();
        title.push_str(text(r, 2));
        if ok {
            return Ok(None);
        }
        Ok(Some(Refusal::Held { status: text(r, 0).to_owned(), owner: r.get(1).and_then(Value::as_str).map(str::to_owned) }))
    }

    /// Reopens every task `owner` holds; appends their ids to `ids`. One
    /// scheduled for it is no one's: it comes on open when due.
    pub fn release(&self, owner: &str, ids: &mut Vec<i64>) -> Result<()> {
        self.release_scheduled.execute((owner,))?;
        let mut rows = self.release.query((owner,))?;
        while rows.advance() {
            ids.push(int(rows.current_row(), 0));
        }
        match rows.error() {
            Some(e) => Err(e),
            None => Ok(()),
        }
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

fn int(r: &Row, i: usize) -> i64 {
    r.get(i).and_then(Value::as_int64).unwrap_or(0)
}

fn text(r: &Row, i: usize) -> &str {
    r.get(i).and_then(Value::as_str).unwrap_or("")
}

/// The actor, task, sha, step and whom columns from `i` on.
fn about(r: &Row, i: usize) -> About {
    let text = |at: usize| r.get(at).and_then(Value::as_str).map(str::to_owned);
    About { actor: text(i), task: r.get(i + 1).and_then(Value::as_int64), sha: text(i + 2), step: text(i + 3), whom: text(i + 4) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a start's read of the held tasks' history costs (task 1103):
    /// 100,000 messages, a tenth of them claims, dones, send-backs and
    /// give-backs of 2,000 tasks, 20 of them not finished, by 4 members
    /// with 5,000 turns. N=0 gives the setup alone.
    #[test]
    #[ignore]
    fn held_claims_cost() {
        use std::sync::atomic::Ordering::Relaxed;
        let n = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(20u64);
        let db = Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap();
        let who = ["ann", "bob", "cid", "dee"];
        db.execute("BEGIN", ()).unwrap();
        for id in 1..=2000_i64 {
            let status = if id > 1980 { "claimed" } else { "done" };
            db.execute("INSERT INTO tasks (id, title, status, owner, author) VALUES ($1, 't', $2, $3, 'eve')", (id, status, who[id as usize % 4])).unwrap();
        }
        let insert = db.prepare("INSERT INTO messages (id, author, kind, body, actor, task, step, whom) VALUES ($1, $2, $3, 'b', $4, $5, $6, $7)").unwrap();
        for id in 1..=100_000_i64 {
            let task = id / 50 + 1;
            let member = who[task as usize % 4];
            let (kind, step, actor, whom) = match id % 50 {
                0 => ("claim", None, member, None),
                10 => ("done", Some("done.review"), member, None),
                20 => ("review", Some("review.back"), "eve", Some(member)),
                30 => ("done", Some("done.review"), member, None),
                40 if id % 7 == 0 => ("drop", Some("drop.give"), member, None),
                _ => ("say", None, "eve", None),
            };
            insert.execute((id, "collab", kind, actor, task, step, whom)).unwrap();
        }
        for t in 0..5000 {
            s.add_turn(who[t % 4], t as f64, 0.0, 0, [1, 1, 1, 1], None).unwrap();
        }
        db.execute("COMMIT", ()).unwrap();
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = std::time::Instant::now();
        let mut events = 0;
        for _ in 0..n {
            events = s.held_claims().unwrap().0.len();
        }
        let took = start.elapsed() / n.max(1) as u32;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
        println!("held_claims: {events} events, {allocs} allocations, {bytes} bytes, {took:?} per start");
    }

    #[test]
    fn an_openai_call_is_kept_from_its_start_to_its_result() {
        let db = Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        assert_eq!(s.call_of("s1", "c1").unwrap(), None);
        s.call_started("s1", "c1", "shell").unwrap();
        // the same call again is one kept already
        assert!(s.call_started("s1", "c1", "shell").is_err());
        // another session's call of the same id is its own
        s.call_started("s2", "c1", "apply_patch").unwrap();
        assert_eq!(s.call_of("s1", "c1").unwrap(), Some(Call::Started(None)));
        s.call_group("s1", "c1", 4242, 17).unwrap();
        assert_eq!(s.call_of("s1", "c1").unwrap(), Some(Call::Started(Some((4242, 17)))));
        let mut open = Vec::new();
        s.calls_started("shell", &mut open).unwrap();
        assert_eq!(open, [("s1".to_owned(), "c1".to_owned(), Some((4242, 17)))]);
        // a second start of a kept call leaves it as it was
        assert_eq!(s.call_of("s1", "c1").unwrap(), Some(Call::Started(Some((4242, 17)))));
        assert!(s.call_done("s1", "c1", "exit 0\nhi", false).unwrap());
        assert_eq!(s.call_of("s1", "c1").unwrap(), Some(Call::Done { text: "exit 0\nhi".into(), is_error: false }));
        // the first result stays; none is kept for a call never started
        assert!(!s.call_done("s1", "c1", "other", true).unwrap());
        assert_eq!(s.call_of("s1", "c1").unwrap(), Some(Call::Done { text: "exit 0\nhi".into(), is_error: false }));
        assert!(!s.call_done("s1", "never", "x", false).unwrap());
        assert_eq!(s.call_of("s1", "never").unwrap(), None);
        s.call_done("s2", "c1", "refused", true).unwrap();
        assert_eq!(s.call_of("s2", "c1").unwrap(), Some(Call::Done { text: "refused".into(), is_error: true }));
        open.clear();
        s.calls_started("shell", &mut open).unwrap();
        assert!(open.is_empty());
    }

    /// Task 964, fable #10688: an OpenAI session's rows move to another
    /// name in each table, all or none, also when collab ends mid-way; the
    /// member's requests count the same.
    #[test]
    fn an_openai_session_moves_all_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let open = || {
            let db = Database::open(&dsn).unwrap();
            init_schema(&db).unwrap();
            Session::new(db).unwrap()
        };
        let count = |s: &Session, session: &str| -> Vec<i64> {
            ["openai_items", "openai_prompts", "openai_requests", "openai_web", "calls"]
                .iter()
                .map(|t| s.db.query_one::<i64, _>(&format!("SELECT COUNT(*) FROM {t} WHERE session = $1"), (session,)).unwrap())
                .collect()
        };
        let raw = |j: &str| RawValue::from_string(j.to_owned()).unwrap();
        let usage = crate::harness::openai::responses::Usage::default();
        let spent = |s: &Session| s.db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests WHERE name = 'ann'", ()).unwrap();
        {
            let s = open();
            s.items_add("t1", &[raw("{}"), raw("{}")]).unwrap();
            s.prompt_set("t1", "you are @ann", None).unwrap();
            let r = Request { name: "ann", session: "t1", turn: 1, seq: 0, kind: "turn", model: "m", effort: None };
            s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 }).unwrap();
            s.db.execute("INSERT INTO openai_web (sign_in, state, session) VALUES ('a', 'trying', 't1')", ()).unwrap();
            s.call_started("t1", "c1", "shell").unwrap();
            s.items_add("t2", &[raw("{}")]).unwrap();
            assert_eq!(count(&s, "t1"), [2, 1, 1, 1, 1]);
            // cut after one table: the next start finds none moved
            s.db.execute("BEGIN", ()).unwrap();
            s.db.execute("UPDATE openai_items SET session = 'x' WHERE session = 't1'", ()).unwrap();
        }
        let s = open();
        assert_eq!((count(&s, "t1"), count(&s, "x")), (vec![2, 1, 1, 1, 1], vec![0; 5]));
        s.openai_move("t1", "t1~openai-1").unwrap();
        assert_eq!((count(&s, "t1"), count(&s, "t1~openai-1")), (vec![0; 5], vec![2, 1, 1, 1, 1]));
        // another session's stay; the member's requests count the same
        assert_eq!((count(&s, "t2")[0], spent(&s)), (1, 1));
    }

    /// The cost of moving a long OpenAI session (fable #10688): 10,000
    /// items, 20 MB. `cargo test --release -- --ignored openai_move_cost`.
    #[test]
    #[ignore]
    fn openai_move_cost() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&format!("file://{}", dir.path().join("db").display())).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        let item = RawValue::from_string(format!(r#"{{"text":"{}"}}"#, "x".repeat(2000))).unwrap();
        let items = vec![item; 10_000];
        s.items_add("t1", &items).unwrap();
        s.items_add("other", &items[..1000]).unwrap();
        let at = std::time::Instant::now();
        s.openai_move("t1", "t1~openai-1").unwrap();
        println!("openai_move: 10000 items, 20 MB: {:?}", at.elapsed());
    }

    #[test]
    fn an_openai_conversation_is_kept_in_order_and_resumed() {
        let db = Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        let raw = |j: &str| RawValue::from_string(j.to_owned()).unwrap();
        s.items_add("s1", &[raw(r#"{"type":"message","n":1}"#), raw(r#"{"type":"function_call","n":2}"#)]).unwrap();
        s.items_add("s2", &[raw(r#"{"n":"other"}"#)]).unwrap();
        s.items_add("s1", &[raw(r#"{"type":"function_call_output","n":3}"#)]).unwrap();
        s.items_add("s1", &[]).unwrap();
        let mut got = Vec::new();
        s.items_of("s1", &mut got).unwrap();
        let got: Vec<&str> = got.iter().map(|i| i.get()).collect();
        assert_eq!(got, [r#"{"type":"message","n":1}"#, r#"{"type":"function_call","n":2}"#, r#"{"type":"function_call_output","n":3}"#]);
        // its instructions: none at first, then one in place of the last,
        // each session its own (task 950)
        let kept = |i: &str, t: &str| Some((i.to_owned(), Some(t.to_owned())));
        assert_eq!(s.prompt_of("s1").unwrap(), None);
        s.prompt_set("s1", "you are @alice", Some("[1]")).unwrap();
        s.prompt_set("s2", "other", Some("[2]")).unwrap();
        s.prompt_set("s1", "you are @ann", Some("[3]")).unwrap();
        assert_eq!(s.prompt_of("s1").unwrap(), kept("you are @ann", "[3]"));
        s.items_drop("s1").unwrap();
        let mut got = Vec::new();
        s.items_of("s1", &mut got).unwrap();
        assert!(got.is_empty());
        assert_eq!((s.prompt_of("s1").unwrap(), s.prompt_of("s2").unwrap()), (None, kept("other", "[2]")));
        s.items_of("s2", &mut got).unwrap();
        assert_eq!(got.len(), 1, "another session's items stay");
        // items_add's BEGIN holds the prepared insert: a rollback undoes it
        s.db.execute("BEGIN", ()).unwrap();
        s.item_add.execute(("s3", "{}")).unwrap();
        s.db.execute("ROLLBACK", ()).unwrap();
        s.items_of("s3", &mut got).unwrap();
        assert_eq!(got.len(), 1, "a rolled back item was kept");
        // a compaction's list takes the place of the conversation, in its order
        // with no row of its request (its insert failed), no unkept row is
        // marked kept
        let usage = crate::harness::openai::responses::Usage::default();
        let r = Request { name: "ann", session: "s2", turn: 1, seq: 0, kind: "compact", model: "m", effort: None };
        s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: Some("unkept"), tries: 1, ms: 1 }).unwrap();
        s.items_set("s2", &[raw(r#"{"n":"a"}"#), raw(r#"{"n":"b"}"#)], None, None).unwrap();
        assert_eq!(s.db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests WHERE error = 'unkept'", ()).unwrap(), 1);
        let mut got = Vec::new();
        s.items_of("s2", &mut got).unwrap();
        assert_eq!(got.iter().map(|i| i.get()).collect::<Vec<_>>(), [r#"{"n":"a"}"#, r#"{"n":"b"}"#]);
        assert_eq!(s.prompt_of("s2").unwrap(), kept("other", "[2]"));
        // with new instructions and tools, both or neither (950, 983)
        s.items_set("s2", &[raw(r#"{"n":"c"}"#)], Some(("you are @bob", "[4]")), None).unwrap();
        assert_eq!(s.prompt_of("s2").unwrap(), kept("you are @bob", "[4]"));
        s.db.execute("DROP TABLE openai_prompts", ()).unwrap();
        assert!(s.items_set("s2", &[raw(r#"{"n":"d"}"#)], Some(("you are @cy", "[5]")), None).is_err());
        let mut got = Vec::new();
        s.items_of("s2", &mut got).unwrap();
        assert_eq!(got.iter().map(|i| i.get()).collect::<Vec<_>>(), [r#"{"n":"c"}"#], "the items went without their instructions");
    }

    /// A session's instructions kept before its tools were (task 983)
    /// come with none: it goes on with the tools of then.
    #[test]
    fn paid_totals_from_the_request_rows_match_incremental_totals_after_reopen() {
        use crate::harness::openai::{auth::Route, pricing::Ledger, responses::Usage};
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let ledger = std::sync::Arc::new(Ledger::default());
        {
            let db = Database::open(&dsn).unwrap();
            init_schema(&db).unwrap();
            let s = Session::new(db.clone()).unwrap().with_api_spend(Some(&ledger));
            let usage = Usage { input: 1_000_000, cached: 980_000, output: 1_000_000, reasoning: 999_999 };
            let ended = Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 };
            let mut row = Request { name: "ann", session: "old", turn: 1, seq: 1, kind: "turn", model: "gpt-5.4-mini", effort: None };
            s.request_add_on(&row, &ended, Route::Plan).unwrap();
            row.seq += 1;
            s.request_add_on(&row, &ended, Route::Api).unwrap();
            row.seq += 1;
            row.model = "gpt-5.4";
            row.kind = "transition";
            s.save_session("ann", "old", None).unwrap();
            s.prompt_set("old", "Work.", None).unwrap();
            let id = s.request_add_on(&row, &Ended { error: Some("unkept"), ..ended }, Route::Api).unwrap();
            let summary = [RawValue::from_string("{}".into()).unwrap()];
            s.rotate_openai_session("ann", "old", "new", &summary, ("Work.", "[]"), id, Route::Api, &std::sync::atomic::AtomicBool::new(false)).unwrap();
            row.session = "new";
            row.kind = "btw";
            row.model = "unpriced";
            s.request_add_on(&row, &ended, Route::Api).unwrap();
            row.name = "departed";
            row.session = "previous";
            s.request_add_on(&row, &ended, Route::Api).unwrap();
            // Force the prompt UPDATE in the transaction to fail. Its
            // attempted API request must not appear in the running total.
            db.execute("DROP TABLE openai_prompts", ()).unwrap();
            assert!(s.request_add_with_route(&row, &ended, Route::Api).is_err());
        }
        // Restore the prompt table so Session can prepare its usual queries.
        let db = Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let restored = Ledger::default();
        restored.replace(Session::new(db).unwrap().api_spend().unwrap());
        let stored = restored.member("ann");
        assert_eq!(stored, ledger.member("ann"));
        assert_eq!((stored.plan_requests, stored.api.requests, stored.api.unpriced), (1, 3, 1));
        assert!(stored.api.long_context);
        assert_eq!(stored.api.dollars(), 19.8835);
        let group = restored.group();
        assert_eq!(group, ledger.group());
        assert_eq!((group.plan_requests, group.api.requests, group.api.unpriced), (1, 4, 2));
        assert_eq!(group.api.dollars(), 19.8835);
    }

    #[test]
    fn cancelling_a_credential_rotation_leaves_the_old_requests_and_session() {
        use crate::harness::openai::auth::Route;
        use std::sync::atomic::{AtomicBool, Ordering};
        let db = Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap();
        s.save_session("ann", "old", Some("origin")).unwrap();
        s.prompt_set("old", "Work.", Some("[]")).unwrap();
        s.items_add("old", &[serde_json::value::to_raw_value("old item").unwrap()]).unwrap();
        let usage = crate::harness::openai::responses::Usage::default();
        let row = Request { name: "ann", session: "old", turn: 1, seq: 0, kind: "transition", model: "m", effort: None };
        let ended = Ended { usage: &usage, status: Some(200), error: Some("unkept"), tries: 1, ms: 1 };
        let id = s.request_add_on(&row, &ended, Route::Api).unwrap();
        let summary = [serde_json::value::to_raw_value("summary").unwrap()];
        // Stop after the writes were staged and before they can commit.
        let stop = AtomicBool::new(true);
        assert!(s.rotate_openai_session("ann", "old", "new", &summary, ("Work.", "[]"), id, Route::Api, &stop).is_err());
        drop(s);
        let s = Session::new(db.clone()).unwrap();
        assert_eq!(s.saved_session("ann").unwrap().unwrap().0, "old");
        assert!(s.prompt_of("new").unwrap().is_none());
        assert_eq!(db.query_one::<String, _>("SELECT error FROM openai_requests WHERE id = $1", (id,)).unwrap(), "unkept");
        stop.store(false, Ordering::Relaxed);
        s.rotate_openai_session("ann", "old", "new", &summary, ("Work.", "[]"), id, Route::Api, &stop).unwrap();
        let mut old = Vec::new();
        s.items_of("old", &mut old).unwrap();
        assert_eq!(old[0].get(), r#""old item""#);
        assert_eq!(s.saved_session("ann").unwrap().unwrap().0, "new");
        assert_eq!(s.request_route("new").unwrap(), Some(Route::Api));
        assert!(db.query_one::<bool, _>("SELECT api FROM openai_requests WHERE id = $1 AND session = 'new' AND error IS NULL", (id,)).unwrap());
    }

    #[test]
    fn instructions_kept_before_the_tools_column_have_no_tools() {
        let db = Database::open_in_memory().unwrap();
        db.execute("CREATE TABLE openai_prompts (id INTEGER PRIMARY KEY AUTO_INCREMENT, session TEXT NOT NULL, instructions TEXT NOT NULL)", ()).unwrap();
        db.execute("INSERT INTO openai_prompts (session, instructions) VALUES ('s1', 'you are @ann')", ()).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        assert_eq!(s.prompt_of("s1").unwrap(), Some(("you are @ann".to_owned(), None)));
        s.prompt_set("s2", "you are @bob", Some("[1]")).unwrap();
        assert_eq!(s.prompt_of("s2").unwrap(), Some(("you are @bob".to_owned(), Some("[1]".to_owned()))));
    }

    #[test]
    fn the_spend_kept_before_the_base_loses_its_restart_jumps_once() {
        let db = Database::open_in_memory().unwrap();
        // the tables as they were before the base
        for sql in SCHEMA {
            db.execute(sql, ()).unwrap();
        }
        let t0 = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let at = |minutes: f64| t0 + chrono::Duration::seconds((minutes * 60.0) as i64);
        // alice: a restart at 4 adds her session's $6 again; bob's first
        // turn kept is one such too
        for (name, cost, m) in [("alice", 2.0, 1.0), ("bob", 20.0, 1.0), ("alice", 6.0, 2.0), ("bob", 20.5, 3.0), ("alice", 12.25, 4.0), ("alice", 12.75, 5.0)]
        {
            db.execute("INSERT INTO turns (name, cost, context, at) VALUES ($1, $2, 0, $3)", (name, cost, at(m))).unwrap();
        }
        // the notices of old, with no task or actor kept but in the text
        for (id, kind, body, m) in [(1, "claim", "@alice claimed task 7: parser", 2.5), (2, "done", "@alice finished task 7 at abc", 5.2)] {
            db.execute("INSERT INTO messages (id, author, kind, body, at) VALUES ($1, 'collab', $2, $3, $4)", (id, kind, body, at(m))).unwrap();
        }
        // what was measured then: before the first turn kept, and on the jumps
        for (task, name, value, m) in
            [(3, "group cost", 4.0, 0.5), (3, "cost", 1.5, 0.6), (5, "group cost", 2.5, 2.2), (7, "cost", 6.75, 5.5), (7, "group cost", 99.0, 5.6)]
        {
            db.execute("INSERT INTO metrics (task, author, name, value, at) VALUES ($1, 'collab', $2, $3, $4)", (task, name, value, at(m))).unwrap();
        }
        let read = |sql: &str| {
            let mut rows = db.query(sql, ()).unwrap();
            let mut out = Vec::new();
            while rows.advance() {
                out.push(rows.current_row().get(0).and_then(Value::as_float64).unwrap());
            }
            out
        };
        for _ in 0..2 {
            init_schema(&db).unwrap();
            // the jumps count $0, each turn after them the same less
            assert_eq!(read("SELECT cost FROM turns ORDER BY id"), [2.0, 0.0, 6.0, 0.5, 6.0, 6.5]);
            // task 7: alice's $6.00 to $6.50 from its claim to its done;
            // the merge: alice's $0.50 and bob's since the one at 2.2; what
            // was measured before the first turn kept stays
            assert_eq!(read("SELECT value FROM metrics ORDER BY id"), [4.0, 1.5, 2.5, 0.5, 1.0]);
        }
        // what was there is kept
        assert_eq!(read("SELECT cost FROM turns_uncorrected ORDER BY id"), [2.0, 20.0, 6.0, 20.5, 12.25, 12.75]);
        assert_eq!(read("SELECT value FROM metrics_uncorrected ORDER BY id"), [4.0, 1.5, 2.5, 6.75, 99.0]);
        // the turns kept before their tokens were count none, a new one its
        // own (task 952)
        let s = Session::new(db.clone()).unwrap();
        s.add_turn("alice", 13.0, 0.0, 0, [2, 300, 200, 30], None).unwrap();
        let day = chrono::Duration::days(1);
        assert_eq!(s.turns_between("alice", chrono::Utc::now() - day, chrono::Utc::now() + day).unwrap(), [2, 300, 200, 30]);
        // a database new to collab has nothing to correct
        let db = Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        assert!(db.query("SELECT * FROM turns_uncorrected", ()).is_err());
    }
}
