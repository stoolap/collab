//! Period reads for the Web Usage window. No query runs on the draw thread.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use stoolap::{Database, Result, Value};

use super::{At, PR_APPROVAL_END, PR_APPROVAL_START, finished_without_commit, int, text};

const QUERY_MS: u64 = 500;

// Read earlier claims, returns and finishes only for tasks that may finish in the period.
const WORK: &str = "WITH candidates AS (
    SELECT DISTINCT task FROM messages WHERE step IN ('merge.ok', 'review.approve', 'done.alone', 'check.alone')
      AND task IS NOT NULL AND at >= $1 AND at < $2
)
SELECT id, at, task, kind, step, actor, whom, sha, body FROM messages
 WHERE at >= $1 AND at < $2 AND task IS NOT NULL
   AND (step IN ('merge.ok', 'review.back', 'review.approve', 'done.alone', 'check.alone', 'drop.give', 'drop.drop', 'drop.quick', 'drop.reopen') OR kind IN ('claim', 'assign'))
UNION ALL
SELECT m.id, m.at, m.task, m.kind, m.step, m.actor, m.whom, m.sha, m.body FROM candidates JOIN messages m ON m.task = candidates.task
 WHERE m.at < $1 AND (m.step IN ('merge.ok', 'review.back', 'review.approve', 'done.alone', 'check.alone', 'drop.give', 'drop.drop', 'drop.quick', 'drop.reopen') OR m.kind IN ('claim', 'assign'))";

// Reports in turns are cumulative. The preceding row sets the opening
// balance; a reset does not count as negative spend.
const TURNS: &str = "WITH spend AS (
    SELECT name, provider, at, requests, input, cached, output, reported_usd,
           LAG(reported_usd) OVER (PARTITION BY name ORDER BY id) AS prior
      FROM turns WHERE at < $2
)
SELECT name, CASE WHEN provider IS NULL AND reported_usd IS NOT NULL THEN 'claude' ELSE provider END,
       COUNT(*), SUM(requests), SUM(input), SUM(CASE WHEN cached > input THEN input ELSE cached END), SUM(output),
       SUM(CASE WHEN reported_usd IS NULL OR provider = 'claude-other' THEN NULL WHEN prior IS NULL THEN reported_usd
                WHEN reported_usd < prior THEN 0 ELSE reported_usd - prior END)
  FROM spend WHERE at >= $1 AND name <> '(recap)' GROUP BY 1, 2";

const REQUESTS: &str = "SELECT name, COUNT(*), SUM(input), SUM(CASE WHEN cached > input THEN input ELSE cached END), SUM(output), AVG(ms)
    FROM openai_requests WHERE at >= $1 AND at < $2 GROUP BY name";

const RETAINED: &str = "SELECT name, COUNT(*), COUNT(last_at), MAX(last_at) FROM openai_spend_summary GROUP BY name";

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Work {
    pub merged: u32,
    pub finished: u32,
    pub first_pass: u32,
    pub sent_back: u32,
    pub check_back: u32,
    pub reviews: u32,
    pub reviews_back: u32,
    pub dropped: u32,
    pub given_back: u32,
    pub days: Vec<u32>,
    #[serde(skip)]
    pub claims_ms: Vec<u64>,
    pub median_ms: Option<u64>,
    pub longest_ms: Option<u64>,
}

pub(crate) fn median(sorted: &[u64]) -> Option<u64> {
    let mid = sorted.len() / 2;
    let upper = *sorted.get(mid)?;
    Some(if sorted.len().is_multiple_of(2) { sorted[mid - 1].midpoint(upper) } else { upper })
}

#[derive(Default)]
struct History {
    merged: bool,
    finished: bool,
    returned: bool,
    claim: Option<(String, At)>,
}

struct Event {
    id: i64,
    at: At,
    task: i64,
    kind: String,
    step: String,
    actor: String,
    whom: String,
    finished: bool,
}

fn approved_pr(body: &str) -> bool {
    body.strip_suffix(PR_APPROVAL_END).and_then(|s| s.rsplit_once(PR_APPROVAL_START)).is_some_and(|(_, pr)| pr.parse::<u64>().is_ok())
}

