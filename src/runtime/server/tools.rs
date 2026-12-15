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

//! A member's MCP requests and the collab tools they call.

use super::*;

pub(super) fn args<'a, T: Deserialize<'a>>(raw: Option<&'a RawValue>) -> Result<T, serde_json::Error> {
    serde_json::from_str(raw.map_or("{}", RawValue::get))
}

#[cfg(test)]
thread_local! {
    /// Runs in done just before the write that finishes the task: a test's
    /// subtask added meanwhile.
    pub(super) static BEFORE_DONE_WRITE: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
    /// Cut the delivery after its task write and before publishing its notice.
    pub(super) static CUT_AFTER_DONE_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Why task `id` is not finished yet: its subtasks still on the board.
fn open_parts(s: &Session, id: i64) -> stoolap::Result<Option<String>> {
    let mut parts = Vec::new();
    s.parts(id, &mut parts)?;
    if parts.is_empty() {
        return Ok(None);
    }
    let ids: Vec<String> = parts.iter().map(i64::to_string).collect();
    Ok(Some(format!("task {id} is not finished: its subtasks {} are still on the board", ids.join(", "))))
}

fn trim_criterion(line: &str) -> &str {
    let line = line.trim_start();
    // Shell arguments can end in an escaped space.
    if line.starts_with("$ ") { line } else { line.trim_end() }
}

fn accept_lines<'a>(lines: &'a [Cow<'_, str>]) -> Result<Vec<&'a str>, String> {
    let mut accept = Vec::new();
    for line in lines.iter().map(|line| trim_criterion(line)).filter(|line| !line.is_empty()) {
        if line.contains(['\r', '\n']) {
            return Err("An acceptance criterion must be one line.".into());
        }
        if !accept.contains(&line) {
            accept.push(line);
        }
    }
    Ok(accept)
}

impl Conn {
    pub(super) fn write(&self, buf: &[u8]) -> bool {
        let Some(w) = &self.writer else { return false };
        let mut w = w.lock().unwrap_or_else(|e| e.into_inner());
        w.write_all(buf).is_ok()
    }

    pub(super) fn handle(self: &Arc<Self>, line: &[u8], jobs: &mpsc::Sender<WaitJob>, b: &mut Bufs) {
        let msg: mcp::Message = match serde_json::from_slice(line) {
            Ok(m) => m,
            Err(e) => {
                let _ = write!(b.scratch, "{e}");
                mcp::error(&mut b.out, None, mcp::PARSE_ERROR, &b.scratch);
                b.scratch.clear();
                return;
            }
        };
        let Some(method) = msg.method else { return }; // a reply: we send no requests
        let id = msg.id;
        match method {
            "initialize" => initialize(&self.session, &self.name, self.managed, id, msg.params, b),
            "ping" => mcp::result(&mut b.out, id, "{}"),
            "tools/list" => {
                let mut list = mcp::tools(self.managed, self.codex || self.acp, self.managed && !self.acp, self.questions, self.asks);
                // A managed provider gets the personal MCP tools kept for this conversation.
                if self.managed && !self.codex {
                    use crate::runtime::forward;
                    let forwarded = forward::list(&self.session, self.mcp.as_deref(), &self.name, self.hub.stop_flag(), |note| {
                        self.hub.forwarded(&self.name, forward::Card::Notice(note));
                    });
                    list = mcp::append_tools(list, forwarded);
                }
                mcp::result(&mut b.out, id, &list)
            }
            "tools/call" => self.call(id, msg.params, jobs, b),
            "notifications/cancelled" => {
                if let Ok(c) = args::<Cancelled>(msg.params) {
                    let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((nr, pid)) = pending.as_ref()
                        && pid == c.request_id.get()
                    {
                        self.hub.cancel_wait(self.slot, *nr);
                    }
                    drop(pending);
                    // a person's MCP call: stopped, and not answered
                    let mut running = self.forwarding();
                    if let Some(at) = running.iter().position(|(id, _)| id == c.request_id.get()) {
                        running.remove(at).1.store(true, Ordering::SeqCst);
                    }
                }
            }
            _ if method.starts_with("notifications/") => {}
            _ => mcp::error(&mut b.out, id, mcp::METHOD_NOT_FOUND, "method not found"),
        }
    }

    fn call(self: &Arc<Self>, id: Option<&RawValue>, params: Option<&RawValue>, jobs: &mpsc::Sender<WaitJob>, b: &mut Bufs) {
        let id_str = id.map_or("null", RawValue::get);
        let call: Call = match args(params) {
            Ok(c) => c,
            Err(e) => {
                let _ = write!(b.scratch, "{e}");
                mcp::error(&mut b.out, id, mcp::INVALID_PARAMS, &b.scratch);
                b.scratch.clear();
                return;
            }
        };
        b.text.clear();
        // a person's MCP tool, as collab's server lists it to a Claude Code
        // member (none of collab's own tool names has `__`)
        if self.managed && !self.codex && call.name.contains("__") {
            return self.forward(id_str, call, b);
        }
        if call.name == "ask" && self.questions {
            return self.ask_async(id_str, call.arguments, b);
        }
        let ok = match self.tool(call, id_str, Some(jobs), None, b) {
            Ok(Some(ok)) => ok,
            Ok(None) => return, // `wait` answers from its own thread
            Err(e) => {
                // the error replaces what it read
                b.read = None;
                b.text.clear();
                b.text.push_str(&e);
                false
            }
        };
        if self.hub.restarting() {
            b.text.insert_str(0, RESTART_WAITS);
        }
        mcp::tool_text(&mut b.out, id_str, &b.text, !ok);
    }

    fn forwarding(&self) -> MutexGuard<'_, Vec<(String, Arc<AtomicBool>)>> {
        self.forwarding.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn cancel_forwarding(&self) {
        for (_, stop) in self.forwarding().drain(..) {
            stop.store(true, Ordering::SeqCst);
        }
    }

    /// Read MCP cancellation and connection close while the question waits
    /// for the hub. The answer to the user is not part of this request.
    fn ask_async(self: &Arc<Self>, id: &str, raw: Option<&RawValue>, b: &mut Bufs) {
        let conn = self.clone();
        let key = id.to_owned();
        let raw = raw.map(ToOwned::to_owned);
        let work = self.hub.question_call(&self.name);
        let stop = work.stop.clone();
        self.forwarding().push((key.clone(), stop.clone()));
        let spawned = thread::Builder::new().name("ask".into()).spawn(move || {
            let (mut text, ok) = match conn.hub.admit() {
                Some(_work) => conn.ask(raw.as_deref(), Some(&work.stop)).unwrap_or_else(|e| (e, false)),
                None => ("Collab is closing.".into(), false),
            };
            // A canceled JSON-RPC request no longer wants an answer. A
            // human /stop keeps the request so it can read what happened.
            {
                let mut running = conn.forwarding();
                let Some(at) = running.iter().position(|(_, flag)| Arc::ptr_eq(flag, &work.stop)) else { return };
                running.remove(at);
            }
            drop(work);
            if conn.hub.restarting() {
                text.insert_str(0, RESTART_WAITS);
            }
            let mut out = Vec::new();
            mcp::tool_text(&mut out, &key, &text, !ok);
            conn.write(&out);
        });
        if let Err(e) = spawned {
            self.forwarding().retain(|(_, flag)| !Arc::ptr_eq(flag, &stop));
            mcp::tool_text(&mut b.out, id, &format!("Cannot send the question: {e}"), true);
        }
    }

    fn ask(&self, raw: Option<&RawValue>, stop: Option<&AtomicBool>) -> Result<(String, bool), String> {
        if !self.questions {
            return Err(mcp::ASK_FALLBACK.into());
        }
        #[derive(Deserialize)]
        struct AskArgs {
            questions: Vec<crate::store::questions::Question>,
        }
        let a: AskArgs = args(raw).map_err(|e| format!("bad arguments for ask: {e}"))?;
        crate::store::questions::validate(&a.questions)?;
        use crate::runtime::hub::Ask;
        let outcome = self
            .hub
            .open_question(&self.name, &a.questions, || stop.is_some_and(|flag| flag.load(Ordering::Acquire)))
            .map_err(|e| format!("database error: {e}"))?;
        Ok(match outcome {
            Ask::Sent(id) => (format!("Question #{id} sent. The answer comes as a message. End your turn."), true),
            Ask::Pending(id) => (format!("Question #{id} is still open. End your turn. Its answer wakes you."), false),
            Ask::Stopped => ("Stopped. No question was sent.".into(), false),
        })
    }

    /// Call `id` of a person's MCP tool: sent by collab once, as the
    /// person allowed it (rules::hook asks collab of each). It runs on its
    /// own thread, so this connection reads on: a `notifications/cancelled`
    /// of it stops it, and its answer is then not written.
    fn forward(self: &Arc<Self>, id: &str, call: Call, b: &mut Bufs) {
        use crate::runtime::forward::Route;
        let now = std::time::Instant::now();
        let input: serde_json::Value = match args(call.arguments) {
            Ok(input) => input,
            Err(e) => {
                let _ = write!(b.text, "bad arguments for {}: {e}", call.name);
                return mcp::tool_text(&mut b.out, id, &b.text, true);
            }
        };
        let full = format!("{}{}", crate::mcp_tools::COLLAB, call.name);
        let stop = Arc::new(AtomicBool::new(false));
        let (tool_use, caller) = (call.meta.as_ref().and_then(|m| m.tool_use_id), call.meta.as_ref().map(CallMeta::caller));
        let route = match Route::begin(&self.session, &self.name, self.acp, tool_use, caller.as_ref(), &full, &input, stop.clone(), now) {
            Ok(route) => route,
            Err(why) => return mcp::tool_text(&mut b.out, id, why, true),
        };
        self.forwarding().push((id.to_owned(), stop.clone()));
        let (conn, key, own) = (self.clone(), id.to_owned(), stop.clone());
        let spawned = thread::Builder::new().name("mcp call".into()).spawn(move || {
            let work = conn.hub.admit();
            let (mut text, is_error, uncertain) = match &work {
                Some(_work) => route.run(&conn.hub, &conn.session, &conn.data, conn.mcp.as_deref(), &conn.name, &full, input, &own),
                None => ("Collab is closing.".into(), true, false),
            };
            // a client that reads no more holds no shutdown: the answer is
            // written outside admitted work, and only a written one is
            // marked delivered, within work admitted again
            drop(work);
            {
                let mut running = conn.forwarding();
                // gone: cancelled, so the member's program wants no answer
                let Some(at) = running.iter().position(|(_, s)| Arc::ptr_eq(s, &own)) else { return };
                running.remove(at);
            }
            if conn.hub.restarting() {
                text.insert_str(0, RESTART_WAITS);
            }
            let mut out = Vec::new();
            mcp::tool_text(&mut out, &key, &text, is_error);
            if conn.write(&out)
                && uncertain
                && let Some(_work) = conn.hub.admit()
            {
                route.delivered(&conn.session);
            }
        });
        if let Err(e) = spawned {
            self.forwarding().retain(|(_, s)| !Arc::ptr_eq(s, &stop));
            let _ = write!(b.text, "{} not run: collab cannot start it: {e}", call.name);
            mcp::tool_text(&mut b.out, id, &b.text, true);
        }
    }

    /// Runs one tool, its answer in `b.text`. Ok(Some(false)) is a refusal
    /// the member should read; Err is a malformed call.
    /// `jobs` takes a wait; none for a `Local` member, which collab runs.
    /// `stop`, a `Local` member's /stop, stops a fetch that `done` waits on.
    pub(super) fn tool(
        &self,
        call: Call,
        id: &str,
        jobs: Option<&mpsc::Sender<WaitJob>>,
        stop: Option<&AtomicBool>,
        b: &mut Bufs,
    ) -> Result<Option<bool>, String> {
        let bad = |e: serde_json::Error| format!("bad arguments for {}: {e}", call.name);
        let db = |e: stoolap::Error| format!("database error: {e}");
        match call.name {
            "read" => {
                let a: ReadArgs = args(call.arguments).map_err(bad)?;
                match a.before {
                    Some(before) => self.older(before, &mut b.text),
                    None => self.digest(&mut b.text, &mut b.read),
                }
                .map_err(db)?;
                Ok(Some(true))
            }
            "post" => {
                let a: PostArgs = args(call.arguments).map_err(bad)?;
                if !mcp::KINDS.contains(&&*a.kind) {
                    return Err(format!("kind must be one of {}", mcp::KINDS.join(", ")));
                }
                if a.body.trim().is_empty() {
                    return Err("body is empty".into());
                }
                if self.acp && a.kind == "plan" && crate::platform::paths::planning_file(&self.data, &self.name).is_file() {
                    if a.reply_to.is_some() {
                        return Err("Submit the plan without reply_to.".into());
                    }
                    b.text.push_str(&plan(&self.hub, &self.name, a.body.trim()).map_err(db)?);
                    return Ok(Some(true));
                }
                // a reply as the person's is: it names and quotes its post,
                // and wakes the post's author only (GitHub #1)
                let body = match a.reply_to {
                    Some(id) => {
                        let mut m = Vec::new();
                        self.session.messages_before(id + 1, 1, &mut m).map_err(db)?;
                        let Some(m) = m.pop().filter(|m| m.id == id) else {
                            return Err(format!("reply_to: there is no message #{id}"));
                        };
                        Cow::Owned(hub::reply(&m.author, id, &m.body, &self.name, a.body.trim()))
                    }
                    None => a.body,
                };
                let seen = self.seen();
                let Some(n) = self.hub.post_unless_behind(&self.name, &a.kind, &body, seen).map_err(db)? else {
                    // someone wrote since this member last read, to it or on
                    // what it posts about: show it first; it is marked read,
                    // so posting again goes through
                    b.text.push_str(
                        "Not posted: the group has new messages since your last read that bear on it \
                         (to you, answering the same message, or on the same task). They are below, \
                         now marked read: no read call is needed. Read them; then post again, changed or as it was, or not at all if they made it moot.\n\n",
                    );
                    self.news(&mut b.text, &mut b.read).map_err(db)?;
                    return Ok(Some(false));
                };
                let _ = write!(b.text, "posted #{n}");
                // what others wrote meanwhile, so the poster stays current;
                // when its last read was just before this post there is none
                if self.seen() >= n - 1 {
                    self.seen.fetch_max(n, Ordering::AcqRel);
                    self.hub.set_seen(self.slot, n);
                    return Ok(Some(true));
                }
                let at = b.text.len();
                b.text.push_str("\n\nNew in the group since your last read:\n");
                let head = b.text.len();
                self.news(&mut b.text, &mut b.read).map_err(db)?;
                if b.text.len() == head {
                    b.text.truncate(at);
                }
                Ok(Some(true))
            }
            "wait" => {
                let a: WaitArgs = args(call.arguments).map_err(bad)?;
                // collab runs this member: a wait would keep its turn going,
                // and every wake queued behind it
                let Some(jobs) = jobs.filter(|_| !self.managed) else {
                    b.text.push_str(MANAGED_WAIT);
                    return Ok(Some(false));
                };
                let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                if pending.is_some() {
                    return Err("a wait is already pending".into());
                }
                let nr = self.waits.fetch_add(1, Ordering::Relaxed) + 1;
                *pending = Some((nr, id.to_owned()));
                let secs = a.timeout_seconds.unwrap_or(600).clamp(1, 3600);
                let job = WaitJob { nr, id: id.to_owned(), timeout: Duration::from_secs(secs) };
                if jobs.send(job).is_err() {
                    *pending = None;
                    return Err("the connection is closing".into());
                }
                Ok(None)
            }
            "task" => {
                let a: TaskArgs = args(call.arguments).map_err(bad)?;
                let title = a.title.trim();
                if title.is_empty() {
                    return Err("title is empty".into());
                }
                // a subtask goes under a task still on the board, one level deep
                if let Some(p) = a.parent {
                    match self.hub.write(|s| s.task(p)).map_err(db)? {
                        Some((.., Some(pp))) => return Err(format!("task {p} is itself part of task {pp}: add this one under task {pp}")),
                        Some((status, ..)) if status == "open" || status == "claimed" || status == "review" => {}
                        Some((status, ..)) => return Err(format!("task {p} is {status}: a subtask goes under a task on the board")),
                        None => return Err(format!("there is no task {p}")),
                    }
                }
                let accept = accept_lines(&a.accept)?;
                // scheduled: off the board until then, held for this member
                // when it claims it
                let due = match a.at.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(s) => Some(
                        hub::parse_due(s, chrono::Local::now())
                            .ok_or_else(|| format!("at {s:?}: not a time to come: \"18:00\", \"2026-12-08 18:00\" or \"+30m\", \"+2h\", \"+1d\""))?,
                    ),
                    None => None,
                };
                let seen = self.seen();
                // the message it comes from, named in its title as the
                // group names one: "(from #N)", once when it names it already
                let title = match a.from {
                    Some(m) if m < 1 || m > seen => return Err(format!("message {m} is not one you have read")),
                    Some(m) if title.contains(&format!("(from #{m})")) => Cow::Borrowed(title),
                    Some(m) => Cow::Owned(format!("{title} (from #{m})")),
                    None => Cow::Borrowed(title),
                };
                // someone wrote since its last read, before its own notice
                let others = self.hub.said_since(&self.name, seen);
                // an open task from a non-writer wakes the writer with the
                // least in hand, unless its title names whom it is for
                let wake = match a.claim || due.is_some() || self.hub.addresses(&title) || self.hub.role(&self.name) == Some(Role::Writer) {
                    true => None,
                    false => taker(&self.hub, &self.name, true),
                };
                let due = due.map(|at| (at, a.claim.then_some(self.name.as_str())));
                let Some(n) = self.hub.add_task_due(&title, &self.name, a.parent, &accept, seen, due, wake.as_deref(), &mut b.scratch).map_err(db)? else {
                    b.text.push_str(
                        "Not added: the group has new messages since your last read that bear on it \
                         (to you, from the same message, or on the same task); someone may \
                         have taken this work already. They are below, now marked read: no read call \
                         is needed. Read them; then add the task again, or not \
                         at all if it is there.\n\n",
                    );
                    self.news(&mut b.text, &mut b.read).map_err(db)?;
                    return Ok(Some(false));
                };
                let _ = write!(b.text, "added task {n}");
                if let Some((at, _)) = due {
                    let _ = write!(b.text, ", scheduled for {}: collab wakes you then", hub::local_time(at));
                }
                // claimed as a claim call claims it, its answer after this one
                let done = if a.claim && due.is_none() {
                    b.text.push_str("; ");
                    let id_arg = RawValue::from_string(format!("{{\"id\":{n}}}")).map_err(bad)?;
                    self.tool(Call { name: "claim", arguments: Some(&id_arg), meta: None }, id, jobs, stop, b)?
                } else {
                    Some(true)
                };
                // what others wrote meanwhile, so it stays current
                if others {
                    let at = b.text.len();
                    b.text.push_str("\n\nNew in the group since your last read:\n");
                    let head = b.text.len();
                    self.news(&mut b.text, &mut b.read).map_err(db)?;
                    if b.text.len() == head {
                        b.text.truncate(at);
                    }
                }
                Ok(done)
            }
            "task_accept" => {
                let a: TaskAcceptArgs = args(call.arguments).map_err(bad)?;
                let accept = accept_lines(&a.accept)?.join("\n");
                let cancelled = || stop.is_some_and(|s| s.load(Ordering::Acquire));
                let _ = match self.hub.task_accept(a.id, &self.name, &accept, cancelled).map_err(db)? {
                    Ok(true) => write!(b.text, "Changed acceptance criteria for task {}.", a.id),
                    Ok(false) => write!(b.text, "Acceptance criteria for task {} are unchanged.", a.id),
                    Err(why) => return Err(why),
                };
                Ok(Some(true))
            }
            "claim" | "done" => {
                let a: IdArgs = args(call.arguments).map_err(bad)?;
                let claim = call.name == "claim";
                let note = a.note.as_deref().map(str::trim).filter(|n| !n.is_empty());
                if !claim && note.is_none() {
                    return Err("note is empty".into());
                }
                // a path in the member's worktree, or an absolute one
                let shot = a.shot.as_deref().map(str::trim).filter(|s| !claim && !s.is_empty());
                let shot = match shot {
                    Some(s) => {
                        let from = self.data.join("worktrees").join(&self.name).join(s);
                        if from.extension().is_none_or(|e| e != "png") || !from.is_file() {
                            return Err(format!("shot {s}: not a png file"));
                        }
                        Some((s, from))
                    }
                    None => None,
                };
                // what its accept asks for is missing: back before a copy, a
                // check or a review spends anything on it
                let accept = if claim { String::new() } else { self.hub.write(|s| s.accept(a.id)).map_err(db)? };
                let evidence = match done_evidence(&self.hub, a.id, &self.name, shot.is_some(), &accept).map_err(db)? {
                    Ok(evidence) => evidence,
                    Err(why) => {
                        let about = About::of(&self.name, Some(a.id), Some("done.refused"));
                        self.hub.notice_to("refused", &format!("@{}'s done of task {} was refused: {why}", self.name, a.id), None, about).map_err(db)?;
                        b.text.push_str(&why);
                        return Ok(Some(false));
                    }
                };
                let shot = match shot {
                    Some((s, from)) => {
                        // a copy, as the branch's file may change before the review
                        let dir = self.data.join("shots");
                        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                        let to = dir.join(format!("task-{}-{secs}.png", a.id));
                        std::fs::create_dir_all(&dir).and_then(|()| std::fs::copy(&from, &to)).map_err(|e| format!("shot {s}: {e}"))?;
                        Some(to)
                    }
                    None => None,
                };
                // a task is finished once its subtasks are: refused here
                // before a fetch or a check spends anything on it
                if !claim && let Some(why) = self.hub.write(|s| open_parts(s, a.id)).map_err(db)? {
                    b.text.push_str(&why);
                    return Ok(Some(false));
                }
                // a task that made no commit: its reviewer checks its result,
                // and its approval merges nothing
                let none = !claim && a.no_commit;
                if none && a.pr.is_some() {
                    b.text.push_str("a pull request is a commit: call done with pr or with no_commit, not both");
                    return Ok(Some(false));
                }
                // the work as a pull request: its head, fetched, in place of
                // the member's branch; a task done as one before is it again
                let pr = match (claim || none, a.pr) {
                    (true, _) => None,
                    (false, Some(n)) => Some(n),
                    (false, None) => self.hub.write(|s| s.pr(a.id)).map_err(db)?,
                };
                let branch = match pr {
                    Some(n) => {
                        let r = format!("refs/collab/pr/{n}");
                        let fetch = format!("PR #{n}: git fetch origin pull/{n}/head");
                        let ran = git_within(&self.root, &["fetch", "--quiet", "origin", &format!("+pull/{n}/head:{r}")], FETCH_TIME, stop);
                        if ran != Ran::Ok {
                            let _ = match ran {
                                Ran::Late => write!(b.text, "{fetch} took more than {} s and was stopped. Call done again.", FETCH_TIME.as_secs()),
                                Ran::Stopped => write!(b.text, "{fetch} was stopped by /stop. Call done again."),
                                Ran::Left(g) => write!(
                                    b.text,
                                    "{fetch} did not end, and collab could not stop all of it: process group {g} can still run. \
                                     Stop that group before you call done again."
                                ),
                                Ran::Ok | Ran::Failed => write!(b.text, "{fetch} failed"),
                            };
                            return Ok(Some(false));
                        }
                        r
                    }
                    None => format!("collab/{}", self.name),
                };
                // done again on a done task: the branch changed after its
                // approval, and the reviewer sees only what changed since
                let mut since = None;
                // and the git command that shows its reviewer that change
                let mut changed: Option<Vec<String>> = None;
                // the project's check and the task's own, run on what was done
                // with no commit, only the task's own: the project's has no change to check
                let check = if claim { None } else { Checks::new(&self.data, !none, accept.clone()) };
                // a rebase that changed none of the branch's own lines keeps
                // its approval once the check passes: no reviewer
                let mut carry = false;
                if !claim
                    && let Some((status, ..)) = self.hub.write(|s| s.task(a.id)).map_err(db)?
                    && status == "done"
                {
                    if none {
                        let _ = write!(b.text, "task {} is done: with no commit, nothing of it is left to merge", a.id);
                        return Ok(Some(false));
                    }
                    let commit = git(&self.root, &["rev-parse", "--verify", "--quiet", &branch]);
                    // a PR's approval is its task's, not the member's branch's
                    let approved = match pr {
                        Some(_) => self.hub.done_at(a.id),
                        None => self.hub.approved_at(&self.name),
                    };
                    if let (Some(approved), Some(commit)) = (approved, commit) {
                        if approved == commit || patch_id(&self.root, &approved).is_some_and(|p| Some(p) == patch_id(&self.root, &commit)) {
                            let next = pr.map_or("call ready".into(), |n| format!("PR #{n} merges on GitHub"));
                            let _ = write!(b.text, "task {} is done and {branch} has not changed since its approval: {next}", a.id);
                            return Ok(Some(false));
                        }
                        let base = main_at(&self.root);
                        // range-diff names a commit added on top, not its patch
                        let ahead = git(&self.root, &["merge-base", "--is-ancestor", &approved, &commit]).is_some();
                        since = Some(format!(
                            "approved at {}; only what changed since: git range-diff {base}..{} {base}..{}{}",
                            &approved[..approved.len().min(7)],
                            &approved[..approved.len().min(7)],
                            &commit[..commit.len().min(7)],
                            new_commits(&self.root, &base, &approved, &commit, &|| self.hub.is_stopping())
                        ));
                        changed = Some(match ahead {
                            true => vec!["diff".into(), format!("{approved}..{commit}")],
                            false => vec!["range-diff".into(), format!("{base}..{approved}"), format!("{base}..{commit}")],
                        });
                        carry = check.is_some() && own_lines(&self.root, &approved).is_some_and(|l| Some(l) == own_lines(&self.root, &commit));
                    }
                }
                // done again in review: a fix, for the same reviewer, who
                // reads what changed since
                let mut keep = None;
                // done before with no commit: no commit to read the change since
                let prev = if claim { None } else { self.hub.done_at(a.id) };
                let was_none = !claim && prev.is_none() && self.hub.write(|s| s.no_commit(a.id)).map_err(db)?;
                if prev.is_some() || was_none {
                    let mut held = Vec::new();
                    self.hub.write(|s| s.held(&mut held)).map_err(db)?;
                    if let Some(h) = held.into_iter().find(|h| h.id == a.id && h.review && h.owner == self.name) {
                        match (&prev, none) {
                            (None, true) => since = Some("done before with no commit, and again with none".into()),
                            (Some(p), true) => since = Some(format!("done before at {}; now with no commit", &p[..p.len().min(7)])),
                            (None, false) => since = Some("done before with no commit; it has a commit now".into()),
                            (Some(prev), false) => {
                                let commit = git(&self.root, &["rev-parse", "--verify", "--quiet", &branch]).unwrap_or_default();
                                let (p, c) = (&prev[..prev.len().min(7)], &commit[..commit.len().min(7)]);
                                if commit == *prev
                                    && (self.hub.checking(a.id)
                                        || self.hub.write(|s| check_allows_review(s, &self.data, a.id, Some(prev), false)).map_err(db)?)
                                {
                                    let _ = write!(b.text, "task {} is in review at {p} and {branch} has not changed since: its review goes on", a.id);
                                    return Ok(Some(false));
                                }
                                since = Some(format!("done before at {p}; what changed since: git diff {p}..{c}"));
                                changed = Some(vec!["diff".into(), format!("{prev}..{commit}")]);
                            }
                        }
                        keep = h.reviewer;
                    }
                }
                // done again after a send-back: who sent it back reviews the
                // fix, and reads only what changed since; the whole change
                // again was 22k tokens of a reviewer's context
                if !claim
                    && keep.is_none()
                    && changed.is_none()
                    && (prev.is_some() || was_none)
                    && let Some(back) = self.hub.write(|s| s.sent_back_by(a.id)).map_err(db)?
                    && back.by != self.name
                {
                    // a member no more in the group: another reviews the
                    // whole change, told where the findings are
                    let here = self.hub.members().contains(&back.by);
                    let by = if here { String::new() } else { format!(" by @{}: read #{} for the findings", back.by, back.msg) };
                    // the commit it sent back, not a failed check's since
                    let prev = back.sha.or(prev);
                    let commit = git(&self.root, &["rev-parse", "--verify", "--quiet", &branch]);
                    let read = match (&prev, commit) {
                        // with no commit before or now, there is no change since to read
                        _ if none => {
                            since = Some(format!("sent back{by}; it made no commit"));
                            None
                        }
                        (None, _) => {
                            since = Some(format!("sent back{by} when it made no commit; it has a commit now"));
                            None
                        }
                        (Some(_), None) => None,
                        (Some(prev), Some(commit)) => {
                            let (p, c) = (&prev[..prev.len().min(7)], &commit[..commit.len().min(7)]);
                            // a rebase since: range-diff, as after an approval; the
                            // same commit, an answer to the findings: no code to read
                            Some(match git(&self.root, &["merge-base", "--is-ancestor", prev, &commit]) {
                                _ if commit == *prev => {
                                    since = Some(format!("sent back at {p}{by}; its code has not changed since"));
                                    vec!["diff".into(), format!("{prev}..{commit}")]
                                }
                                Some(_) => {
                                    since = Some(format!("sent back at {p}{by}; what changed since: git diff {p}..{c}"));
                                    vec!["diff".into(), format!("{prev}..{commit}")]
                                }
                                None => {
                                    let base = main_at(&self.root);
                                    let new = new_commits(&self.root, &base, prev, &commit, &|| self.hub.is_stopping());
                                    since = Some(format!("sent back at {p}{by}; what changed since: git range-diff {base}..{p} {base}..{c}{new}"));
                                    vec!["range-diff".into(), format!("{base}..{prev}"), format!("{base}..{commit}")]
                                }
                            })
                        }
                    };
                    if here {
                        (changed, keep) = (read, Some(back.by));
                    }
                }
                b.scratch.clear();
                let title = &mut b.scratch;
                let mut reviewer = None;
                // taken before the writer lock, which members() takes too
                let crew = (!claim).then(|| Crew::of(&self.hub));
                // no member to review it: the person does, if collab runs
                // the group for one; a check's pass alone approves nothing
                // then
                let person = self.hub.person();
                // Fix the commit before accepting the done. A check on a
                // no-commit delivery runs on the main checkout's commit.
                let head = if claim || none { None } else { git(&self.root, &["rev-parse", "--verify", "--quiet", &branch]) };
                let check_at = if none && check.is_some() { git(&self.root, &["rev-parse", "--verify", "--quiet", "HEAD"]) } else { head.clone() };
                let record = match (&check, &check_at) {
                    (Some(cmd), Some(c)) => Some((c.as_str(), cmd.record(carry)?)),
                    (Some(_), None) => {
                        b.text.push_str(if none {
                            "This task has check commands, but the main checkout has no commit to check. Make the first commit, then call done again."
                        } else {
                            "This task has check commands, but its branch has no commit to check. Commit your changes, then call done again."
                        });
                        return Ok(Some(false));
                    }
                    _ => None,
                };
                let check_result = if claim {
                    None
                } else {
                    let Some(guard) = self.hub.lock_check_result(|| stop.is_some_and(|s| s.load(Ordering::Acquire))) else {
                        b.text.push_str("Done was stopped before it was accepted. Call done again.");
                        return Ok(Some(false));
                    };
                    Some(guard)
                };
                #[cfg(test)]
                BEFORE_DONE_WRITE.with(|f| f.borrow().as_ref().map(|f| f()));
                let mut delivery = None;
                let refused = self
                    .hub
                    .write(|s| -> stoolap::Result<_> {
                        if claim {
                            return s.claim(a.id, &self.name, title).map(Ok);
                        }
                        if s.accept(a.id)? != accept {
                            return Ok(Err("Acceptance criteria changed during `done`. Read the new criteria and call `done` again.".to_owned()));
                        }
                        // read again in the write that finishes it, so a
                        // subtask added since is not left on the board
                        if let Some(why) = open_parts(s, a.id)? {
                            return Ok(Err(why));
                        }
                        if keep.is_some() {
                            reviewer.clone_from(&keep);
                        } else if !carry && let Some(crew) = &crew {
                            reviewer = pick_reviewer(s, crew, Role::Reviewer, &self.name, "")?.or(person);
                        }
                        let refused = s.done_delivery(
                            a.id,
                            &self.name,
                            note,
                            reviewer.as_deref(),
                            none,
                            head.as_deref(),
                            Some(record.as_ref().map(|(sha, commands)| (*sha, commands.as_str()))),
                            pr,
                            title,
                        )?;
                        if refused.is_none() && record.is_some() {
                            delivery = s.delivery(a.id)?.map(|(number, _)| number);
                        }
                        Ok(Ok(refused))
                    })
                    .map_err(db)??;
                #[cfg(test)]
                if !claim && refused.is_none() && CUT_AFTER_DONE_WRITE.with(|cut| cut.replace(false)) {
                    return Err("Test cut after the task write".into());
                }
                let pending = if !claim && refused.is_none() {
                    match (check_at, check) {
                        (Some(c), Some(cmd)) => Some((PendingCheck::new(self.hub.clone(), a.id, c, self.name.clone(), delivery), cmd)),
                        _ => {
                            self.hub.forget_check(a.id);
                            None
                        }
                    }
                } else {
                    None
                };
                // kept with the review's opening, read by its approval,
                // which waits on check_result
                if !claim
                    && refused.is_none()
                    && let Some(c) = &head
                {
                    self.hub.kept_done_at(a.id, c);
                }
                drop(check_result);
                match refused {
                    None => {
                        // the title was in the task and claim notices; done gives the note
                        let title = std::mem::take(&mut b.scratch);
                        let verb = if claim { "claimed" } else { "finished" };
                        let _ = write!(b.scratch, "@{} {verb} task {}", self.name, a.id);
                        if claim {
                            let _ = write!(b.scratch, ": {title}");
                        }
                        // the commit, said by collab: a note need not name it, nor name it wrong
                        if let Some(c) = &head {
                            let _ = write!(b.scratch, " at {}", &c[..c.len().min(7)]);
                        }
                        if let Some(n) = pr {
                            let _ = write!(b.scratch, " as PR #{n}");
                        }
                        if let Some(n) = note {
                            let _ = write!(b.scratch, " ({n})");
                        }
                        // with a check, its pass wakes the reviewer, once
                        let checked = pending.is_some() && !carry;
                        let step = match (claim, checked || carry, &reviewer) {
                            (true, ..) => None,
                            (false, true, _) => Some("done.check"),
                            (false, false, Some(_)) => Some("done.review"),
                            (false, false, None) => Some("done.alone"),
                        };
                        let about = About { sha: head.clone(), whom: reviewer.clone(), ..About::of(&self.name, Some(a.id), step) };
                        if claim {
                            self.hub.notice_to(call.name, &b.scratch, None, about).map_err(db)?;
                        } else {
                            if let Some(r) = &reviewer {
                                if checked {
                                    let _ = write!(b.scratch, "; @{r} reviews it once its check passes");
                                } else {
                                    let _ = write!(b.scratch, "; {}", reviews(&self.hub, r, a.id));
                                }
                                if let Some(s) = &since {
                                    let _ = write!(b.scratch, " (it was {s})");
                                }
                                if none {
                                    b.scratch.push_str("\nThis task made no commit: check its result, not a diff.");
                                    // the branch's other work is its own tasks'
                                    let ahead = git(&self.root, &["log", "--format=%h", &format!("HEAD..{branch}")]).unwrap_or_default();
                                    let ahead: Vec<&str> = ahead.split_whitespace().collect();
                                    if !ahead.is_empty() {
                                        let _ = write!(
                                            b.scratch,
                                            "\n{branch} has {} commit(s) not merged ({}): its owner says they are not this task's. Send it back if one is.",
                                            ahead.len(),
                                            ahead.join(" ")
                                        );
                                    }
                                }
                                // what the reviewer checks it against
                                for c in accept.lines() {
                                    let _ = write!(b.scratch, "\n- accept: {c}");
                                }
                                parts_review(&self.hub, &self.root, a.id, &mut b.scratch).map_err(db)?;
                            }
                            if carry {
                                b.scratch.push_str(CARRY_END);
                            } else if checked && reviewer.is_none() {
                                b.scratch.push_str(CHECK_END);
                            }
                            if let Some(to) = &shot {
                                let _ = write!(b.scratch, "\nshot: {}", to.display());
                            }
                            evidence.write_sources(&mut b.scratch);
                            let wake = if checked { None } else { reviewer.as_deref() };
                            self.hub.notice_to("done", &b.scratch, wake, about).map_err(db)?;
                        }
                        // alone, a finished task is approved as it is, or
                        // once its check passes
                        if let Some(c) = head {
                            // what its reviewer's read carries once it is woken:
                            // now, or when the check passes
                            if let Some(r) = &reviewer {
                                let args = changed.unwrap_or_else(|| vec!["diff".into(), format!("{}...{c}", main_at(&self.root))]);
                                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                                if let Some(diff) = change(&self.root, &args) {
                                    self.hub.set_change(a.id, r, diff, format!("git {}", args.join(" ")), !checked);
                                }
                            }
                            if pr.is_none() && reviewer.is_none() && !carry && pending.is_none() {
                                self.hub.set_approved(&self.name, &c).map_err(db)?;
                            }
                        } else if none {
                            // done_as kept it with no done commit, as its review opened
                            self.hub.forget_done_at(a.id);
                            // an earlier done's diff is not this one's
                            self.hub.forget_change(a.id);
                        }
                        if let Some((pending, cmd)) = pending {
                            pending.start(self.root.clone(), self.data.clone(), cmd, reviewer.clone(), carry);
                        }
                        // with no reviewer it is done now: it left the board
                        if !claim && reviewer.is_none() {
                            parts_finished(&self.hub, &self.root, a.id).map_err(db)?;
                        }
                        let _ = write!(b.text, "{verb} task {}", a.id);
                        // its directory for files it can make again, made now
                        if claim
                            && let Ok(root) = crate::platform::scratch::root(&self.data)
                            && let Ok(dir) = crate::platform::scratch::task_dir(&root, &self.name, a.id)
                        {
                            let _ = write!(b.text, "\nscratch: {}", dir.display());
                        }
                        // what the one who held it before left
                        let handoff = if claim { self.hub.write(|s| s.handoff(a.id)).map_err(db)? } else { String::new() };
                        if !handoff.is_empty() {
                            let _ = write!(b.text, "\n{handoff}");
                        }
                        if let Some(r) = &reviewer {
                            let _ = write!(b.text, "; @{r} reviews it, you hear back when it is done");
                        }
                        let mut held = Vec::new();
                        self.hub.write(|s| s.held(&mut held)).map_err(db)?;
                        overlap(&self.root, &self.name, &self.hub.members(), &held, &mut b.text);
                        Ok(Some(true))
                    }
                    Some(Refusal::NoSuchTask) => {
                        let _ = write!(b.text, "there is no task {}", a.id);
                        Ok(Some(false))
                    }
                    Some(Refusal::Held { status, owner, why }) => {
                        let _ = write!(b.text, "task {} is {status}", a.id);
                        if let Some(o) = owner {
                            let _ = write!(b.text, " by @{o}");
                        }
                        if let Some(w) = why {
                            let _ = write!(b.text, ": {w}");
                        }
                        Ok(Some(false))
                    }
                }
            }
            "drop" => {
                let a: IdArgs = args(call.arguments).map_err(bad)?;
                let Some(reason) = a.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) else {
                    return Err("note is empty: say why".into());
                };
                b.scratch.clear();
                let title = &mut b.scratch;
                // reopened, the note is a handoff: what was tried, what is next
                // with where its work so far is, which a note may forget
                let refused = match a.reopen {
                    true => {
                        let handoff = format!("@{0} gave it back; its work so far is on collab/{0} unless merged:\n{reason}", self.name);
                        self.hub.write(|s| s.hand_off(a.id, &self.name, &handoff, title))
                    }
                    false => self.hub.write(|s| s.drop_task(a.id, &self.name, reason, title)),
                };
                match refused.map_err(db)? {
                    None => {
                        self.hub.forget_change(a.id);
                        let title = std::mem::take(&mut b.scratch);
                        let verb = if a.reopen { "gave back" } else { "dropped" };
                        let _ = write!(b.scratch, "@{} {verb} task {} ({title}): {reason}", self.name, a.id);
                        let to = if a.reopen { back_taker(&self.hub, &self.name, &mut b.scratch) } else { None };
                        let about = About { whom: to.clone(), ..About::of(&self.name, Some(a.id), Some(if a.reopen { "drop.give" } else { "drop.drop" })) };
                        self.hub.notice_to("drop", &b.scratch, to.as_deref(), about).map_err(db)?;
                        if !a.reopen {
                            parts_finished(&self.hub, &self.root, a.id).map_err(db)?;
                        }
                        let _ = write!(b.text, "{verb} task {}", a.id);
                        Ok(Some(true))
                    }
                    Some(Refusal::NoSuchTask) => {
                        let _ = write!(b.text, "there is no task {}", a.id);
                        Ok(Some(false))
                    }
                    Some(Refusal::Held { status, owner, .. }) => {
                        let _ = write!(b.text, "task {} is {status}", a.id);
                        if let Some(o) = owner {
                            let _ = write!(b.text, " by @{o}");
                        }
                        b.text.push_str(": only its owner drops a claimed task, only its author an open one");
                        Ok(Some(false))
                    }
                }
            }
            "review" => {
                let a: ReviewArgs = args(call.arguments).map_err(bad)?;
                let note = a.note.trim();
                if note.is_empty() {
                    return Err("note is empty".into());
                }
                let findings: Vec<&str> = a.findings.iter().map(|f| trim_criterion(f)).filter(|f| !f.is_empty()).collect();
                let nits: Vec<&str> = a.nits.iter().map(|f| f.trim()).filter(|f| !f.is_empty()).collect();
                let checked: Vec<&str> = a.checked.iter().map(|f| f.trim()).filter(|f| !f.is_empty()).collect();
                // a finding is what must change before a merge, a nit what
                // could be better: only findings cost the owner a round
                if !a.approve && findings.is_empty() {
                    return Err(
                        "a send-back needs a finding: what must change before it merges. A remark it can merge without is a nit: approve it with nits".into()
                    );
                }
                if a.approve && !findings.is_empty() {
                    return Err("findings must change before a merge: send it back with them, or give them as nits if it can merge as it is".into());
                }
                if a.plan {
                    return review_plan(&self.hub, &self.name, a.id, a.approve, a.user, note, &findings, &nits, stop, &mut b.text).map_err(db).map(Some);
                }
                review(&self.hub, &self.root, &self.data, &self.name, a.id, a.approve, note, &findings, &checked, &nits, stop, &mut b.text)
                    .map_err(db)
                    .map(Some)
            }
            "ready" => self.ready(&mut b.text, &mut b.scratch).map_err(db).map(Some),
            // a measurement kept with its task and its commit, said with the
            // first of its name, so a review sees what changed (poll 11)
            "metric" => {
                let a: MetricArgs = args(call.arguments).map_err(bad)?;
                let name = a.name.trim();
                if name.is_empty() || name.contains('\n') {
                    return Err("name is empty or more than one line".into());
                }
                if !a.value.is_finite() {
                    return Err("value is not a number".into());
                }
                let unit = a.unit.as_deref().map(str::trim).filter(|u| !u.is_empty());
                let note = a.note.as_deref().map(str::trim).filter(|n| !n.is_empty());
                if self.hub.write(|s| s.task(a.task)).map_err(db)?.is_none() {
                    let _ = write!(b.text, "there is no task {}", a.task);
                    return Ok(Some(false));
                }
                let sha = a.sha.as_deref().map(str::trim).filter(|s| !s.is_empty());
                // none: the work's commit as now, a PR task's its fetched head
                let at = match (sha, self.hub.write(|s| s.pr(a.task)).map_err(db)?) {
                    (Some(s), _) => format!("{s}^{{commit}}"),
                    (None, Some(n)) => format!("refs/collab/pr/{n}"),
                    (None, None) => format!("collab/{}", self.name),
                };
                let head = git(&self.root, &["rev-parse", "--verify", "--quiet", "--short=7", &at]);
                if head.is_none()
                    && let Some(s) = sha
                {
                    let _ = write!(b.text, "sha {s}: no such commit in the repository");
                    return Ok(Some(false));
                }
                let (first, n) = self.hub.add_metric(a.task, &self.name, name, a.value, unit, head.as_deref(), note).map_err(db)?;
                let unit = unit.map_or(String::new(), |u| format!(" {u}"));
                let mut said = format!("{name} {}{unit}", a.value);
                if n > 1 {
                    let _ = write!(said, " (first {first}{unit}, {n} measured)");
                }
                b.scratch.clear();
                let _ = write!(b.scratch, "@{} measured task {}", self.name, a.task);
                if let Some(h) = &head {
                    let _ = write!(b.scratch, " at {h}");
                }
                let _ = write!(b.scratch, ": {said}");
                if let Some(n) = note {
                    let _ = write!(b.scratch, ": {n}");
                }
                let about = About { sha: head, ..About::of(&self.name, Some(a.task), None) };
                self.hub.notice_to("metric", &b.scratch, None, about).map_err(db)?;
                let _ = write!(b.text, "measured task {}: {said}", a.task);
                Ok(Some(true))
            }
            // the members name the session by its work, the user's /rename
            // name before it
            "title" => {
                let a: TitleArgs = args(call.arguments).map_err(bad)?;
                let title = a.title.trim();
                if title.is_empty() || title.contains('\n') {
                    return Err("title is empty or more than one line".into());
                }
                if let Some(name) = std::fs::read_to_string(self.data.join(crate::platform::paths::NAME_FILE)).ok().filter(|n| !n.trim().is_empty()) {
                    let _ = write!(b.text, "the user named this session \"{}\" with /rename: it keeps that name", name.trim());
                    return Ok(Some(false));
                }
                std::fs::write(self.data.join(crate::platform::paths::TITLE_FILE), title).map_err(|e| e.to_string())?;
                let _ = write!(b.text, "the session is named \"{title}\"");
                Ok(Some(true))
            }
            // The marker keeps plan mode across a restart before the plan
            // is posted. The next turn starts in plan mode.
            "plan_mode" if self.codex || self.acp => {
                let file = crate::platform::paths::planning_file(&self.data, &self.name);
                // in plan mode already (a plan sent back): no next turn
                // comes, so this one writes the plan
                if file.exists() {
                    b.text.push_str("You are in plan mode already. Write the plan now.");
                    return Ok(Some(true));
                }
                if let Err(e) = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, "")) {
                    let _ = write!(b.text, "plan_mode refused: collab cannot keep the plan mode: {e}");
                    return Ok(Some(false));
                }
                b.text.push_str("collab starts your next turn in plan mode: end this turn now");
                Ok(Some(true))
            }
            // a Codex member's turn checks its permission before the call
            // (permit::decide); a Claude member's call runs only as collab
            // allowed it, once, with the input the person saw
            // (rules::hook asks collab of each)
            "move_lines" => {
                let input: serde_json::Value = args(call.arguments).map_err(bad)?;
                let raw = call.arguments.map_or("{}", RawValue::get);
                let tree = self.data.join("worktrees").join(&self.name);
                let said = if !self.managed {
                    Err("Move Lines works only for a member collab runs, in its main turn.".to_owned())
                } else if self.codex {
                    let never = AtomicBool::new(false);
                    crate::runtime::move_lines::call(&self.data, &self.name, raw, stop.unwrap_or(&never))
                } else if let Some(why) = crate::rules::refusal(&self.data, Some(&self.name), "mcp__collab__move_lines", &input, &tree, false, false) {
                    Err(why)
                } else {
                    let id = call.meta.and_then(|m| m.tool_use_id).unwrap_or_default();
                    crate::runtime::move_lines::call_allowed(&self.session, &self.data, &self.name, id, &input, raw)
                };
                match said {
                    Ok(said) => b.text.push_str(&said),
                    Err(why) => {
                        let _ = write!(b.text, "move_lines refused: {why}");
                        return Ok(Some(false));
                    }
                }
                Ok(Some(true))
            }
            "query" => {
                let a: QueryArgs = args(call.arguments).map_err(bad)?;
                match self.session.query(&a.sql, READ_BYTES, &mut b.text) {
                    Ok(()) => Ok(Some(true)),
                    Err(e) => {
                        b.text.clear();
                        b.text.push_str(&e);
                        Ok(Some(false))
                    }
                }
            }
            "ask" => {
                let (text, ok) = self.ask(call.arguments, stop)?;
                b.text.push_str(&text);
                Ok(Some(ok))
            }
            "poll" => {
                let a: PollArgs = args(call.arguments).map_err(bad)?;
                if let Some(id) = a.close {
                    return self.hub.close_poll(id, &self.name, false, &mut b.text).map_err(db).map(Some);
                }
                let question = a.question.trim();
                // None of these is added anyway: two others at least
                let options: Vec<&str> =
                    a.options.iter().map(|o| o.trim()).filter(|o| !o.is_empty() && !o.eq_ignore_ascii_case(crate::runtime::hub::NONE)).collect();
                if question.is_empty() || options.len() < 2 || options.iter().any(|o| o.contains('\n')) {
                    return Err("a poll needs a question and at least two options, each on one line".into());
                }
                let seen = self.seen();
                let Some(n) = self.hub.open_poll(&self.name, question, &options, seen, &mut b.scratch).map_err(db)? else {
                    b.text.push_str("Not opened: the group has new messages since your last read. They are below, now marked read: no read call is needed. Read them; then open it again, or not at all.\n\n");
                    self.news(&mut b.text, &mut b.read).map_err(db)?;
                    return Ok(Some(false));
                };
                let _ = write!(b.text, "opened poll {n}; everyone is woken to vote. Vote yourself with vote({n}, option, reason).");
                Ok(Some(true))
            }
            "vote" => {
                let a: VoteArgs = args(call.arguments).map_err(bad)?;
                let reason = a.reason.trim();
                if reason.is_empty() {
                    return Err("reason is empty: say why, in one line".into());
                }
                self.hub.vote(a.id, &self.name, &a.option, reason, &mut b.text).map_err(db).map(Some)
            }
            "restart" => {
                let a: RestartArgs = args(call.arguments).map_err(bad)?;
                let reason = a.reason.trim();
                if reason.is_empty() {
                    return Err("reason is empty: say why".into());
                }
                b.scratch.clear();
                let _ = write!(b.scratch, "@{} asks collab to restart: {reason}", self.name);
                let about = About::of(&self.name, None, Some("restart.ask"));
                self.hub.notice_to("restart", &b.scratch, None, about).map_err(db)?;
                b.text.push_str(
                    "collab builds itself, then restarts once every member's turn has ended (yours too): end your turn. \
                     You go on in the same conversation; a failed build comes back to you instead.",
                );
                Ok(Some(true))
            }
            other => Err(format!("unknown tool {other}")),
        }
    }

    fn ready(&self, out: &mut String, notice: &mut String) -> stoolap::Result<bool> {
        Conn::ready_for(&self.hub, &self.root, &self.name, out, notice)
    }

    /// Marks member `name`'s branch ready to merge at its current commit,
    /// once it fast-forwards the main checkout's branch. Returns false, with
    /// the reason in `out`, when it does not.
    pub(super) fn ready_for(hub: &Hub, root: &Path, name: &str, out: &mut String, notice: &mut String) -> stoolap::Result<bool> {
        let git = |args: &[&str]| git(root, args);
        let branch = format!("collab/{name}");
        let Some(commit) = git(&["rev-parse", "--verify", "--quiet", &branch]) else {
            let _ = write!(out, "there is no branch {branch}");
            return Ok(false);
        };
        let Some(base) = git(&["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| b != "HEAD") else {
            out.push_str("the main checkout is not on a branch");
            return Ok(false);
        };
        if git(&["merge-base", "--is-ancestor", "HEAD", &commit]).is_none() {
            let _ = write!(out, "{branch} does not fast-forward {base}: rebase it on {base}, resolve the conflicts, then call ready again");
            return Ok(false);
        }
        // a member alone, or a carried approval, is approved by its check's pass
        if let Some(id) = hub.checking_commit(&commit) {
            let _ = write!(out, "task {id}'s check still runs: ready once it passes");
            return Ok(false);
        }
        if let Some(id) = hub.write(|s| s.pending_branch_check(name, &commit))? {
            let _ = write!(out, "Task {id}'s check has not passed for this delivery. Call done again to run it.");
            return Ok(false);
        }
        let Some(approved) = hub.approved_at(name) else {
            let _ = write!(out, "nothing on {branch} is approved: ");
            // a PR's approval is no branch's: it merges on GitHub
            match hub.write(|s| s.last_pr(name))? {
                Some((id, pr)) => {
                    let _ = write!(out, "task {id} is PR #{pr}, which merges on GitHub, not with ready");
                }
                None => out.push_str("call done so another member reviews it, then ready"),
            }
            return Ok(false);
        };
        // work committed after the approved commit stays on the branch, and
        // that commit goes alone
        let after = git(&["rev-list", "--count", &format!("{approved}..{commit}")]).filter(|n| n != "0");
        let partial = after.is_some()
            && git(&["merge-base", "--is-ancestor", &approved, &commit]).is_some()
            && git(&["merge-base", "--is-ancestor", "HEAD", &approved]).is_some()
            && git(&["merge-base", "--is-ancestor", &approved, "HEAD"]).is_none();
        let commit = if partial { approved.clone() } else { commit };
        // a branch is merged as soon as it is marked: only what a review
        // approved goes, as it was or rebased, and none of its tasks waits
        // on a review or was sent back (held again after a done); one done
        // after the approved commit is left on the branch with it
        let mut held = Vec::new();
        hub.write(|s| s.held(&mut held))?;
        // one done with no commit has nothing on the branch
        for h in held.iter().filter(|h| h.owner == name && !h.no_commit) {
            let at = hub.done_at(h.id);
            if partial && at.as_deref().is_some_and(|c| git(&["merge-base", "--is-ancestor", c, &approved]).is_none()) {
                continue;
            }
            if h.review {
                let _ = write!(out, "task {} is still in review: ready once it is approved", h.id);
                return Ok(false);
            }
            if at.is_some() {
                let _ = write!(out, "task {} was sent back: fix it and call done again, then ready", h.id);
                return Ok(false);
            }
        }
        if approved != commit {
            let change = |c: &str| patch_id(root, c);
            if change(&approved).is_none() || change(&approved) != change(&commit) {
                let _ = write!(
                    out,
                    "{branch} changed after its approved commit {}: call done on the same task so it is reviewed again, then ready",
                    &approved[..approved.len().min(7)]
                );
                return Ok(false);
            }
        }
        let count = git(&["rev-list", "--count", &format!("HEAD..{commit}")]).unwrap_or_default();
        if count == "0" {
            let _ = write!(out, "{branch} has nothing new for {base}");
            return Ok(false);
        }
        let head = git(&["log", "-1", "--format=%h %s", &commit]).unwrap_or_default();
        Conn::mark_ready(hub, name, &commit, &base, &count, &head, notice)?;
        let _ = write!(
            out,
            "marked {branch} ready at {}; collab merges that commit into {base} now. Commit again and you call ready again.",
            &commit[..commit.len().min(7)]
        );
        if let Some(n) = after.filter(|_| partial) {
            let _ = write!(out, " The {n} commit(s) after it were not approved yet and stay on {branch}.");
        }
        Ok(true)
    }

    pub(super) fn mark_ready(hub: &Hub, name: &str, commit: &str, base: &str, count: &str, head: &str, notice: &mut String) -> stoolap::Result<()> {
        hub.set_ready(name, commit);
        notice.clear();
        let _ = write!(notice, "@{name} marked collab/{name} ready to merge into {base}: {count} commit(s), at {head}");
        hub.notice_to("ready", notice, None, About { sha: Some(commit.to_owned()), ..About::of(name, None, None) })?;
        Ok(())
    }

    /// Writes what is new for this member to `out`, its read in `read`.
    pub(super) fn digest(&self, out: &mut String, read: &mut Option<hub::ReadMark>) -> stoolap::Result<()> {
        let mut news = String::new();
        self.news(&mut news, read)?;
        let changes = digest(&self.hub, self.slot, self.codex, &news, out)?;
        // with no message in it too: a reply not written gives the board
        // and the changes back
        let mark = read.take().unwrap_or_else(|| self.hub.mark_own_read(self.slot, i64::MIN));
        *read = Some(mark.carrying(changes));
        Ok(())
    }

    /// Appends the others' messages since this member's last read. `read`
    /// gets their read mark: they are read once the reply is written. When
    /// they are too many to read whole, it is a catch-up.
    fn news(&self, out: &mut String, read: &mut Option<hub::ReadMark>) -> stoolap::Result<()> {
        let since = self.seen();
        let last = news(&self.session, &self.name, &self.hub.members(), since, out)?;
        if last > since {
            *read = Some(self.hub.mark_own_read(self.slot, last));
        }
        Ok(())
    }

    /// The last message this member has read: its own reads, and what its
    /// wakes its program wrote read for it (`read_for`).
    pub(super) fn seen(&self) -> i64 {
        let woke = self.hub.kept_at(self.slot);
        self.seen.fetch_max(woke, Ordering::AcqRel).max(woke)
    }
}

