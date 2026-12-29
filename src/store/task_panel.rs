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

//! Read open tasks and one selected task without reading the group's history.

use super::*;

const SUMMARY: &str = "SELECT t.id, t.title, t.status, t.owner, t.reviewer, t.parent, w.target_task, w.question, t.no_commit, \
    t.status IN ('review', 'done') AND t.check_commands IS NOT NULL AND t.check_passed IS NOT TRUE AND t.check_sha IS NOT NULL, \
    w.reply, CASE WHEN w.reply IS NOT NULL THEN t.author END, t.accept \
    FROM tasks t LEFT JOIN task_waits w ON w.task = t.id";

const EVENT_COLUMNS: &str = "id, at, kind, step, COALESCE(actor, CASE WHEN author <> 'collab' THEN author END)";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PanelTaskStage {
    Added,
    InWork,
    Check,
    Review,
    Approved,
    Merged,
    Dropped,
}

pub struct PanelTaskEvent {
    pub id: i64,
    pub at: i64,
    pub kind: String,
    pub step: Option<String>,
    pub actor: Option<String>,
    pub body: Option<String>,
    pub sha: Option<String>,
}

pub struct PanelTask {
    pub id: i64,
    pub title: String,
    pub status: String,
    pub owner: Option<String>,
    pub reviewer: Option<String>,
    pub parent: Option<i64>,
    pub waits_for: Option<i64>,
    pub question: Option<i64>,
    pub held_reply: Option<i64>,
    pub release_author: Option<String>,
    pub no_commit: bool,
    pub checking: bool,
    /// Most recent entry into each stage. Returns to work appear in history.
    pub stages: std::collections::BTreeMap<PanelTaskStage, i64>,
    pub state_since: Option<i64>,
    pub sent_back: bool,
    pub findings: Option<usize>,
    pub waiting_plan: Option<i64>,
    pub effort: TaskEffort,
}

pub struct PanelTasks {
    pub rows: Vec<PanelTask>,
    pub finished: Vec<PanelTask>,
    pub finished_today: i64,
}

pub struct PanelTaskDetail {
    pub task: PanelTask,
    pub author: String,
    pub source: Option<i64>,
    pub pr: Option<i64>,
    pub commit: Option<String>,
    pub note: Option<String>,
    pub handoff: Option<String>,
    /// Who set its effort last; none when it has no effort.
    pub effort_by: Option<String>,
    pub accept: String,
    pub passed_commands: Vec<String>,
    pub parts: Vec<PanelTask>,
    pub history: Vec<PanelTaskEvent>,
    pub earlier: i64,
    pub measurements: Vec<Measured>,
}

