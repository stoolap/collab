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

//! The approval requests collab showed the person: one row per card, as it
//! opened, and the person's answer once it came. The `query` tool reads them.

use super::*;

impl Session {
    /// A card shown to the person: its new row's id.
    pub(crate) fn ask_shown(&self, member: &str, tool: &str, input: &str, source: &str, reason: &str) -> Result<i64> {
        let mut rows = self
            .db
            .query("INSERT INTO asks (member, tool, input, source, reason) VALUES ($1, $2, $3, $4, $5) RETURNING id", (member, tool, input, source, reason))?;
        if rows.advance() { Ok(int(rows.current_row(), 0)) } else { rows.error().map_or(Ok(0), Err) }
    }

    /// The answer of row `id`: allowed, always, denied or withdrawn.
    pub(crate) fn ask_settled(&self, id: i64, outcome: &str) -> Result<()> {
        self.db.execute("UPDATE asks SET outcome = $1, answered_at = NOW() WHERE id = $2 AND outcome IS NULL", (outcome, id))?;
        Ok(())
    }

    pub(crate) fn browser_origins(&self) -> Result<Vec<String>> {
        let mut rows = self.db.query("SELECT origin FROM browser_origins ORDER BY origin", ())?;
        let mut origins = Vec::new();
        while rows.advance() {
            origins.push(text(rows.current_row(), 0).to_owned());
        }
        rows.error().map_or(Ok(origins), Err)
    }

    pub(crate) fn save_browser_origin(&self, origin: &str) -> Result<()> {
        self.db.execute("INSERT INTO browser_origins (origin) VALUES ($1) ON CONFLICT (origin) DO NOTHING", (origin,))?;
        Ok(())
    }

    pub(crate) fn has_browser_origin(&self, origin: &str) -> Result<bool> {
        let mut rows = self.db.query("SELECT origin FROM browser_origins WHERE origin = $1", (origin,))?;
        if rows.advance() { Ok(true) } else { rows.error().map_or(Ok(false), Err) }
    }

    pub(crate) fn revoke_browser_origin(&self, origin: &str) -> Result<bool> {
        Ok(self.db.execute("DELETE FROM browser_origins WHERE origin = $1", (origin,))? != 0)
    }
}
