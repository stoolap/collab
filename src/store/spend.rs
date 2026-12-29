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

//! What the work cost: the members' turns and their spend, the tasks'
//! measurements and costs, and the counts of the person's commands.

use super::*;

/// The tasks not finished.
macro_rules! held {
    () => {
        "SELECT id FROM tasks WHERE status IN ('open', 'claimed', 'review')"
    };
}
pub(super) const HELD: &str = held!();
/// The claims, give-backs, dones and send-backs of the tasks not finished,
/// and of every other task since the first of those claims: what each of
/// their owners, now and before, worked on meanwhile
/// (Session::held_claims). One read at a start: `messages` has no index
/// on kind or task, so it scans it.
pub(super) const HELD_EVENTS: &str = concat!(
    "SELECT task, kind, step, actor, whom, at FROM messages WHERE (kind IN ('claim', 'assign', 'drop', 'done') OR step IN ('review.back', 'check.back')) AND (task IN (",
    held!(),
    ") OR id >= (SELECT MIN(id) FROM messages WHERE kind IN ('claim', 'assign') AND task IN (",
    held!(),
    "))) ORDER BY id"
);

/// A task's measurements by one name (poll 11).
#[derive(Clone)]
pub struct Measured {
    pub task: i64,
    pub name: String,
    pub first: f64,
    pub last: f64,
    pub unit: String,
    pub n: i64,
    /// Every value, first to last, for a chart.
    pub values: Vec<f64>,
    /// A `cost`'s last row by collab with a route in its note: the route
    /// and the value, for the budget's median.
    pub paid: Option<(Paid, f64)>,
}

/// The `turns.provider` of a Claude Code turn at an API address that is not
/// Anthropic's: its price is not known. Its `cost` and `reported_usd` stay
/// at the totals known before it.
pub const CLAUDE_OTHER: &str = "claude-other";

/// How a member pays for what a task cost, kept in the note
/// of collab's `cost` and COST_PART rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paid {
    /// A plan: its dollars are the harness's estimate.
    Plan,
    /// An API key: real dollars.
    Api,
    /// Both, in one task or one part.
    Mixed,
    /// Not known: a Claude member before its init, a claim before a start.
    /// Its rows have no note.
    Unknown,
}

impl Paid {
    /// The note of a row it paid; none when not known.
    pub fn note(self) -> Option<&'static str> {
        match self {
            Paid::Plan => Some("plan"),
            Paid::Api => Some("api"),
            Paid::Mixed => Some("mixed"),
            Paid::Unknown => None,
        }
    }

    /// A row's note read back; Unknown for any other note.
    pub fn of(note: &str) -> Paid {
        match note {
            "plan" => Paid::Plan,
            "api" => Paid::Api,
            "mixed" => Paid::Mixed,
            _ => Paid::Unknown,
        }
    }

    /// Two spans of spend paid as `self` and `other`, as one.
    pub fn and(self, other: Paid) -> Paid {
        match (self, other) {
            (a, b) if a == b => a,
            (Paid::Unknown, _) | (_, Paid::Unknown) => Paid::Unknown,
            _ => Paid::Mixed,
        }
    }
}

/// What collab's `cost` row with `note` by `author` says of its route:
/// none for a member's row, which changes nothing; Some(None) for one of
/// collab's with no route known, which takes the task out of each median.
pub fn paid_of(name: &str, author: &str, note: &str, value: f64) -> Option<Option<(Paid, f64)>> {
    if name != "cost" || author != SYSTEM {
        return None;
    }
    let paid = Paid::of(note);
    Some((paid != Paid::Unknown).then_some((paid, value)))
}

/// Task `task`'s measurements in `all`, which is in task order.
pub fn measured_of(all: &[Measured], task: i64) -> &[Measured] {
    let from = all.partition_point(|m| m.task < task);
    let to = from + all[from..].partition_point(|m| m.task == task);
    &all[from..to]
}

/// The metric that keeps what an owner spent on a task it gave back: no
/// measurement, so the views of a task's metrics leave it out.
/// collab writes it as its author, a name no member has: a member's own
/// metric of that name is a measurement as any.
pub const COST_PART: &str = "cost_part";

/// COST_PART rows: each one's task, value and route.
pub type CostParts = Vec<(i64, f64, Paid)>;

