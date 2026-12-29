//! The first message of a Claude conversation that takes the current tools.

use super::*;

pub(crate) struct ToolMove {
    pub old_session: String,
    pub old_prompt: Option<String>,
    pub cwd: String,
    pub session: String,
    pub message: String,
    pub body: String,
    pub writing: bool,
}

impl Session {
    pub(crate) fn tool_move_blocked(&self, member: &str) -> Result<bool> {
        Ok(self.pending_question_id(member)?.is_some() || self.db.query_opt::<i64, _>(task_context::HAVE_WORK, (member,))?.is_some())
    }

    pub(crate) fn stage_tool_move(&self, member: &str, m: &ToolMove) -> Result<bool> {
        if self.tool_move_blocked(member)? || self.saved_session(member)?.is_none_or(|(id, _)| id != m.old_session) {
            return Ok(false);
        }
        Ok(self.db.execute(
            "INSERT INTO tool_moves (member, old_session, old_prompt, cwd, session, message, body, writing) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, FALSE) ON CONFLICT (member) DO NOTHING",
            (member, m.old_session.as_str(), m.old_prompt.as_deref(), m.cwd.as_str(), m.session.as_str(), m.message.as_str(), m.body.as_str()),
        )? == 1)
    }

    pub(crate) fn pending_tool_move(&self, member: &str) -> Result<Option<ToolMove>> {
        let mut rows = self.db.query("SELECT old_session, old_prompt, cwd, session, message, body, writing FROM tool_moves WHERE member = $1", (member,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some(ToolMove {
            old_session: text(r, 0).to_owned(),
            old_prompt: r.get(1).and_then(Value::as_str).map(str::to_owned),
            cwd: text(r, 2).to_owned(),
            session: text(r, 3).to_owned(),
            message: text(r, 4).to_owned(),
            body: text(r, 5).to_owned(),
            writing: r.get(6).and_then(Value::as_boolean) == Some(true),
        }))
    }

    pub(crate) fn writing_tool_move(&self, member: &str, message: &str) -> Result<bool> {
        if self.tool_move_blocked(member)? {
            return Ok(false);
        }
        Ok(self.db.execute("UPDATE tool_moves SET writing = TRUE WHERE member = $1 AND message = $2 AND writing = FALSE", (member, message))? == 1)
    }

    pub(crate) fn finish_tool_move(&self, member: &str, m: &ToolMove, delivered: bool) -> Result<bool> {
        self.db.execute("BEGIN", ())?;
        let result = (|| {
            let removed = self.db.execute("DELETE FROM tool_moves WHERE member = $1 AND message = $2", (member, m.message.as_str()))? == 1;
            let moved = removed && delivered && self.saved_session(member)?.is_some_and(|(id, _)| id == m.old_session);
            if moved {
                self.keep_session(member, &m.session, None, Some(&m.cwd))?;
            }
            self.db.execute("COMMIT", ()).map(|_| moved)
        })();
        if result.is_err() {
            let _ = self.db.execute("ROLLBACK", ());
        }
        result
    }
}
