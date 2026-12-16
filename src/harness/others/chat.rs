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

//! One Chat Completions request to an endpoint (`POST /chat/completions`)
//! and its stream read: the answer's text as it comes, then the assistant
//! message whole, as the conversation keeps it, with its tool calls and
//! the tokens it used. An endpoint's own words reach the user only through
//! `endpoint::said`, its keys masked.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::endpoint::{self, Endpoint};
use crate::harness::http;
use crate::runtime::agents::PartialCall;

/// The most bytes of one event of the stream, or of an answer that is not
/// a stream.
const EVENT_MAX: usize = 16 << 20;
/// The most bytes read of an error's body.
const ERROR_MAX: usize = 64 << 10;
/// What a request body ends with to ask for the tokens used; an endpoint
/// that refuses it is asked again without it.
pub const USAGE: &str = r#","stream_options":{"include_usage":true}}"#;

/// What the stream says as it comes.
pub enum Event<'a> {
    /// A piece of the answer's text.
    Text(&'a str),
    /// A piece of the model's reasoning, which only the screen shows.
    Thinking(&'a str),
    /// Something came: no text to show.
    Progress,
    /// A tool call the model writes, by the id the endpoint gave it: what
    /// is whole of its arguments changed.
    Call { id: &'a str, name: &'a str, call: &'a mut PartialCall, first: bool },
    /// The endpoint refused the request with this HTTP status.
    Status(u16),
}

/// A tool call of the model.
#[derive(Debug, PartialEq, Eq)]
pub struct Call {
    pub id: String,
    pub name: String,
    /// As the model wrote them: they may not be JSON.
    pub args: String,
}

/// The tokens a request used, as the endpoint said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

/// An answer whole.
pub struct Answer {
    /// `{"role":"assistant","content":…,"tool_calls":[…]}`: the standard
    /// fields only, as the next request sends it back.
    pub message: Box<RawValue>,
    pub text: String,
    pub calls: Vec<Call>,
    /// None when the endpoint said none.
    pub usage: Option<Usage>,
}

/// Why a request gave no answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Stopped,
    /// The conversation is longer than the model's window.
    Full,
    /// The endpoint refused the tools: its own words, masked.
    Tools(String),
    /// A failure another try may not have: 429, 5xx, a lost connection.
    Again(String),
    /// Any other, as the user reads it.
    Other(String),
}

/// Sends `body`, a streaming request whose tools are there when `tools`,
/// to `endpoint`, and reads the answer; `on` hears it as it comes. A call
/// id the model gives again, or one `taken` says the session has, is made
/// new: a kept call's result is never given for another call.
pub fn stream(
    endpoint: &Endpoint,
    body: &[u8],
    tools: bool,
    taken: &dyn Fn(&str) -> bool,
    stop: &AtomicBool,
    idle: Duration,
    mut on: impl FnMut(Event<'_>),
) -> Result<Answer, Failure> {
    const KEEP: [&str; 1] = ["content-type"];
    let name = endpoint.name.as_str();
    let secret = endpoint.key.secret();
    let url = format!("{}/chat/completions", endpoint.url);
    let bearer = format!("Bearer {secret}");
    let headers = [("Authorization", bearer.as_str()), ("User-Agent", http::USER_AGENT)];
    let failed = |e: http::Error| match e {
        http::Error::Stopped => Failure::Stopped,
        _ if stop.load(Ordering::Relaxed) => Failure::Stopped,
        http::Error::Idle | http::Error::Late => Failure::Again(format!("{name}: the endpoint did not answer in time.")),
        e => Failure::Again(format!("{name}: collab cannot connect to the endpoint: {e}")),
    };
    let mut res = http::post(&url, &headers, body, &KEEP, stop, idle).map_err(failed)?;
    let mut refused = None;
    if matches!(res.status, 400 | 422) {
        let text = res.text(ERROR_MAX).map_err(failed)?;
        let without = std::str::from_utf8(body).ok().and_then(|b| b.strip_suffix(USAGE));
        match without {
            Some(without) if rejects_stream_options(&text) => {
                let without = format!("{without}}}");
                res = http::post(&url, &headers, without.as_bytes(), &KEEP, stop, idle).map_err(failed)?;
            }
            _ => refused = Some(text),
        }
    }
    if !(200..300).contains(&res.status) {
        let text = match refused {
            Some(text) => text,
            None => res.text(ERROR_MAX).map_err(failed)?,
        };
        on(Event::Status(res.status));
        return Err(refusal(endpoint, res.status, &text, tools));
    }
    let json = res.header("content-type").is_some_and(|ct| {
        let ct = ct.to_ascii_lowercase();
        ct.contains("application/json") && !ct.contains("event-stream")
    });
    let mut state = StreamState::default();
    let mut on = |e: Event<'_>| on(e);
    let read = |state: &mut StreamState, data: &[u8], on: &mut dyn FnMut(Event<'_>)| sse_payload(data, endpoint, taken, state, on);
    if json {
        let body = res.text(EVENT_MAX).map_err(failed)?;
        let trimmed = body.trim();
        if !trimmed.starts_with("data:") {
            chunk(trimmed.as_bytes(), endpoint, taken, &mut state, &mut on)?;
            return finish(state, name, taken);
        }
        for line in trimmed.lines() {
            if let Some(d) = line.strip_prefix("data:") {
                let payload = d.strip_prefix(' ').unwrap_or(d).trim();
                if !payload.is_empty() && read(&mut state, payload.as_bytes(), &mut on)? {
                    break;
                }
            }
        }
        return finish(state, name, taken);
    }
    let (mut line, mut data) = (Vec::with_capacity(4 << 10), Vec::with_capacity(4 << 10));
    loop {
        line.clear();
        if !res.line(&mut line).map_err(failed)? {
            if !data.is_empty() {
                read(&mut state, &data, &mut on)?;
            }
            break;
        }
        if stop.load(Ordering::Relaxed) {
            return Err(Failure::Stopped);
        }
        let l = line.strip_suffix(b"\n").unwrap_or(&line);
        let l = l.strip_suffix(b"\r").unwrap_or(l);
        if l.is_empty() {
            if !data.is_empty() {
                let done = read(&mut state, &data, &mut on)?;
                data.clear();
                if done {
                    break;
                }
            }
        } else if let Some(d) = l.strip_prefix(b"data:") {
            let part = d.strip_prefix(b" ").unwrap_or(d);
            // an endpoint that sends no blank line between its events
            if !data.is_empty() && (data == b"[DONE]" || serde_json::from_slice::<Value>(&data).is_ok()) {
                let done = read(&mut state, &data, &mut on)?;
                data.clear();
                if done {
                    break;
                }
            }
            if data.len() + 1 + part.len() > EVENT_MAX {
                return Err(Failure::Other(format!("{name}: an event of the stream is too long.")));
            }
            if !data.is_empty() {
                data.push(b'\n');
            }
            data.extend_from_slice(part);
        }
    }
    finish(state, name, taken)
}

/// A refusal before the stream, as `stream` gives it.
fn refusal(endpoint: &Endpoint, status: u16, text: &str, tools: bool) -> Failure {
    let secret = endpoint.key.secret();
    if matches!(status, 400 | 413 | 422) && is_context_overflow(text) {
        return Failure::Full;
    }
    if tools && is_tool_rejection(status, text) {
        return Failure::Tools(endpoint::said(text, secret));
    }
    let said = endpoint::error_text(&endpoint.name, status, text, secret);
    // 501: the endpoint does not have it, and another try does not change that
    if status == 429 || (status >= 500 && status != 501) { Failure::Again(said) } else { Failure::Other(said) }
}

#[derive(Default, Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    error: Option<ErrorDetail>,
    #[serde(default, deserialize_with = "nullable_string")]
    message: String,
    #[serde(default, deserialize_with = "nullable_string")]
    detail: String,
}

#[derive(Default, Deserialize)]
struct ErrorDetail {
    #[serde(default, deserialize_with = "nullable_string")]
    message: String,
    #[serde(default, deserialize_with = "nullable_string")]
    code: String,
    #[serde(rename = "type", default, deserialize_with = "nullable_string")]
    kind: String,
    #[serde(default, deserialize_with = "nullable_string")]
    param: String,
}

fn nullable_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    match Option::<Value>::deserialize(d)? {
        Some(Value::String(s)) => Ok(s),
        Some(Value::Number(n)) => Ok(n.to_string()),
        _ => Ok(String::new()),
    }
}

fn parse_error_fields(text: &str) -> (String, String, String, String) {
    let parsed: ErrorEnvelope = serde_json::from_str(text).unwrap_or_default();
    if let Some(err) = parsed.error {
        (err.message.to_ascii_lowercase(), err.code.to_ascii_lowercase(), err.kind.to_ascii_lowercase(), err.param.to_ascii_lowercase())
    } else {
        let msg = if !parsed.message.is_empty() {
            parsed.message
        } else if !parsed.detail.is_empty() {
            parsed.detail
        } else {
            text.to_owned()
        };
        (msg.to_ascii_lowercase(), String::new(), String::new(), String::new())
    }
}

fn rejects_stream_options(text: &str) -> bool {
    let (msg, code, _, param) = parse_error_fields(text);
    param.contains("stream_options")
        || param.contains("include_usage")
        || code.contains("stream_options")
        || msg.contains("stream_options")
        || msg.contains("include_usage")
}

fn is_context_overflow(text: &str) -> bool {
    let (msg, code, kind, _) = parse_error_fields(text);
    code == "context_length_exceeded"
        || kind == "context_length_exceeded"
        || msg.contains("context_length_exceeded")
        || msg.contains("maximum context length")
        || msg.contains("context window")
        || msg.contains("prompt is too long")
        || msg.contains("too many tokens")
}

/// Whether a refusal says the model takes no tools: an HTTP 400 or 422
/// whose message (or code) names the tools and says no. A refusal of one
/// tool's schema, or of a call's id or arguments, is no such refusal: the
/// model may take tools.
pub(super) fn is_tool_rejection(status: u16, text: &str) -> bool {
    if !matches!(status, 400 | 422) {
        return false;
    }
    let (msg, code, _, param) = parse_error_fields(text);
    if param.starts_with("tools[") || param.starts_with("tools.") || msg.contains("tools[") || msg.contains("schema") {
        return false;
    }
    if (code.contains("tool") || code.contains("function_call")) && code.contains("support") {
        return true;
    }
    let mentions_tools = msg.contains("tool") || msg.contains("function call") || msg.contains("functions");
    let rejects = msg.contains("not support")
        || msg.contains("unsupported")
        || msg.contains("not allowed")
        || msg.contains("not enabled")
        || msg.contains("not available")
        || msg.contains("cannot use")
        || msg.contains("unrecognized")
        || msg.contains("unknown field")
        || msg.contains("extra inputs");
    mentions_tools && rejects
}

#[derive(Default)]
struct AccumulatedCall {
    index: Option<usize>,
    id: String,
    name: String,
    arguments: String,
    /// What its card shows while the arguments come.
    partial: PartialCall,
    /// Whether its card is open, set once the call has its id and name:
    /// a call whose id `finish` changes opens none, as its card would
    /// not be the finished call's.
    shown: Option<bool>,
}

#[derive(Default)]
struct StreamState {
    text: String,
    calls: Vec<AccumulatedCall>,
    finish_reason: Option<String>,
    usage: Option<Usage>,
    saw_done: bool,
    saw_chunk: bool,
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<ChatUsage>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    delta: Option<Delta>,
    #[serde(default)]
    message: Option<Delta>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<Value>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ToolCallDelta>>,
    #[serde(default)]
    function_call: Option<FunctionDelta>,
}

#[derive(Deserialize)]
struct ToolCallDelta {
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<FunctionDelta>,
}

#[derive(Default, Deserialize)]
struct FunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Default, Deserialize)]
struct ChatUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    prompt_cache_hit_tokens: Option<u64>,
    #[serde(default)]
    prompt_tokens_details: Option<PromptDetails>,
}

