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

//! The members' background jobs, as a member's restart names them before
//! it stops them.

use std::fmt::Write;
use std::time::{Duration, Instant};

use super::{Hub, cut, write_elapsed};
use crate::platform::lock_job::LockWait;

/// How long a member's second restart call goes on with the jobs its
/// first call named.
const CONFIRM: Duration = Duration::from_secs(10 * 60);

/// The most cells of a job's name.
const NAME: usize = 60;

/// A job a member runs in the background.
pub(crate) struct RunningJob {
    pub(crate) owner: String,
    pub(crate) id: String,
    /// `job_name` of its summary.
    pub(crate) name: String,
    pub(crate) since: Instant,
    pub(crate) lock: Option<LockWait>,
}

#[derive(Default)]
pub(super) struct Jobs {
    running: Vec<RunningJob>,
    refused: Vec<Refused>,
}

/// A member whose restart was refused, and the jobs it was shown.
struct Refused {
    caller: String,
    at: Instant,
    /// Each one's owner and id.
    shown: Vec<(String, String)>,
}

/// A job's summary as members read it: masked before the cut, so no part
/// of a known secret stays. Never its whole command.
pub(crate) fn job_name(summary: &str) -> String {
    cut(crate::text::secrets::mask(summary).trim().lines().next().unwrap_or_default(), NAME)
}

impl Hub {
    pub(crate) fn set_jobs(&self, running: Vec<RunningJob>) {
        self.lock().jobs.running = running;
    }

    /// Why `caller`'s restart does not start yet: it stops jobs of other
    /// members that `caller` was not shown. None: it goes on.
    pub(crate) fn restart_stops(&self, caller: &str, now: Instant) -> Option<String> {
        let mut st = self.lock();
        let Jobs { running, refused } = &mut st.jobs;
        refused.retain(|r| now.saturating_duration_since(r.at) < CONFIRM);
        let seen = refused.iter().position(|r| r.caller == caller).map(|at| refused.swap_remove(at).shown).unwrap_or_default();
        let others: Vec<&RunningJob> = running.iter().filter(|j| j.owner != caller).collect();
        if others.iter().all(|j| seen.iter().any(|(owner, id)| *owner == j.owner && *id == j.id)) {
            return None;
        }
        let mut out = "Not restarted. A restart stops these background jobs of other members:".to_owned();
        for j in &others {
            let _ = write!(out, "\n- @{}, ", j.owner);
            write_elapsed(&mut out, now.saturating_duration_since(j.since));
            if let Some(lock) = j.lock.as_ref().filter(|l| l.waiting()) {
                let _ = write!(out, ", waiting for lock {}", lock.name);
            }
            let _ = write!(out, ": {}", j.name);
        }
        out.push_str("\nCall restart again within 10 minutes to go on. Else wait for the jobs to end.");
        let shown = others.iter().map(|j| (j.owner.clone(), j.id.clone())).collect();
        refused.push(Refused { caller: caller.to_owned(), at: now, shown });
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Session;

    fn hub() -> Hub {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        Hub::new(Session::new(db).unwrap()).unwrap()
    }

    fn job(owner: &str, id: &str, summary: &str, since: Instant, lock: Option<LockWait>) -> RunningJob {
        RunningJob { owner: owner.into(), id: id.into(), name: job_name(summary), since, lock }
    }

    #[test]
    fn a_restart_is_refused_once_with_the_other_members_jobs() {
        let hub = hub();
        let begun = Instant::now();
        let now = begun + Duration::from_secs(35 * 60);
        // no job, or its own only: it goes on
        assert_eq!(hub.restart_stops("ann", now), None);
        hub.set_jobs(vec![job("ann", "b1", "own", begun, None)]);
        assert_eq!(hub.restart_stops("ann", now), None);
        let jobs = || {
            vec![
                job("ann", "b1", "own", begun, None),
                job("bob", "b2", "Windows build", begun, None),
                job("cat", "b3", "collab lock win -- sh run.sh", begun, Some(LockWait::test("win", true))),
                job("cat", "b4", "collab lock mac -- sh run.sh", begun, Some(LockWait::test("mac", false))),
            ]
        };
        hub.set_jobs(jobs());
        assert_eq!(
            hub.restart_stops("ann", now).as_deref(),
            Some(
                "Not restarted. A restart stops these background jobs of other members:\n\
                 - @bob, 35m: Windows build\n\
                 - @cat, 35m, waiting for lock win: collab lock win -- sh run.sh\n\
                 - @cat, 35m: collab lock mac -- sh run.sh\n\
                 Call restart again within 10 minutes to go on. Else wait for the jobs to end."
            )
        );
        // another member was shown nothing
        assert!(hub.restart_stops("cat", now).is_some_and(|t| t.contains("@ann, 35m: own") && !t.contains("@cat")));
        // ann's second call goes on, once
        assert_eq!(hub.restart_stops("ann", now + Duration::from_secs(599)), None);
        assert!(hub.restart_stops("ann", now + Duration::from_secs(599)).is_some());
        // a call after ten minutes is a first one again
        assert!(hub.restart_stops("ann", now + Duration::from_secs(1200)).is_some());
        // a job that began meanwhile is shown first; one that ended is not missed
        let mut more = jobs();
        more.remove(1);
        more.push(job("dan", "b1", "New measurement", now, None));
        hub.set_jobs(more);
        let again = hub.restart_stops("ann", now + Duration::from_secs(1201)).unwrap();
        assert!(again.contains("- @dan, 20m: New measurement") && !again.contains("@bob"), "{again}");
        assert_eq!(hub.restart_stops("ann", now + Duration::from_secs(1202)), None);
    }

    #[test]
    fn a_job_s_name_is_masked_before_it_is_cut() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let name = job_name(&format!("curl -H 'Authorization: Bearer {token}' https://example.invalid/a/long/path/to/cut\nsecond line"));
        assert!(!name.contains("ghp_a1B2") && name.contains("[secret]") && !name.contains("second"), "{name}");
        // the token crosses the cut
        let name = job_name(&format!("{} {token}", "x".repeat(50)));
        assert!(!name.contains("a1B2") && name.chars().count() <= NAME + 1, "{name}");
    }
}
