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

//! Spend: what each member spent, the plans' limits, the request counts and their words.

use std::borrow::Cow;

use super::*;
use crate::harness::provider::{ApiLimits, Estimate, Route, WeeklyQuota, read_weekly_quota};
use crate::runtime::member::Limit;

pub(super) const ANTIGRAVITY_LIMIT: &str = "antigravity_";
const QUOTA_INTERVAL: Duration = Duration::from_secs(120);
const QUOTA_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
enum Quota {
    #[default]
    Idle,
    Loading,
    Ready {
        rows: Vec<QuotaLimit>,
        stamp: String,
    },
    Unavailable(&'static str),
}

struct QuotaLimit {
    key: String,
    window: String,
    used: f64,
    resets: Option<i64>,
}

pub(crate) struct AntigravityUsage {
    stop: Arc<AtomicBool>,
    pub(super) quota: Option<Result<Vec<WeeklyQuota>, io::ErrorKind>>,
    tokens: Vec<(String, [u64; 4])>,
}

fn recorded_tokens(hub: &Hub, names: Vec<String>, stop: &AtomicBool) -> Vec<(String, [u64; 4])> {
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut usage = Vec::new();
    for name in names {
        while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
            if let Some(tokens) = hub.try_read(|s| s.kept_tokens(&name)) {
                if let Ok(tokens) = tokens {
                    usage.push((name, tokens));
                }
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    usage
}

/// The Spend sheet's own state.
pub(crate) struct State {
    /// Terminal line at which the member list starts in Spend.
    list_top: std::cell::Cell<u16>,
    context_selection: Vec<usize>,
    /// Tern's members menu over the context chart shows.
    pub(super) context_menu: bool,
    pub(super) context_chart: [std::cell::RefCell<Option<tsp::ContextChart>>; 2],
    pub(crate) activity: super::activity::Activity,
    /// Spend's OpenAI API limits line and the limits it says: made again
    /// only when a response says new ones, not each frame.
    api_limits_line: std::cell::RefCell<Option<(ApiLimits, String)>>,
    /// When /spend last asked codex for its plan's limits.
    pub(super) codex_read: Option<Instant>,
    pub(super) codex_missing: bool,
    /// The codex program /spend asks; a test's fake one counts its starts.
    pub(super) codex: String,
    /// How long one read may take: 20 s, a test's shorter.
    pub(super) codex_wait: Duration,
    /// The read running now, which `/stop @all` and quitting end, and its
    /// thread.
    codex_stop: Option<(Arc<AtomicBool>, thread::JoinHandle<()>)>,
    pub(super) agy: String,
    pub(super) quota_read: Option<Instant>,
    quota: Quota,
    antigravity_read: Option<Arc<AtomicBool>>,
    antigravity_worker: Option<thread::JoinHandle<()>>,
    /// USD reported by member turns since the last merge or restart.
    pub(super) unmerged_usd: f64,
    /// What the Claude recaps paid the API, as Spend last opened.
    pub(super) recaps: f64,
    history_pending: bool,
}

impl State {
    pub(super) fn new() -> Self {
        Self {
            list_top: Default::default(),
            context_selection: Vec::new(),
            context_menu: false,
            context_chart: Default::default(),
            activity: Default::default(),
            api_limits_line: Default::default(),
            codex_read: None,
            codex_missing: false,
            codex: "codex".into(),
            codex_wait: Duration::from_secs(20),
            codex_stop: None,
            agy: "agy".into(),
            quota_read: None,
            quota: Quota::Idle,
            antigravity_read: None,
            antigravity_worker: None,
            unmerged_usd: 0.0,
            recaps: 0.0,
            history_pending: false,
        }
    }
}

fn quota_limits(quota: &[WeeklyQuota]) -> (Vec<QuotaLimit>, Vec<Limit>) {
    let mut rows = Vec::with_capacity(quota.len());
    let mut strictest: Vec<&WeeklyQuota> = Vec::new();
    for (i, q) in quota.iter().enumerate() {
        rows.push(QuotaLimit {
            key: format!("quota-{i}"),
            window: format!("{} · 7-day", q.group),
            used: 1.0 - q.remaining,
            resets: q.reset.map(|at| at.timestamp()),
        });
        // Spend shows every bucket. The stream keeps one state per group.
        if let Some(old) = strictest.iter_mut().find(|old| old.group == q.group) {
            if q.remaining < old.remaining || (q.remaining == old.remaining && q.reset > old.reset) {
                *old = q;
            }
        } else {
            strictest.push(q);
        }
    }
    let limits = strictest
        .into_iter()
        .map(|q| {
            let status = if q.remaining == 0.0 {
                "rejected"
            } else if q.remaining < 0.2 {
                "allowed_warning"
            } else {
                "allowed"
            };
            Limit {
                name: format!("{ANTIGRAVITY_LIMIT}{}", q.group),
                used: 1.0 - q.remaining,
                resets: q.reset.map_or(0, |at| at.timestamp()),
                status: status.into(),
            }
        })
        .collect();
    (rows, limits)
}

#[derive(Clone, Copy)]
pub(crate) enum MemberUsage {
    Usd(f64),
    Tokens([u64; 3]),
}

impl MemberUsage {
    pub(crate) fn compact(self) -> String {
        match self {
            Self::Usd(usd) => format!("${usd:.2}"),
            Self::Tokens([input, _, output]) => format!("{} tok", short_count(input.saturating_add(output))),
        }
    }

    pub(crate) fn detail(self) -> String {
        match self {
            Self::Usd(usd) => format!("${usd:.2} reported"),
            Self::Tokens([input, cached, output]) => {
                let percent = cached.saturating_mul(100).checked_div(input).unwrap_or(0).min(100);
                format!("{} in ({percent}% cached) · {} out", short_count(input), short_count(output))
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct GroupUsage {
    pub(crate) usd: Option<f64>,
    pub(super) tokens: Option<u64>,
    pub(crate) unmeasured: usize,
}

impl GroupUsage {
    pub(crate) fn compact(self) -> String {
        use std::fmt::Write as _;
        if self.usd.is_none() && self.tokens.is_none() {
            return String::new();
        }
        let mut words = self.usd.map_or_else(String::new, |usd| format!("${usd:.2}"));
        if let Some(tokens) = self.tokens {
            let sep = if words.is_empty() { "" } else { " · " };
            let _ = write!(words, "{sep}{} tok", short_count(tokens));
        }
        if self.unmeasured > 0 {
            let sep = if words.is_empty() { "" } else { " · " };
            let _ = write!(words, "{sep}{} unmeasured", self.unmeasured);
        }
        words
    }
}

const REPORTED_USD_SCOPE: &str = "USD covers reporting members only · API-equivalent estimate";
/// Said in place of dollars for a Claude Code member at an API address that
/// is not Anthropic's.
pub(crate) const PRICE_UNKNOWN: &str = "price not known";

/// A side answer's cost before the rest of its line.
pub(super) fn side_cost(cost: harness::SideCost) -> String {
    match cost {
        harness::SideCost::Usd(usd) => format!("${usd:.2}, "),
        harness::SideCost::Unknown => format!("{PRICE_UNKNOWN}, "),
    }
}

/// Whether `line` of a done's note is its receipt, "· 14m · $1.20": it
/// ends with what the task cost, or that its price is not known.
pub(crate) fn receipt_line(line: &str) -> bool {
    line.starts_with("· ") && (line.contains(" · $") || line.contains(" · price not known"))
}

/// The members of `members` whose price is not known: "@kite, @moss"; none
/// with no such member.
pub(super) fn unpriced(members: &[&Agent]) -> Option<String> {
    let mut names = String::new();
    for a in members.iter().filter(|a| a.price_unknown()) {
        names.push_str(if names.is_empty() { "@" } else { ", @" });
        names.push_str(&a.name);
    }
    (!names.is_empty()).then_some(names)
}

/// An API key's limits as a response's head said them: "tokens 963k of
/// 1M left · resets in 2s · requests 4,999 of 5,000 left". A reset under
/// half a second is left out.
pub(super) fn api_limit_words(limits: &ApiLimits) -> String {
    use std::fmt::Write as _;
    let mut words = String::new();
    let tokens = [("tokens", limits.tokens), ("project tokens", limits.project_tokens)].map(|(name, l)| (name, l, short_count as fn(u64) -> String));
    for (name, l, n) in tokens.into_iter().chain([("requests", limits.requests, grouped as fn(u64) -> String)]) {
        let sep = if words.is_empty() { "" } else { " · " };
        let _ = match (l.remaining, l.limit) {
            (Some(left), Some(limit)) => write!(words, "{sep}{name} {} of {} left", n(left), n(limit)),
            (Some(left), None) => write!(words, "{sep}{name} {} left", n(left)),
            (None, Some(limit)) => write!(words, "{sep}{name} limit {}", n(limit)),
            _ => continue,
        };
        let secs = l.reset.map_or(0, |r| r.as_secs_f64().round() as u64);
        let _ = match secs {
            0 => Ok(()),
            1..60 => write!(words, " · resets in {secs}s"),
            60..3600 => write!(words, " · resets in {}m {}s", secs / 60, secs % 60),
            _ => write!(words, " · resets in {}h {}m", secs / 3600, secs % 3600 / 60),
        };
    }
    words
}

/// Fewer than a tenth of the key's tokens are left.
pub(super) fn api_tokens_low(limits: &ApiLimits) -> bool {
    matches!((limits.tokens.remaining, limits.tokens.limit), (Some(left), Some(limit)) if left.saturating_mul(10) < limit)
}

/// A count of tokens, short: "950", "962k", "1M", "1.5M".
pub(super) fn short_count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}k", n / 1000),
        _ => {
            let m = format!("{:.1}", n as f64 / 1e6);
            format!("{}M", m.strip_suffix(".0").unwrap_or(&m))
        }
    }
}

/// A count with a comma each three digits: "4,999".
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// A member's context on Spend's Members row: "2% · 23k of 1.1m tokens"
/// once its window and tokens are known, the share first.
pub(crate) fn spend_context(a: &Agent) -> String {
    match context_share(a.context, a.window) {
        _ if a.window == 0 => "context unknown".into(),
        Some((share, _)) => format!("{share} · {} tokens", of_window(a)),
        None => format!("{} tokens", of_window(a)),
    }
}

pub(super) fn api_estimate(estimate: Estimate) -> String {
    if estimate.requests == 0 {
        return "no recorded requests".into();
    } else if estimate.unpriced == estimate.requests {
        return "price unknown".into();
    }
    let cents = estimate.whole_cents();
    let amount =
        if cents == 0 && estimate.dollars() > 0.0 { "less than $0.01 recorded".into() } else { format!("at least ${}.{:02}", cents / 100, cents % 100) };
    if estimate.unpriced > 0 { format!("{amount} · {} unpriced", estimate.unpriced) } else { amount }
}

pub(super) const API_EXCLUSIONS: &str = "List-price estimate excludes unpriced models, web search fees, and image charges.";
pub(super) const API_LONG_CONTEXT: &str = "The estimate also excludes the long-context surcharge.";
/// Spend's OpenAI line while a member is on the ChatGPT plan now; an
/// earlier plan request does not keep it.
pub(super) const PLAN_USAGE: &str = "ChatGPT plan · subscription";
/// Spend's OpenAI line with no sign-in: no plan and no limits show.
pub(super) const OPENAI_SIGNED_OUT: &str = "Not signed in. /login openai signs in.";
/// An OpenAI member's Spend value with no sign-in.
pub(super) const SPEND_SIGNED_OUT: &str = "not signed in";

/// An OpenAI member's session's tokens and requests, as its card and the
/// Spend sheet say them; none before its first request.
pub(crate) fn requests(a: &Agent) -> Option<String> {
    let [requests, input, cached, output] = a.tokens;
    // the count last: a narrow line cuts it before the tokens
    let calls = if requests == 1 { "request" } else { "requests" };
    (requests > 0).then(|| format!("{} in, {} cached, {} out in {} {calls}", count(input), count(cached), count(output), count(requests)))
}

/// Whether a member's Spend row opens with ▸ on its token line: an
/// Antigravity member has no request count, only the tokens of its turns.
pub(crate) fn spend_detail_available(a: &Agent) -> bool {
    let f = a.harness.features();
    if f.turn_tokens || a.sums_turns() { a.tokens[1..].iter().any(|&n| n > 0) } else { a.tokens[0] > 0 }
}

/// A member's token line under its opened Spend row. An Antigravity
/// member's tokens are the sum `agents.antigravity_*` keeps under its name:
/// every Antigravity turn recorded, across restarts and removals.
pub(crate) fn spend_tokens(a: &Agent, expanded: bool) -> Option<String> {
    if !expanded || !spend_detail_available(a) {
        return None;
    }
    let f = a.harness.features();
    if f.turn_tokens || a.sums_turns() {
        let [_, input, cached, output] = a.tokens;
        Some(format!("{} in, {} cached, {} out in all recorded turns", count(input), count(cached), count(output)))
    } else {
        requests(a)
    }
}

/// How an OpenAI member's usage limit's name starts, for tests that make
/// one: `Provider::usage_window` reads it.
#[cfg(test)]
pub(super) const OPENAI_LIMIT: &str = "openai_";

/// The ChatGPT plan's window of an OpenAI member's usage limit, as
/// "five_hour"; None for another limit.
pub(super) fn openai_window(name: &str) -> Option<&str> {
    Provider::group_account().usage_window(name)
}

/// How a limit the codex program read starts.
const CODEX_LIMIT: &str = "codex_";

/// Whether a usage limit is the ChatGPT plan's: an OpenAI member's or
/// the codex program's. A sign-out or another account's sign-in drops
/// them.
pub(super) fn plan_limit(name: &str) -> bool {
    name.starts_with(CODEX_LIMIT) || openai_window(name).is_some()
}

/// The usage limits Spend shows: a window the codex program read only when
/// no OpenAI answer said the same window, as both are the ChatGPT plan's
/// (the other windows stay).
pub(super) fn shown_limits(limits: &[Limit]) -> impl Iterator<Item = &Limit> {
    limits.iter().filter(|l| {
        let Some(window) = l.name.strip_prefix(CODEX_LIMIT) else { return true };
        !limits.iter().any(|n| openai_window(&n.name) == Some(window))
    })
}

/// The ChatGPT plan's usage on an OpenAI member's card, "plan 5-hour 12% ·
/// 7-day 40% · resets at 14:30" (the reset of the window used most).
/// No usage shown until an OpenAI response reports it.
pub(super) fn plan_words(a: &Agent, limits: &[Limit]) -> Option<String> {
    if a.harness.features().billing != harness::Billing::Collab {
        return None;
    }
    let mut words = String::new();
    let mut most: Option<&Limit> = None;
    for l in limits.iter().filter(|l| openai_window(&l.name).is_some()) {
        words.push_str(&format!("{} {} {:.0}%", if words.is_empty() { "plan" } else { " ·" }, limit_window(&l.name).1, l.used * 100.0));
        most = most.filter(|m| m.used >= l.used).or(Some(l));
    }
    let most = most?;
    if let Some(at) = resets_at(most.resets, chrono::Local::now()) {
        words.push_str(&format!(" · resets {at}"));
    }
    Some(words)
}

/// An OpenAI member's card as it was before a restart, until its first turn
/// after it: its session's context after its last answered request of the
/// conversation, of its model's window, and its session's requests.
/// Others' come with their turns. The window is its model's on
/// `route`, the kept credential's.
pub(super) fn openai_card(a: &mut Agent, hub: &Hub, default: Option<&str>, route: Route) {
    let Some(session) = a.session.clone().filter(|_| a.harness.features().records_requests) else { return };
    let Some(provider) = Provider::for_kind(a.harness) else { return };
    a.window = provider.window(a.model.as_deref().or(default).unwrap_or_default(), route);
    let after = counted_to(a, &session);
    let (new, last) = hub.write(|s| stoolap::Result::Ok((s.request_usage(&session, after)?, s.last_in(&session)?))).unwrap_or_default();
    add_requests(a, &session, new);
    (a.last_compact, a.last, a.last_at) = (last.compact, last.tokens, last.at);
    a.context = crate::store::context_of(last);
    kept_prompt(a, hub, &session);
}

/// Reads `session`'s kept prompt into `a.prompt_tokens`, its size: once a
/// session, and again after a compaction, when the prompt may change.
pub(super) fn kept_prompt(a: &mut Agent, hub: &Hub, session: &str) {
    if !a.last_compact && a.prompt_tokens.as_ref().is_some_and(|p| p.0 == session) {
        return;
    }
    // a session from before prompts were kept has none: read once too
    if let Some(provider) = Provider::for_kind(a.harness)
        && let Ok(kept) = hub.write(|s| s.prompt_of(session))
    {
        let parts = kept.map_or([0; 4], |(text, tools)| provider.prompt_tokens(&text, tools));
        a.prompt_tokens = Some((session.to_owned(), parts));
    }
}

/// The id of the last request of `session` that `a`'s tokens count: 0 for
/// none or another session's.
pub(super) fn counted_to(a: &Agent, session: &str) -> i64 {
    a.tokens_to.as_ref().filter(|t| t.0 == session).map_or(0, |t| t.1)
}

/// Adds `session`'s requests after counted_to, up to request `to`, to
/// `a`'s tokens.
pub(super) fn add_requests(a: &mut Agent, session: &str, (to, new, reset): (i64, [u64; 4], bool)) {
    match &mut a.tokens_to {
        Some((s, last)) if s == session && !reset => {
            *last = to;
            for (t, n) in a.tokens.iter_mut().zip(new) {
                *t += n;
            }
        }
        _ => (a.tokens_to, a.tokens) = (Some((session.to_owned(), to)), new),
    }
}

/// A count of tokens, short: "950", "12K", "3.4M".
pub(super) fn count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}K", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// A usage limit by company: "five_hour" is "Claude 5-hour" and
/// "openai_five_hour" is "OpenAI 5-hour".
pub(super) fn limit_name(name: &str) -> String {
    let (company, window) = limit_window(name);
    format!("{company} {window}")
}

pub(super) fn limit_window(name: &str) -> (&'static str, Cow<'static, str>) {
    if let Some(group) = name.strip_prefix(ANTIGRAVITY_LIMIT) {
        return ("Antigravity", Cow::Owned(format!("{group} 7-day")));
    }
    let (company, name) = match name.strip_prefix(CODEX_LIMIT).or_else(|| openai_window(name)) {
        Some(n) => ("OpenAI", n),
        None => ("Claude", name),
    };
    let window = match name {
        "five_hour" => Cow::Borrowed("5-hour"),
        "seven_day" => Cow::Borrowed("7-day"),
        // The Claude plan's Fable row, not a separate extra usage charge.
        "seven_day_overage_included" if company == "Claude" => Cow::Borrowed("Fable 7-day"),
        _ => Cow::Owned(name.replace('_', " ")),
    };
    (company, window)
}

/// What Spend says of a limit whose reset time has passed: its share is
/// the one before the reset until the next answer or query brings a new one.
pub(super) const RESET_PASSED: &str = "reset since · not updated yet";

/// Adds a limit's words on Spend after its share to `words`, " · resets at
/// 18:00". Returns whether the share is stale and the reset text without
/// the separator. An unknown reset adds nothing. `hour12`: "at 6:00 PM".
pub(crate) fn limit_reset(words: &mut String, resets: Option<i64>, hour12: bool) -> (bool, Option<&str>) {
    use std::fmt::Write as _;
    let Some(secs) = resets else { return (false, None) };
    words.push_str(" · ");
    let start = words.len();
    let at = resets_on_clock(secs, chrono::Local::now(), hour12);
    let stale = at.is_none();
    if let Some(at) = at {
        let _ = write!(words, "resets {at}");
    } else {
        words.push_str(RESET_PASSED);
    }
    (stale, Some(&words[start..]))
}

/// When a usage limit resets (unix seconds), in `now`'s time zone, after
/// "resets": "at 18:00" on `now`'s day, "Sat 18:00" within a week, "Dec 20
/// 18:00" later. None once it has passed (or is unknown, 0): the share shown
/// is then from before the reset.
pub(super) fn resets_at<Tz: chrono::TimeZone>(secs: i64, now: chrono::DateTime<Tz>) -> Option<impl std::fmt::Display>
where
    Tz::Offset: std::fmt::Display,
{
    resets_on_clock(secs, now, false)
}

/// resets_at, on a 12-hour clock when `hour12`: "at 6:00 PM".
fn resets_on_clock<Tz: chrono::TimeZone>(secs: i64, now: chrono::DateTime<Tz>, hour12: bool) -> Option<impl std::fmt::Display>
where
    Tz::Offset: std::fmt::Display,
{
    let at = chrono::DateTime::from_timestamp(secs, 0)?.with_timezone(&now.timezone());
    let fmt = if at <= now {
        return None;
    } else if at.date_naive() == now.date_naive() {
        if hour12 { "at %-I:%M %p" } else { "at %H:%M" }
    } else if secs - now.timestamp() < chrono::TimeDelta::days(7).num_seconds() {
        if hour12 { "%a %-I:%M %p" } else { "%a %H:%M" }
    } else if hour12 {
        "%b %-d %-I:%M %p"
    } else {
        "%b %-d %H:%M"
    };
    Some(at.format(fmt))
}

/// How a Claude Code member pays, as its process's init and its `claude
/// auth status` said; Unknown before its start.
pub(super) fn claude_paid(a: &Agent) -> Paid {
    a.paid()
}

/// How `a`'s turns are paid, as Spend says its route; the hub reads the
/// OpenAI login only when it picks a member. A Claude member before its
/// init, and a wrapper member, are not on a plan.
pub(super) fn pays(a: &Agent) -> hub::Pays {
    match a.harness.features().billing {
        harness::Billing::Login if claude_paid(a) == Paid::Plan => hub::Pays::Plan,
        harness::Billing::Collab => hub::Pays::OpenAi,
        harness::Billing::Login | harness::Billing::Unknown | harness::Billing::Quota => hub::Pays::Other,
    }
}

/// Spend's line where the Claude limits would be, when every started
/// Claude member pays the API: Claude Code sends its limits
/// (`rate_limit_event`) only on a subscription.
/// It sits under the Claude heading.
pub(super) const CLAUDE_NO_LIMITS: &str = "API: Claude Code sends no limit data on this route";

/// Spend's line of a Claude subscription, as PLAN_USAGE is OpenAI's.
pub(super) const CLAUDE_PLAN: &str = "Claude plan · subscription";
/// Spend's Claude line before the members said how they pay, or when they
/// pay differently: it shows no plan nor API figures.
pub(super) const CLAUDE_ROUTE_UNKNOWN: &str = "Login not known yet: no plan or API figures";
/// A member's Spend value while its route is not known.
pub(super) const SPEND_ROUTE_UNKNOWN: &str = "login not known";

/// Spend's line of the dollars the Claude members spent on the API, from
/// their turns kept since `turns.api` was added.
pub(super) fn claude_api_line(members: &[&Agent]) -> String {
    let mut members = members.iter().filter(|a| a.harness.features().billing == harness::Billing::Login && a.known_usd().is_some()).peekable();
    if members.peek().is_none() {
        "Claude API · usage not reported".into()
    } else {
        let api: f64 = members.map(|a| a.api_spent).sum();
        format!("Claude API · ${api:.2}")
    }
}

/// How the Claude members pay, as Spend's Claude section says it: none
/// with no Claude member; Unknown until a started one said it, and when
/// the started ones differ. One at another address (`unpriced`) says none.
pub(super) fn claude_route(members: &[&Agent]) -> Option<Paid> {
    let mut claude = members.iter().filter(|a| a.harness.features().billing == harness::Billing::Login && !a.price_unknown()).peekable();
    claude.peek()?;
    let mut paid = claude.filter(|a| a.init.is_some()).map(|a| claude_paid(a));
    let first = paid.next().unwrap_or(Paid::Unknown);
    Some(if matches!(first, Paid::Plan | Paid::Api) && paid.all(|p| p == first) { first } else { Paid::Unknown })
}

/// A line of a provider's section in Spend, as both front ends draw it.
pub(crate) enum SpendLine<'a> {
    /// Its tern key, its words, dim, and a warning's colour.
    Text { key: &'static str, text: String, dim: bool, warn: bool },
    /// A usage limit's bar.
    Limit { key: &'a str, window: Cow<'a, str>, used: f64, resets: Option<i64> },
}

impl App {
    /// Read the in-memory ledger seeded at startup and updated after each
    /// committed request. Do not query usage rows when drawing a frame.
    pub(crate) fn member_usage(&self, a: &Agent) -> Option<MemberUsage> {
        if let Some(usd) = a.known_usd() {
            return Some(MemberUsage::Usd(usd));
        }
        let f = a.harness.features();
        let tokens = if f.records_requests {
            self.hub.api_spend.member(&a.name).tokens
        } else if f.turn_tokens || a.sums_turns() {
            let [_, input, cached, output] = a.tokens;
            [input, cached, output]
        } else {
            return None;
        };
        (tokens[0] > 0 || tokens[2] > 0).then_some(MemberUsage::Tokens(tokens))
    }

    pub(crate) fn group_usage<'a>(&self, members: impl IntoIterator<Item = &'a Agent>) -> GroupUsage {
        let mut total = GroupUsage::default();
        for a in members {
            match self.member_usage(a) {
                Some(MemberUsage::Usd(usd)) => *total.usd.get_or_insert(0.0) += usd,
                Some(MemberUsage::Tokens([input, _, output])) => {
                    let sum = total.tokens.get_or_insert(0);
                    *sum = sum.saturating_add(input).saturating_add(output);
                }
                None => total.unmeasured += 1,
            }
        }
        total
    }

    pub(crate) fn usage_detail(&self, a: &Agent) -> String {
        self.member_usage(a).map_or_else(|| "Usage not recorded".into(), MemberUsage::detail)
    }

    /// Member `a`'s usage where no route stands beside it, as `words` says
    /// it: with a price that is not known said after it.
    pub(crate) fn usage_words(&self, a: &Agent, words: fn(MemberUsage) -> String) -> Option<String> {
        let usage = self.member_usage(a).map(words);
        if !a.price_unknown() {
            return usage;
        }
        Some(usage.map_or_else(|| PRICE_UNKNOWN.into(), |usage| format!("{usage} · {PRICE_UNKNOWN}")))
    }

    /// The line under Spend's dollars that says whose they are; none with
    /// no dollars (`shown`) and no member left out of them.
    pub(crate) fn usd_scope(members: &[&Agent], shown: bool) -> Option<Cow<'static, str>> {
        match unpriced(members) {
            Some(names) => Some(format!("{REPORTED_USD_SCOPE} · leaves out {names}: {PRICE_UNKNOWN}").into()),
            None => shown.then_some(REPORTED_USD_SCOPE.into()),
        }
    }

    pub(super) fn open_spend(&mut self) {
        let opening = !matches!(self.panel, Some((Panel::Spend, _)));
        self.surface.performance_first = false;
        self.spend_detail = None;
        self.panel = Some((Panel::Spend, 0));
        self.read_codex_limits();
        if opening {
            self.spend.activity.request_history();
            self.spend.history_pending = true;
            self.tick_spend_history();
            self.spend.context_selection.clear();
            self.spend.context_menu = false;
            self.read_antigravity_usage(QUOTA_TIMEOUT, true);
        }
    }

    pub(crate) fn spend_history_loading(&self) -> bool {
        matches!(self.panel, Some((Panel::Spend, _))) && self.spend.history_pending
    }

    pub(crate) fn tick_spend_history(&mut self) -> bool {
        self.spend_history_loading()
            && !self.hub.is_stopping()
            && self
                .hub
                .try_read(|s| {
                    self.spend.activity.load(s);
                    self.spend.recaps = s.turn_api(crate::store::RECAP).unwrap_or(0.0);
                    self.spend.history_pending = false;
                })
                .is_some()
    }

    pub(super) fn refresh_antigravity_quota(&mut self) {
        self.read_antigravity_usage(QUOTA_TIMEOUT, false);
    }

    pub(super) fn read_antigravity_usage(&mut self, limit: Duration, for_spend: bool) {
        let quota_due = self.spend.quota_read.is_none_or(|at| at.elapsed() >= QUOTA_INTERVAL);
        // Spend still refreshes recorded tokens when it reuses a quota read.
        if self.spend.antigravity_read.is_some() || !(quota_due || for_spend) {
            return;
        }
        if self.hub.is_stopping() {
            return;
        }
        let Some(tx) = self.tx.clone() else { return };
        let names: Vec<String> =
            self.agents.iter().filter(|a| !a.removed && a.harness.features().billing == harness::Billing::Quota).map(|a| a.name.clone()).collect();
        if names.is_empty() {
            return;
        }
        let hub = self.hub.clone();
        let stop = Arc::new(AtomicBool::new(false));
        self.spend.antigravity_read = Some(stop.clone());
        let program = quota_due.then(|| {
            self.spend.quota_read = Some(Instant::now());
            self.spend.quota = Quota::Loading;
            self.spend.agy.clone()
        });
        let worker = crate::platform::log::spawn(thread::Builder::new().name("antigravity-usage".into()), move || {
            let quota = program.map(|program| read_weekly_quota(&program, &stop, limit).map_err(|e| e.kind()));
            let tokens = recorded_tokens(&hub, names, &stop);
            let _ = tx.send(Ev::AntigravityQuota(AntigravityUsage { stop, quota, tokens }));
        });
        match worker {
            Ok(worker) => self.spend.antigravity_worker = Some(worker),
            Err(_) => {
                self.spend.antigravity_read = None;
                if quota_due {
                    self.spend.quota = Quota::Unavailable("Weekly quota unavailable");
                }
            }
        }
    }

    pub(super) fn stop_antigravity_quota(&mut self) {
        if let Some(worker) = self.end_antigravity_quota() {
            let _ = worker.join();
        }
    }

    pub(super) fn end_antigravity_quota(&mut self) -> Option<thread::JoinHandle<()>> {
        if let Some(stop) = self.spend.antigravity_read.take() {
            stop.store(true, Ordering::Release);
            if matches!(self.spend.quota, Quota::Loading) {
                self.spend.quota_read = None;
                self.spend.quota = Quota::Unavailable("Weekly quota read stopped");
            }
        }
        self.spend.antigravity_worker.take()
    }

    pub(super) fn take_antigravity_quota(&mut self, usage: AntigravityUsage) {
        if !self.spend.antigravity_read.as_ref().is_some_and(|current| Arc::ptr_eq(current, &usage.stop)) {
            return;
        }
        self.spend.antigravity_read = None;
        if let Some(worker) = self.spend.antigravity_worker.take() {
            let _ = worker.join();
        }
        for (name, tokens) in usage.tokens {
            if let Some(a) = self.agents.iter_mut().find(|a| a.name == name && !a.removed && a.harness.features().turn_tokens) {
                a.tokens = tokens;
            }
        }
        let Some(quota) = usage.quota else { return };
        self.spend.quota = match quota {
            Ok(quota) => {
                let (rows, warnings) = quota_limits(&quota);
                self.take_limits(warnings);
                let stamp = chrono::Local::now().format("Weekly quota read %b %d at %H:%M").to_string();
                Quota::Ready { rows, stamp }
            }
            Err(io::ErrorKind::NotFound) => Quota::Unavailable("Weekly quota unavailable: agy not found"),
            Err(io::ErrorKind::TimedOut) => Quota::Unavailable("Weekly quota read timed out"),
            Err(_) => Quota::Unavailable("Weekly quota unavailable"),
        };
    }

    pub(crate) fn uses_api(&self, a: &Agent) -> bool {
        a.harness.features().billing == harness::Billing::Collab && self.hub.api_spend.is_api()
    }

    pub(crate) fn route(&self, a: &Agent) -> Route {
        if self.uses_api(a) { Route::Api } else { Route::Plan }
    }

    /// Whether the ChatGPT plan is signed in now, as last read. Spend shows
    /// the plan and its limits only then: a sign-in not read yet is not one.
    pub(super) fn plan_signed_in(&self) -> bool {
        self.sign_stamp.2 && !self.signed_out && !self.hub.api_spend.is_api()
    }

    pub(crate) fn openai_limits(&self, a: &Agent) -> Option<String> {
        if !self.uses_api(a) {
            return plan_words(a, &self.limits).filter(|_| self.plan_signed_in());
        }
        let model = a.model.as_deref().or(self.opts.model.as_deref()).or(a.init.as_ref().map(|i| i.model.as_str()))?;
        let model = model.strip_prefix("openai/").unwrap_or(model);
        let words = api_limit_words(&self.hub.api_spend.limits(&a.name, model)?);
        (!words.is_empty()).then(|| format!("API limits · {words}"))
    }

    /// /spend opened: the plan's limits, asked of the codex program in the
    /// background; at most once a minute. With no codex, no plan member in
    /// the group or no plan sign-in, there is none to show.
    pub(super) fn read_codex_limits(&mut self) {
        if !self.plan_signed_in() || !self.agents.iter().any(|a| !a.removed && a.harness.features().plan_price.is_some()) {
            return;
        }
        if self.spend.codex_missing || self.spend.codex_stop.is_some() || self.spend.codex_read.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return;
        }
        if self.hub.is_stopping() {
            return;
        }
        let Some(tx) = self.tx.clone() else { return };
        self.spend.codex_read = Some(Instant::now());
        // with no email there is nothing to compare codex's account with
        let (account, email) = Provider::group_account().account_and_email();
        let Some(email) = email else { return self.take_codex_limits(account, None) };
        let (codex, wait) = (self.spend.codex.clone(), self.spend.codex_wait);
        let stop = Arc::new(AtomicBool::new(false));
        let ours = stop.clone();
        let read = crate::platform::log::spawn(thread::Builder::new().name("codex-limits".into()), move || {
            // a read that fails shows no limits: the ones before can be stale
            let limits = Provider::group_account().read_limits(&codex, &email, &stop, wait).unwrap_or_else(|e| {
                // no error names the program's account (limits.rs)
                crate::log!("collab: reading codex's rate limits: {e}");
                if e.kind() == io::ErrorKind::NotFound {
                    let _ = tx.send(Ev::CodexMissing);
                }
                None
            });
            let _ = tx.send(Ev::CodexLimits(stop, account, limits));
        });
        self.spend.codex_stop = read.ok().map(|read| (ours, read));
    }

