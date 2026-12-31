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

//! `collab scratch`: the members' scratch directories, whose task each
//! is, its size, and which can go; `--clean` deletes those.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::platform::paths::Paths;
use crate::platform::scratch::{self, Entry};
use crate::store::TaskState;

/// A directory as the list shows it.
pub struct Row {
    pub entry: Entry,
    /// "merged", "dropped", "done, not merged yet", "claimed", …; the rest
    /// of a member's own is "own".
    pub state: String,
    pub size: Option<u64>,
    pub deletable: bool,
}

pub struct Report {
    pub root: PathBuf,
    pub rows: Vec<Row>,
    pub tasks_unavailable: bool,
}

impl Report {
    pub fn total(&self) -> u64 {
        self.rows.iter().filter_map(|r| r.size).sum()
    }

    pub fn deletable(&self) -> u64 {
        self.rows.iter().filter(|r| r.deletable).filter_map(|r| r.size).sum()
    }
}

/// Reads the scratch and its tasks; sizes stop at `until`. The task states
/// come from the running collab, else from the database.
pub fn report(paths: &Paths, until: Instant) -> Result<Report, String> {
    let root = scratch::root(&paths.data)?;
    let entries = scratch::entries(&root).map_err(|e| format!("cannot read {}: {e}", root.display()))?;
    let ids: Vec<i64> = entries.iter().filter_map(|e| e.task).collect();
    let states = states(paths, &ids).inspect_err(|e| {
        crate::platform::log::in_group(&paths.data, format_args!("collab: reading scratch task states: {e}"));
    });
    let members: Vec<String> = paths.last_members().map(|m| m.split(',').map(str::to_owned).collect()).unwrap_or_default();
    let rows = entries
        .into_iter()
        .map(|entry| {
            let size = scratch::size(&entry.path, entry.task.is_none(), until, || false);
            let (state, deletable) = match (entry.task, &states) {
                (None, _) => ("own".to_owned(), false),
                (Some(_), Err(_)) => ("task state unavailable".to_owned(), false),
                (Some(id), Ok(states)) => {
                    let (state, finished) = state_of(states.get(&id), |sha| merged(&paths.root, sha));
                    // a member no longer in the group: shown, kept
                    (state, finished && members.contains(&entry.member))
                }
            };
            Row { entry, state, size, deletable }
        })
        .collect();
    Ok(Report { root, rows, tasks_unavailable: states.is_err() })
}

/// A task's state, and whether its directory can go: dropped, or done and
/// merged (or done with no commit). One reopened after its approval is
/// claimed again, so it stays.
fn state_of(task: Option<&TaskState>, merged: impl Fn(&str) -> bool) -> (String, bool) {
    let Some(t) = task else { return ("no such task".to_owned(), false) };
    match t.status.as_str() {
        "dropped" => ("dropped".to_owned(), true),
        "done" if t.no_commit => ("done, no commit".to_owned(), true),
        "done" if t.done_at.as_deref().is_some_and(&merged) => ("merged".to_owned(), true),
        "done" => ("done, not merged yet".to_owned(), false),
        s => (s.to_owned(), false),
    }
}

/// Whether commit `sha` is in the main checkout's branch, as it is or
/// rebased; a git that fails or does not answer in time says no.
fn merged(root: &Path, sha: &str) -> bool {
    crate::runtime::hub::in_head(root, sha, Duration::from_secs(5), &|| false) == Some(true)
}

fn states(paths: &Paths, ids: &[i64]) -> Result<HashMap<i64, TaskState>, String> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let list = if crate::platform::ipc::connect(&paths.sock).is_ok() {
        let arg = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let out = super::shim::ask(paths, "scratch", "scratch", &arg, "").map_err(|e| format!("cannot ask the running collab: {e}"))?;
        out.lines()
            .filter_map(|l| {
                let mut w = l.split(' ');
                let id = w.next()?.parse().ok()?;
                let status = w.next()?.to_owned();
                let no_commit = w.next()? == "true";
                let done_at = w.next().filter(|s| *s != "-").map(str::to_owned);
                Some(TaskState { id, status, no_commit, done_at })
            })
            .collect()
    } else if paths.data.join("db").exists() {
        let db = stoolap::Database::open(&paths.dsn).map_err(|e| e.to_string())?;
        crate::store::task_states(&db, ids).map_err(|e| e.to_string())?
    } else {
        Vec::new()
    };
    Ok(list.into_iter().map(|t| (t.id, t)).collect())
}