#[derive(Deserialize)]
pub(super) struct Call<'a> {
    #[serde(borrow)]
    pub(super) name: &'a str,
    #[serde(borrow, default)]
    pub(super) arguments: Option<&'a RawValue>,
    /// What Claude Code says of the call: its `tool_use_id`.
    #[serde(borrow, default, rename = "_meta")]
    pub(super) meta: Option<CallMeta<'a>>,
}

#[derive(Deserialize)]
pub(super) struct CallMeta<'a> {
    #[serde(borrow, default, rename = "claudecode/toolUseId")]
    tool_use_id: Option<&'a str>,
    #[serde(borrow, default, rename = "antigravity.google/conversation_id")]
    conversation: Option<&'a str>,
    #[serde(borrow, default, rename = "antigravity.google/root_conversation_id")]
    root: Option<&'a str>,
    #[serde(borrow, default, rename = "antigravity.google/parent_conversation_id")]
    parent: Option<&'a RawValue>,
}

impl CallMeta<'_> {
    fn caller(&self) -> crate::runtime::forward::Caller<'_> {
        crate::runtime::forward::Caller { conversation: self.conversation, root: self.root, parent: self.parent }
    }
}

#[test]
fn only_a_verified_main_acp_session_can_open_a_card() {
    // The provider fields are from captured 1.5.30 new, loaded and child calls.
    let main = r#"{"name":"test__echo","arguments":{"_meta":{"antigravity.google/conversation_id":"injected"}},"_meta":{"antigravity.google/conversation_id":"main","antigravity.google/root_conversation_id":"main","progressToken":"fixture:4"}}"#;
    let child = r#"{"name":"test__echo","_meta":{"antigravity.google/conversation_id":"child","antigravity.google/parent_conversation_id":"main","antigravity.google/root_conversation_id":"main"}}"#;
    let conflicting = r#"{"name":"test__echo","_meta":{"antigravity.google/conversation_id":"main","antigravity.google/root_conversation_id":"other"}}"#;
    let only_arguments =
        r#"{"name":"test__echo","arguments":{"_meta":{"antigravity.google/conversation_id":"main","antigravity.google/root_conversation_id":"main"}}}"#;
    let verify = |json: &str, saved| {
        let call = serde_json::from_str::<Call<'_>>(json).unwrap();
        crate::runtime::forward::acp_caller(call.meta.as_ref().map(CallMeta::caller).as_ref(), saved)
    };
    assert_eq!(verify(main, Some("main")), Ok(()));
    assert_eq!(verify(child, Some("main")), Err("A subagent cannot call a personal MCP tool."));
    for case in [verify(main, None), verify(main, Some("old")), verify(conflicting, Some("main")), verify(only_arguments, Some("main"))] {
        assert!(case.unwrap_err().contains("cannot verify"));
    }
}

