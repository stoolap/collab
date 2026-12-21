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

//! A client of an MCP server: Streamable HTTP, or a local command over
//! stdio (`stdio`); protocol `2025-11-25` only, tools only. It knows no
//! provider: a server's name, address and token come in, its tools or a
//! call's result go out.
//!
//! Each `discover`, and each call to a remote server, is a session of
//! its own: `initialize`, `notifications/initialized`, then the one
//! request. A local server's calls go to a process kept for the member
//! (`procs`): one handshake, each request a new id. No redirect is
//! followed, and nothing the server sends reaches an error but its
//! status and, cleaned and cut, a JSON-RPC error's message.

use std::fmt;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http;

/// The protocol version this client speaks.
pub const PROTOCOL: &str = "2025-11-25";
/// The longest name a model's function may have: `mcp__<server>__<tool>`.
pub const NAME_MAX: usize = 64;

/// How a Claude Code member's model names a tool that collab's own
/// server lists: `mcp__collab__<server>__<tool>`.
pub const COLLAB: &str = "mcp__collab__";

/// Whether `tool`, as the member's program names it, is a person's MCP
/// tool that collab's server lists: `mcp__collab__<server>__<tool>`.
/// None of collab's own tool names has `__` (a test checks it).
pub(crate) fn is_forwarded(tool: &str) -> bool {
    tool.strip_prefix(COLLAB).is_some_and(|rest| rest.contains("__"))
}

pub(crate) const ASK_FALLBACK: &str = "Use post to ask the user.";
pub(crate) const CHANGE_NOTICE: &str = "mcp-tools-changed";

/// A remote server's unapproved definitions, independent of the member.
#[derive(Debug)]
pub(crate) struct ToolChange {
    pub(crate) registration: String,
    pub(crate) digest: String,
    pub(crate) body: String,
}

/// Whether `tool` of `server`, named `{ns}{server}__{tool}` on a
/// platform, fits in `NAME_MAX`.
pub fn fits(ns: &str, server: &str, tool: &str) -> bool {
    ns.len() + server.len() + "__".len() + tool.len() <= NAME_MAX
}
const DESCRIPTION_MAX: usize = 4 << 10;
const SCHEMA_MAX: usize = 16 << 10;
const RESULT_MAX: usize = 64 << 10;
pub(crate) const BODY_MAX: usize = 4 << 20;
const MESSAGE_MAX: usize = 512;
/// The specification sets no length; servers send signed or encrypted
/// ids (Microsoft Learn: 217 bytes). Each request sends it back as a
/// header, and 4 KiB is half the 8 KiB header line most servers take.
const SESSION_MAX: usize = 4 << 10;
const PAGES_MAX: usize = 10;
pub(crate) const TOOLS_MAX: usize = 128;
/// The most SSE events one request's answer may carry.
const EVENTS_MAX: usize = 1000;
/// The longest a server may send nothing.
const IDLE: Duration = Duration::from_secs(60);
/// The longest a `discover` or a `call` may take in all.
pub(crate) const TOTAL: Duration = Duration::from_secs(300);
/// The first `tools/list` request's id, after `initialize`'s 1.
const LIST_ID: u64 = 2;
/// A call's id, as the recorded exchanges have it. The `tools/list`
/// before a call goes from the id after it, so no id is used twice.
const CALL_ID: u64 = 3;

/// A tool as the server describes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

/// A tool the server offered that this client does not take.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    /// Its name, cleaned and cut.
    pub name: String,
    pub why: &'static str,
}

/// What `discover` found.
#[derive(Debug, Default)]
pub struct Discovery {
    pub tools: Vec<Tool>,
    pub refused: Vec<Refused>,
}

/// A tool call's result: its text, and whether the tool said it failed.
#[derive(Debug, PartialEq)]
pub struct CallResult {
    pub text: String,
    pub is_error: bool,
}

