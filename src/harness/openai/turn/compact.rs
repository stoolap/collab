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

//! A member's compaction: its summary in place of the conversation, and
//! the move of a session to another model or route.

use super::tools::unweb;
use super::*;
pub(super) use crate::harness::native::prompt::{RETAINED, SUMMARIZE};

/// The tokens a request may hold when the model's window is not known:
/// the usable 95% of codex's 272K.
pub(in crate::harness::openai) const WINDOW: u64 = 272_000 * 95 / 100;

/// The tokens a context holds when it is compacted before the next
/// request, when the model's window is not known: codex's limit for a
/// 272K window, 90% of its usable 95%.
pub(super) const COMPACT_AT: u64 = WINDOW * 9 / 10;

/// The tokens a context holds when it is compacted: 90% of the model's
/// `window`, as codex's auto_compact_token_limit (openai_models.rs), else
/// COMPACT_AT. On the billed API, never past COMPACT_AT: a request stays
/// under the 272K long-context price step.
pub fn compact_at(window: Option<u64>, route: Route) -> u64 {
    let at = window.map_or(COMPACT_AT, |w| w * 9 / 10);
    if route == Route::Api { at.min(COMPACT_AT) } else { at }
}

/// A compaction's list: the user's latest messages that fit in RETAINED,
/// in their order, then the current standing decisions and `summary`.
/// A message too long for what is left is left out, and older ones may
/// still fit. The new summary replaces an earlier summary.
pub(super) fn retained(store: &Session, items: &[Box<RawValue>], summary: Box<RawValue>) -> Vec<Box<RawValue>> {
    let mut left = RETAINED;
    let mut kept: Vec<&RawValue> = Vec::new();
    for raw in items.iter().rev() {
        let size = raw.get().len();
        // nor the kept decisions: the compaction adds them as they are now
        let earlier = |t: String| t.starts_with(SUMMARY) || t.starts_with(crate::runtime::server::STANDING);
        if size <= left && is_user(raw) && !text_of(raw, "user", "input_text").is_some_and(earlier) {
            left -= size;
            kept.push(raw);
        }
    }
    let mut new: Vec<Box<RawValue>> = kept.into_iter().rev().map(|r| r.to_owned()).collect();
    // The first message that carried the decisions may be gone.
    let standing = crate::runtime::server::standing_decisions(store);
    if !standing.is_empty() {
        new.push(item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": standing}]})));
    }
    new.push(summary);
    new
}

/// What a function call's output says once cut to fit the window.
pub(super) const CUT: &str = "The output was removed because it did not fit in the context window.";

/// A copy of `items` with their largest outputs cut, largest first, until
/// they come to `limit` tokens at 4 bytes a token, and the `least`
/// largest always; with how many it cut. None when they hold fewer
/// than `least` outputs.
// An image's base64 counts here as far more tokens than the service
// counts for it, so it is cut first. That is acceptable: this runs only
// on a refusal for the window, and compact_at reads the service's counts.
pub(super) fn shortened(items: &[Box<RawValue>], least: usize, limit: u64) -> Option<(Vec<Box<RawValue>>, usize)> {
    let mut outputs: Vec<(usize, String)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, raw)| {
            let it = serde_json::from_str::<Item>(raw.get()).ok()?;
            (it.kind == "function_call_output").then(|| (i, it.call_id.map(Cow::into_owned).unwrap_or_default()))
        })
        .collect();
    if outputs.len() < least {
        return None;
    }
    outputs.sort_by_key(|(i, _)| std::cmp::Reverse(items[*i].get().len()));
    let mut out = items.to_vec();
    let mut size: usize = items.iter().map(|i| i.get().len()).sum();
    let mut cut = 0;
    for (i, id) in outputs {
        if cut >= least && (size / 4) as u64 <= limit {
            break;
        }
        let new = item(&serde_json::json!({"type": "function_call_output", "call_id": id, "output": CUT}));
        size = size - out[i].get().len() + new.get().len();
        out[i] = new;
        cut += 1;
    }
    Some((out, cut))
}

