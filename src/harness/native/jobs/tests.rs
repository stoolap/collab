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
use std::sync::mpsc::{self, Receiver};

use serde_json::value::RawValue;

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
    let (jobs, rx) = on(&db, out.path());
    Fixture { jobs, rx, db, out, work: tempfile::tempdir().unwrap() }
}

/// A member's jobs over `db`, as a start (or a restart) makes them.
fn on(db: &stoolap::Database, out: &Path) -> (Jobs, Receiver<(usize, AgentEvent)>) {
    let (tx, rx) = mpsc::channel();
    (Jobs::new(0, tx, Session::new(db.clone()).unwrap(), Some(out.to_path_buf())), rx)
}

impl Fixture {
    fn store(&self) -> Session {
        Session::new(self.db.clone()).unwrap()
    }

    fn start(&self, command: &str, limit: Duration) -> (String, PathBuf) {
        self.jobs.start("s", command, self.work.path(), None, limit).unwrap()
    }

    /// The events up to the next job's end; panics if none comes.
    fn ended(&self) -> Vec<AgentEvent> {
        let mut seen = Vec::new();
        loop {
            let (_, e) = self.rx.recv_timeout(Duration::from_secs(20)).expect("no job ended");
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
    assert!(matches!(&seen[0], AgentEvent::Jobs(l) if *l == [(id.clone(), command.to_owned())]));
    assert!(matches!(seen.last(), Some(AgentEvent::Jobs(l)) if l.is_empty()));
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
    assert!(!f.jobs.load("s"));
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
    let refused = f.jobs.start("s", "true", f.work.path(), None, Duration::from_secs(30)).unwrap_err();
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
            assert!(matches!(e, AgentEvent::Jobs(_)), "the screen was told of an end");
        }
    }
    assert!(f.jobs.take().is_empty());
    // its next start reads it, once
    let (restarted, _rx) = on(&f.db, f.out.path());
    assert!(restarted.load("s"));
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
    s.call_group("s", "b123456", i64::from(pid), super::super::group::started_at(pid as u32).unwrap()).unwrap();
    // one collab died under as it started
    s.job_started("s", "b654321", "make", "/tmp/x/b654321.log").unwrap();
    assert_eq!(super::super::group::sweep(&s).unwrap(), 2);
    let _ = leader.wait();
    assert!(!alive(-pid) && !alive(child));
    let untold = s.jobs_untold("s").unwrap();
    assert_eq!(
        untold[0].1,
        "[collab] Background job b123456 (`cargo nextest run`, output in /tmp/x/b123456.log) was stopped: collab ended unexpectedly while it ran, and stopped it at its next start. Run it again if you still need it."
    );
    assert!(untold[1].1.starts_with("[collab] Background job b654321 (`make`, output in /tmp/x/b654321.log) has an unknown result"), "{untold:?}");
    // the command does not run again: the member reads the notes
    assert!(f.jobs.load("s"));
    assert_eq!(f.jobs.take().len(), 2);
    assert_eq!(super::super::group::sweep(&s).unwrap(), 0);
}

#[test]
fn a_restarted_member_s_jobs_take_new_ids_and_leave_the_old_files() {
    let f = fixture();
    let (first, path) = f.start("echo first", Duration::from_secs(30));
    f.ended();
    let (restarted, rx) = on(&f.db, f.out.path());
    let (second, _) = restarted.start("s", "echo second", f.work.path(), None, Duration::from_secs(30)).unwrap();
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
    assert!(f.jobs.load("s"));
    let mut left: Vec<String> = std::fs::read_dir(f.out.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    let mut kept = vec!["b000000.log".to_owned()];
    kept.extend((4..12).map(|n| format!("b{n:06}.log")));
    assert_eq!(left, kept);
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
}
