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

//! A session's OpenAI rows: an OpenAI member's tool calls, conversation
//! items, instructions, web_search state and requests.

use super::*;
use crate::openai_accounting::{Route, Tier, pricing::Total};

/// The item that changes a conversation's effort from its place on, as
/// codex writes it (codex-rs protocol/src/models.rs, ConfigurationUpdate,
/// at 3d86e43b), around its level.
const EFFORT_ITEM: (&str, &str) = (r#"{"type":"configuration_update","reasoning":{"effort":""#, r#""}}"#);

pub(super) const EFFORT_ADD: &str = "UPDATE openai_items SET effort = $2 WHERE id = (SELECT id FROM openai_items WHERE session = $1 ORDER BY id DESC LIMIT 1)";
pub(super) const EFFORT_PIN: &str = "SELECT effort_pin FROM openai_prompts WHERE session = $1";
pub(super) const EFFORT_PIN_SET: &str = "UPDATE openai_prompts SET effort_pin = $2 WHERE session = $1";

pub(super) const LAST_TURN_REQUEST: &str = "SELECT id, name FROM openai_requests WHERE session = $1 AND kind = 'turn' ORDER BY id DESC LIMIT 1";

/// A tool call's class, as `rules::class` finds it. A shell command with
/// more than one takes the last of them in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum CallClass {
    Other,
    Collab,
    Read,
    Search,
    /// `collab code`, the code map.
    Map,
    BuildTest,
    Edit,
}

impl CallClass {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Other => "other",
            Self::Collab => "collab",
            Self::Read => "read",
            Self::Search => "search",
            Self::Map => "map",
            Self::BuildTest => "build_test",
            Self::Edit => "edit",
        }
    }
}

/// What is kept of a tool call of an OpenAI member: a row of
/// openai_tool_calls, with nothing the call said or gave.
pub(crate) struct ToolCall {
    /// When it ended.
    at: At,
    /// The task its member had as it began.
    pub task: Option<i64>,
    class: CallClass,
    /// The text it gave the model, an image left out.
    bytes: usize,
    failed: bool,
}

impl ToolCall {
    /// A call that ends now.
    pub fn ended(task: Option<i64>, class: CallClass, bytes: usize, failed: bool) -> Self {
        Self { at: chrono::Utc::now(), task, class, bytes, failed }
    }
}

/// The calls of `member` that one `request` made, none when its row could
/// not be kept.
pub(crate) struct ToolCalls<'a> {
    pub member: &'a str,
    pub request: Option<i64>,
    pub calls: &'a [ToolCall],
}

/// The effort update to `level`, one of the known levels: a plain word.
pub(crate) fn effort_item(level: &str) -> Box<RawValue> {
    // a word between the two is JSON
    #[allow(clippy::expect_used)]
    RawValue::from_string([EFFORT_ITEM.0, level, EFFORT_ITEM.1].concat()).expect("an effort is a plain word")
}

/// The level of `item` when it is an effort update.
pub(crate) fn effort_of(item: &RawValue) -> Option<&str> {
    item.get().strip_prefix(EFFORT_ITEM.0)?.strip_suffix(EFFORT_ITEM.1)
}

impl Session {
    /// OpenAI call `call` of `session` as it was kept, if it was.
    pub fn call_of(&self, session: &str, call: &str) -> Result<Option<Call>> {
        let mut rows = self.call_get.query((session, call))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        let group = r.get(2).and_then(Value::as_int64).map(|pgid| (pgid, int(r, 3)));
        Ok(Some(match text(r, 0) {
            "done" | "mcp_unknown" | "mcp_notified" => {
                Call::Done { text: text(r, 1).to_owned(), is_error: r.get(4).and_then(Value::as_boolean).unwrap_or(false) }
            }
            _ => Call::Started(group),
        }))
    }

    /// Commit the call before its effect. An existing record rejects a
    /// second delivery. The group's Normal WAL mode syncs at one-second
    /// intervals, so power loss can still erase a recent call record.
    pub fn call_started(&self, session: &str, call: &str, tool: &str) -> Result<()> {
        self.call_start.execute((session, call, tool))?;
        Ok(())
    }

