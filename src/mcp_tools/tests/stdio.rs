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

//! Members' calls to a local server. A fake server is an `sh -c` script
//! that keeps each line it reads in `$1/in` and the pid of each of its
//! processes in `$1/pids`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::*;
use crate::mcp::fake::{ANSWER, Local, gone, local as fake, peek, script};

const FULL: &str = "mcp__local__peek";

impl Local {
    fn pin(&self, member: &str, args: &Value) -> Pinned {
        pin(&self.dir, member, OPENAI, FULL, "Look", &json!({"type": "object"}), args).unwrap()
    }

    /// Member `member`'s call, its conversation having called the server
    /// before if `earlier`.
    fn call(&self, member: &str, stop: &AtomicBool, earlier: bool) -> (String, bool) {
        run(&self.pool, &self.dir, FULL, &self.pin(member, &json!({})), stop, || Ok(()), &|| earlier)
    }
}

/// How a call that was sent and got no result begins.
const UNKNOWN: &str = "mcp__local__peek result unknown: the call went to the server, but its result did not come";

/// The most a stopped or late call may take. A loaded machine can give a test
/// no CPU for a second. The servers here are busy for longer than this.
const SOON: Duration = Duration::from_secs(2);

fn answer(n: u32, pid: &str) -> (String, bool) {
    (format!("{OUTPUT_HEAD}call {n} of {pid}"), false)
}

/// A new conversation is offered the tools the person approved as the
/// record keeps them: no process starts for it.
#[test]
fn a_local_servers_tools_are_offered_from_its_record_with_no_process() {
    let f = fake("", ANSWER);
    let offer = offer(&f.dir, OPENAI, &no_stop());
    assert_eq!(offer.tools, [(FULL.to_owned(), peek())]);
    assert!(offer.notes.is_empty(), "{:?}", offer.notes);
    assert!(f.pids().is_empty());
    assert_eq!(f.pool.running("ann"), 0);
}

#[test]
fn a_call_stopped_before_its_turn_does_not_start_a_process() {
    let f = fake("", ANSWER);
    let (text, is_error) = f.call("ann", &AtomicBool::new(true), false);
    assert!(is_error && text.contains("not sent"), "{text}");
    assert!(f.pids().is_empty());
}

#[test]
fn a_project_disabled_local_server_starts_no_process_and_does_not_stop_other_offers() {
    let f = fake("", ANSWER);
    let stop = no_stop();
    mcp_config::set_project_disabled(&f.dir, "local", 1, true).unwrap();
    assert!(crate::mcp_tools::offer(&f.pool, &f.dir, 1, OPENAI, &stop).tools.is_empty());
    assert!(f.pids().is_empty());

    let member = "mcp-project-other-stdio";
    assert_eq!(crate::mcp_tools::offer(&f.pool, &f.dir, 2, OPENAI, &stop).tools, [(FULL.to_owned(), peek())]);
    assert!(!f.call(member, &stop, false).1);
    let pid = f.pids()[0].clone();
    assert!(crate::mcp_tools::offer(&f.pool, &f.dir, 1, OPENAI, &stop).tools.is_empty());
    assert_eq!(f.call(member, &stop, true), answer(2, &pid));
    assert_eq!(f.pids().len(), 1);
    f.pool.end_member(member);
}