    /// `/stop @all`: the codex read running ends, and its answer is
    /// dropped. The once-a-minute limit still counts it. Its thread stays
    /// kept until it ends, for quitting to wait for.
    pub(super) fn stop_codex_limits(&self) {
        if let Some((stop, _)) = &self.spend.codex_stop {
            stop.store(true, Ordering::Release);
        }
    }

    /// Quitting: the codex read running, also one `/stop @all` stopped,
    /// ends; its thread is returned for the close to wait for, as it kills
    /// and reaps codex.
    pub(super) fn end_codex_limits(&mut self) -> Option<thread::JoinHandle<()>> {
        self.stop_codex_limits();
        self.spend.codex_stop.take().map(|(_, read)| read)
    }

    /// A codex read ended: its limits are taken unless it was stopped.
    pub(super) fn end_codex_read(&mut self, stop: &Arc<AtomicBool>, account: Option<String>, limits: Option<Vec<Limit>>) {
        if !self.spend.codex_stop.as_ref().is_some_and(|(current, _)| Arc::ptr_eq(current, stop)) {
            return;
        }
        self.spend.codex_stop = None;
        if stop.load(Ordering::Acquire) {
            return;
        }
        self.take_codex_limits(account, limits);
    }

    /// No codex program to ask: /spend asks it no more.
    pub(super) fn codex_missing(&mut self) {
        self.spend.codex_missing = true;
    }