#[derive(Deserialize)]
struct PostArgs<'a> {
    #[serde(borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    body: Cow<'a, str>,
    reply_to: Option<i64>,
}

#[derive(Deserialize)]
struct ReadArgs {
    before: Option<i64>,
}

#[derive(Deserialize)]
struct QueryArgs<'a> {
    #[serde(borrow)]
    sql: Cow<'a, str>,
}

#[derive(Deserialize)]
struct TitleArgs<'a> {
    #[serde(borrow)]
    title: Cow<'a, str>,
}

#[derive(Deserialize)]
struct MetricArgs<'a> {
    task: i64,
    #[serde(borrow)]
    name: Cow<'a, str>,
    value: f64,
    #[serde(borrow, default)]
    unit: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    note: Option<Cow<'a, str>>,
    /// The commit it was measured at, when not the branch's now (a before
    /// on the main branch's build): a sha or a ref.
    #[serde(borrow, default)]
    sha: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct WaitArgs {
    timeout_seconds: Option<u64>,
}

#[derive(Deserialize)]
struct TaskArgs<'a> {
    #[serde(borrow)]
    title: Cow<'a, str>,
    parent: Option<i64>,
    #[serde(borrow, default)]
    accept: Vec<Cow<'a, str>>,
    from: Option<i64>,
    #[serde(default)]
    claim: bool,
    at: Option<String>,
}