/// Why a request to a server failed.
#[derive(Debug, PartialEq)]
pub enum Why {
    Stopped,
    /// The server sent nothing for `IDLE`.
    Idle,
    /// The request took longer than `TOTAL`, or its answer had too many
    /// events or bytes.
    TooLong,
    Redirect(u16),
    Status(u16),
    /// The server no longer knows the session (HTTP 404).
    Expired,
    /// The server's session id has this many bytes, more than `SESSION_MAX`.
    SessionLong(usize),
    /// The server speaks another protocol version, cleaned and cut.
    Version(String),
    /// The address may not be used.
    Address(&'static str),
    /// The answer was not MCP as this client reads it.
    Protocol(&'static str),
    /// The server's JSON-RPC error, its message cleaned and cut.
    Rpc {
        code: i64,
        message: String,
    },
    /// The connection failed.
    Io(std::io::ErrorKind),
    /// A local server's command could not start.
    Start(std::io::ErrorKind),
    /// The server no longer offers the tool as it was approved.
    Changed,
    /// A check before the call is sent refused it: the caller's last
    /// check, or a local server's working directory.
    Refused(String),
}

/// A failure, by the server's name.
#[derive(Debug, PartialEq)]
pub struct Error {
    pub server: String,
    pub why: Why,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.server)?;
        match &self.why {
            Why::Stopped => f.write_str("stopped"),
            Why::Idle => f.write_str("the server sent nothing for too long"),
            Why::TooLong => f.write_str("the server's answer took too long or was too large"),
            Why::Redirect(code) => write!(f, "HTTP {code}; the redirect was not followed"),
            Why::Status(code) => write!(f, "HTTP {code}"),
            Why::Expired => f.write_str("the server ended the session"),
            Why::SessionLong(n) => write!(f, "the server's session id has {n} bytes; collab takes at most {SESSION_MAX}"),
            Why::Version(v) => write!(f, "the server speaks protocol {v}; collab speaks only {PROTOCOL}"),
            Why::Address(why) => f.write_str(why),
            Why::Protocol(why) => f.write_str(why),
            Why::Rpc { code, message } => write!(f, "error {code}: {message}"),
            Why::Io(kind) => write!(f, "the connection failed: {kind}"),
            Why::Start(kind) => write!(f, "the command could not start: {kind}"),
            Why::Changed => f.write_str("the server changed the tool since the person approved it. To approve it again, remove the server and add it back"),
            Why::Refused(why) => f.write_str(why),
        }
    }
}

impl From<http::Error> for Why {
    fn from(e: http::Error) -> Self {
        match e {
            http::Error::Stopped => Why::Stopped,
            http::Error::Idle => Why::Idle,
            http::Error::Late => Why::TooLong,
            http::Error::Io(e) => Why::Io(e.kind()),
            http::Error::Bad(why) => Why::Protocol(why),
            // `send` gives none of the rest
            _ => Why::Protocol("the server's answer was not read"),
        }
    }
}

/// Whether `url` may be a server's address: https, or http to a
/// loopback IP only; no user name, query or fragment.
pub fn check_address(url: &str) -> Result<(), &'static str> {
    // the whole address: with no path, `split` reads a query as the host's
    if url.contains('?') {
        return Err("an address with a query");
    }
    if url.contains('#') {
        return Err("an address with a fragment");
    }
    let (secure, _, host, _, _) = http::split(url).map_err(|e| match e {
        http::Error::Bad(why) => why,
        _ => "not a url",
    })?;
    // a name, even localhost, is looked up: only an IP is surely this machine
    let loopback = host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !secure && !loopback {
        return Err("an http address to other than a loopback IP; use https");
    }
    Ok(())
}

/// The server's tools, each checked: a name `mcp__<server>__<tool>`
/// longer than `NAME_MAX`, or a description or schema over its size, is
/// refused whole, not cut.
pub fn discover(server: &str, url: &str, token: Option<&str>, stop: &AtomicBool) -> Result<Discovery, Error> {
    discover_within(server, url, token, stop, TOTAL)
}