    pub(crate) fn browser_called(&self, session: &str) -> Result<bool> {
        let mut rows = self.db.query("SELECT call FROM calls WHERE session = $1 AND tool = 'browser' LIMIT 1", (session,))?;
        let found = rows.advance();
        rows.error().map_or(Ok(found), Err)
    }

    /// Keeps `calls` of `session`, a `tool`'s, all or none: each not kept
    /// yet as started, then each with a reply as done. A call kept done
    /// already keeps its result; one kept as started gets its reply. A
    /// `stopped`, asked before each row, ends it and rolls all of it back.
    pub fn calls_import(&self, session: &str, tool: &str, calls: &[(String, Option<(String, bool)>)], stopped: impl Fn() -> bool) -> Result<()> {
        self.db.execute("BEGIN", ())?;
        let kept = calls.iter().try_for_each(|(call, reply)| {
            if stopped() {
                return Err(stoolap::Error::internal("The person stopped the import. Nothing of it was kept."));
            }
            if self.call_of(session, call)?.is_none() {
                self.call_started(session, call, tool)?;
            }
            if let Some((text, is_error)) = reply {
                self.call_done(session, call, text, *is_error)?;
            }
            Ok(())
        });
        match kept {
            Ok(()) => self.db.execute("COMMIT", ()).map(drop),
            Err(e) => {
                let _ = self.db.execute("ROLLBACK", ());
                Err(e)
            }
        }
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

    /// Keeps a job's outcome separately from the message delivered to the member.
    pub(crate) fn job_done(&self, session: &str, call: &str, result: &str, is_error: bool, end: &str) -> Result<()> {
        self.db.execute(
            "UPDATE calls SET status = 'done', result = $3, is_error = $4, job_end = $5 WHERE session = $1 AND call = $2 AND tool = 'job' AND status = 'started'",
            (session, call, result, is_error, end),
        )?;
        Ok(())
    }

    /// None for an unknown job; an empty outcome for a job without kept details.
    pub(crate) fn job_end(&self, session: &str, call: &str) -> Result<Option<String>> {
        let mut rows = self.db.query("SELECT job_end FROM calls WHERE session = $1 AND call = $2 AND tool = 'job'", (session, call))?;
        let found = rows.advance().then(|| text(rows.current_row(), 0).to_owned());
        rows.error().map_or(Ok(found), Err)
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

    /// Keeps background job `call` of `session` as started, before its
    /// command runs: its command and output file, which a note after a
    /// crash names.
    pub fn job_started(&self, session: &str, call: &str, command: &str, output: &str) -> Result<()> {
        let what = serde_json::json!({ "command": command, "output": output }).to_string();
        self.job_start.execute((session, call, what))?;
        Ok(())
    }

    /// Keeps `session`'s running call `call` moved to background job
    /// `job`, all or none: the job started, with its command, output file
    /// and the call's group (`pgid` from `started`); the call done with
    /// `result`. A call not kept as started is an error: nothing is kept.
    #[allow(clippy::too_many_arguments)]
    pub fn job_adopted(&self, session: &str, call: &str, job: &str, command: &str, output: &str, pgid: i64, started: i64, result: &str) -> Result<()> {
        self.db.execute("BEGIN", ())?;
        let kept = self.job_started(session, job, command, output).and_then(|()| self.call_group(session, job, pgid, started)).and_then(|()| {
            match self.call_done(session, call, result, false)? {
                true => Ok(()),
                false => Err(stoolap::Error::internal(format!("call {call} is not kept as running in session {session}"))),
            }
        });
        match kept {
            Ok(()) => self.db.execute("COMMIT", ()).map(drop),
            Err(e) => {
                let _ = self.db.execute("ROLLBACK", ());
                Err(e)
            }
        }
    }

    /// The command and output file job `call` of `session` started with;
    /// none if it was not kept or its row has no such JSON.
    pub fn job_of(&self, session: &str, call: &str) -> Result<Option<(String, String)>> {
        let mut rows = self.db.query("SELECT result FROM calls WHERE session = $1 AND call = $2 AND tool = 'job'", (session, call))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let v: serde_json::Value = serde_json::from_str(text(rows.current_row(), 0)).unwrap_or_default();
        Ok(v["command"].as_str().zip(v["output"].as_str()).map(|(c, o)| (c.to_owned(), o.to_owned())))
    }

    /// Whether `session`'s conversation took background job `call`'s end.
    pub fn job_is_told(&self, session: &str, call: &str) -> Result<bool> {
        let mut rows = self.db.query("SELECT 1 FROM calls WHERE session = $1 AND call = $2 AND tool = 'job' AND status = 'told'", (session, call))?;
        let told = rows.advance();
        rows.error().map_or(Ok(told), Err)
    }

    /// `session`'s background jobs that ended and that its conversation
    /// has not taken yet: (call, what the member reads), oldest first.
    pub fn jobs_untold(&self, session: &str) -> Result<Vec<(String, String)>> {
        let mut rows = self.jobs_untold.query((session,))?;
        let mut out = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            out.push((text(r, 0).to_owned(), text(r, 1).to_owned()));
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// Adds `items` to `session`'s conversation, all or none.
    pub fn items_add(&self, session: &str, items: &[Box<RawValue>]) -> Result<()> {
        self.items_add_told(session, items, &[])
    }

    /// Adds `items` to `session`'s conversation and keeps its background
    /// jobs `told` as taken by it, all or none: a job's end goes in once.
    /// A job not kept in `session` is an error: nothing is added.
    pub fn items_add_told(&self, session: &str, items: &[Box<RawValue>], told: &[&str]) -> Result<()> {
        self.items_add_called(session, items, told, None)
    }

    /// The last request of `session`'s own turns, and its member.
    pub(crate) fn last_turn_request(&self, session: &str) -> Result<Option<(i64, String)>> {
        let mut rows = self.db.query(LAST_TURN_REQUEST, (session,))?;
        let last = rows.advance().then(|| (int(rows.current_row(), 0), text(rows.current_row(), 1).to_owned()));
        rows.error().map_or(Ok(last), Err)
    }

    /// `items_add_told`, and the record of the `calls` whose outputs are
    /// among `items`: an output goes in once, and so does its call's row.
    pub(crate) fn items_add_called(&self, session: &str, items: &[Box<RawValue>], told: &[&str], calls: Option<&ToolCalls>) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        self.db.execute("BEGIN", ())?;
        let added = items
            .iter()
            .try_for_each(|i| match effort_of(i) {
                Some(level) => self.effort_add(session, level),
                None => self.item_add.execute((session, i.get())).map(drop),
            })
            .and_then(|()| told.iter().try_for_each(|&call| super::job_told(self.job_told.execute((session, call))?, session, call)))
            .and_then(|()| calls.map_or(Ok(()), |c| c.calls.iter().try_for_each(|call| self.tool_call_add(session, c, call))));
        match added {
            Ok(()) => self.db.execute("COMMIT", ()).map(drop),
            Err(e) => {
                let _ = self.db.execute("ROLLBACK", ());
                Err(e)
            }
        }
    }

    fn tool_call_add(&self, session: &str, made: &ToolCalls, call: &ToolCall) -> Result<()> {
        let id = |id: Option<i64>| id.map_or_else(Value::null_unknown, Value::Integer);
        let row = [
            call.at.into(),
            Value::text(made.member),
            Value::text(session),
            id(call.task),
            Value::text(call.class.as_str()),
            Value::Integer(i64::try_from(call.bytes).unwrap_or(i64::MAX)),
            Value::Boolean(call.failed),
            id(made.request),
        ];
        self.tool_call_add.execute(row).map(drop)
    }

    /// `session`'s conversation, in its order, added to `out`; an item
    /// kept that is not JSON is an error, not skipped.
    pub fn items_of(&self, session: &str, out: &mut Vec<Box<RawValue>>) -> Result<()> {
        let mut rows = self.items_get.query((session,))?;
        while rows.advance() {
            let row = rows.current_row();
            let item =
                RawValue::from_string(text(row, 0).to_owned()).map_err(|e| stoolap::Error::internal(format!("a kept item of {session} is not JSON: {e}")))?;
            out.push(item);
            out.extend(row.get(1).and_then(Value::as_str).map(effort_item));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Keeps an effort update after `session`'s last item, in that item's
    /// row: 0.8.0 reads only `item`, so it never sends an update to a model
    /// that may refuse it.
    fn effort_add(&self, session: &str, level: &str) -> Result<()> {
        match self.db.execute(EFFORT_ADD, (session, level))? {
            1 => Ok(()),
            _ => Err(stoolap::Error::internal(format!("session {session} has no item before its effort update"))),
        }
    }

    /// What each request of `session`'s context window sends as its effort,
    /// as turn::effort writes it.
    pub(crate) fn effort_pin(&self, session: &str) -> Result<Option<String>> {
        let mut rows = self.db.query(EFFORT_PIN, (session,))?;
        let pin = if rows.advance() { rows.current_row().get(0).and_then(Value::as_str).map(str::to_owned) } else { None };
        rows.error().map_or(Ok(pin), Err)
    }

    pub(crate) fn effort_pin_set(&self, session: &str, pin: Option<&str>) -> Result<()> {
        self.db.execute(EFFORT_PIN_SET, (session, pin)).map(drop)
    }

    pub(crate) fn rejected_images(&self, session: &str) -> Result<Option<String>> {
        let mut rows = self.rejected_images_get.query((session,))?;
        let images = rows.advance().then(|| text(rows.current_row(), 0).to_owned());
        rows.error().map_or(Ok(images), Err)
    }

    pub(crate) fn keep_rejected_images(&self, session: &str, images: &str) -> Result<()> {
        self.rejected_images_set.execute((session, images)).map(drop)
    }

    /// Moves OpenAI session `from`'s rows, in each table that keeps them,
    /// to session `to`, all or none: a codex thread's own name is then free
    /// for its next import. Nothing is removed.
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
        self.items_set_on(session, items, prefix, from, None, None).map(drop)
    }

    pub(crate) fn items_set_on(
        &self,
        session: &str,
        items: &[Box<RawValue>],
        prefix: Option<(&str, &str)>,
        from: Option<i64>,
        route: Option<Route>,
        stop: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<bool> {
        let stopped = || stop.is_some_and(|stop| stop.load(std::sync::atomic::Ordering::Acquire));
        if stopped() {
            return Ok(false);
        }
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
        let result = set.and_then(|()| if stopped() { Ok(false) } else { self.db.execute("COMMIT", ()).map(|_| true) });
        if !matches!(result, Ok(true)) {
            let _ = self.db.execute("ROLLBACK", ());
        }
        result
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
        route: Route,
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
            if self.mcp_refused(old)? {
                self.prompt_mcp_drop(new, prefix.0, prefix.1)?;
            }
            for item in items {
                self.item_add.execute((new, item.get()))?;
            }
            // the jobs go on in the new session: their ends are its. Told
            // rows go too: a turn that told one before the move settles it
            // in the new session, and no new job takes its id. They move
            // first: leaving the old session tells what it still holds
            self.jobs_move.execute((new, old))?;
            self.keep_session(name, new, origin.as_deref(), None)?;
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
        Self::mcp_warnings_drop(&self.db, session)?;
        Ok(())
    }

    /// The instructions and tools `session` keeps sending; none before its
    /// first. Its tools are none if it kept none (a session from before view_image).
    pub fn prompt_of(&self, session: &str) -> Result<Option<(String, Option<String>)>> {
        let mut rows = self.prompt_get.query((session,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((text(r, 0).to_owned(), r.get(1).and_then(Value::as_str).map(str::to_owned))))
    }

    /// Whether a new prefix of `session` gets the web_search tool under
    /// `sign_in`: yes once the service took it; yes for the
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
    /// (none: the tools of before view_image), in place of any before.
    pub fn prompt_set(&self, session: &str, text: &str, tools: Option<&str>) -> Result<()> {
        self.prompt_update.execute((session, text, tools)).map(drop)
    }

    /// A legacy row has no marker. An empty list alone does not imply a refusal.
    pub(crate) fn mcp_refused(&self, session: &str) -> Result<bool> {
        let mut rows = self.db.query("SELECT mcp_refused FROM openai_prompts WHERE session = $1", (session,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(false), Err);
        }
        Ok(rows.current_row().get(0).and_then(Value::as_boolean).unwrap_or(false))
    }

    /// Keep the removal and its reason together. Later compactions cannot offer MCP again.
    pub(crate) fn prompt_mcp_drop(&self, session: &str, text: &str, tools: &str) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO openai_prompts (session, instructions, tools, mcp_refused) VALUES ($1, $2, $3, TRUE) \
                 ON CONFLICT (session) DO UPDATE SET instructions = $2, tools = $3, mcp_refused = TRUE",
                (session, text, tools),
            )
            .map(drop)
    }

    /// A rewind keeps the original tool list and any MCP refusal with the prefix.
    pub(crate) fn prompt_fork(&self, from: &str, new: &str) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO openai_prompts (session, instructions, tools, api, mcp_refused, effort_pin) \
                 SELECT $2, instructions, tools, api, mcp_refused, effort_pin FROM openai_prompts WHERE session = $1",
                (from, new),
            )
            .map(drop)
    }

    pub(crate) fn set_prompt_route(&self, session: &str, route: Route) -> Result<()> {
        if self.prompt_route.execute((session, route == Route::Api))? != 1 {
            return Err(stoolap::Error::internal("the session's prompt was not saved"));
        }
        Ok(())
    }

    /// Keeps an OpenAI member's request as it ended, a row of
    /// openai_requests: its id.
    pub fn request_add(&self, r: &Request, e: &Ended) -> Result<i64> {
        self.request_add_on(r, e, Route::Plan)
    }

    pub fn request_add_on(&self, r: &Request, e: &Ended, route: Route) -> Result<i64> {
        let id = self.insert_request(r, e, route)?;
        self.record_openai_usage(r, e, route);
        Ok(id)
    }

    fn insert_request(&self, r: &Request, e: &Ended, route: Route) -> Result<i64> {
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
            Value::Boolean(route == Route::Api),
            text(e.usage.tier.and_then(Tier::kept)),
        ];
        let mut rows = self.request_add.query(row)?;
        if rows.advance() {
            return Ok(int(rows.current_row(), 0));
        }
        Err(rows.error().unwrap_or_else(|| stoolap::Error::internal("the request's row has no id")))
    }

