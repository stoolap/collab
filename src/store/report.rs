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

//! The advisor report reads the existing task results in settlement order.

use super::*;

const LIMIT: i64 = 30;
const CURSOR: &str = "SELECT through FROM report_state WHERE id = 1";
const ADVANCE: &str = "INSERT INTO report_state (id, through) VALUES (1, $1) \
    ON CONFLICT (id) DO UPDATE SET through = $1 WHERE report_state.through < $1";
const TOTALS: &str = "SELECT COUNT(*), COUNT(CASE WHEN status = 'done' THEN 1 END), MAX(report_seq) \
    FROM tasks WHERE report_seq > $1 AND status IN ('done', 'dropped')";
const TASKS: &str = "SELECT id, title, COALESCE(owner, author), note, done_at, status, pr \
    FROM tasks WHERE report_seq > $1 AND status IN ('done', 'dropped') ORDER BY status, report_seq DESC, id DESC LIMIT $2";

#[derive(Debug, PartialEq, Eq)]
pub struct ReportTask {
    pub id: i64,
    pub title: String,
    pub owner: String,
    pub note: String,
    pub commit: Option<String>,
    pub dropped: bool,
    pub pr: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReportBatch {
    pub through: i64,
    pub tasks: Vec<ReportTask>,
    pub more_done: i64,
    pub more_dropped: i64,
}

impl Session {
    /// Call under the hub lock that serializes task changes and reporting.
    pub fn report_batch(&self) -> Result<Option<ReportBatch>> {
        if self.db.query_opt::<i64, _>("SELECT id FROM tasks WHERE status IN ('open', 'claimed', 'review') LIMIT 1", ())?.is_some() {
            return Ok(None);
        }
        let since = self.db.query_opt::<i64, _>(CURSOR, ())?.unwrap_or(0);
        let (total, done, through) = {
            let mut rows = self.db.query(TOTALS, (since,))?;
            if !rows.advance() {
                return rows.error().map_or(Ok(None), Err);
            }
            let r = rows.current_row();
            (int(r, 0), int(r, 1), int(r, 2))
        };
        if done == 0 {
            return Ok(None);
        }
        let mut batch = ReportBatch { through, tasks: Vec::new(), more_done: done, more_dropped: total - done };
        let mut rows = self.db.query(TASKS, (since, LIMIT))?;
        while rows.advance() {
            let r = rows.current_row();
            let dropped = text(r, 5) == "dropped";
            if dropped {
                batch.more_dropped -= 1;
            } else {
                batch.more_done -= 1;
            }
            batch.tasks.push(ReportTask {
                id: int(r, 0),
                title: text(r, 1).to_owned(),
                owner: text(r, 2).to_owned(),
                note: text(r, 3).to_owned(),
                commit: r.get(4).and_then(Value::as_str).filter(|_| !dropped).map(str::to_owned),
                dropped,
                pr: r.get(6).and_then(Value::as_int64),
            });
        }
        rows.error().map_or(Ok(Some(batch)), Err)
    }

    /// The advisor's report turn finished normally without a group post.
    pub fn advance_report(&self, through: i64) -> Result<()> {
        self.db.execute(ADVANCE, (through,))?;
        Ok(())
    }

    /// Keep the visible post and its report boundary together. A partial
    /// transaction leaves the report eligible, not posted twice after restart.
    pub fn post_report(&self, id: i64, author: &str, kind: &str, body: &str, through: i64) -> Result<bool> {
        let mut tx = self.db.begin()?;
        if tx.execute(ADVANCE, (through,))? == 0 {
            return Ok(false);
        }
        tx.execute("INSERT INTO messages (id, author, kind, body) VALUES ($1, $2, $3, $4)", (id, author, kind, body))?;
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(s: &Session, id: i64, reviewer: Option<&str>) {
        s.add_task(id, "Result", "sam", None, None).unwrap();
        let mut title = String::new();
        assert!(s.claim(id, "ann", &mut title).unwrap().is_none());
        assert!(s.done(id, "ann", Some("Work note"), reviewer, &mut title).unwrap().is_none());
    }

    #[test]
    fn report_tracks_settlements_not_task_ids() {
        let db = Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        db.execute("INSERT INTO tasks (id, title, author, status) VALUES (80, 'Before reports', 'sam', 'done')", ()).unwrap();
        let s = Session::new(db).unwrap();
        assert!(s.report_batch().unwrap().is_none());

        task(&s, 7, None);
        let first = s.report_batch().unwrap().unwrap();
        assert_eq!(first.tasks[0].id, 7);
        s.advance_report(first.through).unwrap();
        task(&s, 3, Some("bob"));
        assert!(s.report_batch().unwrap().is_none());
        assert!(s.review(3, false, "Check again").unwrap());
        assert!(s.report_batch().unwrap().is_none());
        let mut title = String::new();
        assert!(s.done(3, "ann", None, Some("bob"), &mut title).unwrap().is_none());
        s.set_done_at(3, "abcd").unwrap();
        assert!(s.review(3, true, "Verified").unwrap());
        let second = s.report_batch().unwrap().unwrap();
        assert!(second.through > first.through);
        assert_eq!(
            second.tasks,
            [ReportTask { id: 3, title: "Result".into(), owner: "ann".into(), note: "Verified".into(), commit: Some("abcd".into()), dropped: false, pr: None }]
        );
        assert!(s.undone(3).unwrap());
        assert!(s.report_batch().unwrap().is_none());
    }

    #[test]
    fn report_limits_results_and_waits_for_a_completed_task() {
        let db = Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        for id in 1..=32 {
            s.add_task(id, "Dropped", "sam", None, None).unwrap();
        }
        let mut ids = Vec::new();
        s.drop_unfinished("Cleared", &mut ids).unwrap();
        assert_eq!(ids.len(), 32);
        assert!(s.report_batch().unwrap().is_none());
        task(&s, 33, None);
        s.add_task(34, "Dropped later", "sam", None, None).unwrap();
        assert!(s.drop_task(34, "sam", "Not needed", &mut String::new()).unwrap().is_none());
        let batch = s.report_batch().unwrap().unwrap();
        assert_eq!(batch.tasks.len(), 30);
        assert_eq!((batch.more_done, batch.more_dropped), (0, 4));
        assert_eq!(batch.tasks[0].id, 33);
        assert_eq!(batch.tasks[1].id, 34);
        assert!(batch.tasks[1].dropped);
        assert!(batch.tasks[2..].iter().all(|t| t.dropped && t.note == "Cleared"));
    }

    #[test]
    fn report_post_and_cursor_survive_reopen_and_rollback_together() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("file://{}", dir.path().display());
        let db = Database::open(&url).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        task(&s, 1, None);
        let batch = s.report_batch().unwrap().unwrap();
        s.post(1, "sam", "say", "hello", &About::default()).unwrap();
        assert!(s.post_report(1, "eve", "answer", "Report", batch.through).is_err());
        assert_eq!(s.report_batch().unwrap().as_ref(), Some(&batch));
        assert!(s.post_report(2, "eve", "answer", "Report", batch.through).unwrap());
        assert!(!s.post_report(3, "eve", "answer", "Duplicate", batch.through).unwrap());
        s.advance_report(batch.through - 1).unwrap();
        drop(s);

        let db = Database::open(&url).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        assert!(s.report_batch().unwrap().is_none());
        let mut msgs = Vec::new();
        s.messages_after(0, 10, &mut msgs).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1].body, "Report");
    }
}
