//! `gh`, `cargo` and `go` in a member's shell: this binary under their names,
//! with fake tools behind it and a fake collab that keeps what it is told.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use collab::harness::native::shell;
use collab::platform::{ipc, paths::Paths, proc};
use collab::runtime::runs::{DIR, INSIDE, SOCKET, WATCH};
use collab::runtime::server;

const WAIT: Duration = Duration::from_secs(10);
/// Nextest's lines for the first tests of four.
const LINES: &str = r"printf '    PASS [ 0.1s] (1/4) c a\n    FAIL [ 0.1s] (2/4) c b\n' >&2";
const LAST: &str = r#"{"state":"testing","done":2,"total":4,"failed":1}"#;

struct Trial {
    dir: tempfile::TempDir,
}

impl Trial {
    /// The folder of collab before one that has `script` as each tool. Its
    /// `hold` waits for the file `go`, or for the end of the trial.
    fn new(script: &str) -> Self {
        let trial = Self { dir: tempfile::tempdir().unwrap() };
        for folder in [DIR, "real", "work"] {
            std::fs::create_dir(trial.at(folder)).unwrap();
        }
        for tool in ["gh", "cargo", "go"] {
            std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_collab"), trial.at(DIR).join(tool)).unwrap();
            let real = trial.at("real").join(tool);
            let hold = format!("hold() {{ while [ -e '{}' ] && ! [ -e go ]; do sleep 0.02; done; }}", real.display());
            std::fs::write(&real, format!("#!/bin/sh\n{hold}\n{script}\n")).unwrap();
            std::fs::set_permissions(real, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        trial
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn vars(&self, watched: bool) -> Vec<(String, String)> {
        let real = format!("{}:/usr/bin:/bin", self.at("real").display());
        let path = if watched { format!("{}:{real}", self.at(DIR).display()) } else { real };
        [("PATH", path), (SOCKET, self.at("sock").display().to_string()), (INSIDE, String::new()), (WATCH, String::new()), ("COLLAB_MEMBER", "ann".into())]
            .map(|(key, value)| (key.to_owned(), value))
            .to_vec()
    }

    /// `line` in a shell, with collab's folder first in its PATH or without it.
    fn shell(&self, line: &str, watched: bool) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", line]).envs(self.vars(watched)).current_dir(self.at("work")).stdin(Stdio::null());
        cmd
    }

    fn output(&self, line: &str) -> Output {
        self.shell(line, true).output().unwrap()
    }

    /// A fake collab: each connection's lines, then none at its end.
    fn collab(&self) -> Receiver<Option<String>> {
        let listener = UnixListener::bind(self.at("sock")).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let tx = tx.clone();
                std::thread::spawn(move || {
                    for line in BufReader::new(stream.unwrap()).lines() {
                        let _ = tx.send(Some(line.unwrap()));
                    }
                    let _ = tx.send(None);
                });
            }
        });
        rx
    }
}

/// The lines of one connection, to its end.
fn told(collab: &Receiver<Option<String>>) -> Vec<String> {
    std::iter::from_fn(|| collab.recv_timeout(WAIT).expect("the connection must end")).collect()
}

