// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// https://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Standard text token list prices, not an invoice or a cost limit.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use super::responses::ApiLimits;

/// Paid requests that have been recorded for the group. The app loads the
/// historical totals before starting its members; writers add only new rows.
#[derive(Default)]
pub struct Ledger {
    totals: Mutex<Totals>,
    limits: Mutex<Limits>,
}

#[derive(Default)]
struct Totals {
    members: BTreeMap<String, Total>,
    group: Total,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Total {
    pub plan_requests: u64,
    pub api: Estimate,
    /// Recorded input, its cached subset, and output.
    pub tokens: [u64; 3],
}

impl Total {
    pub(crate) fn count(model: &str, api: bool, requests: u64, [input, cached, output]: [u64; 3], largest: u64) -> Self {
        let tokens = [input, cached.min(input), output];
        if api {
            Self { api: Estimate::count(model, requests, tokens, largest), tokens, ..Self::default() }
        } else {
            Self { plan_requests: requests, tokens, ..Self::default() }
        }
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.plan_requests = self.plan_requests.saturating_add(other.plan_requests);
        self.api.add(other.api);
        for (sum, count) in self.tokens.iter_mut().zip(other.tokens) {
            *sum = sum.saturating_add(count);
        }
    }
}

#[derive(Default)]
struct Limits {
    epoch: u64,
    api: bool,
    members: BTreeMap<String, MemberLimits>,
    /// The newest report of any member: the limits are the key's.
    latest: Option<(ApiLimits, Instant)>,
}

#[derive(Default)]
struct MemberLimits {
    revision: u64,
    /// The model, its limits, and when the reply that said them came.
    report: Option<(String, ApiLimits, Instant)>,
}

#[derive(Clone, Copy)]
pub(crate) struct Attempt {
    epoch: u64,
    revision: u64,
}

impl Ledger {
    pub(crate) fn replace(&self, members: BTreeMap<String, Total>) {
        let mut group = Total::default();
        for &member in members.values() {
            group.add(member);
        }
        *self.totals.lock().unwrap_or_else(PoisonError::into_inner) = Totals { members, group };
    }

    pub(crate) fn record(&self, name: &str, amount: Total) {
        let mut totals = self.totals.lock().unwrap_or_else(PoisonError::into_inner);
        totals.group.add(amount);
        if let Some(member) = totals.members.get_mut(name) {
            member.add(amount);
        } else {
            totals.members.insert(name.to_owned(), amount);
        }
    }

    pub(crate) fn member(&self, name: &str) -> Total {
        self.totals.lock().unwrap_or_else(PoisonError::into_inner).members.get(name).copied().unwrap_or_default()
    }

    pub(crate) fn group(&self) -> Total {
        self.totals.lock().unwrap_or_else(PoisonError::into_inner).group
    }

    pub(crate) fn rename_member(&self, old: &str, new: &str) {
        let mut totals = self.totals.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(amount) = totals.members.remove(old) {
            totals.members.entry(new.to_owned()).or_default().add(amount);
        }
    }

    /// Called only when the effective credential changes. Attach the new
    /// epoch to the selected API login, never to an older login or reply.
    pub fn select_api(&self, api: bool) -> Option<u64> {
        let mut l = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
        l.epoch += 1;
        l.api = api;
        l.members.clear();
        l.latest = None;
        api.then_some(l.epoch)
    }

    pub fn is_api(&self) -> bool {
        self.limits.lock().unwrap_or_else(PoisonError::into_inner).api
    }

    pub(crate) fn capture(&self, epoch: Option<u64>, name: &str) -> Option<Attempt> {
        let epoch = epoch?;
        let l = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
        (l.api && l.epoch == epoch).then(|| Attempt { epoch, revision: l.members.get(name).map_or(0, |m| m.revision) })
    }

    #[cfg(test)]
    pub(crate) fn report(&self, attempt: Attempt, name: &str, model: &str, limits: ApiLimits) {
        self.report_at(attempt, name, model, limits, Instant::now());
    }

