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

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use stoolap::Database;

use crate::platform::paths::{OLD_PICKS, OPENAI_FIT, PICKS, whole};

pub(super) mod backup;

use backup::{BackupRecord, backup_openai_rename, sync_dir};

pub(crate) const OLD_MODEL: &str = "native/";
const OLD_SESSION: &str = "native-";
const OLD_FIT: &str = "native-fit";
const PENDING: &str = "openai-rename-pending";
const TABLES: [(&str, &str, &[&str]); 4] = [
    ("native_items", "openai_items", &["native_items_session"]),
    ("native_prompts", "openai_prompts", &["native_prompts_session"]),
    ("native_requests", "openai_requests", &["native_requests_name", "native_requests_session"]),
    ("native_web", "openai_web", &["native_web_sign_in"]),
];

pub(crate) fn is_openai_session(session: &str) -> bool {
    session.starts_with(crate::harness::openai::member::SESSION) || session.starts_with(OLD_SESSION)
}

/// Call with the database lock and before any serving session is prepared.
/// DDL is durable one statement at a time. The catalog tells a restart what
/// is left; init_schema recreates indexes after an interrupted DROP.
pub(crate) fn init(db: &Database, data: &Path) -> io::Result<()> {
    init_with(db, data, || Ok(()))
}

fn init_with(db: &Database, data: &Path, after_drop: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let pending = data.join(PENDING);
    let resumed = pending_backup(data)?;
    let mut tables = Vec::new();
    let mut indexes = Vec::new();
    for (old, new, names) in TABLES {
        let has_new = db.table_exists(new).map_err(io::Error::other)?;
        let has_old = db.table_exists(old).map_err(io::Error::other)?;
        if has_old {
            if has_new {
                let rows = db.query_one::<i64, _>(&format!("SELECT COUNT(*) FROM {old}"), ()).map_err(io::Error::other)?;
                if rows != 0 {
                    return Err(io::Error::other(format!(
                        "Cannot rename {old}: {new} exists and {old} has {rows} rows. Keep both tables. Examine the two histories in a copy before you restart Collab."
                    )));
                }
            }
            tables.push((old, new, has_new));
        }
        let table = if has_new {
            new
        } else if has_old {
            old
        } else {
            continue;
        };
        for row in db.query(&format!("SHOW INDEXES FROM {table}"), ()).map_err(io::Error::other)? {
            let name = row.and_then(|r| r.get::<String>(1)).map_err(io::Error::other)?;
            if names.contains(&name.as_str()) {
                indexes.push((new, name));
            }
        }
    }
    let settings = Settings::read(data)?;
    let changed = !tables.is_empty() || !indexes.is_empty() || settings.changed();
    let backup = if changed && resumed.is_none() {
        let path = backup_openai_rename(db, data, &[PICKS, OLD_PICKS, OLD_FIT, OPENAI_FIT])
            .map_err(|e| io::Error::other(format!("Cannot back up the OpenAI data. No migration ran: {e}")))?;
        let mut record = tempfile::NamedTempFile::new_in(data)?;
        serde_json::to_writer(&mut record, &BackupRecord::read(&path)?)?;
        record.as_file().sync_all()?;
        record.persist_noclobber(&pending)?;
        sync_dir(data)?;
        Some(path)
    } else {
        resumed
    };
    let apply = || -> io::Result<()> {
        for (old, new, has_new) in tables {
            let sql = if has_new { format!("DROP TABLE {old}") } else { format!("ALTER TABLE {old} RENAME TO {new}") };
            db.execute(&sql, ()).map_err(io::Error::other)?;
        }
        for (table, name) in indexes {
            db.execute(&format!("DROP INDEX {name} ON {table}"), ()).map_err(io::Error::other)?;
            after_drop()?;
        }
        super::init_schema(db).map_err(io::Error::other)?;
        settings.apply(data)?;
        if backup.is_some() {
            // Commit the settings directory entries before clearing the record.
            sync_dir(data)?;
            fs::remove_file(&pending)?;
            sync_dir(data)?;
        }
        Ok(())
    };
    if let Err(e) = apply() {
        return Err(match backup {
            Some(path) => io::Error::other(format!(
                "Cannot finish the OpenAI rename: {e}. Backup: {}. Retry the start first. To recover from the backup, keep the current data and run PRAGMA RESTORE on a copy of the backup. Stoolap 0.5.2 can reuse deleted automatic IDs after restore (stoolap#1418).",
                path.display()
            )),
            None => e,
        });
    }
    if let Some(path) = backup {
        crate::log!("OpenAI data rename complete. Backup: {}", path.display());
    }
    Ok(())
}

