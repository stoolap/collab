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

use std::io;
use std::path::Path;

use super::*;
use crate::platform::paths::sync_dir;

pub(super) const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS agents (id INTEGER PRIMARY KEY AUTO_INCREMENT, name TEXT NOT NULL UNIQUE, seen INTEGER NOT NULL DEFAULT 0)",
    "CREATE TABLE IF NOT EXISTS member_palette (slot INTEGER PRIMARY KEY CHECK (slot BETWEEN 0 AND 9), name TEXT NOT NULL UNIQUE)",
    "CREATE TABLE IF NOT EXISTS renames (id INTEGER PRIMARY KEY AUTO_INCREMENT, old TEXT NOT NULL, new TEXT NOT NULL, at TIMESTAMP NOT NULL DEFAULT NOW())",
    "CREATE TABLE IF NOT EXISTS messages (id INTEGER PRIMARY KEY, author TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL, at TIMESTAMP DEFAULT NOW())",
    "CREATE TABLE IF NOT EXISTS open_questions (question INTEGER PRIMARY KEY, asker TEXT NOT NULL, person TEXT NOT NULL, \
     preview TEXT NOT NULL, at TIMESTAMP NOT NULL, closed_by INTEGER NOT NULL DEFAULT 0)",
    "CREATE INDEX IF NOT EXISTS open_questions_asker ON open_questions (asker, person, closed_by, question)",
    "CREATE INDEX IF NOT EXISTS open_questions_person ON open_questions (person, closed_by, question)",
    "CREATE TABLE IF NOT EXISTS tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open', owner TEXT, author TEXT NOT NULL, note TEXT)",
    "CREATE INDEX IF NOT EXISTS tasks_status ON tasks (status)",
    "CREATE INDEX IF NOT EXISTS tasks_owner ON tasks (owner)",
    "CREATE TABLE IF NOT EXISTS task_waits (task INTEGER PRIMARY KEY, target_task INTEGER, question INTEGER)",
    "CREATE INDEX IF NOT EXISTS task_waits_target ON task_waits (target_task)",
    "CREATE INDEX IF NOT EXISTS task_waits_question ON task_waits (question)",
    "CREATE TABLE IF NOT EXISTS pr_task_observations (task INTEGER PRIMARY KEY, pr INTEGER NOT NULL, approved TEXT NOT NULL, state TEXT NOT NULL, head TEXT, error TEXT)",
    "CREATE TABLE IF NOT EXISTS report_state (id INTEGER PRIMARY KEY, through INTEGER NOT NULL)",
    // the Claude Code session a member collab runs goes on with, and the
    // outside session it was forked from, if any
    "CREATE TABLE IF NOT EXISTS sessions (id INTEGER PRIMARY KEY AUTO_INCREMENT, name TEXT NOT NULL UNIQUE, session TEXT NOT NULL, origin TEXT)",
    // a poll's options are one per line; a vote's choice counts from 0
    "CREATE TABLE IF NOT EXISTS polls (id INTEGER PRIMARY KEY, author TEXT NOT NULL, question TEXT NOT NULL, options TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open')",
    "CREATE TABLE IF NOT EXISTS votes (id INTEGER PRIMARY KEY AUTO_INCREMENT, poll INTEGER NOT NULL, voter TEXT NOT NULL, choice INTEGER NOT NULL, reason TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS votes_poll ON votes (poll)",
    "CREATE TABLE IF NOT EXISTS pending_questions (id INTEGER PRIMARY KEY, member TEXT NOT NULL UNIQUE, questions TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS outside_posts (id INTEGER PRIMARY KEY, member TEXT NOT NULL, target TEXT NOT NULL, \
     project TEXT NOT NULL, group_key TEXT NOT NULL, body TEXT NOT NULL, sending BOOLEAN NOT NULL DEFAULT FALSE, \
     at TIMESTAMP NOT NULL DEFAULT NOW())",
    "CREATE TABLE IF NOT EXISTS project_check_offer (id INTEGER PRIMARY KEY, state TEXT NOT NULL, sha TEXT)",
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
    // the person's MCP tools collab's own server lists to a member's
    // conversation (a JSON array), fixed at its first list; notes: on
    // tools not offered, until the screen shows them. No row: a new
    // conversation lists them first, one from before lists none
    "CREATE TABLE IF NOT EXISTS mcp_offers (id INTEGER PRIMARY KEY AUTO_INCREMENT, name TEXT NOT NULL UNIQUE, tools TEXT NOT NULL, notes TEXT NOT NULL)",
    // The last eight reported definition sets per server registration in this group.
    "CREATE TABLE IF NOT EXISTS mcp_changes (id INTEGER PRIMARY KEY AUTO_INCREMENT, registration TEXT NOT NULL UNIQUE, digests TEXT NOT NULL)",
    // an OpenAI member's conversation, an item a row in its order, as the
    // model's service gave it or collab sent it: resumed from
    // here, as the request's input
    "CREATE TABLE IF NOT EXISTS openai_items (id INTEGER PRIMARY KEY AUTO_INCREMENT, session TEXT NOT NULL, item TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS openai_items_session ON openai_items (session)",
    // Rejected image outputs, projected only on the wire. No image bytes.
    "CREATE TABLE IF NOT EXISTS openai_rejected_images (id INTEGER PRIMARY KEY AUTO_INCREMENT, session TEXT NOT NULL, images TEXT NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS openai_rejected_images_session ON openai_rejected_images (session)",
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
    // each HTTP attempt of an OpenAI request, as it ended: its turn (the
    // turn's start, unix ms) and the request's place in it,
    // kind turn, compact or btw, the tokens, the attempt's HTTP status
    // (none: no answer), the error's code (none: it went well; unkept: a
    // compaction's answer whose summary did not become the conversation,
    // its status still 200), the tries (1 for new rows) and duration;
    // no body, text or credential
    "CREATE TABLE IF NOT EXISTS openai_requests (id INTEGER PRIMARY KEY AUTO_INCREMENT, at TIMESTAMP DEFAULT NOW(), name TEXT NOT NULL, \
     session TEXT NOT NULL, turn INTEGER NOT NULL, seq INTEGER NOT NULL, kind TEXT NOT NULL, model TEXT NOT NULL, effort TEXT, \
     input INTEGER NOT NULL, cached INTEGER NOT NULL, output INTEGER NOT NULL, reasoning INTEGER NOT NULL, status INTEGER, error TEXT, \
     tries INTEGER NOT NULL, ms INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS openai_requests_name ON openai_requests (name)",
    "CREATE INDEX IF NOT EXISTS openai_requests_session ON openai_requests (session)",
    // each tool call of an OpenAI member, never its content: the task the
    // member had, the call's class (rules::class), the bytes of text it gave
    // the model and the openai_requests row it came from. No index: only an
    // insert writes it while the group runs
    "CREATE TABLE IF NOT EXISTS openai_tool_calls (id INTEGER PRIMARY KEY AUTO_INCREMENT, at TIMESTAMP NOT NULL, member TEXT NOT NULL, \
     session TEXT NOT NULL, task INTEGER, class TEXT NOT NULL, bytes INTEGER NOT NULL, failed BOOLEAN NOT NULL, request INTEGER)",
    // each approval card the person saw: the member, the tool, the card's
    // masked line or canonical browser origin, the source (rule, mcp, move, files, commands, browser,
    // provider), the reason given and the answer (NULL: none came). No
    // index: only an insert and an update by id write it
    "CREATE TABLE IF NOT EXISTS asks (id INTEGER PRIMARY KEY AUTO_INCREMENT, at TIMESTAMP DEFAULT NOW(), member TEXT NOT NULL, tool TEXT NOT NULL, \
     input TEXT NOT NULL, source TEXT NOT NULL, reason TEXT NOT NULL, outcome TEXT, answered_at TIMESTAMP)",
    "CREATE TABLE IF NOT EXISTS browser_origins (id INTEGER PRIMARY KEY AUTO_INCREMENT, origin TEXT NOT NULL UNIQUE)",
    // each refusal of collab's rules (rules::refusals): the member, its
    // provider, the tool, the rule's id, its reason and a masked sample of
    // the call (NULL for a credential); `file` is the file it came from,
    // so a file moved twice is one row
    "CREATE TABLE IF NOT EXISTS refusals (id INTEGER PRIMARY KEY AUTO_INCREMENT, at TIMESTAMP NOT NULL, member TEXT NOT NULL, provider TEXT NOT NULL, \
     tool TEXT NOT NULL, rule TEXT NOT NULL, reason TEXT NOT NULL, sample TEXT, file TEXT NOT NULL UNIQUE)",
    // each thing collab ran for a delivery, did not run or was given with it
    // (store/receipts.rs has the words of kind and result): the commit and
    // its tree, `ms` it took, `runner` collab or a member, `place` commit
    // (collab's worktree of it; NULL: nothing ran), `criterion` its accept line
    "CREATE TABLE IF NOT EXISTS receipts (id INTEGER PRIMARY KEY AUTO_INCREMENT, task INTEGER NOT NULL, delivery INTEGER NOT NULL, sha TEXT, tree TEXT, \
     kind TEXT NOT NULL, what TEXT NOT NULL, result TEXT NOT NULL, reason TEXT, ms INTEGER, runner TEXT NOT NULL, place TEXT, criterion TEXT, \
     at TIMESTAMP DEFAULT NOW())",
    "CREATE INDEX IF NOT EXISTS receipts_task ON receipts (task)",
    "CREATE TABLE IF NOT EXISTS pr_deliveries (task INTEGER NOT NULL, delivery INTEGER NOT NULL, target TEXT NOT NULL, base TEXT NOT NULL, \
     head TEXT NOT NULL, stat TEXT NOT NULL, PRIMARY KEY (task, delivery))",
    "CREATE TABLE IF NOT EXISTS review_bases (task INTEGER PRIMARY KEY, delivery INTEGER NOT NULL, reviewer TEXT NOT NULL, sha TEXT, criteria TEXT NOT NULL, \
     next_sha TEXT, next_command TEXT, next_paths TEXT)",
    // the stack flow: each commit that a local merge brought, its full id,
    // the merge's task and its notice (messages.id)
    "CREATE TABLE IF NOT EXISTS stack_commits (id INTEGER PRIMARY KEY AUTO_INCREMENT, sha TEXT NOT NULL UNIQUE, task INTEGER, notice INTEGER NOT NULL)",
    // each pull request branch of the stack, with the head collab gave it or
    // adopted
    "CREATE TABLE IF NOT EXISTS stack_branches (id INTEGER PRIMARY KEY AUTO_INCREMENT, branch TEXT NOT NULL UNIQUE, head TEXT NOT NULL)",
    // each stack commit on such a branch, and the commit there that has its
    // change (NULL: none is known). state: 'carried', or 'todo' and 'picked'
    // in a build that has not ended (store/stack.rs reads the set)
    "CREATE TABLE IF NOT EXISTS stack_carried (id INTEGER PRIMARY KEY AUTO_INCREMENT, branch TEXT NOT NULL, sha TEXT NOT NULL, picked TEXT, \
     state TEXT NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS stack_carried_key ON stack_carried (branch, sha)",
    // a build that has not ended: whose it is, its worktree, the branch's
    // head before it (NULL: there was no branch), the last commit made, and
    // whether the first 'todo' commit waits there for a member to resolve it
    "CREATE TABLE IF NOT EXISTS stack_builds (id INTEGER PRIMARY KEY AUTO_INCREMENT, branch TEXT NOT NULL UNIQUE, member TEXT NOT NULL, \
     dir TEXT NOT NULL, old TEXT, at TEXT NOT NULL, conflict BOOLEAN NOT NULL)",
    // each move of the stack to a new origin/main, its commit then in
    // `origin`: main went from `old` to `new`. id is the number of the ref
    // refs/collab/main-before/N that keeps `old`. state: 'written' before
    // main moves, 'applied' once the records follow it, 'told' once the
    // group has its notice
    "CREATE TABLE IF NOT EXISTS stack_moves (id INTEGER PRIMARY KEY, old TEXT NOT NULL, new TEXT NOT NULL, origin TEXT NOT NULL, state TEXT NOT NULL)",
    // each commit of the stack before a move, with its patch id (NULL: it
    // changes no file) and what it became: a new commit, or NULL when
    // origin/main has its change, in the pull request `pr` where one is known
    "CREATE TABLE IF NOT EXISTS stack_moved (id INTEGER PRIMARY KEY AUTO_INCREMENT, move INTEGER NOT NULL, sha TEXT NOT NULL, patch TEXT, new TEXT, \
     pr INTEGER)",
    "CREATE INDEX IF NOT EXISTS stack_moved_sha ON stack_moved (sha)",
    "CREATE INDEX IF NOT EXISTS stack_moved_patch ON stack_moved (patch)",
    // why the stack waits for its next move, in the one row 1. `prs` are the
    // merged pull requests that it waits with. origin, old and tree are the
    // commits and the built tree that the user is asked to accept
    "CREATE TABLE IF NOT EXISTS stack_wait (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, prs TEXT NOT NULL, why TEXT NOT NULL, origin TEXT, old TEXT, \
     tree TEXT)",
    // The first task start for an opted-in member. A pending first message
    // keeps its own identities and text until its delivery is settled.
    "CREATE TABLE IF NOT EXISTS task_context_starts (id INTEGER PRIMARY KEY AUTO_INCREMENT, task INTEGER NOT NULL, member TEXT NOT NULL, \
     mode TEXT NOT NULL, session TEXT, message TEXT, record TEXT, head TEXT, offer BOOLEAN NOT NULL, at TIMESTAMP NOT NULL DEFAULT NOW())",
    "CREATE UNIQUE INDEX IF NOT EXISTS task_context_start ON task_context_starts (member, task)",
    "CREATE TABLE IF NOT EXISTS tool_moves (id INTEGER PRIMARY KEY AUTO_INCREMENT, member TEXT NOT NULL UNIQUE, old_session TEXT NOT NULL, old_prompt TEXT, cwd TEXT NOT NULL, \
     session TEXT NOT NULL, message TEXT NOT NULL, body TEXT NOT NULL, writing BOOLEAN NOT NULL)",
];

