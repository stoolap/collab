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

//! A turn's request on the wire: sent, sent again after a busy or limited
//! service, and kept in openai_requests.

use super::*;

/// How long the stream may say nothing before the turn fails.
const IDLE: Duration = Duration::from_secs(300);

#[cfg(test)]
thread_local! {
    /// A test's own IDLE, so a silent stream ends in its time.
    pub(super) static IDLE_FOR: std::cell::Cell<Duration> = const { std::cell::Cell::new(IDLE) };
}

fn idle() -> Duration {
    #[cfg(test)]
    return IDLE_FOR.get();
    #[cfg(not(test))]
    IDLE
}

/// The waits before a request is sent again after the service said it
/// cannot serve the plan now (503): few and short, as its errors page asks.
pub(super) const BUSY: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4)];

const API_WAIT_MAX: Duration = Duration::from_secs(65);
const API_WAIT_DEFAULT: Duration = Duration::from_secs(60);

pub(super) struct ApiRetry<'a> {
    pub(super) name: &'a str,
    pub(super) deadline: Option<Instant>,
    pub(super) ledger: Option<&'a super::super::pricing::Ledger>,
    pub(super) epoch: Option<u64>,
}

impl ApiRetry<'_> {
    pub(super) fn active(&self) -> bool {
        self.ledger.is_none_or(|l| self.epoch.is_none() || l.capture(self.epoch, self.name).is_some())
    }

    pub(super) fn delay(&self, hint: Option<Duration>, failure: &responses::ApiFailure, now: Instant) -> Option<Duration> {
        let hint = hint
            .or_else(|| {
                let (limits, at) = self.ledger?.latest_for(self.epoch)?;
                let age = now.saturating_duration_since(at);
                if age >= API_WAIT_DEFAULT {
                    return None;
                }
                failure.reset_in(limits)?.checked_sub(age).filter(|d| !d.is_zero())
            })
            .unwrap_or(API_WAIT_DEFAULT);
        if hint > API_WAIT_MAX {
            return None;
        }
        let offset = self.name.bytes().fold(0u64, |sum, b| sum.wrapping_mul(31).wrapping_add(u64::from(b))) % 2001;
        let delay = (hint + Duration::from_millis(offset)).min(API_WAIT_MAX);
        self.deadline.is_none_or(|end| now + delay < end).then_some(delay)
    }
}

/// Request payload sent by a turn: Responses bytes or a Chat Completions request.
pub(super) enum Payload<'a> {
    Responses(&'a [u8]),
    Chat(&'a super::super::chat::ChatRequest),
}

impl<'a> Payload<'a> {
    fn bytes(&self) -> &'a [u8] {
        match self {
            Self::Responses(body) => body,
            Self::Chat(req) => &req.without_usage,
        }
    }
}

impl<'a> From<&'a [u8]> for Payload<'a> {
    fn from(body: &'a [u8]) -> Self {
        Self::Responses(body)
    }
}

impl<'a, const N: usize> From<&'a [u8; N]> for Payload<'a> {
    fn from(body: &'a [u8; N]) -> Self {
        Self::Responses(body)
    }
}

impl<'a> From<&'a Vec<u8>> for Payload<'a> {
    fn from(body: &'a Vec<u8>) -> Self {
        Self::Responses(body)
    }
}