#[derive(Default, Deserialize)]
struct PromptDetails {
    #[serde(default)]
    cached_tokens: u64,
}

impl ChatUsage {
    fn into_usage(self) -> Usage {
        let input = self.prompt_tokens.or(self.input_tokens).unwrap_or(0);
        let output = self.completion_tokens.or(self.output_tokens).unwrap_or(0);
        let cached = self.prompt_tokens_details.map_or(0, |d| d.cached_tokens).max(self.prompt_cache_hit_tokens.unwrap_or(0));
        Usage { input, output, cached }
    }
}

/// One event's data; true at `[DONE]`.
fn sse_payload(
    data: &[u8],
    endpoint: &Endpoint,
    taken: &dyn Fn(&str) -> bool,
    state: &mut StreamState,
    on: &mut dyn FnMut(Event<'_>),
) -> Result<bool, Failure> {
    let trimmed = data.trim_ascii();
    if trimmed.is_empty() {
        return Ok(false);
    }
    if trimmed == b"[DONE]" {
        state.saw_done = true;
        state.saw_chunk = true;
        return Ok(true);
    }
    chunk(trimmed, endpoint, taken, state, on)?;
    Ok(false)
}

fn chunk(data: &[u8], endpoint: &Endpoint, taken: &dyn Fn(&str) -> bool, state: &mut StreamState, on: &mut dyn FnMut(Event<'_>)) -> Result<(), Failure> {
    let name = &endpoint.name;
    let chunk: Chunk = serde_json::from_slice(data).map_err(|_| Failure::Other(format!("{name}: the endpoint sent an event that is not valid JSON.")))?;
    state.saw_chunk = true;
    if let Some(err) = chunk.error.filter(|v| !v.is_null()) {
        let raw = err.to_string();
        if is_context_overflow(&raw) {
            return Err(Failure::Full);
        }
        // only an HTTP 400 or 422 says the model takes no tools
        return Err(Failure::Other(format!("{name}: the endpoint failed during the answer: {}", endpoint::said(&raw, endpoint.key.secret()))));
    }
    if let Some(u) = chunk.usage {
        let usage = u.into_usage();
        if usage.input > 0 || usage.output > 0 {
            state.usage = Some(usage);
        }
    }
    let Some(choice) = chunk.choices.iter().find(|c| c.index == 0).or_else(|| chunk.choices.first()) else {
        on(Event::Progress);
        return Ok(());
    };
    // a whole message, not a delta: each of its calls is whole, in its place
    let whole = choice.delta.is_none();
    if let Some(delta) = choice.delta.as_ref().or(choice.message.as_ref()) {
        if let Some(thought) = delta.reasoning_content.as_deref().or(delta.reasoning.as_deref()).filter(|r| !r.is_empty()) {
            on(Event::Thinking(thought));
        }
        match &delta.content {
            Some(Value::String(s)) if !s.is_empty() => {
                state.text.push_str(s);
                on(Event::Text(s));
            }
            Some(Value::Array(parts)) => {
                for t in parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).filter(|t| !t.is_empty()) {
                    state.text.push_str(t);
                    on(Event::Text(t));
                }
            }
            _ => {}
        }
        if let Some(calls) = &delta.tool_calls {
            on(Event::Progress);
            for (n, tc) in calls.iter().enumerate() {
                if whole {
                    let f = tc.function.as_ref();
                    let (name, arguments) = (f.and_then(|f| f.name.clone()).unwrap_or_default(), f.and_then(|f| f.arguments.clone()).unwrap_or_default());
                    state.calls.push(AccumulatedCall { index: Some(n), id: tc.id.clone().unwrap_or_default(), name, arguments, ..Default::default() });
                    continue;
                }
                let at = accumulate_tool_call(&mut state.calls, tc.index, tc.id.as_deref(), tc.function.as_ref());
                // an id a later piece gives is the call's: its card waits for it
                let first = state.calls[at].shown.is_none() && !state.calls[at].id.is_empty() && !state.calls[at].name.is_empty();
                if first {
                    state.calls[at].shown = Some(id_kept(&state.calls[..=at], taken));
                }
                let c = &mut state.calls[at];
                // Do not start in the middle of a content stream: the
                // missing prefix can be the start of a credential.
                if first && c.shown == Some(true) {
                    c.partial.name(&c.name);
                }
                let changed = c.partial.feed(tc.function.as_ref().and_then(|f| f.arguments.as_deref()).unwrap_or_default());
                if c.shown == Some(true) && (changed || first) {
                    on(Event::Call { id: &c.id, name: &c.name, call: &mut c.partial, first });
                }
            }
        }
        if let Some(fc) = &delta.function_call {
            on(Event::Progress);
            accumulate_tool_call(&mut state.calls, Some(0), None, Some(fc));
        }
    }
    if let Some(reason) = choice.finish_reason.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        state.finish_reason = Some(reason.to_owned());
    }
    Ok(())
}

