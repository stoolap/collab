use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

use crate::runtime::hub::Posted;

const HOUR: i64 = 3_600_000;
const KEEP: i64 = 52 * HOUR;
const FIRST_PASSES: usize = 3;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub(in crate::tui) struct Bounds {
    yesterday: i64,
    today: i64,
    tomorrow: i64,
}

impl Bounds {
    pub(super) fn valid(self, now: i64) -> bool {
        self.yesterday >= now.saturating_sub(KEEP)
            && self.yesterday < self.today
            && self.today <= now
            && now < self.tomorrow
            && self.tomorrow.saturating_sub(self.yesterday) <= KEEP
    }
}

#[derive(Default)]
pub(in crate::tui) struct History {
    pub(super) ready: bool,
    // Notifications queued while startup read the store are already in the seed.
    through: i64,
    merges: HashSet<i64>,
    returned: HashMap<i64, i64>,
    recent: VecDeque<Event>,
    revision: u64,
}

struct Event {
    id: i64,
    at: i64,
    task: i64,
    name: String,
    merged: bool,
}

#[derive(Default, Serialize)]
pub(super) struct Winners<'a> {
    today: Option<&'a Winner>,
    yesterday: Option<&'a Winner>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Winner {
    name: String,
    merged: usize,
    first_pass: usize,
}

impl History {
    pub(in crate::tui) fn seed(db: &stoolap::Database, now: i64) -> stoolap::Result<Self> {
        let cutoff = DateTime::<Utc>::from_timestamp_millis(now.saturating_sub(KEEP)).unwrap_or_default();
        let mut rows = db.query(
            "SELECT id, CASE WHEN at >= $1 THEN at END, task, TRUE, CASE WHEN at >= $1 THEN actor END \
               FROM messages WHERE step = 'merge.ok' AND task IS NOT NULL \
             UNION ALL \
             SELECT id, CASE WHEN at >= $1 THEN at END, task, FALSE, CASE WHEN at >= $1 THEN whom END \
               FROM messages WHERE step = 'review.back' AND task IS NOT NULL ORDER BY id",
            (cutoff,),
        )?;
        let mut history = Self { ready: true, ..Self::default() };
        while rows.advance() {
            let row = rows.current_row();
            let (Some(id), Some(task)) = (row.get(0).and_then(stoolap::Value::as_int64), row.get(2).and_then(stoolap::Value::as_int64)) else { continue };
            let merged = row.get(3).and_then(stoolap::Value::as_boolean) == Some(true);
            history.through = history.through.max(id);
            if history.record(task, id, merged)
                && let Some(at) = row.get(1).and_then(stoolap::Value::as_timestamp)
                && let Some(name) = row.get(4).and_then(stoolap::Value::as_str).filter(|name| !name.is_empty())
            {
                history.recent.push_back(Event { id, at: at.timestamp_millis(), task, name: name.into(), merged });
            }
        }
        rows.error().map_or(Ok(history), Err)
    }

    fn record(&mut self, task: i64, id: i64, merged: bool) -> bool {
        if merged {
            self.merges.insert(task)
        } else {
            self.returned.entry(task).and_modify(|earliest| *earliest = (*earliest).min(id)).or_insert(id);
            true
        }
    }

    pub(in crate::tui) fn post(&mut self, post: &Posted, now: i64) {
        if post.id <= self.through {
            return;
        }
        let (merged, name) = match post.about.step.as_deref() {
            Some("merge.ok") => (true, &post.about.actor),
            Some("review.back") => (false, &post.about.whom),
            _ => return,
        };
        let Some(task) = post.about.task else { return };
        if !self.record(task, post.id, merged) {
            return;
        }
        self.recent.retain(|event| event.at >= now.saturating_sub(KEEP));
        let at = post.about.recorded_at.map_or(now, |at| at.timestamp_millis());
        if let Some(name) = name
            && at >= now.saturating_sub(KEEP)
        {
            self.recent.push_back(Event { id: post.id, at, task, name: name.clone(), merged });
        }
        self.revision += 1;
    }