    pub(crate) fn report_at(&self, attempt: Attempt, name: &str, model: &str, limits: ApiLimits, at: Instant) {
        let mut l = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
        if !l.api || l.epoch != attempt.epoch || l.members.get(name).map_or(0, |m| m.revision) != attempt.revision {
            return;
        }
        if l.latest.is_none_or(|(_, previous)| at >= previous) {
            l.latest = Some((limits, at));
        }
        let member = if let Some(m) = l.members.get_mut(name) { m } else { l.members.entry(name.to_owned()).or_default() };
        // a reply read later can carry an older observation: it never
        // takes a newer one's place, of this model or another
        match member.report.as_mut() {
            Some((_, _, previous)) if at < *previous => {}
            Some((current, held, previous)) if current == model => (*held, *previous) = (limits, at),
            _ => member.report = Some((model.to_owned(), limits, at)),
        }
    }

    pub(crate) fn model_changed(&self, name: &str) {
        let mut l = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
        if l.api {
            let member = if let Some(m) = l.members.get_mut(name) { m } else { l.members.entry(name.to_owned()).or_default() };
            member.revision += 1;
            member.report = None;
        }
    }

    pub(crate) fn limits(&self, name: &str, model: &str) -> Option<ApiLimits> {
        let l = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
        let (current, held, _) = l.members.get(name)?.report.as_ref()?;
        (current == model).then_some(*held)
    }

    /// The limits the newest API response said, whichever member sent it.
    pub(crate) fn latest(&self) -> Option<ApiLimits> {
        self.limits.lock().unwrap_or_else(PoisonError::into_inner).latest.map(|(limits, _)| limits)
    }

    pub(crate) fn latest_for(&self, epoch: Option<u64>) -> Option<(ApiLimits, Instant)> {
        let l = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
        l.latest.filter(|_| l.api && epoch == Some(l.epoch))
    }
}

/// A member's paid API usage. Nano-dollars keep even the smallest known
/// token charge exact across a restart, without rounding each response.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Estimate {
    pub requests: u64,
    pub unpriced: u64,
    pub long_context: bool,
    nanos: u128,
}

impl Estimate {
    /// `usage` contains summed input, cached input, and output. Reasoning
    /// is already included in output. `largest` is the largest input of
    /// one request, not the sum of input across requests.
    pub fn count(model: &str, requests: u64, [input, cached, output]: [u64; 3], largest: u64) -> Self {
        // Standard text prices, verified December 9, 2026:
        // https://developers.openai.com/api/docs/pricing
        // https://developers.openai.com/api/docs/models/gpt-5.4
        // https://developers.openai.com/api/docs/models/gpt-5.4-mini
        // The figures are nano-dollars per token, in the order above.
        // GPT-6.2 Astra and Sol: the pricing page's Standard short-context
        // row (at most 272K input tokens), verified December 9, 2026.
        let (rates, long_context) = match model {
            "gpt-5.4" | "gpt-5.4-2026-03-05" => ([2500, 250, 15_000], largest > 272_000),
            "gpt-5.4-mini" | "gpt-5.4-mini-2026-03-17" => ([750, 75, 4500], false),
            "gpt-6.2-astra" => ([8000, 400, 40_000], largest > 272_000),
            "gpt-6.2-sol" => ([2000, 100, 10_000], largest > 272_000),
            _ => return Self { requests, unpriced: requests, ..Self::default() },
        };
        let [fresh_rate, cached_rate, output_rate] = rates;
        let cached = cached.min(input);
        let nanos = u128::from(input - cached) * fresh_rate + u128::from(cached) * cached_rate + u128::from(output) * output_rate;
        // For GPT-5.4 the long-context surcharge can apply to the full
        // session. The base estimate intentionally excludes the surcharge.
        Self { requests, nanos, long_context, unpriced: 0 }
    }

    pub fn add(&mut self, other: Self) {
        self.requests = self.requests.saturating_add(other.requests);
        self.unpriced = self.unpriced.saturating_add(other.unpriced);
        self.long_context |= other.long_context;
        self.nanos = self.nanos.saturating_add(other.nanos);
    }

    pub(crate) fn since(self, before: Self) -> Self {
        Self {
            requests: self.requests.saturating_sub(before.requests),
            unpriced: self.unpriced.saturating_sub(before.unpriced),
            long_context: self.long_context,
            nanos: self.nanos.saturating_sub(before.nanos),
        }
    }

    pub fn dollars(self) -> f64 {
        self.nanos as f64 / 1e9
    }

    pub(crate) fn whole_cents(self) -> u128 {
        self.nanos / 10_000_000
    }
}

#[cfg(test)]
mod tests {
    use super::{ApiLimits, Estimate, Ledger};
    use std::time::{Duration, Instant};

