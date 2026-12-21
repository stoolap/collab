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

//! Fake servers are `sh -c` scripts; their first argument is a directory
//! they write what they saw to.

use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use super::*;
use crate::mcp::{self, Why};

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{}}}"#;
const LIST: &str = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"peek","description":"Look","inputSchema":{"type":"object"}}]}}"#;

fn script(body: &str, seen: &Path) -> Vec<String> {
    vec!["-c".into(), format!("echo $$ > \"$1/pid\"; {body}"), "sh".into(), seen.to_str().unwrap().into()]
}

fn launch<'a>(args: &'a [String], env: &'a [(String, String)], dir: &'a Path) -> Launch<'a> {
    Launch { program: "/bin/sh", args, env, dir, stderr: false }
}

fn discover(args: &[String], dir: &Path, idle: Duration) -> Result<mcp::Discovery, Why> {
    let stop = AtomicBool::new(false);
    mcp::discover_stdio_within("fake", &launch(args, &[], dir), &stop, idle, Duration::from_secs(20)).map_err(|e| e.why)
}

/// A working directory as collab makes it: writable by its owner only.
fn private() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new().permissions(fs::Permissions::from_mode(0o700)).tempdir().unwrap()
}

#[test]
#[ignore = "measure on a quiet core"]
fn mcp_stdio_round_trip_cost() {
    let dir = private();
    let args = ["-c".into(), format!("while IFS= read -r line; do printf '%s\\n' '{INIT}'; done")];
    let stop = AtomicBool::new(false);
    let limits = Limits { stop: &stop, idle: Duration::from_secs(10), until: Instant::now() + Duration::from_secs(60) };
    let mut process = Process::start(&launch(&args, &[], dir.path()), &limits).unwrap();
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let request = br#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#;
    process.exchange(request, &limits).unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Ordering::Relaxed), crate::ALLOC_BYTES.load(Ordering::Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        assert!(process.exchange(request, &limits).unwrap().is_some());
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Ordering::Relaxed) - allocs, crate::ALLOC_BYTES.load(Ordering::Relaxed) - bytes);
}

fn alive(pid: &str) -> bool {
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output().unwrap();
    out.stdout.first().is_some_and(|s| *s != b'Z')
}

/// Whether the process the script wrote to `seen/name` is gone within a
/// second.
fn gone(seen: &Path, name: &str) -> bool {
    let pid = fs::read_to_string(seen.join(name)).unwrap();
    (0..50).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        !alive(&pid)
    })
}

#[test]
fn a_local_server_lists_its_tools_past_notifications_other_answers_and_its_own_requests() {
    let (base, seen) = (private(), tempfile::tempdir().unwrap());
    let notes = r#"{"jsonrpc":"2.0","method":"notifications/message","params":{}}"#;
    let request = r#"{"jsonrpc":"2.0","id":7,"method":"roots/list"}"#;
    let other = r#"{"jsonrpc":"2.0","id":99,"result":{}}"#;
    let body = format!(
        "pwd > \"$1/cwd\"; env > \"$1/env\"; read l; echo \"$l\" >> \"$1/in\"; printf '%s\\n' '{notes}' '{request}' '{other}' '{INIT}'; \
         for i in 1 2 3; do read l; echo \"$l\" >> \"$1/in\"; done; printf '%s\\n' '{LIST}'; read l"
    );
    let work = base.path().join("fake.run");
    let found = discover(&script(&body, seen.path()), &work, Duration::from_secs(10)).unwrap();
    assert_eq!(found.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["peek"]);
    let sent = fs::read_to_string(seen.path().join("in")).unwrap();
    let sent: Vec<serde_json::Value> = sent.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(sent[0]["method"], "initialize");
    assert_eq!((sent[1]["id"].as_u64(), sent[1]["error"]["code"].as_i64()), (Some(7), Some(-32601)));
    assert_eq!(sent[2]["method"], "notifications/initialized");
    assert_eq!((sent[3]["method"].as_str(), sent[3]["id"].as_u64()), (Some("tools/list"), Some(2)));
    assert!(gone(seen.path(), "pid"));
    // the directory it was given, made private, kept after it
    let cwd = fs::read_to_string(seen.path().join("cwd")).unwrap();
    assert_eq!(Path::new(cwd.trim()), fs::canonicalize(&work).unwrap());
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(fs::metadata(&work).unwrap().permissions().mode() & 0o777, 0o700);
    // only the inherited variables
    let env = fs::read_to_string(seen.path().join("env")).unwrap();
    for line in env.lines() {
        let name = line.split('=').next().unwrap();
        assert!(INHERITED.contains(&name) || ["PWD", "SHLVL", "_", "OLDPWD"].contains(&name), "{name} reached the server");
    }
}