/// Adds a piece of a call to `calls`; the place of its call.
fn accumulate_tool_call(calls: &mut Vec<AccumulatedCall>, index: Option<usize>, id: Option<&str>, function: Option<&FunctionDelta>) -> usize {
    let clean_id = id.map(str::trim).filter(|s| !s.is_empty());
    let pos = match index {
        Some(idx) => calls.iter().position(|c| c.index == Some(idx) && (clean_id.is_none() || c.id.is_empty() || Some(c.id.as_str()) == clean_id)),
        None => match clean_id {
            Some(cid) => calls.iter().position(|c| c.id == cid).or_else(|| calls.iter().rposition(|c| c.id.is_empty() && c.name.is_empty())),
            None => calls.len().checked_sub(1),
        },
    };
    let at = match pos {
        Some(i) => i,
        None => {
            calls.push(AccumulatedCall { index, ..AccumulatedCall::default() });
            calls.len() - 1
        }
    };
    let entry = &mut calls[at];
    if let Some(cid) = clean_id
        && entry.id.is_empty()
    {
        entry.id = cid.to_owned();
    }
    if let Some(func) = function {
        if let Some(name) = func.name.as_deref().filter(|n| !n.is_empty()) {
            if entry.name.is_empty() {
                entry.name = name.to_owned();
            } else if entry.name != name {
                entry.name.push_str(name);
            }
        }
        if let Some(args) = &func.arguments {
            entry.arguments.push_str(args);
        }
    }
    at
}