    pub(crate) fn request_add_attempts<'a>(
        &self,
        r: &Request,
        attempts: impl Iterator<Item = (Ended<'a>, Route)> + Clone,
        change_route: Option<Route>,
    ) -> Result<i64> {
        self.db.execute("BEGIN", ())?;
        let write = (|| {
            let mut id = None;
            for (end, route) in attempts.clone() {
                id = Some(self.insert_request(r, &end, route)?);
            }
            let id = id.ok_or_else(|| stoolap::Error::internal("no request attempts to keep"))?;
            if let Some(route) = change_route {
                self.set_prompt_route(r.session, route)?;
            }
            self.db.execute("COMMIT", ())?;
            Ok(id)
        })();
        if write.is_err() {
            let _ = self.db.execute("ROLLBACK", ());
        } else {
            for (end, route) in attempts {
                self.record_openai_usage(r, &end, route);
            }
        }
        write
    }

    pub(crate) fn with_api_spend(mut self, ledger: Option<&std::sync::Arc<Ledger>>) -> Self {
        self.api_spend = ledger.cloned();
        self
    }

    pub(crate) fn api_ledger(&self) -> Option<&Ledger> {
        self.api_spend.as_deref()
    }

    fn record_openai_usage(&self, r: &Request, e: &Ended, route: Route) {
        let Some(ledger) = &self.api_spend else { return };
        let usage = e.usage;
        let tier = usage.tier.unwrap_or(Tier::Standard);
        let total = Total::count_at(tier, r.model, route == Route::Api, 1, [usage.input, usage.cached, usage.output], usage.input);
        ledger.record(r.name, total);
    }