fn pending_backup(data: &Path) -> io::Result<Option<PathBuf>> {
    let record = data.join(PENDING);
    let invalid = |e: io::Error| {
        io::Error::other(format!(
            "Cannot resume the OpenAI rename: {}: {e}. Keep the database and this record. Put the original complete backup back before you restart Collab.",
            record.display()
        ))
    };
    let text = match fs::read_to_string(&record) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(invalid(e)),
    };
    let backup: BackupRecord = serde_json::from_str(&text).map_err(|_| invalid(io::Error::other("invalid backup record")))?;
    backup.check(data).map(Some).map_err(invalid)
}

struct Settings {
    models: Option<String>,
    remove_picks: bool,
    move_fit: bool,
}

impl Settings {
    fn read(data: &Path) -> io::Result<Self> {
        let read = |file: &str| match fs::read_to_string(data.join(file)) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        };
        let current = read(PICKS)?;
        let old = read(OLD_PICKS)?;
        let remove_picks = old.is_some();
        let legacy_format = current.is_none() && remove_picks;
        let models = current.or(old).and_then(|text| {
            let model = |line: &str| line.split_whitespace().nth(1).is_some_and(|m| m.starts_with(OLD_MODEL));
            if !legacy_format && !text.lines().any(model) {
                return None;
            }
            Some(
                text.lines()
                    .map(|line| {
                        let mut words = line.split_whitespace();
                        if let (Some(name), Some(model)) = (words.next(), words.next()) {
                            let effort = words.next().unwrap_or("-");
                            if legacy_format {
                                return format!("{name} {} {effort}\n", crate::harness::of_old_picks(model));
                            } else if model.starts_with(OLD_MODEL) {
                                return format!("{name} {} {effort}\n", crate::harness::openai_of(model));
                            }
                        }
                        format!("{line}\n")
                    })
                    .collect(),
            )
        });
        let move_fit = data.join(OLD_FIT).try_exists()?;
        if move_fit && data.join(OPENAI_FIT).try_exists()? {
            return Err(io::Error::other(format!("Both {OLD_FIT} and {OPENAI_FIT} exist. Keep both files and reconcile them before you restart Collab.")));
        }
        Ok(Self { models, remove_picks, move_fit })
    }

    fn changed(&self) -> bool {
        self.models.is_some() || self.remove_picks || self.move_fit
    }

    fn apply(self, data: &Path) -> io::Result<()> {
        if let Some(models) = self.models {
            whole(&data.join(PICKS), &models)?;
            sync_file(&data.join(PICKS))?;
        }
        if self.remove_picks {
            // A restart can see both files after the whole-file write.
            // Make the replacement durable before removing the old one.
            sync_file(&data.join(PICKS))?;
            backup::sync_dir(data)?;
            fs::remove_file(data.join(OLD_PICKS))?;
        }
        if self.move_fit {
            fs::rename(data.join(OLD_FIT), data.join(OPENAI_FIT))?;
        }
        Ok(())
    }
}

/// Puts `path`'s bytes on the disk. Windows flushes a file only through
/// a handle that may write it; elsewhere a read-only file flushes too.
fn sync_file(path: &Path) -> io::Result<()> {
    let mut open = fs::OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    open.write(true);
    open.open(path)?.sync_all()
}