pub(crate) fn discover_within(server: &str, url: &str, token: Option<&str>, stop: &AtomicBool, limit: Duration) -> Result<Discovery, Error> {
    let fail = |why| Error { server: server.to_owned(), why };
    check_address(url).map_err(|why| fail(Why::Address(why)))?;
    let mut http = Http::new(url, token, stop, limit);
    let tools = list(&mut |body| http.exchange(body), LIST_ID).map_err(fail)?;
    Ok(check_tools(server, tools))
}

/// `discover` of a local server: its process runs for the listing only.
pub fn discover_stdio(server: &str, launch: &stdio::Launch, stop: &AtomicBool) -> Result<Discovery, Error> {
    discover_stdio_within(server, launch, stop, IDLE, TOTAL)
}

pub(crate) fn discover_stdio_within(server: &str, launch: &stdio::Launch, stop: &AtomicBool, idle: Duration, total: Duration) -> Result<Discovery, Error> {
    let fail = |why| Error { server: server.to_owned(), why };
    let limits = stdio::Limits { stop, idle, until: Instant::now() + total };
    let mut process = stdio::Process::start(launch, &limits).map_err(fail)?;
    let tools = list(&mut |body| process.exchange(body, &limits), LIST_ID).map_err(fail)?;
    Ok(check_tools(server, tools))
}

/// The request body of a call of `tool` with `args`: made once, before
/// it is shown, and sent as it is.
pub fn call_body(tool: &str, args: &Value) -> Vec<u8> {
    let body = json!({"jsonrpc": "2.0", "id": CALL_ID, "method": "tools/call", "params": {"name": tool, "arguments": args}});
    serde_json::to_vec(&body).unwrap_or_default()
}

/// Sends `body`, a `call_body` of `tool`, as it is, and reads the tool's
/// result. The server's tools are listed first: unless it offers `tool`
/// as `discover` gave it, nothing is sent (`Why::Changed`). `last` runs
/// just before the body goes: an `Err` sends nothing (`Why::Refused`).
pub fn call(server: &str, url: &str, token: Option<&str>, tool: &Tool, body: &[u8], last: &Last, stop: &AtomicBool) -> Result<CallResult, Error> {
    call_within(server, url, token, tool, body, last, stop, TOTAL)
}

/// The caller's last check before a call's body is sent.
pub type Last<'a> = dyn Fn() -> Result<(), String> + 'a;

/// `call`, ended as `Why::TooLong` once `total` has passed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn call_within(
    server: &str,
    url: &str,
    token: Option<&str>,
    tool: &Tool,
    body: &[u8],
    last: &Last,
    stop: &AtomicBool,
    total: Duration,
) -> Result<CallResult, Error> {
    let fail = |why| Error { server: server.to_owned(), why };
    check_address(url).map_err(|why| fail(Why::Address(why)))?;
    let mut http = Http::new(url, token, stop, total);
    call_on(&mut |b| http.exchange(b), server, tool, body, last).map_err(fail)
}

/// Where a call goes.
pub(crate) enum Target<'a> {
    Http {
        url: &'a str,
        token: Option<&'a str>,
    },
    /// A local server, in the process kept for `member`'s calls to this
    /// registration. `earlier` tells whether the member's conversation
    /// called the server before: asked only when a process starts. `fresh`
    /// tells whether the server is still the one the call is for: asked
    /// after the call's turn comes, before a process starts.
    Command {
        pool: &'a procs::Pool,
        launch: stdio::Launch<'a>,
        /// Collab's MCP settings directory, which holds the record.
        settings: &'a std::path::Path,
        member: &'a str,
        registration: &'a str,
        earlier: &'a dyn Fn() -> bool,
        fresh: &'a Last<'a>,
    },
}

/// A call's result, and whether a server's process started again for it
/// after the conversation called it before: what it kept is gone.
pub struct Called {
    pub result: Result<CallResult, Error>,
    pub restarted: bool,
}

