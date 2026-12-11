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

//! One streamed call to the Responses API: its server-sent
//! events read a line at a time, each told as it comes, borrowed from the
//! line read, so text and items cost no copy of their own.

use std::borrow::Cow;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::auth::Route;
use crate::harness::http::{self, Error};
use crate::runtime::agents::Limit;

/// What the stream tells as it comes.
#[derive(Debug)]
pub enum Event<'a> {
    /// Text of the answer, a piece.
    Text(&'a str),
    /// The summary of its reasoning, a piece.
    Summary(&'a str),
    /// A new part of the summary begins: its pieces follow.
    SummaryPart,
    /// An output item whole: a message, a reasoning, a function call; as
    /// the model sent it, to be sent back as it is.
    Item(&'a RawValue),
    /// The answer's HTTP status, before any other event.
    Status(u16),
    /// The code of the error the service refused or failed the request
    /// with ("subscription_sharing_…", "rate_limit_exceeded"), as it named it.
    Code(&'a str),
    /// The plan's usage limits, when the answer's head said them,
    /// after its status.
    Limits(Vec<Limit>),
    /// API limits are separate from ChatGPT plan usage.
    ApiLimits(ApiLimits),
    /// Why an API response failed, for the local log only.
    ApiFailure(Box<ApiFailure>),
    /// A boundary from the caller's retry loop, not a service event.
    ApiAttempt(crate::runtime::agents::ApiAttempt),
    /// From the caller's retry loop: a request sent again after its stream
    /// said nothing (true), and that resend's first output or end (false).
    Resending(bool),
}

/// What the service said of a failed API response: the local log keeps it.
/// Each text is plain (`plain`): no free text of the service,
/// which may quote the request, is kept.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ApiFailure {
    /// "http" for a refusal before the stream, "eof" or "cut" for a stream
    /// that ended before the response did, else the event's type.
    pub event: &'static str,
    pub status: u16,
    pub code: Option<String>,
    pub kind: Option<String>,
    pub reason: Option<String>,
    pub request_id: Option<String>,
    pub limits: ApiLimits,
    pub retry_after: Option<Duration>,
    /// Which try of its request, from 1, and whether one more followed:
    /// turn::send sets them.
    pub try_no: u32,
    pub retried: bool,
    /// The fields the service sent that are not kept: "had no code" and
    /// "had one not kept" differ.
    pub dropped: Vec<&'static str>,
    /// How long the service's message was; its text is not kept.
    pub message_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiRefusal {
    Other,
    Quota,
    RateLimit(Option<Duration>),
}

impl ApiFailure {
    fn new(event: &'static str, error: Option<Failure>, reason: Option<String>, message_bytes: usize) -> Self {
        let mut f = ApiFailure { event, message_bytes, ..ApiFailure::default() };
        if let Some(e) = error {
            f.code = f.plain("code", &e.code);
            f.kind = f.plain("type", &e.kind);
        }
        f.reason = reason.and_then(|r| f.plain("reason", &r));
        f
    }

    /// The answer's head: its status, request id and limits.
    fn with_head(mut self, res: &http::Response, limits: ApiLimits) -> Self {
        (self.status, self.limits) = (res.status, limits);
        self.request_id = res.header(REQUEST_ID).and_then(|id| self.plain("request_id", id));
        self.retry_after = res.header("retry-after").and_then(retry_after);
        self
    }

    /// Classify only after `drop_echoes`. A 429 with an unknown or removed
    /// code is not the same as a 429 that had no code.
    pub fn refusal(&self) -> ApiRefusal {
        // A key or access refusal takes precedence over the body's code.
        if matches!(self.status, 401 | 403) {
            return ApiRefusal::Other;
        }
        let code = self.code.as_deref();
        if code == Some("insufficient_quota") || self.kind.as_deref() == Some("insufficient_quota") {
            return ApiRefusal::Quota;
        }
        if code != Some("rate_limit_exceeded") && !(self.status == 429 && code.is_none() && !self.dropped.contains(&"code")) {
            return ApiRefusal::Other;
        }
        ApiRefusal::RateLimit(self.retry_after.max(self.reset_in(self.limits)))
    }

    pub fn reset_in(&self, limits: ApiLimits) -> Option<Duration> {
        let ApiLimits { requests, tokens, project_tokens } = limits;
        match self.kind.as_deref() {
            Some("requests") => requests.reset,
            Some("tokens") => tokens.reset.max(project_tokens.reset),
            _ => {
                let limits = [requests, tokens, project_tokens];
                limits.into_iter().filter(|l| l.remaining == Some(0)).filter_map(|l| l.reset).max().or_else(|| limits.into_iter().filter_map(|l| l.reset).max())
            }
        }
    }

    /// `text` when it is short and plain, `[A-Za-z0-9_.-]{1,64}`, as a
    /// code, a reason or a request id is: else none, and `field` dropped.
    fn plain(&mut self, field: &'static str, text: &str) -> Option<String> {
        if text.is_empty() {
            return None;
        }
        let plain = text.len() <= 64 && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
        if !plain {
            self.dropped.push(field);
        }
        plain.then(|| text.to_owned())
    }

    /// The error line's end: the code or reason, then a period.
    pub fn note(&self) -> String {
        let mut note = self.code.as_deref().or(self.reason.as_deref()).map_or_else(String::new, |c| format!(" ({c})"));
        note.push('.');
        note
    }

    /// Each text the service may have echoed, gone: one that holds `key`
    /// or is part of it, and one found in `request` unless the API names
    /// it (KNOWN). A prompt or an item is never kept.
    pub fn drop_echoes(&mut self, key: &str, request: &[u8]) {
        let ApiFailure { code, kind, reason, request_id, dropped, .. } = self;
        let mut fields = [("code", code), ("type", kind), ("reason", reason), ("request_id", request_id)];
        // one pass over the request finds every text it holds
        let mut held = [false; 4];
        let searched = fields.each_ref().map(|(_, t)| t.as_deref().filter(|t| !KNOWN.contains(t)).map(str::as_bytes));
        for at in 0..request.len() {
            let rest = &request[at..];
            for (held, text) in held.iter_mut().zip(searched) {
                *held |= text.is_some_and(|t| rest.starts_with(t));
            }
        }
        for ((field, text), held) in fields.iter_mut().zip(held) {
            let echoed = held || text.as_deref().is_some_and(|t| !key.is_empty() && (t.contains(key) || key.contains(t)));
            if echoed {
                **text = None;
                dropped.push(field);
            }
        }
    }
}

/// Codes, types and reasons the API's errors name: a request may hold
/// them ("max_output_tokens") and they still say why it failed.
const KNOWN: [&str; 14] = [
    FULL,
    ENCRYPTED,
    "rate_limit_exceeded",
    "insufficient_quota",
    "server_error",
    "server_is_overloaded",
    "invalid_request_error",
    "invalid_api_key",
    "model_not_found",
    "invalid_prompt",
    "tokens",
    "requests",
    "max_output_tokens",
    "content_filter",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApiLimits {
    pub requests: ApiLimit,
    pub tokens: ApiLimit,
    pub project_tokens: ApiLimit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApiLimit {
    pub limit: Option<u64>,
    pub remaining: Option<u64>,
    pub reset: Option<Duration>,
}

// OpenAI API guide, Rate limits in headers. Keep only these fields and
// parse values before they can reach logs, storage, or the front ends.
// The last two fields are read only on failure.
const API_KEEP: [&str; 11] = [
    "x-ratelimit-limit-requests",
    "x-ratelimit-remaining-requests",
    "x-ratelimit-reset-requests",
    "x-ratelimit-limit-tokens",
    "x-ratelimit-remaining-tokens",
    "x-ratelimit-reset-tokens",
    "x-ratelimit-limit-project-tokens",
    "x-ratelimit-remaining-project-tokens",
    "x-ratelimit-reset-project-tokens",
    REQUEST_ID,
    "retry-after",
];

fn api_limits(res: &http::Response) -> ApiLimits {
    let read = |i: usize| ApiLimit {
        limit: res.header(API_KEEP[i]).and_then(|v| v.parse().ok()),
        remaining: res.header(API_KEEP[i + 1]).and_then(|v| v.parse().ok()),
        reset: res.header(API_KEEP[i + 2]).and_then(reset_duration),
    };
    ApiLimits { requests: read(0), tokens: read(3), project_tokens: read(6) }
}

fn reset_duration(mut value: &str) -> Option<Duration> {
    let mut total = Duration::ZERO;
    if value.is_empty() {
        return None;
    }
    while !value.is_empty() {
        let end = value.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let (n, unit) = value.split_at(end);
        let (scale, rest) = if let Some(rest) = unit.strip_prefix("ms") {
            (0.001, rest)
        } else {
            let scale = match unit.as_bytes().first()? {
                b's' => 1.0,
                b'm' => 60.0,
                b'h' => 3600.0,
                b'd' => 86400.0,
                _ => return None,
            };
            (scale, &unit[1..])
        };
        total = total.checked_add(Duration::try_from_secs_f64(n.parse::<f64>().ok()? * scale).ok()?)?;
        value = rest;
    }
    Some(total)
}

fn retry_after(value: &str) -> Option<Duration> {
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        return value.parse::<u64>().ok().map(Duration::from_secs);
    }
    // HTTP-date (IMF-fixdate) or a nonnegative integer count of seconds.
    let date = chrono::NaiveDateTime::parse_from_str(value, "%a, %d %b %Y %H:%M:%S GMT").ok()?.and_utc();
    (date - chrono::Utc::now()).to_std().ok()
}

/// The header that names a request: a refused login's report gives it.
const REQUEST_ID: &str = "x-request-id";

/// How an unsupported_capability refusal starts, and the part it names
/// when the service named none.
const UNSUPPORTED: &str = "the ChatGPT plan does not support ";
const NO_PART: &str = "a part of the request";

/// Whether a 400 that says `why` (its meaning) can be for an image in the
/// input: it names an image, or the plan's refusal names no part. One that
/// names another part (tools[2], input[0].encrypted_content) is not.
pub(super) fn for_images(why: &str) -> bool {
    match why.strip_prefix(UNSUPPORTED) {
        Some(part) => part.starts_with(NO_PART) || part.split(':').next().is_some_and(|p| p.to_ascii_lowercase().contains("image")),
        None => why.to_ascii_lowercase().contains("image"),
    }
}

/// Whether a 400 that says `why` (its meaning) is for the web search
/// tool: the plan's refusal names its place in the tools, or the text
/// names it.
pub(super) fn for_web(why: &str) -> bool {
    match why.strip_prefix(UNSUPPORTED) {
        Some(part) => part.starts_with(super::turn::WEB_AT),
        None => why.contains("web_search"),
    }
}

/// The headers kept of an answer: its request's name, then the plan's
/// usage of each window, as codex-rs codex-api rate_limits.rs reads them.
/// Today's answers have none of the usage ones.
const KEEP: [&str; 7] = [
    REQUEST_ID,
    "x-codex-primary-used-percent",
    "x-codex-primary-window-minutes",
    "x-codex-primary-reset-at",
    "x-codex-secondary-used-percent",
    "x-codex-secondary-window-minutes",
    "x-codex-secondary-reset-at",
];

/// The plan's usage limits the head of `res` says, each window as the
/// Codex member names it, `LIMIT` for "codex_"; none when it says none.
/// A window is there when its used share is a number and it says more
/// than 0 (rate_limits.rs).
fn limits(res: &http::Response) -> Vec<Limit> {
    KEEP[1..]
        .chunks(3)
        .filter_map(|h| {
            let used: f64 = res.header(h[0])?.trim().parse().ok().filter(|u: &f64| u.is_finite())?;
            let minutes = res.header(h[1]).and_then(|m| m.trim().parse::<u64>().ok());
            let resets = res.header(h[2]).and_then(|r| r.trim().parse::<i64>().ok());
            (used != 0.0 || minutes.is_some_and(|m| m != 0) || resets.is_some()).then(|| Limit {
                name: window_name(minutes.unwrap_or(0)),
                used: used / 100.0,
                resets: resets.unwrap_or(0),
                status: if used >= 100.0 { "rejected" } else { "allowed" }.into(),
            })
        })
        .collect()
}

/// How an OpenAI member's usage limit's name starts. It keeps
/// "openai_": the prefix of an OpenAI plan limit.
pub(crate) const LIMIT: &str = "openai_";

/// A rate limit's window by its length, as Claude Code's are named, with
/// `LIMIT` before it: another account's, kept apart from Claude's.
fn window_name(mins: u64) -> String {
    match mins {
        300 => format!("{LIMIT}five_hour"),
        10080 => format!("{LIMIT}seven_day"),
        m => format!("{LIMIT}{m}_minutes"),
    }
}

/// What a refusal with `code` means for the member, as the service's
/// errors page says (developers.openai.com/siwc/token-sharing-open-source/
/// errors-and-recovery); none for a code the page does not name.
pub(super) fn meaning(code: &str, param: Option<&str>) -> Option<String> {
    Some(match code {
        // the code stays in the text: collab then sends nothing until the
        // person chooses Retry, and guesses no reset time (tui retry_after)
        super::USAGE_LIMIT => format!("the ChatGPT plan's usage is used up ({code}). {}: {}", super::MANAGE_USAGE_LABEL, super::MANAGE_USAGE),
        super::USAGE_UNAVAILABLE | "subscription_sharing_user_unavailable" => format!("ChatGPT plan usage is not available now ({code})"),
        "subscription_sharing_user_not_eligible" => "this ChatGPT account cannot use its plan in collab".into(),
        "subscription_sharing_unsupported_capability" => {
            format!("{UNSUPPORTED}{}: collab does not send this request again", param.unwrap_or(NO_PART))
        }
        "subscription_sharing_route_not_supported" => "the service does not accept this route for the ChatGPT plan".into(),
        "subscription_sharing_invalid_user" => "the service refused the login".into(),
        "chatpass_v2_scope_not_authorized" | "chatpass_v2_invalid_authorization_context" => format!("the login's grant does not allow this request ({code})"),
        _ => return None,
    })
}

/// A refusal's body: an error with a code, or a `detail` when the service
/// refuses before it looks at the plan.
#[derive(Default, Deserialize)]
struct Refusal {
    #[serde(default)]
    error: Option<Failure>,
    #[serde(default)]
    detail: Option<String>,
}

/// Why the service refused a request with `status` and `body`; a refused
/// login gives the request's id too. `on` is told its error's code.
fn refusal(status: u16, body: &str, request: Option<&str>, on: &mut impl FnMut(Event<'_>)) -> String {
    let r: Refusal = serde_json::from_str(body).unwrap_or_default();
    let mut why = match r.error {
        Some(e) => {
            if !e.code.is_empty() {
                on(Event::Code(&e.code));
            }
            meaning(&e.code, e.param.as_deref()).unwrap_or(if e.message.is_empty() { e.code } else { e.message })
        }
        None => r.detail.unwrap_or_else(|| body.to_owned()),
    };
    if status == 401
        && let Some(id) = request
    {
        why.push_str(&format!(" (request id {id})"));
    }
    why
}

/// The tokens a response took.
#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Usage {
    #[serde(rename = "input_tokens")]
    pub input: u64,
    #[serde(rename = "output_tokens")]
    pub output: u64,
    #[serde(rename = "input_tokens_details", default, deserialize_with = "cached")]
    pub cached: u64,
    #[serde(rename = "output_tokens_details", default, deserialize_with = "reasoning")]
    pub reasoning: u64,
}

fn cached<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    struct Details {
        #[serde(default)]
        cached_tokens: u64,
    }
    Ok(Option::<Details>::deserialize(d)?.map_or(0, |x| x.cached_tokens))
}

fn reasoning<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    struct Details {
        #[serde(default)]
        reasoning_tokens: u64,
    }
    Ok(Option::<Details>::deserialize(d)?.map_or(0, |x| x.reasoning_tokens))
}

/// An event's data, only what is read of it.
#[derive(Deserialize)]
struct Data<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow, default)]
    delta: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    item: Option<&'a RawValue>,
    #[serde(default)]
    response: Option<Done>,
    #[serde(borrow, default)]
    message: Option<Cow<'a, str>>,
    /// An `error` event's, at its top or in its `error`.
    #[serde(borrow, default)]
    code: Option<Cow<'a, str>>,
    #[serde(default)]
    error: Option<Failure>,
}