/// `collab scratch [--clean] [DIR]`.
pub fn run(dir: &Path, clean: bool) -> io::Result<()> {
    let paths = Paths::near(dir)?;
    let report = report(&paths, Instant::now() + Duration::from_secs(120)).map_err(io::Error::other)?;
    let size = |s: Option<u64>| s.map_or_else(|| "not measured".to_owned(), scratch::bytes);
    if !clean || report.tasks_unavailable {
        println!("{}", space_report(&report.root, scratch::free_space(&report.root)));
        for r in &report.rows {
            let task = r.entry.task.map_or_else(|| "-".to_owned(), |id| id.to_string());
            let mark = if r.deletable { "  can delete" } else { "" };
            println!("{:<12} {:>6}  {:<22} {:>12}{mark}", r.entry.member, task, r.state, size(r.size));
        }
        if report.tasks_unavailable {
            let why = "Cannot read the task states. No scratch directories deleted.";
            println!("total {}", scratch::bytes(report.total()));
            if clean {
                return Err(io::Error::other(why));
            }
            println!("{why}");
        } else {
            println!("total {}; {} can be deleted: collab scratch --clean", scratch::bytes(report.total()), scratch::bytes(report.deletable()));
        }
        return Ok(());
    }
    let gone: Vec<&Row> = report.rows.iter().filter(|r| r.deletable).collect();
    if gone.is_empty() {
        println!("no scratch directory of a finished task");
        return Ok(());
    }
    println!("deleting the scratch of {} finished tasks, {}:", gone.len(), scratch::bytes(report.deletable()));
    for r in &gone {
        println!("  {} ({}, {})", r.entry.path.display(), r.state, size(r.size));
    }
    match delete(&report.root, gone, |ids| states(&paths, ids), |sha| merged(&paths.root, sha)) {
        0 => Ok(()),
        n => Err(io::Error::other(format!("{n} directories were not deleted"))),
    }
}

fn space_report(root: &Path, free: Option<scratch::FreeSpace>) -> String {
    let free = scratch::free_text(free);
    let projects = scratch::projects_text(root, true, Instant::now() + Duration::from_secs(10), || false);
    format!("scratch: {} ({free})\n{projects}", root.display())
}

/// Deletes `gone`, each only if its task can still go by the states read
/// now: the measure before took minutes, and a task reopened meanwhile
/// stays. States that cannot be read keep them all. Says the number not
/// deleted.
fn delete(root: &Path, gone: Vec<&Row>, now: impl FnOnce(&[i64]) -> Result<HashMap<i64, TaskState>, String>, merged: impl Fn(&str) -> bool) -> usize {
    let ids: Vec<i64> = gone.iter().filter_map(|r| r.entry.task).collect();
    let now = match now(&ids) {
        Ok(now) => now,
        Err(e) => {
            eprintln!("deleted none: cannot read the tasks again: {e}");
            return gone.len();
        }
    };
    let mut failed = 0;
    for r in gone {
        let (state, can) = state_of(r.entry.task.and_then(|id| now.get(&id)), &merged);
        if !can {
            failed += 1;
            eprintln!("kept {}: its task is {state} now", r.entry.path.display());
            continue;
        }
        // one that cannot go is said and the rest go on
        if let Err(e) = scratch::remove(root, &r.entry.path) {
            failed += 1;
            eprintln!("cannot delete {}: {e}", r.entry.path.display());
        }
    }
    failed
}

#[cfg(test)]
mod tests;