fn opt_text(row: &Row, col: usize) -> Option<String> {
    row.get(col).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn seconds(row: &Row, col: usize) -> Option<i64> {
    row.get(col).and_then(Value::as_timestamp).map(|at| at.timestamp())
}

fn event(row: &Row) -> Option<PanelTaskEvent> {
    Some(PanelTaskEvent {
        id: int(row, 0),
        at: seconds(row, 1)?,
        kind: text(row, 2).to_owned(),
        step: opt_text(row, 3),
        actor: opt_text(row, 4),
        body: opt_text(row, 5),
        sha: opt_text(row, 6),
    })
}

fn stage(kind: &str, step: &str) -> Option<PanelTaskStage> {
    use PanelTaskStage::*;
    Some(match (kind, step) {
        ("task", "") => Added,
        ("claim" | "assign", _) | ("review", "review.back") | ("check", "check.back") => InWork,
        ("done", "done.check") | ("check", "check.retry") => Check,
        ("done", "done.review") | ("check", "check.pass") => Review,
        ("done", "done.alone") | ("review", "review.approve") | ("check", "check.alone") => Approved,
        ("merge", "merge.ok") => Merged,
        ("drop", "drop.drop" | super::DROP_QUICK) => Dropped,
        _ => return None,
    })
}

impl PanelTask {
    fn of(row: &Row) -> Self {
        Self {
            id: int(row, 0),
            title: text(row, 1).to_owned(),
            status: text(row, 2).to_owned(),
            owner: opt_text(row, 3),
            reviewer: opt_text(row, 4),
            parent: row.get(5).and_then(Value::as_int64),
            waits_for: row.get(6).and_then(Value::as_int64),
            question: row.get(7).and_then(Value::as_int64),
            no_commit: row.get(8).and_then(Value::as_boolean).unwrap_or(false),
            checking: row.get(9).and_then(Value::as_boolean).unwrap_or(false),
            held_reply: row.get(10).and_then(Value::as_int64),
            release_author: opt_text(row, 11),
            stages: Default::default(),
            state_since: None,
            sent_back: false,
            findings: None,
            waiting_plan: None,
            effort: task_effort(text(row, 12)),
        }
    }
}

impl Session {
    /// Give the search worker a short, newest-first page of task text.
    /// Return the oldest id read so the worker can release the session lock.
    pub(crate) fn task_search_page(&self, through: i64, mut each: impl FnMut(i64, [&str; 6]) -> bool) -> Result<Option<i64>> {
        let mut rows =
            self.db.query("SELECT id, title, owner, author, accept, note, handoff FROM tasks WHERE id <= $1 ORDER BY id DESC LIMIT 128", (through,))?;
        let mut oldest = None;
        while rows.advance() {
            let row = rows.current_row();
            let id = int(row, 0);
            oldest = Some(id);
            if !each(id, std::array::from_fn(|i| text(row, i + 1))) {
                break;
            }
        }
        rows.error().map_or(Ok(oldest), Err)
    }

    pub(crate) fn panel_task_by_id(&self, id: i64) -> Result<Option<PanelTask>> {
        let mut rows = self.db.query(&format!("{SUMMARY} WHERE t.id = $1"), (id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        self.panel_task_summary(PanelTask::of(rows.current_row())).map(Some)
    }

    /// Open tasks and their parts, then a bounded list of closed root tasks.
    /// This reads only the latest timestamp of each milestone type per task.
    pub fn panel_tasks(&self, finished_limit: usize) -> Result<PanelTasks> {
        let mut rows = self.db.query(
            &format!(
                "{SUMMARY} WHERE t.status IN ('open', 'claimed', 'review', 'scheduled') OR \
            t.parent IN (SELECT id FROM tasks WHERE status IN ('open', 'claimed', 'review', 'scheduled')) ORDER BY COALESCE(t.parent, t.id), t.id"
            ),
            (),
        )?;
        let mut tasks = Vec::new();
        while rows.advance() {
            tasks.push(self.panel_task_summary(PanelTask::of(rows.current_row()))?);
        }
        if let Some(err) = rows.error() {
            return Err(err);
        }
        let mut rows = self
            .db
            .query(&format!("{SUMMARY} WHERE t.parent IS NULL AND t.status IN ('done', 'dropped') ORDER BY t.id DESC LIMIT $1"), (finished_limit as i64,))?;
        let mut finished = Vec::new();
        while rows.advance() {
            finished.push(self.panel_task_summary(PanelTask::of(rows.current_row()))?);
        }
        if let Some(error) = rows.error() {
            return Err(error);
        }
        let today = chrono::Local::now().date_naive().and_hms_opt(0, 0, 0).and_then(|at| at.and_local_timezone(chrono::Local).earliest());
        let finished_today = match today {
            Some(today) => self.db.query_one(
                "SELECT COUNT(DISTINCT t.id) FROM messages m JOIN tasks t ON t.id = m.task WHERE m.at >= $1 \
                 AND t.parent IS NULL AND t.status IN ('done', 'dropped') AND m.step IN ('done.alone','check.alone','review.approve','merge.ok','drop.drop','drop.quick')",
                (Value::Timestamp(today.to_utc()),),
            )?,
            None => 0,
        };
        Ok(PanelTasks { rows: tasks, finished, finished_today })
    }

    /// Do not infer progress from a title, the current owner, or a delivery SHA.
    /// A stage without a recorded transition has no time.
    fn panel_task_summary(&self, mut task: PanelTask) -> Result<PanelTask> {
        let mut rows = self.db.query(
            "SELECT m.id, m.at, m.kind, m.step, CASE WHEN m.step = 'review.back' THEN m.body END FROM messages m JOIN (\
              SELECT kind, step, MAX(id) AS latest_id FROM messages WHERE task = $1 AND \
              (kind IN ('task', 'claim', 'assign', 'review', 'done', 'check', 'merge', 'drop', 'leave') OR step = 'plan.user') GROUP BY kind, step\
            ) recent ON recent.latest_id = m.id ORDER BY m.id",
            (task.id,),
        )?;
        let mut opened = None;
        while rows.advance() {
            let row = rows.current_row();
            let (kind, step) = (text(row, 2), text(row, 3));
            let Some(at) = seconds(row, 1) else { continue };
            if let Some(s) = stage(kind, step) {
                task.stages.insert(s, at);
                match s {
                    PanelTaskStage::Added => opened = Some(at),
                    PanelTaskStage::InWork => {
                        task.sent_back = matches!(step, "review.back" | "check.back");
                        task.findings = row
                            .get(4)
                            .and_then(Value::as_str)
                            .map(|body| {
                                body.lines()
                                    .filter_map(|line| line.strip_prefix("- "))
                                    .filter(|line| !line.starts_with("checked:") && !line.starts_with("nit:"))
                                    .count()
                            })
                            .filter(|n| *n > 0);
                    }
                    _ => {}
                }
            }
            if matches!(step, "drop.give" | "drop.reopen" | "task.due") {
                opened = Some(at);
            }
            if step == "drop.reopen" {
                task.stages.retain(|stage, _| *stage == PanelTaskStage::Added);
                task.sent_back = false;
                task.findings = None;
            }
            if kind == "plan" && step == "plan.user" {
                task.waiting_plan = Some(int(row, 0));
            }
        }
        if let Some(err) = rows.error() {
            return Err(err);
        }
        use PanelTaskStage::*;
        if task.no_commit {
            task.stages.remove(&Merged);
        }
        let current = match task.status.as_str() {
            "open" | "scheduled" => None,
            "claimed" => Some(InWork),
            "review" if task.checking => Some(Check),
            "review" => Some(Review),
            "done" if task.stages.contains_key(&Merged) => Some(Merged),
            "done" if !task.checking => Some(Approved),
            "done" => Some(Check),
            "dropped" => Some(Dropped),
            _ => None,
        };
        task.state_since = match current {
            Some(s) => task.stages.get(&s).copied(),
            None => opened,
        };
        task.sent_back &= task.status == "claimed";
        if !task.sent_back {
            task.findings = None;
        }
        if !matches!(task.status.as_str(), "open" | "claimed") {
            task.waiting_plan = None;
        }
        Ok(task)
    }

    /// Indexed reads for one selected task. No other task's history or metrics
    /// are loaded. Parts use the same records as the task review.
    pub(crate) fn panel_task_detail(&self, id: i64, words: receipts::Words) -> Result<Option<PanelTaskDetail>> {
        let Some(task) = self.panel_task_by_id(id)? else { return Ok(None) };
        // The task tool records `from` in the title, not in a column.
        let source = match task.title.rsplit_once("(from #").and_then(|(_, suffix)| suffix.strip_suffix(')')).and_then(|id| id.parse::<i64>().ok()) {
            Some(source) if self.db.query_one::<bool, _>("SELECT EXISTS (SELECT 1 FROM messages WHERE id = $1)", (source,))? => Some(source),
            _ => None,
        };
        let mut rows =
            self.db.query("SELECT author, pr, done_at, note, handoff, accept, check_commands, check_passed, delivery FROM tasks WHERE id = $1", (id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let row = rows.current_row();
        let checked: Vec<String> = match serde_json::from_str::<(DeliveryCommands, bool)>(text(row, 6)) {
            Ok((DeliveryCommands::Commands { accept, .. }, _)) => accept.lines().map(str::to_owned).collect(),
            _ => Vec::new(),
        };
        // the check leaves out what passed in the member's worktree
        let mut passed_commands = match (row.get(8).and_then(Value::as_int64), row.get(2).and_then(Value::as_str)) {
            (Some(delivery), Some(sha)) => self.passed_runs(id, sha, delivery, text(row, 5), words)?,
            _ => Vec::new(),
        };
        passed_commands.retain(|line| !checked.contains(line));
        if row.get(7).and_then(Value::as_boolean) == Some(true) {
            passed_commands.extend(checked);
        }
        let mut parts = Vec::new();
        let mut children = self.db.query(&format!("{SUMMARY} WHERE t.parent = $1 ORDER BY t.id"), (id,))?;
        while children.advance() {
            parts.push(PanelTask::of(children.current_row()));
        }
        if let Some(err) = children.error() {
            return Err(err);
        }
        let mut history = Vec::new();
        let mut events = self.db.query(
            &format!(
                "SELECT {EVENT_COLUMNS}, CASE WHEN step IN ('task.edit', 'task.rename', 'task.accept', 'task.effort', 'drop.drop', 'drop.reopen') THEN body END, sha \
                FROM messages WHERE task = $1 ORDER BY id DESC LIMIT 50"
            ),
            (id,),
        )?;
        while events.advance() {
            if let Some(event) = event(events.current_row()) {
                history.push(event);
            }
        }
        if let Some(err) = events.error() {
            return Err(err);
        }
        let earlier = if history.len() == 50 { self.db.query_one("SELECT COUNT(*) - 50 FROM messages WHERE task = $1", (id,))? } else { 0 };
        let mut measurements = Vec::new();
        Self::read_metrics(
            self.db.query("SELECT task, name, value, unit, author, note FROM metrics WHERE task = $1 AND NOT (name = 'cost_part' AND author = 'collab') ORDER BY name, id", (id,))?,
            &mut measurements,
        )?;
        let author = text(row, 0);
        let effort_by = match task.effort {
            Some(_) => Some(self.effort_setter(id)?.unwrap_or_else(|| author.to_owned())),
            None => None,
        };
        Ok(Some(PanelTaskDetail {
            task,
            effort_by,
            author: author.to_owned(),
            source,
            pr: row.get(1).and_then(Value::as_int64),
            commit: opt_text(row, 2),
            note: opt_text(row, 3),
            handoff: opt_text(row, 4),
            accept: text(row, 5).to_owned(),
            passed_commands,
            parts,
            history,
            earlier,
            measurements,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Database, Session) {
        let db = Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap();
        (db, s)
    }

    fn record(db: &Database, id: i64, task: i64, kind: &str, step: Option<&str>) {
        let at = chrono::DateTime::from_timestamp(1_800_000_000 + id, 0).unwrap();
        db.execute(
            "INSERT INTO messages (id, author, kind, body, at, actor, task, step) VALUES ($1, 'collab', $2, '', $3, 'ann', $4, $5)",
            (id, kind, Value::Timestamp(at), task, step),
        )
        .unwrap();
    }

    #[test]
    fn panel_tasks_group_parts_and_keep_the_last_recorded_state() {
        let (db, s) = fixture();
        s.add_task(1, "Parent", "ann", None, None).unwrap();
        s.add_task(2, "Reviewed part", "ann", Some(1), None).unwrap();
        s.add_task(3, "Finished part", "ann", Some(1), None).unwrap();
        s.add_task(4, "Waits for parent", "ann", None, None).unwrap();
        s.add_task(5, "Dropped root", "ann", None, None).unwrap();
        s.set_task_wait(4, TaskWait::Task(1)).unwrap();
        db.execute("UPDATE tasks SET status = 'claimed', owner = 'bob' WHERE id = 2", ()).unwrap();
        db.execute("UPDATE tasks SET status = 'done' WHERE id = 3", ()).unwrap();
        db.execute("UPDATE tasks SET status = 'dropped' WHERE id = 5", ()).unwrap();
        record(&db, 1, 2, "task", None);
        record(&db, 2, 2, "claim", None);
        record(&db, 3, 2, "done", Some("done.review"));
        record(&db, 4, 2, "review", Some("review.back"));
        db.execute("UPDATE messages SET body = $1 WHERE id = 4", ("Send back\n- Add a test.\n- Check the log.\n- checked: format\n- nit: rename",)).unwrap();
        record(&db, 5, 5, "drop", Some("drop.drop"));

        let PanelTasks { rows, finished, .. } = s.panel_tasks(10).unwrap();
        assert_eq!(rows.iter().map(|task| task.id).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!(finished.iter().map(|task| task.id).collect::<Vec<_>>(), [5]);
        assert_eq!(rows[0].state_since, None);
        assert_eq!(rows[1].state_since, Some(1_800_000_004));
        assert_eq!(rows[1].stages[&PanelTaskStage::Review], 1_800_000_003);
        assert!(rows[1].sent_back);
        assert_eq!(rows[1].findings, Some(2));
        assert_eq!(rows[3].waits_for, Some(1));
    }

    #[test]
    fn panel_task_detail_bounds_history_and_only_marks_recorded_checks() {
        let (db, s) = fixture();
        s.add_task(1, "Measurement (from #56)", "ann", None, Some("in review\n$ check-one\n$ check-two")).unwrap();
        s.add_task(2, "Other (from #57)", "bob", None, None).unwrap();
        let commands = DeliveryCommands::Commands { project: Some("full check".into()), accept: "$ check-one".into() };
        db.execute(
            "UPDATE tasks SET status = 'done', no_commit = TRUE, check_passed = TRUE, check_commands = $1 WHERE id = 1",
            (serde_json::to_string(&(commands, false)).unwrap(),),
        )
        .unwrap();
        record(&db, 1, 1, "task", None);
        record(&db, 2, 1, "done", Some("done.check"));
        record(&db, 3, 1, "check", Some("check.alone"));
        for id in 4..=55 {
            record(&db, id, 1, "metric", None);
        }
        record(&db, 56, 2, "claim", None);
        db.execute("INSERT INTO metrics (task, author, name, value) VALUES (1, 'ann', 'read', 2.5), (2, 'bob', 'read', 9.0)", ()).unwrap();

        let detail = |id| s.panel_task_detail(id, |line| vec![line.to_owned()]).unwrap();
        let (detail, second, none) = (detail(1).unwrap(), detail(2).unwrap(), detail(99));
        assert_eq!(detail.history.len(), 50);
        assert_eq!(detail.history[0].id, 55);
        assert_eq!(detail.earlier, 5);
        assert_eq!(detail.task.stages[&PanelTaskStage::Check], 1_800_000_002);
        assert_eq!(detail.task.stages[&PanelTaskStage::Approved], 1_800_000_003);
        assert!(!detail.task.stages.contains_key(&PanelTaskStage::Merged));
        assert_eq!(detail.passed_commands, ["$ check-one"]);
        assert_eq!(detail.accept, "in review\n$ check-one\n$ check-two");
        assert_eq!(detail.source, Some(56));
        assert_eq!(detail.measurements.len(), 1);
        assert_eq!(detail.measurements[0].values, [2.5]);
        assert_eq!(second.source, None);
        assert!(none.is_none());
    }
}
