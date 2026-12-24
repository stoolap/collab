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

#[test]
fn a_run_is_kept_with_its_session_and_progress_until_its_connection_ends() {
    let mut group = Group::new();
    let stream = group.say("collab-run {\"member\":\"ann\",\"run\":\"cargo nextest run\",\"package\":\"collab\",\"out\":[1,2]}\n");
    let runs = group.until("the run is kept", |runs| runs.len() == 1);
    assert_eq!((runs[0].report.package.as_deref(), runs[0].report.out, runs[0].progress), (Some("collab"), Some((1, 2)), None));
    assert_eq!(Some(runs[0].session), proc::session_of(std::process::id()));
    (&stream).write_all(b"{\"state\":\"testing\",\"done\":3,\"total\":9,\"failed\":1}\n").unwrap();
    let at = Progress::Testing { done: 3, total: 9, failed: 1 };
    group.until("the progress is kept", |runs| runs[0].progress == Some(at));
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
    let group = Group::new();
    let line = |number| format!("collab-run {{\"member\":\"ann\",\"run\":\"gh run view\",\"number\":{number},\"repo\":\"o/r\"}}\n");
    // a loop asks again and again
    for number in [5, 5, 6, 5] {
        assert!(closed(group.say(&line(number))));
    }
    let numbers: Vec<_> = group.hub.runs.list().iter().map(|run| run.report.number.unwrap()).collect();
    assert_eq!(numbers, [6, 5]);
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
    let runs = Runs::default();
    let run = |run, number| Run { report: Report { member: "ann".into(), run, package: None, number, repo: None, out: None }, session: 1, progress: None };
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
    let set = vars(data, &own);
    assert_eq!(value(&set, "PATH"), Some(format!("{}:/last", dir.display()).as_str()));
    assert_eq!((value(&set, SOCKET), value(&set, INSIDE)), (group.paths.sock.to_str(), Some("")));
    let inherited = vars(data, &[]);
    assert_eq!(value(&inherited, "PATH"), Some(format!("{}:{}", dir.display(), path.to_str().unwrap()).as_str()));

    // A member's program, as Claude Code starts, has the same.
    std::fs::create_dir_all(data.join("env")).unwrap();
    std::fs::write(data.join("env/ann"), "PATH=/own\nCOLLAB_RUN_WATCH=0\nCOLLAB_RUN_SOCKET=/other\n").unwrap();
    let mut cmd = std::process::Command::new("true");
    crate::harness::own_env(&mut cmd, &group.paths, "ann");
    let got = |name: &str| cmd.get_envs().find(|(key, _)| *key == name).and_then(|(_, value)| value?.to_str());
    assert_eq!(got("PATH"), Some(format!("{}:/own", dir.display()).as_str()));
    assert_eq!((got(SOCKET), got(INSIDE), got(WATCH)), (group.paths.sock.to_str(), Some(""), Some("0")));
}
