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

//! Calls that run on a thread of their own, so the connection reads on:
//! the slow collab tools, a person's MCP tools, and how each is stopped.

use super::*;

/// The calls that `tool_async` runs on a thread of their own.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Slow {
    Ask,
    Shots,
    /// A `post` with `to`.
    Outside,
}

impl Conn {
    pub(super) fn forwarding(&self) -> MutexGuard<'_, Vec<(String, Arc<AtomicBool>)>> {
        self.forwarding.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(in crate::runtime::server) fn cancel_forwarding(&self) {
        for (_, stop) in self.forwarding().drain(..) {
            stop.store(true, Ordering::SeqCst);
        }
    }

    pub(super) fn own_worker(&self, worker: thread::JoinHandle<()>) {
        let mut workers = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
        workers.retain(|worker| !worker.is_finished());
        workers.push(worker);
    }

    /// Read cancellation and connection close while a question waits for
    /// the hub, a screenshot comparison works on the image, or a message to
    /// another project waits for the person.
    pub(super) fn tool_async(self: &Arc<Self>, id: &str, raw: Option<&RawValue>, slow: Slow, b: &mut Bufs) {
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

    /// Call `id` of a person's MCP tool: sent by collab once, as the
    /// person allowed it (rules::hook asks collab of each). It runs on its
    /// own thread, so this connection reads on: a `notifications/cancelled`
    /// of it stops it, and its answer is then not written.
    pub(super) fn forward(self: &Arc<Self>, id: &str, call: Call, b: &mut Bufs) {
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
}
