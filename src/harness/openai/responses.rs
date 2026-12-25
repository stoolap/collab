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
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::harness::notice::{Action, UNKNOWN_CODE};
use crate::http::{self, Error};
pub use crate::openai_accounting::{ApiLimit, ApiLimits, Usage};
use crate::openai_accounting::{Route, Tier};
use crate::runtime::member::{ApiAttempt, Limit, RequestState};

/// What the stream tells as it comes.
#[derive(Debug)]
pub enum Event<'a> {
    /// Text of the answer, a piece.
    Text(&'a str),
    /// The summary of its reasoning, a piece.
    Summary(&'a str),
    /// A new part of the summary begins: its pieces follow.
    SummaryPart,
    /// A function call begins: its output item's id, its call id, its name.
    CallStart {
        item: &'a str,
        call: &'a str,
        name: &'a str,
    },
    /// A piece of a function call's arguments, by its output item's id.
    CallDelta {
        item: &'a str,
        delta: &'a str,
    },
    /// An output item whole: a message, a reasoning, a function call; as
    /// the model sent it, to be sent back as it is.
    Item(&'a RawValue, Option<(Instant, Instant)>),
    /// The answer's HTTP status, before any other event.
    Status(u16),
    /// The code of the error the service refused or failed the request
    /// with ("subscription_sharing_…", "rate_limit_exceeded"), as `named`.
    Code(&'static str),
    /// The plan's usage limits, when the answer's head said them,
    /// after its status.
    Limits(Vec<Limit>),
    /// API limits are separate from ChatGPT plan usage.
    ApiLimits(ApiLimits),
    /// Why an API response failed, for the local log only.
    ApiFailure(Box<ApiFailure>),
    /// A boundary from the caller's retry loop, not a service event.
    ApiAttempt(ApiAttempt),
    /// Screen state only. This does not stage output or block a retry.
    RequestState(RequestState),
    /// From the caller's retry loop: a request sent again after its stream
    /// said nothing (true), and that resend's first output or end (false).
    Resending(bool),
    Retrying(String),
    RemoteTool,
    /// The effort the response was made at, as it completed.
    Effort(&'static str),
}

/// What the service said of a failed API response: the local log keeps it.
/// Its code, type and reason are names of Collab's own list (`named`): the
/// service's words, which may quote the request, are not kept.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ApiFailure {
    /// "http" for a refusal before the stream, "eof" or "cut" for a stream
    /// that ended before the response did, else the event's type.
    pub event: &'static str,
    pub status: u16,
    pub code: Option<&'static str>,
    pub kind: Option<&'static str>,
    pub reason: Option<&'static str>,
    pub request_id: Option<String>,
    pub limits: ApiLimits,
    pub retry_after: Option<Duration>,
    /// Which try of its request, from 1, and whether one more followed:
    /// turn::send sets them.
    pub try_no: u32,
    pub retried: bool,
    /// The fields the service sent that are not kept: "had no request id"
    /// and "had one not kept" differ.
    pub dropped: Vec<&'static str>,
    /// How long the service's message was; its text is not kept.
    pub message_bytes: usize,
    pub usage: Option<Usage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiRefusal {
    Other,
    CyberPolicy,
    Quota,
    RateLimit(Option<Duration>),
}

pub(super) const CYBER_POLICY: &str = "cyber_policy";

impl ApiFailure {
    fn new(event: &'static str, error: Option<Failure>, reason: Option<String>, message_bytes: usize) -> Self {
        let (code, kind) = error.map_or((None, None), |e| (named(&e.code), named(&e.kind)));
        ApiFailure { event, code, kind, reason: reason.and_then(|r| named(&r)), message_bytes, ..ApiFailure::default() }
    }

    /// The answer's head: its status, request id and limits.
    fn with_head(mut self, res: &http::Response, limits: ApiLimits) -> Self {
        (self.status, self.limits) = (res.status, limits);
        self.request_id = res.header(REQUEST_ID).and_then(|id| self.plain_id(id));
        self.retry_after = res.header("retry-after").and_then(retry_after);
        self
    }

    /// A 429 with an unknown code is not the same as a 429 that had no code.
    pub fn refusal(&self) -> ApiRefusal {
        // A key or access refusal takes precedence over the body's code.
        if matches!(self.status, 401 | 403) {
            return ApiRefusal::Other;
        }
        if self.code == Some(CYBER_POLICY) {
            return ApiRefusal::CyberPolicy;
        }
        if self.code == Some(QUOTA) || self.kind == Some(QUOTA) {
            return ApiRefusal::Quota;
        }
        if self.code != Some(RATE) && !(self.status == 429 && self.code.is_none()) {
            return ApiRefusal::Other;
        }
        ApiRefusal::RateLimit(self.retry_after.max(self.reset_in(self.limits)))
    }

    pub fn reset_in(&self, limits: ApiLimits) -> Option<Duration> {
        let ApiLimits { requests, tokens, project_tokens } = limits;
        match self.kind {
            Some("requests") => requests.reset,
            Some("tokens") => tokens.reset.max(project_tokens.reset),
            _ => {
                let limits = [requests, tokens, project_tokens];
                limits.into_iter().filter(|l| l.remaining == Some(0)).filter_map(|l| l.reset).max().or_else(|| limits.into_iter().filter_map(|l| l.reset).max())
            }
        }
    }

    /// A request id when it is short and plain, `[A-Za-z0-9_.-]{1,64}`:
    /// else none, and the field dropped.
    fn plain_id(&mut self, id: &str) -> Option<String> {
        if id.is_empty() {
            return None;
        }
        let plain = id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
        if !plain {
            self.dropped.push("request_id");
        }
        plain.then(|| id.to_owned())
    }

    /// The request id, the one text kept of the service, gone when it
    /// echoes `key` or a part of `request`.
    pub fn drop_echoes(&mut self, key: &str, request: &[u8]) {
        let echoed =
            |id: &String| !key.is_empty() && (id.contains(key) || key.contains(id.as_str())) || request.windows(id.len()).any(|held| held == id.as_bytes());
        if self.request_id.as_ref().is_some_and(echoed) {
            self.request_id = None;
            self.dropped.push("request_id");
        }
    }

    /// A cut stream, or a stream error with a TRANSIENT code. No
    /// catch-all retry.
    pub fn transient_stream(&self) -> bool {
        self.status == 200 && (self.closed() || matches!(self.event, "error" | "response.failed") && self.code.is_some_and(|code| TRANSIENT.contains(&code)))
    }

    /// The connection ended before the response did.
    pub fn closed(&self) -> bool {
        matches!(self.event, "eof" | "disconnect")
    }

    pub fn code_or_type(&self) -> &'static str {
        self.code.or(self.kind).unwrap_or("no code")
    }

    pub fn retry_reason(&self) -> &'static str {
        if self.closed() { self.event } else { self.code_or_type() }
    }
}

/// The stream error codes that a second try may clear: Codex's typed
/// capacity failures and the public ResponseError server_error, which
/// Codex retries.
pub(super) const TRANSIENT: [&str; 3] = ["server_error", "server_is_overloaded", "policy_capacity_unavailable"];

pub(super) const QUOTA: &str = "insufficient_quota";
pub(super) const RATE: &str = "rate_limit_exceeded";
/// The plan does not include the request, as a stream's error says
/// (openai/codex codex-api/src/error.rs at f8cc658).
pub(super) const NOT_INCLUDED: &str = "usage_not_included";
pub(super) const OUTPUT_LIMIT: &str = "max_output_tokens";

/// Codes, types and reasons the API's errors name, beside the TRANSIENT
/// and the plan's codes.
const KNOWN: [&str; 21] = [
    FULL,
    ENCRYPTED,
    RATE,
    QUOTA,
    NOT_INCLUDED,
    OUTPUT_LIMIT,
    CYBER_POLICY,
    "slow_down",
    "credit_balance_exhausted",
    "invalid_request",
    "invalid_request_error",
    "invalid_api_key",
    "model_not_found",
    "invalid_prompt",
    "tokens",
    "requests",
    "content_filter",
    "invalid_image",
    "invalid_image_format",
    "invalid_base64_image",
    "image_parse_error",
];

/// A code, type or reason of the service as Collab's own list names it,
/// else UNKNOWN_CODE; none for an empty one. The service's own word goes
/// no further: to no screen, log or row.
fn named(word: &str) -> Option<&'static str> {
    let known = || plan_refusal(word).or_else(|| TRANSIENT.into_iter().chain(KNOWN).find(|known| *known == word));
    (!word.is_empty()).then(|| known().unwrap_or(UNKNOWN_CODE))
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
const UNSUPPORTED_CODE: &str = "subscription_sharing_unsupported_capability";
pub(super) const BAD_IMAGE: &str = "The image data you provided does not represent a valid image.";

/// This refusal did not name the part the plan does not support.
pub(super) fn unspecified_capability(why: &str) -> bool {
    why.strip_prefix(UNSUPPORTED).and_then(|part| part.split_once(':')).is_some_and(|(part, _)| part == NO_PART)
}

/// The field names of a request and of its items that a path in the log can
/// have.
const FIELDS: &[&str] = &[
    "model",
    "service_tier",
    "input",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "reasoning",
    "store",
    "stream",
    "include",
    "prompt_cache_key",
    "max_output_tokens",
    "effort",
    "summary",
    "type",
    "role",
    "content",
    "text",
    "image_url",
    "detail",
    "output",
    "arguments",
    "name",
    "parameters",
    "call_id",
    "id",
    "encrypted_content",
];

/// `param` when it is a path in the request, as `input[3].type`: known
/// field names and indexes. The log gets no other text of the service.
fn param_path(param: &str) -> Option<&str> {
    let known = |part: &str| {
        let (name, index) = part.split_once('[').map_or((part, None), |(name, index)| (name, Some(index)));
        let number = |index: &str| index.strip_suffix(']').is_some_and(|n| (1..=4).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()));
        FIELDS.contains(&name) && index.is_none_or(number)
    };
    (param.len() <= 64 && param.split('.').all(known)).then_some(param)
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

/// The plan's usage limits reported by `res`, with the `openai_` prefix.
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

/// The words of an unsupported_capability refusal, which the turn reads
/// (`for_web`, `unspecified_capability`).
fn unsupported(param: Option<&str>) -> String {
    format!("{UNSUPPORTED}{}: collab does not send this request again", param.unwrap_or(NO_PART))
}

/// The local constant for a known plan refusal, never provider text. The
/// service's errors page names them (developers.openai.com/siwc/
/// token-sharing-open-source/errors-and-recovery).
pub(super) fn plan_refusal(code: &str) -> Option<&'static str> {
    [
        super::USAGE_LIMIT,
        super::USAGE_UNAVAILABLE,
        "subscription_sharing_user_unavailable",
        "subscription_sharing_user_not_eligible",
        UNSUPPORTED_CODE,
        "subscription_sharing_route_not_supported",
        "subscription_sharing_invalid_user",
        "chatpass_v2_scope_not_authorized",
        "chatpass_v2_invalid_authorization_context",
    ]
    .into_iter()
    .find(|known| *known == code)
}

/// What a notice says of a plan refusal's `code`: what happened, what to
/// do, and the action, if one can help. None for a code the errors page
/// does not name. No text gives a reset time or says the plan is used up.
pub(super) fn plan_notice(code: &str) -> Option<(&'static str, &'static str, Option<Action>)> {
    Some(match code {
        super::USAGE_LIMIT => (
            "You reached a ChatGPT usage limit in Collab",
            // MANAGE_USAGE, which a test compares.
            "Check your ChatGPT usage to see your options: https://chatgpt.com/settings/usage",
            None,
        ),
        super::USAGE_UNAVAILABLE | "subscription_sharing_user_unavailable" => {
            ("OpenAI could not check access to your ChatGPT plan", "Wait a moment, then try again. You do not need to sign in again.", Some(Action::TryAgain))
        }
        "subscription_sharing_user_not_eligible" => (
            "ChatGPT plan use is unavailable for this account or workspace in Collab",
            "Choose another account or workspace with access, or use an API key (billed separately).",
            None,
        ),
        UNSUPPORTED_CODE => (
            "This request uses a feature that ChatGPT plan requests in Collab do not support",
            "Trying again will not help. Copy the details for a report.",
            None,
        ),
        "subscription_sharing_invalid_user" => (
            "OpenAI could not verify this ChatGPT sign-in",
            "Copy the details for a report. Sign in again only if Collab says that your saved sign-in no longer works.",
            None,
        ),
        "subscription_sharing_route_not_supported" | "chatpass_v2_scope_not_authorized" | "chatpass_v2_invalid_authorization_context" => {
            ("Collab could not use this request with your ChatGPT plan", "Copy the details for a report. A new sign-in or a billing change may not help.", None)
        }
        _ => return None,
    })
}

/// A refusal's body: an error with a code, or a `detail` when the service
/// refuses before it looks at the plan.
#[derive(Default, Deserialize)]
struct Refusal {
    #[serde(default)]
    error: Option<Failure>,
}

/// Only a known input path or tool index can name an unsupported part.
fn refusal_part(param: &str) -> Option<&str> {
    fn after_index<'a>(param: &'a str, prefix: &str) -> Option<&'a str> {
        let (index, rest) = param.strip_prefix(prefix)?.split_once(']')?;
        (!index.is_empty() && index.len() <= 4 && index.bytes().all(|b| b.is_ascii_digit())).then_some(rest)
    }
    let known = param == "tools"
        || after_index(param, "tools[") == Some("")
        || after_index(param, "input[").is_some_and(|rest| {
            matches!(rest, ".encrypted_content" | ".image_url")
                || after_index(rest, ".output[") == Some(".image_url")
                || after_index(rest, ".content[") == Some(".image_url")
        });
    known.then_some(param)
}