    fn rank(&self, from: i64, until: i64) -> Vec<Winner> {
        // For equal scores, the earlier final first pass reached the count first.
        let mut members = HashMap::<&str, (usize, usize, usize, i64)>::new();
        for event in self.recent.iter().filter(|e| (from..until).contains(&e.at)) {
            let (merged, first, returns, reached) = members.entry(&event.name).or_default();
            if event.merged {
                *merged += 1;
                if self.returned.get(&event.task).is_none_or(|&review| review > event.id) {
                    *first += 1;
                    *reached = (*reached).max(event.id);
                }
            } else {
                *returns += 1;
            }
        }
        let mut ranked: Vec<_> = members.into_iter().filter(|(_, (_, first, _, _))| *first >= FIRST_PASSES).collect();
        ranked.sort_unstable_by_key(|(name, (_, first, returns, reached))| (std::cmp::Reverse(*first), *returns, *reached, *name));
        ranked.into_iter().map(|(name, (merged, first_pass, _, _))| Winner { name: name.into(), merged, first_pass }).collect()
    }
}

#[derive(Default)]
pub(super) struct Day {
    bounds: Option<Bounds>,
    revision: Option<u64>,
    today: Vec<Winner>,
    yesterday: Vec<Winner>,
}

impl Day {
    #[cfg(test)]
    pub(super) fn has_bounds(&self) -> bool {
        self.bounds.is_some()
    }

    pub(super) fn set(&mut self, bounds: Option<Bounds>, now: i64) {
        self.bounds = bounds.filter(|b| b.valid(now));
        self.revision = None;
        self.today.clear();
        self.yesterday.clear();
    }