    /// Startup totals for the paid API. `api IS NULL` is legacy
    /// plan usage. Prices depend on each request's model, not the member's
    /// current model. A summary moved to another session is still one row.
    pub(crate) fn api_spend(&self) -> Result<std::collections::BTreeMap<String, Total>> {
        let mut totals = self.api_spend_detail()?;
        openai_retention::add_spend(&self.db, &mut totals)?;
        Ok(totals)
    }

    pub(super) fn api_spend_detail(&self) -> Result<std::collections::BTreeMap<String, Total>> {
        let mut rows = self.db.query(API_SPEND, ())?;
        let mut totals = std::collections::BTreeMap::<String, Total>::new();
        while rows.advance() {
            let r = rows.current_row();
            let n = |i| u64::try_from(int(r, i)).unwrap_or_default();
            let api = matches!(r.get(2), Some(Value::Boolean(true)));
            totals.entry(text(r, 0).to_owned()).or_default().add(Total::count_at(tier(r, 8), text(r, 1), api, n(3), [n(4), n(5), n(6)], n(7)));
        }
        rows.error().map_or(Ok(totals), Err)
    }

    /// The latest successful main-conversation request, not a side question,
    /// refusal, or compaction whose summary was never installed.
    pub fn request_route(&self, session: &str) -> Result<Option<Route>> {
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
        self.folded = openai_retention::folded_names(&self.db)?;
        Ok(())
    }

