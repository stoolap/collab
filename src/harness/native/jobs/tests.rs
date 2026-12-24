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

use super::*;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver};

use serde_json::value::RawValue;

use crate::platform::capture::TAIL;

struct Fixture {
    jobs: Jobs,
    rx: Receiver<(usize, AgentEvent)>,
    db: stoolap::Database,
    out: tempfile::TempDir,
    work: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let out = tempfile::tempdir().unwrap();
    let (jobs, rx) = on(&db, out.path(), "s");
    Fixture { jobs, rx, db, out, work: tempfile::tempdir().unwrap() }
}

/// A member's jobs over `db` in `session`, as a start (or a restart)
/// makes them.
fn on(db: &stoolap::Database, out: &Path, session: &str) -> (Jobs, Receiver<(usize, AgentEvent)>) {
    let (tx, rx) = mpsc::channel();
    (Jobs::new(0, tx, Session::new(db.clone()).unwrap(), session, Some(out.to_path_buf())), rx)
}

impl Fixture {
    fn store(&self) -> Session {
        Session::new(self.db.clone()).unwrap()
    }

    fn start(&self, command: &str, limit: Duration) -> (String, PathBuf) {
        self.jobs.start(command, self.work.path(), Env::default(), limit, &AtomicBool::new(false)).unwrap()
    }

    /// A job started by a turn `stopped` or not; why not, if none.
    fn try_start(&self, stopped: bool) -> Result<(String, PathBuf), String> {
        self.jobs.start(GROUP, self.work.path(), Env::default(), Duration::from_secs(300), &AtomicBool::new(stopped))
    }

    /// The events up to the next job's end; panics if none comes.
    fn ended(&self) -> Vec<AgentEvent> {
        let mut seen = Vec::new();
        loop {
            let (_, e) = self.rx.recv_timeout(Duration::from_secs(40)).expect("no job ended");
            if matches!(e, AgentEvent::JobEnded) {
                return seen;
            }
            seen.push(e);
        }
    }

    /// The one end that waits, taken.
    fn one(&self) -> Ended {
        let mut ended = self.jobs.take();
        assert_eq!(ended.len(), 1, "{ended:?}");
        ended.remove(0)
    }
}