    #[test]
    fn input_cache_and_output_have_separate_prices_and_long_context_is_partial() {
        let usage = [1_000_000, 980_000, 1_000_000];
        let base = Estimate::count("gpt-5.4", 4, usage, 272_000);
        assert_eq!(base.dollars(), 15.295);
        assert!(!base.long_context);
        assert!(Estimate::count("gpt-5.4", 4, usage, 272_001).long_context);
        let mut sum = Estimate::count("gpt-5.4-mini", 1, usage, 399_000);
        assert_eq!(sum.dollars(), 4.5885);
        sum.add(base);
        sum.add(Estimate::count("gpt-other", 2, [100, 10, 20], 100));
        assert_eq!((sum.requests, sum.unpriced, sum.dollars()), (7, 2, 19.8835));
        // $8 input, $0.40 cached, $40 output; $2, $0.10, $10 per 1M
        assert_eq!(Estimate::count("gpt-6.2-astra", 1, usage, 1000).dollars(), 40.552);
        let sol = Estimate::count("gpt-6.2-sol", 1, usage, 272_001);
        assert_eq!((sol.dollars(), sol.long_context), (10.138, true));
    }

    #[test]
    fn a_report_cannot_cross_a_credential_or_model_change() {
        let ledger = Ledger::default();
        let first = Some(ledger.select_api(true).unwrap());
        let mut report = ApiLimits::default();
        report.requests.remaining = Some(23);
        let sent = ledger.capture(first, "ann").unwrap();
        ledger.report(sent, "ann", "model-a", report);
        assert_eq!(ledger.limits("ann", "model-a"), Some(report));
        assert_eq!(ledger.limits("ann", "model-b"), None);
        // the newest report is the key's, whoever sent it
        let mut newer = report;
        newer.requests.remaining = Some(22);
        ledger.report(ledger.capture(first, "bob").unwrap(), "bob", "model-c", newer);
        assert_eq!(ledger.latest(), Some(newer));
        ledger.model_changed("ann");
        ledger.report(sent, "ann", "model-a", report);
        assert_eq!(ledger.limits("ann", "model-a"), None);
        let sent = ledger.capture(first, "ann").unwrap();
        ledger.report(sent, "ann", "model-b", report);
        assert_eq!(ledger.limits("ann", "model-b"), Some(report));

        let next = Some(ledger.select_api(true).unwrap());
        assert_eq!(ledger.limits("ann", "model-b"), None);
        assert!(ledger.capture(first, "ann").is_none());
        ledger.report(sent, "ann", "model-b", report);
        assert_eq!(ledger.limits("ann", "model-b"), None);
        let sent = ledger.capture(next, "ann").unwrap();
        ledger.report(sent, "ann", "model-b", report);
        assert_eq!(ledger.limits("ann", "model-b"), Some(report));
        ledger.select_api(false);
        ledger.report(sent, "ann", "model-b", report);
        assert_eq!((ledger.limits("ann", "model-b"), ledger.latest()), (None, None));
    }

    #[test]
    fn an_older_observation_that_lands_late_keeps_the_newer_limits() {
        let ledger = Ledger::default();
        let epoch = ledger.select_api(true);
        let (mut older, mut newer) = (ApiLimits::default(), ApiLimits::default());
        older.requests.remaining = Some(9);
        newer.requests.remaining = Some(8);
        let now = Instant::now();
        // a side question and the turn are in flight at once: the turn's
        // newer reply is recorded first, the side's older one last
        let (turn, side) = (ledger.capture(epoch, "ann").unwrap(), ledger.capture(epoch, "ann").unwrap());
        ledger.report_at(turn, "ann", "model-a", newer, now);
        ledger.report_at(side, "ann", "model-a", older, now - Duration::from_secs(1));
        assert_eq!((ledger.limits("ann", "model-a"), ledger.latest()), (Some(newer), Some(newer)));
        // nor does an older reply of another model take the newer one's place
        ledger.report_at(side, "ann", "model-b", older, now - Duration::from_secs(1));
        assert_eq!((ledger.limits("ann", "model-a"), ledger.limits("ann", "model-b")), (Some(newer), None));
        // the same moment, as two replies read at once, takes the last
        ledger.report_at(turn, "ann", "model-a", older, now);
        assert_eq!(ledger.limits("ann", "model-a"), Some(older));
    }
}