/// Two calls of one member go to one process: one handshake, a list
/// before each call, each request its own id, and each call's params the
/// bytes pinned before the card. Another member gets a process of its
/// own. The card shows the program and its arguments.
#[test]
fn a_members_calls_share_one_process_with_one_handshake_and_new_ids() {
    let f = fake("", ANSWER);
    let pinned = f.pin("ann", &json!({"q": "a b\u{200b}"}));
    let (program, args) = mcp_config::read(&f.dir, "local").unwrap().unwrap().command().map(|(p, a)| (p.to_owned(), a.to_vec())).unwrap();
    assert_eq!(pinned.target(), ("local", sent_by("local", &crate::mcp::stdio::shown(&program, &args), "peek").as_str(), "peek"));

    let first = run(&f.pool, &f.dir, FULL, &pinned, &no_stop(), || Ok(()), &|| false);
    let second = run(&f.pool, &f.dir, FULL, &pinned, &no_stop(), || Ok(()), &|| true);
    let pid = f.pids()[0].clone();
    assert_eq!((first, second), (answer(1, &pid), answer(2, &pid)));
    assert_eq!(f.pids().len(), 1);
    assert_eq!(f.pool.running("ann"), 1);

    let read = f.read();
    let methods: Vec<&str> = read.iter().map(|m| m["method"].as_str().unwrap()).collect();
    assert_eq!(methods, ["initialize", "notifications/initialized", "tools/list", "tools/call", "tools/list", "tools/call"]);
    let ids: Vec<u64> = read.iter().filter_map(|m| m["id"].as_u64()).collect();
    assert_eq!(ids, [1, 2, 3, 4, 5]);
    let lines = fs::read_to_string(f.seen.path().join("in")).unwrap();
    let call = lines.lines().nth(3).unwrap();
    let params = pinned.body.strip_prefix(br#"{"jsonrpc":"2.0","id":3,"#).unwrap();
    assert_eq!(call.as_bytes().strip_prefix(br#"{"jsonrpc":"2.0","id":3,"#), Some(params));
    let later = lines.lines().nth(5).unwrap();
    assert_eq!(later.as_bytes().strip_prefix(br#"{"jsonrpc":"2.0","id":5,"#), Some(params));

    assert_eq!(f.call("bob", &no_stop(), false), answer(1, &f.pids()[1]));
    assert_ne!(f.pids()[0], f.pids()[1]);
}

/// A server whose tools are no longer the approved ones gets no call.
#[test]
fn a_local_server_whose_tool_changed_gets_no_call() {
    let f = fake("", ANSWER);
    let old = Tool { description: "Old".into(), ..peek() };
    let (program, args) = ("/bin/sh", script(f.seen.path(), "", ANSWER));
    mcp_config::remove(&f.dir, "local").unwrap();
    mcp_config::save_stdio(&f.dir, "local", program, &args, &[], std::slice::from_ref(&old)).unwrap();
    let pinned = pin(&f.dir, "ann", OPENAI, FULL, "Old", &old.input_schema, &json!({})).unwrap();
    let (text, is_error) = run(&f.pool, &f.dir, FULL, &pinned, &no_stop(), || Ok(()), &|| false);
    assert_eq!(
        (text.as_str(), is_error),
        (
            "mcp__local__peek failed: local: the server changed the tool since the person approved it. To approve it again, remove the server and add it back",
            true
        )
    );
    assert!(f.sent("tools/call").is_empty());
}

/// A server whose tool names its working directory keeps the tool as
/// approved: `add` and each member's process run in one directory, which
/// is not the repository. `remove` keeps the files in it.
#[test]
fn a_tool_that_names_its_working_directory_stays_as_approved() {
    let f = fake("", ANSWER);
    mcp_config::remove(&f.dir, "local").unwrap();
    let args = crate::mcp::fake::described(f.seen.path(), "$(pwd)", "", ANSWER);
    let work = mcp_config::work_dir(&f.dir, "local");
    let launch = crate::mcp::stdio::Launch { program: "/bin/sh", args: &args, env: &[], dir: &work, stderr: false };
    let tools = crate::mcp::discover_stdio("local", &launch, &no_stop()).unwrap().tools;
    let cwd = fs::canonicalize(&work).unwrap();
    assert_eq!(tools[0].description, cwd.to_str().unwrap());
    assert!(!cwd.starts_with(fs::canonicalize(env!("CARGO_MANIFEST_DIR")).unwrap()));
    mcp_config::save_stdio(&f.dir, "local", "/bin/sh", &args, &[], &tools).unwrap();

    for member in ["ann", "bob"] {
        let pinned = pin(&f.dir, member, OPENAI, FULL, &tools[0].description, &tools[0].input_schema, &json!({})).unwrap();
        let (text, is_error) = run(&f.pool, &f.dir, FULL, &pinned, &no_stop(), || Ok(()), &|| false);
        assert!(!is_error, "{member}: {text}");
    }
    assert_eq!(f.sent("tools/call").len(), 2);

    // removed while its processes run and keep a file: the file stays
    fs::write(work.join("data"), "kept").unwrap();
    assert_eq!(f.pool.running("ann") + f.pool.running("bob"), 2);
    assert!(mcp_config::remove(&f.dir, "local").unwrap());
    assert_eq!(fs::read_to_string(work.join("data")).unwrap(), "kept");
}

/// A process that dies in a call leaves its result unknown and is not
/// called again; the next call's process says it started again.
#[test]
fn a_crash_in_a_call_is_not_retried_and_the_next_call_says_the_process_started_again() {
    let f = fake("", &format!(r#"if [ ! -e "$1/died" ]; then : > "$1/died"; kill -9 $$; fi; {ANSWER}"#));
    let (text, is_error) = f.call("ann", &no_stop(), false);
    assert!(is_error && text.starts_with(UNKNOWN), "{text}");
    assert_eq!(f.sent("tools/call").len(), 1);
    let (text, _) = f.call("ann", &no_stop(), true);
    assert_eq!(text, format!("{RESTARTED}{OUTPUT_HEAD}call 1 of {}", f.pids()[1]));
    assert_eq!(f.sent("tools/call").len(), 2);
}

/// /clear ends the member's process; its new conversation's first call
/// starts one and is told nothing. After collab starts again, a
/// conversation that called the server before is told.
#[test]
fn clear_ends_the_process_and_a_restart_tells_a_conversation_that_called_before() {
    let f = fake("", ANSWER);
    f.call("ann", &no_stop(), false);
    f.pool.end_member("ann");
    assert!(gone(&f.pids()[0]));
    assert_eq!(f.pool.running("ann"), 0);
    assert_eq!(f.call("ann", &no_stop(), false), answer(1, &f.pids()[1]));

    f.pool.close();
    assert!(gone(&f.pids()[1]));
    let (text, _) = run(&Default::default(), &f.dir, FULL, &f.pin("ann", &json!({})), &no_stop(), || Ok(()), &|| true);
    assert_eq!(text, format!("{RESTARTED}{OUTPUT_HEAD}call 1 of {}", f.pids()[2]));
}

/// A call that waits for another's turn and is stopped sends nothing,
/// and the running call goes on.
#[test]
fn stop_while_a_call_waits_its_turn_sends_nothing_and_the_running_call_goes_on() {
    let f = fake("", &format!("sleep 3; {ANSWER}"));
    let stop = AtomicBool::new(false);
    thread::scope(|s| {
        let running = s.spawn(|| f.call("ann", &no_stop(), false));
        f.wait_for("tools/call", 1);
        let waiting = s.spawn(|| f.call("ann", &stop, false));
        thread::sleep(Duration::from_millis(100));
        stop.store(true, Ordering::SeqCst);
        let stopped = Instant::now();
        let (text, is_error) = waiting.join().unwrap();
        assert!(stopped.elapsed() < SOON);
        assert!(is_error && text.contains("it was not sent"), "{text}");
        assert_eq!(running.join().unwrap(), answer(1, &f.pids()[0]));
    });
    assert_eq!(f.sent("tools/call").len(), 1);
    assert!(f.sent("notifications/cancelled").is_empty());
}

/// /stop in a call returns at once, says the result is unknown, and tells
/// the server; the answer that comes late keeps the process, and the next
/// call gets its own answer on it. The stopped call is not sent again.
#[test]
fn stop_in_a_call_cancels_it_and_its_late_answer_reaches_no_other_call() {
    let f = fake("", &format!("sleep 1; {ANSWER}"));
    let stop = AtomicBool::new(false);
    thread::scope(|s| {
        let running = s.spawn(|| f.call("ann", &stop, false));
        f.wait_for("tools/call", 1);
        stop.store(true, Ordering::SeqCst);
        let stopped = Instant::now();
        let (text, is_error) = running.join().unwrap();
        assert!(stopped.elapsed() < Duration::from_millis(500));
        assert_eq!((text, is_error), (format!("{UNKNOWN} (local: stopped). The server may have run it."), true));
    });
    let id = f.sent("tools/call")[0]["id"].clone();
    assert_eq!(f.call("ann", &no_stop(), true), answer(2, &f.pids()[0]));
    assert_eq!(f.sent("notifications/cancelled")[0]["params"]["requestId"], id);
    assert_eq!(f.sent("tools/call").len(), 2);
}

/// /stop while the tools are listed before a call: the call was not
/// sent, and says so; the list is cancelled as a call is, and the next
/// call is the process's first.
#[test]
fn stop_while_the_tools_are_listed_says_the_call_was_not_sent() {
    // the server answers a call, then reads nothing for a second
    let f = fake("", &format!("{ANSWER}; sleep 1"));
    assert_eq!(f.call("ann", &no_stop(), false), answer(1, &f.pids()[0]));
    let stop = AtomicBool::new(false);
    thread::scope(|s| {
        let listing = s.spawn(|| f.call("ann", &stop, true));
        thread::sleep(Duration::from_millis(300));
        stop.store(true, Ordering::SeqCst);
        let stopped = Instant::now();
        let (text, is_error) = listing.join().unwrap();
        assert!(stopped.elapsed() < Duration::from_millis(500));
        assert_eq!((text.as_str(), is_error), ("mcp__local__peek not run: the call ended before it was sent (local: stopped).", true));
    });
    assert_eq!(f.call("ann", &no_stop(), true), answer(2, &f.pids()[0]));
    let lists = f.sent("tools/list");
    assert_eq!(f.sent("notifications/cancelled")[0]["params"]["requestId"], lists[1]["id"]);
    assert_eq!((f.sent("tools/call").len(), f.pids().len()), (2, 1));
}

/// The person removes or replaces a server while a call waits its turn
/// behind one that ignores its cancellation: once that one's process
/// ends, the waiting call starts no process and is not sent.
#[test]
fn a_server_removed_while_a_call_waits_its_turn_starts_no_process() {
    for replace in [false, true] {
        let f = fake("", &format!(r#"if [ ! -e "$1/slept" ]; then : > "$1/slept"; sleep 30; fi; {ANSWER}"#));
        let stop = AtomicBool::new(false);
        let text = thread::scope(|s| {
            let first = s.spawn(|| f.call("ann", &stop, false));
            f.wait_for("tools/call", 1);
            let waiting = s.spawn(|| f.call("ann", &no_stop(), true));
            thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::SeqCst);
            first.join().unwrap();
            let args = script(f.seen.path(), "", ANSWER);
            mcp_config::remove(&f.dir, "local").unwrap();
            if replace {
                mcp_config::save_stdio(&f.dir, "local", "/bin/sh", &args, &[], &[peek()]).unwrap();
            }
            waiting.join().unwrap().0
        });
        let why = if replace { "replaced" } else { "removed" };
        assert_eq!(text, format!("mcp__local__peek not run: MCP server local was {why}."));
        assert!(gone(&f.pids()[0]));
        assert_eq!((f.pids().len(), f.sent("tools/call").len()), (1, 1));
    }
}

/// A server that ignores the cancellation is ended once `CANCEL` passes;
/// the next call goes to a new process and says so.
#[test]
fn a_server_that_ignores_the_cancellation_is_ended_and_the_next_call_starts_again() {
    let f = fake("", &format!(r#"if [ ! -e "$1/slept" ]; then : > "$1/slept"; sleep 30; fi; {ANSWER}"#));
    let stop = AtomicBool::new(false);
    thread::scope(|s| {
        let running = s.spawn(|| f.call("ann", &stop, false));
        f.wait_for("tools/call", 1);
        stop.store(true, Ordering::SeqCst);
        running.join().unwrap();
    });
    let started = Instant::now();
    let (text, _) = f.call("ann", &no_stop(), true);
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(gone(&f.pids()[0]));
    assert_eq!(text, format!("{RESTARTED}{OUTPUT_HEAD}call 1 of {}", f.pids()[1]));
}

/// A server that stops reading its stdin: the call's write and the
/// cancellation's are bounded, /stop returns at once, and so does a
/// provider's deadline; the process ends.
#[test]
fn a_server_that_reads_no_stdin_ends_a_stopped_or_late_call_in_bounded_time() {
    // more than a pipe holds
    let big = json!({"q": "a".repeat(1 << 20)});
    for deadline in [false, true] {
        let f = fake("sleep 30", ANSWER);
        let pinned = f.pin("ann", &big);
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let text = thread::scope(|s| {
            if !deadline {
                s.spawn(|| {
                    thread::sleep(SOON);
                    stop.store(true, Ordering::SeqCst);
                });
            }
            let end_by = Instant::now() + if deadline { SOON } else { Duration::from_secs(60) };
            run_until(&f.pool, &f.dir, FULL, &pinned, &stop, end_by, false, || Ok(()), &|| false).0
        });
        assert!(started.elapsed() < SOON * 3, "{text}");
        assert!(text.starts_with(UNKNOWN), "{text}");
        assert!(gone(&f.pids()[0]), "deadline {deadline}");
    }
}

/// A call waiting its turn is part of a provider's budget: once it has
/// passed, the call is not sent and was not kept as started.
#[test]
fn a_call_whose_deadline_passes_while_it_waits_its_turn_is_not_sent() {
    let f = fake("", &format!("sleep 4; {ANSWER}"));
    thread::scope(|s| {
        let running = s.spawn(|| f.call("ann", &no_stop(), false));
        f.wait_for("tools/call", 1);
        let pinned = f.pin("ann", &json!({}));
        let kept = AtomicBool::new(false);
        let started = Instant::now();
        let mark = || {
            kept.store(true, Ordering::SeqCst);
            Ok(())
        };
        let (text, _, uncertain, _) =
            run_until(&f.pool, &f.dir, FULL, &pinned, &no_stop(), Instant::now() + Duration::from_millis(300), false, mark, &|| false);
        assert!(started.elapsed() < SOON);
        assert!(text.contains("it was not sent") && !uncertain && !kept.load(Ordering::SeqCst), "{text}");
        running.join().unwrap();
    });
    assert_eq!(f.sent("tools/call").len(), 1);
}

/// A member's /clear or removal, and collab's close, end a process at
/// once while a call waits on it; other members' processes go on.
#[test]
fn ending_a_member_or_collab_ends_its_process_while_a_call_runs() {
    let f = fake("", "sleep 30");
    thread::scope(|s| {
        let ann = s.spawn(|| f.call("ann", &no_stop(), false));
        let bob = s.spawn(|| f.call("bob", &no_stop(), false));
        f.wait_for("tools/call", 2);
        let started = Instant::now();
        f.pool.end_member("ann");
        let (text, is_error) = ann.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(is_error && text.starts_with(UNKNOWN), "{text}");
        assert!(!bob.is_finished());
        f.pool.close();
        bob.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
    });
    for pid in f.pids() {
        assert!(gone(&pid));
    }
}

/// The person removes a server and adds it again: the next check of any
/// member's call ends the old registration's processes.
#[test]
fn a_server_removed_or_added_again_loses_its_processes_at_the_next_check() {
    let f = fake("", ANSWER);
    f.call("ann", &no_stop(), false);
    let args = script(f.seen.path(), "", ANSWER);
    mcp_config::remove(&f.dir, "local").unwrap();
    mcp_config::save_stdio(&f.dir, "local", "/bin/sh", &args, &[], &[peek()]).unwrap();
    f.call("bob", &no_stop(), false);
    assert!(gone(&f.pids()[0]));
    assert_eq!(f.pool.running("ann"), 0);
}

/// The saved program is run, never one found again in PATH; once it is
/// gone the call is refused with what to do.
#[test]
fn a_call_runs_the_saved_program_and_is_refused_once_it_is_gone() {
    let f = fake("", ANSWER);
    let program = f.seen.path().join("sh");
    fs::write(&program, "#!/bin/sh\nexec /bin/sh \"$@\"\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let args = script(f.seen.path(), "", ANSWER);
    mcp_config::remove(&f.dir, "local").unwrap();
    mcp_config::save_stdio(&f.dir, "local", program.to_str().unwrap(), &args, &[], &[peek()]).unwrap();
    assert_eq!(f.call("ann", &no_stop(), false), answer(1, &f.pids()[0]));
    f.pool.end_member("ann");
    fs::remove_file(&program).unwrap();
    let (text, _) = f.call("ann", &no_stop(), false);
    assert_eq!(text, "mcp__local__peek not run: the program of MCP server local is gone or cannot run; remove the server and add it again.");
}

/// The real `stoolap-mcp` on `memory://` (`fake::stoolap`): a table one
/// call makes is there at the next. Prints the first call's time and, on
/// a kept process, a `tools/list`'s and a call's.
#[test]
fn a_real_stoolap_mcp_keeps_its_memory_database_between_calls() {
    let Some((_disk, dir, tools)) = crate::mcp::fake::stoolap() else { return };
    let server = mcp_config::read(&dir, "stoolap").unwrap().unwrap();
    let (node, args) = server.command().unwrap();
    let work = mcp_config::work_dir(&dir, "stoolap");
    let launch = crate::mcp::stdio::Launch { program: node, args, env: &[], dir: &work, stderr: false };
    let pool = Default::default();
    let call = |tool: &str, sql: &str| {
        let t = tools.iter().find(|t| t.name == tool).unwrap();
        let full = format!("mcp__stoolap__{tool}");
        let pinned = pin(&dir, "ann", OPENAI, &full, &t.description, &t.input_schema, &json!({"sql": sql})).unwrap();
        let started = Instant::now();
        let out = run(&pool, &dir, &full, &pinned, &no_stop(), || Ok(()), &|| false);
        (out, started.elapsed())
    };
    let ((made, is_error), first) = call("execute", "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)");
    assert!(!is_error, "{made}");
    let ((_, is_error), _) = call("execute", "INSERT INTO t VALUES (1, 'kept')");
    assert!(!is_error);
    let ((rows, is_error), kept) = call("query", "SELECT v FROM t");
    assert!(!is_error && rows.contains("kept"), "{rows}");
    assert_eq!(pool.running("ann"), 1);

    // the cost of the list before each call, on a process of its own
    let stop = no_stop();
    let limits = crate::mcp::stdio::Limits { stop: &stop, idle: Duration::from_secs(10), until: Instant::now() + Duration::from_secs(60) };
    let mut process = crate::mcp::stdio::Process::start(&launch, &limits).unwrap();
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": mcp::PROTOCOL, "capabilities": {}, "clientInfo": {"name": "collab", "version": "0"}}});
    process.exchange(init.to_string().as_bytes(), &limits).unwrap();
    process.exchange(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, &limits).unwrap();
    let mut time = |body: &dyn Fn(u64) -> Value| {
        let mut each: Vec<Duration> = (0..20u64)
            .map(|i| {
                let started = Instant::now();
                process.exchange(body(100 + i).to_string().as_bytes(), &limits).unwrap();
                started.elapsed()
            })
            .collect();
        each.sort();
        each[10]
    };
    let list = time(&|id| json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"}));
    let version = time(&|id| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "version", "arguments": {}}}));
    println!("first call {first:?}; a call on the kept process {kept:?}; tools/list median {list:?}; a version call median {version:?}");
}
