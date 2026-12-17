//! Offline retention of entire unheld OpenAI conversations.

use super::*;
use std::collections::BTreeSet;

const KEEP_DAYS: i64 = 90;
const TABLES: [&str; 3] = ["openai_items", "openai_prompts", "calls"];
const HELD: &str = "SELECT session, origin FROM sessions";
// a call still running, or a background job's end its member has not read
const STARTED: &str = "SELECT 1 FROM calls WHERE session = $1 AND (status = 'started' OR tool = 'job' AND status = 'done') LIMIT 1";
const WEB_TRYING: &str = "SELECT session FROM openai_web WHERE state = 'trying'";

#[cfg(test)]
mod tests;

struct Candidate {
    id: String,
    member: Option<String>,
    last: At,
    rows: [i64; 3],
    bytes: usize,
}

struct Protected {
    held: BTreeSet<String>,
    web: BTreeSet<String>,
}

impl Protected {
    /// These tables are not indexed by session. Read each once per phase
    /// under the offline lock, not once per candidate.
    fn read(db: &Database) -> Result<Self> {
        fn ids(mut rows: Rows) -> Result<BTreeSet<String>> {
            let mut ids = BTreeSet::new();
            while rows.advance() {
                ids.extend(rows.current_row().iter().filter_map(Value::as_str).map(str::to_owned));
            }
            rows.error().map_or(Ok(ids), Err)
        }

        Ok(Self { held: ids(db.query(HELD, ())?)?, web: ids(db.query(WEB_TRYING, ())?)? })
    }

    fn has(&self, id: &str, root: &str) -> bool {
        self.held.contains(id) || self.held.contains(root) || self.web.contains(id)
    }
}

fn select_rows(table: &str) -> String {
    format!("SELECT * FROM {table} WHERE session = $1 ORDER BY id")
}

fn delete_rows(table: &str) -> String {
    format!("DELETE FROM {table} WHERE session = $1")
}