/// `call_within` to `target`. A local server's call takes the process
/// kept for it, one call at a time, and lists the tools on it first.
#[allow(clippy::too_many_arguments)]
pub(crate) fn call_to(server: &str, target: &Target, tool: &Tool, body: &[u8], last: &Last, stop: &AtomicBool, total: Duration) -> Called {
    match target {
        Target::Http { url, token } => Called { result: call_within(server, url, *token, tool, body, last, stop, total), restarted: false },
        Target::Command { pool, launch, settings, member, registration, earlier, fresh } => {
            let limits = stdio::Limits { stop, idle: IDLE, until: Instant::now() + total };
            let key = procs::Key { dir: settings.to_path_buf(), member: (*member).to_owned(), registration: (*registration).to_owned() };
            let (result, restarted) = procs::call(pool, key, launch, server, tool, body, last, *fresh, &limits, *earlier);
            Called { result: result.map_err(|why| Error { server: server.to_owned(), why }), restarted }
        }
    }
}

/// A transport: sends a JSON-RPC message, and gives back the answer to
/// it, or none for a notification.
type Transport<'a> = dyn FnMut(&[u8]) -> Result<Option<Value>, Why> + 'a;

/// `initialize`, then `notifications/initialized`.
fn handshake(send: &mut Transport) -> Result<(), Why> {
    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": {"name": "collab", "version": env!("CARGO_PKG_VERSION")}},
    });
    let result = answer(send(init.to_string().as_bytes())?, 1)?;
    match result.get("protocolVersion").and_then(Value::as_str) {
        Some(PROTOCOL) => {}
        Some(other) => return Err(Why::Version(clean(other, 32))),
        None => return Err(Why::Protocol("the server's initialize answer has no protocol version")),
    }
    send(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)?;
    Ok(())
}

/// Every page of `tools/list`, as the server sent them, the first
/// request's id `first`.
fn list(send: &mut Transport, first: u64) -> Result<Vec<Value>, Why> {
    handshake(send)?;
    let mut next = first;
    pages(send, &mut next)
}

/// `list` on a session begun already, each request's id from `next`.
fn pages(send: &mut Transport, next: &mut u64) -> Result<Vec<Value>, Why> {
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..PAGES_MAX {
        let id = *next;
        *next += 1;
        let mut req = json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"});
        if let Some(c) = &cursor {
            req["params"] = json!({"cursor": c});
        }
        let mut result = answer(send(req.to_string().as_bytes())?, id)?;
        match result.get_mut("tools").map(Value::take) {
            // one past the limit tells that there were more
            Some(Value::Array(page)) => tools.extend(page.into_iter().take(TOOLS_MAX + 1 - tools.len())),
            _ => return Err(Why::Protocol("the server's tools/list answer has no tools")),
        }
        cursor = result.get("nextCursor").and_then(Value::as_str).map(str::to_owned);
        if cursor.is_none() || tools.len() > TOOLS_MAX {
            return Ok(tools);
        }
    }
    Ok(tools)
}

fn call_on(send: &mut Transport, server: &str, tool: &Tool, body: &[u8], last: &Last) -> Result<CallResult, Why> {
    let offered = list(send, CALL_ID + 1)?;
    if !check_tools(server, offered).tools.contains(tool) {
        return Err(Why::Changed);
    }
    last().map_err(Why::Refused)?;
    Ok(call_result(answer(send(body)?, CALL_ID)?))
}

/// A `tools/call` result as the model reads it.
fn call_result(result: Value) -> CallResult {
    let mut text = String::new();
    for item in result.get("content").and_then(Value::as_array).into_iter().flatten() {
        if !text.is_empty() {
            text.push('\n');
        }
        match (item.get("type").and_then(Value::as_str), item.get("text").and_then(Value::as_str)) {
            (Some("text"), Some(t)) => text.push_str(t),
            (kind, _) => text.push_str(&format!("[{} content omitted]", clean(kind.unwrap_or("unknown"), 32))),
        }
    }
    CallResult { text: cut_result(&clean_text(&text)), is_error: result.get("isError").and_then(Value::as_bool).unwrap_or(false) }
}

