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

//! One streamed call to the Responses API (semih #8684): its server-sent
//! events read a line at a time, each told as it comes, borrowed from the
//! line read, so text and items cost no copy of their own.

use std::borrow::Cow;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::auth::Route;
use super::http::{self, Error};
use crate::agents::Limit;

/// What the stream tells as it comes.
#[derive(Debug)]
pub enum Event<'a> {
    /// Text of the answer, a piece.
    Text(&'a str),
    /// The summary of its reasoning, a piece.
    Summary(&'a str),
    /// An output item whole: a message, a reasoning, a function call; as
    /// the model sent it, to be sent back as it is.
    Item(&'a RawValue),
    /// The answer's HTTP status, before any other event.
    Status(u16),
    /// The code of the error the service refused or failed the request
    /// with ("subscription_sharing_…", "rate_limit_exceeded"), as it named it.
    Code(&'a str),
    /// The plan's usage limits, when the answer's head said them (task
    /// 980), after its status.
    Limits(Vec<Limit>),
    /// API limits are separate from ChatGPT plan usage.
    ApiLimits(ApiLimits),
    /// Why an API response failed, for the local log only (task 1062).
    ApiFailure(Box<ApiFailure>),
    /// A boundary from the caller's retry loop, not a service event.
    ApiAttempt(crate::agents::ApiAttempt),
}

/// What the service said of a failed API response: the local log keeps it
/// (task 1062). Each text is plain (`plain`): no free text of the service,
/// which may quote the request, is kept (astra #11498).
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
    /// "had one not kept" differ (fable #11506).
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
    /// it (KNOWN). A prompt or an item is never kept (astra #11503).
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
/// names another part (tools[2], input[0].encrypted_content) is not (astra
/// #10192, #10217).
pub(super) fn for_images(why: &str) -> bool {
    match why.strip_prefix(UNSUPPORTED) {
        Some(part) => part.starts_with(NO_PART) || part.split(':').next().is_some_and(|p| p.to_ascii_lowercase().contains("image")),
        None => why.to_ascii_lowercase().contains("image"),
    }
}

/// Whether a 400 that says `why` (its meaning) is for the web search
/// tool: the plan's refusal names its place in the tools, or the text
/// names it (task 985).
pub(super) fn for_web(why: &str) -> bool {
    match why.strip_prefix(UNSUPPORTED) {
        Some(part) => part.starts_with(super::turn::WEB_AT),
        None => why.contains("web_search"),
    }
}

/// The headers kept of an answer: its request's name, then the plan's
/// usage of each window, as codex-rs codex-api rate_limits.rs reads them
/// (task 980). Today's answers have none of the usage ones (claude #9991).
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

/// How an OpenAI member's usage limit's name starts (task 980). It keeps
/// the old "native_": the name a limit had before task 1040.
pub(crate) const LIMIT: &str = "native_";

/// A rate limit's window by its length, as Claude Code's are named, with
/// `LIMIT` before it: another account's, kept apart from Claude's
/// (astra #10149).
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
    /// An `error` event's, at its top or in its `error` (task 1062).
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
/// `"code": null` (task 1062).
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
            // only a 400's code changes the error (astra #11498)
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
    // failure of the service (astra #11498)
    if route == Route::Api && !matches!(ended, Error::Stopped) {
        let event = if matches!(ended, Error::Bad(ENDED)) { "eof" } else { "cut" };
        let failure = ApiFailure::new(event, None, None, 0).with_head(&res, api);
        on(Event::ApiFailure(Box::new(failure)));
    }
    Err(ended)
}

const ENDED: &str = "the stream ended before the response completed";

/// How an event ended the stream: an API failure is told and logged by
/// the caller, which has the answer's head (task 1062).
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
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    /// A server for one request: reads it whole, hands it to `answer`.
    fn serve(answer: impl FnOnce(TcpStream, String) + Send + 'static) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut len, mut head) = (0, String::new());
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            head.push_str(&String::from_utf8(body).unwrap());
            answer(s, head);
        });
        format!("http://{addr}/v1/responses")
    }

    /// `sse` sent chunked, `size` bytes a chunk, so lines and events break
    /// across chunks.
    fn chunked(mut s: TcpStream, sse: &str, size: usize) {
        s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n").unwrap();
        for c in sse.as_bytes().chunks(size) {
            write!(s, "{:x};ext=1\r\n", c.len()).unwrap();
            s.write_all(c).unwrap();
            s.write_all(b"\r\n").unwrap();
        }
        s.write_all(b"0\r\n\r\n").unwrap();
    }

    const SSE: &str = concat!(
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\",\"output\":[]}}\n\n",
        ": a comment\r\n",
        "event: response.reasoning_summary_text.delta\r\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"thinking\"}\r\n\r\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"h\\u00e9\\n\"}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ğü\"}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"ls\\\"}\",\"call_id\":\"c1\"}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"usage\":{\"input_tokens\":12,\"input_tokens_details\":{\"cached_tokens\":8},\"output_tokens\":3,\"output_tokens_details\":{\"reasoning_tokens\":1},\"total_tokens\":15}}}\n\n",
    );

    fn collect(url: &str, stop: &AtomicBool, idle: Duration) -> (Result<Usage, Error>, Vec<String>) {
        let mut got = Vec::new();
        let r = stream(Route::Plan, url, &[("Authorization", "Bearer t")], br#"{"model":"m","stream":true}"#, stop, idle, |e| {
            got.push(match e {
                Event::Text(t) => format!("text {t}"),
                Event::Summary(t) => format!("summary {t}"),
                Event::Item(i) => format!("item {}", i.get()),
                Event::Limits(l) => format!("limits {l:?}"),
                Event::Status(_) | Event::Code(_) | Event::ApiLimits(_) | Event::ApiFailure(_) | Event::ApiAttempt(_) => return,
            })
        });
        (r, got)
    }

    #[test]
    fn api_errors_are_typed_without_forwarding_service_error_text() {
        let refused = r#"{"error":{"code":"invalid_encrypted_content","message":"never show this"}}"#;
        let url = serve(move |mut s, _| {
            write!(s, "HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{refused}", refused.len()).unwrap();
        });
        let stop = AtomicBool::new(false);
        let call = |url: &str| {
            let mut failures = Vec::new();
            let r = stream(Route::Api, url, &[], b"{}", &stop, Duration::from_secs(3), |e| match e {
                Event::Status(_) => {}
                Event::ApiFailure(f) => failures.push(*f),
                e => panic!("{e:?}"),
            });
            (r, failures)
        };
        assert!(matches!(call(&url).0, Err(Error::EncryptedReasoning)));

        // a code that is not plain is not kept; a plain one is (task 1062)
        let url = serve(move |s, _| {
            chunked(s, "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"secret part\",\"message\":\"secret-part\"}}}\n\n", 128);
        });
        let (r, failures) = call(&url);
        assert!(matches!(r, Err(Error::Failed(message)) if message == "The OpenAI API did not complete the response"));
        assert_eq!((failures[0].event, failures[0].code.as_deref(), failures[0].note().as_str()), ("response.failed", None, "."));
        // an error event, its code null in an error object or at its top
        for (event, code) in [
            (r#"{"type":"error","error":{"type":"server_error","code":null,"message":"m"}}"#, None),
            (r#"{"type":"error","code":"server_error","message":"m","param":null}"#, Some("server_error")),
        ] {
            let url = serve(move |s, _| chunked(s, &format!("data: {event}\n\n"), 128));
            let (r, failures) = call(&url);
            assert!(matches!(r, Err(Error::Failed(message)) if message == "The OpenAI API did not complete the response"), "{event}");
            assert_eq!(failures[0].code.as_deref(), code, "{event}");
        }

        // only a 400's code changes the error: a 503's stays a status, as
        // before task 1062, and turn::send tries it again (astra #11498)
        for (status, full) in [(400, true), (503, false)] {
            let refused = r#"{"error":{"code":"context_length_exceeded","message":"m"}}"#;
            let url = serve(move |mut s, _| write!(s, "HTTP/1.1 {status} No\r\ncontent-length: {}\r\n\r\n{refused}", refused.len()).unwrap());
            let (r, failures) = call(&url);
            assert_eq!(matches!(r, Err(Error::Full)), full, "{status}");
            assert_eq!(matches!(r, Err(Error::Status(503, _))), !full, "{status}");
            assert_eq!((failures[0].status, failures[0].code.as_deref()), (status, Some("context_length_exceeded")));
        }
    }

    #[test]
    fn api_refusals_classify_sanitized_events_and_http_headers() {
        use ApiRefusal::{Other, Quota, RateLimit};
        // openai-python/src/openai/types/responses/{response_failed_event,
        // response_incomplete_event,response_error_event,response}.py
        let rate = r#"{"type":"error","sequence_number":1,"code":"rate_limit_exceeded","message":"Private service text","param":null}"#;
        let failed = r#"{"type":"response.failed","sequence_number":1,"response":{"error":{"code":"rate_limit_exceeded","message":"Private service text"}}}"#;
        let incomplete = r#"{"type":"response.incomplete","sequence_number":1,"response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#;
        let nested = r#"{"type":"error","error":{"code":"rate_limit_exceeded","type":"tokens"}}"#;
        let seconds = |n| Some(Duration::from_secs(n));
        for (status, json, headers, expected, suffix) in [
            (200, rate, "", RateLimit(None), " (rate_limit_exceeded)."),
            (200, failed, "retry-after: 60\r\n", RateLimit(seconds(60)), " (rate_limit_exceeded)."),
            (200, incomplete, "", Other, " (max_output_tokens)."),
            (200, nested, "x-ratelimit-reset-tokens: 59s\r\nx-ratelimit-reset-requests: 2m\r\n", RateLimit(seconds(59)), " (rate_limit_exceeded)."),
            (429, r#"{"error":{"code":"insufficient_quota","message":"Private service text"}}"#, "retry-after: 60\r\n", Quota, " (insufficient_quota)."),
            (429, r#"{"error":{"code":"rate_limit_exceeded"}}"#, "retry-after: 60\r\n", RateLimit(seconds(60)), " (rate_limit_exceeded)."),
            (429, "{}", "retry-after: -3\r\nx-ratelimit-reset-tokens: not-a-duration\r\n", RateLimit(None), "."),
            (429, r#"{"error":{"code":"echoed-prompt"}}"#, "", Other, "."),
            (429, r#"{"error":{"code":"echoed prompt"}}"#, "", Other, "."),
        ] {
            let url = serve(move |mut s, _| {
                let body = if status == 200 { format!("data: {json}\n\n") } else { json.into() };
                write!(s, "HTTP/1.1 {status} Test\r\n{headers}content-length: {}\r\n\r\n{body}", body.len()).unwrap();
            });
            let mut failure = None;
            let error = stream(Route::Api, &url, &[], br#"{"input":"echoed-prompt"}"#, &AtomicBool::new(false), Duration::from_secs(3), |e| {
                if let Event::ApiFailure(mut f) = e {
                    f.drop_echoes("sk-test", br#"{"input":"echoed-prompt"}"#);
                    failure = Some(f);
                }
            })
            .unwrap_err();
            let failure = failure.unwrap();
            assert_eq!(failure.refusal(), expected, "{json}");
            assert_eq!(failure.note(), suffix);
            assert!(!error.to_string().contains("Private service text"));
        }
    }

    #[test]
    fn retry_after_accepts_seconds_and_http_date() {
        assert_eq!(retry_after("0"), Some(Duration::ZERO));
        assert_eq!(retry_after("65"), Some(Duration::from_secs(65)));
        let future = (chrono::Utc::now() + chrono::TimeDelta::seconds(60)).format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        assert!(matches!(retry_after(&future), Some(d) if d <= Duration::from_secs(60) && d > Duration::from_secs(55)));
        for value in ["", "-1", "1.5", "6s", "18446744073709551616", "Sun, 06 Nov 1994 08:49:37 GMT"] {
            assert_eq!(retry_after(value), None, "{value}");
        }
    }

    #[test]
    fn a_failure_keeps_only_short_plain_text() {
        let error = |code: &str, kind: &str| Some(Failure { code: code.into(), kind: kind.into(), message: "m".into(), param: None });
        // each text dropped is named; the message only by its length
        let failure = ApiFailure::new("error", error(&"a".repeat(65), "the prompt"), Some("ğ".into()), 5);
        assert_eq!((failure.code, failure.kind, failure.reason), (None, None, None));
        assert_eq!((failure.dropped, failure.message_bytes), (vec!["code", "type", "reason"], 5));
        let mut failure = ApiFailure::new("eof", None, None, 0);
        failure.request_id = failure.plain("request_id", "req id");
        assert_eq!((failure.request_id, failure.dropped), (None, vec!["request_id"]));
        let mut failure = ApiFailure::new("error", error(&"a".repeat(64), "sk-key-part"), Some("max_output_tokens".into()), 1);
        assert_eq!((failure.code.as_deref(), failure.dropped.len()), (Some(&*"a".repeat(64)), 0));
        failure.drop_echoes("sk-key-part-and-more", b"");
        assert_eq!((failure.kind.as_deref(), failure.reason.as_deref()), (None, Some("max_output_tokens")));
        // a text the request holds goes, unless the API names it
        let request = format!(r#"{{"input":"{}","max_output_tokens":9}}"#, "a".repeat(64));
        failure.drop_echoes("", request.as_bytes());
        assert_eq!((failure.code, failure.reason.as_deref()), (None, Some("max_output_tokens")));
        assert_eq!(failure.dropped, ["type", "code"]);
    }

    /// The error branch's search of the request: a 120 KB one, four texts.
    /// `cargo test --release --lib echo_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn echo_cost() {
        let n: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
        let request = format!(r#"{{"input":"{}"}}"#, "plain words of a long conversation ".repeat(120 << 10 >> 5));
        let error = Failure { code: "rate_limit_exceeded".into(), kind: "an_unknown_type".into(), message: "m".into(), param: None };
        let mut failure = ApiFailure::new("http", Some(error), Some("an_unknown_reason".into()), 1);
        failure.request_id = Some("req_6b8f0c2a9e4d4f1b".into());
        let start = Instant::now();
        for _ in 0..n {
            let mut f = ApiFailure {
                code: failure.code.clone(),
                kind: failure.kind.clone(),
                reason: failure.reason.clone(),
                request_id: failure.request_id.clone(),
                ..ApiFailure::default()
            };
            f.drop_echoes("sk-test-key", std::hint::black_box(request.as_bytes()));
            std::hint::black_box(f);
        }
        println!("{} bytes searched for 4 texts: {:?}", request.len(), start.elapsed() / n);
    }

    #[test]
    fn a_stream_tells_its_text_items_and_usage() {
        for size in [1, 7, 4096] {
            let (tx, rx) = std::sync::mpsc::channel();
            let url = serve(move |s, req| {
                tx.send(req).unwrap();
                chunked(s, SSE, size)
            });
            let (r, got) = collect(&url, &AtomicBool::new(false), Duration::from_secs(10));
            assert_eq!(r.unwrap(), Usage { input: 12, output: 3, cached: 8, reasoning: 1 }, "chunks of {size}");
            assert_eq!(
                got,
                [
                    "summary thinking",
                    "text hé\n",
                    "text ğü",
                    r#"item {"type":"function_call","name":"shell","arguments":"{\"command\":\"ls\"}","call_id":"c1"}"#
                ]
            );
            let req = rx.recv().unwrap();
            assert!(req.starts_with("POST /v1/responses HTTP/1.1\r\n"), "{req}");
            assert!(req.contains("\r\nAuthorization: Bearer t\r\n") && req.ends_with(r#"{"model":"m","stream":true}"#), "{req}");
        }
    }

    #[test]
    fn a_stream_with_a_length_or_none_is_read_too() {
        let url = serve(|mut s, _| write!(s, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{SSE}", SSE.len()).unwrap());
        assert!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0.is_ok());
        let url = serve(|mut s, _| write!(s, "HTTP/1.1 200 OK\r\n\r\n{SSE}").unwrap());
        assert!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0.is_ok());
    }

    /// The plan's usage in an answer's head is told after its status, each
    /// window as the Codex member names it; a head without it, or a window
    /// that says only 0, tells none (task 980).
    #[test]
    fn an_answer_s_usage_headers_are_its_limits() {
        let usage = "x-codex-primary-used-percent: 12.5\r\nX-Codex-Primary-Window-Minutes: 300\r\nx-codex-primary-reset-at: 1796750000\r\n\
                     x-codex-secondary-used-percent: 100\r\nx-codex-secondary-window-minutes: 10080\r\n";
        let url = serve(move |mut s, _| write!(s, "HTTP/1.1 200 OK\r\n{usage}content-length: {}\r\n\r\n{SSE}", SSE.len()).unwrap());
        let (r, got) = collect(&url, &AtomicBool::new(false), Duration::from_secs(10));
        assert!(r.is_ok());
        let five = Limit { name: "native_five_hour".into(), used: 0.125, resets: 1_796_750_000, status: "allowed".into() };
        let week = Limit { name: "native_seven_day".into(), used: 1.0, resets: 0, status: "rejected".into() };
        assert_eq!(got[0], format!("limits {:?}", [five, week]));
        let zero = "x-codex-primary-used-percent: 0\r\nx-codex-secondary-used-percent: many\r\n";
        let url = serve(move |mut s, _| write!(s, "HTTP/1.1 200 OK\r\n{zero}content-length: {}\r\n\r\n{SSE}", SSE.len()).unwrap());
        assert!(!collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).1.iter().any(|e| e.starts_with("limits")));
        let url = serve(|mut s, _| write!(s, "HTTP/1.1 503 Busy\r\nx-codex-primary-used-percent: 50\r\ncontent-length: 2\r\n\r\n{{}}").unwrap());
        let (r, got) = collect(&url, &AtomicBool::new(false), Duration::from_secs(10));
        assert!(matches!(r, Err(Error::Status(503, _))) && got.is_empty(), "{got:?}");
    }

    #[test]
    fn a_refusal_says_what_the_errors_page_says_of_its_code() {
        let error = |code: &str, param: &str| serde_json::json!({"error": {"code": code, "message": "m", "param": param}}).to_string();
        for (status, body, said) in [
            (
                429,
                error("subscription_sharing_usage_limit_exceeded", ""),
                "used up (subscription_sharing_usage_limit_exceeded). Manage ChatGPT usage: https://chatgpt.com/settings/usage",
            ),
            (503, error("subscription_sharing_usage_unavailable", ""), "not available now"),
            (503, error("subscription_sharing_user_unavailable", ""), "not available now (subscription_sharing_user_unavailable)"),
            (403, error("chatpass_v2_invalid_authorization_context", ""), "grant does not allow this request (chatpass_v2_invalid_authorization_context)"),
            (400, error("subscription_sharing_unsupported_capability", "tools[2]"), "does not support tools[2]"),
            (403, error("subscription_sharing_route_not_supported", ""), "route"),
            (403, error("subscription_sharing_user_not_eligible", ""), "cannot use its plan"),
            (403, error("chatpass_v2_scope_not_authorized", ""), "grant"),
            (401, error("subscription_sharing_invalid_user", ""), "refused the login (request id req-1)"),
            (403, r#"{"detail":"not in this region"}"#.into(), "not in this region"),
            (400, error("other", ""), "m"),
        ] {
            let url = serve(move |mut s, _| write!(s, "HTTP/1.1 {status} No\r\nx-request-id: req-1\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap());
            match collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0 {
                Err(Error::Status(s, why)) => assert!(s == status && why.contains(said), "{status}: {why}"),
                other => panic!("{other:?}"),
            }
        }
        // the limit in the stream, after it started
        let failed =
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"m\"}}}\n\n";
        let url = serve(move |s, _| chunked(s, failed, 64));
        assert!(
            matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Failed(why)) if why.contains(crate::harness::openai::USAGE_LIMIT))
        );
    }

    /// astra #10192: only a 400 that can be for an image starts its resend.
    #[test]
    fn a_400_for_an_image_names_it_the_input_or_no_part() {
        let unsupported = |param| meaning("subscription_sharing_unsupported_capability", param).unwrap();
        assert!(for_images(&unsupported(None)));
        assert!(for_images(&unsupported(Some("input[3].output[0].image_url"))));
        assert!(for_images("The image data you provided does not represent a valid image."));
        assert!(!for_images(&unsupported(Some("tools[2]"))));
        assert!(!for_images(&unsupported(Some("input[0].encrypted_content"))));
        assert!(!for_images("Unknown parameter: 'reasoning.foo'."));
    }

    #[test]
    fn an_error_status_comes_back_with_its_body() {
        let url = serve(|mut s, _| s.write_all(b"HTTP/1.1 429 Too Many Requests\r\ncontent-length: 14\r\n\r\n{\"error\":\"rl\"}").unwrap());
        match collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0 {
            Err(Error::Status(429, body)) => assert_eq!(body, r#"{"error":"rl"}"#),
            other => panic!("{other:?}"),
        }
        // a request longer than the window, refused at once or in the stream
        let body = r#"{"error":{"code":"context_length_exceeded"}}"#;
        let url = serve(move |mut s, _| write!(s, "HTTP/1.1 400 Bad Request\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap());
        assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Full)));
        let failed = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"m\"}}}\n\n";
        let url = serve(move |s, _| chunked(s, failed, 5));
        assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Full)));
    }

    #[test]
    fn a_failed_or_broken_stream_is_an_error() {
        let failed = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"x\",\"message\":\"overloaded\"}}}\n\n";
        let url = serve(move |s, _| chunked(s, failed, 5));
        assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Failed(m)) if m == "overloaded"));
        // the connection closes before response.completed
        let cut = &SSE[..SSE.len() - 20];
        let url = serve(move |mut s, _| write!(s, "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n{cut}", cut.len() + 100).unwrap());
        assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Bad(_))));
        let url = serve(|s, _| chunked(s, "data: {not json\n\n", 4));
        assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Bad(_))));
        let url = serve(|s, _| chunked(s, "data: {\"type\":\"response.output_text.delta\",\"delta\":\"a\"}\n\n", 4));
        assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Bad(_))));
    }

    #[test]
    fn stop_and_silence_end_a_stream_at_once() {
        let hang = |mut s: TcpStream, _| {
            s.write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n").unwrap();
            std::thread::sleep(Duration::from_secs(30));
        };
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            s2.store(true, Ordering::Relaxed);
        });
        let start = Instant::now();
        assert!(matches!(collect(&serve(hang), &stop, Duration::from_secs(60)).0, Err(Error::Stopped)));
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        let start = Instant::now();
        assert!(matches!(collect(&serve(hang), &AtomicBool::new(false), Duration::from_millis(400)).0, Err(Error::Idle)));
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    }

    #[test]
    fn stopped_before_it_is_sent_nothing_is_sent() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/responses", l.local_addr().unwrap());
        assert!(matches!(collect(&url, &AtomicBool::new(true), Duration::from_secs(10)).0, Err(Error::Stopped)));
        l.set_nonblocking(true).unwrap();
        assert_eq!(l.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock, "a connection was made");
    }

    #[test]
    fn an_event_after_stop_is_not_told_though_it_is_read_in() {
        let two = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"a\"}\n\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"b\"}\n\n";
        // both events in one chunk, so in one buffer
        let url = serve(move |s, _| chunked(s, two, 4096));
        let stop = AtomicBool::new(false);
        let mut got = Vec::new();
        let r = stream(Route::Plan, &url, &[], b"{}", &stop, Duration::from_secs(10), |e| {
            if let Event::Text(t) = e {
                got.push(t.to_owned());
                stop.store(true, Ordering::Relaxed);
            }
        });
        assert!(matches!(r, Err(Error::Stopped)), "{r:?}");
        assert_eq!(got, ["a"]);
    }

    #[test]
    fn an_event_of_many_lines_is_read_up_to_its_limit() {
        let sse = "data: {\"type\":\ndata: \"response.output_text.delta\",\ndata: \"delta\":\"x\"}\n\ndata: {\"type\":\"response.completed\"}\n\n";
        let run = |max| {
            let url = serve(move |s, _| chunked(s, sse, 9));
            let mut got = Vec::new();
            let r = stream_upto(Route::Plan, &url, &[], b"{}", &AtomicBool::new(false), Duration::from_secs(10), max, |e| {
                if let Event::Text(t) = e {
                    got.push(t.to_owned());
                }
            });
            (r, got)
        };
        let (r, got) = run(80);
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(got, ["x"]);
        assert!(matches!(run(40).0, Err(Error::Bad(m)) if m.contains("too long")));
    }

    #[test]
    fn a_long_error_body_of_one_line_keeps_its_status() {
        let url = serve(|mut s, _| {
            let body = "e".repeat(100_000);
            write!(s, "HTTP/1.1 500 Internal Server Error\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
        });
        match collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0 {
            Err(Error::Status(500, body)) => assert_eq!(body.len(), 16 << 10),
            other => panic!("{other:?}"),
        }
    }

    /// TLS to the real service, with no account: its 401 comes back.
    /// `cargo test --lib tls_reaches -- --ignored`
    #[test]
    #[ignore]
    fn tls_reaches_the_real_service() {
        match collect("https://api.openai.com/v1/responses", &AtomicBool::new(false), Duration::from_secs(30)).0 {
            Err(Error::Status(401, body)) => assert!(body.contains("error"), "{body}"),
            other => panic!("{other:?}"),
        }
    }

    /// What reading an answer's head costs a request (task 980): N calls to
    /// a local server whose head has 20 headers, the plan's usage ones with
    /// LIMITS=1, an API request's with API=1.
    /// `cargo test --lib head_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn head_cost() {
        use std::sync::atomic::Ordering::Relaxed;
        let n: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
        let mut head = String::from("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n");
        for h in ["date", "server", "openai-version", "openai-processing-ms", "x-request-id", "x-envoy-upstream-service-time", "cf-ray", "cf-cache-status"] {
            head.push_str(&format!("{h}: 0123456789abcdef0123456789abcdef\r\n"));
        }
        for h in ["strict-transport-security", "x-content-type-options", "alt-svc", "x-codex-turn-state", "set-cookie", "vary"] {
            head.push_str(&format!("{h}: some-value; with=parts\r\n"));
        }
        if std::env::var_os("LIMITS").is_some() {
            head.push_str("x-codex-primary-used-percent: 12.5\r\nx-codex-primary-window-minutes: 300\r\nx-codex-primary-reset-at: 1796750000\r\n");
            head.push_str("x-codex-secondary-used-percent: 40\r\nx-codex-secondary-window-minutes: 10080\r\nx-codex-secondary-reset-at: 1797000000\r\n");
        }
        // API=1: an API request's, with its rate limit headers (task 1062)
        let route = if std::env::var_os("API").is_some() { Route::Api } else { Route::Plan };
        if route == Route::Api {
            for h in &API_KEEP[..9] {
                head.push_str(&format!("{h}: 12ms\r\n"));
            }
        }
        let done = "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":12,\"output_tokens\":3}}}\n\n";
        let answer = format!("{head}content-length: {}\r\n\r\n{done}", done.len());
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/responses", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut len, mut line) = (0, String::new());
                while line != "\r\n" {
                    line.clear();
                    r.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                r.read_exact(&mut vec![0; len]).unwrap();
                s.write_all(answer.as_bytes()).unwrap();
            }
        });
        let stop = AtomicBool::new(false);
        let call = || stream(route, &url, &[], b"{}", &stop, Duration::from_secs(10), |_| {}).unwrap();
        call();
        let (allocs, bytes, start) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
        for _ in 0..n {
            call();
        }
        let took = start.elapsed() / n;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(n), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(n));
        println!("a request: {allocs} allocations, {bytes} bytes, {took:?}");
    }

    #[test]
    fn a_url_is_split_or_refused() {
        assert!(matches!(collect("ftp://x/", &AtomicBool::new(false), Duration::from_secs(1)).0, Err(Error::Bad(_))));
        assert!(matches!(collect("https://:1/", &AtomicBool::new(false), Duration::from_secs(1)).0, Err(Error::Bad(_))));
        assert!(matches!(collect("http://x:port/", &AtomicBool::new(false), Duration::from_secs(1)).0, Err(Error::Bad(_))));
    }
}
