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

//! The schema: the tables and indexes, the columns added later, the table
//! sizes a start reports, and the one-time spend correction.

use super::*;

pub(super) const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS agents (id INTEGER PRIMARY KEY AUTO_INCREMENT, name TEXT NOT NULL UNIQUE, seen INTEGER NOT NULL DEFAULT 0)",
    "CREATE TABLE IF NOT EXISTS renames (id INTEGER PRIMARY KEY AUTO_INCREMENT, old TEXT NOT NULL, new TEXT NOT NULL, at TIMESTAMP NOT NULL DEFAULT NOW())",
    "CREATE TABLE IF NOT EXISTS messages (id INTEGER PRIMARY KEY, author TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL, at TIMESTAMP DEFAULT NOW())",
    "CREATE TABLE IF NOT EXISTS tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open', owner TEXT, author TEXT NOT NULL, note TEXT)",
    "CREATE INDEX IF NOT EXISTS tasks_status ON tasks (status)",
    "CREATE INDEX IF NOT EXISTS tasks_owner ON tasks (owner)",
    "CREATE TABLE IF NOT EXISTS report_state (id INTEGER PRIMARY KEY, through INTEGER NOT NULL)",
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
    // the same call delivered again is answered, not run again; a command's group (pgid, its leader's start) once it runs;
    // is_error: what the tool answered was an error (done is not success)
    "CREATE TABLE IF NOT EXISTS calls (id INTEGER PRIMARY KEY AUTO_INCREMENT, session TEXT NOT NULL, call TEXT NOT NULL, tool TEXT NOT NULL, \
     status TEXT NOT NULL, result TEXT, is_error BOOLEAN, pgid INTEGER, started INTEGER)",
    "CREATE UNIQUE INDEX IF NOT EXISTS calls_key ON calls (session, call)",
    // an OpenAI member's conversation, an item a row in its order, as the
    // model's service gave it or collab sent it: resumed from
    // here, as the request's input
    "CREATE TABLE IF NOT EXISTS openai_items (id INTEGER PRIMARY KEY AUTO_INCREMENT, session TEXT NOT NULL, item TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS openai_items_session ON openai_items (session)",
    // an OpenAI session's instructions, kept as its first request sent
    // them: each request after sends the same bytes, over a /rename or a
    // restart, until a compaction moves it to new ones
    "CREATE TABLE IF NOT EXISTS openai_prompts (id INTEGER PRIMARY KEY AUTO_INCREMENT, session TEXT NOT NULL, instructions TEXT NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS openai_prompts_session ON openai_prompts (session)",
    // what the service said of the web_search tool for a sign-in: trying in `session`, the one session offered it
    // until an answer; ok; or refused, with why. No row: not tried yet.
    // A new sign-in has a new key, so only it tries again
    "CREATE TABLE IF NOT EXISTS openai_web (id INTEGER PRIMARY KEY AUTO_INCREMENT, sign_in TEXT NOT NULL, state TEXT NOT NULL, session TEXT, why TEXT)",
    "CREATE UNIQUE INDEX IF NOT EXISTS openai_web_sign_in ON openai_web (sign_in)",
    // an OpenAI member's request to the model's service, as it ended: its
    // turn (the turn's start, unix ms) and its place in it,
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
        "ALTER TABLE tasks ADD COLUMN report_seq INTEGER",
        "ALTER TABLE agents ADD COLUMN approved TEXT",
        // a task's acceptance criteria, one per line
        "ALTER TABLE tasks ADD COLUMN accept TEXT",
        // reviewer commands that an author cannot remove; NULL predates edits
        "ALTER TABLE tasks ADD COLUMN review_accept TEXT",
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
        // what a turn's requests used, as AgentEvent::Used says
        "ALTER TABLE turns ADD COLUMN requests INTEGER",
        "ALTER TABLE turns ADD COLUMN input INTEGER",
        "ALTER TABLE turns ADD COLUMN cached INTEGER",
        "ALTER TABLE turns ADD COLUMN output INTEGER",
        // an OpenAI session's tools' JSON, kept with its instructions; none: a session from before, sent the tools of then
        "ALTER TABLE openai_prompts ADD COLUMN tools TEXT",
        // a task done with no commit: nothing of it merges
        "ALTER TABLE tasks ADD COLUMN no_commit BOOLEAN",
        // NULL identifies an older request made with a ChatGPT plan.
        "ALTER TABLE openai_requests ADD COLUMN api BOOLEAN",
        "ALTER TABLE openai_prompts ADD COLUMN api BOOLEAN",
        // what a Claude member spent on the API in all, as its turn ended;
        // NULL for another member and a turn from before
        "ALTER TABLE turns ADD COLUMN api FLOAT",
        // which platform ran the turn; NULL for turns recorded before this column
        "ALTER TABLE turns ADD COLUMN provider TEXT",
        // cumulative tokens recorded on Antigravity turns for Spend; NULL when none
        "ALTER TABLE agents ADD COLUMN antigravity_input INTEGER",
        "ALTER TABLE agents ADD COLUMN antigravity_cached INTEGER",
        "ALTER TABLE agents ADD COLUMN antigravity_output INTEGER",
        // the directory proved by Antigravity's startup hook; NULL cannot resume
        "ALTER TABLE sessions ADD COLUMN cwd TEXT",
        // an older writer can change session without clearing cwd
        "ALTER TABLE sessions ADD COLUMN cwd_session TEXT",
    ] {
        match db.execute(sql, ()) {
            Ok(_) | Err(stoolap::Error::DuplicateColumn) => {}
            Err(e) => return Err(e),
        }
    }
    db.execute("CREATE INDEX IF NOT EXISTS tasks_report_seq ON tasks (report_seq)", ())?;
    // what a member spent in the sessions it left, as its turn ended; as it
    // is added, the spend kept before it is corrected
    match db.execute("ALTER TABLE turns ADD COLUMN base FLOAT", ()) {
        Ok(_) => correct_spend(db),
        Err(stoolap::Error::DuplicateColumn) => Ok(()),
        Err(e) => Err(e),
    }?;
    openai_retention::init(db)
}

/// Above this many messages collab says so once a start; it deletes none.
pub const MESSAGES_WARN: i64 = 100_000;

/// Each table of the database with its rows, by name. Stoolap answers a
/// bare COUNT(*) from its row counts, not a scan.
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
/// again, $5 to $75, where a turn costs cents to a dollar or two.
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