    /// The codex program's limits, read for the sign-in `account`: kept
    /// only while that is still the signed-in plan. None, as for another
    /// account's program, takes the ones read before away.
    pub(super) fn take_codex_limits(&mut self, account: Option<String>, limits: Option<Vec<Limit>>) {
        self.sign_read();
        if account != self.picker.sign_who || !self.plan_signed_in() {
            return;
        }
        let limits = limits.unwrap_or_default();
        self.limits.retain(|l| !l.name.starts_with(CODEX_LIMIT) || limits.iter().any(|n| n.name == l.name));
        self.take_limits(limits);
    }

    /// What reporting members spent since the last merge.
    pub(super) fn spent_since_merge(&mut self) -> f64 {
        std::mem::take(&mut self.spend.unmerged_usd).max(0.0)
    }

    /// The terminal line at which Spend's member list starts, as drawn.
    pub(crate) fn spend_list_at(&self, first: u16) {
        self.spend.list_top.set(first);
    }

    /// Spend's one line of the key's limits, from the newest response of
    /// any member, and whether its tokens run low.
    pub(super) fn api_limits_line(&self) -> Option<(String, bool)> {
        let limits = self.hub.api_spend.latest()?;
        let mut held = self.spend.api_limits_line.borrow_mut();
        if held.as_ref().is_none_or(|(l, _)| *l != limits) {
            *held = Some((limits, api_limit_words(&limits)));
        }
        let words = &held.as_ref()?.1;
        (!words.is_empty()).then(|| (words.clone(), api_tokens_low(&limits)))
    }