/// The result of the answer to request `id`, or its error.
fn answer(reply: Option<Value>, id: u64) -> Result<Value, Why> {
    let Some(mut reply) = reply else { return Err(Why::Protocol("the server sent no answer")) };
    if reply.get("id").and_then(Value::as_u64) != Some(id) {
        return Err(Why::Protocol("the server answered another request"));
    }
    if let Some(error) = reply.get("error") {
        let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
        let message = error.get("message").and_then(Value::as_str).unwrap_or_default();
        return Err(Why::Rpc { code, message: clean(message, MESSAGE_MAX) });
    }
    match reply.get_mut("result").map(Value::take) {
        Some(result @ Value::Object(_)) => Ok(result),
        _ => Err(Why::Protocol("the server's answer has no result")),
    }
}

/// The tools taken and those refused, and why: the first `TOOLS_MAX`
/// looked at, and those past it refused in one line with no name.
fn check_tools(server: &str, offered: Vec<Value>) -> Discovery {
    let mut found = Discovery::default();
    let more = offered.len() > TOOLS_MAX;
    for raw in offered.into_iter().take(TOOLS_MAX) {
        let name = raw.get("name").and_then(Value::as_str).unwrap_or_default();
        let shown = clean(name, NAME_MAX);
        let why = if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
            Some("its name is not letters, digits, _ and -")
        } else if !fits("mcp__", server, name) {
            Some("mcp__<server>__<tool> is longer than 64 characters")
        } else if found.tools.iter().any(|t| t.name == name) {
            Some("another tool has its name")
        } else {
            None
        };
        if let Some(why) = why {
            found.refused.push(Refused { name: shown, why });
            continue;
        }
        let tool: Tool = match serde_json::from_value(raw) {
            Ok(t) => t,
            Err(_) => {
                found.refused.push(Refused { name: shown, why: "its description or schema is not as MCP has them" });
                continue;
            }
        };
        let why = if tool.description.len() > DESCRIPTION_MAX {
            Some("its description is longer than 4 KiB")
        } else if !tool.input_schema.is_object() {
            Some("its input schema is not an object")
        } else if tool.input_schema.to_string().len() > SCHEMA_MAX {
            Some("its input schema is longer than 16 KiB")
        } else {
            None
        };
        match why {
            Some(why) => found.refused.push(Refused { name: shown, why }),
            None => found.tools.push(Tool { description: clean_text(&tool.description), ..tool }),
        }
    }
    if more {
        found.refused.push(Refused { name: String::new(), why: "the server offers more than 128 tools; collab looks at the first 128" });
    }
    found
}

/// `s` with no control character, its first `max` bytes at most.
fn clean(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}

/// `s` with no control character but line breaks and tabs.
fn clean_text(s: &str) -> String {
    s.chars().filter(|c| matches!(c, '\n' | '\t') || !c.is_control()).collect()
}

/// `text`'s first `RESULT_MAX` bytes, saying how many more were dropped.
fn cut_result(text: &str) -> String {
    if text.len() <= RESULT_MAX {
        return text.to_owned();
    }
    let end = text.floor_char_boundary(RESULT_MAX);
    format!("{}\n[result cut: {} more bytes dropped]", &text[..end], text.len() - end)
}

/// One server, a POST a message.
struct Http<'a> {
    url: &'a str,
    auth: Option<String>,
    session: Option<String>,
    /// Whether `initialize` was answered: later requests name the version.
    ready: bool,
    /// /stop itself: every connect, write and read looks at it.
    stop: &'a AtomicBool,
    /// When the whole `discover` or `call` ends as too long.
    until: Instant,
}

impl<'a> Http<'a> {
    fn new(url: &'a str, token: Option<&str>, stop: &'a AtomicBool, total: Duration) -> Self {
        Self { url, auth: token.map(|t| format!("Bearer {t}")), session: None, ready: false, stop, until: Instant::now() + total }
    }

