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

//! Translation between collab's Responses-format conversation items and the
//! OpenAI Chat Completions streaming wire protocol (`/chat/completions`).
//! Server prose is classified privately and never echoed into errors or logs.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use super::responses::{Event, Usage};
use crate::harness::http::{self, Error};
use crate::runtime::agents::RequestState;

const EVENT_MAX: usize = 16 << 20;

pub(crate) const TOOL_REJECTED: &str = "The model or API endpoint rejected tool calling and cannot run Collab tools. Pick a model that supports tool calls.";

pub(crate) struct ChatRequest {
    pub(crate) with_usage: Vec<u8>,
    pub(crate) without_usage: Vec<u8>,
    pub(crate) has_tools: bool,
    pub(crate) mcp_names: Vec<String>,
    pub(crate) call_ids: Vec<String>,
}

#[derive(Deserialize)]
struct StoredItem<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow, default)]
    role: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    call_id: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    name: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    arguments: Option<Cow<'a, str>>,
    #[serde(default)]
    content: Option<Value>,
    #[serde(default)]
    output: Option<Value>,
}

/// Builds a Chat Completions JSON request from `instructions`, stored
/// Responses-style `items`, and `specs`.
pub(crate) fn request(
    model: &str,
    instructions: &str,
    items: &[Box<RawValue>],
    specs: &RawValue,
    tool_choice: &str,
    max_output: Option<u32>,
) -> Result<ChatRequest, &'static str> {
    let mut messages = Vec::with_capacity(items.len() + 1);
    if !instructions.is_empty() {
        messages.push(json!({
            "role": "system",
            "content": instructions,
        }));
    }

    let mut call_ids = Vec::new();
    let mut emitted_call_ids = Vec::new();
    let mut pending_text: Option<String> = None;
    let mut pending_calls: Vec<Value> = Vec::new();
    let mut deferred_images: Vec<String> = Vec::new();

    let flush_assistant = |messages: &mut Vec<Value>, text: &mut Option<String>, calls: &mut Vec<Value>| {
        if text.is_none() && calls.is_empty() {
            return;
        }
        let content = match text.take() {
            Some(t) if !t.is_empty() => Value::String(t),
            _ if calls.is_empty() => Value::String(String::new()),
            _ => Value::Null,
        };
        if calls.is_empty() {
            messages.push(json!({
                "role": "assistant",
                "content": content,
            }));
        } else {
            let tool_calls = std::mem::take(calls);
            messages.push(json!({
                "role": "assistant",
                "content": content,
                "tool_calls": tool_calls,
            }));
        }
    };

    let flush_images = |messages: &mut Vec<Value>, images: &mut Vec<String>| {
        if images.is_empty() {
            return;
        }
        let mut parts = Vec::with_capacity(images.len() + 1);
        parts.push(json!({
            "type": "text",
            "text": "Attached image from view_image:",
        }));
        for url in images.drain(..) {
            parts.push(json!({
                "type": "image_url",
                "image_url": { "url": url },
            }));
        }
        messages.push(json!({
            "role": "user",
            "content": parts,
        }));
    };

    for raw in items {
        let Ok(it) = serde_json::from_str::<StoredItem<'_>>(raw.get()) else {
            continue;
        };
        match (&*it.kind, it.role.as_deref()) {
            ("message", Some("user")) => {
                flush_assistant(&mut messages, &mut pending_text, &mut pending_calls);
                flush_images(&mut messages, &mut deferred_images);
                let text = extract_message_text(it.content.as_ref(), "input_text");
                messages.push(json!({
                    "role": "user",
                    "content": text,
                }));
            }
            ("message", Some("assistant")) => {
                flush_images(&mut messages, &mut deferred_images);
                if !pending_calls.is_empty() {
                    flush_assistant(&mut messages, &mut pending_text, &mut pending_calls);
                }
                let text = extract_message_text(it.content.as_ref(), "output_text");
                match &mut pending_text {
                    Some(existing) => existing.push_str(&text),
                    None => pending_text = Some(text),
                }
            }
            ("function_call", _) => {
                flush_images(&mut messages, &mut deferred_images);
                let id = it.call_id.map(Cow::into_owned).unwrap_or_default();
                let name = it.name.map(Cow::into_owned).unwrap_or_default();
                let args = it.arguments.map(Cow::into_owned).unwrap_or_else(|| "{}".to_owned());
                if !id.is_empty() {
                    if !call_ids.iter().any(|seen| seen == &id) {
                        call_ids.push(id.clone());
                    }
                    emitted_call_ids.push(id.clone());
                }
                pending_calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": if args.trim().is_empty() { "{}" } else { &args },
                    },
                }));
            }
            ("function_call_output", _) => {
                flush_assistant(&mut messages, &mut pending_text, &mut pending_calls);
                let id = it.call_id.map(Cow::into_owned).unwrap_or_default();
                let (content, images) = extract_tool_output(it.output);
                for img in images {
                    deferred_images.push(img);
                }
                if !id.is_empty() && emitted_call_ids.iter().any(|seen| seen == &id) {
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": id,
                        "content": content,
                    }));
                } else {
                    messages.push(json!({
                        "role": "user",
                        "content": content,
                    }));
                }
            }
            _ => {}
        }
    }
    flush_assistant(&mut messages, &mut pending_text, &mut pending_calls);
    flush_images(&mut messages, &mut deferred_images);

    let (chat_tools, mcp_names) = if tool_choice == "none" { (Vec::new(), Vec::new()) } else { translate_tools(specs) };
    let has_tools = !chat_tools.is_empty();

    let mut base = Map::new();
    base.insert("model".into(), Value::String(model.to_owned()));
    base.insert("messages".into(), Value::Array(messages));
    base.insert("stream".into(), Value::Bool(true));
    if has_tools {
        base.insert("tools".into(), Value::Array(chat_tools));
        base.insert("tool_choice".into(), Value::String(tool_choice.to_owned()));
    }
    if let Some(max) = max_output {
        base.insert("max_tokens".into(), Value::Number(max.into()));
    }

    let without_usage = serde_json::to_vec(&base).map_err(|_| "the Chat Completions request is not JSON")?;
    base.insert("stream_options".into(), json!({ "include_usage": true }));
    let with_usage = serde_json::to_vec(&base).map_err(|_| "the Chat Completions request is not JSON")?;

    Ok(ChatRequest { with_usage, without_usage, has_tools, mcp_names, call_ids })
}

fn extract_message_text(content: Option<&Value>, part_kind: &str) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => {
            let mut out = String::new();
            for p in parts {
                let kind = p.get("type").and_then(Value::as_str);
                if (kind == Some(part_kind) || kind == Some("text"))
                    && let Some(t) = p.get("text").and_then(Value::as_str)
                {
                    out.push_str(t);
                }
            }
            out
        }
        _ => String::new(),
    }
}