#[test]
fn a_local_server_gets_the_persons_variables_and_no_other() {
    let (base, seen) = (private(), tempfile::tempdir().unwrap());
    let args = script("env > \"$1/env\"", seen.path());
    let env = [("FAKE_KEY".to_owned(), "fake value".to_owned()), ("PATH".to_owned(), "/fake/bin:/usr/bin:/bin".to_owned())];
    let stop = AtomicBool::new(false);
    let result = mcp::discover_stdio_within("fake", &launch(&args, &env, base.path()), &stop, Duration::from_secs(5), Duration::from_secs(5));
    assert!(result.is_err());
    let seen_env = fs::read_to_string(seen.path().join("env")).unwrap();
    assert!(seen_env.lines().any(|l| l == "FAKE_KEY=fake value"));
    assert!(seen_env.lines().any(|l| l == "PATH=/fake/bin:/usr/bin:/bin"));
    assert!(!seen_env.contains("CARGO") && !seen_env.contains("NEXTEST"));
}

#[test]
fn each_bad_answer_ends_in_bounded_time_with_its_reason_and_no_process() {
    let base = private();
    let cases: [(&str, Why); 4] = [
        // a line longer than BODY_MAX, read only that far
        ("head -c 5000000 /dev/zero | tr '\\0' a; sleep 30", Why::TooLong),
        ("echo not json; sleep 30", Why::Protocol("a line of the server's output is not JSON")),
        ("sleep 30", Why::Idle),
        ("exit 0", Why::Protocol("the server's process ended")),
    ];
    for (body, why) in cases {
        let seen = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let error = discover(&script(body, seen.path()), base.path(), Duration::from_millis(1500)).unwrap_err();
        // a write to a process that ended may fail before its read does
        let ended = matches!(error, Why::Io(_)) && matches!(why, Why::Protocol("the server's process ended"));
        assert!(error == why || ended, "{body}: {error:?}");
        assert!(started.elapsed() < Duration::from_secs(5), "{body}");
        assert!(gone(seen.path(), "pid"), "{body}");
    }
}

/// A working directory that is a link starts nothing and says why.
#[test]
fn a_linked_working_directory_starts_nothing() {
    let (base, seen) = (private(), tempfile::tempdir().unwrap());
    let work = base.path().join("fake.run");
    std::os::unix::fs::symlink(seen.path(), &work).unwrap();
    let error = discover(&script("", seen.path()), &work, Duration::from_secs(5)).unwrap_err();
    assert!(matches!(&error, Why::Refused(why) if why.starts_with("cannot use its working directory")), "{error:?}");
    assert!(!seen.path().join("pid").exists());
}

#[test]
fn a_server_that_reads_no_stdin_ends_the_write_in_bounded_time() {
    let (base, seen) = (private(), tempfile::tempdir().unwrap());
    let args = script("sleep 30", seen.path());
    let stop = AtomicBool::new(false);
    let limits = Limits { stop: &stop, idle: Duration::from_millis(500), until: Instant::now() + Duration::from_secs(20) };
    let mut process = Process::start(&launch(&args, &[], base.path()), &limits).unwrap();
    // more than a pipe holds
    let body = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"x","params":"{}"}}"#, "a".repeat(1 << 20));
    let started = Instant::now();
    assert_eq!(process.exchange(body.as_bytes(), &limits), Err(Why::Idle));
    drop(process);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(gone(seen.path(), "pid"));
}

#[test]
fn stop_ends_a_blocked_write_and_a_wait_at_once() {
    let (base, seen) = (private(), tempfile::tempdir().unwrap());
    let args = script("sleep 30", seen.path());
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let limits = Limits { stop: &stop, idle: Duration::from_secs(60), until: Instant::now() + Duration::from_secs(60) };
        let mut process = Process::start(&launch(&args, &[], base.path()), &limits).unwrap();
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            stop.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let body = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"x","params":"{}"}}"#, "a".repeat(1 << 20));
        assert_eq!(process.exchange(body.as_bytes(), &limits), Err(Why::Stopped));
        drop(process);
        assert!(started.elapsed() < Duration::from_secs(3));
    });
    assert!(gone(seen.path(), "pid"));
}

#[test]
fn a_stop_or_a_spent_limit_before_the_start_starts_nothing() {
    let base = private();
    for (stopped, total, why) in [(true, Duration::from_secs(20), Why::Stopped), (false, Duration::ZERO, Why::TooLong)] {
        let seen = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(stopped);
        let args = script("sleep 30", seen.path());
        let result = mcp::discover_stdio_within("fake", &launch(&args, &[], base.path()), &stop, Duration::from_secs(5), total);
        assert_eq!(result.unwrap_err().why, why);
        std::thread::sleep(Duration::from_millis(100));
        assert!(!seen.path().join("pid").exists(), "{why:?}");
    }
}