pub(crate) fn work(db: &Database, from: At, until: At, day_starts: &[i64], person: &str, stop: impl Fn() -> bool) -> Result<BTreeMap<String, Work>> {
    let mut rows = db.query_with_timeout(WORK, (from, until), QUERY_MS)?;
    let mut events = Vec::new();
    while rows.advance() {
        if stop() {
            return Ok(BTreeMap::new());
        }
        let r = rows.current_row();
        let Some(at) = r.get(1).and_then(Value::as_timestamp) else { continue };
        let step = text(r, 4);
        let body = text(r, 8);
        events.push(Event {
            id: int(r, 0),
            at,
            task: int(r, 2),
            kind: text(r, 3).to_owned(),
            step: step.to_owned(),
            actor: text(r, 5).to_owned(),
            whom: text(r, 6).to_owned(),
            finished: step == "merge.ok" || finished_without_commit(step, text(r, 7), body) || (step == "review.approve" && approved_pr(body)),
        });
    }
    if let Some(e) = rows.error() {
        return Err(e);
    }
    events.sort_unstable_by_key(|e| e.id);
    let mut history = HashMap::<i64, History>::new();
    let mut members = BTreeMap::<String, Work>::new();
    for e in events {
        if stop() {
            return Ok(BTreeMap::new());
        }
        let h = history.entry(e.task).or_default();
        let in_period = e.at >= from;
        let name = !e.actor.is_empty() && e.actor != super::SYSTEM;
        if e.finished && !h.finished {
            h.finished = true;
            let owner = if e.step == "review.approve" { &e.whom } else { &e.actor };
            if in_period && !owner.is_empty() && owner != super::SYSTEM {
                members.entry(owner.clone()).or_default().finished += 1;
            }
        }
        match e.step.as_str() {
            "merge.ok" if !h.merged => {
                h.merged = true;
                if in_period && name {
                    let m = members.entry(e.actor.clone()).or_default();
                    m.merged += 1;
                    m.first_pass += u32::from(!h.returned);
                    m.days.resize(day_starts.len(), 0);
                    if let Some(i) = day_starts.partition_point(|&day| day <= e.at.timestamp_millis()).checked_sub(1) {
                        m.days[i] += 1;
                    }
                    if let Some((owner, at)) = &h.claim
                        && owner == &e.actor
                        && let Ok(ms) = u64::try_from((e.at - *at).num_milliseconds())
                    {
                        m.claims_ms.push(ms);
                    }
                }
            }
            "review.back" | "review.approve" => {
                let back = e.step == "review.back";
                h.returned |= back;
                if in_period {
                    if back && !e.whom.is_empty() {
                        let m = members.entry(e.whom).or_default();
                        if name { m.sent_back += 1 } else { m.check_back += 1 }
                    }
                    if name {
                        let m = members.entry(e.actor).or_default();
                        m.reviews += 1;
                        m.reviews_back += u32::from(back);
                    }
                }
            }
            "drop.reopen" => h.claim = None,
            "drop.drop" | super::DROP_QUICK => {
                h.claim = None;
                // The person's drop carries the prior owner, if there was one.
                if in_period {
                    if e.step == "drop.drop" && !e.whom.is_empty() {
                        members.entry(e.whom).or_default().dropped += 1;
                    } else if name && e.actor != person {
                        members.entry(e.actor).or_default().dropped += 1;
                    }
                }
            }
            "drop.give" => {
                h.claim = (!e.whom.is_empty()).then_some((e.whom, e.at));
                if in_period && name {
                    members.entry(e.actor).or_default().given_back += 1;
                }
            }
            _ if matches!(e.kind.as_str(), "claim" | "assign") && name => {
                if in_period {
                    members.entry(e.actor.clone()).or_default();
                }
                h.claim = Some((e.actor, e.at));
            }
            _ => {}
        }
    }
    for m in members.values_mut() {
        m.claims_ms.sort_unstable();
        m.median_ms = median(&m.claims_ms);
        m.longest_ms = m.claims_ms.last().copied();
    }
    Ok(members)
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Usage {
    pub turns: Option<u64>,
    pub requests: Option<u64>,
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub output: Option<u64>,
    pub mean_request_ms: Option<f64>,
    pub reported_usd: Option<f64>,
    /// Some of its turns have no known price (CLAUDE_OTHER).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub price_unknown: bool,
    pub retained: bool,
}

impl Usage {
    fn add_count(value: &mut Option<u64>, count: Option<u64>) {
        if let Some(count) = count {
            *value = Some(value.unwrap_or_default().saturating_add(count));
        }
    }

    fn add_tokens(&mut self, row: &stoolap::Row, start: usize) {
        for (i, field) in [&mut self.requests, &mut self.input, &mut self.cached, &mut self.output].into_iter().enumerate() {
            Self::add_count(field, row.get(start + i).and_then(Value::as_int64).and_then(|n| u64::try_from(n).ok()));
        }
    }
}

pub(crate) fn usage(db: &Database, from: At, until: At, stop: impl Fn() -> bool) -> Result<BTreeMap<String, Usage>> {
    let mut members = BTreeMap::<String, Usage>::new();
    let mut req = db.query_with_timeout(REQUESTS, (from, until), QUERY_MS)?;
    while req.advance() {
        let r = req.current_row();
        let m = members.entry(text(r, 0).to_owned()).or_default();
        m.add_tokens(r, 1);
        m.mean_request_ms = r.get(5).and_then(Value::as_float64);
    }
    if let Some(e) = req.error() {
        return Err(e);
    }
    if stop() {
        return Ok(BTreeMap::new());
    }
    let mut retained = db.query_with_timeout(RETAINED, (), QUERY_MS)?;
    while retained.advance() {
        let r = retained.current_row();
        if int(r, 1) > int(r, 2) || r.get(3).and_then(Value::as_timestamp).is_some_and(|cut| from <= cut) {
            let m = members.entry(text(r, 0).to_owned()).or_default();
            *m = Usage { retained: true, ..Usage::default() };
        }
    }
    if let Some(e) = retained.error() {
        return Err(e);
    }
    if stop() {
        return Ok(BTreeMap::new());
    }
    let mut turns = db.query_with_timeout(TURNS, (from, until), QUERY_MS)?;
    let legacy_overlaps: std::collections::HashSet<_> = members.keys().cloned().collect();
    while turns.advance() {
        let r = turns.current_row();
        let name = text(r, 0);
        let m = members.entry(name.to_owned()).or_default();
        let provider = text(r, 1);
        if provider != "openai" && !m.retained && !(provider.is_empty() && legacy_overlaps.contains(name)) {
            m.add_tokens(r, 3);
        }
        m.price_unknown |= provider == super::CLAUDE_OTHER;
        Usage::add_count(&mut m.turns, u64::try_from(int(r, 2)).ok());
        if let Some(usd) = r.get(7).and_then(Value::as_float64) {
            *m.reported_usd.get_or_insert(0.0) += usd;
        }
    }
    turns.error().map_or(Ok(members), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Database {
        let db = Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        db
    }

    fn time(hour: i64) -> At {
        At::from_timestamp(3600 * hour, 0).unwrap()
    }

    #[test]
    fn performance_work_uses_first_merge_and_the_last_claim_of_its_owner() {
        let db = db();
        let event = |id, task, hour, kind: &str, step: Option<&str>, actor: &str, whom: Option<&str>| {
            db.execute(
                "INSERT INTO messages (id, kind, author, body, at, task, step, actor, whom) VALUES ($1,$2,'collab','',$3,$4,$5,$6,$7)",
                (id, kind, time(hour), task, step, actor, whom),
            )
            .unwrap();
        };
        event(1_i64, 1_i64, 1, "claim", None, "ann", None);
        event(2, 1, 2, "merge", Some("merge.ok"), "ann", None);
        event(3, 2, 3, "claim", None, "bob", None);
        event(4, 2, 4, "review", Some("review.back"), "eve", Some("bob"));
        event(5, 2, 5, "drop", Some("drop.give"), "bob", Some("ann"));
        event(6, 1, 6, "merge", Some("merge.ok"), "ann", None);
        event(7, 2, 7, "review", Some("review.back"), "collab", Some("ann"));
        event(8, 2, 8, "review", Some("review.approve"), "eve", Some("ann"));
        event(9, 2, 9, "merge", Some("merge.ok"), "ann", None);
        event(10, 3, 10, "claim", None, "ann", None);
        event(11, 3, 11, "drop", Some("drop.give"), "ann", None);
        event(12, 3, 12, "claim", None, "ann", None);
        event(13, 3, 13, "check", Some("check.back"), "ann", None);
        event(14, 3, 14, "merge", Some("merge.ok"), "ann", None);
        event(15, 4, 15, "review", Some("review.approve"), "eve", Some("bob"));
        event(16, 5, 16, "drop", Some("drop.drop"), "bob", None);
        event(17, 6, 25, "merge", Some("merge.ok"), "late", None);

        let m = work(&db, time(6), time(25), &[time(6).timestamp_millis(), time(14).timestamp_millis()], "robin", || false).unwrap();
        assert_eq!((m["ann"].merged, m["ann"].first_pass), (2, 1));
        assert_eq!(m["ann"].days, [1, 1]);
        assert_eq!((m["ann"].check_back, m["ann"].sent_back, m["ann"].given_back), (1, 0, 1));
        assert_eq!(m["ann"].median_ms, Some(3 * 3_600_000));
        assert_eq!(m["ann"].longest_ms, Some(4 * 3_600_000));
        assert_eq!((m["eve"].reviews, m["eve"].reviews_back, m["bob"].dropped), (2, 0, 1));
        assert_eq!(m["bob"].merged, 0);
        assert!(!m.contains_key("late"));
        assert!(work(&db, time(6), time(25), &[], "robin", || true).unwrap().is_empty());
    }

    #[test]
    fn performance_work_counts_only_the_first_finish_in_its_period() {
        let db = db();
        let mut id = 0_i64;
        let mut event = |task: i64, hour, step: &str, actor: &str, whom: &str, sha: Option<&str>, body: &str| {
            id += 1;
            db.execute(
                "INSERT INTO messages (id, kind, author, body, at, task, step, actor, whom, sha)
                 VALUES ($1,$2,'collab',$3,$4,$5,$6,$7,$8,$9)",
                (id, step.split_once('.').unwrap().0, body, time(hour), task, step, actor, whom, sha),
            )
            .unwrap();
        };
        use super::super::{NO_COMMIT_CHECK_END, NO_COMMIT_END};
        event(1, 1, "review.approve", "finch", "cedar", Some("c0ffee"), "waiting to merge");
        event(2, 2, "review.approve", "finch", "cedar", None, NO_COMMIT_END);
        event(2, 3, "review.approve", "finch", "cedar", None, NO_COMMIT_END);
        event(1, 4, "merge.ok", "cedar", "", Some("c0ffee"), "");
        event(2, 5, "review.approve", "finch", "ash", None, NO_COMMIT_END);
        event(3, 6, "review.back", "finch", "ash", None, "");
        event(4, 7, "drop.drop", "ash", "", None, "");
        event(5, 8, "parts.done", "ash", "", None, "");
        event(6, 9, "done.alone", "birch", "", None, "");
        event(7, 10, "check.alone", "birch", "", Some("main"), NO_COMMIT_CHECK_END);
        event(8, 11, "review.approve", "finch", "birch", Some("cafeee"), &format!("{PR_APPROVAL_START}42{PR_APPROVAL_END}"));
        event(9, 12, "done.alone", "ash", "", Some("pending"), "");

        let first = work(&db, time(1), time(4), &[], "robin", || false).unwrap();
        assert_eq!((first["cedar"].finished, first["cedar"].merged), (1, 0));
        assert_eq!((first["finch"].finished, first["finch"].reviews), (0, 3));
        let second = work(&db, time(4), time(13), &[], "robin", || false).unwrap();
        assert_eq!((second["cedar"].finished, second["cedar"].merged, second["cedar"].first_pass), (1, 1, 1));
        assert_eq!(second["ash"].finished, 0);
        assert_eq!((second["birch"].finished, second["birch"].merged), (3, 0));
        let all = work(&db, time(1), time(13), &[], "robin", || false).unwrap();
        assert_eq!((all["cedar"].finished, all["cedar"].merged), (2, 1));
        assert!(work(&db, time(13), time(14), &[], "robin", || false).unwrap().is_empty());
    }

    #[test]
    fn performance_person_drop_and_reopen_do_not_transfer_a_claim() {
        let db = db();
        let event = |id, task, kind: &str, step: Option<&str>, actor: &str, whom: Option<&str>| {
            db.execute(
                "INSERT INTO messages (id, kind, author, body, at, task, step, actor, whom) VALUES ($1,$2,'collab','',$3,$4,$5,$6,$7)",
                (id, kind, time(id), task, step, actor, whom),
            )
            .unwrap();
        };
        event(1, 1_i64, "claim", None, "cedar", None);
        event(2, 1, "drop", Some("drop.reopen"), "robin", Some("cedar"));
        event(3, 2, "claim", None, "cedar", None);
        event(4, 2, "drop", Some("drop.drop"), "robin", Some("cedar"));
        event(5, 2, "drop", Some("drop.reopen"), "robin", None);
        event(6, 2, "claim", None, "finch", None);
        event(7, 1, "merge", Some("merge.ok"), "cedar", None);
        event(8, 2, "merge", Some("merge.ok"), "finch", None);
        event(9, 3, "drop", Some("drop.drop"), "robin", None);

        let members = work(&db, time(4), time(10), &[], "robin", || false).unwrap();
        let cedar = &members["cedar"];
        assert_eq!((cedar.dropped, cedar.given_back, cedar.sent_back), (1, 0, 0));
        assert_eq!((cedar.first_pass, cedar.median_ms), (1, None));
        assert_eq!((members["finch"].first_pass, members["finch"].median_ms), (1, Some(7_200_000)));
        assert!(!members.contains_key("robin"));
    }

    #[test]
    fn performance_usage_preserves_reported_dollars_without_inventing_retained_tokens() {
        let db = db();
        let turn = |name: &str, hour, provider: &str, usd: Option<f64>| {
            db.execute(
                "INSERT INTO turns (name,at,provider,reported_usd,cost,context,requests,input,cached,output)
                VALUES ($1,$2,$3,$4,0,0,2,15,5,10)",
                (name, time(hour), provider, usd),
            )
            .unwrap();
        };
        let request = |name: &str, hour| {
            db.execute(
                "INSERT INTO openai_requests (at,name,session,turn,seq,kind,model,input,cached,output,reasoning,tries,ms)
                VALUES ($1,$2,'test',1,1,'turn','test',200,210,20,0,1,71)",
                (time(hour), name),
            )
            .unwrap();
        };
        turn("mixed", 1, "claude", Some(4.5));
        turn("mixed", 2, "claude", Some(5.0));
        turn("mixed", 3, "openai", None);
        turn("only-turn", 3, "claude", None);
        request("mixed", 3);
        request("only-request", 4);
        request("retained", 3);
        turn("retained", 3, "claude", Some(1.0));
        db.execute(
            "INSERT INTO openai_spend_summary (bucket,name,model,api,long_context,requests,input,cached,output,last_at)
            VALUES ('old','retained','test',false,false,5,100,20,30,$1)",
            (time(2),),
        )
        .unwrap();

        let u = usage(&db, time(2), time(4), || false).unwrap();
        let mixed = &u["mixed"];
        assert_eq!((mixed.turns, mixed.requests, mixed.reported_usd), (Some(2), Some(3), Some(0.5)));
        assert_eq!((mixed.input, mixed.cached, mixed.output, mixed.mean_request_ms), (Some(215), Some(205), Some(30), Some(71.0)));
        assert_eq!((u["only-turn"].reported_usd, u["only-turn"].mean_request_ms), (None, None));
        assert!(!u.contains_key("only-request"));
        let retained = &u["retained"];
        assert!(retained.retained);
        assert_eq!((retained.input, retained.requests, retained.reported_usd), (None, None, Some(1.0)));
        let later = usage(&db, time(3), time(5), || false).unwrap();
        assert!(!later["retained"].retained);
        assert_eq!(later["only-request"].turns, None);
    }
}