fn canonical_hex(part: &str) -> bool {
    !part.is_empty() && !part.starts_with('0') && part.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// Bare Codex IDs can come back through rollout import. Only local IDs
// with the generated time and PID, or named archives, can expire here.
fn archive(id: &str) -> Option<(&str, Option<At>)> {
    if let Some((root, stamp)) = id.rsplit_once("~openai-") {
        if root.is_empty() || root.contains('~') || !canonical_hex(stamp) {
            return None;
        }
        return Some((root, Some(At::from_timestamp_nanos(i64::from_str_radix(stamp, 16).ok()?))));
    }
    let local = id.strip_prefix("openai-").or_else(|| id.strip_prefix("native-"))?;
    let (stamp, pid) = local.split_once('-')?;
    if !canonical_hex(stamp) || !canonical_hex(pid) {
        return None;
    }
    i64::from_str_radix(stamp, 16).ok()?;
    u32::from_str_radix(pid, 16).ok()?;
    Some((id, None))
}

fn any(mut rows: Rows) -> Result<bool> {
    let found = rows.advance();
    rows.error().map_or(Ok(found), Err)
}

fn previews(db: &Database, cut: At) -> Result<(Vec<Candidate>, usize)> {
    let protected = Protected::read(db)?;
    let mut ids = BTreeSet::new();
    for table in TABLES {
        for row in db.query(&format!("SELECT DISTINCT session FROM {table}"), ())? {
            ids.insert(row?.get::<String>(0)?);
        }
    }
    let mut kept = 0;
    let mut candidates = Vec::new();
    for id in ids {
        match candidate(db, &protected, &id, cut)? {
            Some((last, member)) => {
                let mut p = Candidate { id, member, last, rows: [0; 3], bytes: 0 };
                for (i, table) in TABLES.into_iter().enumerate() {
                    let mut rows = db.query(&select_rows(table), (&*p.id,))?;
                    while rows.advance() {
                        p.rows[i] += 1;
                        p.bytes += rows.current_row().iter().filter_map(Value::as_str).map(str::len).sum::<usize>();
                    }
                    if let Some(e) = rows.error() {
                        return Err(e);
                    }
                }
                candidates.push(p);
            }
            None => kept += 1,
        }
    }
    Ok((candidates, kept))
}

fn candidate(db: &Database, protected: &Protected, id: &str, cut: At) -> Result<Option<(At, Option<String>)>> {
    let Some((root, archived_at)) = archive(id) else { return Ok(None) };
    if archived_at.is_some_and(|at| at >= cut)
        || protected.has(id, root)
        || any(db.query(STARTED, (id,))?)?
        || any(db.query("SELECT 1 FROM openai_requests WHERE session = $1 AND at IS NULL LIMIT 1", (id,))?)?
    {
        return Ok(None);
    }
    let mut latest = db.query("SELECT at, name FROM openai_requests WHERE session = $1 ORDER BY at DESC, id DESC LIMIT 1", (id,))?;
    let (detail, member) = if latest.advance() {
        let r = latest.current_row();
        (r.get(0).and_then(Value::as_timestamp), Some(text(r, 1).to_owned()))
    } else {
        (None, None)
    };
    if let Some(e) = latest.error() {
        return Err(e);
    }
    let mut folded = db.query("SELECT last_at FROM openai_session_summary WHERE session = $1", (id,))?;
    let summary = if folded.advance() { folded.current_row().get(0).and_then(Value::as_timestamp) } else { None };
    if let Some(e) = folded.error() {
        return Err(e);
    }
    Ok(detail.max(summary).filter(|at| *at < cut).map(|last| (last, member)))
}

fn compare(source: &Database, restored: &Database, candidates: &[Candidate]) -> Result<()> {
    for table in TABLES {
        let sql = select_rows(table);
        for p in candidates {
            let (mut a, mut b) = (source.query(&sql, (&*p.id,))?, restored.query(&sql, (&*p.id,))?);
            loop {
                match (a.advance(), b.advance()) {
                    (true, true) if a.current_row() == b.current_row() => {}
                    (false, false) => break,
                    _ => return Err(stoolap::Error::internal(format!("backup differs in {table} for session {:?}", p.id))),
                }
            }
            a.error().or_else(|| b.error()).map_or(Ok(()), Err)?;
        }
    }
    Ok(())
}

fn remove(db: &Database, protected: &Protected, p: &Candidate, before_commit: impl FnOnce(&mut ApiTransaction) -> Result<()>) -> Result<()> {
    let id = p.id.as_str();
    let Some((root, _)) = archive(id) else { return Err(stoolap::Error::internal("not a local OpenAI session")) };
    let mut tx = db.begin()?;
    if protected.has(id, root) || any(tx.query(STARTED, (id,))?)? {
        return Err(stoolap::Error::internal(format!("session {id:?} is now protected")));
    }
    // The offline lock keeps request times fixed. Completed web rows record
    // a sign-in capability; no reader follows their historical session ID.
    for (table, count) in TABLES.into_iter().zip(p.rows) {
        if tx.execute(&delete_rows(table), (id,))? != count {
            return Err(stoolap::Error::internal(format!("{table} changed since preview for session {id:?}")));
        }
    }
    match tx.execute("DELETE FROM openai_rejected_images WHERE session = $1", (id,)) {
        Ok(_) | Err(stoolap::Error::TableNotFound(_) | stoolap::Error::TableOrViewNotFound(_)) => {}
        Err(e) => return Err(e),
    }
    before_commit(&mut tx)?;
    tx.commit()
}

/// Run with the exclusive database and maintenance locks held by the CLI.
pub fn run(db: &Database, paths: &Paths, apply: bool, out: &mut dyn Write, confirm: impl FnOnce(&mut dyn Write) -> io::Result<bool>) -> io::Result<()> {
    let cut = chrono::Utc::now() - chrono::Duration::days(KEEP_DAYS);
    let (candidates, kept) = previews(db, cut).map_err(io::Error::other)?;
    writeln!(out, "OpenAI session retention for {}", paths.root.display())?;
    writeln!(out, "90-day UTC cutoff: {cut} (last request must be older).")?;
    let bytes: usize = candidates.iter().map(|p| p.bytes).sum();
    writeln!(out, "{} candidate sessions, {bytes} stored text bytes (not disk space freed). {kept} other sessions kept.", candidates.len())?;
    writeln!(
        out,
        "Keeps saved sessions and their origins and archives, recent sessions and archives, unknown IDs or request times, and sessions with an unfinished call or web test."
    )?;
    for p in &candidates {
        let [items, prompts, calls] = p.rows;
        writeln!(
            out,
            "Session {:?}, member {:?}, last request {}: {items} items, {prompts} prompts, {calls} calls, {} text bytes.",
            p.id,
            p.member.as_deref().unwrap_or("unknown (no request detail)"),
            p.last,
            p.bytes
        )?;
    }
    if candidates.is_empty() || !apply {
        writeln!(out, "No sessions removed. No backup created.")?;
        return Ok(());
    }
    writeln!(out, "Cleanup removes each listed conversation, its instructions, tool definitions and saved call results from the database.")?;
    let store = Session::new(db.clone()).map_err(io::Error::other)?;
    let spend = store.api_spend().map_err(io::Error::other)?;
    let backup = verified_backup(db, paths, out, backup::available, |source, restored| compare(source, restored, &candidates))?;
    if !confirm(out)? {
        writeln!(out, "No sessions removed. The backup remains.")?;
        return Ok(());
    }
    let protected = Protected::read(db).map_err(io::Error::other)?;
    for p in &candidates {
        writeln!(out, "Removing session {:?}.", p.id)?;
        out.flush()?;
        remove(db, &protected, p, |_| Ok(())).map_err(io::Error::other)?;
    }
    if store.api_spend().map_err(io::Error::other)? != spend {
        return Err(io::Error::other(format!("Spend changed after session retention; backup: {}", backup.display())));
    }
    writeln!(out, "Removed {} sessions. OpenAI Spend totals match.", candidates.len())
}
