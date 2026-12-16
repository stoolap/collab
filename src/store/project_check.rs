//! The person's one setup offer for this project's check file.

use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum CheckOffer {
    Pending(String),
    Declined(Option<String>),
    Saved,
}

impl Session {
    pub(crate) fn check_offer(&self) -> Result<Option<CheckOffer>> {
        let mut rows = self.db.query("SELECT state, sha FROM project_check_offer WHERE id = 1", ())?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let row = rows.current_row();
        let sha = row.get(1).and_then(Value::as_str).map(str::to_owned);
        match (text(row, 0), sha) {
            ("pending", Some(sha)) => Ok(Some(CheckOffer::Pending(sha))),
            ("declined", sha) => Ok(Some(CheckOffer::Declined(sha))),
            ("saved", _) => Ok(Some(CheckOffer::Saved)),
            _ => Err(stoolap::Error::internal("Invalid project check offer")),
        }
    }

    pub(crate) fn answer_check_offer(&self, saved: bool, sha: Option<&str>) -> Result<()> {
        let state = if saved { "saved" } else { "declined" };
        self.db
            .execute("INSERT INTO project_check_offer (id, state, sha) VALUES (1, $1, $2) ON CONFLICT (id) DO UPDATE SET state = $1, sha = $2", (state, sha))?;
        Ok(())
    }
}
