use super::*;

pub(crate) const MEMBER_LIMIT: i64 = 5;
pub(crate) const MEMBER_QUESTIONS: &str = "SELECT question, at, preview, COUNT(*) OVER () FROM open_questions \
    WHERE asker = $1 AND person = $2 AND closed_by = 0 ORDER BY question LIMIT $3";

pub(crate) enum QuestionChange<'a> {
    Ask { person: &'a str, preview: &'a str },
    Reply { question: i64, by_user: bool },
}

pub(crate) struct OpenQuestion {
    pub asker: String,
    pub at: At,
}

impl Session {
    pub(crate) fn post_with_question(&self, id: i64, author: &str, kind: &str, body: &str, about: &About, change: QuestionChange<'_>) -> Result<bool> {
        self.atomic(|| {
            self.post(id, author, kind, body, about)?;
            let changed = match change {
                QuestionChange::Ask { person, preview } => {
                    let preview = match preview.char_indices().nth(100) {
                        Some((end, _)) => std::borrow::Cow::Owned(format!("{}…", &preview[..end])),
                        None => std::borrow::Cow::Borrowed(preview),
                    };
                    self.db.execute(
                        "INSERT INTO open_questions (question, asker, person, preview, at) SELECT id, author, $2, $3, at FROM messages WHERE id = $1",
                        (id, person, preview.as_ref()),
                    )?
                }
                QuestionChange::Reply { question, by_user } => {
                    let sql = if by_user {
                        "UPDATE open_questions SET closed_by = $1 WHERE question = $2 AND person = $3 AND closed_by = 0"
                    } else {
                        "UPDATE open_questions SET closed_by = $1 WHERE question = $2 AND asker = $3 AND closed_by = 0"
                    };
                    self.db.execute(sql, (id, question, author))?
                }
            };
            Ok(changed > 0)
        })
    }

    pub(crate) fn unpost_question_reply(&self, id: i64, person: &str, reply_target: impl Fn(&str) -> Option<i64>) -> Result<bool> {
        let mut tx = self.db.begin()?;
        self.delete_msg.execute_in(&mut tx, (id, person))?;
        let question = tx
            .query("SELECT question, asker FROM open_questions WHERE closed_by = $1 AND person = $2", (id, person))?
            .next()
            .map(|row| {
                let row = row?;
                Ok::<_, stoolap::Error>((row.get::<i64>(0)?, row.get::<String>(1)?))
            })
            .transpose()?;
        let mut reopened = false;
        if let Some((question, asker)) = question {
            let mut first = 0i64;
            for row in tx.query(
                "SELECT id, body FROM messages WHERE id > $1 AND ((author = $2 AND kind <> 'shell') OR (author = $3 AND kind = 'answer')) ORDER BY id",
                (id, person, asker.as_str()),
            )? {
                let row = row?;
                if reply_target(&row.get::<String>(1)?) == Some(question) {
                    first = row.get(0)?;
                    break;
                }
            }
            tx.execute("UPDATE open_questions SET closed_by = $1 WHERE question = $2", (first, question))?;
            reopened = first == 0;
        }
        tx.commit()?;
        Ok(reopened)
    }

    pub(crate) fn person_open_questions(&self, person: &str) -> Result<HashMap<i64, OpenQuestion>> {
        self.db
            .query("SELECT question, asker, at FROM open_questions WHERE person = $1 AND closed_by = 0", (person,))?
            .map(|row| {
                let row = row?;
                let at = row.get::<Value>(2)?.as_timestamp().ok_or_else(|| stoolap::Error::internal("open question has no timestamp"))?;
                Ok((row.get(0)?, OpenQuestion { asker: row.get(1)?, at }))
            })
            .collect()
    }

    pub(crate) fn member_open_questions(&self, asker: &str, person: &str, out: &mut String) -> Result<()> {
        let mut rows = self.db.query(MEMBER_QUESTIONS, (asker, person, MEMBER_LIMIT))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(()), Err);
        }
        out.push_str("\nYour open questions:\n");
        let total = int(rows.current_row(), 3);
        let now = chrono::Utc::now();
        loop {
            let row = rows.current_row();
            let minutes = row.get(1).and_then(Value::as_timestamp).map_or(0, |at| (now - at).num_minutes().max(0));
            let id = int(row, 0);
            let preview = text(row, 2);
            match minutes {
                0 => writeln!(out, "#{id} · just now · {preview}"),
                1..60 => writeln!(out, "#{id} · {minutes}m ago · {preview}"),
                60..1440 => writeln!(out, "#{id} · {}h ago · {preview}", minutes / 60),
                _ => writeln!(out, "#{id} · {}d ago · {preview}", minutes / 1440),
            }
            .ok();
            if !rows.advance() {
                break;
            }
        }
        if total > MEMBER_LIMIT {
            let _ = writeln!(out, "{} more", total - MEMBER_LIMIT);
        }
        out.push_str("To close one that has an answer, post kind answer with reply_to set to its id.\n");
        rows.error().map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_questions_reject_the_message_if_its_projection_cannot_be_written() {
        let db = Database::open("memory://").unwrap();
        init_schema(&db).unwrap();
        db.execute("INSERT INTO open_questions (question, asker, person, preview, at) VALUES (1, 'ann', 'robin', '', NOW())", ()).unwrap();
        let session = Session::new(db).unwrap();
        let change = QuestionChange::Ask { person: "robin", preview: "Ready?" };
        assert!(session.post_with_question(1, "ann", "question", "@robin Ready?", &About::default(), change).is_err());
        assert!(session.wait_question(1).unwrap().is_none());
    }
}