/// What starts the words of a refusal of an MCP tool's schema.
pub(super) const BAD_SCHEMA: &str = "OpenAI rejected the schema for ";

/// The words of a refusal that names no part of the request.
const REFUSED: &str = "OpenAI rejected the request";

/// A refusal's code that names a tool, in words the turn reads: the web
/// search, or an MCP tool of `request`. The code itself stays here.
fn refused_tool(code: &str, request: &[u8]) -> Option<String> {
    if code.contains("web_search") {
        return Some("OpenAI rejected web_search".into());
    }
    code.contains("mcp__").then(|| refused_schema(code, request)).flatten()
}

fn refused_schema(said: &str, request: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Offered<'a> {
        #[serde(borrow)]
        tools: &'a RawValue,
    }
    let offered = serde_json::from_slice::<Offered<'_>>(request).ok()?;
    super::turn::mcp_refused(said, offered.tools).map(|name| format!("{BAD_SCHEMA}{name}"))
}

/// A plan refusal in Collab's own words, for the turn's own checks. What
/// the person reads is made from its code (turn/explain.rs).
fn refusal(status: u16, error: Option<Failure>, request: &[u8], on: &mut impl FnMut(Event<'_>)) -> String {
    const BAD_WEB: &str = "Tool 'web_search' is not supported with this model.";
    let error = error.unwrap_or_default();
    if let Some(code) = named(&error.code) {
        on(Event::Code(code));
    }
    if error.code == UNSUPPORTED_CODE {
        if let Some(path) = error.param.as_deref().and_then(param_path) {
            crate::log!("openai: the ChatGPT plan does not support {path} of a request");
        }
        return unsupported(error.param.as_deref().map(|p| refusal_part(p).unwrap_or("the requested capability")));
    }
    if status != 400 {
        return REFUSED.into();
    }
    // Some 400s use a generic code for a known image or web refusal.
    let said = error.message.as_str();
    if matches!(said, BAD_IMAGE | BAD_WEB) {
        return said.to_owned();
    }
    let schema = (said.contains("mcp__") || said.contains("tools[0].tools[")).then(|| refused_schema(said, request)).flatten();
    schema.or_else(|| refused_tool(&error.code, request)).unwrap_or_else(|| REFUSED.into())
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
    /// The output item an arguments piece is of.
    #[serde(borrow, default)]
    item_id: Option<Cow<'a, str>>,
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
    #[serde(default, deserialize_with = "tier")]
    service_tier: Option<Tier>,
    #[serde(rename = "reasoning", default, deserialize_with = "effort")]
    effort: Option<Level>,
    #[serde(default)]
    error: Option<Failure>,
    #[serde(default)]
    incomplete_details: Option<Incomplete>,
}

/// An effort collab knows: a bare `&'static str` would make serde ask for
/// input that lives as long.
struct Level(&'static str);

/// The effort a response was made at.
fn effort<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Level>, D::Error> {
    #[derive(Deserialize)]
    struct Reasoning<'a> {
        #[serde(borrow, default)]
        effort: Option<Cow<'a, str>>,
    }
    Ok(Option::<Reasoning>::deserialize(d)?.and_then(|r| super::models::level(&r.effort?).map(Level)))
}

/// The tier a response was served at, before its request's day prices it;
/// the word is not kept.
fn tier<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Tier>, D::Error> {
    #[derive(Deserialize)]
    struct Word<'a>(#[serde(borrow)] Cow<'a, str>);
    Ok(Option::<Word>::deserialize(d)?.map(|word| Tier::named(&word.0)))
}