#[derive(Deserialize)]
struct Done {
    #[serde(default)]
    usage: Option<Usage>,
    #[serde(default)]
    error: Option<Failure>,
    #[serde(default)]
    incomplete_details: Option<Incomplete>,
}

#[derive(Deserialize)]
struct Failure {
    #[serde(default, deserialize_with = "text")]
    message: String,
    #[serde(default, deserialize_with = "text")]
    code: String,
    #[serde(rename = "type", default, deserialize_with = "text")]
    kind: String,
    #[serde(default)]
    param: Option<String>,
}

/// A text field the service may send as null: the API's errors have
/// `"code": null`.
fn text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

/// The code a request longer than the model's context window is refused
/// with, in a response.failed or a 400's body.
const FULL: &str = "context_length_exceeded";

#[derive(Deserialize)]
struct Incomplete {
    #[serde(default)]
    reason: String,
}

/// POSTs `body`, a Responses request with `"stream": true`, to `url` and
/// tells `on` each event until the response completes: then its usage.
/// Ends with `Error::Stopped` once `stop` is set, `Error::Idle` after
/// `idle` with nothing heard; an event no longer than `EVENT_MAX`.
pub fn stream(
    route: Route,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    stop: &AtomicBool,
    idle: Duration,
    on: impl FnMut(Event<'_>),
) -> Result<Usage, Error> {
    stream_upto(route, url, headers, body, stop, idle, EVENT_MAX, on)
}

/// The most one event's data may be, its lines together: a whole output
/// item, a long file the model wrote among them.
const EVENT_MAX: usize = 16 << 20;

#[allow(clippy::too_many_arguments)]
fn stream_upto(
    route: Route,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    stop: &AtomicBool,
    idle: Duration,
    event_max: usize,
    mut on: impl FnMut(Event<'_>),
) -> Result<Usage, Error> {
    let keep: &[_] = match route {
        Route::Plan => &KEEP,
        Route::Api => &API_KEEP,
    };
    let mut res = http::post(url, headers, body, keep, stop, idle)?;
    on(Event::Status(res.status));
    let mut api = ApiLimits::default();
    if route == Route::Api {
        api = api_limits(&res);
        if api != ApiLimits::default() {
            on(Event::ApiLimits(api));
        }
    } else if (200..300).contains(&res.status) {
        // none collects into no allocation
        let limits = limits(&res);
        if !limits.is_empty() {
            on(Event::Limits(limits));
        }
    }
    if !(200..300).contains(&res.status) {
        // the status is the answer; a body cut short still has it
        let text = match res.text(16 << 10) {
            Err(Error::Stopped) => return Err(Error::Stopped),
            r => r.unwrap_or_default(),
        };
        if route == Route::Api {
            // a body not JSON says nothing kept: it may quote the request
            let r: Refusal = serde_json::from_str(&text).unwrap_or_default();
            let said = r.error.as_ref().map_or(text.len(), |e| e.message.len());
            let failure = ApiFailure::new("http", r.error, None, said).with_head(&res, api);
            // only a 400's code changes the error
            let error = match (res.status, failure.code.as_deref()) {
                (400, Some(ENCRYPTED)) => Error::EncryptedReasoning,
                (400, code) => api_error(code).unwrap_or_else(|| api_status(res.status)),
                _ => api_status(res.status),
            };
            on(Event::ApiFailure(Box::new(failure)));
            return Err(error);
        }
        if res.status == 400 && serde_json::from_str::<Refusal>(&text).ok().and_then(|r| r.error).is_some_and(|e| e.code == ENCRYPTED) {
            return Err(Error::EncryptedReasoning);
        }
        if res.status == 400 && text.contains(FULL) {
            on(Event::Code(FULL));
            return Err(Error::Full);
        }
        return Err(Error::Status(res.status, refusal(res.status, &text, res.header(REQUEST_ID), &mut on)));
    }
    let (mut line, mut data) = (Vec::with_capacity(4 << 10), Vec::with_capacity(4 << 10));
    let ended = loop {
        line.clear();
        match res.line(&mut line) {
            Ok(true) => {}
            Ok(false) => break Error::Bad(ENDED),
            Err(e) => break e,
        }
        let l = line.strip_suffix(b"\n").unwrap_or(&line);
        let l = l.strip_suffix(b"\r").unwrap_or(l);
        if l.is_empty() {
            if !data.is_empty() {
                match event(route, &data, &mut on) {
                    Ok(Some(usage)) => return Ok(usage),
                    Ok(None) => {}
                    Err(Failed::Api(failure)) => {
                        let failure = Box::new((*failure).with_head(&res, api));
                        let error = api_error(failure.code.as_deref()).unwrap_or_else(|| Error::Failed("The OpenAI API did not complete the response".into()));
                        on(Event::ApiFailure(failure));
                        return Err(error);
                    }
                    Err(Failed::Plan(e)) => break e,
                }
                data.clear();
            }
        } else if let Some(d) = l.strip_prefix(b"data:") {
            if data.len() + 1 + d.len() > event_max {
                break Error::Bad("an event of the stream is too long");
            }
            if !data.is_empty() {
                data.push(b'\n');
            }
            data.extend_from_slice(d.strip_prefix(b" ").unwrap_or(d));
        }
        // event:, id:, retry: and comments say nothing the data does not
    };
    // a stream that ended or broke before the response did; /stop is no
    // failure of the service
    if route == Route::Api && !matches!(ended, Error::Stopped) {
        let event = if matches!(ended, Error::Bad(ENDED)) { "eof" } else { "cut" };
        let failure = ApiFailure::new(event, None, None, 0).with_head(&res, api);
        on(Event::ApiFailure(Box::new(failure)));
    }
    Err(ended)
}

const ENDED: &str = "the stream ended before the response completed";

/// How an event ended the stream: an API failure is told and logged by
/// the caller, which has the answer's head.
enum Failed {
    Api(Box<ApiFailure>),
    Plan(Error),
}

impl From<Error> for Failed {
    fn from(e: Error) -> Self {
        Failed::Plan(e)
    }
}

/// One event's data told to `on`; the usage once the response completed.
fn event(route: Route, data: &[u8], on: &mut impl FnMut(Event<'_>)) -> Result<Option<Usage>, Failed> {
    let d: Data = serde_json::from_slice(data).map_err(|_| Error::Bad("an event that is not JSON as the Responses API sends it"))?;
    match &*d.kind {
        "response.output_text.delta" => on(Event::Text(d.delta.as_deref().unwrap_or_default())),
        "response.reasoning_summary_text.delta" => on(Event::Summary(d.delta.as_deref().unwrap_or_default())),
        // codex-api/src/sse/responses.rs: each part of the summary, a
        // section with its own bold title, begins with this
        "response.reasoning_summary_part.added" => on(Event::SummaryPart),
        "response.output_item.done" => {
            if let Some(item) = d.item {
                on(Event::Item(item));
            }
        }
        "response.completed" => return Ok(Some(d.response.and_then(|r| r.usage).unwrap_or_default())),
        // developers.openai.com/api/reference/resources/responses/streaming-events:
        // response.failed and response.incomplete carry the response, with
        // its error or incomplete_details; an error event has code and
        // message at its top, or in an error object
        "response.failed" | "response.incomplete" if route == Route::Api => {
            let (error, reason) = d.response.map_or((None, None), |r| (r.error, r.incomplete_details.map(|i| i.reason)));
            let kind = if d.kind == "response.failed" { "response.failed" } else { "response.incomplete" };
            let said = error.as_ref().map_or(0, |e| e.message.len());
            return Err(Failed::Api(Box::new(ApiFailure::new(kind, error, reason, said))));
        }
        "error" if route == Route::Api => {
            let said = d.error.as_ref().map_or(0, |e| e.message.len()).max(d.message.as_ref().map_or(0, |m| m.len()));
            let error =
                d.error.or_else(|| d.code.as_ref().map(|code| Failure { code: code.to_string(), kind: String::new(), message: String::new(), param: None }));
            return Err(Failed::Api(Box::new(ApiFailure::new("error", error, None, said))));
        }
        "response.failed" => {
            let error = d.response.and_then(|r| r.error);
            if let Some(e) = error.as_ref().filter(|e| !e.code.is_empty()) {
                on(Event::Code(&e.code));
            }
            return Err(match error {
                Some(e) if e.code == FULL => Error::Full,
                Some(e) => Error::Failed(meaning(&e.code, e.param.as_deref()).unwrap_or(e.message)),
                None => Error::Failed("the response failed".into()),
            }
            .into());
        }
        "response.incomplete" => {
            let why = d.response.and_then(|r| r.incomplete_details).map(|i| i.reason);
            return Err(Error::Failed(format!("the response is incomplete: {}", why.as_deref().unwrap_or("no reason given"))).into());
        }
        "error" => return Err(Error::Failed(d.message.map_or_else(|| "the stream sent an error".into(), Cow::into_owned)).into()),
        _ => {}
    }
    Ok(None)
}

/// The error line of a refused API request; turn::keep ends it with its
/// code and the log (ApiFailure::note).
fn api_status(status: u16) -> Error {
    let message = match status {
        401 => "OpenAI rejected the API key. Check the key or sign in with ChatGPT",
        403 => "The OpenAI API key does not have access to this request",
        429 => "The OpenAI API rate limit or quota blocked this request",
        _ => "The OpenAI API rejected the request",
    };
    Error::Status(status, message.into())
}

fn api_error(code: Option<&str>) -> Option<Error> {
    match code? {
        FULL => Some(Error::Full),
        _ => None,
    }
}

// Assumption for the local fixture, not a confirmed service refusal.
const ENCRYPTED: &str = "invalid_encrypted_content";

#[cfg(test)]
mod tests;