fn item() -> Box<RawValue> {
    RawValue::from_string(r#"{"role":"user","content":"ends"}"#.into()).unwrap()
}

/// Whether `kill(target, 0)` finds a process: `-pgid` a group. A killed
/// process is gone once reaped, so this waits a little.
fn alive(target: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        // SAFETY: signal 0 only asks whether the target exists
        let found = unsafe { libc::kill(target, 0) } == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
        if !found || Instant::now() >= deadline {
            return found;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The leader's pid (its group) and its background child's, as the
/// command wrote them to `f`.
fn pids(f: &Path) -> (i32, i32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let s = std::fs::read_to_string(f).unwrap_or_default();
        if let Some((a, b)) = s.trim().split_once(' ') {
            return (a.parse().unwrap(), b.parse().unwrap());
        }
        assert!(Instant::now() < deadline, "the command never wrote its pids");
        std::thread::sleep(Duration::from_millis(20));
    }
}

const GROUP: &str = "sleep 300 & echo $$ $! > pids; sleep 300";

#[test]
fn job_status_is_scoped_and_does_not_consume_the_end() {
    let f = fixture();
    let stop = AtomicBool::new(false);
    let (id, path) = f.start("printf 'one\n'; printf 'two\n' >&2; printf three; exit 3", Duration::from_secs(5));
    f.ended();
    let (other, _) = on(&f.db, f.out.path(), "another-member");
    let foreign = other.status(&id, None, &stop).unwrap_err();
    assert_eq!(foreign, other.status(&id, Some(1), &stop).unwrap_err());
    assert!(foreign.contains("no background job"));
    let shown = f.jobs.status(&id, Some(2), &stop).unwrap();
    assert!(shown.contains("Ended. Exit code: 3. Elapsed:"), "{shown}");
    assert!(shown.contains("Lines in file: 3.\ntwo\nthree"), "{shown}");
    assert_eq!(f.one().id, id);
    f.store().items_add_told("s", &[item()], &[&id]).unwrap();
    let (resumed, _) = on(&f.db, f.out.path(), "s");
    assert_eq!(resumed.status(&id, Some(2), &stop).unwrap(), shown);
    std::fs::remove_file(path).unwrap();
    assert!(resumed.status(&id, None, &stop).unwrap().contains("Log unavailable"));
}

#[test]
fn job_status_distinguishes_running_success_stopped_and_timeout() {
    let f = fixture();
    let stop = AtomicBool::new(false);
    let (id, _) = f.start("sleep 30", Duration::from_secs(60));
    assert!(f.jobs.status(&id, None, &stop).unwrap().contains("Running. Elapsed:"));
    f.jobs.stop(&id, Why::Member).unwrap();
    f.ended();
    assert!(f.jobs.status(&id, None, &stop).unwrap().contains("Stopped. Elapsed:"));
    let (id, _) = f.start("sleep 30", Duration::from_millis(25));
    f.ended();
    assert!(f.jobs.status(&id, None, &stop).unwrap().contains("Timed out. Limit: 25 ms. Elapsed:"));
    let (id, _) = f.start("printf 'done\n'", Duration::from_secs(5));
    f.ended();
    let shown = f.jobs.status(&id, None, &stop).unwrap();
    assert!(shown.contains("Ended. Exit code: 0.") && shown.ends_with("Lines in file: 1.\ndone\n"), "{shown}");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn lock_job_fixture() {
    let Ok(script) = std::env::var("LOCK_JOB_FIXTURE") else { return };
    let argv = ["example", "--", "sh", "-c", &script].map(std::ffi::OsString::from);
    crate::cli::locks::run(&argv).unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn held_lock_does_not_charge_its_wait_and_remains_cancellable() {
    struct Holder(Child);
    impl Drop for Holder {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn command(f: &Fixture, script: &str) -> std::process::Command {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        let test = concat!(module_path!(), "::lock_job_fixture").strip_prefix("collab::").unwrap();
        cmd.args(["--exact", test, "--nocapture"]).env("COLLAB_HOME", f.work.path().join("home")).env("LOCK_JOB_FIXTURE", script).current_dir(f.work.path());
        cmd
    }
    fn until(mut check: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !check() {
            assert!(Instant::now() < end, "fixture did not reach the expected state");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let f = fixture();
    let stop = AtomicBool::new(false);
    let limit = Duration::from_millis(750);
    let mut holder = Holder(command(&f, "touch holder; exec sleep 30").stdout(Stdio::null()).spawn().unwrap());
    until(|| f.work.path().join("holder").exists());
    let wait = || {
        let mut cmd = command(&f, "touch ran; exec sleep 30");
        let watch = lock_wait::Wait::attach(&mut cmd).unwrap();
        let (id, _) = f.jobs.start_command("collab lock example -- sh", f.work.path(), limit, &stop, (cmd, watch, true)).unwrap();
        until(|| f.jobs.status(&id, None, &stop).is_ok_and(|s| s.contains("Waiting for lock.")));
        id
    };

    let id = wait();
    f.jobs.stop(&id, Why::Member).unwrap();
    f.ended();
    assert!(f.one().text.contains("you stopped it"));
    let id = wait();
    std::thread::sleep(limit + Duration::from_millis(100));
    assert!(f.jobs.status(&id, None, &stop).unwrap().contains("Waiting for lock."));
    assert!(!f.work.path().join("ran").exists());
    holder.0.kill().unwrap();
    holder.0.wait().unwrap();
    let released = Instant::now();
    f.ended();
    assert!(released.elapsed() >= limit);
    assert!(f.work.path().join("ran").exists());
    let text = f.one().text;
    assert!(text.contains("Lock wait:") && text.contains("Run time:"), "{text}");

    let _holder = Holder(command(&f, "touch holder-again; exec sleep 30").stdout(Stdio::null()).spawn().unwrap());
    until(|| f.work.path().join("holder-again").exists());
    std::fs::remove_file(f.work.path().join("ran")).unwrap();
    let id = wait();
    f.jobs.stop_all();
    assert!(f.jobs.join());
    assert!(f.jobs.status(&id, None, &stop).unwrap().contains("Stopped."));
    assert!(!f.work.path().join("ran").exists());
}

#[test]
fn printing_lock_messages_does_not_suspend_the_job_timeout() {
    let f = fixture();
    f.start("printf 'W\\nWaits for lock example: held by fake.\\n'; sleep 30", Duration::from_millis(100));
    f.ended();
    assert!(f.one().text.contains("it reached its time limit"));
}

#[test]
fn stop_interrupts_job_status_before_it_starts_and_while_waiting_on_jobs() {
    let f = fixture();
    let stop = AtomicBool::new(true);
    assert!(f.jobs.status("b123456", None, &stop).unwrap_err().contains("stopped the turn"));
    stop.store(false, Ordering::Release);
    std::thread::scope(|scope| {
        let held = lock(&f.jobs.0.running);
        let (tx, rx) = mpsc::channel();
        let (jobs, stop) = (&f.jobs, &stop);
        scope.spawn(move || tx.send(jobs.status("b123456", None, stop)).unwrap());
        std::thread::sleep(Duration::from_millis(20));
        stop.store(true, Ordering::Release);
        let result = rx.recv_timeout(Duration::from_secs(1));
        drop(held);
        assert!(result.unwrap().unwrap_err().contains("stopped the turn"));
    });
}

#[test]
fn a_job_returns_at_once_and_its_end_is_read_once() {
    let f = fixture();
    let command = "echo one; sleep 0.3; echo two; exit 3";
    let begun = Instant::now();
    let (id, path) = f.start(command, Duration::from_secs(30));
    assert!(begun.elapsed() < Duration::from_millis(250), "{:?}", begun.elapsed());
    assert!(id.starts_with('b') && id.len() == 7, "{id}");
    assert_eq!(path, f.out.path().join(format!("{id}.log")));
    // the screen lists it as it starts, and not once it ended
    let seen = f.ended();
    assert!(matches!(&seen[0], AgentEvent::NativeJobs(l) if matches!(&l[..], [job]
        if job.id == id && job.label == command && job.source.command == command && job.source.path == path)));
    assert!(matches!(seen.last(), Some(AgentEvent::JobFinished {
        id: ended, result: JobResult::Finished { outcome: JobOutcome::Failed, exit_code: Some(3), log }, jobs
    }) if *ended == id && jobs.is_empty() && log == "one\ntwo\n"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
    let ended = f.one();
    assert_eq!(
        ended.text,
        format!("[collab] Background job {id} (`{command}`) ended with exit code 3 after 0s. The last lines of {}:\none\ntwo", path.display())
    );
    // kept done before any turn reads it: a restart would tell it
    let s = f.store();
    assert_eq!(s.jobs_untold("s").unwrap(), [(id.clone(), ended.text.clone())]);
    // a turn keeps it read with its item: no turn and no restart tells it again
    let ended = vec![ended];
    s.items_add_told("s", &[item()], &ids(&ended)).unwrap();
    f.jobs.settle(ended);
    assert!(s.jobs_untold("s").unwrap().is_empty());
    assert!(f.jobs.take().is_empty());
    assert!(!f.jobs.load());
    assert!(path.exists(), "a read job's file goes only past the newest few");
}

#[test]
fn an_end_a_turn_could_not_keep_waits_for_the_next() {
    let f = fixture();
    let (id, _) = f.start("true", Duration::from_secs(30));
    f.ended();
    // the turn took it, then /stop or a failed write kept nothing
    let taken = f.jobs.take();
    f.jobs.settle(taken);
    let again = f.one();
    assert_eq!(again.id, id);
    // a later end waits after it
    f.jobs.put_back(vec![again]);
    let (later, _) = f.start("true", Duration::from_secs(30));
    f.ended();
    assert_eq!(f.jobs.take().iter().map(|e| e.id.clone()).collect::<Vec<_>>(), [id, later]);
}

#[test]
fn the_last_lines_come_from_the_command_s_end_past_the_file_s_limit() {
    let f = fixture();
    let over = FILE_MAX + (1 << 20);
    let (_, path) = f.start(&format!("head -c {over} /dev/zero | tr '\\0' a; echo; seq 1 50"), Duration::from_secs(60));
    f.ended();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), FILE_MAX);
    let text = f.one().text;
    let numbers: Vec<String> = (11..=50).map(|n| n.to_string()).collect();
    let note = format!("[The file stopped at {} MB; these lines are the command's last.]", FILE_MAX >> 20);
    assert!(text.ends_with(&format!(":\n{}\n{note}", numbers.join("\n"))), "{}", &text[text.len().saturating_sub(400)..]);
    assert!(!text.contains("aaa"), "a cut line was shown");
}

#[test]
fn a_fifth_job_is_refused_and_the_four_run_on() {
    let f = fixture();
    for _ in 0..MOST {
        f.start("sleep 300", Duration::from_secs(300));
    }
    let refused = f.try_start(false).unwrap_err();
    assert_eq!(refused, "4 background jobs run already. Stop one with stop_job, or wait for one to end.");
    assert_eq!(lock(&f.jobs.0.running).len(), MOST);
    f.jobs.stop_all();
}

#[test]
fn each_stop_ends_the_job_s_whole_group_and_says_who_stopped_it() {
    for (why, said) in
        [(Some(Why::Member), "you stopped it with stop_job."), (Some(Why::Person), "the person stopped it."), (None, "it reached its time limit.")]
    {
        let f = fixture();
        let limit = if why.is_some() { Duration::from_secs(300) } else { Duration::from_secs(1) };
        let (id, _) = f.start(GROUP, limit);
        let (leader, child) = pids(&f.work.path().join("pids"));
        if let Some(why) = why {
            f.jobs.stop(&id, why).unwrap();
        }
        f.ended();
        assert!(!alive(-leader), "group {leader} lives on");
        assert!(!alive(child), "its background child {child} lives on");
        let text = f.one().text;
        assert!(text.starts_with(&format!("[collab] Background job {id} (`{GROUP}`) was stopped after ")), "{text}");
        assert!(text.contains(said), "{text}");
        assert!(f.jobs.stop(&id, Why::Member).unwrap_err().contains("no background job"));
    }
}

#[test]
fn a_member_s_end_keeps_each_job_stopped_before_its_group_ends() {
    let f = fixture();
    let (id, path) = f.start(GROUP, Duration::from_secs(300));
    let (leader, child) = pids(&f.work.path().join("pids"));
    f.jobs.stop_all();
    // kept before stop_all returned, the group's end after
    let kept = f.store().jobs_untold("s").unwrap();
    assert_eq!(kept.len(), 1);
    assert!(kept[0].1.contains("collab closed or restarted while it ran. Run it again if you still need it."), "{kept:?}");
    assert!(!alive(-leader) && !alive(child));
    // the member is ending: its screen gets no end, its inbox none
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Ok((_, e)) = f.rx.recv_timeout(Duration::from_millis(100)) {
            assert!(matches!(e, AgentEvent::NativeJobs(_) | AgentEvent::JobFinished { result: JobResult::Stopped, .. }), "the member must not wake");
        }
    }
    assert!(f.jobs.take().is_empty());
    // its next start reads it, once
    let (restarted, _rx) = on(&f.db, f.out.path(), "s");
    assert!(restarted.load());
    let ended = restarted.take();
    assert_eq!((ended.len(), &*ended[0].id, &*ended[0].text), (1, &*id, &*kept[0].1));
    assert_eq!(ended[0].path, path);
}

#[test]
fn collab_s_start_answers_a_job_it_died_under_naming_its_command() {
    let f = fixture();
    let s = f.store();
    // a job's group as collab left it: kept started, its leader alive
    let mut c = std::process::Command::new("sh");
    c.arg("-c").arg("sleep 300 & echo $$ $! > pids; wait").current_dir(f.work.path());
    let mut leader = proc::spawn_group(&mut c).unwrap();
    let (pid, child) = pids(&f.work.path().join("pids"));
    s.job_started("s", "b123456", "cargo nextest run\n--all", "/tmp/x/b123456.log").unwrap();
    s.call_group("s", "b123456", i64::from(pid), proc::started_at(pid as u32).unwrap()).unwrap();
    // one collab died under as it started
    s.job_started("s", "b654321", "make", "/tmp/x/b654321.log").unwrap();
    assert_eq!(crate::runtime::shell_recovery::sweep(&s).unwrap(), 2);
    let _ = leader.wait();
    assert!(!alive(-pid) && !alive(child));
    let untold = s.jobs_untold("s").unwrap();
    assert_eq!(
        untold[0].1,
        "[collab] Background job b123456 (`cargo nextest run`, output in /tmp/x/b123456.log) was stopped: collab ended unexpectedly while it ran, and stopped it at its next start. Run it again if you still need it."
    );
    assert!(untold[1].1.starts_with("[collab] Background job b654321 (`make`, output in /tmp/x/b654321.log) has an unknown result"), "{untold:?}");
    // the command does not run again: the member reads the notes
    assert!(f.jobs.load());
    assert_eq!(f.jobs.take().len(), 2);
    assert_eq!(crate::runtime::shell_recovery::sweep(&s).unwrap(), 0);
}

#[test]
fn a_restarted_member_s_jobs_take_new_ids_and_leave_the_old_files() {
    let f = fixture();
    let (first, path) = f.start("echo first", Duration::from_secs(30));
    f.ended();
    let (restarted, rx) = on(&f.db, f.out.path(), "s");
    let (second, _) = restarted.start("echo second", f.work.path(), Default::default(), Duration::from_secs(30), &AtomicBool::new(false)).unwrap();
    while !matches!(rx.recv_timeout(Duration::from_secs(20)).unwrap().1, AgentEvent::JobEnded) {}
    assert_ne!(first, second);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "first\n");
    let ids: std::collections::HashSet<String> = (0..2000).map(|_| new_id()).collect();
    assert!(ids.len() > 1990, "{} of 2000 ids differ", ids.len());
}

#[test]
fn a_start_keeps_the_files_of_ends_not_read_and_the_newest_others() {
    let f = fixture();
    let s = f.store();
    for n in 0..12 {
        let file = f.out.path().join(format!("b{n:06}.log"));
        std::fs::write(&file, "x").unwrap();
        let at = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + n);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(at).unwrap();
    }
    // the oldest: its end not read yet
    s.job_started("s", "b000000", "true", "").unwrap();
    s.call_done("s", "b000000", "[collab] ended", false).unwrap();
    assert!(f.jobs.load());
    let left = |f: &Fixture| {
        let mut left: Vec<String> = std::fs::read_dir(f.out.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        left
    };
    let mut kept = vec!["b000000.log".to_owned()];
    kept.extend((4..12).map(|n| format!("b{n:06}.log")));
    assert_eq!(left(&f), kept);
    // the eight left count as read: an end read now takes the oldest's place
    let waiting = f.jobs.take();
    s.items_add_told("s", &[item()], &ids(&waiting)).unwrap();
    f.jobs.settle(waiting);
    let (id, _) = f.start("true", Duration::from_secs(30));
    f.ended();
    let ended = f.jobs.take();
    s.items_add_told("s", &[item()], &ids(&ended)).unwrap();
    f.jobs.settle(ended);
    let mut kept: Vec<String> = (6..12).map(|n| format!("b{n:06}.log")).collect();
    kept.push(format!("{id}.log"));
    kept.push("b000000.log".to_owned());
    kept.sort();
    assert_eq!(left(&f), kept, "eight read files at most");
}

#[test]
fn a_turn_s_stop_leaves_a_job_running_and_the_card_s_stop_ends_it() {
    let f = fixture();
    let live = Arc::new(super::super::run::Live::default());
    let _ = live.jobs.set(f.jobs.clone());
    let (cmds, _cmds) = mpsc::channel();
    let (answers, _answers) = mpsc::channel();
    let new = || Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cut = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let mut h = super::super::thread::Handle::new(cmds, answers, new(), new(), cut, live, std::thread::spawn(|| {}));
    let (id, _) = f.start(GROUP, Duration::from_secs(300));
    let (leader, _) = pids(&f.work.path().join("pids"));
    // /stop ends the turn, as Claude Code's does: the job runs on
    crate::harness::Harness::interrupt(&mut h).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(alive(-leader));
    assert!(f.jobs.take().is_empty());
    crate::harness::Harness::stop_job(&mut h, &id).unwrap();
    f.ended();
    assert!(!alive(-leader));
    assert!(f.one().text.contains("the person stopped it."));
    // the member's end stops what runs then
    let (_, _) = f.start(GROUP, Duration::from_secs(300));
    let (leader, _) = pids(&f.work.path().join("pids"));
    crate::harness::Harness::kill(&mut h);
    assert!(!alive(-leader));
    assert!(f.store().jobs_untold("s").unwrap().iter().any(|(_, t)| t.contains("collab closed or restarted")));
    // a turn's call that comes after the end starts none
    assert_eq!(f.try_start(false).unwrap_err(), "collab is ending this member, so the job did not start.");
}

/// A member that ends, or a turn the person stopped before its call ran,
/// starts no process: no file, no row, no screen's list.
#[test]
fn an_ended_member_or_a_stopped_turn_starts_no_job() {
    let f = fixture();
    assert_eq!(f.try_start(true).unwrap_err(), "the person stopped the turn, so the job did not start.");
    f.jobs.stop_all();
    assert_eq!(f.try_start(false).unwrap_err(), "collab is ending this member, so the job did not start.");
    assert_eq!(std::fs::read_dir(f.out.path()).unwrap().count(), 0);
    assert!(!f.work.path().join("pids").exists(), "the command ran");
    let mut open = Vec::new();
    f.store().calls_started("job", &mut open).unwrap();
    assert!(open.is_empty() && f.store().jobs_untold("s").unwrap().is_empty());
    assert!(f.rx.try_recv().is_err());
}

/// A credential's compaction moves the conversation to a new session as a
/// job runs: its end is the new session's, read once, there and after a
/// restart; nothing runs again. An end told in the old session before the
/// move stays read, and the next end is told in the new one.
#[test]
fn a_job_a_compaction_moved_ends_once_in_the_new_session() {
    use crate::openai_accounting::Route;
    let f = fixture();
    let s = f.store();
    s.save_session("ann", "s", None).unwrap();
    s.prompt_set("s", "Work.", None).unwrap();
    let usage = crate::openai_accounting::Usage::default();
    // the compaction's request, kept as its summary is not yet
    let done = crate::store::Ended { usage: &usage, status: Some(200), error: Some("unkept"), tries: 1, ms: 1 };
    let row = crate::store::Request { name: "ann", session: "s", turn: 1, seq: 1, kind: "transition", model: "gpt-5.4", effort: None };
    let row = s.request_add_on(&row, &done, Route::Api).unwrap();
    // an end the turn told in the old session, then the request rotates
    let (early, _) = f.start("echo early", Duration::from_secs(30));
    f.ended();
    let told = f.jobs.take();
    assert_eq!(told.iter().map(|e| &*e.id).collect::<Vec<_>>(), [&*early]);
    s.items_add_told("s", &[item()], &ids(&told)).unwrap();
    // one ended, not yet read
    let (unread, _) = f.start("echo unread", Duration::from_secs(30));
    f.ended();
    let (late, _) = f.start("sleep 0.5; echo late", Duration::from_secs(30));
    let (running, _) = f.start(GROUP, Duration::from_secs(300));
    let summary = [item()];
    f.jobs.moving("s2", || s.rotate_openai_session("ann", "s", "s2", &summary, ("Work.", "[]"), row, Route::Api, &AtomicBool::new(false))).unwrap();
    // each job is in the new session as it was: leaving the old one told
    // none of them
    assert_eq!(s.jobs_untold("s2").unwrap().iter().map(|(id, _)| &**id).collect::<Vec<_>>(), [&*unread]);
    assert!(s.calls_started_in("s2").unwrap().iter().any(|(id, _)| *id == running));
    assert!(s.calls_started_in("s").unwrap().is_empty() && s.jobs_untold("s").unwrap().is_empty());
    f.jobs.settle(told);
    f.ended();
    let ended = f.jobs.take();
    assert_eq!(ended.iter().map(|e| &*e.id).collect::<Vec<_>>(), [&*unread, &*late], "the end told before the move waits again");
    assert_eq!(s.jobs_untold("s2").unwrap().len(), 2);
    s.items_add_told("s2", &[item()], &ids(&ended)).unwrap();
    f.jobs.settle(ended);
    assert!(f.jobs.take().is_empty());
    // collab restarts: the job that ran is the new session's to read, once
    f.jobs.stop_all();
    assert!(s.jobs_untold("s").unwrap().is_empty());
    let (restarted, _rx) = on(&f.db, f.out.path(), "s2");
    assert!(restarted.load());
    let ended = restarted.take();
    assert_eq!(ended.iter().map(|e| &*e.id).collect::<Vec<_>>(), [&*running]);
    assert!(ended[0].text.contains("collab closed or restarted"));
    assert_eq!(crate::runtime::shell_recovery::sweep(&s).unwrap(), 0, "nothing is left to answer again");
}

/// An end the store could not keep done is still read once: its row goes
/// told from started, and no restart's sweep says it ended again. A job
/// the session does not keep adds nothing; a store that cannot say which
/// ids are taken refuses the start at once.
#[test]
fn an_end_the_store_did_not_keep_is_read_once_and_a_failing_store_starts_none() {
    let f = fixture();
    let s = f.store();
    s.job_started("s", "b000001", "make", "/tmp/x/b000001.log").unwrap();
    f.jobs.put_back(vec![Ended { id: "b000001".into(), text: "[collab] ended".into(), path: PathBuf::new() }]);
    let ended = f.jobs.take();
    s.items_add_told("s", &[item()], &ids(&ended)).unwrap();
    f.jobs.settle(ended);
    assert!(f.jobs.take().is_empty());
    assert_eq!(crate::runtime::shell_recovery::sweep(&s).unwrap(), 0);
    let mut items = Vec::new();
    s.items_of("s", &mut items).unwrap();
    assert!(s.items_add_told("s", &[item()], &["b999999"]).is_err());
    let mut after = Vec::new();
    s.items_of("s", &mut after).unwrap();
    assert_eq!(after.len(), items.len(), "an item was added with no job kept");
    // the reopened store fails: the start says so, and runs nothing
    s.exec("DROP TABLE calls").unwrap();
    let begun = Instant::now();
    assert!(f.try_start(false).unwrap_err().starts_with("collab cannot read its calls"));
    assert!(begun.elapsed() < Duration::from_secs(5));
    assert!(!f.work.path().join("pids").exists());
}

/// The last bytes may hold no line's start: a line longer than them
/// shows its end, marked cut, with or without a line break after it.
#[test]
fn a_line_longer_than_the_kept_end_shows_its_end_marked_cut() {
    let path = Path::new("/tmp/x/b1.log");
    for end in ["", "\n"] {
        let mut tail = Tail { total: 10_000, ..Tail::default() };
        tail.last.extend(std::iter::repeat_n(b'a', TAIL - end.len()).chain(end.bytes()));
        let (text, _) = said("b1", "gen", path, End::Exited(Some(0)), Duration::ZERO, None, &tail);
        assert!(text.ends_with(&format!(":\n…{}", "a".repeat(TAIL - end.len()))), "{end:?}: {}", &text[..200]);
    }
    let f = fixture();
    f.start("head -c 10000 /dev/zero | tr '\\0' a", Duration::from_secs(30));
    f.ended();
    let text = f.one().text;
    assert!(text.ends_with(&format!("…{}", "a".repeat(TAIL))), "{}", &text[..300]);
}

/// Runs `command` in the foreground as call `call` of session "s", as a
/// member's turn does, its move asked `after` it starts: the command
/// still running.
fn held(f: &Fixture, call: &str, command: &str, after: Duration) -> Held {
    held_to(f, call, command, after, f.jobs.open())
}

/// `held`, its output's file opened by `open`.
fn held_to(f: &Fixture, call: &str, command: &str, after: Duration, open: crate::platform::capture::Open) -> Held {
    use super::super::shell;
    let s = f.store();
    s.call_started("s", call, "shell").unwrap();
    let asked = Arc::new(AtomicBool::new(false));
    let setter = {
        let asked = asked.clone();
        std::thread::spawn(move || {
            std::thread::sleep(after);
            asked.store(true, Ordering::SeqCst);
        })
    };
    let moving = shell::Move { asked: &asked, open };
    let ran = shell::run_moving(command, f.work.path(), Env::default(), Duration::from_secs(60), &AtomicBool::new(false), Some(moving), |pid| {
        s.call_group("s", call, i64::from(pid), proc::started_at(pid).unwrap()).map_err(|e| io::Error::other(e.to_string()))
    })
    .unwrap();
    setter.join().unwrap();
    assert_eq!(ran.end, shell::End::Handed, "{}", ran.output);
    ran.held.unwrap()
}

/// A command that has ended when its move is asked: its exit and the move
/// are both ready at the first look. It gives its usual result only: no
/// job, no job end, no file.
#[test]
fn a_command_ended_as_its_move_is_asked_gives_its_usual_result_only() {
    use super::super::shell;
    let f = fixture();
    let s = f.store();
    s.call_started("s", "c1", "shell").unwrap();
    let asked = AtomicBool::new(true);
    let moving = shell::Move { asked: &asked, open: f.jobs.open() };
    // the hook below waits before the reader starts: the output fits the pipe
    let command = "printf done";
    let ran = shell::run_moving(command, f.work.path(), Env::default(), Duration::from_secs(60), &AtomicBool::new(false), Some(moving), |pid| {
        // waits for its exit without taking it, so the watch sees it first
        // SAFETY: a zeroed siginfo_t is valid for waitid to fill
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: pid is this process's child; WNOWAIT leaves it to reap
        if unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) } != 0 {
            return Err(io::Error::last_os_error());
        }
        s.call_group("s", "c1", i64::from(pid), 0).map_err(|e| io::Error::other(e.to_string()))
    })
    .unwrap();
    assert_eq!(ran.end, shell::End::Exited(Some(0)));
    assert!(ran.held.is_none());
    assert_eq!(ran.output, "done");
    assert!(f.jobs.take().is_empty());
    assert!(f.rx.recv_timeout(Duration::from_millis(300)).is_err(), "a job event came");
    assert_eq!(std::fs::read_dir(f.out.path()).unwrap().count(), 0, "a file was left");
}

/// A file that fails its first write after the job is kept: the job keeps
/// its file, and its end tells the error and shows the command's last
/// lines.
#[test]
fn a_moved_job_whose_file_fails_a_write_keeps_it_and_tells_why() {
    let f = fixture();
    let path = f.out.path().join("b00000a.log");
    let at = path.clone();
    let open: crate::platform::capture::Open = Box::new(move || {
        std::fs::write(&at, b"")?;
        // opened to read only: the write after the move fails
        Ok(crate::platform::capture::Written::new(std::fs::File::open(&at)?, at, 1 << 20))
    });
    let command = "sleep 0.3; echo late";
    let held = held_to(&f, "c1", command, Duration::ZERO, open);
    let (id, moved_to) = adopt(&f, "c1", command, held);
    assert_eq!((id.as_str(), &moved_to), ("b00000a", &path));
    f.ended();
    let end = f.one();
    assert!(path.exists(), "the job's file was removed");
    assert!(end.text.contains("ended with exit code 0") && end.text.contains("late"), "{}", end.text);
    assert!(end.text.contains("could not write") && end.text.contains("b00000a.log"), "{}", end.text);
}

fn adopt(f: &Fixture, call: &str, command: &str, held: Held) -> (String, PathBuf) {
    f.jobs.adopt(call, command, held, Instant::now(), Duration::from_secs(60), &AtomicBool::new(false)).map_err(|(why, _)| why).unwrap()
}

/// A command that writes all the time, moved before its first byte, near
/// and well past the 64 KB a foreground call keeps: its job's file holds
/// each line once, in order, from the first; the call keeps one result.
#[test]
fn a_moved_command_s_file_holds_every_byte_once_from_its_start() {
    // about 3 MB, written in about half a second (in 10 s on a slow
    // machine): 64 KB is past in about 10 ms
    const LINES: usize = 500_000;
    let writer = format!("i=0; while [ $i -lt {LINES} ]; do i=$((i+1)); echo $i; done");
    let expected: String = (1..=LINES).map(|i| format!("{i}\n")).collect();
    for after in [0, 8, 300] {
        let f = fixture();
        let held = held(&f, "c1", &writer, Duration::from_millis(after));
        let pid = held.child.id();
        let (id, path) = adopt(&f, "c1", &writer, held);
        let s = f.store();
        assert!(matches!(s.call_of("s", "c1").unwrap(), Some(crate::store::Call::Done { text, is_error: false }) if text == moved(&id, &path)));
        // the job's group is the command's, kept for a start after a crash
        assert!(matches!(s.call_of("s", &id).unwrap(), Some(crate::store::Call::Started(Some((pgid, _)))) if pgid == i64::from(pid)));
        f.ended();
        let end = f.one();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected, "moved after {after} ms");
        assert!(end.text.contains("ended with exit code 0") && end.text.ends_with(&format!("\n{LINES}")), "{}", end.text);
    }
}

/// A command that writes nothing after its move: its end shows the lines
/// it wrote before.
#[test]
fn a_moved_command_that_writes_no_more_ends_with_its_last_lines() {
    let f = fixture();
    let held = held(&f, "c1", "echo a; echo b; sleep 1", Duration::from_millis(300));
    let (_, path) = adopt(&f, "c1", "echo a; echo b; sleep 1", held);
    f.ended();
    let text = f.one().text;
    assert!(text.contains("ended with exit code 0") && text.ends_with(&format!("The last lines of {}:\na\nb", path.display())), "{text}");
}

/// A move adds no work: it goes past four jobs, and a fifth new one is
/// still refused. Its time counts from the command's first start.
#[test]
fn a_move_goes_past_four_jobs_and_its_time_counts_from_the_command_s_start() {
    let f = fixture();
    for _ in 0..MOST {
        f.start("sleep 300", Duration::from_secs(300));
    }
    let held = held(&f, "c1", "sleep 300", Duration::ZERO);
    let since = Instant::now() - Duration::from_secs(2);
    f.jobs.adopt("c1", "sleep 300", held, since, Duration::from_millis(2500), &AtomicBool::new(false)).map_err(|(why, _)| why).unwrap();
    assert!(f.try_start(false).unwrap_err().contains("background jobs run already"));
    let begun = Instant::now();
    f.ended();
    assert!(begun.elapsed() < Duration::from_secs(2), "{:?}", begun.elapsed());
    assert!(f.one().text.contains("it reached its time limit"));
    f.jobs.stop_all();
}

/// A move after the turn's /stop or the member's end makes no job: the
/// caller ends the command and the call keeps no job.
#[test]
fn a_move_after_a_stop_or_the_member_s_end_makes_no_job() {
    let f = fixture();
    for (call, stopped, why) in [("c1", true, "the person stopped the turn"), ("c2", false, "collab is ending this member")] {
        if !stopped {
            f.jobs.stop_all();
        }
        let held = held(&f, call, "sleep 300", Duration::ZERO);
        let pid = held.child.id() as i32;
        let (said, held) = f.jobs.adopt(call, "sleep 300", held, Instant::now(), Duration::from_secs(60), &AtomicBool::new(stopped)).unwrap_err();
        assert_eq!(said, why);
        super::super::shell::end(held).unwrap();
        assert!(!alive(-pid), "group {pid} lives on");
        assert!(matches!(f.store().call_of("s", call).unwrap(), Some(crate::store::Call::Started(_))));
    }
}

/// A move the store cannot keep leaves the call's output as it was and
/// removes the job's file.
#[test]
fn a_move_the_store_cannot_keep_leaves_the_output_as_it_was() {
    let f = fixture();
    let held = held(&f, "c1", "echo kept; sleep 300", Duration::from_millis(300));
    // the call's row is gone: the transaction fails after the file is made
    f.db.execute("DELETE FROM calls WHERE call = 'c1'", ()).unwrap();
    let (why, held) = f.jobs.adopt("c1", "sleep 300", held, Instant::now(), Duration::from_secs(60), &AtomicBool::new(false)).unwrap_err();
    assert!(why.starts_with("collab cannot keep the job:"), "{why}");
    assert_eq!(super::super::shell::end(held).unwrap(), "kept\n");
    assert_eq!(std::fs::read_dir(f.out.path()).unwrap().count(), 0);
}

/// The call and its job are kept in one transaction: a call not running
/// keeps no job. After a crash, collab's start stops the moved command
/// and its member reads the job's note once.
#[test]
fn a_moved_job_is_kept_whole_and_a_crash_after_it_leaves_one_note() {
    let f = fixture();
    let s = f.store();
    assert!(s.job_adopted("s", "c0", "b000001", "make", "/tmp/x/b000001.log", 1, 1, "moved").is_err());
    assert!(s.call_of("s", "b000001").unwrap().is_none());
    let held = held(&f, "c1", "sleep 300", Duration::ZERO);
    let pid = held.child.id() as i32;
    let (id, _) = adopt(&f, "c1", "sleep 300", held);
    // collab dies here: its next start finds the job's group. The job's
    // watcher still runs in this process: the lock lets it keep no end
    let _dead = lock(&f.jobs.0.store);
    assert_eq!(crate::runtime::shell_recovery::sweep(&s).unwrap(), 1);
    assert!(!alive(-pid), "group {pid} lives on");
    let (restarted, _rx) = on(&f.db, f.out.path(), "s");
    assert!(restarted.load());
    let ended = restarted.take();
    assert_eq!((ended.len(), ended[0].id.as_str()), (1, id.as_str()));
    assert!(ended[0].text.contains("was stopped: collab ended unexpectedly while it ran"), "{}", ended[0].text);
    // the call keeps the result it had
    assert!(matches!(s.call_of("s", "c1").unwrap(), Some(crate::store::Call::Done { is_error: false, .. })));
}