/// The columns added after their table's first version.
const LATER: &[&str] = &[
    "ALTER TABLE task_waits ADD COLUMN hold_after_reply BOOLEAN",
    "ALTER TABLE task_waits ADD COLUMN reply INTEGER",
    // the member that reviews a finished task, the task a subtask is
    // part of, the commit a task was done at and, in agents, the commit
    // of a member's branch last approved
    "ALTER TABLE tasks ADD COLUMN reviewer TEXT",
    "ALTER TABLE tasks ADD COLUMN parent INTEGER",
    "ALTER TABLE tasks ADD COLUMN done_at TEXT",
    "ALTER TABLE tasks ADD COLUMN report_seq INTEGER",
    "ALTER TABLE tasks ADD COLUMN plan_delegate_through INTEGER",
    "ALTER TABLE report_state ADD COLUMN message_through INTEGER",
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
    "ALTER TABLE calls ADD COLUMN job_end TEXT",
    // a task done with no commit: nothing of it merges
    "ALTER TABLE tasks ADD COLUMN no_commit BOOLEAN",
    "ALTER TABLE tasks ADD COLUMN delivery INTEGER",
    "ALTER TABLE tasks ADD COLUMN check_sha TEXT",
    "ALTER TABLE tasks ADD COLUMN check_commands TEXT",
    "ALTER TABLE tasks ADD COLUMN check_passed BOOLEAN",
    // The group has already been told about this opening of the task.
    "ALTER TABLE tasks ADD COLUMN idle_wake INTEGER",
    "ALTER TABLE tasks ADD COLUMN quick BOOLEAN",
    "ALTER TABLE tasks ADD COLUMN quick_source TEXT",
    // NULL identifies an older request made with a ChatGPT plan.
    "ALTER TABLE openai_requests ADD COLUMN api BOOLEAN",
    // the speed the request was served at, as openai_accounting::Tier keeps
    // it: fast, ultrafast_intro, ultrafast or other; NULL is standard
    "ALTER TABLE openai_requests ADD COLUMN tier TEXT",
    "ALTER TABLE openai_prompts ADD COLUMN api BOOLEAN",
    // The service refused an MCP definition in this conversation.
    "ALTER TABLE openai_prompts ADD COLUMN mcp_refused BOOLEAN",
    // the effort the conversation goes on with after this item; NULL: no change
    "ALTER TABLE openai_items ADD COLUMN effort TEXT",
    // the model, the effort its requests send and the service's default
    // ("gpt-6.2-sol - medium"); NULL: the next request sets it
    "ALTER TABLE openai_prompts ADD COLUMN effort_pin TEXT",
    // what a Claude member spent on the API in all, as its turn ended;
    // NULL for another member and a turn from before
    "ALTER TABLE turns ADD COLUMN api FLOAT",
    // which platform ran the turn; NULL for turns recorded before this column
    "ALTER TABLE turns ADD COLUMN provider TEXT",
    // the active harness's verified cumulative USD; NULL without a report
    "ALTER TABLE turns ADD COLUMN reported_usd FLOAT",
    // cumulative tokens recorded on Antigravity turns for Spend; NULL when none
    "ALTER TABLE agents ADD COLUMN antigravity_input INTEGER",
    "ALTER TABLE agents ADD COLUMN antigravity_cached INTEGER",
    "ALTER TABLE agents ADD COLUMN antigravity_output INTEGER",
    // the directory proved by Antigravity's startup hook; NULL cannot resume
    "ALTER TABLE sessions ADD COLUMN cwd TEXT",
    // an older writer can change session without clearing cwd
    "ALTER TABLE sessions ADD COLUMN cwd_session TEXT",
    // the tokens of the Claude Code search agent, a trial that was removed:
    // nothing writes them now, and a store from the trial keeps its values
    "ALTER TABLE turns ADD COLUMN subagent_input INTEGER",
    "ALTER TABLE turns ADD COLUMN subagent_cached INTEGER",
    "ALTER TABLE turns ADD COLUMN subagent_output INTEGER",
    "ALTER TABLE tasks ADD COLUMN task_context_mode TEXT",
    "ALTER TABLE tasks ADD COLUMN task_context_member TEXT",
    // the earlier task that this one continues, open or closed
    "ALTER TABLE tasks ADD COLUMN follows INTEGER",
    // whether the branch's pull request closed without a merge, so that the
    // branch carries nothing; and when collab made or adopted the branch
    // (UTC, as GitHub writes a time): an older pull request is of another
    // branch with this name
    "ALTER TABLE stack_branches ADD COLUMN released BOOLEAN",
    "ALTER TABLE stack_branches ADD COLUMN since TEXT",
];

