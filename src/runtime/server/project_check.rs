//! Local setup of the person's check file. Member tools cannot answer it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use super::checks::Checks;
use crate::runtime::hub::{Hub, git_blob_within, git_out_within};
use crate::store::{CheckOffer, Session};

const LIMIT: u64 = 64 * 1024;
const WAIT: Duration = Duration::from_secs(5);
pub(crate) const OFFER_CHANGED: &str = "This offer changed. Type /check to open it again";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CheckFile {
    Missing,
    Empty,
    Configured(String),
}

pub(crate) fn inspect(data: &Path) -> io::Result<CheckFile> {
    Ok(match setting(data, "check")? {
        None => CheckFile::Missing,
        Some(line) if line.trim().is_empty() => CheckFile::Empty,
        Some(line) => CheckFile::Configured(line.trim().to_owned()),
    })
}

/// The text of the person's setting file `name` in the project's data; None
/// with no such file.
pub(super) fn setting(data: &Path, name: &str) -> io::Result<Option<String>> {
    let path = data.join(name);
    let not_a_file = || io::Error::other(format!("{name} is not a regular file"));
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_file() => return Err(not_a_file()),
        _ => {}
    }
    let file = crate::platform::files::nonblocking_no_follow(OpenOptions::new().read(true)).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(not_a_file());
    }
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text)?;
    if text.len() as u64 > LIMIT {
        return Err(io::Error::other(format!("{name} exceeds 64 KiB")));
    }
    Ok(Some(text))
}

pub(crate) fn valid_command(command: &str) -> bool {
    !command.trim().is_empty() && (command.len() as u64) < LIMIT && !command.chars().any(char::is_control)
}

/// A file saved just before a restart, or filled in an editor, closes the offer.
pub(crate) fn settle_configured(hub: &Hub, data: &Path, stopped: impl Fn() -> bool) {
    let end = Instant::now() + WAIT;
    let stop = || stopped() || hub.is_stopping() || Instant::now() >= end;
    let Some(_guard) = hub.lock_check_result(stop) else { return };
    if matches!(hub.read_until(stop, Session::check_offer), Some(Ok(Some(CheckOffer::Pending(_)))))
        && matches!(inspect(data), Ok(CheckFile::Configured(_)))
        && let Some(Err(e)) = hub.write_until(stop, |s| s.answer_check_offer(true, None))
    {
        crate::log!("collab: could not close the project check offer: {e}");
    }
}

pub(crate) fn answer(hub: &Hub, data: &Path, expected: Option<&CheckOffer>, command: Option<&str>, stopped: impl Fn() -> bool) -> Result<(), String> {
    let end = Instant::now() + WAIT;
    let stop = || stopped() || hub.is_stopping() || Instant::now() >= end;
    let _guard = hub.lock_check_result(stop).ok_or("Stopped while waiting to save the project check")?;
    let current = hub.read_until(stop, Session::check_offer).ok_or("Stopped while reading the offer")?.map_err(|e| e.to_string())?;
    if current.as_ref() != expected {
        return Err(OFFER_CHANGED.into());
    }
    let applicable = |state| match state {
        CheckFile::Configured(_) => Err(format!("A project check is already configured at {}. No changes were made.", data.join("check").display())),
        CheckFile::Empty => Ok(true),
        CheckFile::Missing => Ok(false),
    };
    applicable(inspect(data).map_err(|e| e.to_string())?)?;
    if let Some(line) = command {
        if !valid_command(line) {
            return Err("Enter one nonempty line shorter than 64 KiB with no control characters".into());
        }
        Checks::Commands { project: Some(line.trim().into()), accept: String::new() }.record(false)?;
        let write = |f: &mut File| -> io::Result<()> {
            writeln!(f, "{line}")?;
            f.sync_all()
        };
        let mut tmp = tempfile::NamedTempFile::new_in(data).map_err(|e| e.to_string())?;
        write(tmp.as_file_mut()).map_err(|e| e.to_string())?;
        if stop() {
            return Err("Stopped before saving the project check".into());
        }
        // An external editor does not share the lock and could still write between this read and rename.
        let empty = applicable(inspect(data).map_err(|e| e.to_string())?)?;
        let path = data.join("check");
        if empty { tmp.persist(path) } else { tmp.persist_noclobber(path) }.map_err(|e| e.error.to_string())?;
    } else if stop() {
        return Err("Stopped before answering the offer".into());
    }
    let sha = match &current {
        Some(CheckOffer::Pending(sha)) => Some(sha.as_str()),
        Some(CheckOffer::Declined(sha)) => sha.as_deref(),
        _ => None,
    };
    #[cfg(test)]
    BEFORE_ANSWER_WRITE.with(|hook| hook.borrow_mut().take().map(|f| f()));
    let wrote = hub.write_until(stop, |s| s.answer_check_offer(command.is_some(), if command.is_some() { None } else { sha }));
    match wrote {
        Some(Ok(())) => Ok(()),
        Some(Err(e)) if command.is_some() => {
            crate::log!("collab: project check saved, but its offer could not be closed: {e}");
            Ok(())
        }
        None if command.is_some() => Ok(()),
        None => Err("Stopped before answering the offer".into()),
        Some(Err(e)) => Err(e.to_string()),
    }
}