#[cfg(test)]
pub(crate) fn old_schema(db: &Database) {
    for sql in super::SCHEMA {
        let mut sql = (*sql).to_owned();
        for (old, new, _) in TABLES {
            sql = sql.replace(new, old);
        }
        db.execute(&sql, ()).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::backup::BACKUP;
    use super::*;

    fn open(data: &Path) -> Database {
        Database::open(&format!("file://{}?sync=full&checkpoint_interval=3600", data.join("db").display())).unwrap()
    }

    #[test]
    fn interrupt_after_index_drop() {
        let Some(path) = std::env::var_os("COLLAB_TEST_RENAME_INTERRUPT") else { return };
        let data = Path::new(&path);
        let db = open(data);
        init_with(&db, data, || {
            // No Database destructor or checkpoint runs on this exit.
            std::process::exit(79)
        })
        .unwrap();
        panic!("the fixture did not reach DROP INDEX");
    }

    #[test]
    fn restart_after_index_drop_keeps_rows_and_rebuilds_indexes() {
        let data = tempfile::tempdir().unwrap();
        let db = open(data.path());
        old_schema(&db);
        db.execute("INSERT INTO native_items (session, item) VALUES ('native-1', 'one')", ()).unwrap();
        db.execute("INSERT INTO native_prompts (session, instructions) VALUES ('native-1', 'keep me')", ()).unwrap();
        db.execute("INSERT INTO native_web (sign_in, state, session) VALUES ('fake', 'ok', 'native-1')", ()).unwrap();
        db.execute("INSERT INTO native_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, tries, ms) VALUES ('ann', 'native-1', 1, 0, 'turn', 'gpt-5.4', 123, 100, 5, 0, 1, 4)", ()).unwrap();
        fs::write(data.path().join(OLD_PICKS), "ann native/gpt-5.4 -\ninactive native/gpt-5.4-mini high\nwrapper openai/gpt-5.4 -\n").unwrap();
        fs::write(data.path().join(OLD_FIT), "ann\n").unwrap();
        drop(db);

        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "store::openai_migration::tests::interrupt_after_index_drop"])
            .env("COLLAB_TEST_RENAME_INTERRUPT", data.path())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(79));

        let db = open(data.path());
        let backup = pending_backup(data.path()).unwrap().unwrap();
        assert!(backup.join(OLD_PICKS).is_file());
        assert_eq!(db.query("SHOW INDEXES FROM openai_items", ()).unwrap().count(), 0);
        init(&db, data.path()).unwrap();
        assert!(!data.path().join(PENDING).exists());
        for (old, new, indexes) in TABLES {
            assert!(!db.table_exists(old).unwrap(), "{old}");
            assert_eq!(db.query_one::<i64, _>(&format!("SELECT COUNT(*) FROM {new}"), ()).unwrap(), 1, "{new}");
            let actual: Vec<_> = db
                .query(&format!("SHOW INDEXES FROM {new}"), ())
                .unwrap()
                .map(|r| {
                    let r = r.unwrap();
                    (r.get::<String>(1).unwrap(), r.get::<bool>(4).unwrap())
                })
                .collect();
            assert_eq!(actual.len(), indexes.len());
            for old_name in indexes {
                let name = old_name.replacen("native_", "openai_", 1);
                assert!(actual.contains(&(name, matches!(new, "openai_prompts" | "openai_web"))));
            }
        }
        assert_eq!(db.query_one::<i64, _>("SELECT SUM(input) FROM openai_requests", ()).unwrap(), 123);
        assert_eq!(fs::read_to_string(data.path().join(PICKS)).unwrap(), "ann openai/gpt-5.4 -\ninactive openai/gpt-5.4-mini high\nwrapper codex/gpt-5.4 -\n");
        assert_eq!(fs::read_to_string(data.path().join(OPENAI_FIT)).unwrap(), "ann\n");
        assert!(!data.path().join(OLD_PICKS).exists());
        assert!(!data.path().join(OLD_FIT).exists());
        drop(db);
        let db = open(data.path());
        let files = || {
            fs::read_dir(data.path())
                .unwrap()
                .filter_map(|e| {
                    let path = e.unwrap().path();
                    path.file_name().unwrap().to_str().unwrap().starts_with(BACKUP).then_some(path)
                })
                .collect::<Vec<_>>()
        };
        init_with(&db, data.path(), || panic!("no index should be dropped twice")).unwrap();
        assert_eq!(files(), [backup]);
    }

    #[test]
    fn empty_legacy_tables_are_removed_but_conflicts_stop_before_writes() {
        let data = tempfile::tempdir().unwrap();
        let db = open(data.path());
        init(&db, data.path()).unwrap();
        assert!(!data.path().join(PENDING).exists());
        old_schema(&db);
        db.execute("INSERT INTO native_web (sign_in, state) VALUES ('fake', 'ok')", ()).unwrap();
        let refused = init(&db, data.path()).unwrap_err().to_string();
        assert!(refused.contains("native_web has 1 rows"), "{refused}");
        assert!(db.table_exists("native_items").unwrap());
        assert!(!data.path().join(PENDING).exists());
        db.execute("DELETE FROM native_web", ()).unwrap();
        init(&db, data.path()).unwrap();
        assert!(TABLES.iter().all(|(old, _, _)| !db.table_exists(old).unwrap()));
        assert!(!data.path().join(PENDING).exists());
        assert_eq!(backups(data.path()).len(), 1);
    }

    #[test]
    fn a_failed_backup_does_not_rename_a_table_or_fit_file() {
        let data = tempfile::tempdir().unwrap();
        let db = open(data.path());
        old_schema(&db);
        fs::create_dir(data.path().join(OLD_FIT)).unwrap();
        let e = init(&db, data.path()).unwrap_err().to_string();
        assert!(e.contains("No migration ran"), "{e}");
        assert!(TABLES.iter().all(|(old, new, _)| db.table_exists(old).unwrap() && !db.table_exists(new).unwrap()));
        assert!(data.path().join(OLD_FIT).is_dir());
        assert!(!data.path().join(PENDING).exists());
        assert!(backups(data.path()).is_empty());
    }

    fn backups(data: &Path) -> Vec<PathBuf> {
        fs::read_dir(data).unwrap().map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(BACKUP)).collect()
    }

    #[test]
    fn an_unmarked_backup_does_not_count_for_this_migration() {
        let data = tempfile::tempdir().unwrap();
        let db = open(data.path());
        old_schema(&db);
        let unrelated = backup_openai_rename(&db, data.path(), &[]).unwrap();
        let empty = data.path().join(format!("{BACKUP}2026-01-01.00.00.00"));
        fs::create_dir(&empty).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        init(&db, data.path()).unwrap();
        assert!(unrelated.is_dir() && empty.is_dir());
        assert_eq!(backups(data.path()).len(), 3);
        assert!(!data.path().join(PENDING).exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_models_file_still_lets_the_old_picks_go() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let models = data.path().join(PICKS);
        fs::write(&models, "ann openai/test -\n").unwrap();
        fs::set_permissions(&models, fs::Permissions::from_mode(0o444)).unwrap();
        fs::write(data.path().join(OLD_PICKS), "ann native/test -\n").unwrap();
        let settings = Settings::read(data.path()).unwrap();
        assert!(settings.models.is_none() && settings.remove_picks);
        settings.apply(data.path()).unwrap();
        assert!(!data.path().join(OLD_PICKS).exists());
        assert_eq!(fs::read_to_string(&models).unwrap(), "ann openai/test -\n");
    }

    #[test]
    fn a_completed_migration_clears_only_the_pending_record() {
        let data = tempfile::tempdir().unwrap();
        let db = open(data.path());
        old_schema(&db);
        let backup = backup_openai_rename(&db, data.path(), &[]).unwrap();
        let record = data.path().join(PENDING);
        let marked = serde_json::to_vec(&BackupRecord::read(&backup).unwrap()).unwrap();
        fs::write(&record, &marked).unwrap();
        init(&db, data.path()).unwrap();
        // Same durable state as a stop after the last migration write.
        fs::write(&record, &marked).unwrap();
        init_with(&db, data.path(), || panic!("the indexes were already moved")).unwrap();
        assert!(!record.exists());
        assert_eq!(backups(data.path()), [backup]);
    }

    #[test]
    fn an_invalid_record_or_missing_snapshot_stops_before_ddl() {
        let data = tempfile::tempdir().unwrap();
        let db = open(data.path());
        old_schema(&db);
        fs::write(data.path().join(PICKS), "ann openai/test -\n").unwrap();
        let backup = backup_openai_rename(&db, data.path(), &[PICKS]).unwrap();
        let marked = serde_json::to_string(&BackupRecord::read(&backup).unwrap()).unwrap();
        let record = data.path().join(PENDING);
        let reject = |text: &str, reason: &str| {
            fs::write(&record, text).unwrap();
            let err = init(&db, data.path()).unwrap_err().to_string();
            assert!(err.contains(PENDING) && err.contains("original complete backup") && err.contains(reason), "{err}");
            assert!(TABLES.iter().all(|(old, new, _)| db.table_exists(old).unwrap() && !db.table_exists(new).unwrap()));
            assert_eq!(fs::read_to_string(&record).unwrap(), text);
            assert_eq!(backups(data.path()).len(), 1);
        };
        reject("../unrelated", "invalid backup record");
        let name = backup.file_name().unwrap().to_str().unwrap();
        reject(&marked.replace(name, "../unrelated"), "valid backup directory name");
        reject(&marked.replace(name, "openai-rename-backup-2026-01-01.00.00.00"), "openai-rename-backup-2026-01-01.00.00.00");
        let extra = backup.join("unrelated");
        fs::write(&extra, b"extra").unwrap();
        reject(&marked, "unrelated: unexpected backup file");
        fs::remove_file(extra).unwrap();
        let models = backup.join(PICKS);
        let original = fs::read(&models).unwrap();
        fs::write(&models, vec![b'z'; original.len()]).unwrap();
        reject(&marked, "models: file contents have changed");
        fs::remove_file(&models).unwrap();
        reject(&marked, "models: file is missing");
        fs::write(models, original).unwrap();
        let table = backup.join("snapshots/native_items");
        let snapshot = fs::read_dir(&table).unwrap().next().unwrap().unwrap().path();
        fs::write(snapshot, [0]).unwrap();
        reject(&marked, "file size has changed");
        fs::remove_dir_all(table).unwrap();
        reject(&marked, "file is missing");
    }
}