    /// The cached span boundary follows the committed member rename.
    pub(crate) fn rename_folded(&mut self, old: &str, new: &str) {
        if let Some(at) = self.folded.iter().position(|(name, _)| name == old) {
            let (_, last) = self.folded.swap_remove(at);
            if let Some((_, through)) = self.folded.iter_mut().find(|(name, _)| name == new) {
                *through = through.zip(last).map(|(a, b)| a.max(b));
            } else {
                self.folded.push((new.to_owned(), last));
            }
        }
    }

    /// Whether member `name`'s requests from `from` to `to` are all still
    /// there: yes for a member with none folded, and for a span that starts
    /// at or after the newest request of theirs a fold took. A member whose
    /// newest folded request is not kept has spans known only past the cut:
    /// unknown, never a smaller number. Retention applies offline, so the
    /// load at start (`refresh_retention`) is current.
    pub(crate) fn request_span_known(&self, name: &str, from: At) -> bool {
        match self.folded.iter().find(|n| n.0 == name) {
            None => true,
            Some((_, Some(last))) => from >= *last,
            Some((_, None)) => openai_retention::span_known(self.retained.1, from),
        }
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

    /// The input, cached and output tokens of the first turn of `session`
    /// after its request `after`: its main conversation's requests only. A
    /// suggestion, a side question and the next turn are not in it.
    pub fn turn_requests(&self, session: &str, after: i64) -> Result<[u64; 3]> {
        let mut rows = self.turn_requests.query((session, after))?;
        let (mut first, mut sums) = (None, [0; 3]);
        while rows.advance() {
            let r = rows.current_row();
            if *first.get_or_insert(int(r, 0)) != int(r, 0) {
                break;
            }
            for (i, s) in sums.iter_mut().enumerate() {
                *s += u64::try_from(int(r, i + 1)).unwrap_or(0);
            }
        }
        rows.error().map_or(Ok(sums), Err)
    }

    /// The last answered request of `session`'s main conversation (a side
    /// question's is not the conversation's): whether it was a compaction,
    /// and its input, cached, output and reasoning tokens.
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
    #[cfg(test)]
    pub fn context_in(&self, session: &str) -> Result<u64> {
        self.last_in(session).map(context_of)
    }
}