impl Done {
    /// Its usage, with the tier that prices it.
    fn used(&self) -> Option<Usage> {
        self.usage.map(|usage| Usage { tier: self.service_tier, ..usage })
    }
}

#[derive(Default, Deserialize)]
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

/// A 400 whose message names the update's item type. No refusal of one is
/// recorded: that it names it is an assumption.
fn effort_update(status: u16, error: Option<&Failure>) -> Option<Error> {
    error.filter(|e| status == 400 && e.message.contains("configuration_update")).map(|_| Error::EffortUpdate)
}

/// The Responses SDK documents these codes. An HTTP 400 carrying one
/// in `error.code` is an assumption checked by the local fixture.
fn invalid_image(status: u16, error: Option<&Failure>) -> Option<Error> {
    let error = error.filter(|_| status == 400)?;
    let known = matches!(error.code.as_str(), "invalid_image" | "invalid_image_format" | "invalid_base64_image" | "image_parse_error");
    if !known && !(matches!(error.code.as_str(), "" | "invalid_request" | "invalid_request_error") && error.message == BAD_IMAGE) {
        return None;
    }
    let index = match error.param.as_deref().filter(|p| !p.is_empty()) {
        None => None,
        Some(param) => Some(image_index(param, true)?),
    };
    Some(Error::InvalidImage(index))
}

