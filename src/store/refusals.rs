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

//! The refusals of collab's rules in the `refusals` table: the files the
//! provider paths left (`rules::refusals`) moved in, a file a row. The
//! `query` tool reads them.

use std::path::Path;

use super::*;

/// The directory in collab's data that holds the refusals not yet moved.
pub(crate) const DIR: &str = "refusals";

/// One refusal, as its file holds it: `at` in Unix milliseconds.
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
pub(crate) struct Refusal {
    pub at: i64,
    pub member: String,
    pub provider: String,
    pub tool: String,
    pub rule: String,
    pub reason: String,
    pub sample: Option<String>,
}

/// How long a refusal is kept.
const KEEP_DAYS: i64 = 90;

impl Session {
    /// Move the refusals kept under collab's data `data` into the table,
    /// and drop the rows older than `KEEP_DAYS`, a new one or none. A file whose row is in
    /// already is only deleted; one that cannot be read is logged and
    /// deleted. A database error leaves the files for the next time.
    pub(crate) fn take_refusals(&self, data: &Path) {
        self.move_refusals(data);
        if let Err(e) = self.db.execute("DELETE FROM refusals WHERE at < $1", (chrono::Utc::now() - chrono::Duration::days(KEEP_DAYS),)) {
            crate::log!("collab: old refusals not dropped: {e}");
        }
    }

    fn move_refusals(&self, data: &Path) {
        let Ok(dir) = std::fs::read_dir(data.join(DIR)) else { return };
        for path in dir.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")) {
            let file = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
            let refusal = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice::<Refusal>(&b).map_err(|e| e.to_string()));
            match refusal {
                Ok(r) => match self.refusal_add(&r, &file) {
                    Ok(()) | Err(stoolap::Error::UniqueConstraint { .. }) => {}
                    Err(e) => {
                        crate::log!("collab: refusals not moved to the database: {e}");
                        return;
                    }
                },
                Err(e) => crate::log!("collab: refusal file {file} skipped: {e}"),
            }
            let _ = std::fs::remove_file(&path);
        }
    }

    fn refusal_add(&self, r: &Refusal, file: &str) -> Result<()> {
        let at = chrono::DateTime::from_timestamp_millis(r.at).unwrap_or_default();
        self.db.execute(
            "INSERT INTO refusals (at, member, provider, tool, rule, reason, sample, file) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            (at, &r.member, &r.provider, &r.tool, &r.rule, &r.reason, &r.sample, file),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Session {
        let db = Database::open("memory://").unwrap();
        schema::init_schema(&db).unwrap();
        Session::new(db).unwrap()
    }

    fn rows(s: &Session) -> String {
        let mut out = String::new();
        s.query("SELECT member, provider, tool, rule, sample FROM refusals ORDER BY id", 10_000, &mut out).unwrap();
        out
    }

    #[test]
    fn kept_refusals_move_once_and_a_broken_file_is_skipped() {
        let data = tempfile::tempdir().unwrap();
        let s = store();
        crate::rules::refusals::record(data.path(), "bob", "claude", "Bash", &serde_json::json!({"command": "sed -i x f"}), "in-place", "no");
        let dir = data.path().join(DIR);
        // a copy of a file moved before collab could delete it, a half-written one
        let first = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        let copy = std::fs::read(&first).unwrap();
        let mut earlier: Refusal = serde_json::from_slice(&copy).unwrap();
        earlier.sample = Some("the old prefix…".into());
        s.refusal_add(&earlier, "old-format.json").unwrap();
        std::fs::write(dir.join("broken.json"), "{\"at\":").unwrap();
        s.take_refusals(data.path());
        assert_eq!(
            rows(&s),
            "member | provider | tool | rule | sample\nbob | claude | Bash | in-place | the old prefix…\nbob | claude | Bash | in-place | sed -i x f"
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::write(&first, copy).unwrap();
        s.take_refusals(data.path());
        assert_eq!(rows(&s).lines().count(), 3, "{}", rows(&s));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn no_secret_of_a_patch_or_an_escaped_value_reaches_the_file_or_the_query() {
        let data = tempfile::tempdir().unwrap();
        let s = store();
        let patch = "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-x\n+API_TOKEN = \"fakevalue\"\n*** End Patch\n";
        let record = |tool, input| crate::rules::refusals::record(data.path(), "ann", "openai", tool, &input, "protected-edit", "no");
        record("apply_patch", serde_json::json!({ "patch": patch }));
        record("shell", serde_json::json!({"command": r#"PASSWORD="fake\"tailvalue" sed -i x f"#}));
        record("shell", serde_json::json!({"command": r"PASSWORD=fake\ tailvalue sed -i x f"}));
        for file in std::fs::read_dir(data.path().join(DIR)).unwrap() {
            let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
            assert!(!text.contains("fakevalue") && !text.contains("tailvalue"), "{text}");
        }
        s.take_refusals(data.path());
        let rows = rows(&s);
        assert!(!rows.contains("fakevalue") && !rows.contains("tailvalue"), "{rows}");
        assert!(rows.contains("apply_patch | protected-edit | patch: src/a.rs"), "{rows}");
    }

    #[test]
    fn a_refusal_older_than_the_keep_is_dropped() {
        let data = tempfile::tempdir().unwrap();
        let s = store();
        let old = Refusal {
            at: (chrono::Utc::now() - chrono::Duration::days(KEEP_DAYS + 1)).timestamp_millis(),
            member: "bob".into(),
            provider: "openai".into(),
            tool: "shell".into(),
            rule: "redirect".into(),
            reason: "no".into(),
            sample: None,
        };
        s.refusal_add(&old, "old.json").unwrap();
        crate::rules::refusals::record(data.path(), "ann", "openai", "shell", &serde_json::json!({"command": "echo > a"}), "redirect", "no");
        s.take_refusals(data.path());
        assert_eq!(rows(&s), "member | provider | tool | rule | sample\nann | openai | shell | redirect | echo > a");
        // with no refusals directory, and with an empty one, nothing new
        for made in [false, true] {
            let data = tempfile::tempdir().unwrap();
            if made {
                std::fs::create_dir(data.path().join(DIR)).unwrap();
            }
            s.refusal_add(&old, &format!("old-{made}.json")).unwrap();
            s.take_refusals(data.path());
            assert_eq!(rows(&s).lines().count(), 2, "{}", rows(&s));
        }
    }
}