/// What came of a task in a HeldClaim.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HeldKind {
    /// A claim, or the user's /assign to a member between turns.
    Claim,
    /// The user's /assign to a member in a turn (assign.busy): its part
    /// opens as a claim's, and that turn stays with the task it had.
    Busy,
    /// Given back or dropped.
    Drop,
    Done,
    /// Sent back to its owner.
    Back,
}

/// A turn end: the member's spend in all then, and when.
pub type TurnEnd = (f64, At);

/// A claim, give-back, done or send-back (Session::held_claims).
pub struct HeldClaim {
    pub task: i64,
    pub kind: HeldKind,
    /// Its member: the owner of a task sent back.
    pub who: String,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    /// Its member's last turn end at or before it; none for a member with
    /// no turn before.
    pub before: Option<TurnEnd>,
    /// Its member's first turn end after it: the end of the turn it came
    /// in; none before a restart ended it.
    pub after: Option<TurnEnd>,
}

impl Session {
    /// Records a measurement on task `task` and returns the first value
    /// measured by that name on it and how many there are, this one too.
    #[allow(clippy::too_many_arguments)]
    pub fn add_metric(&self, task: i64, author: &str, name: &str, value: f64, unit: Option<&str>, sha: Option<&str>, note: Option<&str>) -> Result<(f64, i64)> {
        self.metric_add.execute((task, author, name, value, unit, sha, note))?;
        let mut rows = self.metric_runs.query((task, name))?;
        let (mut first, mut n) = (value, 0);
        while rows.advance() {
            if n == 0 {
                first = rows.current_row().get(0).and_then(Value::as_float64).unwrap_or(value);
            }
            n += 1;
        }
        rows.error().map_or(Ok((first, n)), Err)
    }