fn image_index(param: &str, item_ok: bool) -> Option<usize> {
    let (index, rest) = param.strip_prefix("input[")?.split_once(']')?;
    let path = item_ok && rest.is_empty() || rest.ends_with(".image_url") && refusal_part(param).is_some();
    (path && index.bytes().all(|b| b.is_ascii_digit())).then(|| index.parse().ok()).flatten()
}

fn image_capability(error: &Failure) -> Option<Error> {
    if error.code != UNSUPPORTED_CODE {
        return None;
    }
    image_index(error.param.as_deref()?, false).map(Error::ImageCapability)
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
            let image = effort_update(res.status, r.error.as_ref()).or_else(|| invalid_image(res.status, r.error.as_ref()));
            let said = r.error.as_ref().map_or(text.len(), |e| e.message.len());
            let tool = r.error.as_ref().filter(|_| res.status == 400).and_then(|e| refused_tool(&e.code, body));
            let failure = ApiFailure::new("http", r.error, None, said).with_head(&res, api);
            let refused = || Error::Status(res.status, tool.unwrap_or_else(|| REFUSED.into()));
            // only a 400's code changes the error
            let error = match (res.status, failure.code) {
                (400, Some(ENCRYPTED)) => Error::EncryptedReasoning,
                (400, code) => image.or_else(|| (code == Some(FULL)).then_some(Error::Full)).unwrap_or_else(refused),
                _ => refused(),
            };
            on(Event::ApiFailure(Box::new(failure)));
            return Err(error);
        }
        let r: Refusal = serde_json::from_str(&text).unwrap_or_default();
        if res.status == 400 && r.error.as_ref().is_some_and(|e| e.code == ENCRYPTED) {
            return Err(Error::EncryptedReasoning);
        }
        if res.status == 400 && text.contains(FULL) {
            on(Event::Code(FULL));
            return Err(Error::Full);
        }
        if let Some(error) = effort_update(res.status, r.error.as_ref()).or_else(|| invalid_image(res.status, r.error.as_ref())) {
            return Err(error);
        }
        if res.status == 400
            && let Some(error) = r.error.as_ref().and_then(image_capability)
        {
            on(Event::Code(UNSUPPORTED_CODE));
            return Err(error);
        }
        return Err(Error::Status(res.status, refusal(res.status, r.error, body, &mut on)));
    }
    let (mut line, mut data) = (Vec::with_capacity(4 << 10), Vec::with_capacity(4 << 10));
    let mut searches = Vec::new();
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
                match event(&data, &mut searches, &mut on) {
                    Ok(Some(usage)) => return Ok(usage),
                    Ok(None) => {}
                    Err(Failed::Stream(failure)) => {
                        let failure = Box::new((*failure).with_head(&res, api));
                        let error = if failure.code == Some(FULL) { Error::Full } else { Error::Failed("OpenAI did not complete the response".into()) };
                        on(Event::ApiFailure(failure));
                        return Err(error);
                    }
                    Err(Failed::Read(e)) => break e,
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
    if !matches!(ended, Error::Stopped) {
        let event = match &ended {
            Error::Bad(ENDED | "the answer ended before its body did" | "the answer ended within a line") => "eof",
            Error::Io(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::BrokenPipe
                ) =>
            {
                "disconnect"
            }
            _ => "cut",
        };
        let failure = ApiFailure::new(event, None, None, 0).with_head(&res, api);
        on(Event::ApiFailure(Box::new(failure)));
    }
    Err(ended)
}

