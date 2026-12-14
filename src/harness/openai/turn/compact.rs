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

/// How much of the user's latest messages a compaction keeps before its
/// summary, in bytes: codex's 20K tokens (COMPACT_USER_MESSAGE_MAX_TOKENS),
/// at 4 bytes a token.
pub(super) const RETAINED: usize = 20_000 * 4;

/// What a compaction asks the model for, after the conversation: codex's
/// summarization prompt, in STE.
pub(super) const SUMMARIZE: &str = "Write a summary of this conversation for the model that continues the work. Include the task, the decisions, the constraints and the user's preferences. Include the work that is done, the work that is not done and the next steps. Include the file paths, commands and data that the next model needs. Do not call tools.";

/// What starts the user message that holds a compaction's summary: codex's
/// SUMMARY_PREFIX, in STE.
pub(in crate::harness::openai) const SUMMARY: &str =
    "This is a summary of the earlier conversation. Another model wrote it. The earlier messages were removed.";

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

/// A copy of `items` with each image output (view_image) the service has
/// not taken yet in place of a text that says the service refused it for
/// `why`; none if they hold no such image. An item of the model shows the
/// service took each item before it.
pub(super) fn unseen(items: &[Box<RawValue>], why: &str) -> Option<Vec<Box<RawValue>>> {
    #[derive(Deserialize)]
    struct Out<'a> {
        #[serde(rename = "type")]
        kind: Cow<'a, str>,
        #[serde(default, borrow)]
        role: Option<Cow<'a, str>>,
        #[serde(default, borrow)]
        call_id: Option<Cow<'a, str>>,
        #[serde(default)]
        output: Option<Vec<serde::de::IgnoredAny>>,
    }
    let mut new = None;
    for (i, raw) in items.iter().enumerate().rev() {
        let Ok(o) = serde_json::from_str::<Out>(raw.get()) else { continue };
        if o.kind == "reasoning" || o.kind == "function_call" || o.role.as_deref() == Some("assistant") {
            break;
        }
        if o.kind != "function_call_output" || o.output.is_none() {
            continue;
        }
        let text = format!("view_image refused: the model's service refused the image ({why}).");
        let out = new.get_or_insert_with(|| items.to_vec());
        out[i] = item(&serde_json::json!({"type": "function_call_output", "call_id": o.call_id, "output": text}));
    }
    new
}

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
        let req = Request {
            model: set.model,
            input: Input { instructions: self.instructions, items: &input },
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
        let (got, row, _) = self.request("transition", set, Payload::Responses(&body), |event| {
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
        let summary =
            item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": format!("{SUMMARY}\n{summary}")}]}));
        let new = retained(self.store, items, summary);
        let session = super::super::member::new_session();
        let route = self.login.route();
        if let Err(e) =
            self.store.rotate_openai_session(self.name, &self.session, &session, &new, (self.instructions.as_str(), self.specs.get()), row, route, self.stop)
        {
            return Err(if self.stop.load(Ordering::Relaxed) { String::new() } else { format!("Collab could not keep the conversation summary: {e}") });
        }
        self.session = Cow::Owned(session);
        self.history_route = route;
        *items = new;
        self.estimate = 0;
        emit(AgentEvent::Session(self.session.to_string()));
        emit(AgentEvent::Compacted { auto: true, before: std::mem::take(&mut self.context), after: 0 });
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
        // why a copy without the new images is sent
        let mut refused: Option<String> = None;
        // the summary, and its request's row: the one items_set marks kept,
        // none when that row was lost (no other row is marked)
        let (summary, row) = loop {
            let (list, at) = match short.as_mut() {
                Some((s, _)) => (s, 0),
                None => (&mut *items, from),
            };
            list.push(ask.clone());
            let (responses_body, chat_req);
            let payload = if self.login.route() == Route::Compatible {
                let built = super::super::chat::request(set.model, self.instructions, &list[at..], self.specs, "none", None);
                list.pop();
                chat_req = built.map_err(|e| format!("the compaction's request: {e}"))?;
                Payload::Chat(&chat_req)
            } else {
                let req = Request {
                    model: set.model,
                    input: Input { instructions: self.instructions, items: &list[at..] },
                    tools: self.specs,
                    tool_choice: "auto",
                    parallel_tool_calls: false,
                    reasoning: Reasoning { effort: set.effort, summary: "auto" },
                    store: false,
                    stream: true,
                    include: ["reasoning.encrypted_content"],
                    prompt_cache_key: &self.session,
                    max_output_tokens: None,
                };
                let body = serde_json::to_vec(&req);
                list.pop();
                responses_body = body.map_err(|e| format!("the compaction's request: {e}"))?;
                Payload::Responses(&responses_body)
            };
            // the last message's text, as codex's last assistant message,
            // and whether the model called a tool in its place
            let (mut summary, mut called) = (None, false);
            let (got, row, limits) = self.request("compact", set, payload, |e| match e {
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
            match got {
                Ok(usage) => {
                    if self.login.route() == Route::Compatible && (usage.input > 0 || usage.output > 0) {
                        emit(AgentEvent::Used([1, usage.input, usage.cached, usage.output]));
                    }
                }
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
                Err(Error::Status(400, body)) if has_web(self.specs) && responses::for_web(&body) => {
                    let why = format!("HTTP 400: {body}");
                    return Err(format!("the compaction: web_search refused: {why}. {}", self.web_refused(&why)));
                }
                // as the turn does: a copy without the new images goes once;
                // the summary keeps no output, so nothing else changes
                Err(Error::Status(400, body)) if refused.is_none() && self.no_images.is_none() && responses::for_images(&body) => {
                    let why = format!("HTTP 400: {body}");
                    let sent = match &short {
                        Some((s, _)) => &s[..],
                        None => &items[from..],
                    };
                    let Some(copy) = unseen(sent, &why) else {
                        return Err(format!("the compaction: {why}"));
                    };
                    short = Some((copy, short.as_ref().map_or(0, |(_, cut)| *cut)));
                    refused = Some(why);
                    continue;
                }
                Err(e) => return Err(format!("the compaction: {e}")),
            }
            if let Some(why) = refused.take() {
                *self.no_images = Some(format!("the model's service refused an image in this session ({why})"));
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
        let summary =
            item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": format!("{SUMMARY}\n{summary}")}]}));
        let mut new = retained(self.store, &items[from..], summary);
        // the next request's prefix is new anyway: it takes the
        // instructions and tools as they are now, kept with the items or
        // neither
        let web = web_offer(self.store, self.login.sign_in().as_deref(), &self.session);
        let fresh = Some((self.fresh)(web, &mcp_specs(self.specs))).filter(|(i, t)| i != self.instructions || t.get() != self.specs.get());
        if let Some(user) = next {
            new.push(user.to_owned());
        }
        let prefix = fresh.as_ref().map(|(i, t)| (i.as_str(), t.get()));
        let route = self.login.route();
        let changed = row.is_some() && route != self.history_route;
        self.store.items_set_on(&self.session, &new, prefix, row, changed.then_some(route)).map_err(|e| format!("collab cannot keep the compaction: {e}"))?;
        if changed {
            self.history_route = route;
        }
        *items = new;
        if let Some((i, t)) = fresh {
            *self.instructions = i;
            *self.specs = t;
        }
        self.auto = true;
        self.estimate = 0;
        emit(AgentEvent::Compacted { auto, before: std::mem::take(&mut self.context), after: 0 });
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
        let (i, t) = (self.fresh)(has_web(self.specs), &[]);
        match self.store.prompt_set(&self.session, &i, Some(t.get())) {
            Ok(()) => {
                (*self.instructions, *self.specs) = (i, t);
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