/// A reader that counts the bytes it gave.
struct Counted<R>(R, std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.fetch_add(n, Ordering::Relaxed);
        Ok(n)
    }
}

#[test]
fn a_fast_server_fills_no_more_than_the_lines_channel_and_frees_the_reader_at_the_close() {
    let count = std::sync::Arc::default();
    let out = BufReader::new(Counted(io::repeat(b'\n'), std::sync::Arc::clone(&count)));
    let (line, lines) = mpsc::sync_channel(LINES);
    let reader = std::thread::spawn(move || read_lines(out, &line));
    std::thread::sleep(Duration::from_millis(200));
    // one buffer's worth, however long it runs
    assert!(count.load(Ordering::Relaxed) <= 64 << 10, "{count:?}");
    assert!(!reader.is_finished());
    drop(lines);
    let started = Instant::now();
    while !reader.is_finished() && started.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(reader.is_finished());
}

#[test]
fn a_server_flooding_notifications_ends_in_bounded_time_with_no_process() {
    let (base, seen) = (private(), tempfile::tempdir().unwrap());
    let body = r#"read l; yes '{"jsonrpc":"2.0","method":"notifications/message","params":{}}'"#;
    let started = Instant::now();
    assert_eq!(discover(&script(body, seen.path()), base.path(), Duration::from_secs(5)).unwrap_err(), Why::TooLong);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(gone(seen.path(), "pid"));
}

#[test]
fn a_grandchild_that_keeps_stdout_open_holds_no_wait() {
    let (base, seen) = (private(), tempfile::tempdir().unwrap());
    // a session of its own, out of the group's reach; it inherits stdout
    let body = "perl -MPOSIX -e 'POSIX::setsid() > 0 or die; exec @ARGV' sleep 300 & echo $! > \"$1/grandchild\"; sleep 30";
    let started = Instant::now();
    assert_eq!(discover(&script(body, seen.path()), base.path(), Duration::from_millis(500)).unwrap_err(), Why::Idle);
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(gone(seen.path(), "pid"));
    assert!(gone(seen.path(), "grandchild"));
}

#[test]
fn ctrl_c_during_add_ends_the_servers_tree() {
    let (base, seen) = (private(), tempfile::tempdir().unwrap());
    let body = "sleep 300 & echo $! > \"$1/grandchild\"; sleep 30";
    let args = script(body, seen.path());
    let interrupt = Interrupt::catch();
    let started = Instant::now();
    let result = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            // SAFETY: a signal to this process, which `catch` handles
            unsafe { libc::kill(libc::getpid(), libc::SIGINT) };
        });
        mcp::discover_stdio("fake", &launch(&args, &[], base.path()), interrupt.flag())
    });
    drop(interrupt);
    assert_eq!(result.unwrap_err().why, Why::Stopped);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(gone(seen.path(), "pid"));
    assert!(gone(seen.path(), "grandchild"));
}

#[test]
fn a_name_resolves_from_absolute_path_entries_only() {
    let disk = tempfile::tempdir().unwrap();
    let (here, bin, plain) = (disk.path().join("here"), disk.path().join("bin"), disk.path().join("plain"));
    for dir in [&here, &bin, &plain] {
        fs::create_dir(dir).unwrap();
    }
    let runnable = |path: &Path| {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    runnable(&here.join("fake-server"));
    runnable(&bin.join("fake-server"));
    fs::write(plain.join("fake-server"), "not a program").unwrap();
    // `here` named from the working directory, which the test leaves as
    // it is: the other tests in this process share it
    let cwd = std::env::current_dir().unwrap();
    let up: std::path::PathBuf = cwd.components().skip(1).map(|_| "..").collect();
    let near = up.join(here.strip_prefix("/").unwrap());
    let path = std::env::join_paths([Path::new("."), Path::new(""), &near, &plain, &bin]).unwrap();
    let found = resolve("fake-server", Some(&path)).unwrap();
    assert_eq!(found, bin.join("fake-server").to_str().unwrap());
    assert!(resolve("fake-server", Some(near.as_os_str())).unwrap_err().contains("No program named fake-server"));
    // a path is made absolute, never looked up
    let named = near.join("fake-server");
    assert_eq!(resolve(named.to_str().unwrap(), None).unwrap(), cwd.join(&named).to_str().unwrap());
    assert!(resolve(plain.join("fake-server").to_str().unwrap(), None).unwrap_err().contains("not a program"));
    assert!(resolve("", None).is_err());
}