    pub(super) fn value(&mut self, history: &History, eligible: impl Fn(&str) -> bool) -> Winners<'_> {
        let Some(bounds) = self.bounds else { return Winners::default() };
        if self.revision != Some(history.revision) {
            self.today = history.rank(bounds.today, bounds.tomorrow);
            self.yesterday = history.rank(bounds.yesterday, bounds.today);
            self.revision = Some(history.revision);
        }
        // Keep the scores cached, not a decision about the changing roster.
        Winners { today: self.today.iter().find(|w| eligible(&w.name)), yesterday: self.yesterday.iter().find(|w| eligible(&w.name)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::About;

    fn post(id: i64, task: i64, step: &str, name: &str) -> Posted {
        let about = if step == "merge.ok" {
            About::of(name, Some(task), Some(step))
        } else {
            About { whom: Some(name.into()), ..About::of("reviewer", Some(task), Some(step)) }
        };
        Posted { id, author: "collab".into(), kind: String::new(), body: String::new(), mentions: vec![], about }
    }

    #[test]
    fn member_day_threshold_ties_and_earlier_reviews() {
        let mut h = History::default();
        let start = 60 * HOUR;
        h.post(&post(1, 1, "review.back", "cedar"), start - 1);
        for (i, task, name) in [(2, 1, "cedar"), (3, 2, "cedar"), (4, 3, "cedar"), (5, 4, "maple"), (6, 5, "maple")] {
            h.post(&post(i, task, "merge.ok", name), start + i);
        }
        let winner = |h: &History| h.rank(start, start + HOUR).into_iter().next().map(|v| (v.name, v.merged, v.first_pass));
        assert_eq!(winner(&h), None, "neither member has three first passes");
        h.post(&post(7, 6, "merge.ok", "maple"), start + 7);
        h.post(&post(8, 7, "merge.ok", "cedar"), start + 8);
        assert_eq!(winner(&h), Some(("maple".into(), 3, 3)), "earlier third pass wins the tie");
        h.post(&post(9, 8, "review.back", "maple"), start + 9);
        assert_eq!(winner(&h), Some(("cedar".into(), 4, 3)), "fewer returns beats earlier completion");
        h.post(&post(10, 2, "merge.ok", "cedar"), start + 10);
        assert_eq!(winner(&h), Some(("cedar".into(), 4, 3)), "a repeat merge never counts");
    }

    #[test]
    fn member_day_browser_periods_allow_a_25_hour_day() {
        let now = 100 * HOUR;
        let earlier = Bounds { yesterday: 54 * HOUR, today: 78 * HOUR, tomorrow: 103 * HOUR };
        let later = Bounds { yesterday: 72 * HOUR, today: 96 * HOUR, tomorrow: 120 * HOUR };
        let mut h = History::default();
        for id in 1..=3 {
            h.post(&post(id, id, "merge.ok", "cedar"), 80 * HOUR + id);
        }
        let mut a = Day::default();
        let mut b = Day::default();
        a.set(Some(earlier), now);
        b.set(Some(later), now);
        assert_eq!(a.value(&h, |_| true).today.unwrap().name, "cedar");
        let b_value = b.value(&h, |_| true);
        assert!(b_value.today.is_none());
        assert_eq!(b_value.yesterday.unwrap().name, "cedar");
        a.set(Some(earlier), 104 * HOUR);
        assert!(a.value(&h, |_| true).today.is_none());
    }

    #[test]
    fn member_day_checks_the_roster_even_without_another_merge() {
        let mut h = History::default();
        let bounds = Bounds { yesterday: 24 * HOUR, today: 48 * HOUR, tomorrow: 72 * HOUR };
        let now = 49 * HOUR;
        for id in 1..=6 {
            let name = if id <= 3 { "cedar" } else { "maple" };
            h.post(&post(id, id, "merge.ok", name), bounds.today + id);
        }
        let mut existing = Day::default();
        existing.set(Some(bounds), now);
        assert_eq!(existing.value(&h, |_| true).today.unwrap().name, "cedar");
        let mut joined = Day::default();
        joined.set(Some(bounds), now);
        for day in [&mut existing, &mut joined] {
            assert_eq!(day.value(&h, |name| name != "cedar").today.unwrap().name, "maple");
            assert!(day.value(&h, |_| false).today.is_none());
        }
    }

    #[test]
    fn member_day_uses_the_recorded_day_when_delivery_crosses_midnight() {
        let mut h = History::default();
        let bounds = Bounds { yesterday: 24 * HOUR, today: 48 * HOUR, tomorrow: 72 * HOUR };
        let now = bounds.today + 1;
        for id in 1..=3 {
            let mut p = post(id, id, "merge.ok", "cedar");
            p.about.recorded_at = DateTime::from_timestamp_millis(bounds.today - 1);
            h.post(&p, now);
        }
        let mut day = Day::default();
        day.set(Some(bounds), now);
        let winners = day.value(&h, |_| true);
        assert!(winners.today.is_none());
        assert_eq!(winners.yesterday.unwrap().first_pass, 3);
    }

    #[test]
    fn member_day_seed_keeps_older_ids_without_their_names_or_dates() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let now = 100 * HOUR;
        for (id, task, at, step) in [(1, 1, 10 * HOUR, "merge.ok"), (2, 2, 11 * HOUR, "review.back"), (3, 1, now - 2, "merge.ok"), (4, 2, now - 1, "merge.ok")]
        {
            let at = DateTime::<Utc>::from_timestamp_millis(at).unwrap();
            db.execute(
                "INSERT INTO messages (id, author, kind, body, at, task, step, actor, whom) VALUES ($1, 'collab', 'notice', '', $2, $3, $4, 'cedar', 'cedar')",
                (id, at, task, step),
            )
            .unwrap();
        }
        let mut h = History::seed(&db, now).unwrap();
        assert_eq!(h.recent.len(), 1);
        assert_eq!(h.recent[0].task, 2);
        assert_eq!(h.returned.get(&2), Some(&2));
        h.post(&post(5, 3, "merge.ok", "cedar"), now + KEEP);
        assert_eq!(h.recent.len(), 1, "expired events are pruned without dropping the task identity");
        assert!(h.merges.contains(&1));
    }

    #[test]
    fn member_day_identity_memory() {
        use std::sync::atomic::Ordering::Relaxed;
        for scale in [1, 10] {
            let mut merged = HashSet::<i64>::new();
            let mut returned = HashMap::<i64, i64>::new();
            merged.extend(0..1484 * scale);
            returned.extend((0..651 * scale).map(|id| (id, id)));
            // A clone retains precisely the current bucket allocation; it
            // does not count allocations from earlier growth or seed SQL.
            let before = crate::ALLOC_BYTES.load(Relaxed);
            let indexes = (merged.clone(), returned.clone());
            let bytes = crate::ALLOC_BYTES.load(Relaxed) - before;
            assert_eq!((indexes.0.len(), indexes.1.len()), (1484 * scale as usize, 651 * scale as usize));
            println!("member-day {scale}× identity indexes: {bytes} bytes");
        }
    }
}