/// POSTs `body` to `url` with `login`'s token and tells `on` the answer's
/// events, as responses::stream. A refusal before the stream starts is
/// sent again: a 401 once, when `login` gives a new token; a 503 after
/// each of `busy`'s waits (BUSY, or none). A wait ends at /stop. `session`, the prompt
/// cache's key, names the session and the thread, as codex's
/// build_session_headers (codex-api requests/headers.rs).
/// `tried` gets the tries and the last one's status and error code.
/// `held` is asked before each try: true, the plan's usage limit holds
/// the session, and nothing more is sent.
/// A stream that says nothing for IDLE before its first output is sent
/// again once, with `Event::Resending` around the resend; one with output
/// is not, so no tool runs twice.
#[cfg(all(test, unix))]
#[allow(clippy::too_many_arguments)]
pub(super) fn send(
    url: &str,
    login: &mut dyn Login,
    session: &str,
    body: &[u8],
    stop: &AtomicBool,
    held: &dyn Fn() -> bool,
    retry: bool,
    tried: &mut Tried,
    on: impl FnMut(Event<'_>),
) -> Result<responses::Usage, Error> {
    send_on(url, login, session, Payload::Responses(body), stop, held, retry, tried, None, on)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn send_on<'a>(
    url: &str,
    login: &mut dyn Login,
    session: &str,
    payload: impl Into<Payload<'a>>,
    stop: &AtomicBool,
    held: &dyn Fn() -> bool,
    retry: bool,
    tried: &mut Tried,
    api: Option<ApiRetry<'_>>,
    mut on: impl FnMut(Event<'_>),
) -> Result<responses::Usage, Error> {
    use crate::runtime::agents::RequestState;

    let payload = payload.into();

    // no retry: a 401 is not renewed and a 503 not waited out
    let waits: &[Duration] = if retry { &BUSY } else { &[] };
    let (mut renewed, mut busy) = (!retry, waits.iter());
    let (mut api_token, mut api_retries, mut api_waited) = (None, 0, Duration::ZERO);
    const API_RETRIES: usize = 2;
    let mut retry_stream = false;
    // sent again after a silent stream; and whether the screen says so now
    let (mut idled, mut resending) = (false, false);
    let mut last_failure = None;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        // A sign-in can wait for the user. Check the plan's hold after
        // that wait, immediately before this POST.
        let token = login.access(stop).map_err(login_error)?;
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        let route = login.route();
        if let Some(api) = &api
            && (route != Route::Api || !api.active() || api_token.as_ref().is_some_and(|old| old != &token))
        {
            return Err(Error::Stopped);
        }
        if route == Route::Plan && held() {
            tried.plan_refusal = Some(super::super::USAGE_LIMIT);
            tried.code = Some(super::super::USAGE_LIMIT.to_owned());
            return Err(Error::Status(429, responses::meaning(super::super::USAGE_LIMIT, None).unwrap_or_default()));
        }
        if (api_token.take().is_some() || std::mem::take(&mut retry_stream))
            && let Some(f) = tried.api_failures.last_mut()
        {
            f.retried = true;
        }
        if let Some(previous) = last_failure.take() {
            tried.previous.push(previous);
        }
        tried.tries += 1;
        tried.route = route;
        (tried.status, tried.code) = (None, None);
        tried.plan_refusal = None;
        let bearer = format!("Bearer {token}");
        let headers = [("Authorization", bearer.as_str()), ("User-Agent", http::USER_AGENT), ("session-id", session), ("thread-id", session)];
        let headers = if route == Route::Plan { &headers[..] } else { &headers[..2] };
        if api.is_some() {
            on(Event::ApiAttempt(ApiAttempt::Begin));
        }
        if idled && !resending {
            resending = true;
            on(Event::Resending(true));
        }
        let mut heard = false;
        let mut staged = false;
        let mut remote_tool = false;
        on(Event::RequestState(RequestState::Response));
        let sent = Instant::now();
        let body = payload.bytes();
        let mut on_event = |e: Event<'_>| match e {
            Event::Status(s) => {
                tried.status = Some(s);
                if (200..300).contains(&s) {
                    on(Event::RequestState(RequestState::FirstEvent));
                }
                if route == Route::Plan && s == 200 {
                    staged = true;
                    on(Event::ApiAttempt(ApiAttempt::Begin));
                }
            }
            Event::Code(c) => {
                tried.code = Some(c.to_owned());
                if route == Route::Plan {
                    tried.plan_refusal = responses::plan_refusal(c);
                }
            }
            Event::Limits(l) => tried.limits = l,
            Event::ApiLimits(l) => {
                tried.api_limits = Some(l);
                tried.api_observed = Some(Instant::now());
            }
            Event::ApiFailure(mut f) => {
                if route == Route::Plan {
                    tried.plan_refusal = f.code.as_deref().and_then(responses::plan_refusal);
                }
                // a refusal may quote the key or the request
                f.drop_echoes(&token, body);
                if route == Route::Plan {
                    tried.code = f.code.clone();
                }
                f.try_no = tried.tries;
                tried.api_failures.push(*f);
            }
            Event::RemoteTool => {
                remote_tool = true;
                on(Event::RequestState(RequestState::Progress));
            }
            e @ (Event::Text(_) | Event::Summary(_) | Event::Item(..)) if !heard => {
                heard = true;
                if resending {
                    resending = false;
                    on(Event::Resending(false));
                }
                on(e)
            }
            e => on(e),
        };
        let got = match payload {
            Payload::Responses(body) => responses::stream(route, url, headers, body, stop, idle(), &mut on_event),
            Payload::Chat(req) => super::super::chat::stream(url, headers, req, stop, idle(), &mut on_event),
        };
        tried.ms = elapsed_ms(sent);
        if let Err(e) = &got {
            last_failure = Some(FailedAttempt {
                route,
                status: tried.status,
                error: attempt_error(e, tried.attempt_code()).into(),
                usage: tried.last_failed_usage(),
                ms: tried.ms,
            });
        }
        on(Event::RequestState(RequestState::Progress));
        if resending {
            resending = false;
            on(Event::Resending(false));
        }
        if staged {
            on(Event::ApiAttempt(if got.is_ok() { ApiAttempt::Commit } else { ApiAttempt::Discard(None) }));
        }
        if route == Route::Plan {
            super::super::mark_low(url, tried.code.as_deref());
            if !tried.limits.is_empty() {
                super::super::mark_used(url, login.sign_in(), &tried.limits);
            }
        }
        let failure = tried.api_failures.last_mut().filter(|f| f.try_no == tried.tries);
        let refusal = failure.as_ref().map(|f| f.refusal());
        if let Some(api) = &api {
            if got.is_ok() {
                on(Event::ApiAttempt(ApiAttempt::Commit));
            } else if let Some(responses::ApiRefusal::RateLimit(hint)) = refusal {
                let now = Instant::now();
                if retry
                    && !remote_tool
                    && api_retries < API_RETRIES
                    && api.active()
                    && !stop.load(Ordering::Relaxed)
                    && let Some(report) = failure.as_deref()
                    && let Some(delay) = api.delay(hint, report, now)
                {
                    let until = now + delay;
                    on(Event::ApiAttempt(ApiAttempt::Discard(Some(until))));
                    on(Event::RequestState(RequestState::Retry {
                        status: tried.status.filter(|&s| s >= 400),
                        next: api_retries + 1,
                        limit: API_RETRIES,
                        until,
                    }));
                    if let Err(e) = pause_until(until, stop) {
                        on(Event::ApiAttempt(ApiAttempt::Discard(None)));
                        return Err(e);
                    }
                    on(Event::ApiAttempt(ApiAttempt::Discard(None)));
                    if !api.active() || stop.load(Ordering::Relaxed) {
                        return Err(Error::Stopped);
                    }
                    api_retries += 1;
                    api_waited += delay;
                    api_token = Some(token);
                    continue;
                }
                on(Event::ApiAttempt(ApiAttempt::Discard(None)));
                if stop.load(Ordering::Relaxed) || !api.active() {
                    return Err(Error::Stopped);
                }
                if retry && (api_retries == API_RETRIES || hint.is_some_and(|d| d > API_WAIT_MAX)) {
                    let why = if api_retries == API_RETRIES {
                        format!("The OpenAI API rate limit blocked the request after a total wait of {:.1} s", api_waited.as_secs_f64())
                    } else {
                        "The OpenAI API rate limit requires a wait longer than 65 s".into()
                    };
                    return Err(Error::Failed(why));
                }
                return got;
            } else {
                on(Event::ApiAttempt(ApiAttempt::Discard(None)));
            }
        }
        if route == Route::Api && refusal == Some(responses::ApiRefusal::Quota) {
            let message = "The OpenAI API quota is exhausted. Check the project's credit and spending limit".into();
            return Err(match got {
                Err(Error::Status(status, _)) => Error::Status(status, message),
                _ => Error::Failed(message),
            });
        }
        if refusal == Some(responses::ApiRefusal::CyberPolicy) {
            return got;
        }
        if !remote_tool
            && (route == Route::Plan || api.is_some())
            && let Some(f) = tried.api_failures.last_mut().filter(|f| f.try_no == tried.tries && f.transient_stream())
        {
            if let Some(wait) = busy.next() {
                on(Event::Retrying(format!("OpenAI request attempt {} failed ({}). Retry in {} s.", tried.tries, f.retry_reason(), wait.as_secs())));
                let until = Instant::now() + *wait;
                on(Event::RequestState(RequestState::Retry { status: None, next: waits.len() - busy.len(), limit: waits.len(), until }));
                pause_until(until, stop)?;
                retry_stream = true;
                continue;
            }
            if retry {
                return Err(Error::RetryExhausted("Retry limit reached. Choose Retry to continue".into()));
            }
        }
        match &got {
            Err(Error::Status(401, _)) if !renewed && route == Route::Plan => {
                renewed = true;
                if login.refused(&token, stop).map_err(login_error)? {
                    continue;
                }
            }
            Err(Error::Status(503, _)) => {
                if let Some(wait) = busy.next() {
                    // its log line says another try followed
                    if let Some(f) = tried.api_failures.last_mut().filter(|f| f.try_no == tried.tries) {
                        f.retried = true;
                    }
                    let until = Instant::now() + *wait;
                    on(Event::RequestState(RequestState::Retry { status: tried.status, next: waits.len() - busy.len(), limit: waits.len(), until }));
                    pause_until(until, stop)?;
                    continue;
                }
            }
            // nothing came: nothing of it is kept nor run, and the same
            // bytes go once more
            // with no 200, the service may hold the request: not sent again
            Err(Error::Idle) if retry && tried.status == Some(200) && !heard && !remote_tool && !idled => {
                idled = true;
                if let Some(f) = tried.api_failures.last_mut().filter(|f| f.try_no == tried.tries) {
                    f.retried = true;
                }
                continue;
            }
            _ => {}
        }
        return got;
    }
}