impl Member<'_> {
    /// Puts a summary in place of `items`, kept all or none: the model
    /// sums the conversation up in a message, and the user's latest
    /// messages stay before it, as codex compacts on its own (compact.rs).
    /// Only the summary's text is kept. Err says why it failed; it is
    /// empty when /stop stopped it, and `items` then stay as they were.
    pub fn compact(&mut self, set: &Settings, items: &mut Vec<Box<RawValue>>, auto: bool, emit: &mut dyn FnMut(AgentEvent)) -> Result<(), String> {
        self.web_check()?;
        self.compact_before(set, items, auto, None, emit)
    }

    /// Recover only after the new credential rejects the old encrypted
    /// reasoning. Nothing in the original conversation is rewritten.
    pub(super) fn transition(&mut self, set: &Settings, items: &mut Vec<Box<RawValue>>, emit: &mut dyn FnMut(AgentEvent)) -> Result<(), String> {
        let mut input: Vec<_> = items.iter().filter(|i| !encrypted_reasoning(i)).cloned().collect();
        input.push(item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": SUMMARIZE}]})));
        // no cached prefix to keep here: the effort goes in the request
        let effort = self.held_effort(set, items).now;
        let set = &Settings { effort, ..*set };
        let req = Request {
            model: set.model,
            service_tier: set.pace().tier(),
            input: Input { instructions: self.instructions, items: &input, rejected_images: self.rejected_images, updates: false },
            tools: self.specs,
            tool_choice: "none",
            parallel_tool_calls: false,
            reasoning: Reasoning { effort: set.effort, summary: "auto" },
            store: false,
            stream: true,
            include: ["reasoning.encrypted_content"],
            prompt_cache_key: &self.session,
            max_output_tokens: None,
        };
        let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        let note = if self.login.route() == Route::Api {
            "The OpenAI credential changed. Collab will use the billed API to summarize this conversation and start a new session."
        } else {
            "The OpenAI credential changed. Collab will use the ChatGPT plan to summarize this conversation and start a new session."
        };
        emit(AgentEvent::CredentialTransition(note.into()));
        let mut summary = None;
        let (got, row, _) = self.request("transition", set, &body, |event| {
            if let Event::Item(raw, _) = event
                && let Some(text) = text_of(raw, "assistant", "output_text")
            {
                summary = Some(text);
            }
        });
        if matches!(got, Err(Error::Stopped)) || self.stop.load(Ordering::Relaxed) {
            return Err(String::new());
        }
        got.map_err(|e| format!("OpenAI could not summarize this conversation: {e}"))?;
        let (Some(row), Some(summary)) = (row, summary.filter(|s| !s.trim().is_empty())) else {
            return Err("Collab could not keep the conversation summary. The previous session is unchanged.".into());
        };
        let kept_summary =
            item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": format!("{SUMMARY}\n{summary}")}]}));
        let new = retained(self.store, items, kept_summary);
        let session = super::super::member::new_session();
        let route = self.login.route();
        let rotate = || {
            self.store.rotate_openai_session(self.name, &self.session, &session, &new, (self.instructions.as_str(), self.specs.get()), row, route, self.stop)
        };
        // its background jobs go on in the new session, their rows too
        let rotated = match self.live.jobs.get() {
            Some(jobs) => jobs.moving(&session, rotate),
            None => rotate(),
        };
        if let Err(e) = rotated {
            return Err(if self.stop.load(Ordering::Relaxed) { String::new() } else { format!("Collab could not keep the conversation summary: {e}") });
        }
        self.session = Cow::Owned(session);
        *self.rejected_images = RejectedImages::default();
        self.efforts.renew();
        self.history_route = route;
        *items = new;
        self.estimate = 0;
        emit(AgentEvent::Session(self.session.to_string()));
        emit(AgentEvent::Compacted { auto: true, before: std::mem::take(&mut self.context), after: 0, summary: Some(summary) });
        Ok(())
    }

    /// Takes the web search out of a kept prefix the sign-in may not send
    /// now: a copy (/rewind) of the session that tries it, or a refusal
    /// in another session, also one that came while this one runs.
    /// Before each turn and /compact: one indexed read.
    pub(super) fn web_check(&mut self) -> Result<(), String> {
        if has_web(self.specs)
            && let Some(s) = self.login.sign_in()
            && !web_offer(self.store, Some(&s), &self.session)
        {
            self.web_drop()?;
        }
        Ok(())
    }

    /// [`Self::compact_run`], said to collab as it begins and as it ends,
    /// whatever came of it: done, refused, cut by /stop.
    pub(super) fn compact_before(
        &mut self,
        set: &Settings,
        items: &mut Vec<Box<RawValue>>,
        auto: bool,
        next: Option<&RawValue>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<(), String> {
        emit(AgentEvent::Compacting(true));
        let done = self.compact_run(set, items, auto, next, emit);
        emit(AgentEvent::Compacting(false));
        done
    }

    fn compact_run(
        &mut self,
        set: &Settings,
        items: &mut Vec<Box<RawValue>>,
        auto: bool,
        next: Option<&RawValue>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<(), String> {
        // items[from..] are sent: a request too long for the window drops
        // the oldest user turn whole, so no output loses its call (codex
        // drops the oldest item)
        let mut from = 0;
        // with only the newest user turn left, a copy of it whose largest
        // outputs are cut (codex cuts the newest)
        // and how many it cuts
        let mut short: Option<(Vec<Box<RawValue>>, usize)> = None;
        let limit = compact_at(set.window, self.login.route());
        let ask = item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": SUMMARIZE}]}));
        // unmeasured (a thread imported, a session after a restart): the
        // first request, with its ask, is estimated to fit the window; the
        // oldest user turns go first, then the largest outputs of the one
        // left, as a refusal would take them
        if self.estimate > 0 {
            let room = set.window.unwrap_or(WINDOW);
            let base = super::super::member::estimated_context(self.instructions, self.specs, &[]) + super::super::member::estimated_item(&ask);
            let sizes: Vec<u64> = items.iter().map(|i| super::super::member::estimated_item(i)).collect();
            let mut over = base + sizes.iter().sum::<u64>();
            while over > room {
                let Some(next) = items.iter().skip(from + 1).position(|r| is_user(r)) else { break };
                over -= sizes[from..from + 1 + next].iter().sum::<u64>();
                from += 1 + next;
            }
            if over > room {
                short = shortened(&items[from..], 1, room.saturating_sub(base));
            }
        }
        // an answer with no summary is asked once more
        let mut again = true;
        let mut image_retry = ImageRetry::default();
        // the summary, and its request's row: the one items_set marks kept,
        // none when that row was lost (no other row is marked)
        let (summary, row) = loop {
            let (list, at) = match short.as_mut() {
                Some((s, _)) => (s, 0),
                None => (&mut *items, from),
            };
            let effort = self.held_effort(set, &list[at..]);
            list.push(ask.clone());
            let req = Request {
                model: set.model,
                service_tier: set.pace().tier(),
                input: Input {
                    instructions: self.instructions,
                    items: &list[at..],
                    rejected_images: image_retry.projected(self.rejected_images),
                    updates: effort.updates,
                },
                tools: self.specs,
                tool_choice: "none",
                parallel_tool_calls: true,
                reasoning: Reasoning { effort: effort.request, summary: "auto" },
                store: false,
                stream: true,
                include: ["reasoning.encrypted_content"],
                prompt_cache_key: &self.session,
                max_output_tokens: None,
            };
            let body = serde_json::to_vec(&req);
            list.pop();
            let body = body.map_err(|e| format!("the compaction's request: {e}"))?;
            // the last message's text, as codex's last assistant message,
            // and whether the model called a tool in its place
            let (mut summary, mut called) = (None, false);
            let (got, row, limits) = self.request("compact", &Settings { effort: effort.now, ..*set }, &body, |e| match e {
                Event::ApiAttempt(attempt) => {
                    if matches!(attempt, ApiAttempt::Discard(_)) {
                        summary = None;
                        called = false;
                    }
                    emit(AgentEvent::ApiAttempt(attempt));
                }
                Event::Retrying(text) => emit(AgentEvent::RequestRetry(text)),
                Event::Item(raw, _) => match text_of(raw, "assistant", "output_text") {
                    Some(text) => summary = Some(text),
                    None => called |= serde_json::from_str::<Item>(raw.get()).is_ok_and(|it| it.kind.ends_with("call")),
                },
                _ => {}
            });
            if !limits.is_empty() {
                emit(AgentEvent::Limits(limits));
            }
            let sent = short.as_ref().map_or(&items[from..], |(s, _)| &s[..]);
            if self.effort_refused(set.model, effort, &got) {
                continue;
            }
            if image_retry.observe(self, &got, sent, effort.updates).map_err(|e| format!("collab cannot keep the rejected image: {e}"))? {
                continue;
            }
            match &got {
                Ok(_) => {}
                Err(Error::Stopped) => return Err(String::new()),
                Err(Error::Full) => {
                    // 4 bytes a token can be too few: each refusal of a cut
                    // copy cuts one more output, until none is left whole
                    let least = match &short {
                        Some((_, cut)) => cut + 1,
                        None => match items.iter().skip(from + 1).position(|r| is_user(r)) {
                            Some(next) => {
                                from += 1 + next;
                                continue;
                            }
                            None => 1,
                        },
                    };
                    short = shortened(&items[from..], least, limit);
                    if short.is_none() {
                        return Err(format!("the compaction: {}", Error::Full));
                    }
                    continue;
                }
                // as the turn does: nothing is sent again
                Err(e) => {
                    if let Some(why) = self.refusal.as_ref().filter(|why| has_web(self.specs) && responses::for_web(why)) {
                        let why = format!("HTTP 400: {why}");
                        return Err(format!("the compaction: web_search refused: {why}. {}", self.web_refused(&why)));
                    }
                    return Err(format!("the compaction: {e}"));
                }
            }
            // an answer that calls a tool is no summary, its text too
            match summary.filter(|s| !called && !s.trim().is_empty()) {
                Some(summary) => break (summary, row),
                None if again => again = false,
                None => {
                    self.auto = false;
                    let why = if called { "called a tool" } else { "wrote no text" };
                    return Err(format!(
                        "the compaction: the model {why} in place of a summary, two times. The conversation is not compacted. Collab does not compact it again until you run /compact."
                    ));
                }
            }
        };
        let kept_summary =
            item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": format!("{SUMMARY}\n{summary}")}]}));
        let mut new = retained(self.store, &items[from..], kept_summary);
        // the next request's prefix is new anyway: it takes the
        // instructions and tools as they are now, kept with the items or
        // neither
        let web = has_web(self.specs) && web_offer(self.store, self.login.sign_in().as_deref(), &self.session);
        let mut offer = match self.mcp {
            Some((dir, project)) if !self.store.mcp_refused(&self.session).map_err(|e| format!("collab cannot read the session's MCP refusal: {e}"))? => {
                Some(crate::mcp_tools::offer(&self.live.forward.pool, dir, project, crate::mcp_tools::OPENAI, self.stop))
            }
            _ => None,
        };
        // A withdrawal already took effect during discovery. Its warning
        // must reach the person even if the new offer is not kept.
        if let Some(offer) = &mut offer {
            for notice in offer.notices.drain(..) {
                emit(AgentEvent::McpNotice(notice));
            }
        }
        if self.stop.load(Ordering::Acquire) {
            return Err(String::new());
        }
        let mcp: Vec<Value> = super::super::member::kept_browser(self.specs)
            .into_iter()
            .chain(offer.iter().flat_map(|offer| offer.tools.iter()).map(|(full, tool)| mcp_spec(full, tool)))
            .collect();
        let (instructions, tools) = (self.fresh)(web, &mcp);
        let instructions = crate::runtime::mcp::keep_query_rule(instructions, self.instructions);
        let fresh = Some((instructions, tools)).filter(|(i, t)| i != self.instructions || t.get() != self.specs.get());
        if let Some(user) = next {
            new.push(user.to_owned());
        }
        let prefix = fresh.as_ref().map(|(i, t)| (i.as_str(), t.get()));
        let route = self.login.route();
        let changed = row.is_some() && route != self.history_route;
        if !self
            .store
            .items_set_on(&self.session, &new, prefix, row, changed.then_some(route), Some(self.stop))
            .map_err(|e| format!("collab cannot keep the compaction: {e}"))?
        {
            return Err(String::new());
        }
        if changed {
            self.history_route = route;
        }
        *items = new;
        self.efforts.renew();
        let added = if let Some((i, t)) = fresh {
            use super::super::member::{has_questions, has_task_edits};
            let added = crate::harness::native::prompt::added_tools(self.specs, &t);
            self.tools.keep_capabilities(has_questions(&t), has_task_edits(&t));
            *self.instructions = i;
            self.live.quick_tasks.store(crate::harness::native::prompt::has_quick_tasks(&t), Ordering::Release);
            *self.specs = t;
            added
        } else {
            Vec::new()
        };
        self.auto = true;
        self.estimate = 0;
        emit(AgentEvent::Compacted { auto, before: std::mem::take(&mut self.context), after: 0, summary: Some(summary) });
        if !added.is_empty() {
            emit(AgentEvent::CompactedTools(added));
        }
        if let Some(mut offer) = offer {
            self.tools.report_mcp_changes(&mut offer);
            for note in offer.notes {
                emit(AgentEvent::Text(format!("[collab] {note}\n")));
            }
            if offer.unavailable {
                emit(AgentEvent::Text("[collab] Run /compact to offer unavailable MCP tools again.\n".into()));
            }
        }
        Ok(())
    }

    /// The service refused the web search, `why`: no session of this
    /// sign-in gets it again until a new sign-in, and this one goes on
    /// without it. Says what came of it.
    pub(super) fn web_refused(&mut self, why: &str) -> String {
        if let Some(s) = self.login.sign_in()
            && let Err(e) = self.store.web_refused(&s, why)
        {
            return format!("collab cannot keep the refusal: {e}");
        }
        match self.web_drop() {
            Ok(()) => "This session goes on without it.".to_owned(),
            Err(e) => e,
        }
    }

    /// Takes the MCP tools out of the session's tools, and keeps it so;
    /// what the person reads of it.
    pub(super) fn mcp_drop(&mut self) -> String {
        let kept = super::tools::unmcp(self.specs).map_err(|e| e.to_string()).and_then(|specs| {
            self.store.prompt_mcp_drop(&self.session, self.instructions, specs.get()).map_err(|e| e.to_string())?;
            Ok(specs)
        });
        match kept {
            Ok(specs) => {
                *self.specs = specs;
                "This session goes on without MCP tools.".to_owned()
            }
            Err(e) => format!("collab cannot keep the tools without MCP tools: {e}"),
        }
    }

    /// Takes the web search and its line out of the session's prefix, and
    /// keeps it so.
    fn web_drop(&mut self) -> Result<(), String> {
        let (i, t) = unweb(self.instructions, self.specs);
        self.store.prompt_set(&self.session, &i, Some(t.get())).map_err(|e| format!("collab cannot keep the tools without web_search: {e}"))?;
        (*self.instructions, *self.specs) = (i, t);
        Ok(())
    }
}