    /// Spend's provider sections, OpenAI then Claude, each of the login used
    /// now only: a plan's line and limits, or the API's dollars. An earlier
    /// route's dollars stay kept and come back with it.
    pub(crate) fn spend_sections<'a>(&'a self, members: &[&Agent]) -> [(&'static str, Vec<SpendLine<'a>>); 3] {
        let text = |key, text: String, dim| SpendLine::Text { key, text, dim, warn: false };
        let limits = |company: &'static str| {
            shown_limits(&self.limits).filter(move |l| limit_window(&l.name).0 == company).map(|l| SpendLine::Limit {
                key: &l.name,
                window: limit_window(&l.name).1,
                used: l.used,
                resets: (l.resets > 0).then_some(l.resets),
            })
        };
        let mut openai = Vec::new();
        if self.hub.api_spend.is_api() {
            let total = self.hub.api_spend.group().api;
            openai.push(text("api-usage", format!("OpenAI API · {} (estimate)", api_estimate(total)), false));
            // the key's limits once, from the newest response
            if let Some((words, low)) = self.api_limits_line() {
                openai.push(SpendLine::Text { key: "api-limits", text: words, dim: false, warn: low });
            }
            openai.push(text("api-exclusions", API_EXCLUSIONS.into(), true));
            if total.long_context {
                openai.push(text("api-long-context", API_LONG_CONTEXT.into(), true));
            }
        } else if self.spend_plan_active(members) {
            openai.push(text("plan-usage", PLAN_USAGE.into(), false));
            openai.extend(limits("OpenAI"));
        } else if members.iter().any(|a| a.harness.features().billing == harness::Billing::Collab) {
            openai.push(text("signed-out", OPENAI_SIGNED_OUT.into(), true));
        }
        let mut claude = Vec::new();
        match claude_route(members) {
            Some(Paid::Api) => {
                claude.push(text("claude-api", claude_api_line(members), false));
                // the recaps' requests, no member's: on a plan, the plan's
                if self.spend.recaps > 0.0 {
                    let cost = if self.spend.recaps < 0.005 { "<$0.01".into() } else { format!("${:.2}", self.spend.recaps) };
                    claude.push(text("claude-recaps", format!("Recaps · {cost}"), true));
                }
                claude.push(text("no-limits", CLAUDE_NO_LIMITS.into(), true));
            }
            Some(Paid::Plan) => {
                claude.push(text("claude-plan", CLAUDE_PLAN.into(), false));
                claude.extend(limits("Claude"));
            }
            Some(_) => claude.push(text("claude-route", CLAUDE_ROUTE_UNKNOWN.into(), true)),
            None => {}
        }
        if let Some(names) = unpriced(members) {
            claude.push(text("claude-other", format!("Another API address · {names} · {PRICE_UNKNOWN}"), true));
        }
        let antigravity = if members.iter().any(|a| a.harness.features().billing == harness::Billing::Quota) {
            let status = |words: &str| vec![text("quota-status", words.into(), true)];
            match &self.spend.quota {
                Quota::Ready { rows, stamp } => {
                    let limits = rows.iter().map(|q| SpendLine::Limit { key: &q.key, window: Cow::Borrowed(&q.window), used: q.used, resets: q.resets });
                    std::iter::once(text("quota-status", stamp.clone(), true)).chain(limits).collect()
                }
                Quota::Idle => status("Weekly quota unavailable"),
                Quota::Loading => status("Reading weekly quota…"),
                Quota::Unavailable(why) => status(why),
            }
        } else {
            Vec::new()
        };
        [("OpenAI", openai), ("Claude", claude), ("Antigravity", antigravity)]
    }

    /// A member's one Spend value, of the route it pays by now only: "Claude
    /// plan" or "ChatGPT plan" on a plan; on the API the dollars kept for it,
    /// as "$6.40 API", "$0.00 API", "<$0.01 API", "API · price unknown" or
    /// "at least $1.20 API · 1 unpriced"; a route not known says neither.
    /// An earlier route's dollars stay kept and come back with it.
    pub(crate) fn spend_member_value(&self, a: &Agent) -> String {
        if a.price_unknown() {
            return PRICE_UNKNOWN.into();
        }
        match a.harness.features().billing {
            harness::Billing::Login => {
                return match claude_paid(a) {
                    // what its turns kept since `turns.api` was added paid the API
                    Paid::Api if a.reported_usd.is_some() => format!("${:.2} API", a.api_spent),
                    Paid::Api => "API".into(),
                    Paid::Plan => "Claude plan".into(),
                    _ => SPEND_ROUTE_UNKNOWN.into(),
                };
            }
            harness::Billing::Unknown => return SPEND_ROUTE_UNKNOWN.into(),
            harness::Billing::Quota => return "Antigravity quota".into(),
            harness::Billing::Collab if !self.uses_api(a) => {
                return if self.plan_signed_in() { "ChatGPT plan" } else { SPEND_SIGNED_OUT }.into();
            }
            harness::Billing::Collab => {}
        }
        let api = self.hub.api_spend.member(&a.name).api;
        let cents = api.whole_cents();
        // with unpriced requests the dollars are a lower bound, never the whole cost
        let least = if api.unpriced > 0 { "at least " } else { "" };
        let value = if api.requests == 0 {
            "$0.00 API".into()
        } else if api.requests == api.unpriced || (cents == 0 && api.unpriced > 0) {
            "API".into()
        } else if cents == 0 {
            "<$0.01 API".into()
        } else {
            format!("{least}${}.{:02} API", cents / 100, cents % 100)
        };
        match api.unpriced {
            0 => value,
            n if n == api.requests => format!("{value} · price unknown"),
            n => format!("{value} · {n} unpriced"),
        }
    }

    pub(crate) fn spend_api(&self, a: &Agent) -> Option<String> {
        let estimate = self.hub.api_spend.member(&a.name).api;
        (estimate.requests > 0 || self.uses_api(a)).then(|| api_estimate(estimate))
    }

    /// Whether an OpenAI member is on the ChatGPT plan now, signed in.
    pub(super) fn spend_plan_active(&self, members: &[&Agent]) -> bool {
        self.plan_signed_in() && members.iter().any(|a| a.harness.features().billing == harness::Billing::Collab)
    }

    pub(crate) fn spend_plan_link(&self, members: &[&Agent]) -> Option<(&'static str, &'static str)> {
        self.spend_plan_active(members).then(|| Provider::group_account().manage_usage())
    }

    pub(crate) fn spend_members(&self) -> Vec<(usize, &Agent)> {
        let mut members: Vec<_> = self.agents.iter().enumerate().filter(|(_, a)| !a.removed).collect();
        members.sort_unstable_by(|(_, a), (_, b)| {
            a.harness
                .features()
                .plan_price
                .is_some()
                .cmp(&b.harness.features().plan_price.is_some())
                .then_with(|| b.known_usd().unwrap_or(-1.0).total_cmp(&a.known_usd().unwrap_or(-1.0)))
                .then_with(|| a.name.cmp(&b.name))
        });
        members
    }

    pub(super) fn toggle_spend_detail(&mut self, i: usize) {
        if matches!(self.panel, Some((Panel::Spend, _))) && self.agents.get(i).is_some_and(|a| !a.removed && spend_detail_available(a)) {
            self.spend_detail = (self.spend_detail != Some(i)).then_some(i);
        }
    }

    pub(crate) fn context_series(&self) -> impl Iterator<Item = (usize, &Agent)> {
        self.agents.iter().enumerate().filter(|(_, a)| has_context_history(a))
    }

    pub(crate) fn context_selection(&self) -> &[usize] {
        let picked = &self.spend.context_selection;
        if picked.iter().any(|&i| self.agents.get(i).is_some_and(has_context_history)) { picked } else { &[] }
    }

    pub(super) fn forget_context_selection(&mut self, i: usize) {
        self.spend.context_selection.retain(|&picked| picked != i);
    }

    pub(super) fn toggle_context_selection(&mut self, i: usize) {
        if !matches!(self.panel, Some((Panel::Spend, _))) || !self.agents.get(i).is_some_and(has_context_history) {
            return;
        }
        let picked = &mut self.spend.context_selection;
        picked.retain(|&i| self.agents.get(i).is_some_and(has_context_history));
        if let Some(at) = picked.iter().position(|&n| n == i) {
            picked.swap_remove(at);
        } else {
            picked.push(i);
        }
    }

    pub(super) fn next_spend_detail(&mut self, back: bool) {
        let mut rows: Vec<_> = self.spend_members().into_iter().enumerate().filter_map(|(n, (i, a))| spend_detail_available(a).then_some((n, i))).collect();
        if back {
            rows.reverse();
        }
        if !rows.is_empty() {
            let at = rows.iter().position(|&(_, i)| Some(i) == self.spend_detail);
            let (line, i) = rows[at.map_or(0, |n| (n + 1) % rows.len())];
            self.spend_detail = Some(i);
            self.panel = Some((Panel::Spend, self.spend.list_top.get().saturating_add(line as u16)));
        }
    }
}

fn has_context_history(a: &Agent) -> bool {
    !a.removed && !a.contexts.is_empty()
}