fn login_error(failure: super::super::auth::Failure) -> Error {
    Error::Failed(failure.into())
}

struct FailedAttempt {
    route: Route,
    status: Option<u16>,
    error: String,
    usage: responses::Usage,
    ms: u64,
}

/// What a request's tries came to, besides its answer.
#[derive(Default)]
pub struct Tried {
    pub tries: u32,
    pub route: Route,
    /// The last try's HTTP status; none when no answer came.
    pub status: Option<u16>,
    /// The code of the last try's error, as the service named it.
    pub code: Option<String>,
    /// The plan's usage its answer's head said; every kind of request
    /// tells it.
    pub limits: Vec<crate::runtime::agents::Limit>,
    pub api_limits: Option<responses::ApiLimits>,
    pub(super) api_observed: Option<Instant>,
    /// What the service said of each API try that failed, for the local
    /// log; none when every try completed.
    pub api_failures: Vec<responses::ApiFailure>,
    plan_refusal: Option<&'static str>,
    previous: Vec<FailedAttempt>,
    ms: u64,
}

impl Tried {
    fn last_failure(&self) -> Option<&responses::ApiFailure> {
        self.api_failures.last().filter(|f| f.try_no == self.tries)
    }

    fn unretried_failure(&self) -> Option<&responses::ApiFailure> {
        self.api_failures.last().filter(|f| !f.retried)
    }