    fn post(&self, body: &[u8], keep: &[&'static str]) -> Result<http::Response<'a>, http::Error> {
        http::post_until(self.url, &self.headers(), body, keep, self.stop, IDLE, self.until)
    }

    /// Whether `s` has the token in it: a server that sends it back has
    /// it reach no one.
    fn echoes(&self, s: &str) -> bool {
        self.auth.as_deref().and_then(|a| a.strip_prefix("Bearer ")).is_some_and(|t| !t.is_empty() && s.contains(t))
    }

    /// `message`, unless it has the token in it, as JSON writes it: an
    /// escape in the server's text is undone.
    fn checked(&self, message: Value) -> Result<Option<Value>, Why> {
        if self.echoes(&message.to_string()) {
            return Err(Why::Protocol("the server's answer has its token in it"));
        }
        Ok(Some(message))
    }

    fn headers(&self) -> Vec<(&str, &str)> {
        let mut headers = vec![("Accept", "application/json, text/event-stream"), ("User-Agent", http::USER_AGENT)];
        if self.ready {
            headers.push(("MCP-Protocol-Version", PROTOCOL));
        }
        if let Some(s) = &self.session {
            headers.push(("Mcp-Session-Id", s));
        }
        if let Some(a) = &self.auth {
            headers.push(("Authorization", a));
        }
        headers
    }

    /// Sends `body` and reads the answer to it: JSON, or SSE whose events
    /// are read until it comes.
    fn exchange(&mut self, body: &[u8]) -> Result<Option<Value>, Why> {
        let mut res = self.post(body, &["Content-Type", "Mcp-Session-Id"])?;
        match res.status {
            200..=299 => {}
            300..=399 => return Err(Why::Redirect(res.status)),
            404 if self.session.is_some() => return Err(Why::Expired),
            code => return Err(Why::Status(code)),
        }
        if !self.ready
            && let Some(s) = res.header("Mcp-Session-Id")
        {
            if s.len() > SESSION_MAX {
                return Err(Why::SessionLong(s.len()));
            }
            if !s.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(Why::Protocol("the server's session id is not visible ASCII"));
            }
            if self.echoes(s) {
                return Err(Why::Protocol("the server's answer has its token in it"));
            }
            self.session = Some(s.to_owned());
        }
        self.ready = true;
        if res.status == 202 {
            return Ok(None);
        }
        let sse = res.header("Content-Type").is_some_and(|t| t.trim_start().starts_with("text/event-stream"));
        if !sse {
            let mut all = Vec::new();
            while res.line(&mut all)? {
                if all.len() > BODY_MAX {
                    return Err(Why::TooLong);
                }
            }
            if all.trim_ascii().is_empty() {
                return Ok(None);
            }
            let message = serde_json::from_slice(&all).map_err(|_| Why::Protocol("the server's answer is not JSON"))?;
            return self.checked(message);
        }
        let (mut line, mut data) = (Vec::new(), Vec::new());
        let (mut read, mut events) = (0, 0);
        loop {
            line.clear();
            let more = res.line(&mut line)?;
            read += line.len();
            if read > BODY_MAX {
                return Err(Why::TooLong);
            }
            let text = line.strip_suffix(b"\n").unwrap_or(&line);
            let text = text.strip_suffix(b"\r").unwrap_or(text);
            if let Some(d) = text.strip_prefix(b"data:") {
                if !data.is_empty() {
                    data.push(b'\n');
                }
                data.extend_from_slice(d.strip_prefix(b" ").unwrap_or(d));
            } else if text.is_empty() || !more {
                if !data.is_empty() {
                    events += 1;
                    if events > EVENTS_MAX {
                        return Err(Why::TooLong);
                    }
                    let message: Value = serde_json::from_slice(&data).map_err(|_| Why::Protocol("an event of the server's stream is not JSON"))?;
                    data.clear();
                    match (message.get("method"), message.get("id")) {
                        // a request of the server's: this client takes none
                        (Some(_), Some(id)) => self.refuse(id),
                        // a notification
                        (Some(_), None) => {}
                        (None, _) => return self.checked(message),
                    }
                }
                if !more {
                    return Err(Why::Protocol("the server's stream ended with no answer"));
                }
            }
        }
    }

    /// Answers the server's request `id`: no such method. Its answer is
    /// not read.
    fn refuse(&self, id: &Value) {
        let body = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "collab takes no request from a server"}});
        let _ = self.post(body.to_string().as_bytes(), &[]);
    }
}

pub(crate) mod procs;
pub mod stdio;

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;