fn extract_tool_output(output: Option<Value>) -> (String, Vec<String>) {
    match output {
        Some(Value::String(s)) => (s, Vec::new()),
        Some(Value::Array(parts)) => {
            let mut text = String::new();
            let mut images = Vec::new();
            for p in parts {
                match p.get("type").and_then(Value::as_str) {
                    Some("input_image") => {
                        if let Some(url) = p.get("image_url").and_then(Value::as_str).filter(|u| !u.is_empty()) {
                            images.push(url.to_owned());
                        }
                    }
                    _ => {
                        if let Some(t) = p.get("text").and_then(Value::as_str) {
                            text.push_str(t);
                        }
                    }
                }
            }
            if text.is_empty() && !images.is_empty() {
                text = "Image loaded.".to_owned();
            }
            (text, images)
        }
        Some(other) => (other.to_string(), Vec::new()),
        None => (String::new(), Vec::new()),
    }
}

fn translate_tools(specs: &RawValue) -> (Vec<Value>, Vec<String>) {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(specs.get()) else {
        return (Vec::new(), Vec::new());
    };
    let mut out = Vec::new();
    let mut mcp_names = Vec::new();
    for entry in items {
        if entry.get("type").and_then(Value::as_str) == Some("namespace") {
            if let Some(tools) = entry.get("tools").and_then(Value::as_array) {
                for tool in tools {
                    push_chat_tool(tool, &mut out, &mut mcp_names);
                }
            }
        } else {
            push_chat_tool(&entry, &mut out, &mut mcp_names);
        }
    }
    (out, mcp_names)
}

fn push_chat_tool(tool: &Value, out: &mut Vec<Value>, mcp_names: &mut Vec<String>) {
    if tool.get("type").and_then(Value::as_str) != Some("function") {
        return;
    }
    let inner = tool.get("function").unwrap_or(tool);
    let Some(name) = inner.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) else {
        return;
    };
    if name.starts_with("mcp__") {
        mcp_names.push(name.to_owned());
    }
    let mut func = Map::new();
    func.insert("name".into(), Value::String(name.to_owned()));
    if let Some(desc) = inner.get("description").and_then(Value::as_str).filter(|d| !d.is_empty()) {
        func.insert("description".into(), Value::String(desc.to_owned()));
    }
    let params = inner.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
    func.insert("parameters".into(), params);
    out.push(json!({
        "type": "function",
        "function": func,
    }));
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

