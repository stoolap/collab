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

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use stoolap::Database;

/// Save one complete Stoolap backup away from the engine's snapshot retention.
/// Call before the first migration write, while `db` holds the group DB lock
/// and no other connection can execute SQL. `files` are group settings names.
pub fn backup_openai_rename(db: &Database, data: &Path, files: &[&str]) -> io::Result<PathBuf> {
    let snapshots = data.join("db/snapshots");
    let before = manifests(&snapshots)?;
    let tables: BTreeSet<_> = db.query("SHOW TABLES", ()).and_then(|rows| rows.map(|row| row?.get::<String>(0)).collect()).map_err(io::Error::other)?;
    db.create_snapshot().map_err(io::Error::other)?;
    let after = manifests(&snapshots)?;
    let mut new = after.difference(&before);
    let timestamp = new.next().filter(|_| new.next().is_none()).ok_or_else(|| missing("new manifest"))?;
    let manifest_path = snapshots.join(format!("manifest-{timestamp}.json"));
    let manifest: Manifest = serde_json::from_slice(&fs::read(&manifest_path)?)?;
    if manifest.timestamp != *timestamp || manifest.tables != tables {
        return Err(missing("complete table list"));
    }

    let mut builder = tempfile::Builder::new();
    builder.prefix(".openai-rename-backup-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let stage = builder.tempdir_in(data)?;
    let copied = stage.path().join("snapshots");
    fs::create_dir(&copied)?;
    for table in &tables {
        let dir = copied.join(table);
        fs::create_dir(&dir)?;
        let name = format!("snapshot-{timestamp}.bin");
        copy(&snapshots.join(table).join(&name), &dir.join(name))?;
        sync_dir(&dir)?;
    }
    let ddl = format!("ddl-{timestamp}.bin");
    copy(&snapshots.join(&ddl), &copied.join(ddl))?;
    copy(&manifest_path, &copied.join(format!("manifest-{timestamp}.json")))?;
    sync_dir(&copied)?;
    for file in files {
        let src = data.join(file);
        match fs::symlink_metadata(&src) {
            Ok(_) => copy(&src, &stage.path().join(file))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    sync_dir(stage.path())?;
    let dest = data.join(format!("openai-rename-backup-{timestamp}"));
    fs::rename(stage.path(), &dest)?;
    sync_dir(data)?;
    Ok(dest)
}

#[derive(serde::Deserialize)]
struct Manifest {
    timestamp: String,
    tables: BTreeSet<String>,
}

fn manifests(dir: &Path) -> io::Result<BTreeSet<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(e),
    };
    let mut stamps = BTreeSet::new();
    for entry in entries {
        let name = entry?.file_name();
        if let Some(stamp) = name.to_str().and_then(|n| n.strip_prefix("manifest-")?.strip_suffix(".json"))
            && stamp.len() == 19
            && stamp.bytes().all(|b| b.is_ascii_digit() || b == b'-' || b == b'.')
        {
            stamps.insert(stamp.to_owned());
        }
    }
    Ok(stamps)
}

fn missing(part: &str) -> io::Error {
    io::Error::other(format!("Incomplete Stoolap backup: missing {part}."))
}

fn copy(src: &Path, dst: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(src)?.is_file() {
        return Err(io::Error::other(format!("Not a regular backup file: {}", src.display())));
    }
    let mut dst = fs::File::create_new(dst)?;
    io::copy(&mut fs::File::open(src)?, &mut dst)?;
    dst.sync_all()
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_migration_backup_restores_rows_and_indexes() {
        let data = tempfile::tempdir().unwrap();
        let db = Database::open(&format!("file://{}", data.path().join("db").display())).unwrap();
        for sql in [
            "CREATE TABLE old (id INTEGER PRIMARY KEY AUTO_INCREMENT, label TEXT NOT NULL)",
            "CREATE UNIQUE INDEX old_label ON old(label)",
            "CREATE TABLE empty (id INTEGER PRIMARY KEY)",
            "INSERT INTO old (label) VALUES ('one'), ('two')",
            "DELETE FROM old WHERE id = 2",
            "ALTER TABLE old AUTO_INCREMENT = 100",
        ] {
            db.execute(sql, ()).unwrap();
        }
        fs::write(data.path().join("models"), "ann openai/test -\n").unwrap();
        let backup = backup_openai_rename(&db, data.path(), &["models", "picks"]).unwrap();
        assert_eq!(fs::read_to_string(backup.join("models")).unwrap(), "ann openai/test -\n");
        assert!(!backup.join("picks").exists());
        db.execute("INSERT INTO old (label) VALUES ('next')", ()).unwrap();
        assert_eq!(db.query_one::<i64, _>("SELECT id FROM old WHERE label = 'next'", ()).unwrap(), 100);
        fs::remove_dir_all(data.path().join("db/snapshots")).unwrap();

        // Restore from the independent copy, not the engine's retained copies.
        let restore = Database::open(&format!("file://{}", backup.display())).unwrap();
        restore.restore_snapshot(None).unwrap();
        assert_eq!(restore.query_one::<String, _>("SELECT label FROM old", ()).unwrap(), "one");
        assert_eq!(restore.query_one::<i64, _>("SELECT COUNT(*) FROM empty", ()).unwrap(), 0);
        // Stoolap 0.5.2 restores the sequence from the retained rows (stoolap#1418).
        restore.execute("INSERT INTO old (label) VALUES ('next')", ()).unwrap();
        assert_eq!(restore.query_one::<i64, _>("SELECT id FROM old WHERE label = 'next'", ()).unwrap(), 2);
        assert!(matches!(restore.execute("INSERT INTO old (label) VALUES ('one')", ()), Err(stoolap::Error::UniqueConstraint { .. })));
    }

    #[test]
    fn a_failed_copy_does_not_publish_a_backup() {
        let data = tempfile::tempdir().unwrap();
        let db = Database::open(&format!("file://{}", data.path().join("db").display())).unwrap();
        db.execute("CREATE TABLE old (id INTEGER PRIMARY KEY)", ()).unwrap();
        fs::create_dir(data.path().join("models")).unwrap();
        assert!(backup_openai_rename(&db, data.path(), &["models"]).is_err());
        assert!(!fs::read_dir(data.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("openai-rename-backup")));
        assert!(db.table_exists("old").unwrap());
    }
}
