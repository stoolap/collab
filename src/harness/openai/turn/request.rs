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
    send_on(url, login, session, body, stop, held, retry, tried, None, on)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn send_on(
    url: &str,
    login: &mut dyn Login,
    session: &str,
    body: &[u8],
    stop: &AtomicBool,
    held: &dyn Fn() -> bool,
    retry: bool,
    tried: &mut Tried,
    api: Option<ApiRetry<'_>>,
    mut on: impl FnMut(Event<'_>),
) -> Result<responses::Usage, Error> {
    // no retry: a 401 is not renewed and a 503 not waited out
    let waits: &[Duration] = if retry { &BUSY } else { &[] };
    let (mut renewed, mut busy) = (!retry, waits.iter());
    let (mut api_token, mut api_retries, mut api_waited) = (None, 0, Duration::ZERO);
    // sent again after a silent stream; and whether the screen says so now
    let (mut idled, mut resending) = (false, false);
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
            tried.code = Some(super::super::USAGE_LIMIT.to_owned());
            return Err(Error::Status(429, responses::meaning(super::super::USAGE_LIMIT, None).unwrap_or_default()));
        }
        if api_token.take().is_some()
            && let Some(f) = tried.api_failures.last_mut()
        {
            f.retried = true;
        }
        tried.tries += 1;
        tried.route = route;
        (tried.status, tried.code) = (None, None);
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
        let got = responses::stream(route, url, headers, body, stop, idle(), |e| match e {
            Event::Status(s) => tried.status = Some(s),
            Event::Code(c) => tried.code = Some(c.to_owned()),
            Event::Limits(l) => tried.limits = l,
            Event::ApiLimits(l) => {
                tried.api_limits = Some(l);
                tried.api_observed = Some(Instant::now());
            }
            Event::ApiFailure(mut f) => {
                // a refusal may quote the key or the request
                f.drop_echoes(&token, body);
                f.try_no = tried.tries;
                tried.api_failures.push(*f);
            }
            e @ (Event::Text(_) | Event::Summary(_) | Event::Item(_)) if !heard => {
                heard = true;
                if resending {
                    resending = false;
                    on(Event::Resending(false));
                }
                on(e)
            }
            e => on(e),
        });
        if resending {
            resending = false;
            on(Event::Resending(false));
        }
        super::super::mark_low(url, tried.code.as_deref());
        if !tried.limits.is_empty() {
            super::super::mark_used(url, login.sign_in(), &tried.limits);
        }
        let failure = tried.api_failures.last_mut().filter(|f| f.try_no == tried.tries);
        let refusal = failure.as_ref().map(|f| f.refusal());
        if let Some(api) = &api {
            if got.is_ok() {
                on(Event::ApiAttempt(ApiAttempt::Commit));
            } else if let Some(responses::ApiRefusal::RateLimit(hint)) = refusal {
                let now = Instant::now();
                if retry
                    && api_retries < 2
                    && api.active()
                    && !stop.load(Ordering::Relaxed)
                    && let Some(report) = failure.as_deref()
                    && let Some(delay) = api.delay(hint, report, now)
                {
                    on(Event::ApiAttempt(ApiAttempt::Discard(Some(now + delay))));
                    if let Err(e) = pause_until(now + delay, stop) {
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
                if retry && (api_retries == 2 || hint.is_some_and(|d| d > API_WAIT_MAX)) {
                    let why = if api_retries == 2 {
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
        if refusal == Some(responses::ApiRefusal::Quota) {
            let message = "The OpenAI API quota is exhausted. Check the project's credit and spending limit".into();
            return Err(match got {
                Err(Error::Status(status, _)) => Error::Status(status, message),
                _ => Error::Failed(message),
            });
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
                    pause(*wait, stop)?;
                    continue;
                }
            }
            // nothing came: nothing of it is kept nor run, and the same
            // bytes go once more
            // with no 200, the service may hold the request: not sent again
            Err(Error::Idle) if retry && tried.status == Some(200) && !heard && !idled => {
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
}

/// Keeps the request that `got` as a row of openai_requests: its id; a row
/// that cannot be kept is lost, and the turn goes on.
pub fn keep(store: &Session, row: &store::Request, got: &mut Result<responses::Usage, Error>, tried: &Tried, start: Instant) -> Option<i64> {
    keep_on(store, row, got, tried, start, false).ok()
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
    start: Instant,
    change_route: bool,
) -> stoolap::Result<i64> {
    let id = keep_row(store, row, got, tried, start, change_route);
    if !tried.api_failures.is_empty() {
        let log = match super::super::failures::write(row, &tried.api_failures) {
            Some(path) => format!(" Details: {}", path.display()),
            None => " Collab cannot write the OpenAI API error log.".to_owned(),
        };
        if let Some(last) = tried.api_failures.last().filter(|f| !f.retried) {
            let end = last.note() + &log;
            match got {
                Err(Error::Failed(said) | Error::Status(_, said)) => said.push_str(&end),
                Err(e @ (Error::Bad(_) | Error::Io(_) | Error::Idle)) => *e = Error::Failed(format!("{e}{end}")),
                _ => {}
            }
        }
    }
    id
}

fn keep_row(
    store: &Session,
    row: &store::Request,
    got: &Result<responses::Usage, Error>,
    tried: &Tried,
    start: Instant,
    change_route: bool,
) -> stoolap::Result<i64> {
    let none = responses::Usage::default();
    // a /stop in the wait after a refusal is why it ended, not the
    // refusal's code; the refusal's status stays
    // a compaction's answer is unkept until its summary is the
    // conversation (items_set): a restart before that keeps the context
    let error = match (got, tried.code.as_deref()) {
        (Ok(_), _) if matches!(row.kind, "compact" | "transition") => Some("unkept"),
        (Ok(_), _) => None,
        (Err(Error::Stopped), _) => Some("stopped"),
        (Err(_), Some(code)) => Some(code),
        (Err(e), None) => Some(match e {
            Error::Stopped => "stopped",
            Error::Idle => "idle",
            Error::Io(_) => "io",
            Error::Status(..) => "status",
            Error::Bad(_) => "bad",
            Error::Failed(_) => "failed",
            Error::Full => "full",
            Error::EncryptedReasoning => "invalid_encrypted_content",
        }),
    };
    let ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let end = store::Ended { usage: got.as_ref().unwrap_or(&none), status: tried.status, error, tries: tried.tries, ms };
    if change_route { store.request_add_with_route(row, &end, tried.route) } else { store.request_add_on(row, &end, tried.route) }
}

/// Now, in unix ms: a turn's key in openai_requests.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Waits `d`, or until /stop.
fn pause(d: Duration, stop: &AtomicBool) -> Result<(), Error> {
    pause_until(Instant::now() + d, stop)
}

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