/// Makes a new project's database, `db` in `data`. A synced log write for
/// each statement took 0.4 s on a Mac, so only the close syncs the log
/// here. The database gets its name after that: a stop or a power loss
/// before it leaves no part of one at `db`. `stopped` is asked before the
/// first write and again before the database gets its name.
pub fn create(data: &Path, stopped: impl Fn() -> bool) -> io::Result<()> {
    let check = || if stopped() { Err(io::Error::new(io::ErrorKind::Interrupted, "Collab startup stopped.")) } else { Ok(()) };
    check()?;
    let new = data.join("db.new");
    match std::fs::remove_dir_all(&new) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let made = (|| {
        let db = Database::open(&format!("file://{}?sync=none&checkpoint_on_close=off", new.display()))?;
        init_schema(&db)?;
        db.close()
    })();
    let named = made.map_err(io::Error::other).and_then(|()| check()).and_then(|()| std::fs::rename(&new, data.join("db")));
    named.and_then(|()| sync_dir(data)).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&new);
    })
}

/// A statement of `SCHEMA`, a table's with its columns of `LATER` too: a
/// new table takes them at once, in the order an older one got them. Each
/// ALTER is a synced write, 4 ms on a Mac.
fn with_later(sql: &str) -> String {
    let mut sql = sql.to_owned();
    let Some(table) = sql.strip_prefix("CREATE TABLE IF NOT EXISTS ").and_then(|s| s.split(' ').next()) else { return sql };
    let add = format!("ALTER TABLE {table} ADD COLUMN ");
    for column in LATER.iter().filter_map(|s| s.strip_prefix(add.as_str())) {
        sql.insert_str(sql.len() - 1, &format!(", {column}"));
    }
    sql
}

