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

use std::fmt::Write;

use serde::{Deserialize, Serialize};

use super::{About, INSERT_MESSAGE, SYSTEM, Session};

pub(crate) const OPEN: &str = "ask.open";
pub(crate) const ANSWER: &str = "ask.answer";
pub(crate) const CLOSED: &str = "ask.closed";
pub(crate) const UNCERTAIN: &str = "ask.uncertain";

/// One answer that has not reached its local delivery boundary.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct QuestionDelivery {
    pub id: i64,
    pub member: String,
    pub author: String,
    pub body: String,
    pub writing: bool,
    pub step: Option<String>,
    pub task: Option<i64>,
}

const DELIVERY_TABLE: &str = "CREATE TABLE ask_delivery (answer_id INTEGER PRIMARY KEY, writing BOOLEAN NOT NULL DEFAULT FALSE)";
const DELIVERIES: &str = "SELECT a.answer_id, m.whom, m.author, m.body, a.writing, m.step, m.task FROM ask_delivery a \
                          LEFT JOIN messages m ON m.id = a.answer_id ORDER BY a.answer_id";
const COMPLETE_PENDING: &str = "DELETE FROM ask_delivery WHERE answer_id = $1 AND writing = FALSE";
const COMPLETE_WRITE: &str = "DELETE FROM ask_delivery WHERE answer_id = $1 AND writing = TRUE";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PendingQuestion {
    pub id: i64,
    pub member: String,
    pub questions: Vec<Question>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Question {
    pub header: String,
    pub question: String,
    pub options: Vec<OptionItem>,
    #[serde(default)]
    pub multi: bool,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct OptionItem {
    pub label: String,
    pub description: String,
}

/// Both front ends send indices, not unchecked copies of option labels.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Answer {
    pub selected: Vec<usize>,
    pub other: String,
}

pub(crate) fn validate(questions: &[Question]) -> Result<(), &'static str> {
    if !(1..=4).contains(&questions.len()) {
        return Err("Enter one to four questions.");
    }
    for q in questions {
        if q.header.trim().is_empty() || q.question.trim().is_empty() {
            return Err("Enter a header and text for each question.");
        }
        if !(2..=4).contains(&q.options.len()) {
            return Err("Enter two to four options for each question.");
        }
        for (i, option) in q.options.iter().enumerate() {
            if option.label.trim().is_empty() || option.description.trim().is_empty() {
                return Err("Enter a label and description for each option.");
            }
            if q.options[..i].iter().any(|o| o.label.trim() == option.label.trim()) {
                return Err("Use a different label for each option in a question.");
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_answers(questions: &[Question], answers: &[Answer]) -> Result<(), &'static str> {
    if questions.len() != answers.len() {
        return Err("Answer each question before you send.");
    }
    for (q, a) in questions.iter().zip(answers) {
        let custom = !a.other.trim().is_empty();
        let count = a.selected.len() + usize::from(custom);
        if count == 0 {
            return Err("Answer each question before you send.");
        }
        if !q.multi && count != 1 {
            return Err("Choose one answer for each single-choice question.");
        }
        for (i, &n) in a.selected.iter().enumerate() {
            if n >= q.options.len() || a.selected[..i].contains(&n) {
                return Err("An answer contains an invalid option.");
            }
        }
    }
    Ok(())
}

pub(crate) fn answer_text(card: &PendingQuestion, answers: &[Answer]) -> Result<String, &'static str> {
    validate_answers(&card.questions, answers)?;
    let mut text = format!("The user answered question #{}.", card.id);
    for (q, a) in card.questions.iter().zip(answers) {
        let _ = write!(text, "\n{}:", q.header);
        for (i, option) in q.options.iter().enumerate() {
            if a.selected.contains(&i) {
                let _ = write!(text, "\n- {}", option.label);
            }
        }
        if !a.other.trim().is_empty() {
            let _ = write!(text, "\n- Other:\n{}", a.other);
        }
    }
    Ok(text)
}

impl Session {
    /// One-time upgrade from read cursors. Creating the table and backfilling
    /// it in one transaction makes even an empty table a migration marker.
    pub(crate) fn init_question_deliveries(&self) -> stoolap::Result<()> {
        // The transaction API does not accept DDL.
        let db = self.db.clone();
        db.execute("BEGIN", ())?;
        let made = match db.execute(DELIVERY_TABLE, ()) {
            Ok(_) => db
                .execute(
                    "INSERT INTO ask_delivery (answer_id) SELECT m.id FROM messages m LEFT JOIN agents a ON a.name = m.whom \
                     WHERE m.step = $1 AND m.whom IS NOT NULL AND m.id > COALESCE(a.seen, 0)",
                    (ANSWER,),
                )
                .and_then(|_| db.execute("COMMIT", ())),
            Err(stoolap::Error::TableAlreadyExists(_)) => db.execute("ROLLBACK", ()),
            Err(e) => Err(e),
        };
        if made.is_err() {
            let _ = db.execute("ROLLBACK", ());
        }
        made.map(drop)
    }

    pub(crate) fn question_deliveries(&self) -> stoolap::Result<Vec<QuestionDelivery>> {
        self.db
            .query(DELIVERIES, ())?
            .map(|row| {
                let row = row?;
                Ok(QuestionDelivery {
                    id: row.get(0)?,
                    member: row.get(1)?,
                    author: row.get(2)?,
                    body: row.get(3)?,
                    writing: row.get(4)?,
                    step: row.get(5)?,
                    task: row.get(6)?,
                })
            })
            .collect()
    }

    pub(crate) fn reply_release_wakes(&self, reply: i64, reason: &str) -> stoolap::Result<Vec<(String, i64, String)>> {
        self.db
            .query(
                "SELECT m.whom, m.id, m.body FROM ask_delivery a JOIN messages m ON m.id = a.answer_id \
                 WHERE m.id > $1 AND m.step = $2 AND a.writing = FALSE AND m.body LIKE $3 ORDER BY m.id",
                (reply, super::WAIT_RELEASE, format!("Task % is no longer waiting. {reason}")),
            )?
            .map(|row| {
                let row = row?;
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .collect()
    }

    pub(crate) fn pending_task_delivery(&self, id: i64, member: &str, step: &str) -> stoolap::Result<bool> {
        Ok(self
            .db
            .query(
                "SELECT a.answer_id FROM ask_delivery a JOIN messages m ON m.id = a.answer_id \
             WHERE a.answer_id = $1 AND a.writing = FALSE AND m.step = $2 AND m.whom = $3",
                (id, step, member),
            )?
            .next()
            .transpose()?
            .is_some())
    }

    /// Claim a batch just before its first transport write. If any answer
    /// was cleared or taken already, do not send this batch.
    pub(crate) fn question_write_begin(&self, ids: &[i64]) -> stoolap::Result<bool> {
        let mut tx = self.db.begin()?;
        for &id in ids {
            if tx.execute("UPDATE ask_delivery SET writing = TRUE WHERE answer_id = $1 AND writing = FALSE", (id,))? != 1 {
                return Ok(false);
            }
        }
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn question_write_done(&self, ids: &[i64]) -> stoolap::Result<()> {
        let mut tx = self.db.begin()?;
        for &id in ids {
            tx.execute(COMPLETE_WRITE, (id,))?;
        }
        tx.commit()
    }

    /// Publish this notice only when the same transaction retired the delivery.
    pub(crate) fn question_write_uncertain(&self, answer: i64, id: i64, body: &str) -> stoolap::Result<bool> {
        let mut tx = self.db.begin()?;
        if tx.execute(COMPLETE_WRITE, (answer,))? != 1 {
            return Ok(false);
        }
        tx.execute(INSERT_MESSAGE, (id, SYSTEM, "ask", body, None::<&str>, None::<i64>, None::<&str>, Some(UNCERTAIN), None::<&str>))?;
        tx.commit()?;
        Ok(true)
    }

    /// Clear unsent answers for a conversation that no longer exists.
    /// Keep uncertain writes so the user can still learn about them.
    pub(crate) fn cancel_question_deliveries(&self, member: &str) -> stoolap::Result<()> {
        self.db
            .execute(
                "DELETE FROM ask_delivery WHERE writing = FALSE AND answer_id IN (SELECT id FROM messages WHERE step = $1 AND whom = $2)",
                (ANSWER, member),
            )
            .map(drop)
    }

    /// Accept a wake into the native conversation without recording another
    /// user item if an answer was already accepted or cancelled. The same
    /// transaction keeps the background jobs `told` as taken by it and
    /// stores the wake's read position `seen` when it has one.
    pub(crate) fn keep_question_wake(
        &self,
        session: &str,
        item: &serde_json::value::RawValue,
        told: &[&str],
        ids: &[i64],
        seen: Option<(&str, i64)>,
    ) -> stoolap::Result<bool> {
        let mut tx = self.db.begin()?;
        for &id in ids {
            if tx.execute(COMPLETE_PENDING, (id,))? != 1 {
                return Ok(false);
            }
        }
        super::item_seen(&mut tx, session, item, told, seen)?;
        tx.commit()?;
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) fn unread_question_answers(&self) -> stoolap::Result<Vec<(String, i64, String)>> {
        self.db
            .query(
                "SELECT m.whom, m.id, m.body FROM messages m LEFT JOIN agents a ON a.name = m.whom \
                 WHERE m.step = $1 AND m.whom IS NOT NULL AND m.id > COALESCE(a.seen, 0) ORDER BY m.id",
                (ANSWER,),
            )?
            .map(|row| row.and_then(|r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))))
            .collect()
    }

    pub(crate) fn pending_questions(&self) -> stoolap::Result<Vec<PendingQuestion>> {
        self.db
            .query("SELECT id, member, questions FROM pending_questions ORDER BY id", ())?
            .map(|row| {
                let row = row?;
                let json: String = row.get(2)?;
                Ok(PendingQuestion {
                    id: row.get(0)?,
                    member: row.get(1)?,
                    questions: serde_json::from_str(&json).map_err(|e| stoolap::Error::internal(format!("Invalid question record: {e}")))?,
                })
            })
            .collect()
    }

    pub(crate) fn pending_question_id(&self, member: &str) -> stoolap::Result<Option<i64>> {
        let mut rows = self.db.query("SELECT id FROM pending_questions WHERE member = $1", (member,))?;
        if rows.advance() { Ok(Some(super::int(rows.current_row(), 0))) } else { rows.error().map_or(Ok(None), Err) }
    }

    pub(crate) fn pending_question(&self, id: i64) -> stoolap::Result<Option<PendingQuestion>> {
        let mut rows = self.db.query("SELECT member, questions FROM pending_questions WHERE id = $1", (id,))?;
        let Some(row) = rows.next().transpose()? else { return Ok(None) };
        let json: String = row.get(1)?;
        let questions = serde_json::from_str(&json).map_err(|e| stoolap::Error::internal(format!("Invalid question record: {e}")))?;
        Ok(Some(PendingQuestion { id, member: row.get(0)?, questions }))
    }

    pub(crate) fn post_question(&self, id: i64, member: &str, questions: &[Question], body: &str) -> stoolap::Result<()> {
        let json = serde_json::to_string(questions).map_err(|e| stoolap::Error::internal(format!("Cannot save question: {e}")))?;
        let mut tx = self.db.begin()?;
        tx.execute("INSERT INTO pending_questions (id, member, questions) VALUES ($1, $2, $3)", (id, member, json.as_str()))?;
        tx.execute(INSERT_MESSAGE, (id, member, "ask", body, None::<&str>, None::<i64>, None::<&str>, Some(OPEN), None::<&str>))?;
        tx.commit()
    }

    #[cfg(test)]
    pub(crate) fn settle_question(&self, card: i64, id: i64, person: &str, body: &str, about: &About) -> stoolap::Result<bool> {
        self.settle_question_inner(card, id, person, body, about, false)
    }

    /// Settle the card and track its answer wake in the same transaction.
    pub(crate) fn settle_tracked_question(&self, card: i64, id: i64, person: &str, body: &str, about: &About) -> stoolap::Result<bool> {
        self.settle_question_inner(card, id, person, body, about, true)
    }

    fn settle_question_inner(&self, card: i64, id: i64, person: &str, body: &str, about: &About, track: bool) -> stoolap::Result<bool> {
        let mut tx = self.db.begin()?;
        if tx.execute("DELETE FROM pending_questions WHERE id = $1", (card,))? == 0 {
            return Ok(false);
        }
        let About { actor, task, sha, step, whom, .. } = about;
        tx.execute(INSERT_MESSAGE, (id, person, "ask", body, actor.as_deref(), *task, sha.as_deref(), step.as_deref(), whom.as_deref()))?;
        if track && step.as_deref() == Some(ANSWER) {
            tx.execute("INSERT INTO ask_delivery (answer_id) VALUES ($1)", (id,))?;
        }
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::init_schema;

    fn example() -> Vec<Question> {
        serde_json::from_str(
            r#"[{"header":"Format","question":"How should we store the values?","multi":true,"options":[
              {"label":"Plain text","description":"Use a text file."},{"label":"SQL","description":"Use a database."}]}]"#,
        )
        .unwrap()
    }

    #[test]
    fn validate_and_format_the_persons_answer() {
        let questions = example();
        validate(&questions).unwrap();
        let card = PendingQuestion { id: 2, member: "ann".into(), questions };
        let a = Answer { selected: vec![1, 0], other: "  keep this\nand this  ".into() };
        assert_eq!(answer_text(&card, &[a]).unwrap(), "The user answered question #2.\nFormat:\n- Plain text\n- SQL\n- Other:\n  keep this\nand this  ");
        assert!(answer_text(&card, &[]).is_err());
        assert!(answer_text(&card, &[Answer { selected: vec![1, 1], ..Answer::default() }]).is_err());
    }

    #[test]
    fn save_question_and_answer_with_group_history() {
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let db = stoolap::Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap();
        s.post_question(7, "ann", &example(), "Question #7 sent.").unwrap();
        assert!(s.post_question(8, "ann", &example(), "Duplicate").is_err());
        assert_eq!(s.pending_question_id("ann").unwrap(), Some(7));
        s.rename_member("ann", "rob", false).unwrap();
        drop(s);
        db.close().unwrap();

        let db = stoolap::Database::open(&dsn).unwrap();
        let s = Session::new(db).unwrap();
        assert_eq!(s.pending_questions().unwrap(), [PendingQuestion { id: 7, member: "rob".into(), questions: example() }]);
        let about = About { whom: Some("rob".into()), step: Some(ANSWER.into()), ..About::default() };
        assert!(s.settle_question(7, 7, "person", "Colliding message", &about).is_err());
        assert_eq!(s.pending_question_id("rob").unwrap(), Some(7));
        assert!(s.settle_question(7, 8, "person", "The user answered question #7.", &about).unwrap());
        assert!(!s.settle_question(7, 9, "person", "Duplicate", &about).unwrap());
        assert!(s.pending_questions().unwrap().is_empty());
        let mut posts = Vec::new();
        s.recent(10, &mut posts).unwrap();
        assert_eq!(posts.len(), 2);
        let post = posts.iter().find(|p| p.id == 8).unwrap();
        assert_eq!((post.author.as_str(), post.body.as_str()), ("person", "The user answered question #7."));
        assert_eq!(post.about.whom.as_deref(), Some("rob"));
        assert_eq!(s.unread_question_answers().unwrap(), [("rob".into(), 8, post.body.clone())]);
    }

    #[test]
    fn a_renamed_member_recovers_only_its_unread_answer() {
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let db = stoolap::Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap();
        s.join("ann").unwrap();
        let about = About { whom: Some("ann".into()), step: Some(ANSWER.into()), ..About::default() };
        for id in [1, 3] {
            s.post_question(id, "ann", &example(), "Question sent.").unwrap();
            assert!(s.settle_question(id, id + 1, "person", "The user answered.", &about).unwrap());
        }
        s.set_seen("ann", 2).unwrap();
        s.rename_member("ann", "rob", false).unwrap();
        drop(s);
        db.close().unwrap();

        let db = stoolap::Database::open(&dsn).unwrap();
        let s = Session::new(db).unwrap();
        assert_eq!(s.unread_question_answers().unwrap(), [("rob".into(), 4, "The user answered.".into())]);
        s.rename_member("rob", "ann", true).unwrap();
        assert_eq!(s.unread_question_answers().unwrap(), [("ann".into(), 4, "The user answered.".into())]);
        s.set_seen("ann", 4).unwrap();
        assert!(s.unread_question_answers().unwrap().is_empty());
    }

    fn settle(s: &Session, card: i64, track: bool) {
        s.post_question(card, "ann", &example(), "Question sent.").unwrap();
        let about = About { whom: Some("ann".into()), step: Some(ANSWER.into()), ..About::default() };
        assert!(s.settle_question_inner(card, card + 1, "person", "The user answered.", &about, track).unwrap());
    }

    #[test]
    fn delivery_migration_only_imports_unread_answers_once() {
        let db = stoolap::Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        s.join("ann").unwrap();
        settle(&s, 1, false);
        settle(&s, 3, false);
        s.set_seen("ann", 2).unwrap();
        s.init_question_deliveries().unwrap();
        let deliveries = s.question_deliveries().unwrap();
        assert_eq!(deliveries.len(), 1);
        assert_eq!((deliveries[0].id, deliveries[0].writing), (4, false));
        s.cancel_question_deliveries("ann").unwrap();
        s.init_question_deliveries().unwrap();
        assert!(s.question_deliveries().unwrap().is_empty());
    }

    #[test]
    fn answer_delivery_survives_read_rename_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let db = stoolap::Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap();
        s.init_question_deliveries().unwrap();
        s.join("ann").unwrap();
        settle(&s, 1, true);
        settle(&s, 3, true);
        assert!(!s.question_write_begin(&[2, 99]).unwrap());
        assert!(s.question_write_begin(&[2]).unwrap());
        assert!(!s.question_write_begin(&[2]).unwrap());
        s.set_seen("ann", 4).unwrap();
        s.rename_member("ann", "rob", false).unwrap();
        drop(s);
        db.close().unwrap();

        let db = stoolap::Database::open(&dsn).unwrap();
        let s = Session::new(db.clone()).unwrap();
        let deliveries = s.question_deliveries().unwrap();
        assert_eq!(deliveries.iter().map(|d| (d.id, d.member.as_str(), d.writing)).collect::<Vec<_>>(), [(2, "rob", true), (4, "rob", false)]);
        assert!(s.question_write_uncertain(2, 4, "Colliding notice").is_err());
        assert_eq!(s.question_deliveries().unwrap(), deliveries);
        assert!(s.question_write_uncertain(2, 5, "Delivery is uncertain.").unwrap());
        assert!(!s.question_write_uncertain(2, 6, "Duplicate notice").unwrap());
        assert!(s.question_write_begin(&[4]).unwrap());
        s.question_write_done(&[4]).unwrap();
        drop(s);
        db.close().unwrap();

        let s = Session::new(stoolap::Database::open(&dsn).unwrap()).unwrap();
        assert!(s.question_deliveries().unwrap().is_empty());
        let mut posts = Vec::new();
        s.recent(20, &mut posts).unwrap();
        assert_eq!(posts.iter().filter(|p| p.about.step.as_deref() == Some(UNCERTAIN)).count(), 1);
        assert_eq!(posts.iter().filter(|p| p.about.step.as_deref() == Some(ANSWER)).count(), 2);
    }

    #[test]
    fn native_wake_adds_item_and_finishes_answers_together() {
        let db = stoolap::Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        s.init_question_deliveries().unwrap();
        settle(&s, 1, true);
        let input = serde_json::value::RawValue::from_string(r#"{"type":"message","role":"user","content":[]}"#.into()).unwrap();
        assert!(!s.keep_question_wake("native", &input, &[], &[2, 99], None).unwrap());
        assert_eq!(s.question_deliveries().unwrap().len(), 1);
        assert!(s.keep_question_wake("native", &input, &[], &[2], None).unwrap());
        assert!(!s.keep_question_wake("native", &input, &[], &[2], None).unwrap());
        assert!(s.question_deliveries().unwrap().is_empty());
        let mut items = Vec::new();
        s.items_of("native", &mut items).unwrap();
        assert_eq!(items.iter().map(|i| i.get()).collect::<Vec<_>>(), [input.get()]);
    }
}