#[derive(Deserialize)]
struct TaskAcceptArgs<'a> {
    id: i64,
    #[serde(borrow)]
    accept: Vec<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct IdArgs<'a> {
    id: i64,
    #[serde(borrow, default)]
    note: Option<Cow<'a, str>>,
    /// done: a png of the change on screen, in the member's worktree
    #[serde(borrow, default)]
    shot: Option<Cow<'a, str>>,
    /// drop: give the task back to the board, the note a handoff
    #[serde(default)]
    reopen: bool,
    /// done: the pull request the work is, in place of the member's branch
    pr: Option<i64>,
    /// done: the task made no commit, so nothing of it merges
    #[serde(default)]
    no_commit: bool,
}

#[derive(Deserialize)]
struct RestartArgs<'a> {
    #[serde(borrow)]
    reason: Cow<'a, str>,
}

#[derive(Deserialize)]
struct ReviewArgs<'a> {
    id: i64,
    approve: bool,
    #[serde(borrow)]
    note: Cow<'a, str>,
    #[serde(borrow, default)]
    findings: Vec<Cow<'a, str>>,
    #[serde(borrow, default)]
    nits: Vec<Cow<'a, str>>,
    #[serde(borrow, default)]
    checked: Vec<Cow<'a, str>>,
    #[serde(default)]
    plan: bool,
    #[serde(default)]
    user: bool,
}

#[derive(Deserialize)]
struct PollArgs<'a> {
    #[serde(borrow, default)]
    question: Cow<'a, str>,
    #[serde(borrow, default)]
    options: Vec<Cow<'a, str>>,
    close: Option<i64>,
}

#[derive(Deserialize)]
struct VoteArgs<'a> {
    id: i64,
    #[serde(borrow)]
    option: Cow<'a, str>,
    #[serde(borrow)]
    reason: Cow<'a, str>,
}

#[derive(Deserialize)]
struct Cancelled<'a> {
    #[serde(borrow, rename = "requestId")]
    request_id: &'a RawValue,
}