pub(crate) fn suggestion(root: &Path, sha: &str, stopped: impl Fn() -> bool) -> Option<&'static str> {
    let end = Instant::now() + WAIT;
    let git = |args: &[&str]| git_out_within(root, args, end.saturating_duration_since(Instant::now()), &stopped);
    let tree = git(&[
        "--no-replace-objects",
        "ls-tree",
        sha,
        "--",
        "Cargo.toml",
        "package.json",
        "package-lock.json",
        "pnpm-lock.yaml",
        "yarn.lock",
        "bun.lock",
        "bun.lockb",
    ])?;
    let regular = |name: &str| {
        tree.lines().filter_map(|l| l.split_once('\t')).find(|(_, path)| *path == name).and_then(|(meta, _)| {
            let (mode, rest) = meta.split_once(' ')?;
            matches!(mode, "100644" | "100755").then_some(rest.strip_prefix("blob ")?).filter(|oid| oid.bytes().all(|b| b.is_ascii_hexdigit()))
        })
    };
    let has = |name: &str| tree.lines().any(|l| l.split_once('\t').is_some_and(|(_, path)| path == name));
    let read = |oid| {
        let size: u64 = git(&["--no-replace-objects", "cat-file", "-s", oid])?.trim().parse().ok()?;
        if size > LIMIT {
            return None;
        }
        git_blob_within(root, oid, size, end.saturating_duration_since(Instant::now()), &stopped)
    };
    match (regular("Cargo.toml"), regular("package.json")) {
        (Some(cargo), None) if !has("package.json") => {
            let text = read(cargo)?;
            // Do not interpret a section-like line in a multiline string.
            if text.contains("\"\"\"") || text.contains("'''") {
                return None;
            }
            let header = |want| {
                text.lines().any(|line| {
                    line.trim().split_once(']').is_some_and(|(h, tail)| h == want && (tail.trim().is_empty() || tail.trim_start().starts_with('#')))
                })
            };
            if header("[workspace") {
                Some("cargo test --workspace")
            } else if header("[package") {
                Some("cargo test")
            } else {
                None
            }
        }
        (None, Some(package)) if !has("Cargo.toml") => {
            regular("package-lock.json")?;
            if ["pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"].into_iter().any(has) {
                return None;
            }
            let package: serde_json::Value = serde_json::from_str(&read(package)?).ok()?;
            if package.get("packageManager").is_some_and(|p| !p.as_str().is_some_and(|p| p.starts_with("npm@"))) {
                return None;
            }
            let test = package.get("scripts")?.get("test")?.as_str()?.trim();
            (!test.is_empty() && test != r#"echo "Error: no test specified" && exit 1"#).then_some("npm ci && npm test")
        }
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    static BEFORE_ANSWER_WRITE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub() -> Hub {
        let db = stoolap::Database::open("memory://").unwrap();
        crate::store::init_schema(&db).unwrap();
        Hub::new(Session::new(db).unwrap()).unwrap()
    }

    #[test]
    fn project_check_save_preserves_existing_files_and_serializes_answers() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let path = data.join("check");
        let hub = hub();
        fs::write(&path, "\n ").unwrap();
        let results = std::thread::scope(|s| {
            let a = s.spawn(|| answer(&hub, data, None, Some("echo first"), || false));
            let b = s.spawn(|| answer(&hub, data, None, Some("echo second"), || false));
            [a.join().unwrap(), b.join().unwrap()]
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        let command = fs::read_to_string(&path).unwrap();
        assert!(matches!(command.as_str(), "echo first\n" | "echo second\n"));
        assert_eq!(hub.read(Session::check_offer).unwrap(), Some(CheckOffer::Saved));
        assert!(answer(&hub, data, Some(&CheckOffer::Saved), Some("echo replace"), || false).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), command);
        assert!(!data.join("first").exists());
    }

    #[test]
    fn project_check_recovers_after_the_file_is_published_before_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let path = data.join("check");
        let db = stoolap::Database::open_in_memory().unwrap();
        // An existing group opens without setup data until its first offer.
        crate::store::init_schema(&db).unwrap();
        db.execute("DROP TABLE project_check_offer", ()).unwrap();
        crate::store::init_schema(&db).unwrap();
        db.execute("INSERT INTO project_check_offer (id, state, sha) VALUES (1, 'pending', 'delivered')", ()).unwrap();
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        fs::write(&path, "echo already saved\n").unwrap();
        settle_configured(&hub, data, || false);
        assert_eq!(hub.read(Session::check_offer).unwrap(), Some(CheckOffer::Saved));
        assert_eq!(fs::read_to_string(&path).unwrap(), "echo already saved\n");
        fs::write(&path, "").unwrap();
        assert_eq!(hub.read(Session::check_offer).unwrap(), Some(CheckOffer::Saved));
    }

    #[test]
    fn project_check_command_fits_the_deliveries_record_after_json_escaping() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub();
        let base = Checks::Commands { project: Some(String::new()), accept: String::new() }.record(false).unwrap().len();
        let remaining = LIMIT as usize - base;
        for invalid in ["x".repeat(remaining + 1), "\\".repeat(remaining / 2 + 1)] {
            assert!(valid_command(&invalid));
            assert!(answer(&hub, dir.path(), None, Some(&invalid), || false).unwrap_err().contains("Check commands exceed 64 KiB"));
            assert_eq!(inspect(dir.path()).unwrap(), CheckFile::Missing);
            assert_eq!(hub.read(Session::check_offer).unwrap(), None);
        }
        let max = "x".repeat(remaining);
        answer(&hub, dir.path(), None, Some(&max), || false).unwrap();
        assert_eq!(inspect(dir.path()).unwrap(), CheckFile::Configured(max));
    }

    #[test]
    fn project_check_stops_waiting_for_the_final_write_without_repeating_the_effect() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        for command in [None, Some("echo saved")] {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path();
            let hub = hub();
            let stop = AtomicBool::new(false);
            std::thread::scope(|s| {
                let (reached_tx, reached) = mpsc::channel();
                let (resume_tx, resume) = mpsc::channel();
                let (waiting_tx, waiting) = mpsc::channel();
                let (hub, stop) = (&hub, &stop);
                let writer = s.spawn(move || {
                    let final_phase = Arc::new(AtomicBool::new(false));
                    let phase = final_phase.clone();
                    BEFORE_ANSWER_WRITE.with(|hook| {
                        *hook.borrow_mut() = Some(Box::new(move || {
                            reached_tx.send(()).unwrap();
                            resume.recv_timeout(WAIT).unwrap();
                            phase.store(true, Ordering::Release);
                        }))
                    });
                    let told = AtomicBool::new(false);
                    answer(hub, data, None, command, || {
                        if final_phase.load(Ordering::Acquire) && !told.swap(true, Ordering::Relaxed) {
                            waiting_tx.send(()).unwrap();
                        }
                        stop.load(Ordering::Acquire)
                    })
                });
                reached.recv_timeout(WAIT).unwrap();
                hub.read(|session| {
                    resume_tx.send(()).unwrap();
                    waiting.recv_timeout(WAIT).unwrap();
                    stop.store(true, Ordering::Release);
                    let result = writer.join().unwrap();
                    assert_eq!(result.is_ok(), command.is_some());
                    assert_eq!(session.check_offer().unwrap(), None);
                });
            });
            if let Some(command) = command {
                assert_eq!(inspect(data).unwrap(), CheckFile::Configured(command.into()));
            } else {
                assert_eq!(inspect(data).unwrap(), CheckFile::Missing);
            }
        }
    }

    #[test]
    fn project_check_rejects_invalid_command_stop_and_unreadable_target() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let hub = hub();
        for invalid in ["", " ", "echo\nexit", "echo\rtrue", "echo\ttrue", "echo \u{1b}"] {
            assert!(answer(&hub, data, None, Some(invalid), || false).is_err());
        }
        assert!(answer(&hub, data, None, Some("echo stop"), || true).is_err());
        let held = hub.lock_check_result(|| false).unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            let (tx, rx) = std::sync::mpsc::channel();
            let (stop, hub) = (&stop, &hub);
            let _ = s.spawn(move || {
                let told = AtomicBool::new(false);
                let result = answer(hub, data, None, Some("echo stop"), || {
                    if !told.swap(true, Ordering::Relaxed) {
                        tx.send(()).unwrap();
                    }
                    stop.load(Ordering::Acquire)
                });
                assert!(result.is_err());
            });
            rx.recv_timeout(Duration::from_secs(1)).unwrap();
            stop.store(true, Ordering::Release);
        });
        drop(held);
        assert_eq!(inspect(data).unwrap(), CheckFile::Missing);
        fs::create_dir(data.join("check")).unwrap();
        assert!(inspect(data).is_err());
        assert!(answer(&hub, data, None, Some("echo replace"), || false).is_err());
        assert_eq!(hub.read(Session::check_offer).unwrap(), None);
    }

    #[test]
    fn project_check_suggests_only_from_the_delivered_git_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| git_out_within(root, args, WAIT, &|| false).expect("Git succeeds");
        let commit = || {
            git(&["add", "-A"]);
            git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--no-gpg-sign", "--allow-empty", "-qm", "fixture"]);
            git(&["rev-parse", "HEAD"])
        };
        git(&["init", "-qb", "main"]);
        let base = commit();
        let cases = [
            (vec![("Cargo.toml", "[package]\nname='example'\n")], Some("cargo test")),
            (vec![("Cargo.toml", "[package]\nname='example'\n[workspace]\n")], Some("cargo test --workspace")),
            (vec![("Cargo.toml", "[workspace]\nmembers=[]\n")], Some("cargo test --workspace")),
            (vec![("package.json", r#"{"scripts":{"test":"node tests.js"}}"#)], None),
            (vec![("package.json", r#"{"scripts":{"test":"node tests.js"}}"#), ("package-lock.json", "{}")], Some("npm ci && npm test")),
            (vec![("package.json", r#"{"scripts":{}}"#), ("package-lock.json", "{}")], None),
            (vec![("package.json", r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#), ("package-lock.json", "{}")], None),
            (vec![("package.json", r#"{"scripts":{"test":"node tests.js"}}"#), ("package-lock.json", "{}"), ("bun.lock", "")], None),
            (vec![("package.json", r#"{"packageManager":"pnpm@8","scripts":{"test":"node tests.js"}}"#), ("package-lock.json", "{}")], None),
            (vec![("Makefile", "test:\n")], None),
        ];
        for (files, want) in cases {
            git(&["reset", "--hard", &base]);
            for (file, content) in files {
                fs::write(root.join(file), content).unwrap();
            }
            let sha = commit();
            git(&["reset", "--hard", &base]);
            assert_eq!(suggestion(root, &sha, || false), want);
        }
        let manifest = |n| format!(r#"{{"description":"{}","scripts":{{"test":"node tests.js"}}}}"#, "a".repeat(n));
        fs::write(root.join("package-lock.json"), "{}").unwrap();
        fs::write(root.join("package.json"), manifest(60_000)).unwrap();
        assert_eq!(suggestion(root, &commit(), || false), Some("npm ci && npm test"));
        fs::write(root.join("package.json"), manifest(66_000)).unwrap();
        assert_eq!(suggestion(root, &commit(), || false), None);
        assert_eq!(suggestion(root, &base, || false), None);
        assert_eq!(suggestion(root, "missing", || false), None);
        assert_eq!(suggestion(root, &base, || true), None);
    }
}