    fn attempt_code(&self) -> Option<&str> {
        self.code.as_deref().or_else(|| self.last_failure()?.code.as_deref())
    }

    fn last_failed_usage(&self) -> responses::Usage {
        self.last_failure().and_then(|f| f.usage).unwrap_or_default()
    }

    fn refused(&self, error: &Error) -> Option<&'static str> {
        match error {
            Error::Status(_, _) | Error::Failed(_) => self.plan_refusal,
            _ => None,
        }
    }

    pub(super) fn retry(&self, result: &Result<responses::Usage, Error>) -> TurnRetry {
        if result.as_ref().err().and_then(|e| self.refused(e)) == Some(super::super::USAGE_LIMIT) {
            TurnRetry::PlanLimit
        } else if matches!(result, Err(Error::Failed(_) | Error::Status(_, _)))
            && self.unretried_failure().is_some_and(|f| f.refusal() == responses::ApiRefusal::CyberPolicy)
        {
            TurnRetry::Refused(super::super::CYBER_REFUSAL_REASON)
        } else {
            TurnRetry::Never
        }
    }

    pub(super) fn typed_error(&self, error: Error) -> Error {
        let Some(code) = self.refused(&error) else { return error };
        let Some(message) = responses::meaning(code, None) else { return error };
        let message = if let Error::Status(status, _) = error { format!("HTTP {status}: {message}") } else { message };
        Error::PlanRefused { limited: code == super::super::USAGE_LIMIT, message }
    }
}