fn is_tool_rejection(status: u16, text: &str) -> bool {
    if !matches!(status, 400 | 404 | 422 | 501) {
        return false;
    }
    let (msg, code, _, param) = parse_error_fields(text);
    if matches!(param.as_str(), "tools" | "tool_choice" | "functions" | "function_call") || param.starts_with("tools.") || param.starts_with("tools[") {
        return status != 404;
    }
    if code.contains("tool") || code.contains("function_call") {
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
        || msg.contains("extra inputs")
        || msg.contains("no endpoints found")
        || status == 501;
    mentions_tools && rejects
}

fn is_image_rejection(text: &str) -> bool {
    let (msg, code, _, param) = parse_error_fields(text);
    param.contains("image")
        || code.contains("image")
        || msg.contains("image_url")
        || msg.contains("image input")
        || (msg.contains("image") && (msg.contains("not support") || msg.contains("unsupported") || msg.contains("invalid")))
        || (msg.contains("vision") && (msg.contains("not support") || msg.contains("unsupported")))
}

fn classify_http_error(status: u16, text: &str, req: &ChatRequest) -> Error {
    if matches!(status, 400 | 413 | 422) && is_context_overflow(text) {
        return Error::Full;
    }
    if status == 400
        && let Some(mcp_tool) = req.mcp_names.iter().find(|name| text.contains(name.as_str()))
    {
        return Error::Status(400, format!("The OpenAI-compatible endpoint rejected the schema for {mcp_tool}."));
    }
    if req.has_tools && is_tool_rejection(status, text) {
        return Error::Status(status, TOOL_REJECTED.to_owned());
    }
    if matches!(status, 400 | 422) && is_image_rejection(text) {
        return Error::Status(400, "The model or API endpoint rejected an image input.".to_owned());
    }
    let message = match status {
        401 => "The OpenAI-compatible endpoint rejected the API key (HTTP 401).".to_owned(),
        403 => "The OpenAI-compatible endpoint denied access (HTTP 403).".to_owned(),
        404 => "The OpenAI-compatible endpoint returned HTTP 404 (check the base URL and model name).".to_owned(),
        408 | 504 => format!("The OpenAI-compatible endpoint timed out (HTTP {status})."),
        429 => "The OpenAI-compatible endpoint rate-limited the request (HTTP 429).".to_owned(),
        500..=599 => format!("The OpenAI-compatible endpoint failed (HTTP {status})."),
        _ => format!("The OpenAI-compatible endpoint rejected the request (HTTP {status})."),
    };
    Error::Status(status, message)
}

#[derive(Default)]
struct AccumulatedCall {
    index: Option<usize>,
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct StreamState {
    assistant_text: String,
    reasoning_text: String,
    calls: Vec<AccumulatedCall>,
    finish_reason: Option<String>,
    usage: Usage,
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
    #[serde(default)]
    completion_tokens_details: Option<CompletionDetails>,
}

#[derive(Default, Deserialize)]
struct PromptDetails {
    #[serde(default)]
    cached_tokens: u64,
}

#[derive(Default, Deserialize)]
struct CompletionDetails {
    #[serde(default)]
    reasoning_tokens: u64,
}

impl ChatUsage {
    fn into_usage(self) -> Usage {
        let input = self.prompt_tokens.or(self.input_tokens).unwrap_or(0);
        let output = self.completion_tokens.or(self.output_tokens).unwrap_or(0);
        let cached = self.prompt_tokens_details.map_or(0, |d| d.cached_tokens).max(self.prompt_cache_hit_tokens.unwrap_or(0));
        let reasoning = self.completion_tokens_details.map_or(0, |d| d.reasoning_tokens);
        Usage { input, output, cached, reasoning }
    }
}

/// POSTs a streaming Chat Completions request to `url` and emits `responses::Event`
/// items compatible with `turn.rs`.
pub(crate) fn stream(
    url: &str,
    headers: &[(&str, &str)],
    req: &ChatRequest,
    stop: &AtomicBool,
    idle: Duration,
    mut on: impl FnMut(Event<'_>),
) -> Result<Usage, Error> {
    const KEEP: [&str; 1] = ["content-type"];
    let mut res = http::post(url, headers, &req.with_usage, &KEEP, stop, idle)?;
    if matches!(res.status, 400 | 422) {
        let first_err = match res.text(16 << 10) {
            Err(Error::Stopped) => return Err(Error::Stopped),
            r => r.unwrap_or_default(),
        };
        if rejects_stream_options(&first_err) {
            res = http::post(url, headers, &req.without_usage, &KEEP, stop, idle)?;
        } else {
            on(Event::Status(res.status));
            return Err(classify_http_error(res.status, &first_err, req));
        }
    }

    on(Event::Status(res.status));
    if !(200..300).contains(&res.status) {
        let text = match res.text(16 << 10) {
            Err(Error::Stopped) => return Err(Error::Stopped),
            r => r.unwrap_or_default(),
        };
        return Err(classify_http_error(res.status, &text, req));
    }

    let is_json_body =
        res.header("content-type").is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json") && !ct.to_ascii_lowercase().contains("event-stream"));

    let mut state = StreamState::default();
    if is_json_body {
        let body = res.text(EVENT_MAX)?;
        let trimmed = body.trim();
        if !trimmed.starts_with("data:") {
            process_chunk(trimmed.as_bytes(), req, &mut state, &mut on)?;
            return finish_stream(state, req, &mut on);
        }
        for line in trimmed.lines() {
            if let Some(d) = line.strip_prefix("data:") {
                let payload = d.strip_prefix(' ').unwrap_or(d).trim();
                if !payload.is_empty() && process_sse_payload(payload.as_bytes(), req, &mut state, &mut on)? {
                    break;
                }
            }
        }
        return finish_stream(state, req, &mut on);
    }

    let (mut line, mut data) = (Vec::with_capacity(4 << 10), Vec::with_capacity(4 << 10));
    loop {
        line.clear();
        match res.line(&mut line) {
            Ok(true) => {}
            Ok(false) => {
                if !data.is_empty() {
                    let _ = process_sse_payload(&data, req, &mut state, &mut on)?;
                }
                break;
            }
            Err(e) => return Err(e),
        }
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        let l = line.strip_suffix(b"\n").unwrap_or(&line);
        let l = l.strip_suffix(b"\r").unwrap_or(l);
        if l.is_empty() {
            if !data.is_empty() {
                let done = process_sse_payload(&data, req, &mut state, &mut on)?;
                data.clear();
                if done {
                    // Drain any trailing usage chunk before EOF if already buffered, or finish once EOF arrives.
                    // Breaking on [DONE] matches the Chat Completions SSE terminator.
                    break;
                }
            }
        } else if let Some(d) = l.strip_prefix(b"data:") {
            let part = d.strip_prefix(b" ").unwrap_or(d);
            if !data.is_empty() && (data == b"[DONE]" || serde_json::from_slice::<Value>(&data).is_ok()) {
                let done = process_sse_payload(&data, req, &mut state, &mut on)?;
                data.clear();
                if done {
                    break;
                }
            }
            if data.len() + 1 + part.len() > EVENT_MAX {
                return Err(Error::Bad("an event of the stream is too long"));
            }
            if !data.is_empty() {
                data.push(b'\n');
            }
            data.extend_from_slice(part);
        }
    }

    finish_stream(state, req, &mut on)
}

fn process_sse_payload(data: &[u8], req: &ChatRequest, state: &mut StreamState, on: &mut impl FnMut(Event<'_>)) -> Result<bool, Error> {
    let trimmed = trim_ascii(data);
    if trimmed.is_empty() {
        return Ok(false);
    }
    if trimmed == b"[DONE]" {
        state.saw_done = true;
        state.saw_chunk = true;
        return Ok(true);
    }
    process_chunk(trimmed, req, state, on)?;
    Ok(false)
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(bytes.len());
    let end = bytes.iter().rposition(|b| !b.is_ascii_whitespace()).map_or(start, |i| i + 1);
    &bytes[start..end]
}

fn process_chunk(data: &[u8], req: &ChatRequest, state: &mut StreamState, on: &mut impl FnMut(Event<'_>)) -> Result<(), Error> {
    let chunk: Chunk =
        serde_json::from_slice(data).map_err(|_| Error::Failed("The OpenAI-compatible endpoint sent invalid JSON in the response stream.".to_owned()))?;
    state.saw_chunk = true;

    if let Some(err_val) = chunk.error.filter(|v| !v.is_null()) {
        let raw = err_val.to_string();
        if is_context_overflow(&raw) {
            return Err(Error::Full);
        }
        if req.has_tools && is_tool_rejection(400, &raw) {
            return Err(Error::Failed(TOOL_REJECTED.to_owned()));
        }
        return Err(Error::Failed("The OpenAI-compatible endpoint reported an error during the response stream.".to_owned()));
    }

    if let Some(u) = chunk.usage {
        let parsed = u.into_usage();
        if parsed.input > 0 || parsed.output > 0 {
            state.usage = parsed;
        }
    }

    let choice = chunk.choices.iter().find(|c| c.index == 0).or_else(|| chunk.choices.first());
    let Some(choice) = choice else {
        on(Event::RequestState(RequestState::Progress));
        return Ok(());
    };

    if let Some(delta) = choice.delta.as_ref().or(choice.message.as_ref()) {
        if let Some(reasoning) = delta.reasoning_content.as_deref().or(delta.reasoning.as_deref()).filter(|r| !r.is_empty()) {
            state.reasoning_text.push_str(reasoning);
            on(Event::Summary(reasoning));
        }
        match &delta.content {
            Some(Value::String(s)) if !s.is_empty() => {
                state.assistant_text.push_str(s);
                on(Event::Text(s));
            }
            Some(Value::Array(parts)) => {
                for p in parts {
                    if let Some(t) = p.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                        state.assistant_text.push_str(t);
                        on(Event::Text(t));
                    }
                }
            }
            _ => {}
        }
        if let Some(tool_calls) = &delta.tool_calls {
            on(Event::RequestState(RequestState::Progress));
            for tc in tool_calls {
                accumulate_tool_call(&mut state.calls, tc.index, tc.id.as_deref(), tc.function.as_ref());
            }
        }
        if let Some(fc) = &delta.function_call {
            on(Event::RequestState(RequestState::Progress));
            accumulate_tool_call(&mut state.calls, Some(0), None, Some(fc));
        }
    }

    if let Some(reason) = choice.finish_reason.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        state.finish_reason = Some(reason.to_owned());
    }
    Ok(())
}

fn accumulate_tool_call(calls: &mut Vec<AccumulatedCall>, index: Option<usize>, id: Option<&str>, function: Option<&FunctionDelta>) {
    let clean_id = id.map(str::trim).filter(|s| !s.is_empty());
    let pos = match index {
        Some(idx) => calls.iter().position(|c| c.index == Some(idx) && (clean_id.is_none() || c.id.is_empty() || Some(c.id.as_str()) == clean_id)),
        None => match clean_id {
            Some(cid) => calls.iter().position(|c| c.id == cid).or_else(|| calls.iter().rposition(|c| c.id.is_empty() && c.name.is_empty())),
            None => (!calls.is_empty()).then_some(calls.len() - 1),
        },
    };
    let entry = match pos {
        Some(i) => &mut calls[i],
        None => {
            calls.push(AccumulatedCall { index, ..AccumulatedCall::default() });
            let last = calls.len() - 1;
            &mut calls[last]
        }
    };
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
}

fn finish_stream(state: StreamState, req: &ChatRequest, on: &mut impl FnMut(Event<'_>)) -> Result<Usage, Error> {
    if !state.saw_chunk || (!state.saw_done && state.finish_reason.is_none()) {
        return Err(Error::Failed("The OpenAI-compatible stream ended before completing the response.".to_owned()));
    }
    if state.finish_reason.as_deref() == Some("content_filter") {
        return Err(Error::Failed("The model's content filter stopped the response.".to_owned()));
    }
    if !state.calls.is_empty() {
        if state.finish_reason.as_deref() == Some("length") {
            return Err(Error::Failed("The model ran out of output tokens while generating a tool call.".to_owned()));
        }
        if state.finish_reason.is_none() {
            return Err(Error::Failed("The OpenAI-compatible stream ended before completing the tool call.".to_owned()));
        }
    } else if matches!(state.finish_reason.as_deref(), Some("tool_calls" | "function_call")) {
        return Err(Error::Failed("The model signaled a tool call without sending any tool call details.".to_owned()));
    }

    let mut used_ids = req.call_ids.clone();
    let mut validated_calls = Vec::with_capacity(state.calls.len());
    for (idx, call) in state.calls.into_iter().enumerate() {
        let name = call.name.trim().to_owned();
        if name.is_empty() {
            return Err(Error::Failed("The model sent an incomplete tool call without a function name.".to_owned()));
        }
        let args = if call.arguments.trim().is_empty() {
            "{}".to_owned()
        } else {
            match serde_json::from_str::<Value>(&call.arguments) {
                Ok(Value::Object(_)) => call.arguments,
                Ok(_) => return Err(Error::Failed("The model sent tool call arguments that are not a JSON object.".to_owned())),
                Err(_) => return Err(Error::Failed("The model sent an incomplete tool call with truncated JSON arguments.".to_owned())),
            }
        };
        let base_id = if call.id.trim().is_empty() { format!("call_{}", idx + 1) } else { call.id.trim().to_owned() };
        let id = unique_call_id(base_id, &mut used_ids);
        validated_calls.push((id, name, args));
    }

    if !state.reasoning_text.is_empty() {
        let raw = raw_item(&json!({
            "type": "reasoning",
            "summary": [{ "type": "summary_text", "text": state.reasoning_text }],
        }))?;
        on(Event::Item(&raw, None));
    }
    if !state.assistant_text.is_empty() {
        let raw = raw_item(&json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": state.assistant_text }],
        }))?;
        on(Event::Item(&raw, None));
    }
    for (id, name, args) in validated_calls {
        let raw = raw_item(&json!({
            "type": "function_call",
            "call_id": id,
            "name": name,
            "arguments": args,
        }))?;
        on(Event::Item(&raw, None));
    }

    Ok(state.usage)
}

fn unique_call_id(base: String, used: &mut Vec<String>) -> String {
    if !used.iter().any(|seen| seen == &base) {
        used.push(base.clone());
        return base;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}_{n}");
        if !used.iter().any(|seen| seen == &candidate) {
            used.push(candidate.clone());
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

fn raw_item(value: &Value) -> Result<Box<RawValue>, Error> {
    RawValue::from_string(value.to_string()).map_err(|_| Error::Bad("could not serialize Chat Completions item"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_groups_assistant_tool_calls_unwraps_namespace_and_preserves_model_slug() {
        let specs = super::super::turn::specs(
            &[json!({
                "type": "function",
                "name": "read",
                "description": "Read messages.",
                "strict": false,
                "parameters": { "type": "object", "properties": {} }
            })],
            true,
            true,
        );
        let items = vec![
            RawValue::from_string(json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Check files"}]}).to_string()).unwrap(),
            RawValue::from_string(json!({"type": "reasoning", "summary": [{"type": "summary_text", "text": "thinking"}]}).to_string()).unwrap(),
            RawValue::from_string(json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Running ls."}]}).to_string())
                .unwrap(),
            RawValue::from_string(json!({"type": "function_call", "call_id": "call_0", "name": "shell", "arguments": "{\"command\":\"ls\"}"}).to_string())
                .unwrap(),
            RawValue::from_string(json!({"type": "function_call_output", "call_id": "call_0", "output": "exit code: 0\nCargo.toml\n"}).to_string()).unwrap(),
        ];

        let built = request("qwen/qwen3-coder:free", "System brief.", &items, &specs, "auto", None).unwrap();
        assert!(built.has_tools);
        assert_eq!(built.call_ids, vec!["call_0".to_owned()]);
        let body: Value = serde_json::from_slice(&built.with_usage).unwrap();
        assert_eq!(body["model"], "qwen/qwen3-coder:free");
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["tool_choice"], "auto");

        // web_search is stripped and namespace is flattened into Chat Completions function tools.
        let tools = body["tools"].as_array().unwrap();
        let names: Vec<_> = tools.iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["shell", "apply_patch", "view_image", "read"]);
        assert!(tools.iter().all(|t| t["type"] == "function" && t["function"].get("strict").is_none()));

        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0], json!({"role": "system", "content": "System brief."}));
        assert_eq!(messages[1], json!({"role": "user", "content": "Check files"}));
        assert_eq!(
            messages[2],
            json!({
                "role": "assistant",
                "content": "Running ls.",
                "tool_calls": [{
                    "id": "call_0",
                    "type": "function",
                    "function": { "name": "shell", "arguments": "{\"command\":\"ls\"}" }
                }]
            })
        );
        assert_eq!(messages[3], json!({"role": "tool", "tool_call_id": "call_0", "content": "exit code: 0\nCargo.toml\n"}));

        // tool_choice == "none" omits tools and tool_choice completely.
        let no_tools = request("qwen/qwen3-coder:free", "System brief.", &items, &specs, "none", Some(256)).unwrap();
        assert!(!no_tools.has_tools);
        let plain_body: Value = serde_json::from_slice(&no_tools.without_usage).unwrap();
        assert!(plain_body.get("tools").is_none());
        assert!(plain_body.get("tool_choice").is_none());
        assert!(plain_body.get("stream_options").is_none());
        assert_eq!(plain_body["max_tokens"], 256);
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, Vec<String>, Value) {
        use std::io::{BufRead, BufReader, Read};
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let headers: Vec<String> = reader.by_ref().lines().map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
        let len = headers.iter().find_map(|h| h.to_ascii_lowercase().strip_prefix("content-length: ")?.trim().parse::<usize>().ok()).unwrap_or(0);
        if len == 0 {
            return (first, headers, Value::Null);
        }
        let mut body = vec![0u8; len];
        reader.read_exact(&mut body).unwrap();
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        (first, headers, parsed)
    }

    fn write_sse(stream: &mut std::net::TcpStream, chunks: &[&str]) {
        use std::io::Write;
        let mut body = String::new();
        for chunk in chunks {
            body.push_str("data: ");
            body.push_str(chunk);
            body.push_str("\n\n");
        }
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    }

    #[test]
    fn fake_server_streaming_tool_loop_permissions_and_stop_cancellation() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, mpsc};

        use super::super::compatible;
        use crate::harness::{Answer, Kind, Launch, Turn};
        use crate::runtime::agents::AgentEvent;
        use crate::store::Session;

        let home = tempfile::tempdir().unwrap();
        let worktree = tempfile::tempdir().unwrap();
        super::super::models::HOME.set(Some(home.path().to_owned()));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let secret = "compat-secret-key-9876543210";
        let (hold_ready_tx, hold_ready_rx) = mpsc::channel();
        let (hold_done_tx, hold_done_rx) = mpsc::channel();

        let server = std::thread::spawn(move || {
            // 1. GET /v1/models
            let (mut s, _) = listener.accept().unwrap();
            let (first, headers, _) = read_http_request(&mut s);
            assert!(first.starts_with("GET /v1/models "));
            assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {secret}")));
            let catalog = r#"{"data":[{"id":"qwen/qwen3-coder:free","name":"Qwen3 Coder","context_length":131072}]}"#;
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{catalog}", catalog.len()).unwrap();
            drop(s);

            // 2. First POST /v1/chat/completions -> streams text + apply_patch tool call (triggers permission ask in default mode)
            let (mut s, _) = listener.accept().unwrap();
            let (first, headers, body) = read_http_request(&mut s);
            assert!(first.starts_with("POST /v1/chat/completions "));
            assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {secret}")));
            assert!(!headers.iter().any(|h| h.to_ascii_lowercase().starts_with("session-id:")));
            assert!(!headers.iter().any(|h| h.to_ascii_lowercase().starts_with("thread-id:")));
            assert_eq!(body["model"], "qwen/qwen3-coder:free");
            assert_eq!(body["stream"], true);
            assert!(body["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "apply_patch"));

            let patch_args = serde_json::to_string(&json!({
                "patch": "*** Begin Patch\n*** Add File: hello.txt\n+hello from compatible\n*** End Patch"
            }))
            .unwrap();
            let mid = patch_args.len() / 2;
            let (arg_part1, arg_part2) = patch_args.split_at(mid);
            let c1 = json!({"choices":[{"index":0,"delta":{"reasoning_content":"checking tree","content":"Creating "},"finish_reason":null}]}).to_string();
            let c2 = json!({"choices":[{"index":0,"delta":{"content":"hello.txt."},"finish_reason":null}]}).to_string();
            let c3 = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_patch_1","type":"function","function":{"name":"apply_patch","arguments":arg_part1}}]},"finish_reason":null}]}).to_string();
            let c4 = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":arg_part2}}]},"finish_reason":"tool_calls"}]})
                .to_string();
            let c5 = json!({"choices":[],"usage":{"prompt_tokens":420,"completion_tokens":45}}).to_string();
            write_sse(&mut s, &[&c1, &c2, &c3, &c4, &c5, "[DONE]"]);
            drop(s);

            // 3. Second POST /v1/chat/completions -> verifies grouped assistant tool_calls + tool output, calls shell (which user denies)
            let (mut s, _) = listener.accept().unwrap();
            let (_, _, body) = read_http_request(&mut s);
            assert_eq!(body["model"], "qwen/qwen3-coder:free");
            let msgs = body["messages"].as_array().unwrap();
            assert_eq!(msgs[2]["role"], "assistant");
            assert_eq!(msgs[2]["content"], "Creating hello.txt.");
            assert_eq!(msgs[2]["tool_calls"][0]["id"], "call_patch_1");
            assert_eq!(msgs[2]["tool_calls"][0]["function"]["name"], "apply_patch");
            assert_eq!(msgs[3]["role"], "tool");
            assert_eq!(msgs[3]["tool_call_id"], "call_patch_1");
            assert!(msgs[3]["content"].as_str().unwrap().contains("hello.txt"));

            let shell_call = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_sh_1","type":"function","function":{"name":"shell","arguments":"{\"command\":\"rm -f nope.txt\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":510,"completion_tokens":20}}).to_string();
            write_sse(&mut s, &[&shell_call, "[DONE]"]);
            drop(s);

            // 4. Third POST /v1/chat/completions -> sees denied shell result and finishes with plain text
            let (mut s, _) = listener.accept().unwrap();
            let (_, _, body) = read_http_request(&mut s);
            let msgs = body["messages"].as_array().unwrap();
            let last_tool = msgs.last().unwrap();
            assert_eq!(last_tool["role"], "tool");
            assert_eq!(last_tool["tool_call_id"], "call_sh_1");
            assert!(last_tool["content"].as_str().unwrap().contains("shell refused: denied in test"));

            let fin1 =
                json!({"choices":[{"index":0,"delta":{"content":"All done."},"finish_reason":"stop"}],"usage":{"prompt_tokens":560,"completion_tokens":12}})
                    .to_string();
            write_sse(&mut s, &[&fin1, "[DONE]"]);
            drop(s);

            // 5. Fourth POST /v1/chat/completions -> streams first delta and blocks to verify /stop cancellation
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut s);
            let partial = json!({"choices":[{"index":0,"delta":{"content":"Working on long stream..."},"finish_reason":null}]}).to_string();
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {partial}\n\n").unwrap();
            s.flush().unwrap();
            hold_ready_tx.send(()).unwrap();
            let _ = hold_done_rx.recv_timeout(Duration::from_secs(5));
        });

        let stop = AtomicBool::new(false);
        compatible::connect_and_save_in(home.path(), &base_url, secret.into(), &stop).unwrap();

        let paths = crate::platform::paths::Paths::new(home.path().join("data"), home.path().join("sock"));
        paths.make_data().unwrap();
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(crate::runtime::hub::Hub::new(Session::new(db).unwrap()).unwrap());

        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            name: "bob",
            dir: worktree.path(),
            paths: &paths,
            model: Some("compatible/qwen/qwen3-coder:free"),
            effort: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "Test workspace.",
            mode: "default",
            edits: false,
            group: None,
            hub: Some(&hub),
        };
        let mut member = Kind::Compatible.start(&launch, 0, &tx).unwrap().proc;
        member.send("Create hello.txt.", &Turn { model: None, effort: None, planning: false, suggest: None }).unwrap();

        let mut saw_session = String::new();
        let mut saw_thinking = false;
        let mut texts = Vec::new();
        let mut used_events = Vec::new();
        let mut saw_window = 0;
        loop {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap().1 {
                AgentEvent::Session(s) => saw_session = s,
                AgentEvent::Window(w) => saw_window = w,
                AgentEvent::Thinking(t) if t.contains("checking tree") => saw_thinking = true,
                AgentEvent::Text(t) => texts.push(t),
                AgentEvent::Used(u) => used_events.push(u),
                AgentEvent::FileChangeAsk { request_id, .. } => {
                    member.answer(&request_id, Answer::Allow { input: &Value::Null, suggestions: &Value::Null, always: false }).unwrap();
                }
                AgentEvent::Ask { request_id, tool, .. } if tool == "Bash" => {
                    member.answer(&request_id, Answer::Deny("denied in test")).unwrap();
                }
                AgentEvent::TurnEnd { is_error, cost, window, error, .. } => {
                    assert!(!is_error, "{error}");
                    assert_eq!(cost, None);
                    assert_eq!(window, 131_072);
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_session.starts_with("compatible-"), "{saw_session}");
        assert!(saw_thinking);
        assert_eq!(saw_window, 131_072);
        assert_eq!(texts, ["Creating hello.txt.", "All done."]);
        assert_eq!(used_events, [[1, 420, 0, 45], [1, 510, 0, 20], [1, 560, 0, 12]]);
        assert_eq!(std::fs::read_to_string(worktree.path().join("hello.txt")).unwrap(), "hello from compatible\n");
        assert_eq!(hub.api_spend.group().api.requests, 0);

        // Now test /stop interrupting an active stream promptly.
        member.send("Start long task.", &Turn { model: None, effort: None, planning: false, suggest: None }).unwrap();
        hold_ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        loop {
            if let AgentEvent::Delta(d) = rx.recv_timeout(Duration::from_secs(3)).unwrap().1
                && d.contains("Working")
            {
                break;
            }
        }
        let stopped_at = std::time::Instant::now();
        member.interrupt().unwrap();
        loop {
            if let AgentEvent::TurnEnd { error, .. } = rx.recv_timeout(Duration::from_secs(2)).unwrap().1 {
                assert!(error.is_empty(), "unexpected stop error: {error}");
                break;
            }
        }
        assert!(stopped_at.elapsed() < Duration::from_secs(1));
        let _ = hold_done_tx.send(());
        member.kill();
        member.wait();
        server.join().unwrap();
    }

    #[test]
    fn provider_switch_isolates_model_slug_session_credentials_and_spend() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, mpsc};

        use super::super::{api_key, auth, compatible, member, turn};
        use crate::harness::{Kind, Launch, SideAnswer, SideQuestion, Turn};
        use crate::runtime::agents::{Agent, AgentEvent};
        use crate::store::Session;

        let official_home = tempfile::tempdir().unwrap();
        let compat_home = tempfile::tempdir().unwrap();
        super::super::models::HOME.set(Some(compat_home.path().to_owned()));

        // Official OpenAI fake server (/v1/models and /v1/responses).
        let official_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let official_url = format!("http://{}/v1", official_listener.local_addr().unwrap());
        let official_key = "official-openai-key-1111111111";
        let official_server = std::thread::spawn(move || {
            for step in 0..3 {
                let (mut s, _) = official_listener.accept().unwrap();
                let (first, headers, body) = read_http_request(&mut s);
                assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {official_key}")));
                assert!(!headers.iter().any(|h| h.contains("compatible-custom-key")));
                if step == 0 {
                    assert!(first.starts_with("GET /v1/models "));
                    let out = r#"{"data":[{"id":"gpt-5.4"}]}"#;
                    write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len()).unwrap();
                } else {
                    assert!(first.starts_with("POST /v1/responses "));
                    assert_eq!(body["model"], "gpt-5.4");
                    let input_items = body["input"].as_array().unwrap();
                    // Neither run may carry any compatible message history.
                    assert!(!body.to_string().contains("secret compatible message"));
                    assert_eq!(input_items.len(), 2, "expected fresh official conversation: {body}");
                    let out = turn::fake::answer("official reply");
                    write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len()).unwrap();
                }
            }
        });

        // Compatible fake server (/v1/models and /v1/chat/completions).
        let compat_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let compat_url = format!("http://{}/v1", compat_listener.local_addr().unwrap());
        let compat_key = "compatible-custom-key-2222222222";
        let compat_server = std::thread::spawn(move || {
            // 1. GET /v1/models
            let (mut s, _) = compat_listener.accept().unwrap();
            let (first, headers, _) = read_http_request(&mut s);
            assert!(first.starts_with("GET /v1/models "));
            assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {compat_key}")));
            let catalog = r#"{"data":[{"id":"qwen/qwen3-coder:free","context_length":65536}]}"#;
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{catalog}", catalog.len()).unwrap();
            drop(s);

            // 2. POST /v1/chat/completions (turn) + 3. POST /v1/chat/completions (/btw)
            for idx in 0..2 {
                let (mut s, _) = compat_listener.accept().unwrap();
                let (first, headers, body) = read_http_request(&mut s);
                assert!(first.starts_with("POST /v1/chat/completions "));
                assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {compat_key}")));
                assert!(!headers.iter().any(|h| h.contains(official_key)));
                assert_eq!(body["model"], "qwen/qwen3-coder:free");
                assert!(!body.to_string().contains("official prompt"));
                if idx == 0 {
                    assert_eq!(body["messages"].as_array().unwrap().len(), 2, "must not inherit official session items");
                }
                let chunk = json!({"choices":[{"index":0,"delta":{"content":"compatible reply"},"finish_reason":"stop"}],"usage":{"prompt_tokens":80,"completion_tokens":10}}).to_string();
                write_sse(&mut s, &[&chunk, "[DONE]"]);
            }
        });

        let stop = AtomicBool::new(false);
        assert_eq!(
            api_key::check_and_save_at(official_home.path(), api_key::ApiKey::parse(official_key.into()).unwrap(), &official_url, &stop).unwrap(),
            api_key::Checked::Listed
        );
        compatible::connect_and_save_in(compat_home.path(), &compat_url, compat_key.into(), &stop).unwrap();

        let paths = crate::platform::paths::Paths::new(compat_home.path().join("data"), compat_home.path().join("sock"));
        paths.make_data().unwrap();
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(crate::runtime::hub::Hub::new(Session::new(db).unwrap()).unwrap());
        hub.openai_selection.lock().unwrap().test_api = Some(auth::TestApi { url: official_url, home: official_home.path().to_owned(), env: None });

        // Step 1: Run member on official OpenAI.
        let (tx, rx) = mpsc::channel();
        let official_launch = Launch {
            name: "ann",
            dir: compat_home.path(),
            paths: &paths,
            model: Some("openai/gpt-5.4"),
            effort: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "Test.",
            mode: "auto",
            edits: true,
            group: None,
            hub: Some(&hub),
        };
        let mut official_proc = Kind::OpenAi.start(&official_launch, 0, &tx).unwrap().proc;
        official_proc.send("official prompt", &Turn { model: None, effort: None, planning: false, suggest: None }).unwrap();
        let mut official_session = String::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(3)).unwrap().1 {
                AgentEvent::Session(s) => official_session = s,
                AgentEvent::TurnEnd { is_error, error, .. } => {
                    assert!(!is_error, "{error}");
                    break;
                }
                _ => {}
            }
        }
        official_proc.kill();
        official_proc.wait();
        assert!(official_session.starts_with("openai-"));
        assert_eq!(hub.api_spend.group().api.requests, 1);

        // Step 2: Switch Agent state from OpenAI -> Compatible and verify full state reset.
        let mut agent = Agent::new("ann", compat_home.path().to_owned(), Some("ext".into()), Some(official_session.clone()));
        agent.model = Some("openai/gpt-5.4".into());
        agent.harness = Kind::OpenAi;
        agent.tokens = [1, 100, 0, 5];
        agent.context = 105;
        agent.window = 1_050_000;
        agent.reported_usd = Some(0.25);
        agent.api_spent = 0.25;
        agent.side.push(("q".into(), "a".into()));

        agent.set_model(Some("compatible/qwen/qwen3-coder:free".into()), None).unwrap();
        assert_eq!(agent.harness, Kind::Compatible);
        assert_eq!(agent.session, None);
        assert_eq!(agent.origin, None);
        assert_eq!(agent.tokens, [0; 4]);
        assert_eq!(agent.context, 0);
        assert_eq!(agent.window, 0);
        assert_eq!(agent.reported_usd, None);
        assert_eq!(agent.api_spent, 0.0);
        assert!(agent.side.is_empty());

        // Even if an old `openai-...` session were passed to Compatible, start_compatible rejects it and begins `compatible-...`.
        let compat_launch = Launch { model: Some("compatible/qwen/qwen3-coder:free"), session: Some(&official_session), ..official_launch };
        let mut compat_proc = Kind::Compatible.start(&compat_launch, 0, &tx).unwrap().proc;
        compat_proc.send("secret compatible message", &Turn { model: None, effort: None, planning: false, suggest: None }).unwrap();
        let mut compat_session = String::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(3)).unwrap().1 {
                AgentEvent::Session(s) => compat_session = s,
                AgentEvent::TurnEnd { is_error, error, .. } => {
                    assert!(!is_error, "{error}");
                    break;
                }
                _ => {}
            }
        }
        assert!(compat_session.starts_with("compatible-") && compat_session != official_session);

        // Side question (/btw) on Compatible also stays isolated from hub.api_spend and openai_requests.
        let side = SideQuestion { session: &compat_session, active: false, last_reply: "", human: "dev", history: &[], question: "Side check?" };
        let side_ans = (member::COMPATIBLE_FEATURES.side_chat.unwrap().prepare)(&compat_launch, side).unwrap().run(hub.stop_flag(), &stop).unwrap();
        assert!(matches!(side_ans, SideAnswer::Text { text, cost: None, .. } if text == "compatible reply"));
        compat_proc.kill();
        compat_proc.wait();

        // Official spend ledger and openai_requests were completely untouched by Compatible turn + /btw.
        assert_eq!(hub.api_spend.group().api.requests, 1);
        let compat_req_usage = hub.read(|s| s.request_usage(&compat_session, 0)).unwrap();
        assert_eq!(compat_req_usage.1, [0; 4]);

        // Step 3: Switch back Compatible -> OpenAI; official start ignores `compatible-...` session too.
        agent.session = Some(compat_session.clone());
        agent.tokens = [2, 160, 0, 20];
        agent.window = 65_536;
        agent.set_model(Some("openai/gpt-5.4".into()), None).unwrap();
        assert_eq!(agent.harness, Kind::OpenAi);
        assert_eq!(agent.session, None);
        assert_eq!(agent.tokens, [0; 4]);
        assert_eq!(agent.window, 0);

        let back_launch = Launch { session: Some(&compat_session), ..official_launch };
        let mut back_proc = Kind::OpenAi.start(&back_launch, 0, &tx).unwrap().proc;
        back_proc.send("back on official", &Turn { model: None, effort: None, planning: false, suggest: None }).unwrap();
        let mut resumed_official = String::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(3)).unwrap().1 {
                AgentEvent::Session(s) => resumed_official = s,
                AgentEvent::TurnEnd { is_error, error, .. } => {
                    assert!(!is_error, "{error}");
                    break;
                }
                _ => {}
            }
        }
        back_proc.kill();
        back_proc.wait();
        assert!(resumed_official.starts_with("openai-") && resumed_official != compat_session);

        official_server.join().unwrap();
        compat_server.join().unwrap();
    }

    #[test]
    fn tool_rejection_400_incomplete_tool_stream_and_valid_plain_text_responses() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, mpsc};

        use super::super::compatible;
        use crate::harness::{Kind, Launch, Turn};
        use crate::runtime::agents::AgentEvent;
        use crate::store::Session;

        let home = tempfile::tempdir().unwrap();
        let worktree = tempfile::tempdir().unwrap();
        super::super::models::HOME.set(Some(home.path().to_owned()));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let secret = "sk-compat-top-secret-never-leak-778899";

        let server = std::thread::spawn(move || {
            // 1. GET /v1/models
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut s);
            let catalog = r#"{"data":[{"id":"plain/no-tools"},{"id":"coder/stream"}]}"#;
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{catalog}", catalog.len()).unwrap();
            drop(s);

            // 2. Turn 1: HTTP 400 rejecting tools (echoing secret in server message!)
            let (mut s, _) = listener.accept().unwrap();
            let (_, _, body) = read_http_request(&mut s);
            assert!(body.get("tools").is_some());
            let err_body = format!(
                r#"{{"error":{{"message":"Model plain/no-tools does not support tool calling for key {secret}","type":"invalid_request_error","param":"tools"}}}}"#
            );
            write!(
                s,
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
                err_body.len()
            )
            .unwrap();
            drop(s);

            // 3. Turn 2: Incomplete tool stream (truncated JSON arguments + [DONE])
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut s);
            let bad_args = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"shell","arguments":"{\"command\":\"touch should_not_exist"}}]},"finish_reason":"tool_calls"}]}).to_string();
            write_sse(&mut s, &[&bad_args, "[DONE]"]);
            drop(s);

            // 4. Turn 3: Incomplete tool stream (stream cut mid-tool-call with no finish_reason and no [DONE])
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut s);
            let cut_call = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c2","type":"function","function":{"name":"shell","arguments":"{\"command\":\"touch cut_file\"}"}}]},"finish_reason":null}]}).to_string();
            write_sse(&mut s, &[&cut_call]);
            drop(s);

            // 5. Turn 4: Server rejects stream_options on 400 -> automatic retry without stream_options -> valid plain-text response succeeds!
            let (mut s, _) = listener.accept().unwrap();
            let (_, _, first_try) = read_http_request(&mut s);
            assert!(first_try.get("stream_options").is_some());
            let reject_opts = r#"{"error":{"message":"Extra inputs are not permitted: stream_options","param":"stream_options"}}"#;
            write!(
                s,
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reject_opts}",
                reject_opts.len()
            )
            .unwrap();
            drop(s);

            let (mut s, _) = listener.accept().unwrap();
            let (_, _, second_try) = read_http_request(&mut s);
            assert!(second_try.get("stream_options").is_none());
            let plain1 = json!({"choices":[{"index":0,"delta":{"content":"Plain text "},"finish_reason":null}]}).to_string();
            let plain2 = json!({"choices":[{"index":0,"delta":{"content":"response is valid."},"finish_reason":"stop"}]}).to_string();
            write_sse(&mut s, &[&plain1, &plain2, "[DONE]"]);
        });

        let stop = AtomicBool::new(false);
        compatible::connect_and_save_in(home.path(), &base_url, secret.into(), &stop).unwrap();

        let paths = crate::platform::paths::Paths::new(home.path().join("data"), home.path().join("sock"));
        paths.make_data().unwrap();
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(crate::runtime::hub::Hub::new(Session::new(db).unwrap()).unwrap());

        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            name: "bob",
            dir: worktree.path(),
            paths: &paths,
            model: Some("compatible/plain/no-tools"),
            effort: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "Test.",
            mode: "auto",
            edits: true,
            group: None,
            hub: Some(&hub),
        };
        let mut member = Kind::Compatible.start(&launch, 0, &tx).unwrap().proc;
        let run_turn = |member: &mut Box<dyn crate::harness::Harness>, prompt: &str| -> (bool, String, Vec<String>, usize) {
            member.send(prompt, &Turn { model: None, effort: None, planning: false, suggest: None }).unwrap();
            let mut texts = Vec::new();
            let mut tool_uses = 0;
            loop {
                match rx.recv_timeout(Duration::from_secs(3)).unwrap().1 {
                    AgentEvent::Text(t) => texts.push(t),
                    AgentEvent::ToolUse { .. } => tool_uses += 1,
                    AgentEvent::TurnEnd { is_error, error, .. } => return (is_error, error, texts, tool_uses),
                    _ => {}
                }
            }
        };

        // Case 1: HTTP 400 tool rejection -> clear, secret-free error.
        let (is_err, err, _, tools_ran) = run_turn(&mut member, "Try a tool-less model");
        assert!(is_err);
        assert!(err.contains("rejected tool calling"), "{err}");
        assert!(!err.contains(secret), "leaked secret: {err}");
        assert_eq!(tools_ran, 0);

        // Case 2: Truncated tool-call JSON arguments -> clear error, no command run.
        member.set_model(Some("compatible/coder/stream")).unwrap();
        let (is_err, err, _, tools_ran) = run_turn(&mut member, "Truncated tool call");
        assert!(is_err);
        assert!(err.contains("incomplete tool call"), "{err}");
        assert!(!err.contains(secret));
        assert_eq!(tools_ran, 0);
        assert!(!worktree.path().join("should_not_exist").exists());

        // Case 3: Stream cut mid-tool-call without finish_reason -> clear error, no command run.
        let (is_err, err, _, tools_ran) = run_turn(&mut member, "Cut tool stream");
        assert!(is_err);
        assert!(err.contains("before completing"), "{err}");
        assert_eq!(tools_ran, 0);
        assert!(!worktree.path().join("cut_file").exists());

        // Case 4: Valid plain-text response (with stream_options retry) -> succeeds cleanly!
        let (is_err, err, texts, tools_ran) = run_turn(&mut member, "Just answer in plain text");
        assert!(!is_err, "plain text must not fail: {err}");
        assert!(err.is_empty());
        assert_eq!(texts, ["Plain text response is valid."]);
        assert_eq!(tools_ran, 0);

        member.kill();
        member.wait();
        server.join().unwrap();
    }

    #[test]
    fn reported_window_drives_auto_compaction_and_unknown_window_stays_zero() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, mpsc};

        use super::super::compatible;
        use crate::harness::{Kind, Launch, Turn};
        use crate::runtime::agents::AgentEvent;
        use crate::store::Session;

        let home = tempfile::tempdir().unwrap();
        let worktree = tempfile::tempdir().unwrap();
        super::super::models::HOME.set(Some(home.path().to_owned()));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());

        let server = std::thread::spawn(move || {
            // 1. GET /v1/models: one model with small 10000-token window, one with unknown window.
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut s);
            let catalog = r#"{"data":[{"id":"small/coder:10k","context_length":10000},{"id":"unknown/window-model"}]}"#;
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{catalog}", catalog.len()).unwrap();
            drop(s);

            // 2. Turn 1 on small/coder:10k -> reports 9100 + 100 = 9200 tokens (>= 90% of 10000 = 9000)
            let (mut s, _) = listener.accept().unwrap();
            let (_, _, body) = read_http_request(&mut s);
            assert_eq!(body["model"], "small/coder:10k");
            assert!(body.get("tools").is_some());
            let c1 = json!({"choices":[{"index":0,"delta":{"content":"First answer near window limit."},"finish_reason":"stop"}],"usage":{"prompt_tokens":9100,"completion_tokens":100}}).to_string();
            write_sse(&mut s, &[&c1, "[DONE]"]);
            drop(s);

            // 3. Turn 2 on small/coder:10k -> triggers automatic pre-turn compaction (no tools sent!)
            let (mut s, _) = listener.accept().unwrap();
            let (_, _, compact_body) = read_http_request(&mut s);
            assert_eq!(compact_body["model"], "small/coder:10k");
            assert!(compact_body.get("tools").is_none(), "compaction on compatible omits tool schemas");
            let sum_chunk = json!({"choices":[{"index":0,"delta":{"content":"Summary: earlier turn finished."},"finish_reason":"stop"}],"usage":{"prompt_tokens":9200,"completion_tokens":30}}).to_string();
            write_sse(&mut s, &[&sum_chunk, "[DONE]"]);
            drop(s);

            // 4. Turn 2's actual user turn after compaction -> carries summary in messages
            let (mut s, _) = listener.accept().unwrap();
            let (_, _, after_compact) = read_http_request(&mut s);
            assert!(after_compact.to_string().contains("Summary: earlier turn finished."));
            let c2 = json!({"choices":[{"index":0,"delta":{"content":"Second answer after compaction."},"finish_reason":"stop"}],"usage":{"prompt_tokens":400,"completion_tokens":20}}).to_string();
            write_sse(&mut s, &[&c2, "[DONE]"]);
            drop(s);

            // 5. Turn on unknown/window-model with NO usage reported -> window stays 0, cost None, no Used emitted
            let (mut s, _) = listener.accept().unwrap();
            let (_, _, mystery_body) = read_http_request(&mut s);
            assert_eq!(mystery_body["model"], "unknown/window-model");
            let c3 = json!({"choices":[{"index":0,"delta":{"content":"Answer without usage or window."},"finish_reason":"stop"}]}).to_string();
            write_sse(&mut s, &[&c3, "[DONE]"]);
        });

        let stop = AtomicBool::new(false);
        compatible::connect_and_save_in(home.path(), &base_url, "local".into(), &stop).unwrap();

        let paths = crate::platform::paths::Paths::new(home.path().join("data"), home.path().join("sock"));
        paths.make_data().unwrap();
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(crate::runtime::hub::Hub::new(Session::new(db).unwrap()).unwrap());

        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            name: "bob",
            dir: worktree.path(),
            paths: &paths,
            model: Some("compatible/small/coder:10k"),
            effort: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "Test.",
            mode: "auto",
            edits: true,
            group: None,
            hub: Some(&hub),
        };
        let mut member = Kind::Compatible.start(&launch, 0, &tx).unwrap().proc;

        // Turn 1: fills 9200 / 10000 tokens.
        member.send("First prompt", &Turn { model: None, effort: None, planning: false, suggest: None }).unwrap();
        let mut reported_window = 0;
        loop {
            match rx.recv_timeout(Duration::from_secs(3)).unwrap().1 {
                AgentEvent::Window(w) => reported_window = w,
                AgentEvent::TurnEnd { is_error, window, cost, error, .. } => {
                    assert!(!is_error, "{error}");
                    assert_eq!(window, 10_000);
                    assert_eq!(cost, None);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(reported_window, 10_000);

        // Turn 2: auto-compacts before sending the second user turn!
        member.send("Second prompt", &Turn { model: None, effort: None, planning: false, suggest: None }).unwrap();
        let mut compacted_before = None;
        loop {
            match rx.recv_timeout(Duration::from_secs(3)).unwrap().1 {
                AgentEvent::Compacted { auto: true, before, .. } => compacted_before = Some(before),
                AgentEvent::TurnEnd { is_error, error, .. } => {
                    assert!(!is_error, "{error}");
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(compacted_before, Some(9200));
        member.kill();
        member.wait();

        // Unknown window & omitted usage: never fabricates window, cost, or zero-token usage events.
        let mystery_launch = Launch { model: Some("compatible/unknown/window-model"), ..launch };
        let mut mystery = Kind::Compatible.start(&mystery_launch, 1, &tx).unwrap().proc;
        mystery.send("Mystery prompt", &Turn { model: None, effort: None, planning: false, suggest: None }).unwrap();
        let mut saw_any_window = false;
        let mut saw_any_used = false;
        let mut saw_any_context = false;
        loop {
            match rx.recv_timeout(Duration::from_secs(3)).unwrap().1 {
                AgentEvent::Window(_) => saw_any_window = true,
                AgentEvent::Used(_) => saw_any_used = true,
                AgentEvent::Context(..) => saw_any_context = true,
                AgentEvent::TurnEnd { is_error, cost, window, error, .. } => {
                    assert!(!is_error, "{error}");
                    assert_eq!(cost, None);
                    assert_eq!(window, 0);
                    break;
                }
                _ => {}
            }
        }
        assert!(!saw_any_window, "must not fabricate a context window");
        assert!(!saw_any_used, "must not fabricate zero-token usage");
        assert!(!saw_any_context, "must not fabricate context token count");
        mystery.kill();
        mystery.wait();
        server.join().unwrap();
    }
}
