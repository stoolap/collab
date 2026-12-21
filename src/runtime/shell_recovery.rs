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

//! Finish shell and job records left open by the previous run.

use crate::platform::proc::{Swept, recover_group};
use crate::store::Session;

/// What the member reads as the call's output.
fn note(swept: Swept) -> String {
    match swept {
            Swept::Stopped => "[collab] collab restarted while this command still ran, and stopped it. Check what it left before you run it again.".into(),
            Swept::Gone => "[collab] collab restarted after this command started; no process of it was left, so its result is unknown. Check the files and state before you run it again.".into(),
            Swept::Unknown(pgid) => format!(
                "[collab] collab restarted while this command may still run (process group {pgid}): it was not stopped, as it could not be proven this command. Check before you run it again."
            ),
            Swept::NoGroup => "[collab] collab restarted as this command started; whether it runs still is unknown. Check the files and state before you run it again.".into(),
        }
}

/// What the member reads of background job `id`, running `command`
/// into `output`, that collab stopped running under.
fn job_note(swept: Swept, id: &str, command: &str, output: &str) -> String {
    let command = command.trim().lines().next().unwrap_or_default();
    let command: String = command.chars().take(200).collect();
    let job = format!("Background job {id} (`{command}`, output in {output})");
    match swept {
        Swept::Stopped => {
            format!("[collab] {job} was stopped: collab ended unexpectedly while it ran, and stopped it at its next start. Run it again if you still need it.")
        }
        Swept::Gone => format!(
            "[collab] {job} has an unknown result: collab ended unexpectedly while it ran, and no process of it was left. Read its output file before you run it again."
        ),
        Swept::Unknown(pgid) => format!(
            "[collab] {job} may still run (process group {pgid}): collab ended unexpectedly, and the group could not be proven the job's, so it was not stopped. Check before you run it again."
        ),
        Swept::NoGroup => {
            format!("[collab] {job} has an unknown result: collab ended unexpectedly as it started. Check the files and state before you run it again.")
        }
    }
}

/// Every shell call kept as started, looked at and kept done with what the
/// member is to read; at collab's start, before members resume.
pub(crate) fn sweep(s: &Session) -> stoolap::Result<usize> {
    let mut open = Vec::new();
    s.calls_started("shell", &mut open)?;
    for (session, call, group) in &open {
        // not the command's own answer: the model reads it as an error
        s.call_done(session, call, &note(recover_group(*group)), true)?;
    }
    let shells = open.len();
    open.clear();
    // a background job collab died under: its end, which the member reads
    // as its next turn begins (`jobs::Jobs::load`)
    s.calls_started("job", &mut open)?;
    for (session, call, group) in &open {
        let swept = recover_group(*group);
        let (command, output) = s.job_of(session, call)?.unwrap_or_default();
        s.call_done(session, call, &job_note(swept, call, &command, &output), true)?;
    }
    Ok(shells + open.len())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::platform::proc::{
        recovery_tests::{alive, group},
        started_at,
    };

    #[test]
    fn collab_s_start_answers_each_command_it_died_under() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (leader, child) = group(dir.path());
        s.call_started("s", "running", "shell").unwrap();
        s.call_group("s", "running", leader as i64, started_at(leader as u32).unwrap()).unwrap();
        // died before its group was kept
        s.call_started("s", "ungrouped", "shell").unwrap();
        s.call_started("s", "done", "shell").unwrap();
        s.call_done("s", "done", "exit 0", false).unwrap();
        assert_eq!(sweep(&s).unwrap(), 2);
        assert!(!alive(-leader) && !alive(child));
        let output = |call| match s.call_of("s", call).unwrap() {
            Some(crate::store::Call::Done { text, .. }) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(output("running"), note(Swept::Stopped));
        assert_eq!(output("ungrouped"), note(Swept::NoGroup));
        assert_eq!(output("done"), "exit 0");
        assert_eq!(sweep(&s).unwrap(), 0);
    }
}