/// Creates the tables and indexes if they are missing.
pub fn init_schema(db: &Database) -> Result<()> {
    for sql in SCHEMA {
        db.execute(&with_later(sql), ())?;
    }
    // A pending warning per conversation and tool (or ACP call fingerprint),
    // found without searching the call journal; added after 0.5.1. The
    // table and its backfill commit together, in a SQL transaction (the
    // API's refuses DDL) on a handle of their own
    let tx = db.clone();
    tx.execute("BEGIN", ())?;
    let made = match tx
        .execute("CREATE TABLE mcp_warnings (id INTEGER PRIMARY KEY AUTO_INCREMENT, scope TEXT NOT NULL UNIQUE, session TEXT NOT NULL, call TEXT NOT NULL)", ())
    {
        Ok(_) => super::mcp_offers::mcp_warnings_backfill(&tx).and_then(|()| tx.execute("COMMIT", ())),
        Err(stoolap::Error::TableAlreadyExists(_)) => tx.execute("ROLLBACK", ()),
        Err(e) => Err(e),
    };
    if made.is_err() {
        // the error above is the one to report; a failed commit may have
        // ended the transaction already
        let _ = tx.execute("ROLLBACK", ());
    }
    made?;
    for sql in LATER {
        match db.execute(sql, ()) {
            Ok(_) | Err(stoolap::Error::DuplicateColumn) => {}
            Err(e) => return Err(e),
        }
    }
    db.execute("CREATE INDEX IF NOT EXISTS tasks_plan_delegate_through ON tasks (plan_delegate_through)", ())?;
    db.execute("CREATE INDEX IF NOT EXISTS tasks_report_seq ON tasks (report_seq)", ())?;
    // a task's parts, and the notices about a task, without a full scan
    db.execute("CREATE INDEX IF NOT EXISTS tasks_parent ON tasks (parent)", ())?;
    db.execute("CREATE INDEX IF NOT EXISTS messages_task ON messages (task)", ())?;
    db.execute("CREATE INDEX IF NOT EXISTS messages_step ON messages (step)", ())?;
    init_spend(db)?;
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

fn has_table(db: &Database, name: &str) -> Result<bool> {
    match db.query(&format!("SELECT 1 FROM {name} LIMIT 0"), ()) {
        Ok(_) => Ok(true),
        Err(stoolap::Error::TableNotFound(_) | stoolap::Error::TableOrViewNotFound(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

fn init_spend(db: &Database) -> Result<()> {
    let has_base = match db.query("SELECT base FROM turns LIMIT 0", ()) {
        Ok(_) => true,
        Err(stoolap::Error::ColumnNotFound(_)) => false,
        Err(e) => return Err(e),
    };
    if !has_table(db, "spend_correction")? {
        let tx = db.clone();
        tx.execute("BEGIN", ())?;
        let kept = (|| -> Result<_> {
            let result = correct_spend(&tx, has_base)?;
            tx.execute("CREATE TABLE spend_correction (id INTEGER PRIMARY KEY)", ())?;
            tx.execute("COMMIT", ())?;
            Ok(result)
        })();
        if kept.is_err() {
            let _ = tx.execute("ROLLBACK", ());
        }
        let (skipped, unknown_metrics) = kept?;
        if skipped > 0 || unknown_metrics {
            crate::log!("collab: spend correction left {skipped} changed values alone; unknown metric boundary: {unknown_metrics}");
        }
    }
    // ALTER ADD COLUMN is not rolled back by Stoolap. Add it only after the
    // correction commits, so an interrupted new migration keeps its boundary.
    if !has_base {
        db.execute("ALTER TABLE turns ADD COLUMN base FLOAT", ())?;
    }
    Ok(())
}

/// Takes the restart jumps out of the spend kept before turns had a base,
/// once: each member's turns, then the task and group costs measured on
/// them since the first turn kept. What was there stays in
/// turns_uncorrected and metrics_uncorrected.
fn correct_spend(db: &Database, has_base: bool) -> Result<(usize, bool)> {
    if !has_table(db, "turns_uncorrected")? {
        let legacy = if has_base { "SELECT 1 FROM turns WHERE base IS NULL LIMIT 1" } else { "SELECT 1 FROM turns LIMIT 1" };
        let mut rows = db.query(legacy, ())?;
        if !rows.advance() {
            return rows.error().map_or(Ok((0, false)), Err);
        }
        drop(rows);
        let backup = if has_base {
            "CREATE TABLE turns_uncorrected AS SELECT * FROM turns WHERE base IS NULL"
        } else {
            "CREATE TABLE turns_uncorrected AS SELECT *, CAST(NULL AS FLOAT) AS base FROM turns"
        };
        db.execute(backup, ())?;
    }
    let unknown_metrics = has_base && !has_table(db, "metrics_uncorrected")?;
    if !has_base {
        db.execute("CREATE TABLE metrics_uncorrected AS SELECT * FROM metrics", ())?;
    }
    type At = chrono::DateTime<chrono::Utc>;
    let mut turns = Vec::new();
    let mut rows = db.query("SELECT b.id, b.name, b.cost, b.at, t.cost FROM turns_uncorrected b LEFT JOIN turns t ON t.id = b.id ORDER BY b.id", ())?;
    while rows.advance() {
        let r = rows.current_row();
        if let Some(at) = r.get(3).and_then(Value::as_timestamp) {
            turns.push((int(r, 0), text(r, 1).to_owned(), r.get(2).and_then(Value::as_float64).unwrap_or(0.0), at, r.get(4).and_then(Value::as_float64)));
        }
    }
    rows.error().map_or(Ok(()), Err)?;
    let Some(first) = turns.first().map(|t| t.3) else { return Ok((0, unknown_metrics)) };
    // each member's spend in all at each of its turns, the jumps left out
    let mut spend: HashMap<String, Vec<(At, f64)>> = HashMap::new();
    let mut kept: HashMap<String, f64> = HashMap::new();
    let mut skipped = 0;
    for (id, name, cost, at, current) in turns {
        let before = kept.insert(name.clone(), cost).unwrap_or(0.0);
        // less than before: a member removed and added again starts at $0
        let turn = if cost < before { cost } else { cost - before };
        let line = spend.entry(name).or_default();
        let sum = line.last().map_or(0.0, |l| l.1) + if turn < JUMP { turn } else { 0.0 };
        line.push((at, sum));
        if let Some(current) = current.filter(|&current| current != sum) {
            if current == cost {
                db.execute("UPDATE turns SET cost = $1 WHERE id = $2", (sum, id))?;
            } else {
                skipped += 1;
            }
        }
    }
    if unknown_metrics {
        return Ok((skipped, true));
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
    let mut rows = db.query(
        "SELECT b.id, b.task, b.name, b.at, b.value, m.value FROM metrics_uncorrected b LEFT JOIN metrics m ON m.id = b.id \
         WHERE b.name IN ('cost', 'group cost') ORDER BY b.id",
        (),
    )?;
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
            let value = value.max(0.0);
            if let Some(current) = r.get(5).and_then(Value::as_float64).filter(|&current| current != value) {
                if r.get(4).and_then(Value::as_float64) == Some(current) {
                    fixed.push((value, id));
                } else {
                    skipped += 1;
                }
            }
        }
    }
    rows.error().map_or(Ok(()), Err)?;
    for (value, id) in fixed {
        db.execute("UPDATE metrics SET value = $1 WHERE id = $2", (value, id))?;
    }
    Ok((skipped, false))
}
