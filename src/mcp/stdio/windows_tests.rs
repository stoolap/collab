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

//! What `proc::end_child` leaves on Windows: nothing the child started.

use super::*;
use crate::browser::tests::processes::running;

const PID_FILE: &str = "COLLAB_TEST_SERVER_CHILD_PID";
const ARGS: [&str; 4] = ["--exact", "mcp::stdio::windows_tests::a_process_with_a_child", "--ignored", "--nocapture"];

/// Run as its own process by the tests below: starts a command, says its
/// pid on a file, and does not end when its stdin closes.
#[test]
#[ignore]
fn a_process_with_a_child() {
    let Some(file) = std::env::var_os(PID_FILE) else { return };
    let mut ping = Command::new("ping.exe").args(["-n", "300", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
    std::fs::write(file, ping.id().to_string()).unwrap();
    let _ = ping.wait();
}

/// The pid of the command once it has started.
fn started(file: &Path) -> u32 {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(pid) = std::fs::read_to_string(file).ok().and_then(|pid| pid.parse().ok()) {
            assert!(running(pid));
            return pid;
        }
        assert!(Instant::now() < until, "the process never started its command");
        thread::sleep(POLL);
    }
}

/// One look can take seconds, so the last one starts after the limit.
fn gone(pid: u32) -> bool {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let last = Instant::now() >= until;
        if !running(pid) {
            return true;
        }
        if last {
            return false;
        }
        thread::sleep(POLL);
    }
}

/// Through its job, and through `taskkill` for a child that has none.
#[test]
fn the_end_of_a_child_ends_what_it_started() {
    for job in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pid");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(ARGS).env(PID_FILE, &file).stdout(Stdio::null());
        let mut child = if job { proc::spawn_hidden(&mut cmd) } else { cmd.spawn() }.unwrap();
        let ping = started(&file);
        assert_eq!(proc::group_left(child.id()), job);
        proc::end_child(&mut child);
        assert!(child.try_wait().unwrap().is_some(), "job {job}: the child still runs");
        assert!(gone(ping), "job {job}: ping {ping} outlived the end");
    }
}

#[test]
fn a_dropped_server_ends_with_what_it_started() {
    let dir = crate::platform::files::private_temp_dir().tempdir().unwrap();
    let file = dir.path().join("pid");
    let exe = std::env::current_exe().unwrap();
    let launch = Launch {
        program: exe.to_str().unwrap(),
        args: &ARGS.map(str::to_owned),
        env: &[(PID_FILE.to_owned(), file.to_str().unwrap().to_owned())],
        dir: dir.path(),
        stderr: false,
    };
    let stop = AtomicBool::new(false);
    let limits = Limits { stop: &stop, idle: Duration::from_secs(30), until: Instant::now() + Duration::from_secs(60) };
    let Ok(server) = Process::start(&launch, &limits) else { panic!("the server did not start") };
    let ping = started(&file);
    drop(server);
    assert!(gone(ping), "ping {ping} outlived the server");
}