const ENDED: &str = "the stream ended before the response completed";

/// How an event ended the stream: a remote failure is reported by
/// the caller, which has the answer's head.
enum Failed {
    Stream(Box<ApiFailure>),
    Read(Error),
}

impl From<Error> for Failed {
    fn from(e: Error) -> Self {
        Failed::Read(e)
    }
}

fn search_began(searches: &mut Vec<(String, Instant)>, id: &str) {
    // Keep the first observation and bound incomplete calls in one response.
    if !id.is_empty() && searches.len() < 16 && !searches.iter().any(|(seen, _)| seen == id) {
        searches.push((id.to_owned(), Instant::now()));
    }
}

/// One event's data told to `on`; the usage once the response completed.
fn event(data: &[u8], searches: &mut Vec<(String, Instant)>, on: &mut impl FnMut(Event<'_>)) -> Result<Option<Usage>, Failed> {
    let d: Data = serde_json::from_slice(data).map_err(|_| Error::Bad("an event that is not JSON as the Responses API sends it"))?;
    match &*d.kind {
        "response.created" | "response.in_progress" => on(Event::RequestState(RequestState::Progress)),
        "response.function_call_arguments.delta" => {
            on(Event::CallDelta { item: d.item_id.as_deref().unwrap_or_default(), delta: d.delta.as_deref().unwrap_or_default() })
        }
        "response.output_text.delta" => on(Event::Text(d.delta.as_deref().unwrap_or_default())),
        "response.reasoning_summary_text.delta" => on(Event::Summary(d.delta.as_deref().unwrap_or_default())),
        // codex-api/src/sse/responses.rs: each part of the summary, a
        // section with its own bold title, begins with this
        "response.reasoning_summary_part.added" => on(Event::SummaryPart),
        "response.web_search_call.in_progress" => {
            #[derive(Deserialize)]
            struct Search<'a> {
                item_id: &'a str,
            }
            if let Ok(search) = serde_json::from_slice::<Search<'_>>(data) {
                search_began(searches, search.item_id);
            }
            on(Event::RemoteTool);
        }
        "response.web_search_call.searching" | "response.web_search_call.completed" => on(Event::RemoteTool),
        "response.output_item.added" | "response.output_item.done" => {
            if let Some(item) = d.item {
                let remote = item
                    .get()
                    .contains("web_search_call")
                    .then(|| serde_json::from_str::<ItemType>(item.get()).ok())
                    .flatten()
                    .filter(|item| item.kind == "web_search_call");
                let done = d.kind == "response.output_item.done";
                if remote.is_some() {
                    on(Event::RemoteTool);
                }
                if done {
                    let timing =
                        remote.and_then(|item| searches.iter().position(|(id, _)| id == item.id.as_ref())).map(|i| (searches.swap_remove(i).1, Instant::now()));
                    on(Event::Item(item, timing));
                } else if let Some(remote) = remote {
                    search_began(searches, &remote.id);
                } else if let Some(call) = item
                    .get()
                    .contains("function_call")
                    .then(|| serde_json::from_str::<CallItem>(item.get()).ok())
                    .flatten()
                    .filter(|c| c.kind == "function_call")
                {
                    on(Event::CallStart { item: &call.id, call: &call.call_id, name: &call.name });
                } else {
                    on(Event::RequestState(RequestState::Progress));
                }
            }
        }
        "response.completed" => {
            if let Some(&Level(effort)) = d.response.as_ref().and_then(|r| r.effort.as_ref()) {
                on(Event::Effort(effort));
            }
            return Ok(Some(d.response.and_then(|r| r.used()).unwrap_or_default()));
        }
        // developers.openai.com/api/reference/resources/responses/streaming-events:
        // response.failed and response.incomplete carry the response, with
        // its error or incomplete_details; an error event has code and
        // message at its top, or in an error object
        "response.failed" | "response.incomplete" => {
            let usage = d.response.as_ref().and_then(Done::used);
            let (error, reason) = d.response.map_or((None, None), |r| (r.error, r.incomplete_details.map(|i| i.reason)));
            let kind = if d.kind == "response.failed" { "response.failed" } else { "response.incomplete" };
            let said = error.as_ref().map_or(0, |e| e.message.len());
            let mut failure = ApiFailure::new(kind, error, reason, said);
            failure.usage = usage;
            return Err(Failed::Stream(Box::new(failure)));
        }
        "error" => {
            let said = d.error.as_ref().map_or(0, |e| e.message.len()).max(d.message.as_ref().map_or(0, |m| m.len()));
            let mut error = d.error.unwrap_or_default();
            if error.code.is_empty()
                && let Some(code) = d.code
            {
                error.code = code.into_owned();
            }
            return Err(Failed::Stream(Box::new(ApiFailure::new("error", Some(error), None, said))));
        }
        _ => {}
    }
    Ok(None)
}

#[derive(Deserialize)]
struct ItemType<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow, default)]
    id: Cow<'a, str>,
}

/// A function call's output item as it begins, its arguments to come.
#[derive(Deserialize)]
struct CallItem<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow, default)]
    id: Cow<'a, str>,
    #[serde(borrow, default)]
    call_id: Cow<'a, str>,
    #[serde(borrow, default)]
    name: Cow<'a, str>,
}

// Assumption for the local fixture, not a confirmed service refusal.
const ENCRYPTED: &str = "invalid_encrypted_content";

#[cfg(test)]
mod tests;