/// The id `finish` gives call `n`, whose model id is `given`, when `used`
/// says which ids the session and the calls before it hold.
fn call_id(given: &str, n: usize, used: &dyn Fn(&str) -> bool) -> String {
    let given = given.trim();
    let base = if given.is_empty() { format!("call_{}", n + 1) } else { given.to_owned() };
    if used(&base) { (2..).map(|k| format!("{base}_{k}")).find(|id| !used(id)).unwrap_or(base) } else { base }
}

/// Whether the last of `calls` keeps the id the model gave it: `finish`
/// changes it when the session or a call before it holds it. A call
/// before it with no id yet makes it unsure.
fn id_kept(calls: &[AccumulatedCall], taken: &dyn Fn(&str) -> bool) -> bool {
    let mut ids: Vec<String> = Vec::with_capacity(calls.len());
    for (n, c) in calls.iter().enumerate() {
        if c.id.is_empty() {
            return false;
        }
        let id = call_id(&c.id, n, &|id| taken(id) || ids.iter().any(|i| i == id));
        ids.push(id);
    }
    ids.last().is_some_and(|id| calls.last().is_some_and(|c| *id == c.id))
}

/// The answer the stream held, once it ended as an answer ends.
fn finish(state: StreamState, name: &str, taken: &dyn Fn(&str) -> bool) -> Result<Answer, Failure> {
    let failed = |why: &str| Err(Failure::Other(format!("{name}: {why}")));
    if !state.saw_chunk || (!state.saw_done && state.finish_reason.is_none()) {
        return Err(Failure::Again(format!("{name}: the stream ended before the answer did.")));
    }
    if state.finish_reason.as_deref() == Some("content_filter") {
        return failed("the model's content filter stopped the answer.");
    }
    if !state.calls.is_empty() && state.finish_reason.as_deref() == Some("length") {
        return failed("the model ran out of output tokens in a tool call.");
    }
    if state.calls.is_empty() && matches!(state.finish_reason.as_deref(), Some("tool_calls" | "function_call")) {
        return failed("the model said it called a tool but sent no call.");
    }
    let mut calls: Vec<Call> = Vec::with_capacity(state.calls.len());
    for (n, call) in state.calls.into_iter().enumerate() {
        let tool = call.name.trim();
        if tool.is_empty() {
            return failed("the model sent a tool call with no name.");
        }
        let id = call_id(&call.id, n, &|id| taken(id) || calls.iter().any(|c| c.id == id));
        // empty arguments are no arguments; any others go as the model wrote them
        let args = if call.arguments.trim().is_empty() { "{}".to_owned() } else { call.arguments };
        calls.push(Call { id, name: tool.to_owned(), args });
    }
    // no text and no call: nothing to keep, and another try may answer
    if calls.is_empty() && state.text.trim().is_empty() {
        return Err(Failure::Again(format!("{name}: the model sent an empty answer.")));
    }
    let mut message = json!({"role": "assistant", "content": if state.text.is_empty() { Value::Null } else { Value::String(state.text.clone()) }});
    if !calls.is_empty() {
        message["tool_calls"] =
            calls.iter().map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": c.args}})).collect::<Vec<_>>().into();
    }
    let message = RawValue::from_string(message.to_string()).map_err(|_| Failure::Other(format!("{name}: collab cannot keep the answer.")))?;
    Ok(Answer { message, text: state.text, calls, usage: state.usage })
}

#[cfg(test)]
mod tests;
