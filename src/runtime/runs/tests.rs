use super::*;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

use crate::runtime::server;

struct Group {
    dir: tempfile::TempDir,
    paths: Paths,
    hub: Arc<Hub>,
    server: Option<server::Server>,
}

impl Group {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        let (hub, server) = server::start(&paths).unwrap();
        hub.set_roster(vec!["ann".into()]);
        Self { dir, paths, hub, server: Some(server) }
    }

    fn say(&self, lines: &str) -> Stream {
        let mut stream = ipc::connect(&self.paths.sock).unwrap();
        stream.write_all(lines.as_bytes()).unwrap();
        stream
    }

    fn until(&self, what: &str, ready: impl Fn(&[Run]) -> bool) -> Vec<Run> {
        let start = Instant::now();
        loop {
            let runs = self.hub.runs.list();
            if ready(&runs) {
                return runs;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "{what}: {runs:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Whether collab has closed the connection.
fn closed(mut stream: Stream) -> bool {
    // macOS refuses this once the other end has closed, and then no read waits.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    // A close with a line unread can be a reset.
    stream.read(&mut [0; 8]).map_or_else(|e| e.kind() == io::ErrorKind::ConnectionReset, |read| read == 0)
}

/// The runner's session leader may be gone or owned by another user.
fn run_in_own_session(test: &str) -> bool {
    const CHILD: &str = "COLLAB_TEST_RUN_SESSION";
    if std::env::var_os(CHILD).is_some() {
        let pid = std::process::id();
        assert_eq!(proc::session_of(pid), Some(pid));
        assert!(proc::started_at(pid).is_some());
        return false;
    }
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", &format!("runtime::runs::tests::{test}"), "--nocapture"]).env(CHILD, "1");
    proc::own_session(&mut cmd);
    assert!(cmd.status().unwrap().success(), "{test}");
    true
}

#[test]
fn a_run_is_kept_with_its_session_and_progress_until_its_connection_ends() {
    let mut group = Group::new();
    let stream = group.say("collab-run {\"member\":\"ann\",\"run\":\"cargo nextest run\",\"package\":\"collab\",\"out\":[1,2]}\n");
    let runs = group.until("the run is kept", |runs| runs.len() == 1);
    assert_eq!((runs[0].report.package.as_deref(), runs[0].report.out, &runs[0].progress), (Some("collab"), Some((1, 2)), &None));
    assert_eq!(Some(runs[0].session), proc::session_of(std::process::id()));
    (&stream).write_all(b"{\"state\":\"testing\",\"done\":3,\"total\":9,\"failed\":1}\n").unwrap();
    group.until("the progress is kept", |runs| runs[0].progress == Some(Progress::Testing { done: 3, total: Some(9), failed: 1 }));
    (&stream).write_all(b"{\"state\":\"testing\",\"done\":3,\"failed\":1}\n").unwrap();
    group.until("tests without a total", |runs| runs[0].progress == Some(Progress::Testing { done: 3, total: None, failed: 1 }));
    (&stream).write_all(b"{\"state\":\"packages\",\"done\":2,\"failed\":0}\n").unwrap();
    group.until("packages", |runs| runs[0].progress == Some(Progress::Packages { done: 2, failed: 0 }));
    (&stream).write_all(b"{\"state\":\"building\",\"step\":\"checking\",\"crate\":\"a-b\",\"warnings\":1,\"errors\":0}\n").unwrap();
    let checking = Progress::Building { step: Some(Step::Checking), name: Some("a-b".into()), warnings: 1, errors: 0 };
    group.until("a crate", |runs| runs[0].progress.as_ref() == Some(&checking));
    (&stream).write_all(b"{\"state\":\"building\",\"warnings\":2,\"errors\":0}\n").unwrap();
    group.until("no step", |runs| runs[0].progress == Some(Progress::Building { step: None, name: None, warnings: 2, errors: 0 }));
    drop(stream);
    group.until("its end is known", <[Run]>::is_empty);

    // An open run does not hold up the end of the group.
    let stream = group.say("collab-run {\"member\":\"ann\",\"run\":\"go test\"}\n");
    group.until("the run is kept", |runs| runs.len() == 1);
    group.server.take().unwrap().close().unwrap();
    assert!(closed(stream));
}

#[test]
fn a_ci_run_stays_after_its_call_once_for_each_shell_call() {
    if run_in_own_session("a_ci_run_stays_after_its_call_once_for_each_shell_call") {
        return;
    }
    let group = Group::new();
    let line = |number| format!("collab-run {{\"member\":\"ann\",\"run\":\"gh run view\",\"number\":{number},\"repo\":\"o/r\"}}\n");
    let kept = || group.hub.runs.list().iter().map(|run| (run.id, run.report.number.unwrap(), run.over)).collect::<Vec<_>>();
    // a loop asks again and again
    for number in [5, 5, 6, 5] {
        assert!(closed(group.say(&line(number))));
    }
    assert_eq!(kept(), [(1, 5, false), (2, 6, false)]);
    // an ended one stays ended for the calls that still ask
    let ci = group.hub.runs.list()[0].ci().unwrap();
    group.hub.runs.end_ci("ann", &ci);
    for _ in 0..3 {
        assert!(closed(group.say(&line(5).replace("view", "watch"))));
    }
    assert_eq!(kept(), [(1, 5, true), (2, 6, false)]);
}

fn report(run: What, number: Option<u64>) -> Report {
    Report { member: "ann".into(), run, package: None, number, repo: None, out: None }
}

/// A shell as a member's harness starts it, which lives until it is killed.
fn shell(dir: &Path) -> std::process::Child {
    let out = std::fs::File::create(dir.join("out")).unwrap();
    let mut cmd = std::process::Command::new("sleep");
    proc::spawn_group(cmd.arg("60").current_dir(dir).stdout(out)).unwrap()
}

fn end(mut shell: std::process::Child) {
    let _ = proc::kill_group(shell.id());
    shell.wait().unwrap();
    proc::ended(shell.id());
}

#[test]
fn a_run_knows_its_shell_s_output_and_folder_and_a_ci_run_ends_with_the_shell() {
    let dir = tempfile::tempdir().unwrap();
    let shell = shell(dir.path());
    let run = Run::of(report(What::GhPrChecks, Some(7)), shell.id()).unwrap();
    assert_eq!(run.session, shell.id());
    assert_eq!(run.log, crate::platform::files::unix_regular_id(&dir.path().join("out")));
    assert!(run.log.is_some());
    assert_eq!(run.folder, dir.path().canonicalize().ok());
    // only a call without a repository's name needs the folder
    let named = Report { repo: Some("o/r".into()), ..report(What::GhPrChecks, Some(7)) };
    assert_eq!(Run::of(named, shell.id()).unwrap().folder, None);
    assert_eq!(Run::of(report(What::CargoTest, None), shell.id()).unwrap().folder, None);

    let runs = Runs::default();
    let (tx, rx) = std::sync::mpsc::channel();
    runs.set_screen(tx);
    runs.keep(run).unwrap();
    runs.keep(Run::of(report(What::GhRunView, Some(7)), shell.id()).unwrap()).unwrap();
    assert_eq!(rx.try_iter().count(), 1, "one message until the screen reads");
    assert_eq!(runs.list().len(), 2);
    let gone = shell.id();
    end(shell);
    assert_eq!(runs.list(), []);
    assert_eq!(Run::of(report(What::GhRunView, Some(7)), gone), None);
}

#[test]
fn a_process_that_lives_after_its_shell_keeps_no_ci_run() {
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", "sleep 60 >/dev/null 2>&1 & echo $!; read -r _"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
    let mut shell = proc::spawn_group(&mut cmd).unwrap();
    let mut left = String::new();
    io::BufReader::new(shell.stdout.take().unwrap()).read_line(&mut left).unwrap();
    let left = left.trim().parse().unwrap();
    let kept = || Run::of(report(What::GhRunView, Some(7)), left);
    assert_eq!(kept().unwrap().session, shell.id());
    drop(shell.stdin.take());
    shell.wait().unwrap();
    assert_eq!(proc::session_of(left), Some(shell.id()));
    assert_eq!(kept(), None);
    end(shell);
}

#[test]
fn a_label_has_the_tool_and_the_checked_fields_only() {
    if run_in_own_session("a_label_has_the_tool_and_the_checked_fields_only") {
        return;
    }
    let label = |report| Run::of(report, std::process::id()).unwrap().label();
    assert_eq!(label(report(What::CargoNextest, None)), "cargo nextest run");
    assert_eq!(label(Report { package: Some("collab".into()), ..report(What::CargoTest, None) }), "cargo test -p collab");
    assert_eq!(label(report(What::GoTest, None)), "go test");
    assert_eq!(label(report(What::GhRunWatch, Some(12))), "gh run 12");
    assert_eq!(label(report(What::GhPrChecks, Some(5))), "gh pr checks 5");
}

#[test]
fn a_line_that_is_not_exact_is_refused_and_never_logged() {
    let group = Group::new();
    let secret = "ghp_fake0123456789";
    for line in [
        "{}".to_owned(),
        secret.to_owned(),
        format!(r#"{{"member":"ann","run":"cargo test","{secret}":1}}"#),
        format!(r#"{{"member":"ann","run":"{secret}"}}"#),
        r#"{"member":"bob","run":"cargo test"}"#.into(),
        r#"{"member":"ann","run":"cargo test","package":"a b"}"#.into(),
        r#"{"member":"ann","run":"cargo test","package":""}"#.into(),
        r#"{"member":"ann","run":"cargo test","number":5}"#.into(),
        r#"{"member":"ann","run":"gh run view"}"#.into(),
        r#"{"member":"ann","run":"gh run view","number":0}"#.into(),
        r#"{"member":"ann","run":"gh run view","number":-5}"#.into(),
        r#"{"member":"ann","run":"gh run view","number":5,"package":"a"}"#.into(),
        r#"{"member":"ann","run":"gh run view","number":5,"repo":"-x/y"}"#.into(),
    ] {
        assert!(closed(group.say(&format!("collab-run {line}\n"))), "{line}");
        assert_eq!(group.hub.runs.list(), [], "{line}");
    }
    for line in [
        format!(r#"{{"state":"{secret}","done":1,"total":2,"failed":0}}"#),
        format!(r#"{{"state":"testing","done":1,"total":2,"failed":0,"name":"{secret}"}}"#),
        r#"{"state":"testing","done":3,"total":2,"failed":0}"#.into(),
        r#"{"state":"testing","done":1,"total":2,"failed":2}"#.into(),
        r#"{"state":"testing","done":-1,"total":2,"failed":0}"#.into(),
        r#"{"state":"testing","done":1,"total":2}"#.into(),
        format!(r#"{{"state":"building","step":"checking","crate":"{secret} b","warnings":0,"errors":0}}"#),
        format!(r#"{{"state":"building","step":"{secret}","warnings":0,"errors":0}}"#),
        r#"{"state":"building","step":"checking","warnings":0,"errors":0}"#.into(),
        r#"{"state":"building","step":"finished","crate":"a","warnings":0,"errors":0}"#.into(),
        r#"{"state":"building","crate":"a","warnings":0,"errors":0}"#.into(),
        " ".repeat(LINE_BYTES as usize + 1),
    ] {
        let start = "collab-run {\"member\":\"ann\",\"run\":\"cargo nextest run\"}\n";
        assert!(closed(group.say(&format!("{start}{line}\n"))), "{line}");
        group.until("the run is dropped", <[Run]>::is_empty);
    }
    let log = std::fs::read_to_string(group.paths.data.join("collab.log")).unwrap_or_default();
    assert!(log.contains("refused a member's run: invalid progress") && !log.contains(secret), "{log}");
}

#[test]
fn the_number_of_kept_runs_has_a_limit_and_open_ones_keep_their_place() {
    if run_in_own_session("the_number_of_kept_runs_has_a_limit_and_open_ones_keep_their_place") {
        return;
    }
    let runs = Runs::default();
    let run = |run, number| Run::of(report(run, number), std::process::id()).unwrap();
    for number in 1..=KEPT as u64 {
        runs.keep(run(What::GhRunView, Some(number))).unwrap();
    }
    for _ in 0..KEPT {
        runs.keep(run(What::CargoTest, None)).unwrap();
    }
    assert!(runs.list().iter().all(|run| run.report.run == What::CargoTest) && runs.list().len() == KEPT);
    assert_eq!(runs.keep(run(What::CargoTest, None)), None);
    assert_eq!(runs.keep(run(What::GhRunView, Some(1))), None);
}

fn value<'a>(vars: &'a [(String, String)], name: &str) -> Option<&'a str> {
    vars.iter().rfind(|(key, _)| key == name).map(|(_, value)| value.as_str())
}

/// The marks of a group around this one are never passed on, also when this
/// one has no folder.
#[test]
fn a_member_s_shell_gets_its_own_group_s_folder_and_socket() {
    let group = Group::new();
    let data = &group.paths.data;
    let own = [("PATH".to_owned(), "/first".to_owned()), ("PATH".to_owned(), "/last".to_owned()), (INSIDE.to_owned(), "1".to_owned())];
    let bare = vars(data, &own);
    assert_eq!((value(&bare, "PATH"), value(&bare, SOCKET), value(&bare, INSIDE)), (None, Some(""), Some("")));

    let collab = group.dir.path().join("collab");
    std::fs::write(&collab, "").unwrap();
    // twice, as at each start
    install(&group.paths, &collab).unwrap();
    install(&group.paths, &collab).unwrap();
    let dir = data.join(DIR);
    let path = std::env::var_os("PATH").unwrap();
    for tool in TOOLS {
        let there = crate::platform::search_path::program(tool, &path, DIR).is_some();
        assert_eq!(std::fs::read_link(dir.join(tool)).ok(), there.then(|| collab.clone()), "{tool}");
    }
    let own_dir = data.join(OWN_DIR);
    let both = format!("{}:{}", dir.display(), own_dir.display());
    let set = vars(data, &own);
    assert_eq!(value(&set, "PATH"), Some(format!("{both}:/last").as_str()));
    assert_eq!((value(&set, SOCKET), value(&set, INSIDE)), (group.paths.sock.to_str(), Some("")));
    let inherited = vars(data, &[]);
    assert_eq!(value(&inherited, "PATH"), Some(format!("{both}:{}", path.to_str().unwrap()).as_str()));

    // A member's program, as Claude Code starts, has the same.
    std::fs::create_dir_all(data.join("env")).unwrap();
    let started = |own: &str| {
        std::fs::write(data.join("env/ann"), own).unwrap();
        let mut cmd = std::process::Command::new("true");
        crate::harness::own_env(&mut cmd, &group.paths, "ann");
        let got = |name: &str| cmd.get_envs().find(|(key, _)| *key == name).and_then(|(_, value)| Some(value?.to_str()?.to_owned()));
        [got("PATH"), got(SOCKET), got(INSIDE)].map(Option::unwrap)
    };
    let sock = group.paths.sock.to_str().unwrap();
    assert_eq!(started("PATH=/own\nCOLLAB_RUN_SOCKET=/other\n"), [&format!("{both}:/own"), sock, ""]);
    assert!(crate::harness::runs_watched(data, "ann"));
    // One whose runs are not watched has only the group's collab, no socket.
    assert_eq!(started("PATH=/own\nCOLLAB_RUN_WATCH=0\nCOLLAB_RUN_SOCKET=/other\n"), [&format!("{}:/own", own_dir.display()), "", ""]);
    assert!(!crate::harness::runs_watched(data, "ann"));
}

#[test]
fn a_member_s_shell_runs_the_group_s_collab_not_an_older_one_on_path() {
    use std::os::unix::fs::PermissionsExt;
    let group = Group::new();
    let program = |folder: &str, says: &str| {
        let file = group.dir.path().join(folder).join("collab");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, format!("#!/bin/sh\necho {says}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        file
    };
    let old = program("old", "old");
    let running = program("running", "running");
    std::fs::create_dir_all(group.paths.data.join("env")).unwrap();
    let says = |watch: &str| {
        let env = format!("PATH={}:/usr/bin:/bin\n{watch}", old.parent().unwrap().display());
        std::fs::write(group.paths.data.join("env/ann"), env).unwrap();
        let mut cmd = std::process::Command::new("/bin/sh");
        crate::harness::own_env(cmd.args(["-c", "collab"]), &group.paths, "ann");
        String::from_utf8(cmd.output().unwrap().stdout).unwrap()
    };
    assert_eq!(says(""), "old\n", "no folder yet");
    install(&group.paths, &running).unwrap();
    // A group that its own link started leaves the link as it is.
    install(&group.paths, &group.paths.data.join(OWN_DIR).join(OWN)).unwrap();
    assert_eq!([says(""), says("COLLAB_RUN_WATCH=0\n")], ["running\n", "running\n"]);
}