    /// Work Tape uses the recorded end when a turn's start is not known.
    pub(crate) fn tape_turn_ends(&self, from: At, before: At, mut each: impl FnMut(&str, i64)) -> Result<()> {
        let mut rows = self.db.query("SELECT name, at FROM turns WHERE at >= $1 AND at < $2 ORDER BY at, id", (from, before))?;
        while rows.advance() {
            let row = rows.current_row();
            if let Some(at) = row.get(1).and_then(Value::as_timestamp) {
                each(text(row, 0), at.timestamp_millis());
            }
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Records member `name`'s turn as it ended: its spend in all, what of
    /// it was in the sessions it left, its context, and what its requests
    /// used (AgentEvent::Used). Returns the turn's spend as days counts
    /// it: its cost less its turn before, none for its first turn or a
    /// cost that fell. With `api`, a Claude member's: whether
    /// the turn paid the API, which adds its spend to the member's API
    /// spend in all, returned with it; none keeps none. `keep_tokens`: its
    /// tokens are also added to the member's totals (`kept_tokens`).
    /// A CLAUDE_OTHER turn spends nothing known: its `cost` is the one
    /// before it.
    #[allow(clippy::too_many_arguments)]
    pub fn add_turn(
        &self,
        name: &str,
        cost: f64,
        base: f64,
        context: u64,
        used: [u64; 4],
        api: Option<bool>,
        provider: Option<&str>,
        reported_usd: Option<f64>,
        keep_tokens: bool,
    ) -> Result<(f64, Option<f64>, At)> {
        self.add_turn_with_subagent(name, cost, base, context, used, api, provider, reported_usd, keep_tokens, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_turn_with_subagent(
        &self,
        name: &str,
        cost: f64,
        base: f64,
        context: u64,
        used: [u64; 4],
        api: Option<bool>,
        provider: Option<&str>,
        reported_usd: Option<f64>,
        keep_tokens: bool,
        subagent: Option<[u64; 3]>,
    ) -> Result<(f64, Option<f64>, At)> {
        let before = self.turns(name, 1)?.first().map_or(cost, |t| t.0);
        let cost = if provider == Some(CLAUDE_OTHER) { before } else { cost };
        let turn = if cost < before { 0.0 } else { cost - before };
        let api = match api {
            Some(paid) => Some(self.turn_api(name)? + if paid { turn } else { 0.0 }),
            None => None,
        };
        let [n, input, cached, output] = used.map(|v| i64::try_from(v).unwrap_or(i64::MAX));
        let [subagent_input, subagent_cached, subagent_output] = subagent
            .map_or([Value::null_unknown(), Value::null_unknown(), Value::null_unknown()], |u| u.map(|v| Value::Integer(i64::try_from(v).unwrap_or(i64::MAX))));
        let at = chrono::Utc::now();
        let row = [
            Value::text(name),
            Value::Float(cost),
            Value::Float(base),
            Value::Integer(context as i64),
            Value::Integer(n),
            Value::Integer(input),
            Value::Integer(cached),
            Value::Integer(output),
            api.map_or_else(Value::null_unknown, Value::Float),
            provider.map_or_else(Value::null_unknown, Value::text),
            reported_usd.map_or_else(Value::null_unknown, Value::Float),
            Value::Timestamp(at),
            subagent_input,
            subagent_cached,
            subagent_output,
        ];
        if keep_tokens && (input > 0 || cached > 0 || output > 0) {
            self.db.execute("BEGIN", ())?;
            let kept = self.turn_add.execute(row).and_then(|_| self.antigravity_tokens_add.execute((name, input, cached, output)));
            match kept {
                Ok(_) => self.db.execute("COMMIT", ())?,
                Err(e) => {
                    let _ = self.db.execute("ROLLBACK", ());
                    return Err(e);
                }
            };
        } else {
            self.turn_add.execute(row)?;
        }
        Ok((turn, api, at))
    }

    /// One recap request's usage, kept under [`RECAP`], no member's name:
    /// its cost goes on the recaps' running total, so its spend is what
    /// the request cost. `api`: it was paid by the API. The first opens the
    /// total with a row at $0, as a name's first row counts no spend. The
    /// total is read and its rows written in one transaction.
    pub fn add_recap(&self, cost: f64, used: [u64; 4], api: Option<bool>, provider: Option<&str>) -> Result<()> {
        self.atomic(|| {
            let before = match self.turns(RECAP, 1)?.first() {
                Some(t) => t.0,
                None => {
                    self.add_turn(RECAP, 0.0, 0.0, 0, [0; 4], None, provider, None, false)?;
                    0.0
                }
            };
            self.add_turn(RECAP, before + cost, 0.0, 0, used, api, provider, None, false).map(drop)
        })
    }

    /// The claims, give-backs, dones and send-backs of the tasks not
    /// finished, and of the other tasks of their owners since the first of
    /// those claims, oldest first, each with its member's turn ends around
    /// it; and the parts kept of those given back (COST_PART): a start
    /// rebuilds each task's cost from them.
    pub fn held_claims(&self) -> Result<(Vec<HeldClaim>, CostParts)> {
        let mut rows = self.db.query(HELD_EVENTS, ())?;
        let mut held = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            let kind = match (text(r, 1), text(r, 2)) {
                ("assign", "assign.busy") => HeldKind::Busy,
                ("claim" | "assign", _) => HeldKind::Claim,
                ("drop", _) => HeldKind::Drop,
                ("done", _) => HeldKind::Done,
                // a rebase's failed check gives a task back as a review does
                (_, "review.back" | "check.back") => HeldKind::Back,
                _ => continue,
            };
            // an /assign from before it kept its task
            let Some(task) = r.get(0).and_then(Value::as_int64) else { continue };
            // A member's drop.give can name the next owner, not the one leaving.
            let whom = text(r, 4);
            let who = match (text(r, 1), text(r, 2)) {
                ("review", _) => whom,
                ("drop", "drop.drop" | "drop.reopen") if !whom.is_empty() => whom,
                _ => text(r, 3),
            };
            held.push(HeldClaim { task, kind, who: who.to_owned(), at: r.get(5).and_then(Value::as_timestamp), before: None, after: None });
        }
        rows.error().map_or(Ok(()), Err)?;
        // each member's turn ends from the last before its first event on,
        // one read each
        let mut names: Vec<&str> = held.iter().map(|h| h.who.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        let mut ends: HashMap<String, Vec<TurnEnd>> = HashMap::new();
        for name in names {
            let Some(first) = held.iter().filter(|h| h.who == name).find_map(|h| h.at) else { continue };
            let mut rows = self.turns_from.query((name, first))?;
            let mut mine = Vec::new();
            while rows.advance() {
                let r = rows.current_row();
                if let Some(at) = r.get(1).and_then(Value::as_timestamp) {
                    mine.push((r.get(0).and_then(Value::as_float64).unwrap_or(0.0), at));
                }
            }
            rows.error().map_or(Ok(()), Err)?;
            ends.insert(name.to_owned(), mine);
        }
        for h in &mut held {
            let (Some(at), Some(mine)) = (h.at, ends.get(&h.who)) else { continue };
            let n = mine.partition_point(|t| t.1 <= at);
            (h.before, h.after) = (n.checked_sub(1).map(|n| mine[n]), mine.get(n).copied());
        }
        let mut rows =
            self.db.query(&format!("SELECT task, value, note FROM metrics WHERE name = '{COST_PART}' AND author = '{SYSTEM}' AND task IN ({HELD})"), ())?;
        let mut parts = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            parts.push((int(r, 0), r.get(1).and_then(Value::as_float64).unwrap_or(0.0), Paid::of(text(r, 2))));
        }
        rows.error().map_or(Ok((held, parts)), Err)
    }

    /// What member `name`'s turns ended after `from` to `to` used, as
    /// requests_between counts an OpenAI member's requests.
    pub fn turns_between(&self, name: &str, from: At, to: At) -> Result<[u64; 4]> {
        sums(self.turns_between.query((name, from, to))?)
    }

    /// Whether a turn of member `name` that ended after `from` to `to` has no
    /// known price (CLAUDE_OTHER).
    pub fn unpriced_between(&self, name: &str, from: At, to: At) -> Result<bool> {
        let mut rows = self.turns_unpriced.query((name, from, to))?;
        let some = rows.advance();
        rows.error().map_or(Ok(some), Err)
    }

    /// What member `name`'s turns under `provider` used, all of them, as
    /// each turn kept it.
    pub fn turns_used(&self, name: &str, provider: &str) -> Result<[u64; 4]> {
        sums(self.turns_used.query((name, provider))?)
    }

    /// Cumulative tokens recorded on `agents` for member `name` by turns
    /// that kept them (`[0, input, cached, output]`); `[0; 4]` when none
    /// are recorded.
    pub fn kept_tokens(&self, name: &str) -> Result<[u64; 4]> {
        let mut rows = self.antigravity_tokens_of.query((name,))?;
        let mut out = [0; 4];
        if rows.advance() {
            let r = rows.current_row();
            for (i, slot) in out[1..].iter_mut().enumerate() {
                *slot = u64::try_from(int(r, i)).unwrap_or(0);
            }
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// Restore the base for historical accounting and reported USD for the
    /// active harness. A different harness's latest turn has no report here;
    /// Claude Code at another address is the same harness.
    pub fn turn_cost(&self, name: &str, provider: Option<&str>) -> Result<(Option<f64>, Option<f64>)> {
        let mut rows = self.turn_base_of.query((name,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok((None, None)), Err);
        }
        let row = rows.current_row();
        let base = row.get(0).and_then(Value::as_float64);
        let claude = |p: Option<&str>| matches!(p, Some("claude" | CLAUDE_OTHER));
        let kept = row.get(1).and_then(Value::as_str);
        let usd = if provider.is_some() && (kept == provider || claude(kept) && claude(provider)) { row.get(2).and_then(Value::as_float64) } else { None };
        rows.error().map_or(Ok((base, usd)), Err)
    }

    /// What Claude member `name` had spent on the API in all, as its last
    /// turn ended: 0 for a turn from before it was kept.
    pub fn turn_api(&self, name: &str) -> Result<f64> {
        let mut rows = self.turn_api_of.query((name,))?;
        let api = if rows.advance() { rows.current_row().get(0).and_then(Value::as_float64) } else { None };
        rows.error().map_or(Ok(api.unwrap_or(0.0)), Err)
    }

    /// Member `name`'s last `n` turns, oldest first: its spend in all and its
    /// context at each.
    pub fn turns(&self, name: &str, n: usize) -> Result<Vec<(f64, u64)>> {
        let mut rows = self.turns_of.query((name, n as i64))?;
        let mut out = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            out.push((r.get(0).and_then(Value::as_float64).unwrap_or(0.0), int(r, 1) as u64));
        }
        out.reverse();
        rows.error().map_or(Ok(out), Err)
    }

    /// Counts one use of the person's command or button `name`.
    pub fn used(&self, name: &str) -> Result<()> {
        self.use_add.execute((name,))?;
        Ok(())
    }

    /// Each command and button the person used, and how often, the most
    /// used first.
    pub fn uses(&self) -> Result<Vec<(String, i64)>> {
        let mut rows = self.uses_all.query(())?;
        let mut out = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            out.push((text(r, 0).to_owned(), int(r, 1)));
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// What the group spent on each of the last `n` days by the local
    /// clock, oldest first, today last: the sum of its turns' spend, a
    /// member's first turn counting none. A turn whose cost is below the
    /// one before counts none too: a killed process resumes its session at
    /// the cost it last saved, and the rest counts on from there.
    pub fn days(&self, n: usize) -> Result<Vec<f64>> {
        use chrono::{Days, Local, TimeZone};
        let today = Local::now().date_naive();
        let first = today - Days::new(n as u64 - 1);
        let since = Local.from_local_datetime(&first.and_hms_opt(0, 0, 0).unwrap()).earliest().map_or(chrono::Utc::now(), |t| t.to_utc());
        let mut rows = self.turns_spent.query((since,))?;
        let mut out = vec![0.0; n];
        while rows.advance() {
            let r = rows.current_row();
            let (Some(hour), Some(spent)) = (r.get(0).and_then(Value::as_timestamp), r.get(1).and_then(Value::as_float64)) else { continue };
            if let Some(slot) = out.get_mut((hour.with_timezone(&Local).date_naive() - first).num_days() as usize) {
                *slot += spent;
            }
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// Count recorded member turns by local day, not by tool call or provider request.
    pub fn activity_days<T: chrono::TimeZone>(
        &self,
        first: chrono::NaiveDate,
        today: chrono::NaiveDate,
        zone: &T,
    ) -> Result<std::collections::BTreeMap<chrono::NaiveDate, u64>> {
        let since = |day: chrono::NaiveDate, fallback: chrono::TimeDelta| {
            let midnight = day.and_time(chrono::NaiveTime::MIN);
            zone.from_local_datetime(&midnight).earliest().map_or_else(|| midnight.and_utc() + fallback, |at| at.to_utc())
        };
        // At a skipped midnight, read an extra day and filter by local date below.
        let start = since(first, chrono::TimeDelta::days(-1));
        let end = since(today + chrono::Days::new(1), chrono::TimeDelta::days(1));
        // Quarter hours preserve local day boundaries in current civil time zones,
        // including half-hour and quarter-hour UTC offsets.
        let mut rows = self.db.query_with_timeout(
            "SELECT TIME_TRUNC('15m', at) AS bucket, COUNT(*) FROM turns \
             WHERE at >= $1 AND at < $2 AND name <> $3 GROUP BY TIME_TRUNC('15m', at)",
            (start, end, RECAP),
            750,
        )?;
        let mut out = std::collections::BTreeMap::new();
        while rows.advance() {
            let row = rows.current_row();
            if let Some(at) = row.get(0).and_then(Value::as_timestamp) {
                let day = at.with_timezone(zone).date_naive();
                if (first..=today).contains(&day) {
                    *out.entry(day).or_default() += int(row, 1) as u64;
                }
            }
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// Each task's measurements by name: its first and last value, the
    /// last one's unit, how many, and all of them.
    pub fn metrics(&self, out: &mut Vec<Measured>) -> Result<()> {
        Self::read_metrics(self.metric_all.query(())?, out)
    }

    pub(super) fn read_metrics(mut rows: Rows, out: &mut Vec<Measured>) -> Result<()> {
        while rows.advance() {
            let r = rows.current_row();
            let (task, name, value) = (int(r, 0), text(r, 1), r.get(2).and_then(Value::as_float64).unwrap_or(0.0));
            let paid = paid_of(name, text(r, 4), text(r, 5), value);
            match out.last_mut() {
                Some(m) if m.task == task && m.name == name => {
                    m.last = value;
                    m.unit = text(r, 3).to_owned();
                    m.n += 1;
                    m.values.push(value);
                    // collab's last row decides
                    if let Some(paid) = paid {
                        m.paid = paid;
                    }
                }
                _ => {
                    let paid = paid.flatten();
                    out.push(Measured { task, name: name.to_owned(), first: value, last: value, unit: text(r, 3).to_owned(), n: 1, values: vec![value], paid })
                }
            }
        }
        rows.error().map_or(Ok(()), Err)
    }
}

/// The one row of a COUNT and three SUMs, as counts; none summed is 0.
pub(super) fn sums(mut rows: Rows) -> Result<[u64; 4]> {
    let mut sums = [0; 4];
    if rows.advance() {
        let r = rows.current_row();
        for (i, s) in sums.iter_mut().enumerate() {
            *s = u64::try_from(int(r, i)).unwrap_or(0);
        }
    }
    rows.error().map_or(Ok(sums), Err)
}
