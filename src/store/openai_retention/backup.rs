//! The retention backup, kept apart from the engine's rolling snapshots.

use super::*;
use std::fs;
use std::path::{Path, PathBuf};

const PREFIX: &str = "openai-retention-backup-";
const DAILY: &str = "SELECT name, DATE_TRUNC('day', at), model, COALESCE(api, false), input > 272000, COUNT(*), \
    SUM(input), SUM(cached), SUM(output), SUM(CASE WHEN cached > input THEN input ELSE cached END) FROM openai_requests \
    GROUP BY name, DATE_TRUNC('day', at), model, COALESCE(api, false), input > 272000";

pub(super) fn verified(
    db: &Database,
    data: &Path,
    free_space: impl FnOnce(&Path) -> io::Result<u64>,
    check_data: impl FnOnce(&Database, &Database) -> Result<()>,
) -> io::Result<(PathBuf, u64)> {
    // Space for the engine's snapshot, the independent backup, and its
    // verification copy. If any copy still runs out of space, no delete runs.
    let needed = size(&data.join("db"))?.saturating_mul(3);
    let free = free_space(data)?;
    if free < needed {
        return Err(io::Error::other(format!("retention backup needs {needed} free bytes; only {free} are available")));
    }
    let backup = super::super::openai_migration::backup::backup(db, data, &[], PREFIX)?;
    verify_copy(db, data, &backup, check_data).map_err(|e| io::Error::other(format!("Could not verify backup {}: {e}", backup.display())))?;
    let bytes = size(&backup)?;
    Ok((backup, bytes))
}

fn verify_copy(db: &Database, data: &Path, backup: &Path, check_data: impl FnOnce(&Database, &Database) -> Result<()>) -> io::Result<()> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".retention-verify-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let verify = builder.tempdir_in(data)?;
    copy_tree(&backup.join("snapshots"), &verify.path().join("snapshots"))?;
    let restored = Database::open(&format!("file://{}?query_timeout=120000", verify.path().display())).map_err(io::Error::other)?;
    restored.restore_snapshot(None).map_err(io::Error::other)?;
    compare(db, &restored).map_err(io::Error::other)?;
    check_data(db, &restored).map_err(io::Error::other)?;
    restored.close().map_err(io::Error::other)
}

fn compare(source: &Database, restored: &Database) -> Result<()> {
    let source_store = Session::new(source.clone())?;
    let restored_store = Session::new(restored.clone())?;
    if counts(source)? != counts(restored)?
        || daily(source)? != daily(restored)?
        || source_store.api_spend()? != restored_store.api_spend()?
        || boundary(source)? != boundary(restored)?
    {
        return Err(stoolap::Error::internal("retention backup does not match the database"));
    }
    let (through, _) = boundary(restored)?;
    // This copy is disposable. Verify the restored sequence before telling
    // the user that the backup is safe for the request watermark (#1418).
    let id = restored.query_one::<i64, _>(
        "INSERT INTO openai_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, tries, ms) \
         VALUES ('backup check', 'backup check', 0, 0, 'turn', '', 0, 0, 0, 0, 0, 0) RETURNING id",
        (),
    )?;
    if id <= through {
        return Err(stoolap::Error::internal("retention backup would reuse a request ID below its summary watermark"));
    }
    Ok(())
}

fn counts(db: &Database) -> Result<BTreeMap<String, i64>> {
    db.query("SHOW TABLES", ())?
        .map(|row| {
            let name: String = row?.get(0)?;
            let sql = format!("SELECT COUNT(*) FROM \"{}\"", name.replace('"', "\"\""));
            Ok((name, db.query_one(&sql, ())?))
        })
        .collect()
}

#[derive(Default, PartialEq, Eq)]
struct Day {
    input: i64,
    cached: i64,
    output: i64,
    spend: Estimate,
}

fn daily(db: &Database) -> Result<BTreeMap<(String, At), Day>> {
    let mut totals = BTreeMap::<_, Day>::new();
    let mut rows = db.query(DAILY, ())?;
    while rows.advance() {
        let r = rows.current_row();
        let at = r.get(1).and_then(Value::as_timestamp).ok_or_else(|| stoolap::Error::internal("request day has no timestamp"))?;
        let day = totals.entry((text(r, 0).to_owned(), at)).or_default();
        day.input += int(r, 6);
        day.cached += int(r, 7);
        day.output += int(r, 8);
        if flag(r, 3) {
            let n = |i| u64::try_from(int(r, i)).unwrap_or_default();
            day.spend.add(Estimate::count(text(r, 2), n(5), [n(6), n(9), n(8)], if flag(r, 4) { 272_001 } else { 0 }));
        }
    }
    rows.error().map_or(Ok(totals), Err)
}

fn size(dir: &Path) -> io::Result<u64> {
    fs::read_dir(dir)?.try_fold(0_u64, |total, entry| {
        let entry = entry?;
        let kind = entry.file_type()?;
        let bytes = if kind.is_dir() {
            size(&entry.path())?
        } else if kind.is_file() {
            entry.metadata()?.len()
        } else {
            0
        };
        Ok(total.saturating_add(bytes))
    })
}

fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn available(dir: &Path) -> io::Result<u64> {
    let dir = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes())?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: dir is NUL-terminated and stats is initialized on success.
    if unsafe { libc::statvfs(dir.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stats = unsafe { stats.assume_init() };
    Ok(u64::try_from(u128::from(stats.f_bavail) * u128::from(stats.f_frsize)).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_counts_do_not_mask_different_token_totals() {
        let source = Database::open("memory://retention-backup-source").unwrap();
        let different = Database::open("memory://retention-backup-different").unwrap();
        for (db, cached) in [(&source, 2), (&different, 3)] {
            init_schema(db).unwrap();
            db.execute(
                "INSERT INTO openai_requests (at, name, session, turn, seq, kind, model, input, cached, output, reasoning, tries, ms, api) \
                 VALUES (TIMESTAMP '2020-01-01', 'ann', 's1', 1, 1, 'turn', 'gpt-5.4', 40, $1, 7, 0, 1, 3, true)",
                (cached,),
            )
            .unwrap();
        }
        assert_eq!(counts(&source).unwrap(), counts(&different).unwrap());
        assert!(compare(&source, &different).unwrap_err().to_string().contains("does not match"));
    }

    #[test]
    fn a_restore_that_reuses_a_folded_id_is_not_verified() {
        let source = Database::open("memory://retention-id-source").unwrap();
        let restored = Database::open("memory://retention-id-restored").unwrap();
        let at = chrono::Utc::now();
        for db in [&source, &restored] {
            init_schema(db).unwrap();
            db.execute(WATERMARK_SET, (50_i64, at)).unwrap();
        }
        assert!(compare(&source, &restored).unwrap_err().to_string().contains("reuse a request ID"));
    }
}

#[cfg(windows)]
pub(super) fn available(dir: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let dir: Vec<_> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut bytes = 0;
    // SAFETY: dir is NUL-terminated, and the call may omit both totals.
    if unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), &mut bytes, std::ptr::null_mut(), std::ptr::null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(bytes)
}