fn until(what: &str, ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < WAIT, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn lives(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process is there.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn pid_in(file: &Path) -> Option<i32> {
    std::fs::read_to_string(file).ok()?.strip_suffix('\n')?.parse().ok()
}

fn signal(child: &Child, signal: i32) {
    // SAFETY: the test has not waited for this child.
    assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
}

#[test]
fn output_and_exit_code_are_those_of_the_bare_command() {
    // bytes that are no text, no last line end, more than a pipe holds
    let trial = Trial::new(
        r#"printf 'a\000\377\r\n'; printf 'err\200' >&2; i=0; while [ $i -lt 3000 ]; do echo "out $i $*"; echo "err $i" >&2; i=$((i+1)); done; read -r line; printf 'end %s' "$line"; exit 37"#,
    );
    let collab = trial.collab();
    for tool in ["cargo test -p a -- 'x  y' ''", "go test ./...", "gh run view 5", "cargo --version"] {
        for redirect in ["", "2>&1", "2>/dev/null", ">/dev/null", "> f 2>&1; e=$?; cat f; rm f; exit $e"] {
            let line = format!("echo typed | {tool} {redirect}");
            let bare = trial.shell(&line, false).output().unwrap();
            let watched = trial.output(&line);
            assert_eq!(bare.status.code(), Some(37), "{line}");
            assert_eq!(watched.status, bare.status, "{line}");
            assert!(watched.stdout == bare.stdout && watched.stderr == bare.stderr, "{line}");
        }
    }
    assert!(told(&collab)[0].starts_with(r#"collab-run {"member":"ann","run":"cargo test","package":"a"}"#));
}

#[test]
fn a_program_ended_by_a_signal_ends_the_command_by_the_same_signal() {
    for name in ["TERM", "KILL", "SEGV", "PIPE", "INT"] {
        let trial = Trial::new(&format!("echo before; kill -{name} $$"));
        let _collab = trial.collab();
        let run = |watched| trial.shell("exec cargo build", watched).output().unwrap();
        let (bare, watched) = (run(false), run(true));
        assert!(bare.status.signal().is_some());
        assert_eq!((watched.status.signal(), &watched.stdout), (bare.status.signal(), &bare.stdout), "{name}");
    }
}

#[test]
fn a_reader_that_ends_early_ends_the_command_as_without_collab() {
    let trial = Trial::new("i=0; while [ $i -lt 100 ]; do echo $i; sleep 0.1; i=$((i+1)); done");
    let collab = trial.collab();
    let time = |watched| {
        let start = Instant::now();
        assert_eq!(trial.shell("cargo test | head -n 1", watched).output().unwrap().stdout, b"0\n");
        start.elapsed()
    };
    let (bare, watched) = (time(false), time(true));
    assert!(watched < bare + Duration::from_millis(500), "{watched:?}, bare {bare:?}");
    assert_eq!(told(&collab).len(), 1);
}

#[test]
fn a_stream_that_the_program_closes_ends_for_the_caller_while_it_runs() {
    // Each line ends only when the caller sees that end: `go` lets the tool end.
    for (script, line) in [
        ("echo ok; exec 1>&-; hold", "cargo test 2>/dev/null | (cat; touch go)"),
        ("echo ok >&2; exec 2>&-; hold", "cargo test 2>&1 >/dev/null | (cat; touch go)"),
        ("echo ok; exec 1>&- 2>&-; hold", "cargo test 2>&1 | (cat; touch go)"),
        ("echo ok; exec 0<&-; hold", "(trap '' PIPE; while echo typed; do sleep 0.02; done; touch go) 2>/dev/null | cargo test"),
    ] {
        for watched in [false, true] {
            let trial = Trial::new(script);
            let collab = trial.collab();
            let child = trial.shell(line, watched).stdout(Stdio::piped()).spawn().unwrap();
            until(&format!("{line}, watched: {watched}"), || trial.at("work/go").exists());
            assert_eq!(child.wait_with_output().unwrap().stdout, b"ok\n", "{line}");
            if watched {
                assert_eq!(told(&collab).len(), 1);
            }
        }
    }
}

#[test]
fn one_file_for_both_streams_holds_what_the_bare_command_leaves() {
    let trial = Trial::new("printf ABC; printf Z >&2; printf D");
    let collab = trial.collab();
    // One opening for both is watched; two write over each other and are not.
    for (redirect, left, is_told) in [
        ("> f 2>&1", "ABCZD", true),
        (">> f 2>&1", "oldABCZD", true),
        ("> f 2> f", "ZBCD", false),
        (">> f 2>> f", "oldABCZD", false),
        ("2> f > f", "ZBCD", false),
    ] {
        for watched in [false, true] {
            std::fs::write(trial.at("work/f"), "old").unwrap();
            assert!(trial.shell(&format!("cargo test {redirect}"), watched).status().unwrap().success());
            assert_eq!(std::fs::read_to_string(trial.at("work/f")).unwrap(), left, "{redirect}, watched: {watched}");
        }
        if is_told {
            assert_eq!(told(&collab).len(), 1, "{redirect}");
        }
        assert!(collab.try_recv().is_err(), "{redirect}");
    }
    // Two openings whose flags differ from the start, by one that the check changes.
    use std::os::unix::fs::OpenOptionsExt;
    let open = |flags| std::fs::File::options().write(true).custom_flags(flags).open(trial.at("work/f")).unwrap();
    for (out, err) in [(0, libc::O_NONBLOCK), (libc::O_NONBLOCK, 0), (libc::O_NONBLOCK, libc::O_NONBLOCK)] {
        for watched in [false, true] {
            std::fs::write(trial.at("work/f"), "").unwrap();
            assert!(trial.shell("cargo test", watched).stdout(open(out)).stderr(open(err)).status().unwrap().success());
            assert_eq!(std::fs::read_to_string(trial.at("work/f")).unwrap(), "ZBCD", "{out} {err}, watched: {watched}");
        }
        assert!(collab.try_recv().is_err(), "{out} {err}");
    }
}

#[test]
fn collab_gets_a_nextest_run_s_counts_and_the_last_one_with_no_output_after_it() {
    let trial = Trial::new(&format!("{LINES}; hold"));
    let collab = trial.collab();
    let mut child = trial.shell("exec cargo +stable --locked nextest run -p some-crate 2>&1 | cat", true).stdout(Stdio::null()).spawn().unwrap();
    let next = || collab.recv_timeout(WAIT).unwrap();
    assert_eq!(next().unwrap(), r#"collab-run {"member":"ann","run":"cargo nextest run","package":"some-crate"}"#);
    // The run is quiet and goes on: the newest count is there without its help.
    while next().unwrap() != LAST {}
    assert!(child.try_wait().unwrap().is_none());
    std::fs::write(trial.at("work/go"), "").unwrap();
    assert!(told(&collab).is_empty());
    assert!(child.wait().unwrap().success());
}

#[test]
fn progress_is_sent_at_most_ten_times_a_second_and_ends_at_the_last_count() {
    let trial = Trial::new(r"i=1; while [ $i -le 3000 ]; do echo '    PASS [ 0.1s] ('$i'/3000) c a'; i=$((i+1)); done; sleep 0.3");
    let collab = trial.collab();
    let start = Instant::now();
    assert!(trial.output("cargo nextest run").status.success());
    let most = start.elapsed().as_millis() as usize / 100 + 2;
    let lines = told(&collab);
    assert!(lines.len() - 1 <= most, "{} lines, at most {most}", lines.len());
    assert_eq!(lines.last().unwrap(), r#"{"state":"testing","done":3000,"total":3000,"failed":0}"#);
}

#[test]
fn collab_gets_the_file_that_takes_the_output() {
    use std::os::unix::fs::MetadataExt;
    let trial = Trial::new("exit 0");
    let collab = trial.collab();
    assert!(trial.output("go vet ./... > out").status.success());
    let file = trial.at("work/out").metadata().unwrap();
    assert_eq!(told(&collab), [format!(r#"collab-run {{"member":"ann","run":"go vet","out":[{},{}]}}"#, file.dev(), file.ino())]);
}

#[test]
fn gh_takes_the_place_of_the_link_and_keeps_no_connection() {
    let trial = Trial::new("echo $$; hold");
    let collab = trial.collab();
    let mut child = trial.shell("exec gh run watch 51 -R o/r --exit-status -i 30", true).stdout(Stdio::piped()).spawn().unwrap();
    // The connection has ended while gh runs on.
    assert_eq!(told(&collab), [r#"collab-run {"member":"ann","run":"gh run watch","number":51,"repo":"o/r"}"#]);
    assert!(child.try_wait().unwrap().is_none());
    std::fs::write(trial.at("work/go"), "").unwrap();
    let mut out = String::new();
    child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    assert_eq!(out.trim(), child.id().to_string());
    assert!(child.wait().unwrap().success());
}

#[test]
fn collab_can_still_read_the_caller_of_a_gh_call_that_has_ended() {
    let trial = Trial::new("echo ok");
    let listener = UnixListener::bind(trial.at("sock")).unwrap();
    let mut cmd = trial.shell("gh run view 5 | cat; gh run view 6 > out; touch over; hold() { while ! [ -e go ]; do sleep 0.02; done; }; hold", true);
    let mut child = proc::spawn_group(cmd.stdout(Stdio::piped())).unwrap();
    // Neither gh nor the reader of its pipe waits for collab, which reads now.
    until("the calls must end", || trial.at("work/over").exists());
    let mut numbers = Vec::new();
    for _ in 0..2 {
        let (stream, _) = listener.accept().unwrap();
        let peer = ipc::peer_pid(&stream).unwrap();
        assert_eq!(proc::session_of(peer), Some(child.id()));
        #[cfg(target_os = "linux")]
        assert_eq!(std::fs::read_link(format!("/proc/{peer}/cwd")).unwrap(), trial.at("work").canonicalize().unwrap());
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        numbers.extend([5, 6].into_iter().filter(|number| line.contains(&format!(r#""number":{number}"#))));
        assert!(lives(peer as i32));
        drop(stream);
        until("it must end with the connection", || !lives(peer as i32));
    }
    // The two calls connect in any order.
    numbers.sort();
    assert_eq!(numbers, [5, 6]);
    std::fs::write(trial.at("work/go"), "").unwrap();
    let mut out = String::new();
    child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    assert_eq!(out, "ok\n");
    child.wait().unwrap();
    proc::ended(child.id());
}

#[test]
fn a_gh_call_s_pipe_of_any_number_ends_before_collab_reads() {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let trial = Trial::new("echo ok");
    let listener = UnixListener::bind(trial.at("sock")).unwrap();
    let (mut reader, writer) = std::io::pipe().unwrap();
    let end = writer.as_raw_fd();
    let mut cmd = trial.shell("gh run view 5", true);
    // SAFETY: the child makes only system calls between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            // The highest number up to 4095 that this machine allows.
            let ok = libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 && {
                let count = limit.rlim_max.min(4096);
                limit.rlim_cur = limit.rlim_cur.max(count);
                libc::setrlimit(libc::RLIMIT_NOFILE, &limit) == 0 && libc::fcntl(end, libc::F_DUPFD, count as i32 - 1) >= 0
            };
            if ok { Ok(()) } else { Err(std::io::Error::last_os_error()) }
        });
    }
    let mut child = cmd.stdout(Stdio::null()).spawn().unwrap();
    drop(writer);
    let (stream, _) = listener.accept().unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(reader.read(&mut [0]).unwrap(), 0);
    // A process that ends closes its connection, a lower number, before the pipe.
    (&stream).write_all(b"x").expect("the pipe ended only with the process that tells collab");
}

#[test]
fn a_collab_that_does_not_read_a_gh_call_leaves_no_process_behind() {
    let trial = Trial::new("exec sleep 60");
    let listener = UnixListener::bind(trial.at("sock")).unwrap();
    let mut gh = trial.shell("exec gh run watch 51", true).spawn().unwrap();
    let (stream, _) = listener.accept().unwrap();
    let peer = ipc::peer_pid(&stream).unwrap() as i32;
    let start = Instant::now();
    assert!(lives(peer));
    until("it must end by itself", || !lives(peer));
    assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
    // gh waits for no child that it did not start.
    let all = Command::new("ps").args(["-A", "-o", "ppid="]).output().unwrap();
    assert!(gh.try_wait().unwrap().is_none());
    assert!(!String::from_utf8(all.stdout).unwrap().lines().any(|parent| parent.trim() == gh.id().to_string()));
    gh.kill().unwrap();
    gh.wait().unwrap();
}

#[test]
fn a_poll_of_a_gh_that_ends_at_once_is_kept_until_its_loop_ends() {
    let trial = Trial::new(r#"[ "$2" = list ] && echo 7 || echo in_progress"#);
    let paths = Paths::new(trial.at("work"), trial.at("sock"));
    let (hub, server) = server::start(&paths).unwrap();
    hub.set_roster(vec!["ann".into()]);
    let until_runs = |what: &str, count| until(what, || hub.runs.list().len() == count);
    let hold = "touch \"$F.polled\"; while ! [ -e \"$F.go\" ]; do sleep 0.02; done";
    let forms = [
        format!("gh run view $(gh run list --limit 1) | grep o | cut -c1-4 | head -n 2; {hold}"),
        format!("cargo --version; gh run view 7 >/dev/null 2>&1; {hold}"),
        format!("cargo --version; N=7; gh run view $N; {hold}"),
        format!("seen=$(echo x); cd . && {{ cargo --version; gh run view $(gh run list) | head -n 2; {hold}; }}"),
        format!("seen=$(echo x); gh run view 7; {hold}"),
        format!("N=7; gh run view $N | grep o | cut -c1-4; {hold}"),
    ];
    for (i, form) in forms.iter().enumerate() {
        let (polled, go) = (trial.at(&format!("{i}.polled")), trial.at(&format!("{i}.go")));
        let mut cmd = trial.shell(form, true);
        let mut child = proc::spawn_group(cmd.env("F", trial.at(&i.to_string())).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
        until("the poll must end", || polled.exists());
        until_runs(form, 1);
        assert_eq!((hub.runs.list()[0].session, hub.runs.list()[0].report.number), (child.id(), Some(7)), "{form}");
        std::fs::write(go, "").unwrap();
        child.wait().unwrap();
        proc::ended(child.id());
        until_runs("the end of the loop ends its row", 0);
    }
    // One short call leaves nothing, also when collab reads it late.
    let mut child = proc::spawn_group(trial.shell("gh run view 7", true).stdout(Stdio::null())).unwrap();
    assert!(child.wait().unwrap().success());
    proc::ended(child.id());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(hub.runs.list(), []);
    server.close().unwrap();
}

/// The fake gh answers as the real one does off a terminal.
#[test]
fn a_poll_that_names_no_run_shows_none() {
    let trial = Trial::new(
        r#"case "$*" in
"run list"*) printf 'in_progress CI 99\nin_progress CI 70\n' ;;
"run view --job 700"|"run view 99 --job 700"|"run view 99 -j 700") echo 'in_progress CI 70' ;;
"pr checks") echo 'pending CI 5' ;;
"run view 99") echo 'in_progress CI 99' ;;
*) echo 'run or job ID required when not running interactively' >&2; exit 1 ;;
esac"#,
    );
    let collab = trial.collab();
    for pipe in ["grep CI | head -n 1", "grep CI | sed 's/ CI//' | head -n 1", "sed 's/ CI//' | grep in_ | cut -c1-11 | head -n 1"] {
        for call in [
            "gh run list --limit 2",
            "gh run view",
            "gh run view ''",
            "gh run view --job 700",
            "gh run view 99 --job 700",
            "gh run view 99 -j 700",
            "gh pr checks",
        ] {
            let line = format!("for i in 1 2; do {call} | {pipe}; done");
            let (bare, watched) = (trial.shell(&line, false).output().unwrap(), trial.output(&line));
            assert_eq!((watched.status, watched.stdout, watched.stderr), (bare.status, bare.stdout, bare.stderr), "{line}");
        }
        // The poll with only a run number is told, and nothing else was before it.
        assert_eq!(trial.output(&format!("gh run view 99 | {pipe}")).stdout.split(|b| *b == b' ').next().unwrap().trim_ascii_end(), b"in_progress");
        assert_eq!(told(&collab), [r#"collab-run {"member":"ann","run":"gh run view","number":99}"#], "{pipe}");
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(collab.try_recv().is_err());
}

/// The process that the shell started is the real program itself.
fn is_bare(trial: &Trial, line: &str, more: &[(&str, &str)]) -> bool {
    let mut cmd = trial.shell(&format!("exec {line}"), true);
    let child = cmd.envs(more.iter().copied()).stdout(Stdio::piped()).spawn().unwrap();
    let pid = child.id();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim() == pid.to_string()
}

#[test]
fn a_run_that_is_not_watched_is_the_real_program_and_tells_nothing() {
    let trial = Trial::new("echo $$");
    let run = "cargo test";
    assert!(is_bare(&trial, run, &[]), "no collab listens");
    let collab = trial.collab();
    assert!(!is_bare(&trial, run, &[]));
    assert_eq!(told(&collab).len(), 1);
    for (line, var, value) in [
        (run, INSIDE, "1"),
        ("gh run view 5", INSIDE, "1"),
        (run, WATCH, "0"),
        (run, SOCKET, ""),
        (run, "COLLAB_MEMBER", ""),
        ("cargo fmt", WATCH, ""),
        ("gh pr list", WATCH, ""),
        ("gh run view 5 -R not-a-repository", WATCH, ""),
        ("go version", WATCH, ""),
    ] {
        assert!(is_bare(&trial, line, &[(var, value)]), "{line} with {var}={value}");
    }
    assert!(collab.try_recv().is_err());
}

#[test]
fn what_a_watched_run_starts_is_not_watched_again() {
    let trial = Trial::new(r#"[ "$1" = clippy ] || cargo clippy; echo "$1""#);
    let collab = trial.collab();
    assert_eq!(trial.output("cargo test").stdout, b"clippy\ntest\n");
    assert_eq!(told(&collab), [r#"collab-run {"member":"ann","run":"cargo test"}"#]);
    assert!(collab.try_recv().is_err());
}

#[test]
fn another_group_s_folder_is_no_real_program_and_a_missing_one_is_the_shell_s_error() {
    let trial = Trial::new("echo real");
    let outer = trial.at("outer").join(DIR);
    std::fs::create_dir_all(&outer).unwrap();
    for (folder, name) in [(&outer, "cargo"), (&trial.at("work"), "go")] {
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_collab"), folder.join(name)).unwrap();
    }
    let path = format!("{}:{}:{}", trial.at(DIR).display(), outer.display(), trial.at("work").display());
    let run = |tool: &str, path: &str| trial.shell(tool, true).env("PATH", path).output().unwrap();
    let real = format!("{path}:{}:/usr/bin:/bin", trial.at("real").display());
    assert_eq!(run("cargo test", &real).stdout, b"real\n");
    assert_eq!(run("go test", &real).stdout, b"real\n");
    let missing = run("cargo test", &path);
    assert_eq!((missing.status.code(), &missing.stderr[..]), (Some(127), &b"cargo: command not found\n"[..]));
}

#[test]
fn a_run_goes_on_when_collab_ends_refuses_or_does_not_read() {
    let trial = Trial::new(r"touch started; hold; i=1; while [ $i -le 5 ]; do echo '    PASS [ 0.1s] ('$i'/5) c a'; sleep 0.12; i=$((i+1)); done; exit 9");
    let listener = UnixListener::bind(trial.at("sock")).unwrap();
    for reads in [true, false] {
        for file in ["started", "go"] {
            let _ = std::fs::remove_file(trial.at("work").join(file));
        }
        let child = trial.shell("exec cargo nextest run", true).stdout(Stdio::piped()).spawn().unwrap();
        let (stream, _) = listener.accept().unwrap();
        until("the run must start", || trial.at("work/started").exists());
        // An older collab closes at the first line; one that hangs reads none.
        let kept: Option<UnixStream> = (!reads).then_some(stream);
        std::fs::write(trial.at("work/go"), "").unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!((out.status.code(), out.stdout.split(|b| *b == b'\n').count()), (Some(9), 6));
        drop(kept);
    }
}

/// The recorded output of each tool, its first line of progress and its last.
const RECORDED: [(&str, &str, &str, &str); 7] = [
    (
        "cargo clippy --all-targets",
        "cargo-clippy-1.101.0.txt",
        r#""state":"building","step":""#,
        r#"{"state":"building","step":"finished","warnings":5,"errors":0}"#,
    ),
    ("cargo check", "cargo-check-1.101.0.txt", r#""state":"building","#, r#"{"state":"building","step":"failed","warnings":0,"errors":2}"#),
    ("cargo -q build", "cargo-clippy-quiet-1.101.0.txt", r#""state":"building","warnings""#, r#"{"state":"building","warnings":3,"errors":0}"#),
    ("cargo test", "cargo-test-1.101.0.txt", r#""state":"testing","#, r#"{"state":"testing","done":7,"total":7,"failed":1}"#),
    ("cargo test -- -q", "cargo-test-quiet-1.101.0.txt", r#""state":"testing","#, r#"{"state":"testing","done":7,"total":7,"failed":1}"#),
    ("go test ./...", "go-test-1.27.4.txt", r#""state":"packages","#, r#"{"state":"packages","done":3,"failed":2}"#),
    ("go test -json ./...", "go-test-1.27.4.jsonl", r#""state":"testing","#, r#"{"state":"testing","done":5,"failed":1}"#),
];

fn recorded(file: &str) -> Trial {
    Trial::new(&format!("cat '{}/tests/fixtures/{file}'; echo 'build error' >&2; exit 101", env!("CARGO_MANIFEST_DIR")))
}

#[test]
fn collab_gets_the_counts_of_each_tool() {
    for (line, file, first, last) in RECORDED {
        let trial = recorded(file);
        let collab = trial.collab();
        let bare = trial.shell(line, false).output().unwrap();
        let watched = trial.output(line);
        assert_eq!((watched.status.code(), &watched.stdout, &watched.stderr), (Some(101), &bare.stdout, &bare.stderr), "{line}");
        let told = told(&collab);
        assert!(told[1].contains(first), "{line}: {told:?}");
        assert_eq!(told.last().unwrap(), last, "{line}");
        // A filter after the run takes nothing from the counts.
        trial.output(&format!("{line} 2>&1 | tail -n 1"));
        assert_eq!(self::told(&collab).last().unwrap(), last, "{line}");
    }
    // Cargo writes no count of its JSON messages on stderr.
    for line in ["cargo clippy --message-format json", "cargo check -p a --message-format=json-diagnostic-short"] {
        let trial = recorded("cargo-clippy-1.101.0.txt");
        let collab = trial.collab();
        trial.output(line);
        assert_eq!(told(&collab).last().unwrap(), r#"{"state":"building","step":"finished","warnings":0,"errors":0}"#, "{line}");
    }
    // What follows `-args` is for the tests.
    let trial = recorded("go-test-1.27.4.txt");
    let collab = trial.collab();
    trial.output("go test ./... -args -json");
    assert_eq!(told(&collab).last().unwrap(), r#"{"state":"packages","done":3,"failed":2}"#);
}

/// A collab from before these counts ends the connection at their first line.
#[test]
fn a_collab_that_refuses_the_counts_changes_nothing_for_the_command() {
    for (line, file, ..) in RECORDED {
        let trial = recorded(file);
        let bare = trial.shell(line, false).output().unwrap();
        let listener = UnixListener::bind(trial.at("sock")).unwrap();
        let old = std::thread::spawn(move || {
            let mut lines = BufReader::new(listener.accept().unwrap().0).lines();
            lines.next().unwrap().unwrap();
            lines.next().unwrap().unwrap()
        });
        let start = Instant::now();
        let watched = trial.output(line);
        assert!(start.elapsed() < WAIT / 2, "{line}");
        assert_eq!((watched.status.code(), &watched.stdout, &watched.stderr), (Some(101), &bare.stdout, &bare.stderr), "{line}");
        assert!(old.join().unwrap().contains("state"), "{line}");
    }
}

#[test]
fn a_signal_to_the_command_alone_reaches_the_program() {
    for (sent, name) in [(libc::SIGTERM, "TERM"), (libc::SIGINT, "INT"), (libc::SIGUSR1, "USR1")] {
        let trial = Trial::new(&format!("trap 'echo got; exit 5' {name}; echo ready; while :; do sleep 0.05; done"));
        let _collab = trial.collab();
        let mut child = trial.shell("exec cargo test", true).stdout(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        signal(&child, sent);
        out.read_line(&mut line).unwrap();
        assert_eq!((line.as_str(), child.wait().unwrap().code()), ("ready\ngot\n", Some(5)));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_kill_of_the_command_alone_leaves_no_program() {
    let trial = Trial::new("echo $$ > pid; exec sleep 30");
    let collab = trial.collab();
    let mut child = trial.shell("exec cargo test", true).spawn().unwrap();
    until("the program must start", || pid_in(&trial.at("work/pid")).is_some());
    signal(&child, libc::SIGKILL);
    child.wait().unwrap();
    let pid = pid_in(&trial.at("work/pid")).unwrap();
    until("the program must end", || !lives(pid));
    assert_eq!(told(&collab).len(), 1);
}

#[test]
fn a_program_left_behind_does_not_hold_the_command_and_its_output_still_comes() {
    for redirect in ["", "2>&1"] {
        let trial = Trial::new("(hold; echo late; echo late >&2) & echo early");
        let collab = trial.collab();
        // A shell waits for the command, not for the end of its output.
        let line = format!("{{ cargo test; echo over $?; }} {redirect}");
        let mut child = trial.shell(&line, true).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut text = String::new();
        out.read_line(&mut text).unwrap();
        out.read_line(&mut text).unwrap();
        assert_eq!(text, "early\nover 0\n");
        assert_eq!(told(&collab).len(), 1);
        std::fs::write(trial.at("work/go"), "").unwrap();
        out.read_to_string(&mut text).unwrap();
        child.stderr.take().unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "early\nover 0\nlate\nlate\n");
        child.wait().unwrap();
    }
}

#[test]
fn a_program_left_behind_that_always_writes_does_not_hold_the_command() {
    let trial = Trial::new("yes & echo $! > pid");
    let _collab = trial.collab();
    let start = Instant::now();
    assert!(trial.output("cargo test > /dev/null 2>&1").status.success());
    assert!(start.elapsed() < WAIT / 2);
    let pid = pid_in(&trial.at("work/pid")).unwrap();
    assert!(lives(pid));
    // SAFETY: the program that this test started, which still runs.
    unsafe { libc::kill(pid, libc::SIGKILL) };
}

#[test]
fn a_stop_ends_a_native_call_s_run_before_and_while_it_runs() {
    let trial = Trial::new("echo $$ > pid; exec sleep 30");
    let collab = trial.collab();
    let vars = trial.vars(true);
    let env = shell::Env { member: Some("ann"), target: None, vars: &vars };
    let call = |stop: &AtomicBool| {
        let start = Instant::now();
        shell::run_moving("touch shell; cargo test | cat", &trial.at("work"), env, Duration::from_secs(30), stop, None, |_| Ok(())).unwrap();
        assert!(start.elapsed() < WAIT);
    };
    call(&AtomicBool::new(true));
    assert!(!trial.at("work/shell").exists() && collab.try_recv().is_err());

    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| call(&stop));
        until("the program must start", || pid_in(&trial.at("work/pid")).is_some());
        stop.store(true, Ordering::Relaxed);
    });
    let pid = pid_in(&trial.at("work/pid")).unwrap();
    until("the program must end", || !lives(pid));
    assert_eq!(told(&collab).len(), 1);
}

#[test]
fn a_native_call_s_run_stays_in_the_session_of_the_call_also_in_another_group() {
    for (line, same_group) in [("cargo test | cat", true), ("bash -c 'set -m; cargo test & wait'", false)] {
        let trial = Trial::new("echo $$ > pid; hold");
        let _collab = trial.collab();
        let vars = trial.vars(true);
        let env = shell::Env { member: Some("ann"), target: None, vars: &vars };
        let (tx, call) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let started = |pid| {
                    tx.send(pid as i32).unwrap();
                    Ok(())
                };
                shell::run_moving(line, &trial.at("work"), env, WAIT, &AtomicBool::new(false), None, started).unwrap();
            });
            until("the program must start", || pid_in(&trial.at("work/pid")).is_some());
            let pid = pid_in(&trial.at("work/pid")).unwrap();
            // SAFETY: both take a pid and no pointer.
            let (session, group) = unsafe { (libc::getsid(pid), libc::getpgid(pid)) };
            std::fs::write(trial.at("work/go"), "").unwrap();
            let call = call.recv().unwrap();
            assert_eq!((session, group == call), (call, same_group), "{line}");
        });
    }
}

#[test]
fn no_secret_leaves_an_argument_or_the_output_and_no_file_is_written() {
    // It looks like a crate's name, a test's name and a repository's.
    const SECRET: &str = "ghp_FAKEfake0123456789abcdefABCDEF012345";
    let trial = Trial::new(&format!(
        "echo {SECRET}; echo 'TOKEN={SECRET}' >&2; echo '    PASS [ 0.1s] (1/2) {SECRET} {SECRET}'; echo '    {SECRET} [ 0.1s] (2/2) c a'
        printf 'running 1 test\ntest {SECRET} ... FAILED\nok  \t{SECRET}\t0.1s\n'
        printf '   Compiling app v0.1.0-{SECRET} (/{SECRET})\nwarning: {SECRET}\n --> {SECRET}\n'"
    ));
    let collab = trial.collab();
    let files = || {
        let mut found = Vec::new();
        let mut left = vec![trial.dir.path().to_owned()];
        while let Some(dir) = left.pop() {
            for entry in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap()) {
                found.push(entry.path());
                left.extend(entry.file_type().unwrap().is_dir().then(|| entry.path()));
            }
        }
        found.sort();
        found
    };
    let before = files();
    let mut lines = Vec::new();
    for line in [
        format!("cargo --config env.A={SECRET} nextest run {SECRET} --profile {SECRET} -- {SECRET} -p {SECRET}"),
        format!("cargo test --features {SECRET} -p {SECRET} --package a"),
        format!("go test -run {SECRET} ./{SECRET}"),
        format!("cargo clippy --features {SECRET} -- -A {SECRET}"),
        format!("gh run view 5 --jq {SECRET} -R o/r"),
    ] {
        let mut cmd = trial.shell(&line, true);
        let out = cmd.env("HOME", trial.dir.path()).env("TMPDIR", trial.dir.path()).output().unwrap();
        assert!(out.status.success(), "{line}: {}", String::from_utf8_lossy(&out.stderr));
        let mut told = told(&collab);
        assert!(told.iter().all(|line| !line.contains(SECRET)), "{told:?}");
        // The time decides which counts go before the last one.
        told.drain(1..told.len().max(2) - 1);
        lines.extend(told);
    }
    assert_eq!(
        lines,
        [
            r#"collab-run {"member":"ann","run":"cargo nextest run"}"#,
            r#"{"state":"testing","done":1,"total":2,"failed":0}"#,
            r#"collab-run {"member":"ann","run":"cargo test"}"#,
            r#"{"state":"testing","done":1,"total":1,"failed":1}"#,
            r#"collab-run {"member":"ann","run":"go test"}"#,
            r#"{"state":"packages","done":1,"failed":0}"#,
            r#"collab-run {"member":"ann","run":"cargo clippy"}"#,
            r#"{"state":"building","step":"compiling","crate":"app","warnings":1,"errors":0}"#,
            r#"collab-run {"member":"ann","run":"gh run view","number":5,"repo":"o/r"}"#,
        ]
    );
    assert_eq!(files(), before);
}

#[test]
fn a_nonblocking_output_gets_every_byte() {
    let trial = Trial::new("i=0; while [ $i -lt 20000 ]; do echo 0123456789; i=$((i+1)); done");
    let _collab = trial.collab();
    let (mut read, write) = std::io::pipe().unwrap();
    use std::os::fd::AsRawFd;
    // SAFETY: the pipe is open, and the call takes integers.
    assert_eq!(unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) }, 0);
    let mut child = trial.shell("exec cargo test", true).stdout(write).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let mut out = Vec::new();
    read.read_to_end(&mut out).unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(out.len(), 20000 * 11);
    let _ = std::io::stdout().flush();
}
