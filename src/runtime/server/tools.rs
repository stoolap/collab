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

mod task_delivery;
#[cfg(test)]
pub(super) use task_delivery::BEFORE_DONE_WRITE;
// only the unix check_queue tests cut a delivery
#[cfg(all(test, unix))]
pub(super) use task_delivery::{AFTER_CHECK_CHOICE, CUT_AFTER_DONE_WRITE, SentBack, wrong_delivery};

pub(super) fn args<'a, T: Deserialize<'a>>(raw: Option<&'a RawValue>) -> Result<T, serde_json::Error> {
    serde_json::from_str(raw.map_or("{}", RawValue::get))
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
        // take_effort refuses a second effort line, also the same one
        if store::effort_value(line).is_some() || !accept.contains(&line) {
            accept.push(line);
        }
    }
    Ok(accept)
}

/// The calls that `tool_async` runs on a thread of their own.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slow {
    Ask,
    Shots,
    /// A `post` with `to`.
    Outside,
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
                let mut list = mcp::tools(self.managed, self.codex || self.acp, self.managed && !self.acp, self.questions, self.query);
                // A managed provider gets the personal MCP tools kept for this conversation.
                if self.managed && !self.codex {
                    use crate::runtime::forward;
                    let project = crate::platform::paths::project_id(&self.root);
                    let forwarded =
                        forward::list(&self.hub.personal_mcp, &self.session, self.mcp.as_deref(), project, &self.name, self.hub.stop_flag(), |notice| {
                            match notice {
                                forward::DiscoveryNotice::Withdrawal(note) => {
                                    self.hub.forwarded(&self.name, forward::Card::Notice(note));
                                }
                                forward::DiscoveryNotice::Change(change) => self.hub.mcp_change(change),
                            }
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
            return self.tool_async(id_str, call.arguments, Slow::Ask, b);
        }
        if call.name == "compare_shots" && self.query >= mcp::Query::CompareShots {
            return self.tool_async(id_str, call.arguments, Slow::Shots, b);
        }
        if call.name == "post" && args::<PostArgs>(call.arguments).is_ok_and(|a| a.to.is_some()) {
            return self.tool_async(id_str, call.arguments, Slow::Outside, b);
        }
        if call.name == "browser" && self.query >= mcp::Query::Browser {
            return self.browser_async(id_str, call, b);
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

    fn own_worker(&self, worker: thread::JoinHandle<()>) {
        let mut workers = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
        workers.retain(|worker| !worker.is_finished());
        workers.push(worker);
    }

    fn browser_async(self: &Arc<Self>, id: &str, call: Call<'_>, b: &mut Bufs) {
        let input = match args::<serde_json::Value>(call.arguments) {
            Ok(input) => input,
            Err(e) => return mcp::tool_text(&mut b.out, id, &format!("Invalid browser input: {e}"), true),
        };
        let call_id = if self.acp {
            let session = self.session.saved_session(&self.name).ok().flatten().map(|(id, _)| id);
            let caller = call.meta.as_ref().map(CallMeta::caller);
            if let Err(why) = crate::runtime::forward::acp_caller(caller.as_ref(), session.as_deref()) {
                return mcp::tool_text(&mut b.out, id, why, true);
            }
            match crate::runtime::forward::browser_acp_key(&input) {
                Ok(key) => key,
                Err(why) => return mcp::tool_text(&mut b.out, id, why, true),
            }
        } else {
            let Some(key) = call.meta.and_then(|m| m.tool_use_id).filter(|key| !key.is_empty()) else {
                return mcp::tool_text(&mut b.out, id, "Claude Code did not give the browser call an ID. No step ran.", true);
            };
            format!("browser:{key}")
        };
        let key = id.to_owned();
        let conn = self.clone();
        let work = self.hub.question_call(&self.name);
        let flag = work.stop.clone();
        self.forwarding().push((key.clone(), flag.clone()));
        let worker = crate::platform::log::spawn(thread::Builder::new().name("browser".into()), move || {
            let no_images = if conn.acp {
                Some("this Antigravity session has no verified image path")
            } else {
                (!conn.query.browser_images()).then_some("this browser tool version has no shot step; renew the session")
            };
            let result = match conn.hub.admit() {
                Some(_admitted) => conn.browser(input, &call_id, &work.stop, None, no_images, conn.query.browser_sites()),
                None => crate::browser::Output::error("Collab is closing."),
            };
            {
                let mut running = conn.forwarding();
                let Some(at) = running.iter().position(|(_, stop)| Arc::ptr_eq(stop, &work.stop)) else { return };
                running.remove(at);
            }
            drop(work);
            let mut out = Vec::new();
            if let Some(image) = &result.image {
                let (mime, data) = image.mime_and_data();
                mcp::tool_images(&mut out, &key, &result.text, &[mcp::ToolImage::Base64(mime, data)], result.is_error);
            } else {
                mcp::tool_text(&mut out, &key, &result.text, result.is_error);
            }
            conn.write(&out);
        });
        match worker {
            Ok(worker) => self.own_worker(worker),
            Err(e) => {
                self.forwarding().retain(|(_, stop)| !Arc::ptr_eq(stop, &flag));
                mcp::tool_text(&mut b.out, id, &format!("Cannot start the browser call: {e}"), true);
            }
        }
    }

    pub(super) fn browser(
        &self,
        input: serde_json::Value,
        id: &str,
        stop: &AtomicBool,
        native_session: Option<&str>,
        no_images: Option<&str>,
        sites: bool,
    ) -> crate::browser::Output {
        use crate::browser::{Call, Output};
        use crate::platform::{paths, scratch};
        let stopped = || stop.load(Ordering::Acquire) || self.hub.is_stopping();
        if stopped() {
            return Output::error("The person stopped the browser call. No step ran.");
        }
        match crate::browser::shot_count(&input) {
            0 => {}
            1 => {
                if let Some(why) = no_images {
                    return Output::error(format!("Shot refused: {why}. No step ran."));
                }
            }
            _ => return Output::error("Give at most one shot per browser call. No step ran."),
        }
        if (paths::planning_file(&self.data, &self.name).is_file() || (self.acp && self.hub.fixed_acp_plan()))
            && let Some(why) = crate::rules::browser_plan_refusal(&input)
        {
            return Output::error(why);
        }
        let member_journal = crate::store::mcp_calls(&self.name);
        let journal = native_session.unwrap_or(&member_journal);
        match self.session.call_of(journal, id) {
            Ok(Some(crate::store::Call::Done { text, is_error })) => return Output::from_record(text, is_error),
            Ok(Some(crate::store::Call::Started(_))) => return Output::error("The browser call may have taken effect. Collab did not repeat it."),
            Err(e) => return Output::error(format!("Collab cannot read the browser call: {e}")),
            Ok(None) => {}
        }
        let earlier = match self
            .session
            .browser_called(journal)
            .and_then(|earlier| if !earlier && native_session.is_some() { self.session.browser_called(&member_journal) } else { Ok(earlier) })
        {
            Ok(earlier) => earlier,
            Err(e) => return Output::error(format!("Collab cannot read the browser history: {e}")),
        };
        let tree = self.data.join("worktrees").join(&self.name);
        let tree = if tree.is_dir() { tree } else { self.root.to_path_buf() };
        let scratch = match scratch::root(&self.data).and_then(|root| scratch::member_dir(&root, &self.name).map_err(|e| e.to_string())) {
            Ok(scratch) => scratch,
            Err(e) => return Output::error(format!("Cannot find the browser's scratch directory: {e}")),
        };
        if stopped() {
            return Output::error("The person stopped the browser call. No step ran.");
        }
        if let Err(e) = self.session.call_started(journal, id, "browser") {
            return Output::error(format!("Collab cannot keep the browser call: {e}. No step ran."));
        }
        let (data, name, cwd, codex) = (self.data.clone(), self.name.clone(), tree.clone(), self.codex);
        let check_file = Arc::new(move |path: &Path| {
            let input = serde_json::json!({"file_path":path});
            match crate::rules::verdict(&data, Some(&name), "Read", &input, &cwd, codex, false) {
                Some(crate::rules::Verdict::Deny(denial)) => Some(denial.reason),
                Some(crate::rules::Verdict::Ask(reason)) => Some(reason),
                None => None,
            }
        });
        let saved = |stop: &dyn Fn() -> bool| super::super::browser_approval::saved(&self.hub, stop);
        let approve = |origin: &crate::browser::Origin, stop: &dyn Fn() -> bool| {
            super::super::browser_approval::approve(&self.hub, &self.name, origin, stop).map(|picked| picked != crate::mcp_tools::Approval::Deny)
        };
        let site = sites.then_some(crate::browser::Site {
            saved: &saved,
            approve: &approve,
            #[cfg(test)]
            proxy: None,
        });
        let result =
            self.hub.personal_mcp.browser.run(Call { member: &self.name, tree: &tree, scratch: &scratch, input, earlier, stop: &stopped, check_file, site });
        if let Err(e) = self.session.call_done(journal, id, &result.record(), result.is_error) {
            return Output::error(format!("Collab cannot keep the browser result: {e}. A step may have taken effect. Collab did not repeat it."));
        }
        result
    }

    /// Read cancellation and connection close while a question waits for
    /// the hub, a screenshot comparison works on the image, or a message to
    /// another project waits for the person.
    fn tool_async(self: &Arc<Self>, id: &str, raw: Option<&RawValue>, slow: Slow, b: &mut Bufs) {
        let conn = self.clone();
        let key = id.to_owned();
        let raw = raw.map(ToOwned::to_owned);
        let work = self.hub.question_call(&self.name);
        let stop = work.stop.clone();
        self.forwarding().push((key.clone(), stop.clone()));
        let (name, what) = match slow {
            Slow::Ask => ("ask", "send the question"),
            Slow::Shots => ("compare_shots", "start the comparison"),
            Slow::Outside => ("post", "send the message"),
        };
        let spawned = crate::platform::log::spawn(thread::Builder::new().name(name.into()), move || {
            let mut previews = None;
            let (mut text, ok) = match conn.hub.admit() {
                Some(_work) if slow == Slow::Shots => {
                    let tree = conn.data.join("worktrees").join(&conn.name);
                    let dir = if tree.is_dir() { &tree } else { conn.root.as_ref() };
                    let provider = if conn.acp { "antigravity" } else { "claude" };
                    match args(raw.as_deref()).map_err(|e| e.to_string()).and_then(|a| conn.compare_shots(&a, dir, "default", provider, &work.stop)) {
                        Ok(result) => {
                            if !conn.acp {
                                previews = result.previews;
                            }
                            (result.text, true)
                        }
                        Err(why) => (why, false),
                    }
                }
                Some(_work) if slow == Slow::Outside => {
                    let mut b = Bufs::new();
                    match conn.tool(Call { name: "post", arguments: raw.as_deref(), meta: None }, &key, None, Some(&work.stop), &mut b) {
                        Ok(ok) => (b.text, ok.unwrap_or(false)),
                        Err(why) => (why, false),
                    }
                }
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
            if let Some([before, after]) = previews.as_ref() {
                mcp::tool_images(&mut out, &key, &text, &[mcp::ToolImage::Png(before), mcp::ToolImage::Png(after)], !ok);
            } else {
                mcp::tool_text(&mut out, &key, &text, !ok);
            }
            conn.write(&out);
        });
        match spawned {
            Ok(worker) => self.own_worker(worker),
            Err(e) => {
                self.forwarding().retain(|(_, flag)| !Arc::ptr_eq(flag, &stop));
                mcp::tool_text(&mut b.out, id, &format!("Cannot {what}: {e}"), true);
            }
        }
    }

    pub(super) fn compare_shots(
        &self,
        args: &serde_json::Value,
        dir: &Path,
        mode: &str,
        provider: &str,
        stop: &AtomicBool,
    ) -> Result<crate::runtime::media::shots::Comparison, String> {
        use crate::platform::scratch;
        use crate::rules::permit;
        use crate::runtime::media::shots;
        let stopped = || stop.load(Ordering::Acquire) || self.hub.is_stopping();
        if stopped() {
            return Err("The person stopped the turn.".into());
        }
        let path = |key| args.get(key).and_then(serde_json::Value::as_str).ok_or_else(|| format!("{key} must be a PNG path."));
        let (before, after) = (path("before")?, path("after")?);
        let check = |path: &Path| {
            let input = serde_json::json!({"file_path": path});
            match crate::rules::verdict(&self.data, Some(&self.name), "Read", &input, dir, self.codex, false) {
                Some(crate::rules::Verdict::Deny(denial)) => {
                    denial.keep(&self.data, &self.name, provider, "compare_shots", &input);
                    let why = denial.reason;
                    Err(format!("collab's rule: {why}"))
                }
                Some(crate::rules::Verdict::Ask(why)) => Err(why),
                None => Ok(()),
            }
        };
        check(Path::new(before))?;
        check(Path::new(after))?;
        let scratch = scratch::root(&self.data)?;
        let own = dir.canonicalize().ok();
        let mut result = shots::compare(before, after, dir, &self.data, &stopped, &mut |path, inside| {
            check(path)?;
            if inside {
                return Ok(());
            }
            if self.codex {
                return match permit::decide(&self.data, (&self.name, provider), dir, mode, "view_image", &serde_json::json!({"path": path})) {
                    permit::Decision::Allow => Ok(()),
                    permit::Decision::Deny(why) => Err(why),
                    permit::Decision::Ask => Err("This path needs approval. Compare Shots does not ask for approval.".into()),
                };
            }
            if own.as_ref().is_some_and(|root| path.starts_with(root))
                || path.starts_with(&scratch)
                || ["main", "attachments"].iter().any(|name| self.data.join(name).canonicalize().is_ok_and(|root| path.starts_with(root)))
            {
                return Ok(());
            }
            Err("This path is outside Collab's readable screenshot locations.".into())
        })?;
        if result.previews.is_some() {
            let task = self.session.latest_claim(&self.name).map_err(|e| e.to_string())?;
            let folder = match task {
                Some(id) => scratch::task_dir(&scratch, &self.name, id),
                None => scratch::member_dir(&scratch, &self.name),
            }
            .map_err(|e| e.to_string())?;
            shots::keep_previews(&mut result, &folder, &stopped)?;
        }
        Ok(result)
    }

    fn ask(&self, raw: Option<&RawValue>, stop: Option<&AtomicBool>) -> Result<(String, bool), String> {
        if !self.questions {
            return Err(crate::mcp::ASK_FALLBACK.into());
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
        let full = format!("{}{}", crate::mcp::COLLAB, call.name);
        let stop = Arc::new(AtomicBool::new(false));
        let (tool_use, caller) = (call.meta.as_ref().and_then(|m| m.tool_use_id), call.meta.as_ref().map(CallMeta::caller));
        let route = match Route::begin(&self.hub.personal_mcp, &self.session, &self.name, self.acp, tool_use, caller.as_ref(), &full, &input, stop.clone(), now)
        {
            Ok(route) => route,
            Err(why) => return mcp::tool_text(&mut b.out, id, why, true),
        };
        self.forwarding().push((id.to_owned(), stop.clone()));
        let (conn, key, own) = (self.clone(), id.to_owned(), stop.clone());
        let spawned = crate::platform::log::spawn(thread::Builder::new().name("mcp call".into()), move || {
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
        match spawned {
            Ok(worker) => self.own_worker(worker),
            Err(e) => {
                self.forwarding().retain(|(_, s)| !Arc::ptr_eq(s, &stop));
                let _ = write!(b.text, "{} not run: collab cannot start it: {e}", call.name);
                mcp::tool_text(&mut b.out, id, &b.text, true);
            }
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
        let turn = (self.task_edits && matches!(call.name, "post" | "task")).then(|| self.hub.held_calls.turn(&self.name));
        let held = if let Some(turn) = turn {
            let a: RetryArg = args(call.arguments).map_err(bad)?;
            if let Some(retry) = a.retry {
                let fields: std::collections::BTreeMap<String, &RawValue> = args(call.arguments).map_err(bad)?;
                if fields.len() != 1 {
                    return Err("Use retry alone to resend a held call.".into());
                }
                if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) || self.hub.is_stopping() {
                    return Err("Stopped before resending the call.".into());
                }
                let held = retry.strip_prefix('r').and_then(|id| id.parse().ok()).and_then(|id| self.hub.held_calls.take(&self.name, turn, call.name, id));
                Some(held.ok_or("No held call with that retry id for this tool and turn.")?)
            } else {
                None
            }
        } else {
            None
        };
        let arguments = held.as_deref().or(call.arguments);
        let hold = |b: &mut Bufs| {
            if let Some((turn, raw)) = turn.zip(arguments)
                && let Some(id) = self.hub.held_calls.hold(&self.name, turn, call.name, raw)
            {
                let _ = write!(b.text, "To resend unchanged, call {} with only retry: \"r{id}\".\n\n", call.name);
            }
        };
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
                let a: PostArgs = args(arguments).map_err(bad)?;
                if !mcp::KINDS.contains(&&*a.kind) {
                    return Err(format!("kind must be one of {}", mcp::KINDS.join(", ")));
                }
                if a.body.trim().is_empty() {
                    return Err("body is empty".into());
                }
                if let Some(to) = &a.to {
                    if a.reply_to.is_some() {
                        return Err(outside::NO_REPLY_TO.into());
                    }
                    let from = outside::Sender { hub: &self.hub, root: &self.root, data: &self.data, name: &self.name };
                    b.text.push_str(&outside::post(&from, to, &a.body, &|| stop.is_some_and(|stop| stop.load(Ordering::Acquire)))?);
                    return Ok(Some(true));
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
                let mut outside = None;
                let body = match a.reply_to {
                    Some(id) => {
                        let mut m = Vec::new();
                        self.session.messages_before(id + 1, 1, &mut m).map_err(db)?;
                        let Some(m) = m.pop().filter(|m| m.id == id) else {
                            return Err(format!("reply_to: there is no message #{id}"));
                        };
                        let body = hub::reply(&m.author, id, &m.body, &self.name, a.body.trim());
                        outside = (m.kind == store::FOREIGN).then_some(m.author);
                        Cow::Owned(body)
                    }
                    None => a.body,
                };
                let cancelled = || self.hub.is_stopping() || stop.is_some_and(|s| s.load(Ordering::Acquire));
                let mut news = String::new();
                let Some(n) = self.write_or_show_news(self.seen(), cancelled, &mut news, &mut b.read, |seen| {
                    self.hub.post_unless_behind(&self.name, &a.kind, &body, seen, cancelled)
                })?
                else {
                    // someone wrote since this member last read, to it or on
                    // what it posts about: show it first; it is marked read,
                    // so posting again goes through
                    b.text.push_str(
                        "Not posted: the group has new messages since your last read that bear on it \
                         (to you, answering the same message, or on the same task). They are below, \
                         now marked read: no read call is needed. Read them; then post again, changed or as it was, or not at all if they made it moot.\n\n",
                    );
                    hold(b);
                    b.text.push_str(&news);
                    return Ok(Some(false));
                };
                let _ = write!(b.text, "posted #{n}");
                if let Some(author) = outside {
                    let _ = write!(
                        b.text,
                        "\nThis reply stays in your group. {author} does not get it. To answer there, use post with `to`. Ask the person for the project's folder."
                    );
                }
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
                // in plan mode from its plan_mode call, or its plan not yet
                // approved: its parts come after the approval
                if crate::platform::paths::planning_file(&self.data, &self.name).is_file() || self.hub.read(|s| s.planning(&self.name)).map_err(db)? {
                    return Err(format!("`task` {IN_PLAN_MODE}"));
                }
                let a: TaskArgs = args(arguments).map_err(bad)?;
                let cancelled = || self.hub.is_stopping() || stop.is_some_and(|s| s.load(Ordering::Acquire));
                if let Some(id) = a.rename {
                    let fields: std::collections::BTreeMap<String, &RawValue> = args(arguments).map_err(bad)?;
                    if let Some(field) = fields.keys().find(|key| !matches!(key.as_str(), "title" | "rename")) {
                        return Err(format!("Do not use {field} with rename. Use only rename and title."));
                    }
                    let title = a.title.trim();
                    if title.is_empty() || a.title.contains(['\r', '\n']) {
                        return Err("title must be one nonempty line".into());
                    }
                    let _ = match self.hub.task_rename(id, &self.name, title, cancelled).map_err(db)?? {
                        true => write!(b.text, "Renamed task {id}."),
                        false => write!(b.text, "The title of task {id} is unchanged."),
                    };
                    return Ok(Some(true));
                }
                let wait = super::task_waits::wait_arg(a.wait_for_task, a.wait_for_reply, a.hold_after_reply)?;
                if a.quick && (a.claim || a.at.is_some() || wait.is_some()) {
                    return Err("Use `quick` without `claim`, `at`, or a wait.".into());
                }
                if wait.is_some() && (a.claim || a.at.is_some()) {
                    return Err("Add a waiting task without claim or at.".into());
                }
                if let Some(n) = super::task_waits::wait_is_merged(&self.hub, &self.root, wait, &cancelled).map_err(db)? {
                    return Err(format!("Task {n} already merged."));
                }
                if cancelled() {
                    return Err("Stopped before adding the task.".into());
                }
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
                let mut accept = accept_lines(&a.accept)?;
                let effort = store::take_effort(&mut accept)?;
                if let Some(effort) = effort
                    && self.hub.role(&self.name) != Some(Role::Advisor)
                {
                    return Err(store::effort_refused(effort));
                }
                let accept = store::with_effort(&accept, effort.flatten());
                let accept: Vec<&str> = accept.lines().collect();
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
                // its own plan counts as read: its parts come right after the approval
                let own_plan = |m| self.hub.read(|s| s.plan(m)).map(|p| p.is_some_and(|(author, ..)| author == self.name));
                // the message it comes from, named in its title as the
                // group names one: "(from #N)", once when it names it already
                let title = match a.from {
                    Some(m) if m < 1 || (m > seen && !own_plan(m).map_err(db)?) => return Err(format!("message {m} is not one you have read")),
                    Some(m) if title.contains(&format!("(from #{m})")) => Cow::Borrowed(title),
                    Some(m) => Cow::Owned(format!("{title} (from #{m})")),
                    None => Cow::Borrowed(title),
                };
                // someone wrote since its last read, before its own notice
                let others = self.hub.said_since(&self.name, seen);
                // an open task from a non-writer wakes the writer with the
                // least in hand, unless its title names whom it is for
                let wake = match a.quick
                    || a.claim
                    || due.is_some()
                    || wait.is_some()
                    || self.hub.addresses(&title)
                    || self.hub.role(&self.name) == Some(Role::Writer)
                {
                    true => None,
                    false => taker(&self.hub, &self.name, true),
                };
                let due = due.map(|at| (at, a.claim.then_some(self.name.as_str())));
                let mut news = String::new();
                let Some(n) = self.write_or_show_news(seen, cancelled, &mut news, &mut b.read, |seen| {
                    if a.quick {
                        let spec = hub::QuickTask {
                            title: title.to_string(),
                            author: self.name.clone(),
                            accept: accept.join("\n"),
                            parent: a.parent,
                            follows: a.follows,
                            seen,
                            source: a.from.map(hub::QuickSource::Message),
                        };
                        self.hub.call_quick(spec, &self.root, cancelled)
                    } else {
                        self.hub
                            .add_task_wait(&title, &self.name, a.parent, a.follows, &accept, seen, due, wake.as_deref(), &mut b.scratch, wait, cancelled)
                            .map_err(db)?
                    }
                })?
                else {
                    b.text.push_str(
                        "Not added: the group has new messages since your last read that bear on it \
                         (to you, from the same message, or on the same task); someone may \
                         have taken this work already. They are below, now marked read: no read call \
                         is needed. Read them; then add the task again, or not \
                         at all if it is there.\n\n",
                    );
                    hold(b);
                    b.text.push_str(&news);
                    return Ok(Some(false));
                };
                super::task_waits::wait_saved(&self.hub, &self.root, wait, &cancelled).map_err(db)?;
                let _ = write!(b.text, "added task {n}");
                if let Some(writer) = wake {
                    let _ = write!(b.text, "; woke @{writer} to claim it");
                }
                if let Some((at, _)) = due {
                    let _ = write!(b.text, ", scheduled for {}: collab wakes you then", crate::text::local_time(at));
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
            "task_wait" => {
                let a: TaskWaitArgs = args(call.arguments).map_err(bad)?;
                let wait = super::task_waits::wait_arg(a.wait_for_task, a.wait_for_reply, a.hold_after_reply)?;
                let cancelled = || self.hub.is_stopping() || stop.is_some_and(|s| s.load(Ordering::Acquire));
                if let Some(n) = super::task_waits::wait_is_merged(&self.hub, &self.root, wait, &cancelled).map_err(db)? {
                    return Err(format!("Task {n} already merged."));
                }
                let writer = wait.is_none().then(|| taker(&self.hub, SYSTEM, true)).flatten();
                if self.hub.change_task_wait(a.id, &self.name, wait, self.seen(), writer.as_deref(), cancelled).map_err(db)?? {
                    super::task_waits::wait_saved(&self.hub, &self.root, wait, &cancelled).map_err(db)?;
                    let _ = write!(b.text, "Changed the wait for task {}.", a.id);
                } else {
                    let _ = write!(b.text, "The wait for task {} is unchanged.", a.id);
                }
                Ok(Some(true))
            }
            "task_accept" => {
                let a: TaskAcceptArgs = args(call.arguments).map_err(bad)?;
                let (lines, add) = match (a.accept, a.add) {
                    (Some(lines), None) => (lines, false),
                    (None, Some(lines)) => (lines, true),
                    (Some(_), Some(_)) => return Err("Use either accept or add, not both.".into()),
                    (None, None) => return Err("missing field: use accept or add".into()),
                };
                let cancelled = || stop.is_some_and(|s| s.load(Ordering::Acquire));
                b.text.push_str(&self.hub.edit_task_accept(a.id, &self.name, accept_lines(&lines)?, add, cancelled).map_err(db)??);
                Ok(Some(true))
            }
            "claim" | "done" => self.claim_or_done(call, stop, b),
            "drop" => {
                let a: IdArgs = args(call.arguments).map_err(bad)?;
                let Some(reason) = a.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) else {
                    return Err("note is empty: say why".into());
                };
                b.scratch.clear();
                let title = &mut b.scratch;
                let quick = if a.reopen { self.hub.read(|s| s.quick_request(a.id, &self.name)).map_err(db)? } else { None };
                if let Some(to) = quick.as_ref().and_then(|_| back_advisor(&self.hub, &self.name)) {
                    let stopped = || stop.is_some_and(|s| s.load(Ordering::Acquire));
                    if !self.hub.return_quick(a.id, &self.name, &to, reason, stopped)? {
                        let _ = write!(b.text, "You no longer hold quick task {}.", a.id);
                        return Ok(Some(false));
                    }
                    self.hub.forget_change(a.id);
                    super::task_waits::task_wait_closed(&self.hub, a.id).map_err(db)?;
                    parts_finished(&self.hub, &self.root, a.id).map_err(db)?;
                    let _ = write!(b.text, "Gave back task {}. Collab closed it and sent its request to @{to}.", a.id);
                    return Ok(Some(true));
                }
                let reopen = a.reopen;
                // reopened, the note is a handoff: what was tried, what is next
                // with where its work so far is, which a note may forget
                let refused = match reopen {
                    true => {
                        let mut handoff =
                            format!("@{} gave it back; its work so far is on {} unless merged:\n{reason}", self.name, worktree::branch(&self.name));
                        if let Some(request) = &quick {
                            crate::runtime::wake::quick_request(&mut handoff, &request.title, request.accept.as_deref(), request.source.as_deref());
                        }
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
                        let to = if reopen { back_taker(&self.hub, &self.name, &mut b.scratch) } else { None };
                        let step = if reopen { "drop.give" } else { "drop.drop" };
                        let about = About { whom: to.clone().filter(|_| reopen), ..About::of(&self.name, Some(a.id), Some(step)) };
                        self.hub.notice_to("drop", &b.scratch, to.as_deref(), about).map_err(db)?;
                        if !reopen {
                            super::task_waits::task_wait_closed(&self.hub, a.id).map_err(db)?;
                            parts_finished(&self.hub, &self.root, a.id).map_err(db)?;
                        }
                        let _ = write!(b.text, "{verb} task {}", a.id);
                        if quick.is_some() {
                            b.text.push_str(". No advisor is available. The task is open for ordinary work.");
                        }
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
                    (None, None) => worktree::branch(&self.name).to_string(),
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
                if let Some(name) = crate::platform::paths::session_name(&self.data) {
                    let _ = write!(b.text, "the user named this session \"{name}\" with /rename: it keeps that name");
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
                if !self.hub.keep_plan_mode(&self.name, &file)? {
                    b.text.push_str("You are in plan mode already. Write the plan now.");
                    return Ok(Some(true));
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
                    self.hub.moves.call(&self.data, &self.name, raw, stop.unwrap_or(self.hub.stop_flag()))
                } else if let Some(why) = crate::rules::refusal(&self.data, Some(&self.name), "mcp__collab__move_lines", &input, &tree, false, false) {
                    Err(why)
                } else {
                    let id = call.meta.and_then(|m| m.tool_use_id).unwrap_or_default();
                    self.hub.moves.call_allowed(&self.session, &self.data, &self.name, id, &input, raw)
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
                // the refusals kept since the last query
                self.session.take_refusals(&self.data);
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
                if let Some(jobs) = self.hub.restart_stops(&self.name, std::time::Instant::now()) {
                    b.text.push_str(&jobs);
                    return Ok(Some(true));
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
        if hub.pr_main_flow {
            out.push_str(PR_MAIN_FLOW);
            return Ok(false);
        }
        let git = |args: &[&str]| git(root, args);
        let branch = worktree::branch(name).to_string();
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
        let _ = write!(notice, "@{name} marked {} ready to merge into {base}: {count} commit(s), at {head}", worktree::branch(name));
        hub.notice_to("ready", notice, None, About { sha: Some(commit.to_owned()), ..About::of(name, None, None) })?;
        Ok(())
    }

    /// Hold a write only when there is news to show. A recalled message can
    /// still be in the hub's index. Read the store before retrying past it.
    pub(super) fn write_or_show_news(
        &self,
        mut seen: i64,
        cancelled: impl Fn() -> bool,
        out: &mut String,
        read: &mut Option<hub::ReadMark>,
        mut write: impl FnMut(i64) -> Result<Option<i64>, String>,
    ) -> Result<Option<i64>, String> {
        loop {
            if cancelled() {
                return Err("Stopped before writing.".into());
            }
            if let Some(id) = write(seen)? {
                return Ok(Some(id));
            }
            let Some((through, mark)) = self
                .hub
                .news_before_write(self.slot, &cancelled, |s, autos, members| {
                    let last = news(s, &self.name, autos, members, seen, out)?;
                    Ok((!out.is_empty()).then_some(last))
                })
                .map_err(|e| format!("database error: {e}"))?
            else {
                return Err("Stopped before writing.".into());
            };
            if let Some(mark) = mark {
                *read = Some(mark);
                return Ok(None);
            }
            // The read held the hub lock. Check any later message on retry.
            seen = through;
        }
    }

    /// Writes what is new for this member to `out`, its read in `read`.
    pub(super) fn digest(&self, out: &mut String, read: &mut Option<hub::ReadMark>) -> stoolap::Result<()> {
        let mut news = String::new();
        self.news(&mut news, read)?;
        let changes = digest(&self.hub, &self.name, self.slot, self.codex, &news, out)?;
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
        let last = news(&self.session, &self.name, self.hub.autos_for(&self.name).as_deref(), &self.hub.members(), since, out)?;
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
struct RetryArg {
    retry: Option<String>,
}

#[derive(Deserialize)]
struct PostArgs<'a> {
    #[serde(borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    body: Cow<'a, str>,
    reply_to: Option<i64>,
    /// The folder of another project, for a message to its group. An empty
    /// one is refused: the message must not go to this group.
    #[serde(borrow)]
    to: Option<Cow<'a, str>>,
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
    rename: Option<i64>,
    parent: Option<i64>,
    follows: Option<i64>,
    #[serde(borrow, default)]
    accept: Vec<Cow<'a, str>>,
    from: Option<i64>,
    #[serde(default)]
    claim: bool,
    #[serde(default)]
    quick: bool,
    at: Option<String>,
    wait_for_task: Option<i64>,
    wait_for_reply: Option<i64>,
    #[serde(default)]
    hold_after_reply: bool,
}

#[derive(Deserialize)]
struct TaskWaitArgs {
    id: i64,
    wait_for_task: Option<i64>,
    wait_for_reply: Option<i64>,
    #[serde(default)]
    hold_after_reply: bool,
}

#[derive(Deserialize)]
struct TaskAcceptArgs<'a> {
    id: i64,
    #[serde(borrow)]
    accept: Option<Vec<Cow<'a, str>>>,
    #[serde(borrow)]
    add: Option<Vec<Cow<'a, str>>>,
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
