//! Cross-group posts that wait for the user's answer or have begun a send.

use super::*;

const FIELDS: &str = "id, member, target, project, group_key, body, sending, CAST(at AS TEXT)";

#[derive(Debug)]
pub(crate) struct OutsidePost {
    pub(crate) id: i64,
    pub(crate) member: String,
    pub(crate) target: String,
    pub(crate) project: String,
    pub(crate) group_key: String,
    pub(crate) body: String,
    pub(crate) sending: bool,
    pub(crate) at: String,
}

impl Session {
    /// None: the same post still has a record. Use the writer session.
    pub(crate) fn keep_outside_post(&self, member: &str, target: &str, project: &str, group_key: &str, body: &str) -> Result<Option<OutsidePost>> {
        self.atomic(|| {
            let mut matches = self.db.query("SELECT id FROM outside_posts WHERE member = $1 AND target = $2 AND body = $3", (member, target, body))?;
            if matches.advance() {
                return Ok(None);
            }
            if let Some(error) = matches.error() {
                return Err(error);
            }
            let reason = "Send this message to the group of another project.";
            let id = self.ask_shown(member, "post", &crate::runtime::hub::cut(&crate::text::secrets::mask(project), 200), "post", reason)?;
            self.db.execute(
                "INSERT INTO outside_posts (id, member, target, project, group_key, body) VALUES ($1, $2, $3, $4, $5, $6)",
                (id, member, target, project, group_key, body),
            )?;
            self.outside_post(id)
        })
    }

    pub(crate) fn outside_post(&self, id: i64) -> Result<Option<OutsidePost>> {
        let mut rows = self.db.query(&format!("SELECT {FIELDS} FROM outside_posts WHERE id = $1"), (id,))?;
        if rows.advance() { Ok(Some(outside(rows.current_row()))) } else { rows.error().map_or(Ok(None), Err) }
    }

    pub(crate) fn outside_posts(&self) -> Result<Vec<OutsidePost>> {
        let mut rows = self.db.query(&format!("SELECT {FIELDS} FROM outside_posts ORDER BY id"), ())?;
        let mut posts = Vec::new();
        while rows.advance() {
            posts.push(outside(rows.current_row()));
        }
        rows.error().map_or(Ok(posts), Err)
    }

    /// Take the waiting record before any I/O. A second answer cannot take it.
    pub(crate) fn take_outside_post(&self, id: i64) -> Result<bool> {
        self.atomic(|| {
            if self.db.execute("UPDATE outside_posts SET sending = TRUE WHERE id = $1 AND sending = FALSE", (id,))? == 0 {
                return Ok(false);
            }
            self.ask_settled(id, "allowed")?;
            Ok(true)
        })
    }

    pub(crate) fn deny_outside_post(&self, id: i64, notice: Option<(i64, &str, &About)>) -> Result<bool> {
        self.atomic(|| {
            if !self.remove_waiting_outside_post(id, "denied")? {
                return Ok(false);
            }
            if let Some((message, body, about)) = notice {
                self.post(message, SYSTEM, SENT, body, about)?;
            }
            Ok(true)
        })
    }

    pub(crate) fn withdraw_outside_post(&self, id: i64) -> Result<bool> {
        self.atomic(|| self.remove_waiting_outside_post(id, "withdrawn"))
    }

    fn remove_waiting_outside_post(&self, id: i64, outcome: &str) -> Result<bool> {
        if self.db.execute("DELETE FROM outside_posts WHERE id = $1 AND sending = FALSE", (id,))? == 0 {
            return Ok(false);
        }
        self.ask_settled(id, outcome)?;
        Ok(true)
    }

    pub(crate) fn finish_outside_post(&self, id: i64, message: i64, body: Option<&str>, about: &About) -> Result<bool> {
        self.atomic(|| {
            if self.db.execute("DELETE FROM outside_posts WHERE id = $1 AND sending = TRUE", (id,))? == 0 {
                return Ok(false);
            }
            if let Some(body) = body {
                self.post(message, SYSTEM, SENT, body, about)?;
            }
            Ok(true)
        })
    }
}

fn outside(row: &Row) -> OutsidePost {
    OutsidePost {
        id: int(row, 0),
        member: text(row, 1).into(),
        target: text(row, 2).into(),
        project: text(row, 3).into(),
        group_key: text(row, 4).into(),
        body: text(row, 5).into(),
        sending: matches!(row.get(6), Some(Value::Boolean(true))),
        at: text(row, 7).into(),
    }
}