/// Keeps the request that `got` as a row of openai_requests: its id; a row
/// that cannot be kept is lost, and the turn goes on.
pub fn keep(store: &Session, row: &store::Request, got: &mut Result<responses::Usage, Error>, tried: &Tried) -> Option<i64> {
    keep_on(store, row, got, tried, false).ok()
}

/// Keeps the request as `keep`, and logs its failed API tries: the error
/// line of the last names its code, and where the log is or that it could
/// not be written. The row keeps the error's kind. Why the row could not
/// be kept, when it could not.
pub(super) fn keep_on(
    store: &Session,
    row: &store::Request,
    got: &mut Result<responses::Usage, Error>,
    tried: &Tried,
    change_route: bool,
) -> stoolap::Result<i64> {
    let id = keep_row(store, row, got, tried, change_route);
    if !tried.api_failures.is_empty() {
        let log = match super::super::failures::write(row, &tried.api_failures) {
            Some(path) => format!(" Details: {}", path.display()),
            None => " Collab cannot write the OpenAI API error log.".to_owned(),
        };
        if let Some(last) = tried.unretried_failure() {
            if last.refusal() == responses::ApiRefusal::CyberPolicy {
                if let Err(Error::Failed(said) | Error::Status(_, said)) = got {
                    *said = format!("{} Collab did not retry it. Retry asks the member to continue.", super::super::CYBER_REFUSAL_REASON);
                }
                return id;
            }
            let end = if tried.route == Route::Plan {
                let mut end = format!(". {}", last.stream_note());
                if last.code.as_deref() == Some(super::super::USAGE_LIMIT)
                    && let Some(at) = tried
                        .limits
                        .iter()
                        .filter(|l| l.used >= 1.0 && l.resets > 0)
                        .map(|l| l.resets)
                        .max()
                        .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
                {
                    end.push_str(&format!(" Reset: {}.", at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S %:z")));
                }
                end + &log
            } else {
                last.note() + &log
            };
            match got {
                Err(Error::Failed(said)) if tried.route == Route::Plan && said == "OpenAI did not complete the response" => {
                    *said = end.trim_start_matches(". ").to_owned();
                }
                Err(Error::Failed(said) | Error::RetryExhausted(said) | Error::Status(_, said)) => said.push_str(&end),
                Err(e @ (Error::Bad(_) | Error::Io(_) | Error::Idle)) => *e = Error::Failed(format!("{e}{end}")),
                _ => {}
            }
        }
    }
    id
}

fn keep_row(store: &Session, row: &store::Request, got: &Result<responses::Usage, Error>, tried: &Tried, change_route: bool) -> stoolap::Result<i64> {
    let usage = got.as_ref().copied().unwrap_or_else(|_| tried.last_failed_usage());
    // a /stop in the wait after a refusal is why it ended, not the
    // refusal's code; the refusal's status stays
    // a compaction's answer is unkept until its summary is the
    // conversation (items_set): a restart before that keeps the context
    let error = match got {
        Ok(_) if matches!(row.kind, "compact" | "transition") => Some("unkept"),
        Ok(_) => None,
        Err(e) => Some(attempt_error(e, tried.code.as_deref())),
    };
    let end = store::Ended { usage: &usage, status: tried.status, error, tries: 1, ms: tried.ms };
    if tried.previous.is_empty() && !change_route {
        return store.request_add_on(row, &end, tried.route);
    }
    let previous = tried.previous.iter().map(|p| (store::Ended { usage: &p.usage, status: p.status, error: Some(&p.error), tries: 1, ms: p.ms }, p.route));
    store.request_add_attempts(row, previous.chain(std::iter::once((end, tried.route))), change_route.then_some(tried.route))
}

fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn attempt_error<'a>(error: &Error, code: Option<&'a str>) -> &'a str {
    if matches!(error, Error::Stopped) {
        return "stopped";
    }
    code.unwrap_or(match error {
        Error::Stopped => "stopped",
        Error::Idle => "idle",
        Error::Late => "late",
        Error::Io(_) => "io",
        Error::Status(..) => "status",
        Error::Bad(_) => "bad",
        Error::Failed(_) | Error::RetryExhausted(_) | Error::PlanRefused { .. } => "failed",
        Error::Full => "full",
        Error::EncryptedReasoning => "invalid_encrypted_content",
    })
}

/// Waits until `end` or /stop.
fn pause_until(end: Instant, stop: &AtomicBool) -> Result<(), Error> {
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
}
