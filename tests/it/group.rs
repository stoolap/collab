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

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use collab::cli::shim;
use collab::platform::ipc::{self, Stream};
use collab::platform::paths::Paths;
use collab::runtime::hub::Hub;
use collab::runtime::server;
use serde_json::{Value, json};

struct Group {
    _server: Option<server::Server>,
    _dir: tempfile::TempDir,
    paths: Paths,
    hub: Arc<Hub>,
}

fn group() -> Group {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (hub, server) = server::start(&paths).unwrap();
    Group { _server: Some(server), _dir: dir, paths, hub }
}

struct Client {
    r: BufReader<Stream>,
    w: Stream,
    next: u64,
    brief: String,
}

impl Client {
    fn join(g: &Group, name: &str) -> Client {
        Client::hello(&g.paths.sock, name, "")
    }

    /// As a member collab runs ("NAME managed").
    fn managed(g: &Group, name: &str) -> Client {
        Client::hello(&g.paths.sock, name, " managed")
    }

    fn hello(sock: &Path, name: &str, mode: &str) -> Client {
        let w = ipc::connect(sock).unwrap();
        ipc::read_timeout(&w, Some(Duration::from_secs(10))).unwrap();
        let mut c = Client { r: BufReader::new(ipc::clone(&w).unwrap()), w, next: 0, brief: String::new() };
        writeln!(c.w, "collab-hello {name}{mode}").unwrap();
        let id = c.send("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}));
        let r = c.recv();
        assert_eq!(r["id"], id);
        let brief = r["result"]["instructions"].as_str().unwrap();
        // one collab runs has the brief in its system prompt, whole
        if !mode.is_empty() {
            assert!(!brief.contains("You are @"), "{brief}");
            c.brief = brief.to_owned();
            return c;
        }
        assert!(brief.contains(&format!("@{name}")));
        // a PR names no member, neither in its title nor in its body,
        // and its body says nothing of collab
        assert!(brief.contains("names no member nor collab") && !brief.contains(&format!("({name})")) && !brief.contains("collab member:"), "{brief}");
        c.brief = brief.to_owned();
        c
    }

    fn send(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let msg = json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params});
        writeln!(self.w, "{msg}").unwrap();
        json!(self.next)
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.r.read_line(&mut line).expect("no reply in time");
        serde_json::from_str(&line).unwrap()
    }

    /// Calls a tool and returns its text and whether it is an error.
    fn call(&mut self, tool: &str, args: Value) -> (String, bool) {
        let id = self.send("tools/call", json!({"name": tool, "arguments": args}));
        let r = self.recv();
        assert_eq!(r["id"], id, "{r}");
        text(&r)
    }

    /// Waits until collab has stored `who`'s leave, which another's read
    /// does not show.
    fn until_left(&mut self, who: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let sql = format!("SELECT id FROM messages WHERE kind = 'leave' AND body LIKE '@{who} left%'");
        while self.call("query", json!({ "sql": sql })).0.lines().count() < 2 {
            assert!(Instant::now() < deadline, "{who}'s leave never came");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Reads until the group says `what`: a test that never sees it fails
    /// in 10 s instead of holding the check until its limit.
    fn read_until(&mut self, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.call("read", json!({})).0.contains(what) {
            assert!(Instant::now() < deadline, "{what:?} never came");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn text(r: &Value) -> (String, bool) {
    let res = &r["result"];
    (res["content"][0]["text"].as_str().unwrap().to_owned(), res["isError"] == true)
}

#[test]
fn tools_are_listed() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    a.send("tools/list", json!({}));
    let r = a.recv();
    let names: Vec<_> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(
        names,
        [
            "read",
            "query",
            "post",
            "wait",
            "task",
            "task_wait",
            "task_accept",
            "claim",
            "done",
            "drop",
            "review",
            "ready",
            "restart",
            "title",
            "poll",
            "vote",
            "metric"
        ]
    );
    // a member collab runs ends its turn instead of waiting: no wait in its list
    let mut m = Client::managed(&g, "bob");
    m.send("tools/list", json!({}));
    let r = m.recv();
    let names: Vec<_> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect();
    // and it moves lines: collab answers its calls
    assert_eq!(
        names,
        [
            "read",
            "query",
            "post",
            "task",
            "task_wait",
            "task_accept",
            "claim",
            "done",
            "drop",
            "review",
            "ready",
            "restart",
            "title",
            "poll",
            "vote",
            "metric",
            "move_lines"
        ]
    );
}

#[test]
fn a_member_names_the_session_unless_the_user_did() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let (t, err) = a.call("title", json!({"title": "  Branch panel  "}));
    assert!(!err, "{t}");
    assert_eq!(std::fs::read_to_string(g.paths.data.join("title")).unwrap(), "Branch panel");
    let (_, err) = a.call("title", json!({"title": " "}));
    assert!(err);
    // the user's /rename name stays
    std::fs::write(g.paths.data.join("name"), "omp ideas").unwrap();
    let (t, err) = a.call("title", json!({"title": "Lexer"}));
    assert!(err && t.contains("omp ideas"), "{t}");
    assert_eq!(std::fs::read_to_string(g.paths.data.join("title")).unwrap(), "Branch panel");
}

#[test]
fn read_shows_others_once() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    // bob's post also brings him what he had not read; joins the online line says
    a.call("post", json!({"kind": "plan", "body": "a lexer first"}));
    let (t, _) = b.call("post", json!({"kind": "finding", "body": "the parser leaks"}));
    assert_eq!(t, "posted #4\n\nNew in the group since your last read:\n#3 alice [plan] a lexer first\n");
    assert_eq!(b.call("post", json!({"kind": "finding", "body": "again"})).0, "posted #5");
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("Online: alice, bob"), "{t}");
    assert!(!t.contains("@bob joined"), "{t}");
    assert!(t.contains("bob [finding] the parser leaks"), "{t}");
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("New messages:\n(none)"), "{t}");

    // one's own posts never come back
    a.call("post", json!({"kind": "plan", "body": "my own plan"}));
    b.call("read", json!({}));
    b.call("post", json!({"kind": "finding", "body": "news for alice"}));
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("bob [finding] news for alice") && !t.contains("my own plan"), "{t}");
}

#[test]
fn a_reply_to_names_and_quotes_its_post() {
    // GitHub #1
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("read", json!({}));
    assert_eq!(a.call("post", json!({"kind": "question", "body": "@bob is the lexer done?"})).0, "posted #3");
    b.call("read", json!({}));
    assert_eq!(b.call("post", json!({"kind": "answer", "body": " yes ", "reply_to": 3})).0, "posted #4");
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("#4 bob [answer] @alice re #3 (\"is the lexer done?\"): yes\n"), "{t}");
    let (t, err) = b.call("post", json!({"kind": "answer", "body": "x", "reply_to": 99}));
    assert!(err && t == "reply_to: there is no message #99", "{t}");
}

#[test]
fn a_long_post_to_others_is_read_as_its_start() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let _c = Client::join(&g, "claude");
    a.call("read", json!({}));
    let long = "x".repeat(600);
    let to_claude = g.hub.post("bob", "review", &format!("@claude re #3: the lexer\n- a.rs:1 {long}")).unwrap();
    let to_alice = g.hub.post("bob", "plan", &format!("@claude @alice the plan\n{long}")).unwrap();
    let to_all = g.hub.post("bob", "plan", &format!("@all the plan\n{long}")).unwrap();
    let to_none = g.hub.post("bob", "finding", &format!("the parser, @derive(Debug)\n{long}")).unwrap();
    let said = g.hub.post("robin", "say", &format!("@claude look\n{long}")).unwrap();
    let short = g.hub.post("bob", "answer", "@claude yes, the lexer").unwrap();
    let (t, _) = a.call("read", json!({}));
    // to others only and long: its first line, and how to read it whole
    assert!(t.contains(&format!("#{to_claude} bob [review] @claude re #3: the lexer… (to others: `read` before={} shows it whole)\n", to_claude + 1)), "{t}");
    // to her, to all, to no member (an @derive is none), the user's, and a
    // short one: whole
    assert!(t.contains(&format!("#{to_alice} bob [plan] @claude @alice the plan\n{long}\n")), "{t}");
    assert!(t.contains(&format!("#{to_all} bob [plan] @all the plan\n{long}\n")), "{t}");
    assert!(t.contains(&format!("#{to_none} bob [finding] the parser, @derive(Debug)\n{long}\n")), "{t}");
    assert!(t.contains(&format!("#{said} robin [say] @claude look\n{long}\n")), "{t}");
    assert!(t.contains(&format!("#{short} bob [answer] @claude yes, the lexer\n")), "{t}");
    let (t, _) = a.call("read", json!({"before": to_claude + 1}));
    assert!(t.contains(&format!("- a.rs:1 {long}")), "{t}");
}

#[test]
fn a_long_gap_is_read_as_a_catch_up() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    a.call("read", json!({}));
    // alice is away while 200 long messages go by
    let long = "x".repeat(300);
    let mut ids = Vec::new();
    for i in 0..200 {
        let (kind, body) = match i {
            10 => ("finding", format!("nobody needs this {long}")),
            20 => ("review", format!("@bob sent back task 3 by @alice (t): note\n- src/a.rs:1 the parser leaks {long}")),
            30 => ("plan", format!("the plan\nstep one {long}")),
            40 => ("say", format!("[image: shot.png] this one\nthe keys go lower {long}")),
            _ => ("finding", format!("{i} {long}")),
        };
        let author = if kind == "say" { "robin" } else { "bob" };
        ids.push(g.hub.post(author, kind, &body).unwrap());
    }
    g.hub.post("robin", "say", "keep going").unwrap();
    let (t, _) = a.call("read", json!({}));
    assert!(t.len() < 20 * 1024, "{}", t.len());
    assert!(t.contains("You missed"), "{t}");
    // what mentions alice is whole: a review's findings come after its first line
    assert!(t.contains(&format!("#{} bob [review] @bob sent back task 3 by @alice (t): note\n- src/a.rs:1 the parser leaks {long}\n", ids[20])), "{t}");
    assert!(t.contains(&format!("#{} bob [plan] the plan…\n", ids[30])), "{t}");
    // so is the person's: the ask often comes after the first line
    assert!(t.contains(&format!("#{} robin [say] [image: shot.png] this one\nthe keys go lower {long}\n", ids[40])), "{t}");
    assert!(!t.contains("nobody needs this"), "{t}");
    assert!(t.contains("robin [say] keep going\n"), "{t}");
    assert!(t.contains(&format!("#{} bob [finding] 199 {long}\n", ids[199])), "{t}");

    // the history is still there, a page at a time, and marks nothing read
    let (t, _) = a.call("read", json!({"before": ids[11]}));
    assert!(t.starts_with("Messages #1 to #") && t.contains(&format!("#{} bob [finding] nobody needs this {long}\n", ids[10])), "{t}");
    let (t, _) = a.call("read", json!({"before": ids[100]}));
    assert!(t.len() < 20 * 1024 && t.ends_with(&format!("(older: read before={})", ids[50])), "{t}");
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("New messages:\n(none)"), "{t}");
    let (t, _) = a.call("read", json!({"before": 1}));
    assert_eq!(t, "No messages before #1.");
}

#[test]
fn a_new_members_first_catch_up_keeps_to_its_budget() {
    // A member new to a long history got every one of the user's
    // and every @all message whole, 268 KB for 7462 messages
    let g = group();
    let long = "x".repeat(300);
    let mut said = Vec::new();
    for i in 0..7200 {
        match i % 8 {
            0 => said.push(g.hub.post("robin", "say", &format!("ask {i} {long}")).unwrap()),
            1 => drop(g.hub.post("bob", "finding", &format!("@all heads up {i} {long}")).unwrap()),
            2 => drop(g.hub.post("bob", "decision", &format!("decided {i}\n{long}")).unwrap()),
            _ => drop(g.hub.post("bob", "finding", &format!("{i} {long}")).unwrap()),
        }
    }
    let mut a = Client::join(&g, "alice");
    let (t, _) = a.call("read", json!({}));
    assert!(t.len() < 48 * 1024, "{}", t.len());
    // the newest of the earlier lines are there; the oldest are left to
    // `read` before=N, and the line that says so names where they end
    let cut = t.lines().find(|l| l.starts_with("Lines of #1 to #")).unwrap_or_else(|| panic!("{t}"));
    let end: i64 = cut["Lines of #1 to #".len()..].split(' ').next().unwrap().parse().unwrap();
    assert!(cut.ends_with(&format!("`read` with before={} or `query` shows them.", end + 1)), "{cut}");
    assert!(!t.contains(&format!("#{} robin [say] ask 0 ", said[0])), "{t}");
    let kept = said.iter().filter(|id| t.contains(&format!("#{id} robin [say] "))).min().unwrap();
    assert!(*kept > end, "{kept} {end}");
    // the newest, 64 KiB long, comes as its first line and where to read
    // it whole: the catch-up stays in its budget
    let huge = format!("the last ask\n{}", "y".repeat(64 * 1024));
    let last = g.hub.post("robin", "say", &huge).unwrap();
    let mut c = Client::join(&g, "carol");
    let (t, _) = c.call("read", json!({}));
    assert!(t.len() < 48 * 1024, "{}", t.len());
    assert!(t.contains(&format!("#{last} robin [say] the last ask… (long: `read` before={} shows it whole)\n", last + 1)), "{t}");
    let (t, _) = c.call("read", json!({"before": last + 1}));
    assert!(t.contains(&format!("#{last} robin [say] {huge}\n")), "{}", t.len());
}

#[test]
fn a_member_searches_the_history_with_sql() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    g.hub.post("robin", "say", "the restart\nloses the history").unwrap();
    g.hub.post("bob", "finding", "nothing here").unwrap();
    let (t, err) = a.call("query", json!({"sql": "SELECT author, body FROM messages WHERE body ILIKE '%RESTART%';"}));
    assert!(!err && t == "author | body\nrobin | the restart⏎loses the history", "{t}");
    // read only, one statement, and no votes while a poll may be open
    for sql in [
        "DELETE FROM messages",
        "SELECT 1; DELETE FROM messages",
        "SELECT * FROM votes",
        "SELECT nope FROM messages",
        "SELECT body FROM messages -- '\nUNION SELECT reason FROM votes -- '",
        // an escaped quote ends no text: what follows it is still SQL
        r"SELECT '\'' AS a, voter FROM votes",
        r"SELECT '\''; UPDATE tasks SET status = 'done'; COMMIT; SELECT 'x'",
        r#"SELECT * FROM "Sessions""#,
        "WITH m AS (SELECT id FROM messages) DELETE FROM messages",
    ] {
        let (t, err) = a.call("query", json!({"sql": sql}));
        assert!(err, "{sql}: {t}");
    }
    let (t, _) = a.call("query", json!({"sql": "SELECT COUNT(*) FROM messages WHERE author = 'bob'"}));
    assert!(t.ends_with("\n1"), "{t}");
    // a quoted text is searched, not read as SQL
    let (t, err) = a.call("query", json!({"sql": "SELECT COUNT(*) FROM messages WHERE body ILIKE '%votes;%' OR author = 'it''s'"}));
    assert!(!err && t.ends_with("\n0"), "{t}");
    // a long answer is cut, and says so
    let long = "x".repeat(1000);
    for _ in 0..40 {
        g.hub.post("bob", "finding", &long).unwrap();
    }
    let (t, err) = a.call("query", json!({"sql": "SELECT body FROM messages"}));
    assert!(!err && t.len() < 20 * 1024 && t.ends_with("narrow it with WHERE or LIMIT"), "{}", t.len());
}

#[test]
fn a_measurement_is_kept_with_its_task_and_said_with_the_first() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let (t, err) = a.call("metric", json!({"task": 1, "name": "q6", "value": 12.5}));
    assert!(err && t == "there is no task 1", "{t}");
    a.call("task", json!({"title": "faster q6"}));
    assert!(a.call("metric", json!({"task": 1, "name": " ", "value": 1})).1);
    let (t, err) = a.call("metric", json!({"task": 1, "name": "q6", "value": 12.5, "unit": "ms", "note": "before"}));
    assert!(!err && t == "measured task 1: q6 12.5 ms", "{t}");
    a.call("metric", json!({"task": 1, "name": "q6", "value": 9, "unit": "ms"}));
    let (t, err) = a.call("metric", json!({"task": 1, "name": "q6", "value": 7.25, "unit": "ms", "note": "index scan"}));
    assert!(!err && t == "measured task 1: q6 7.25 ms (first 12.5 ms, 3 measured)", "{t}");
    // the others read it; its measurer does not read its own again
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("@alice measured task 1: q6 12.5 ms: before\n"), "{t}");
    assert!(t.contains("@alice measured task 1: q6 7.25 ms (first 12.5 ms, 3 measured): index scan\n"), "{t}");
    let (t, _) = a.call("read", json!({}));
    assert!(!t.contains("measured task"), "{t}");
    // every one is kept, for a query
    let (t, _) = b.call("query", json!({"sql": "SELECT author, name, value, unit FROM metrics WHERE task = 1 ORDER BY id"}));
    assert_eq!(t, "author | name | value | unit\nalice | q6 | 12.5 | ms\nalice | q6 | 9 | ms\nalice | q6 | 7.25 | ms");
}

#[test]
fn a_task_with_at_is_scheduled_off_the_board() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let (t, err) = a.call("task", json!({"title": "x", "at": "soon"}));
    assert!(err && t.starts_with("at \"soon\": not a time to come"), "{t}");
    let (t, err) = a.call("task", json!({"title": "measure the trial", "at": "+1d", "claim": true}));
    assert!(!err && t.starts_with("added task 1, scheduled for ") && t.ends_with(": collab wakes you then"), "{t}");
    // not open meanwhile: no one claims it, and the board says when
    let (t, err) = b.call("claim", json!({"id": 1}));
    assert!(err || t.contains("scheduled"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("task 1 (scheduled for ") && t.contains(", @alice) measure the trial"), "{t}");
    let (t, _) = b.call("query", json!({"sql": "SELECT status, owner FROM tasks WHERE id = 1"}));
    assert_eq!(t, "status | owner\nscheduled | alice");
}

#[test]
fn a_measurement_is_kept_at_the_commit_it_names() {
    let g = group();
    let root = &g.paths.root;
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(root).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}");
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    let main = git(&["rev-parse", "--short=7", "main"]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "faster q6"}));
    // a before on the main branch's build: its commit, by ref or sha
    let (t, err) = a.call("metric", json!({"task": 1, "name": "q6", "value": 12.5, "sha": "main"}));
    assert!(!err, "{t}");
    let (t, err) = a.call("metric", json!({"task": 1, "name": "q6", "value": 9, "sha": main}));
    assert!(!err, "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains(&format!("@alice measured task 1 at {main}: q6 12.5\n")), "{t}");
    let (t, _) = b.call("query", json!({"sql": "SELECT value, sha FROM metrics WHERE task = 1 ORDER BY id"}));
    assert_eq!(t, format!("value | sha\n12.5 | {main}\n9 | {main}"));
    // one the repository does not have is not kept
    let (t, err) = a.call("metric", json!({"task": 1, "name": "q6", "value": 1, "sha": "f00ba47"}));
    assert!(err && t == "sha f00ba47: no such commit in the repository", "{t}");
    // a blank one is none: the branch's commit, here none, and kept
    let (t, err) = a.call("metric", json!({"task": 1, "name": "q6", "value": 2, "sha": "  "}));
    assert!(!err && t.starts_with("measured task 1: q6 2"), "{t}");
}

#[test]
fn a_decision_the_person_keeps_is_in_every_brief_after() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    assert!(!a.brief.contains("Standing decisions"), "{}", a.brief);
    let old = g.hub.post("robin", "say", "no sed on files, ever").unwrap();
    let gone = g.hub.post("robin", "say", "no PR bodies").unwrap();
    for id in [old, gone, gone] {
        assert!(g.hub.write(|s| s.toggle_kept(id)).unwrap().is_some());
    }
    assert_eq!(g.hub.write(|s| s.toggle_kept(999)).unwrap(), None);
    let b = Client::join(&g, "bob");
    // first: Claude Code cuts the instructions at INSTRUCTIONS_MAX chars
    let kept = format!("Standing decisions the user keeps; they hold until the user says otherwise:\n#{old} robin [say] no sed on files, ever\n\nYou are @bob");
    assert!(b.brief.starts_with(&kept), "{}", b.brief);
    let managed = Client::managed(&g, "eve");
    assert_eq!(managed.brief, kept.strip_suffix("You are @bob").unwrap());
    assert!(b.brief.chars().count() <= collab::runtime::mcp::INSTRUCTIONS_MAX, "{}", b.brief.chars().count());
    // with the board empty, the next step goes toward them, nothing invented (poll 18)
    // a goal among them, not a rule
    assert!(
        b.brief.contains("is a goal, add the next step toward it with `task` and claim it, and invent no other work. With no goal kept (a rule is not one)"),
        "{}",
        b.brief
    );
    // the brief of one that joined on its own leaves room under the cut for
    // what the person keeps; one collab runs has its brief elsewhere
    let longest = collab::runtime::mcp::joined_brief(&"n".repeat(32));
    assert!(!b.brief.contains("move_lines"), "{}", b.brief);
    assert!(longest.chars().count() + 610 <= collab::runtime::mcp::INSTRUCTIONS_MAX, "{}", longest.chars().count());
    let (t, _) = a.call("query", json!({"sql": "SELECT id FROM messages WHERE kept = true"}));
    assert_eq!(t, format!("id\n{old}"));
    // kept past the room: each cut to its first line, the rest counted, the brief whole
    for _ in 0..30 {
        let id = g.hub.post("robin", "say", &"a long goal ".repeat(40)).unwrap();
        g.hub.write(|s| s.toggle_kept(id)).unwrap();
    }
    // a member collab runs gets them with the whole room, its brief elsewhere
    let d = Client::managed(&g, "dave");
    assert!(d.brief.starts_with("Standing decisions") && d.brief.contains(&format!("#{old} robin [say] no sed on files, ever\n")), "{}", d.brief);
    assert!(d.brief.contains("goal a long goal a long"), "{}", d.brief);
    assert!(d.brief.chars().count() <= collab::runtime::mcp::INSTRUCTIONS_MAX, "{}", d.brief.chars().count());
    let c = Client::join(&g, "carol");
    assert!(c.brief.chars().count() <= collab::runtime::mcp::INSTRUCTIONS_MAX, "{}", c.brief.chars().count());
    assert!(c.brief.contains(&format!("#{old} robin [say] no sed on files, ever\n")), "{}", c.brief);
    assert!(c.brief.contains("goal a long g…\n") && c.brief.contains(" more kept: `query` messages WHERE kept shows them.\n\nYou are @carol"), "{}", c.brief);
    assert!(c.brief.ends_with(collab::runtime::mcp::joined_brief("carol").as_str()), "{}", c.brief);
}

#[test]
fn bad_calls_are_refused() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let (t, err) = a.call("post", json!({"kind": "chat", "body": "hi"}));
    assert!(err && t.starts_with("kind must be one of"), "{t}");
    let (t, err) = a.call("post", json!({"kind": "plan", "body": "  "}));
    assert!(err && t == "body is empty", "{t}");
    let (t, err) = a.call("claim", json!({"id": 99}));
    assert!(err && t == "there is no task 99", "{t}");
    let (t, err) = a.call("nope", json!({}));
    assert!(err && t == "unknown tool nope", "{t}");
}

#[test]
fn a_name_joins_once() {
    let g = group();
    let _a = Client::join(&g, "alice");
    let mut s = ipc::connect(&g.paths.sock).unwrap();
    ipc::read_timeout(&s, Some(Duration::from_secs(5))).unwrap();
    writeln!(s, "collab-hello alice").unwrap();
    let mut line = String::new();
    // the server closes the second connection without a word
    assert_eq!(BufReader::new(s).read_line(&mut line).unwrap(), 0);
}

#[test]
fn only_the_roster_joins() {
    let g = group();
    g.hub.set_roster(vec!["alice".into()]);
    let _a = Client::join(&g, "alice");
    let mut s = ipc::connect(&g.paths.sock).unwrap();
    ipc::read_timeout(&s, Some(Duration::from_secs(5))).unwrap();
    writeln!(s, "collab-hello zed").unwrap();
    let mut line = String::new();
    // the server closes a name outside the roster without a word
    assert_eq!(BufReader::new(s).read_line(&mut line).unwrap(), 0);
}

#[test]
fn a_mention_wakes_a_waiter() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("read", json!({}));
    let id = a.send("tools/call", json!({"name": "wait", "arguments": {"timeout_seconds": 30}}));
    thread::sleep(Duration::from_millis(100));
    b.call("post", json!({"kind": "question", "body": "nobody needs to act"}));
    let start = Instant::now();
    b.call("post", json!({"kind": "question", "body": "@alice is the cache safe?"}));
    let r = a.recv();
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(r["id"], id);
    let (t, _) = text(&r);
    assert!(t.contains("nobody needs to act") && t.contains("@alice is the cache safe?"), "{t}");
}

#[test]
fn the_persons_word_to_no_member_ends_every_wait() {
    // it named no one, so no wait woke for it
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    for c in [&mut a, &mut b] {
        c.call("read", json!({}));
    }
    let ids = [&mut a, &mut b].map(|c| c.send("tools/call", json!({"name": "wait", "arguments": {"timeout_seconds": 30}})));
    thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    // an @word that is no member's name leaves it to everyone
    g.hub.post("robin", "say", "the build is broken, see @types/node").unwrap();
    for (c, id) in [&mut a, &mut b].into_iter().zip(ids) {
        let r = c.recv();
        assert_eq!(r["id"], id);
        assert!(text(&r).0.contains("the build is broken"), "{r}");
    }
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_member_collab_runs_ends_its_turn_instead_of_waiting() {
    // its wait kept its turn going and every wake queued behind it
    let g = group();
    let mut a = Client::managed(&g, "alice");
    let start = Instant::now();
    let (t, err) = a.call("wait", json!({"timeout_seconds": 30}));
    assert!(err && t.starts_with("Not waiting: collab runs you, so end your turn"), "{t}");
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn wait_times_out_with_the_news() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("read", json!({}));
    b.call("post", json!({"kind": "finding", "body": "for everyone"}));
    let (t, _) = a.call("wait", json!({"timeout_seconds": 1}));
    assert!(t.starts_with("No one mentioned you in 1s."), "{t}");
    assert!(t.contains("for everyone"), "{t}");
}

#[test]
fn a_wait_a_restart_ends_reads_nothing() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("read", json!({}));
    g.hub.set_restarting(true);
    b.call("post", json!({"kind": "question", "body": "@alice look at the cache"}));
    let (t, err) = a.call("wait", json!({"timeout_seconds": 30}));
    assert!(!err && t.starts_with("collab restarts") && !t.contains("the cache"), "{t}");
    // a member still in its turn is told the restart waits on it
    let (t, _) = b.call("read", json!({}));
    assert!(t.starts_with("A restart waits on your turn"), "{t}");
    // unread still, so the wake held for the restart carries it after
    g.hub.set_restarting(false);
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("@alice look at the cache"), "{t}");
}

#[test]
fn a_cancelled_wait_gets_no_answer_and_frees_the_slot() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let id = a.send("tools/call", json!({"name": "wait", "arguments": {}}));
    thread::sleep(Duration::from_millis(100));
    writeln!(a.w, "{}", json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}})).unwrap();
    thread::sleep(Duration::from_millis(100));
    // the next reply is read's, not the cancelled wait's
    let (t, err) = a.call("read", json!({}));
    assert!(!err && t.starts_with("Online:"), "{t}");
    let (t, _) = a.call("wait", json!({"timeout_seconds": 1}));
    assert!(t.starts_with("No one mentioned you"), "{t}");
}

#[test]
fn exactly_one_claim_wins() {
    let g = Arc::new(group());
    const MEMBERS: usize = 8;
    const TASKS: i64 = 50;
    let mut owner = Client::join(&g, "owner");
    for i in 1..=TASKS {
        assert_eq!(owner.call("task", json!({"title": format!("job {i}")})).0, format!("added task {i}"));
    }
    let barrier = Arc::new(Barrier::new(MEMBERS));
    let handles: Vec<_> = (0..MEMBERS)
        .map(|m| {
            let (g, barrier) = (g.clone(), barrier.clone());
            thread::spawn(move || {
                let mut c = Client::join(&g, &format!("m{m}"));
                let mut won = Vec::new();
                for task in 1..=TASKS {
                    barrier.wait();
                    let (t, err) = c.call("claim", json!({"id": task}));
                    if !err {
                        assert_eq!(t, format!("claimed task {task}"));
                        won.push(task);
                    } else {
                        assert!(t.starts_with(&format!("task {task} is claimed by @m")), "{t}");
                    }
                }
                // stay connected until everyone is done: leaving reopens claims
                barrier.wait();
                won
            })
        })
        .collect();
    let mut all: Vec<i64> = handles.into_iter().flat_map(|h| h.join().unwrap()).collect();
    all.sort();
    assert_eq!(all, (1..=TASKS).collect::<Vec<_>>(), "each task has exactly one winner");
}

#[test]
fn only_the_owner_finishes() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "fix the parser"}));
    a.call("claim", json!({"id": 1}));
    let (t, err) = b.call("done", json!({"id": 1, "note": "x"}));
    assert!(err && t == "task 1 is claimed by @alice", "{t}");
    let (t, err) = a.call("done", json!({"id": 1, "note": ""}));
    assert!(err && t == "note is empty", "{t}");
    let (t, err) = a.call("done", json!({"id": 1, "note": "parser.rs: bounds check"}));
    assert!(!err && t.starts_with("finished task 1; @bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("@alice finished task 1 (parser.rs: bounds check); @bob reviews it"), "{t}");
    assert!(t.contains("Tasks:\ntask 1 (@alice, in review by @bob) fix the parser\n"), "{t}");
}

#[test]
fn a_done_carries_a_copy_of_its_shot() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "the poll seg"}));
    a.call("claim", json!({"id": 1}));
    let tree = g.paths.root.join(".collab/worktrees/alice");
    std::fs::create_dir_all(tree.join("shots")).unwrap();
    std::fs::write(tree.join("shots/bar.png"), b"\x89PNG\r\n\x1a\nsome").unwrap();
    std::fs::write(tree.join("notes.txt"), "x").unwrap();
    for bad in ["notes.txt", "shots/gone.png"] {
        let (t, err) = a.call("done", json!({"id": 1, "note": "x", "shot": bad}));
        assert!(err && t == format!("shot {bad}: not a png file"), "{t}");
    }
    let (t, err) = a.call("done", json!({"id": 1, "note": "the bar shows it", "shot": "shots/bar.png"}));
    assert!(!err, "{t}");
    let (t, _) = b.call("read", json!({}));
    let copy = t.lines().find_map(|l| l.strip_prefix("shot: ")).expect(&t);
    assert!(copy.starts_with(&format!("{}", g.paths.root.join(".collab").join("shots").join("task-1-").display())), "{copy}");
    // the copy stays as it was when the branch's file changes
    std::fs::write(tree.join("shots/bar.png"), b"changed").unwrap();
    assert_eq!(std::fs::read(copy).unwrap(), b"\x89PNG\r\n\x1a\nsome");
}

#[test]
fn alone_a_finished_task_is_done() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    a.call("task", json!({"title": "fix the parser"}));
    a.call("claim", json!({"id": 1}));
    assert_eq!(a.call("done", json!({"id": 1, "note": "x"})), ("finished task 1".into(), false));
    assert!(a.call("read", json!({})).0.contains("Tasks:\n(none)"));
    // a member collab runs reviews even before it has started
    g.hub.set_roster(vec!["alice".into(), "bob".into()]);
    a.call("task", json!({"title": "fix the lexer"}));
    a.call("claim", json!({"id": 2}));
    assert!(a.call("done", json!({"id": 2, "note": "x"})).0.contains("@bob reviews it"));
}

#[test]
fn alone_with_a_person_a_finished_task_waits_for_their_review() {
    let g = group();
    g.hub.set_roster(vec!["alice".into()]);
    g.hub.set_person("robin");
    let mut a = Client::join(&g, "alice");
    a.call("task", json!({"title": "fix the parser"}));
    a.call("claim", json!({"id": 1}));
    // not done as it is: the person reviews it, and is told how
    let (t, _) = a.call("done", json!({"id": 1, "note": "x"}));
    assert_eq!(t, "finished task 1; @robin reviews it, you hear back when it is done");
    let (t, _) = a.call("query", json!({"sql": "SELECT status, reviewer FROM tasks WHERE id = 1"}));
    assert!(t.contains("review | robin"), "{t}");
    let (t, _) = a.call("query", json!({"sql": "SELECT body FROM messages WHERE kind = 'done'"}));
    assert!(t.contains("@robin reviews it, as no other member can") && t.contains("Approve, then press Enter; a note is optional."), "{t}");
    // their /review approves it, as a member's review does
    let mut out = String::new();
    assert!(collab::runtime::server::review(&g.hub, &g.paths.root, &g.paths.data, "robin", 1, true, "good", &[], &[], &[], None, &mut out).unwrap(), "{out}");
    assert!(a.call("read", json!({})).0.contains("@robin approved task 1 by @alice"));
    // a member here reviews, as before
    g.hub.set_roster(vec!["alice".into(), "bob".into()]);
    a.call("task", json!({"title": "fix the lexer"}));
    a.call("claim", json!({"id": 2}));
    assert!(a.call("done", json!({"id": 2, "note": "x"})).0.contains("@bob reviews it"));
}

#[test]
fn alone_a_finished_task_is_approved_once_its_check_passes() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    let commit = |file: &str| {
        git(&["checkout", "-q", "collab/alice"]);
        std::fs::write(root.join(file), file).unwrap();
        git(&["add", file]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", file]);
        git(&["checkout", "-q", "main"]);
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    std::fs::write(g.paths.data.join("check"), "sleep 1; test -f parser || exit 3\n").unwrap();
    let mut a = Client::join(&g, "alice");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    commit("parser");
    let (t, _) = a.call("done", json!({"id": 1, "note": "x"}));
    assert_eq!(t, "finished task 1");
    // not merged while its check runs
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t == "task 1's check still runs: ready once it passes", "{t}");
    let (t, _) = a.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("✓ task 1 at ") && t.contains("approved, as no member reviews it, @alice can call ready"), "{t}");
    assert!(!a.call("ready", json!({})).1);
    // a failed check approves nothing, and says so
    a.call("task", json!({"title": "lexer"}));
    a.call("claim", json!({"id": 2}));
    commit("lexer");
    std::fs::write(g.paths.data.join("check"), "echo boom; exit 1\n").unwrap();
    a.call("done", json!({"id": 2, "note": "x"}));
    let (t, _) = a.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("✗ task 2: its check failed at") && t.contains("so it is not approved") && t.contains("boom"), "{t}");
    // only the approved parser goes; the lexer stays on the branch
    let (t, _) = a.call("ready", json!({}));
    assert!(t.ends_with("The 1 commit(s) after it were not approved yet and stay on collab/alice."), "{t}");
    // fixed and done again, its next pass approves it
    std::fs::write(g.paths.data.join("check"), "true\n").unwrap();
    commit("lexer-fixed");
    a.call("done", json!({"id": 2, "note": "fixed"}));
    let (t, _) = a.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("✓ task 2 at ") && t.contains("approved, as no member reviews it"), "{t}");
    let (t, err) = a.call("ready", json!({}));
    assert!(!err && !t.contains("stay on"), "{t}");
}

#[test]
fn accept_commands_run_after_the_check_in_the_done_commits_tree() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    let commit = |file: &str, body: &str| {
        git(&["checkout", "-q", "collab/alice"]);
        std::fs::write(root.join(file), body).unwrap();
        git(&["add", file]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", file]);
        git(&["checkout", "-q", "main"]);
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    let mut a = Client::join(&g, "alice");
    // a "$ " line is run, with no project check too; the others are read
    // by a reviewer
    let accept = ["lexes numbers", "$ test -f lexer", "$ grep -q numbers lexer || { echo no numbers in lexer; exit 4; }"];
    a.call("task", json!({"title": "lexer", "accept": accept}));
    a.call("claim", json!({"id": 1}));
    commit("lexer", "words");
    a.call("done", json!({"id": 1, "note": "x"}));
    let (t, _) = a.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("✗ task 1: its check failed at") && t.contains("`grep -q numbers lexer || { echo no numbers in lexer; exit 4; }` failed"), "{t}");
    assert!(t.contains("no numbers in lexer"), "{t}");
    // fixed: every line passes after the project's check, so the check does
    std::fs::write(g.paths.data.join("check"), "true\n").unwrap();
    commit("lexer", "words numbers");
    a.call("done", json!({"id": 1, "note": "numbers"}));
    let (t, _) = a.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("✓ task 1 at ") && t.contains("approved, as no member reviews it"), "{t}");
}

#[test]
fn a_finding_written_as_a_command_joins_the_tasks_check() {
    let g = group();
    for args in [&["init", "-qb", "main"][..], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]] {
        assert!(std::process::Command::new("git").arg("-C").arg(&g.paths.root).args(args).status().unwrap().success());
    }
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "parser", "accept": ["parses a, b"]}));
    a.call("claim", json!({"id": 1}));
    let accept = |b: &mut Client| b.call("query", json!({"sql": "SELECT accept FROM tasks WHERE id = 1"})).0;
    for sent_back in [false, true] {
        assert!(!a.call("done", json!({"id": 1, "note": "parser.rs", "no_commit": true})).1);
        if sent_back {
            waited(&mut b, "1 command passed in ");
        }
        let findings = json!(["$ true", "parser.rs:12 off by one"]);
        let (t, err) = b.call("review", json!({"id": 1, "approve": false, "note": "tabs", "findings": findings}));
        assert!(!err, "{t}");
    }
    // once, however many send-backs name it; a plain finding is no command
    assert_eq!(accept(&mut b), "accept\nparses a, b⏎$ true");
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("- $ true (its repro: collab's check runs it on your next done)\n- parser.rs:12 off by one\n"), "{t}");
}

#[test]
fn a_review_wakes_the_owner_and_approves_or_sends_back() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let mut c = Client::join(&g, "carol");
    // carol already holds a task, so bob, with nothing in hand, reviews
    c.call("task", json!({"title": "lexer"}));
    c.call("claim", json!({"id": 1}));
    a.call("read", json!({}));
    // its acceptance criteria go with the task and its done, for the reviewer
    a.call("task", json!({"title": "parser", "accept": ["parses a, b", " "]}));
    a.call("claim", json!({"id": 2}));
    assert!(a.call("done", json!({"id": 2, "note": "parser.rs"})).0.contains("@bob reviews it"));
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("added task 2: parser\n- accept: parses a, b\n"), "{t}");
    assert!(t.contains("\nReceipt of task 2:\n- parses a, b\n") && t.matches("- accept: parses a, b").count() == 1 && !t.contains("- accept:  "), "{t}");
    let (t, err) = a.call("review", json!({"id": 2, "approve": true, "note": "fine"}));
    assert!(err && t == "task 2 is yours: another member reviews it", "{t}");
    let (t, err) = b.call("review", json!({"id": 1, "approve": true, "note": "fine"}));
    assert!(err && t == "task 1 is claimed, not in review", "{t}");
    // a send-back says what must change; an approval has nothing that must
    let (t, err) = b.call("review", json!({"id": 2, "approve": false, "note": "meh", "nits": ["a name"]}));
    assert!(err && t.starts_with("a send-back needs a finding"), "{t}");
    let (t, err) = b.call("review", json!({"id": 2, "approve": true, "note": "ok", "findings": ["parser.rs:12 off by one"]}));
    assert!(err && t.starts_with("findings must change before a merge"), "{t}");

    // sent back: alice, waiting, wakes with the findings and holds it again
    a.call("read", json!({}));
    let id = a.send("tools/call", json!({"name": "wait", "arguments": {"timeout_seconds": 30}}));
    thread::sleep(Duration::from_millis(100));
    let (t, err) = b.call("review", json!({"id": 2, "approve": false, "note": "one bug", "findings": ["parser.rs:12 off by one"]}));
    assert!(!err && t == "sent back task 2", "{t}");
    let r = a.recv();
    assert_eq!(r["id"], id);
    let (t, _) = text(&r);
    // without the title the task's notices gave, nor the line the tools say
    assert!(t.contains("@bob sent back task 2 by @alice: one bug\n- parser.rs:12 off by one\n"), "{t}");
    assert!(!t.contains("It is back with its owner"), "{t}");
    assert!(t.contains("task 2 (@alice) parser"), "{t}");

    // fixed and approved: done
    assert!(a.call("done", json!({"id": 2, "note": "fixed"})).0.contains("reviews it"));
    let (t, _) = c.call("read", json!({}));
    let reviewer = if t.contains("@bob reviews it") { &mut b } else { &mut c };
    reviewer.call("read", json!({}));
    // a nit goes with the approval, costing no round; what the reviewer
    // checked goes before it, for the user's own look
    let checked = json!(["ran cargo test -q lexer on the done commit"]);
    let r = reviewer.call("review", json!({"id": 2, "approve": true, "note": "good", "checked": checked, "nits": ["parser.rs:3 a clearer name"]}));
    assert_eq!(r.0, "approved task 2");
    let (t, _) = a.call("read", json!({}));
    assert!(
        t.contains("approved task 2 by @alice: good\n- checked: ran cargo test -q lexer on the done commit\n- nit: parser.rs:3 a clearer name\n")
            && t.ends_with("Tasks:\ntask 1 (@carol) lexer\n"),
        "{t}"
    );
}

#[test]
fn a_plan_from_plan_mode_is_reviewed_then_waits_for_the_user() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let mut c = Client::join(&g, "carol");
    // carol already holds a task, so bob, with nothing in hand, reviews
    c.call("task", json!({"title": "lexer"}));
    c.call("claim", json!({"id": 1}));
    g.hub.set_person("robin");
    let step = |id: i64| g.hub.write(|s| s.plan(id)).unwrap().map(|p| (p.1, p.2));
    let planning = || g.hub.write(|s| s.planning("alice")).unwrap();
    assert!(!planning());

    // alice's ExitPlanMode: her plan is her post, and bob is woken for it
    let answer = server::plan(&g.hub, "alice", "1. split the parser").unwrap();
    assert!(answer.starts_with("collab posted your plan as #") && answer.contains("@bob reviews it"), "{answer}");
    let id: i64 = answer["collab posted your plan as #".len()..].split(':').next().unwrap().parse().unwrap();
    assert_eq!(step(id), Some(("plan.review".into(), Some("bob".into()))));
    assert!(planning());
    let (t, _) = b.call("read", json!({}));
    assert!(
        t.contains("1. split the parser") && t.contains(&format!("@alice's plan #{id}: @bob reviews it; read it, then call review with id {id} and plan true")),
        "{t}"
    );

    // her own plan is not hers to review, nor a task's id a plan
    let (t, err) = a.call("review", json!({"id": id, "plan": true, "approve": true, "note": "fine"}));
    assert!(err && t == format!("plan #{id} is yours: another member reviews it"), "{t}");
    let (t, err) = b.call("review", json!({"id": 1, "plan": true, "approve": true, "note": "fine"}));
    assert!(err && t == "#1 is not a plan from plan mode", "{t}");

    // approved by bob: it waits for the user, alice still in plan mode
    a.call("read", json!({}));
    let (t, err) = b.call("review", json!({"id": id, "plan": true, "approve": true, "note": "sound", "nits": ["name the module"]}));
    assert!(!err && t == format!("approved plan #{id}"), "{t}");
    assert_eq!(step(id).unwrap().0, "plan.user");
    assert!(planning());
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains(&format!("@bob approved plan #{id} by @alice: sound\n- nit: name the module\nIt waits for the user's approval")), "{t}");
    // no second post to the person: the plan itself reaches them
    let (t, _) = c.call("read", json!({}));
    assert!(!t.contains("bob [review] @robin"), "{t}");
    let (t, err) = b.call("review", json!({"id": id, "plan": true, "approve": true, "note": "again"}));
    assert!(err && t == format!("plan #{id} is not to review now (plan.user)"), "{t}");

    // a plan sent back goes to its author to change
    let answer = server::plan(&g.hub, "alice", "2. merge the lexer").unwrap();
    let id: i64 = answer["collab posted your plan as #".len()..].split(':').next().unwrap().parse().unwrap();
    b.call("read", json!({}));
    let (t, err) = b.call("review", json!({"id": id, "plan": true, "approve": false, "note": "too wide", "findings": ["no tests named"]}));
    assert!(!err && t == format!("sent back plan #{id}"), "{t}");
    assert_eq!(step(id).unwrap().0, "plan.back");
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("too wide\n- no tests named\nIt is back with its author, who is still in plan mode: submit the revised plan."), "{t}");

    // once the user approves it, she is out of plan mode
    assert!(g.hub.write(|s| s.transition_plan(id, "plan.back", "plan.approved")).unwrap());
    assert!(!planning());
}

#[test]
fn antigravity_mcp_submits_a_plan_for_an_advisor_and_the_user() {
    let g = group();
    g.hub.set_person("robin");
    let mut alice = Client::hello(&g.paths.sock, "alice", " acp");
    let mut bob = Client::managed(&g, "bob");
    let mut carol = Client::join(&g, "carol");
    g.hub.set_role("carol", Some(collab::runtime::hub::Role::Advisor));
    for (client, managed, plan, moves) in [(&mut alice, true, true, false), (&mut bob, true, false, true), (&mut carol, false, false, false)] {
        client.send("tools/list", json!({}));
        let v = client.recv();
        let tools = v["result"]["tools"].as_array().unwrap();
        let has = |name| tools.iter().any(|t| t["name"] == name);
        assert!(has("read"), "{tools:?}");
        assert_eq!(has("plan_mode"), plan, "{tools:?}");
        assert_eq!(has("wait"), !managed, "{tools:?}");
        assert_eq!(has("move_lines"), moves, "{tools:?}");
        if !plan {
            assert!(client.call("plan_mode", json!({})).1);
        }
    }
    // An ordinary plan post does not start formal review before plan_mode.
    alice.call("read", json!({}));
    let (reply, err) = alice.call("post", json!({"kind":"plan", "body":"An informal plan."}));
    assert!(!err, "{reply}");
    let id: i64 = reply.strip_prefix("posted #").unwrap().lines().next().unwrap().parse().unwrap();
    assert!(g.hub.write(|s| s.plan(id)).unwrap().is_none());

    let marker = collab::platform::paths::planning_file(&g.paths.data, "alice");
    assert!(!marker.exists());
    let (reply, err) = alice.call("plan_mode", json!({}));
    assert!(!err && reply.contains("end this turn now") && marker.is_file(), "{reply}");
    let (reply, err) = alice.call("post", json!({"kind":"plan", "body":"Split the parser. Test the split."}));
    assert!(!err && reply.contains("@carol reviews it"), "{reply}");
    let id: i64 = reply.strip_prefix("collab posted your plan as #").unwrap().split(':').next().unwrap().parse().unwrap();
    assert_eq!(g.hub.write(|s| s.plan(id)).unwrap(), Some(("alice".into(), "plan.review".into(), Some("carol".into()))));
    let (reply, err) = carol.call("review", json!({"id":id, "plan":true, "approve":true, "note":"Checks cover the split."}));
    assert!(!err && reply == format!("approved plan #{id}"), "{reply}");
    assert_eq!(g.hub.write(|s| s.plan(id)).unwrap().unwrap().1, "plan.user");
    assert!(marker.is_file());
}

#[test]
fn a_new_task_holds_back_a_post_written_without_it() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    b.call("read", json!({}));
    a.call("task", json!({"title": "split the parser"}));
    // alice's own notice does not hold her back
    assert!(!a.call("post", json!({"kind": "plan", "body": "I add the tasks"})).1);
    let (t, err) = b.call("post", json!({"kind": "plan", "body": "here is how to split task 1"}));
    assert!(err && t.contains("@alice added task 1: split the parser"), "{t}");
}

#[test]
fn stopping_keeps_what_members_hold() {
    let g = group();
    let mut b = Client::join(&g, "bob");
    {
        let mut a = Client::join(&g, "alice");
        a.call("task", json!({"title": "one"}));
        a.call("claim", json!({"id": 1}));
        g.hub.stop();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    // the board shows whole once, perhaps a read before alice is gone
    let mut reads = String::new();
    loop {
        let (t, _) = b.call("read", json!({}));
        reads.push_str(&t);
        let online = t.lines().next().unwrap_or_default();
        if !online.contains("alice") {
            // no "left" line either: collab's "started again" says it
            // the last board given whole still has her claim
            let board = reads.rsplit("Tasks:\n").find(|b| !b.starts_with("(unchanged")).unwrap_or_default();
            assert!(!reads.contains("@alice left") && !reads.contains("reopened") && board.contains("task 1 (@alice) one"), "{reads}");
            break;
        }
        assert!(Instant::now() < deadline, "alice's leave never showed: {t}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_managed_members_dropped_connection_keeps_its_claims() {
    let g = group();
    let mut b = Client::join(&g, "bob");
    {
        let mut a = Client::managed(&g, "alice");
        a.call("task", json!({"title": "one"}));
        a.call("claim", json!({"id": 1}));
    }
    // a /rewind or a crash: it comes back to its task; only /kill takes it
    b.until_left("alice");
    let (t, _) = b.call("read", json!({}));
    assert!(!t.contains("reopened") && !t.contains("back on the board") && t.contains("task 1 (@alice) one"), "{t}");
    // the person's /kill gives it back, and wakes bob to take it
    server::give_back(&g.hub, "alice", "@alice is not a member");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("@alice is not a member; reopened task 1\n@bob: it is back on the board"), "{t}");
}

#[test]
fn leaving_reopens_claims() {
    let g = group();
    let mut b = Client::join(&g, "bob");
    {
        let mut a = Client::join(&g, "alice");
        a.call("task", json!({"title": "one"}));
        a.call("task", json!({"title": "two"}));
        a.call("claim", json!({"id": 1}));
        a.call("claim", json!({"id": 2}));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    // the board shows once it changes, perhaps a read before the notice
    let mut boards = String::new();
    loop {
        let (t, _) = b.call("read", json!({}));
        boards.push_str(&t);
        if t.contains("@alice left; reopened task 1, 2") {
            assert!(t.contains("Online: bob\n"), "{t}");
            assert!(t.contains("@alice left; reopened task 1, 2\n@bob: it is back on the board"), "{t}");
            assert!(boards.contains("task 1 (open) one\ntask 2 (open) two"), "{boards}");
            break;
        }
        assert!(Instant::now() < deadline, "alice's leave never showed: {t}");
        thread::sleep(Duration::from_millis(20));
    }
    // and she can come back under the same name
    let mut a = Client::join(&g, "alice");
    assert_eq!(a.call("claim", json!({"id": 1})).0, "claimed task 1");
}

#[test]
fn a_side_questions_fork_answers_as_the_member_and_joins_nothing() {
    let g = group();
    let mut b = Client::join(&g, "bob");
    b.call("read", json!({}));
    // alice is offline and holds task 1, as after a collab restart
    g.hub
        .write(|s| {
            s.add_task(1, "one", "alice", None, None)?;
            s.claim(1, "alice", &mut String::new())
        })
        .unwrap();
    let tools = b.send("tools/list", json!({}));
    let tools = {
        let r = b.recv();
        assert_eq!(r["id"], tools);
        r["result"].clone()
    };
    {
        let w = ipc::connect(&g.paths.sock).unwrap();
        ipc::read_timeout(&w, Some(Duration::from_secs(10))).unwrap();
        let mut f = Client { r: BufReader::new(ipc::clone(&w).unwrap()), w, next: 0, brief: String::new() };
        writeln!(f.w, "collab-hello alice btw").unwrap();
        // the member's instructions and tools: its prompt cache's key; as a
        // member collab runs, what the person keeps (here nothing), its
        // brief in the system prompt
        f.send("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}));
        let r = f.recv();
        assert_eq!(r["result"]["instructions"], "", "{r}");
        f.send("tools/list", json!({}));
        let listed = f.recv();
        // a member collab runs has no `wait`, so its fork lists none: the
        // tools come first in the prompt, and another list misses its cache
        assert_eq!(
            listed["result"],
            serde_json::from_str::<serde_json::Value>(&collab::runtime::mcp::tools(true, false, true, false, collab::runtime::mcp::Query::BeforeAsks)).unwrap()
        );
        assert_ne!(listed["result"], tools);
        // and no tool runs
        let (t, err) = f.call("claim", json!({"id": 1}));
        assert!(err && t == "a side question runs no tool", "{t}");
    }
    // a leave would come as the fork's connection closes
    thread::sleep(Duration::from_millis(300));
    // alice is not online, her claim stays, no join or leave was said
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("Online: bob\n") && !t.contains("@alice joined") && !t.contains("@alice left"), "{t}");
    assert_eq!(g.hub.write(|s| s.task(1)).unwrap().unwrap().1.as_deref(), Some("alice"));
    // and alice herself still joins
    Client::join(&g, "alice");
}

#[test]
fn a_claude_side_question_lists_the_same_tools_but_cannot_open_a_card() {
    let g = group();
    let read_list = |c: &mut Client| {
        c.send("tools/list", json!({}));
        let mut line = String::new();
        c.r.read_line(&mut line).unwrap();
        line
    };
    for (name, main, fork, questions) in [("alice", " managed", " btw", false), ("bob", " managed ask", " btw ask", true)] {
        let pinned = json!([{"name":"mcp__collab__fixture__echo","description":"Echo","inputSchema":{"type":"object"}}]);
        g.hub.write(|s| s.mcp_offer_set(name, &pinned.to_string(), "")).unwrap();
        let mut member = Client::hello(&g.paths.sock, name, main);
        let mut side = Client::hello(&g.paths.sock, name, fork);
        let listed = read_list(&mut member);
        assert!(listed.contains("fixture__echo"));
        assert_eq!(listed.contains(r#""name":"ask""#), questions);
        assert_eq!(read_list(&mut side), listed);
        let before = g.hub.next_msg();
        let questions: Value = serde_json::from_str(include_str!("../../src/app/question-example.json")).unwrap();
        assert_eq!(side.call("ask", json!({"questions":questions})), ("a side question runs no tool".into(), true));
        assert_eq!(g.hub.next_msg(), before);
    }
}

#[test]
fn the_read_position_survives_a_reconnect() {
    let g = group();
    let mut b = Client::join(&g, "bob");
    {
        let mut a = Client::join(&g, "alice");
        b.call("post", json!({"kind": "finding", "body": "seen before leaving"}));
        a.call("read", json!({}));
    }
    // wait for alice's leave to be stored
    b.until_left("alice");
    b.call("post", json!({"kind": "finding", "body": "posted while away"}));
    let mut a = Client::join(&g, "alice");
    let (t, _) = a.call("read", json!({}));
    assert!(!t.contains("seen before leaving"), "{t}");
    assert!(t.contains("posted while away"), "{t}");
}

#[test]
fn a_new_conversation_reads_the_last_messages_again() {
    let g = group();
    let mut b = Client::join(&g, "bob");
    // carol never connected; alice read everything, then left
    g.hub.rewind("carol", 30);
    {
        let mut a = Client::join(&g, "alice");
        b.call("post", json!({"kind": "finding", "body": "read before the restart"}));
        a.call("read", json!({}));
    }
    b.until_left("alice");
    g.hub.rewind("alice", 30);
    let (t, _) = Client::join(&g, "alice").call("read", json!({}));
    assert!(t.contains("read before the restart"), "{t}");
    let (t, _) = Client::join(&g, "carol").call("read", json!({}));
    assert!(t.contains("read before the restart"), "{t}");
}

#[test]
fn a_member_session_is_saved_replaced_and_forgotten() {
    let g = group();
    let get = |n: &str| g.hub.write(|s| s.saved_session(n)).unwrap();
    assert_eq!(get("alice"), None);
    g.hub.write(|s| s.save_session("alice", "s1", None)).unwrap();
    g.hub.write(|s| s.save_session("claude", "s2", Some("o"))).unwrap();
    assert_eq!(get("alice"), Some(("s1".into(), None)));
    g.hub.write(|s| s.save_session("alice", "s3", Some("o3"))).unwrap();
    assert_eq!(get("alice"), Some(("s3".into(), Some("o3".into()))));
    assert_eq!(get("claude"), Some(("s2".into(), Some("o".into()))));
    g.hub.write(|s| s.forget_session("alice")).unwrap();
    assert_eq!(get("alice"), None);
}

#[test]
fn a_post_waits_until_the_poster_has_read_the_others() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    // collab's own notices (the joins) never hold a post back
    assert!(a.call("post", json!({"kind": "plan", "body": "@bob I take the parser"})).0.starts_with("posted #3"));
    // bob has not read alice's plan to him: his post is refused and shows it
    let (t, err) = b.call("post", json!({"kind": "plan", "body": "I take the parser too"}));
    assert!(err && t.starts_with("Not posted:") && t.contains("alice [plan] @bob I take the parser"), "{t}");
    // what it shows is read: the refusal says no read call is needed
    assert!(t.contains("now marked read: no read call is needed"), "{t}");
    // having seen it, he posts again
    let (t, err) = b.call("post", json!({"kind": "plan", "body": "then I take the lexer"}));
    assert!(!err && t.starts_with("posted #4"), "{t}");
    // one not to her and on nothing she posts about does not hold her
    // back: hers goes, and brings it
    let (t, err) = a.call("post", json!({"kind": "finding", "body": "the lexer is slow"}));
    assert!(!err && t.starts_with("posted #5") && t.contains("New in the group since your last read:") && t.contains("then I take the lexer"), "{t}");
    // the person's word to no one is to everyone: it holds hers back
    g.hub.post("robin", "say", "stop, leave the lexer").unwrap();
    let (t, err) = a.call("post", json!({"kind": "plan", "body": "I rewrite the lexer"}));
    assert!(err && t.contains("stop, leave the lexer"), "{t}");
    b.call("read", json!({}));
    // one answering the message hers answers does
    b.call("post", json!({"kind": "answer", "body": "re #5 it is the regex"}));
    let (t, err) = a.call("post", json!({"kind": "answer", "body": "re #5: and the allocations"}));
    assert!(err && t.contains("re #5 it is the regex"), "{t}");
    // a new task holds back a post on it, someone may have taken the work; a done does not
    b.call("read", json!({}));
    a.call("task", json!({"title": "parser"}));
    let (t, err) = b.call("post", json!({"kind": "plan", "body": "task 1 is mine"}));
    assert!(err && t.contains("@alice added task 1"), "{t}");
    a.call("claim", json!({"id": 1}));
    a.call("done", json!({"id": 1, "note": "x"}));
    assert!(!b.call("post", json!({"kind": "answer", "body": "fine"})).1);
    // a question to @all asks each: another's answer holds back no one's
    let q = g.hub.post("robin", "say", "@all what slows you down?").unwrap();
    a.call("read", json!({}));
    b.call("read", json!({}));
    assert!(!b.call("post", json!({"kind": "answer", "body": "the shots", "reply_to": q})).1);
    let (t, err) = a.call("post", json!({"kind": "answer", "body": "the builds", "reply_to": q}));
    assert!(!err && t.contains("the shots"), "{t}");
    // the person's word with no @all wakes each, but one answer is enough
    let one = g.hub.post("robin", "say", "what slows you down?").unwrap();
    a.call("read", json!({}));
    b.call("read", json!({}));
    assert!(!b.call("post", json!({"kind": "answer", "body": "the shots", "reply_to": one})).1);
    let (t, err) = a.call("post", json!({"kind": "answer", "body": "the builds", "reply_to": one}));
    assert!(err && t.starts_with("Not posted:"), "{t}");
    // a task from it still is held back: it may be the same work
    b.call("read", json!({}));
    a.call("task", json!({"title": "faster builds", "from": q}));
    let (t, err) = b.call("task", json!({"title": "quicker builds", "from": q}));
    assert!(err && t.starts_with("Not added:"), "{t}");
}

#[test]
fn serve_merges_a_branch_marked_ready() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let id = ["-c", "user.name=t", "-c", "user.email=t@t"];
    git(&["init", "-q", "-b", "main"]);
    git(&[&id[..], &["commit", "-q", "--allow-empty", "-m", "base"]].concat());
    git(&["checkout", "-q", "-b", "collab/alice"]);
    std::fs::write(root.join("parser"), "parser").unwrap();
    git(&["add", "parser"]);
    git(&[&id[..], &["commit", "-q", "-m", "parser"]].concat());
    git(&["checkout", "-q", "main"]);
    let branch = git(&["rev-parse", "collab/alice"]);
    // as `collab serve` runs it: no screen
    server::merge_on_ready(g.hub.clone(), Paths::new(root.clone(), g.paths.sock.clone())).unwrap();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    a.call("done", json!({"id": 1, "note": "x"}));
    b.call("read", json!({}));
    // the approval marks it ready, as it fast-forwards main
    assert!(!b.call("review", json!({"id": 1, "approve": true, "note": "ok"})).1);
    let start = Instant::now();
    while git(&["rev-parse", "main"]) != branch {
        assert!(start.elapsed() < Duration::from_secs(10), "main did not move to collab/alice");
        thread::sleep(Duration::from_millis(50));
    }
    let start = Instant::now();
    loop {
        let (t, _) = b.call("read", json!({"before": 1000}));
        if t.contains("merged collab/alice into main") {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{t}");
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(g.hub.ready_at("alice"), None);
}

#[test]
fn a_ready_notice_merges_only_the_commit_it_marked() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let id = ["-c", "user.name=t", "-c", "user.email=t@t"];
    git(&["init", "-q", "-b", "main"]);
    git(&[&id[..], &["commit", "-q", "--allow-empty", "-m", "base"]].concat());
    // alice commits in her own worktree, as the main checkout merges
    let tree = tempfile::tempdir().unwrap();
    let wt = tree.path().join("alice");
    git(&["worktree", "add", "-q", "-b", "collab/alice", &wt.to_string_lossy()]);
    let commit = |file: &str| {
        std::fs::write(wt.join(file), file).unwrap();
        let run = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&wt).args(args).status().unwrap().success());
        run(&["add", file]);
        run(&[&id[..], &["commit", "-q", "-m", file]].concat());
        git(&["rev-parse", "collab/alice"])
    };
    let approved = commit("parser");
    server::merge_on_ready(g.hub.clone(), Paths::new(root.clone(), g.paths.sock.clone())).unwrap();
    let ready = |sha: &str| {
        let about = collab::store::About { sha: Some(sha.to_owned()), ..collab::store::About::of("alice", None, None) };
        g.hub.notice_to("ready", "@alice marked collab/alice ready to merge into main", None, about).unwrap();
    };
    g.hub.set_ready("alice", &approved);
    ready(&approved);
    let start = Instant::now();
    while git(&["rev-parse", "main"]) != approved {
        assert!(start.elapsed() < Duration::from_secs(10), "main did not move to the approved commit");
        thread::sleep(Duration::from_millis(50));
    }
    // a second notice of the same mark, the mark gone with the merge (as
    // after a restart, which keeps no mark): a commit made since is not
    // approved and stays on the branch
    let unreviewed = commit("unreviewed");
    ready(&approved);
    // a mark of another commit: this notice is not its own
    g.hub.set_ready("alice", &unreviewed);
    ready(&approved);
    // the listener handles notices in order: one posted after them shows
    // they are handled
    let later = commit("later");
    g.hub.set_ready("alice", &later);
    ready(&later);
    let start = Instant::now();
    while git(&["rev-parse", "main"]) != later {
        assert!(start.elapsed() < Duration::from_secs(10), "the last notice was not merged");
        thread::sleep(Duration::from_millis(50));
    }
    // two merges, the first notice's and the last's: the stale notices
    // merged nothing
    let mut b = Client::join(&g, "bob");
    let start = Instant::now();
    let merges = loop {
        let (t, _) = b.call("read", json!({"before": 1000}));
        let merges: Vec<String> = t.lines().filter(|l| l.contains("merged collab/alice into main")).map(str::to_owned).collect();
        if merges.len() >= 2 || start.elapsed() > Duration::from_secs(10) {
            break merges;
        }
        thread::sleep(Duration::from_millis(50));
    };
    let from = format!("({}..", &approved[..7]);
    assert!(merges.len() == 2 && merges[1].contains(&from), "{merges:?}");
}

#[test]
fn a_ready_notice_after_a_restart_merges_the_approved_commit_or_tells_its_owner() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let id = ["-c", "user.name=t", "-c", "user.email=t@t"];
    git(&["init", "-q", "-b", "main"]);
    git(&[&id[..], &["commit", "-q", "--allow-empty", "-m", "base"]].concat());
    let tree = tempfile::tempdir().unwrap();
    let wt = tree.path().join("alice");
    git(&["worktree", "add", "-q", "-b", "collab/alice", &wt.to_string_lossy()]);
    let commit = |file: &str| {
        std::fs::write(wt.join(file), file).unwrap();
        let run = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&wt).args(args).status().unwrap().success());
        run(&["add", file]);
        run(&[&id[..], &["commit", "-q", "-m", file]].concat());
        git(&["rev-parse", "collab/alice"])
    };
    let approved = commit("parser");
    let unreviewed = commit("unreviewed");
    // the approval kept in the store; the mark, kept in memory only, gone
    // with the restart before its notice was delivered
    g.hub.set_approved("alice", &approved).unwrap();
    server::merge_on_ready(g.hub.clone(), Paths::new(root.clone(), g.paths.sock.clone())).unwrap();
    let ready = |sha: &str| {
        let about = collab::store::About { sha: Some(sha.to_owned()), ..collab::store::About::of("alice", None, None) };
        g.hub.notice_to("ready", "@alice marked collab/alice ready to merge into main", None, about).unwrap();
    };
    ready(&approved);
    // a notice of a commit that is not approved: its owner hears it
    ready(&unreviewed);
    // and the first again: its commit is in, so nothing is said
    ready(&approved);
    let mut b = Client::join(&g, "bob");
    let start = Instant::now();
    loop {
        let (t, _) = b.call("read", json!({"before": 1000}));
        let told = t
            .lines()
            .filter(|l| l.contains(&format!("@alice collab/alice was not merged: {} is not its approved commit. Call ready again.", &unreviewed[..7])))
            .count();
        if t.contains("merged collab/alice into main") && told == 1 {
            assert_eq!(t.matches("[merge]").count(), 2, "{t}");
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{t}");
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(git(&["rev-parse", "main"]), approved);
}

// The branch instructions in Agent::place must work with the owner's read.
// It omits APPROVED_END, so only the four exceptions have a signal.
fn check_ready_rule(read: &str, needs_ready: bool) {
    assert!(read.contains("approved task ") && !read.contains("its owner marks the branch ready"), "{read}");
    let skip = ["collab merges it now", "merges it once that passes", "merges on GitHub", "it made no commit"];
    assert_eq!(skip.iter().filter(|s| read.contains(**s)).count(), usize::from(!needs_ready), "{read}");
}

#[test]
fn ready_marks_a_branch_that_fast_forwards() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    // a commit that adds `file` on `branch`
    let commit = |branch: &str, file: &str| {
        git(&["checkout", "-q", branch]);
        std::fs::write(root.join(file), file).unwrap();
        git(&["add", file]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", file]);
        git(&["checkout", "-q", "main"]);
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t.contains("there is no branch collab/alice"), "{t}");
    git(&["branch", "collab/alice"]);
    commit("collab/alice", "parser");
    // nothing approved, in review or sent back: not merged
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t.contains("nothing on collab/alice is approved"), "{t}");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    assert!(a.call("done", json!({"id": 1, "note": "x"})).0.contains("@bob reviews it"));
    assert!(a.call("ready", json!({})).1);
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 1, "approve": false, "note": "no", "findings": ["x:1 wrong"]})).1);
    assert!(a.call("ready", json!({})).1);
    a.call("done", json!({"id": 1, "note": "fixed"}));
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 1, "approve": true, "note": "ok"})).1);
    let approved = git(&["rev-parse", "collab/alice"]);
    // its approval marks it ready: it fast-forwards main, so it merges with
    // no ready from its owner
    assert_eq!(g.hub.ready_at("alice").as_deref(), Some(&*approved));
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("collab merges it now"), "{t}");
    check_ready_rule(&t, false);
    // done again on an unchanged branch: nothing to review
    let (t, err) = a.call("done", json!({"id": 1, "note": "again"}));
    assert!(err && t.contains("has not changed since its approval: call ready"), "{t}");
    // a commit after the approval is not merged: the approved one goes
    // alone and the rest stays on the branch
    commit("collab/alice", "unreviewed");
    let (t, err) = a.call("ready", json!({}));
    assert!(!err && t.contains(&format!("ready at {}", &approved[..7])) && t.contains("1 commit(s) after it were not approved yet"), "{t}");
    assert_eq!(g.hub.ready_at("alice").as_deref(), Some(&*approved));
    // until it is reviewed again on the same task, with only what changed
    let (t, err) = a.call("done", json!({"id": 1, "note": "a fix"}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let now = git(&["rev-parse", "collab/alice"]);
    let (t, _) = b.call("read", json!({}));
    let main = git(&["rev-parse", "--short", "main"]);
    // range-diff names the commit added since, not its patch: the hint shows it
    // range-diff's own names are as long as core.abbrev makes them
    let short = git(&["rev-parse", "--short", "collab/alice"]);
    let range = format!("git range-diff {main}..{} {main}..{}; new commits: git show {short}", &approved[..7], &now[..7]);
    assert!(t.contains(&range), "{t}");
    assert!(!b.call("review", json!({"id": 1, "approve": true, "note": "ok"})).1);
    // a task in review after the approved commit stays on the branch
    a.call("read", json!({}));
    a.call("task", json!({"title": "lexer"}));
    a.call("claim", json!({"id": 2}));
    commit("collab/alice", "lexer");
    a.call("done", json!({"id": 2, "note": "x"}));
    let (t, err) = a.call("ready", json!({}));
    assert!(!err && t.contains(&format!("ready at {}", &now[..7])), "{t}");
    // its approval is of the commit it was done at, not of one added since
    commit("collab/alice", "later");
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 2, "approve": true, "note": "ok"})).1);
    let (t, err) = a.call("ready", json!({}));
    assert!(!err && t.contains("1 commit(s) after it were not approved yet"), "{t}");
    a.call("done", json!({"id": 2, "note": "and later"}));
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 2, "approve": true, "note": "ok"})).1);
    // a task sent back holds back a later one approved on top of it
    a.call("read", json!({}));
    a.call("task", json!({"title": "printer"}));
    a.call("claim", json!({"id": 3}));
    commit("collab/alice", "printer");
    a.call("done", json!({"id": 3, "note": "x"}));
    a.call("task", json!({"title": "docs"}));
    a.call("claim", json!({"id": 4}));
    commit("collab/alice", "docs");
    a.call("done", json!({"id": 4, "note": "x"}));
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 4, "approve": true, "note": "ok"})).1);
    assert!(!b.call("review", json!({"id": 3, "approve": false, "note": "no", "findings": ["x:1 wrong"]})).1);
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t.contains("task 3 was sent back"), "{t}");
    // a commit after the approved one does not let it through
    commit("collab/alice", "wip");
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t.contains("task 3 was sent back"), "{t}");
    a.call("read", json!({}));
    a.call("done", json!({"id": 3, "note": "fixed"}));
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 3, "approve": true, "note": "ok"})).1);
    // main moves on: alice must rebase first
    commit("main", "other");
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t.contains("does not fast-forward main: rebase"), "{t}");
    // the approved change, rebased, goes
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "rebase", "-q", "main", "collab/alice"]);
    git(&["checkout", "-q", "main"]);
    let (t, err) = a.call("ready", json!({}));
    assert!(!err && t.starts_with("marked collab/alice ready"), "{t}");
    // the others are not told (the merge says it), the history keeps it
    let (t, _) = b.call("read", json!({}));
    assert!(!t.contains("marked collab/alice ready"), "{t}");
    let (t, _) = b.call("read", json!({"before": 1000}));
    assert!(t.contains("@alice marked collab/alice ready to merge into main: 7 commit(s)"), "{t}");
    // a change of whitespace alone after the approval is a change: an
    // indent moves a line into a block
    git(&["checkout", "-q", "collab/alice"]);
    std::fs::write(root.join("wip"), "    wip").unwrap();
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-a", "--amend", "--no-edit"]);
    git(&["checkout", "-q", "main"]);
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t.contains("changed after its approved commit"), "{t}");
}

#[test]
fn an_earlier_task_approved_after_a_rebase_keeps_the_later_approval() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let commit = |branch: &str, file: &str| {
        git(&["checkout", "-q", branch]);
        std::fs::write(root.join(file), file).unwrap();
        git(&["add", file]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", file]);
        git(&["checkout", "-q", "main"]);
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    for (id, file) in [(1, "parser"), (2, "lexer")] {
        a.call("task", json!({"title": file}));
        a.call("claim", json!({"id": id}));
        commit("collab/alice", file);
        a.call("done", json!({"id": id, "note": "x"}));
    }
    // alice rebases, then fixes task 1: its approval comes first
    commit("main", "other");
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "rebase", "-q", "main", "collab/alice"]);
    git(&["checkout", "-q", "main"]);
    commit("collab/alice", "fix");
    a.call("read", json!({}));
    a.call("done", json!({"id": 1, "note": "a fix"}));
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 1, "approve": true, "note": "ok"})).1);
    // task 2's, of its commit before the rebase, keeps the later approval
    assert!(!b.call("review", json!({"id": 2, "approve": true, "note": "ok"})).1);
    let head = git(&["rev-parse", "collab/alice"]);
    let (t, err) = a.call("ready", json!({}));
    assert!(!err && t.contains(&format!("ready at {}", &head[..7])), "{t}");
}

#[test]
fn a_fix_in_review_goes_to_the_same_reviewer_with_what_changed() {
    // done again while in review, not a post to the reviewer
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let commit = |file: &str| {
        git(&["checkout", "-q", "collab/alice"]);
        std::fs::write(root.join(file), file).unwrap();
        git(&["add", file]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", file]);
        git(&["checkout", "-q", "main"]);
        git(&["rev-parse", "--short=7", "collab/alice"])
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    let mut a = Client::join(&g, "alice");
    let b = Client::join(&g, "bob");
    let c = Client::join(&g, "carol");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    let first = commit("parser");
    let (t, _) = a.call("done", json!({"id": 1, "note": "x"}));
    let reviewer = if t.contains("@bob reviews it") { "bob" } else { "carol" };
    // nothing new: the review goes on
    let (t, err) = a.call("done", json!({"id": 1, "note": "again"}));
    assert!(err && t.contains("has not changed since: its review goes on"), "{t}");
    let second = commit("fix");
    let (t, err) = a.call("done", json!({"id": 1, "note": "the fix"}));
    assert!(!err && t.contains(&format!("@{reviewer} reviews it")), "{t}");
    // its reviewer reads it whole; the other member only that it happened
    let (mut r, mut other) = if reviewer == "bob" { (b, c) } else { (c, b) };
    let (o, _) = other.call("read", json!({}));
    assert!(o.contains(&format!("@alice finished task 1 at {second}; @{reviewer} reviews it")) && !o.contains("the fix"), "{o}");
    let (t, _) = r.call("read", json!({}));
    assert!(
        // collab names the commit itself
        t.contains(&format!("@alice finished task 1 at {second} (the fix); @{reviewer} reviews it"))
            && t.contains(&format!("(it was done before at {first}; what changed since: git diff {first}..{second})")),
        "{t}"
    );
}

#[test]
fn a_fix_after_a_send_back_shows_its_reviewer_only_what_changed() {
    // The whole change again was 22k tokens of a reviewer's context
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let commit = |file: &str| {
        git(&["checkout", "-q", "collab/alice"]);
        std::fs::write(root.join(file), format!("{file} line\n")).unwrap();
        git(&["add", file]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", file]);
        git(&["checkout", "-q", "main"]);
        git(&["rev-parse", "--short=7", "collab/alice"])
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    let first = commit("parser");
    assert!(a.call("done", json!({"id": 1, "note": "x"})).0.contains("@bob reviews it"));
    assert!(b.call("read", json!({})).0.contains("+parser line"));
    b.call("review", json!({"id": 1, "approve": false, "note": "a bug", "findings": ["parser:1 off by one"]}));
    // carol joins, with as little in hand as bob: an answer with no new
    // commit goes to bob still, with no code to read
    let mut c = Client::join(&g, "carol");
    a.call("read", json!({}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "not a bug: the test shows why"}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains(&format!("(it was sent back at {first}; its code has not changed since)")) && !t.contains("The change of task"), "{t}");
    b.call("review", json!({"id": 1, "approve": false, "note": "still a bug", "findings": ["parser:1 off by one"]}));
    // the fix: bob reads only it
    let second = commit("fix");
    a.call("read", json!({}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "the fix"}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains(&format!("- Run `git diff {first}..{second}`.\n- File: fix\n")), "{t}");
    assert!(!t.contains("File: parser") && !t.contains("```diff"), "{t}");
    // bob gone: whoever reviews it now reads it whole
    b.call("review", json!({"id": 1, "approve": false, "note": "another", "findings": ["fix:1 typo"]}));
    drop(b);
    let deadline = Instant::now() + Duration::from_secs(5);
    while g.hub.online_slot("bob").is_some() {
        assert!(Instant::now() < deadline, "bob never left");
        thread::sleep(Duration::from_millis(10));
    }
    let third = commit("again");
    a.call("read", json!({}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "again"}));
    assert!(!err && t.contains("@carol reviews it"), "{t}");
    let (t, _) = c.call("read", json!({}));
    assert!(
        t.contains("+parser line")
            && t.contains("+again line")
            && t.contains("(again); @carol reviews it: look at the change, then call review with task 1 to approve it or send it back"),
        "{t}"
    );
    // told who sent it back, where its findings are and what changed since
    let left = format!("(it was sent back at {second} by @bob: read #");
    let rest = format!(" for the findings; what changed since: git diff {second}..{third})");
    assert!(t.contains(&left) && t.contains(&rest), "{t}");
}

#[test]
fn a_review_handed_over_after_a_send_back_says_where_the_findings_are() {
    // Bob sends it back, alice fixes it, bob leaves before he
    // reviews the fix; carol is told what bob found and what changed since
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let commit = |file: &str| {
        git(&["checkout", "-q", "collab/alice"]);
        std::fs::write(root.join(file), format!("{file} line\n")).unwrap();
        git(&["add", file]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", file]);
        git(&["checkout", "-q", "main"]);
        git(&["rev-parse", "--short=7", "collab/alice"])
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    let first = commit("parser");
    assert!(a.call("done", json!({"id": 1, "note": "x"})).0.contains("@bob reviews it"));
    b.call("read", json!({}));
    b.call("review", json!({"id": 1, "approve": false, "note": "a bug", "findings": ["parser:1 off by one"]}));
    let mut c = Client::join(&g, "carol");
    {
        let second = commit("fix");
        a.call("read", json!({}));
        assert!(a.call("done", json!({"id": 1, "note": "the fix"})).0.contains("@bob reviews it"));
        drop(b);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut t = String::new();
        loop {
            t.push_str(&c.call("read", json!({})).0);
            let left = format!(
                "@bob cannot review task 1 by @alice; @carol reviews it: look at the change, then call review with task 1 to approve it or send it back (it was sent back at {first} by @bob: read #"
            );
            let rest = format!(" for the findings; what changed since: git diff {first}..{second})");
            if t.contains(&left) && t.contains(&rest) {
                break;
            }
            assert!(Instant::now() < deadline, "no hand over: {t}");
            thread::sleep(Duration::from_millis(20));
        }
    }
    // the hand over is no verdict: bob's send-back is still the last one
    let back = g.hub.write(|s| s.sent_back_by(1)).unwrap().expect("sent back");
    assert_eq!(back.by, "bob");
}

#[test]
fn a_fix_after_a_failed_check_goes_to_the_member_who_sent_it_back() {
    // collab's send-back of a failed check reviews no code; 978
    // went to a new reviewer, who read it all again
    let g = group();
    let (_git, commit) = no_commit_repo(&g);
    std::fs::write(g.paths.data.join("check"), "test ! -e broken || test -e fix\n").unwrap();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let _c = Client::join(&g, "carol");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    let first = commit("parser");
    a.call("done", json!({"id": 1, "note": "x"}));
    let (t, _) = b.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("✓ task 1 at "), "{t}");
    b.call("review", json!({"id": 1, "approve": false, "note": "a bug", "findings": ["parser:1 off by one"]}));
    // its check fails twice
    for file in ["broken", "broken2"] {
        commit(file);
        a.call("read", json!({}));
        a.call("done", json!({"id": 1, "note": "a fix"}));
        let (t, _) = a.call("wait", json!({"timeout_seconds": 30}));
        assert!(t.contains("@collab sent back task 1 by @alice: its check failed at"), "{t}");
    }
    let fixed = commit("fix");
    let (t, err) = a.call("done", json!({"id": 1, "note": "the check's fix"}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains(&format!("- Run `git diff {first}..{fixed}`.")) && t.contains("- File: fix\n"), "{t}");
    // another member sends it back after bob: the fix goes to the last one
    let mut c = Client::join(&g, "dave");
    c.call("review", json!({"id": 1, "approve": false, "note": "a leak", "findings": ["fix:1 leak"]}));
    let last = commit("leak");
    a.call("read", json!({}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "no leak"}));
    assert!(!err && t.contains("@dave reviews it"), "{t}");
    let (t, _) = c.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains(&format!("- Run `git diff {fixed}..{last}`.")) && t.contains("- File: leak\n"), "{t}");
}

/// A repo with an empty base commit on main and the branch collab/alice;
/// `commit(file)` adds one on that branch and gives its short sha.
fn no_commit_repo(g: &Group) -> (impl Fn(&[&str]) -> String, impl Fn(&str) -> String) {
    let git = {
        let root = g.paths.root.clone();
        move |args: &[&str]| {
            let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
            assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
            String::from_utf8_lossy(&o.stdout).trim().to_owned()
        }
    };
    let commit = {
        let (root, git) = (g.paths.root.clone(), git.clone());
        move |file: &str| {
            git(&["checkout", "-q", "collab/alice"]);
            std::fs::write(root.join(file), format!("{file} line\n")).unwrap();
            git(&["add", file]);
            git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", file]);
            git(&["checkout", "-q", "main"]);
            git(&["rev-parse", "--short=7", "collab/alice"])
        }
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    (git, commit)
}

#[test]
fn a_task_done_with_no_commit_is_approved_with_nothing_to_merge() {
    // A measurement or a cleanup goes through no merge step
    let g = group();
    let (git, commit) = no_commit_repo(&g);
    // the project's check has no change to check: it would fail if it ran
    std::fs::write(g.paths.data.join("check"), "echo the project's check ran; exit 1\n").unwrap();
    let base = git(&["rev-parse", "main"]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "lexer"}));
    a.call("claim", json!({"id": 1}));
    let other = commit("lexer");
    a.call("task", json!({"title": "measure"}));
    a.call("claim", json!({"id": 2}));
    // a pull request is a commit
    let (t, err) = a.call("done", json!({"id": 2, "note": "x", "pr": 4, "no_commit": true}));
    assert!(err && t.contains("not both"), "{t}");
    let (t, err) = a.call("done", json!({"id": 2, "note": "measured: 3 ms, metric parse_ms", "no_commit": true}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    // no commit named, no diff to read, no check run; the branch's other
    // commit is listed as not this task's
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("@alice finished task 2 (measured: 3 ms, metric parse_ms); @bob reviews it"), "{t}");
    assert!(t.contains("This task made no commit: check its result, not a diff."), "{t}");
    assert!(t.contains(&format!("collab/alice has 1 commit(s) not merged ({other}): its owner says they are not this task's")), "{t}");
    assert!(!t.contains("The change of task 2") && !t.contains("check passes"), "{t}");
    let (t, err) = b.call("review", json!({"id": 2, "approve": true, "note": "the metric is there"}));
    assert!(!err, "{t}");
    // the approval closes it: no ready, no merge, the branch not approved
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("It is done; it made no commit, so nothing of it merges."), "{t}");
    assert!(!t.contains("ready") && !t.contains("merges it now") && !t.contains("collab/alice"), "{t}");
    check_ready_rule(&t, false);
    assert_eq!(g.hub.approved_at("alice"), None);
    assert_eq!(git(&["rev-parse", "main"]), base);
    let (t, err) = a.call("done", json!({"id": 2, "note": "again", "no_commit": true}));
    assert!(err && t.contains("task 2 is done: with no commit, nothing of it is left to merge"), "{t}");
    // the other task's commit waits on its own review: ready refuses it
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t.contains("nothing on collab/alice is approved"), "{t}");
}

#[test]
fn a_task_done_with_no_commit_goes_back_to_its_reviewer_with_no_diff() {
    let g = group();
    let (_git, commit) = no_commit_repo(&g);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "measure"}));
    a.call("claim", json!({"id": 1}));
    a.call("done", json!({"id": 1, "note": "x", "no_commit": true}));
    b.call("read", json!({}));
    b.call("review", json!({"id": 1, "approve": false, "note": "no metric", "findings": ["the metric is missing"]}));
    // carol has as little in hand: bob, who sent it back, reviews it again
    let mut c = Client::join(&g, "carol");
    a.call("read", json!({}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "the metric now", "no_commit": true}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("(it was sent back; it made no commit)") && !t.contains("git diff") && !t.contains("The change of task"), "{t}");
    // in review, done again with no commit: the same reviewer
    let (t, err) = a.call("done", json!({"id": 1, "note": "and its unit", "no_commit": true}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("(it was done before with no commit, and again with none)"), "{t}");
    b.call("review", json!({"id": 1, "approve": false, "note": "it needs code", "findings": ["src/a.rs: the counter"]}));
    // then a commit: its whole change, with no range from a commit it never had
    let fix = commit("fix");
    a.call("read", json!({}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "the counter"}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains(&format!("finished task 1 at {fix}")) && t.contains("(it was sent back when it made no commit; it has a commit now)"), "{t}");
    assert!(t.contains("+fix line") && !t.contains("git diff .."), "{t}");
    assert!(!b.call("review", json!({"id": 1, "approve": true, "note": "ok"})).1);
    let (t, _) = a.call("read", json!({}));
    assert!(!t.contains("nothing of it merges"), "{t}");
    assert!(c.call("read", json!({})).0.contains("@bob approved task 1"));
}

#[test]
fn an_approval_as_a_no_commit_review_opens_merges_nothing() {
    // The review opened, then no_commit was kept;
    // an approval between them took the branch's head as the task's
    let g = group();
    let (git, commit) = no_commit_repo(&g);
    let base = git(&["rev-parse", "main"]);
    commit("other");
    let mut a = Client::join(&g, "alice");
    let _b = Client::join(&g, "bob");
    a.call("task", json!({"title": "measure"}));
    a.call("claim", json!({"id": 1}));
    // the done's one step, and nothing after it yet
    let mut t = String::new();
    assert!(g.hub.write(|s| s.done_as(1, "alice", Some("x"), Some("bob"), true, None, &mut t)).unwrap().is_none());
    let mut out = String::new();
    assert!(server::review(&g.hub, &g.paths.root, &g.paths.data, "bob", 1, true, "ok", &[], &[], &[], None, &mut out).unwrap(), "{out}");
    assert_eq!(g.hub.approved_at("alice"), None);
    assert_eq!(git(&["rev-parse", "main"]), base);
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("it made no commit, so nothing of it merges"), "{t}");
}

#[test]
fn a_no_commit_check_a_restart_cut_short_is_not_passed_by_an_earlier_one() {
    // main's commit is the same for both dones
    let g = group();
    let _ = no_commit_repo(&g);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "measure", "accept": ["$ true"]}));
    a.call("claim", json!({"id": 1}));
    a.call("done", json!({"id": 1, "note": "x", "no_commit": true}));
    let (t, _) = b.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("✓ task 1 at "), "{t}");
    b.call("review", json!({"id": 1, "approve": false, "note": "no", "findings": ["$ false"]}));
    a.call("read", json!({}));
    // done again, its check cut short by a restart before it ran
    let mut t = String::new();
    assert!(g.hub.write(|s| s.done_as(1, "alice", Some("again"), Some("bob"), true, None, &mut t)).unwrap().is_none());
    use collab::runtime::hub::About;
    g.hub.notice_to("done", "@alice finished task 1 (again)", None, About::of("alice", Some(1), Some("done.check"))).unwrap();
    let (root, data): (Arc<std::path::Path>, Arc<std::path::Path>) = (g.paths.root.clone().into(), g.paths.data.clone().into());
    server::resume_checks(&g.hub, &root, &data);
    // the new "$ false" runs: the task goes back, not to bob's approval
    let (t, _) = a.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("@collab sent back task 1 by @alice: its check failed at"), "{t}");
}

#[test]
fn a_task_done_with_no_commit_runs_only_its_own_checks() {
    let g = group();
    let (_git, _commit) = no_commit_repo(&g);
    std::fs::write(g.paths.data.join("check"), "echo the project's check ran; exit 1\n").unwrap();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "measure", "accept": ["$ git log -1 --format=%s | grep -q base"]}));
    a.call("claim", json!({"id": 1}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "x", "no_commit": true}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    // the task's own line runs on the main branch, and its pass wakes bob
    let (t, _) = b.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("@bob reviews it once its check passes"), "{t}");
    assert!(t.contains("✓ task 1 at ") && !t.contains("The change of task 1"), "{t}");
    assert!(!b.call("review", json!({"id": 1, "approve": true, "note": "ok"})).1);
}

#[test]
fn a_done_task_is_checked_before_it_is_approved() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    let commit = |file: &str| {
        git(&["checkout", "-q", "collab/alice"]);
        std::fs::write(root.join(file), file).unwrap();
        git(&["add", file]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", file]);
        git(&["checkout", "-q", "main"]);
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    // the check runs in the done commit's own tree: parser is only there
    std::fs::write(g.paths.data.join("check"), "sleep 1; test -f parser || { echo no parser here; exit 3; }\n").unwrap();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    commit("parser");
    let (t, _) = a.call("done", json!({"id": 1, "note": "x"}));
    assert!(t.contains("@bob reviews it"), "{t}");
    // no approval while it runs
    let (t, err) = b.call("review", json!({"id": 1, "approve": true, "note": "ok"}));
    assert!(err && t.contains("check is still running for this delivery"), "{t}");
    // the done does not wake the reviewer; the check's pass does, once
    let (t, _) = b.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("@bob reviews it once its check passes"), "{t}");
    assert!(t.contains("✓ task 1 at ") && t.contains("@bob reviews it: look at the change, then call review with task 1"), "{t}");
    // with the change, which its pass made due
    assert!(t.contains("The change of task 1 to review:") && t.contains("+parser"), "{t}");
    assert!(!b.call("review", json!({"id": 1, "approve": true, "note": "ok"})).1);
    // a failure goes back to the owner with the output's tail, not to review
    a.call("read", json!({}));
    a.call("task", json!({"title": "lexer"}));
    a.call("claim", json!({"id": 2}));
    std::fs::write(g.paths.data.join("check"), "echo compiling; echo boom at lexer.rs:3; exit 1\n").unwrap();
    commit("lexer");
    // a worktree a restart left at the check's place is cleared first
    let sha = std::process::Command::new("git").arg("-C").arg(&root).args(["rev-parse", "--short=7", "collab/alice"]).output().unwrap();
    let sha = String::from_utf8_lossy(&sha.stdout).trim().to_owned();
    let left = g.paths.data.join("checks").join(format!("2-{sha}"));
    git(&["worktree", "add", "-q", "--detach", left.to_str().unwrap(), "collab/alice"]);
    a.call("done", json!({"id": 2, "note": "x"}));
    let (t, _) = a.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("@collab sent back task 2 by @alice: its check failed at") && t.contains("boom at lexer.rs:3"), "{t}");
    let (t, err) = b.call("review", json!({"id": 2, "approve": true, "note": "ok"}));
    assert!(err && t.contains("not in review"), "{t}");
    // its worktree is gone
    assert_eq!(std::fs::read_dir(g.paths.data.join("checks")).unwrap().count(), 0);
    // a check whose worktree cannot be made is not the change's failure
    std::fs::remove_dir(g.paths.data.join("checks")).unwrap();
    std::fs::write(g.paths.data.join("checks"), "in the way").unwrap();
    a.call("read", json!({}));
    a.call("claim", json!({"id": 2}));
    commit("lexer-fixed");
    a.call("done", json!({"id": 2, "note": "fixed"}));
    let (t, _) = a.call("wait", json!({"timeout_seconds": 30}));
    assert!(t.contains("its check could not run at") && t.contains("not the change's: call done again") && t.contains("git worktree add"), "{t}");
    assert!(!t.contains("its check failed"), "{t}");
}

#[test]
fn a_notice_keeps_its_member_task_and_commit_as_fields() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    let head = git(&["rev-parse", "collab/alice"]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    a.call("done", json!({"id": 1, "note": "x"}));
    b.call("review", json!({"id": 1, "approve": true, "note": "ok"}));
    a.call("read", json!({}));
    a.call("task", json!({"title": "lexer"}));
    a.call("claim", json!({"id": 2}));
    a.call("done", json!({"id": 2, "note": "x"}));
    b.call("review", json!({"id": 2, "approve": false, "note": "no", "findings": ["lexer.rs:1 wrong"]}));
    b.call("read", json!({}));
    b.call("post", json!({"kind": "finding", "body": "task 1 is fine"}));
    let mut rows = Vec::new();
    g.hub.write(|s| s.recent(20, &mut rows)).unwrap();
    let kinds: Vec<&str> = rows.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(kinds, ["task", "claim", "done", "review", "task", "claim", "done", "review", "finding"]);
    use collab::runtime::hub::About;
    let is = |actor: &str, task: i64, step: Option<&str>, sha: bool, whom: Option<&str>| About {
        sha: sha.then(|| head.clone()),
        whom: whom.map(str::to_owned),
        ..About::of(actor, Some(task), step)
    };
    let want = [
        is("alice", 1, None, false, None),
        is("alice", 1, None, false, None),
        // the step that comes next, and who takes it
        is("alice", 1, Some("done.review"), true, Some("bob")),
        is("bob", 1, Some("review.approve"), true, Some("alice")),
        is("alice", 2, None, false, None),
        is("alice", 2, None, false, None),
        is("alice", 2, Some("done.review"), true, Some("bob")),
        is("bob", 2, Some("review.back"), true, Some("alice")),
        // a member's own post is about nothing collab says
        About::default(),
    ];
    for (r, w) in rows.iter().zip(want) {
        assert_eq!(r.about, w, "{}", r.body);
    }
}

#[test]
fn a_check_added_after_done_does_not_run_on_restart() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    // This delivery did not include the project check.
    a.call("done", json!({"id": 1, "note": "x"}));
    b.call("read", json!({}));
    std::fs::write(g.paths.data.join("check"), "true\n").unwrap();
    let (root, data): (Arc<std::path::Path>, Arc<std::path::Path>) = (g.paths.root.clone().into(), g.paths.data.clone().into());
    server::resume_checks(&g.hub, &root, &data);
    assert!(!g.hub.checking(1));
    assert!(!b.call("review", json!({"id": 1, "approve": true, "note": "ok"})).1);
}

#[test]
fn a_rebase_that_keeps_its_own_lines_keeps_its_approval_once_checked() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    // `f` as `text` on `branch`, committed
    let write = |branch: &str, text: &str| {
        git(&["checkout", "-q", branch]);
        std::fs::write(root.join("f"), text).unwrap();
        git(&["add", "f"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", text]);
        git(&["checkout", "-q", "main"]);
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    write("main", "a\nb\nc\nd\ne\n");
    git(&["branch", "collab/alice"]);
    write("collab/alice", "a\nb\nc\nD\ne\n");
    std::fs::write(g.paths.data.join("check"), "true\n").unwrap();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "c"}));
    a.call("claim", json!({"id": 1}));
    a.call("done", json!({"id": 1, "note": "x"}));
    b.call("read", json!({}));
    // approved once its check is through
    let deadline = Instant::now() + Duration::from_secs(30);
    while b.call("review", json!({"id": 1, "approve": true, "note": "ok"})).1 {
        assert!(Instant::now() < deadline, "never approved");
        thread::sleep(Duration::from_millis(50));
    }
    // main changes a line two from alice's: her rebase moves her change, so
    // the patch is new, but her own line and the lines around it are the
    // same (a move of her lines would not be)
    write("main", "a\nB\nc\nd\ne\n");
    git(&["checkout", "-q", "collab/alice"]);
    git(&["reset", "-q", "--hard", "main"]);
    git(&["checkout", "-q", "main"]);
    write("collab/alice", "a\nB\nc\nD\ne\n");
    a.call("read", json!({}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "rebased"}));
    assert!(!err && !t.contains("reviews it"), "{t}");
    // and it fast-forwards main, so it merges with no ready (its ready
    // notice, alice's own, may wake her first)
    waited(&mut a, "its approval carries over the rebase, collab merges @alice's branch now");
    assert!(g.hub.ready_at("alice").is_some());
    // a rebase that changes a line of its own is reviewed again
    write("main", "A\nB\nc\nD\ne\n");
    git(&["checkout", "-q", "collab/alice"]);
    git(&["reset", "-q", "--hard", "main"]);
    git(&["checkout", "-q", "main"]);
    write("collab/alice", "A\nB\nc\nD\nx\n");
    let (t, _) = a.call("done", json!({"id": 1, "note": "rebased again"}));
    assert!(t.contains("@bob reviews it"), "{t}");
}

/// What `c` reads until `text` comes, within 30 s.
fn waited(c: &mut Client, text: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut all = String::new();
    while !all.contains(text) {
        assert!(Instant::now() < deadline, "never came: {text}\n{all}");
        all.push_str(&c.call("wait", json!({"timeout_seconds": 5})).0);
    }
    all
}

#[test]
fn an_approved_branch_main_moved_past_is_rebased_by_collab_when_clean() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    // `file` as `text` on `branch`, committed
    let write = |branch: &str, file: &str, text: &str| {
        git(&["checkout", "-q", branch]);
        std::fs::write(root.join(file), text).unwrap();
        git(&["add", file]);
        git(&["commit", "-q", "-m", text]);
        git(&["checkout", "-q", "main"]);
    };
    git(&["init", "-q", "-b", "main"]);
    // collab's rebase commits as the repository's user
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@t"]);
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    write("main", "f", "a\nb\nc\nd\ne\n");
    git(&["branch", "collab/alice"]);
    write("collab/alice", "f", "a\nb\nc\nD\ne\n");
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "d"}));
    a.call("claim", json!({"id": 1}));
    a.call("done", json!({"id": 1, "note": "x"}));
    // main moves on in another file while it is in review
    write("main", "g", "other\n");
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 1, "approve": true, "note": "ok"})).1);
    // with no check, the rebase merges at once: no rebase nor ready from alice
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("collab rebased collab/alice on the main branch") && t.contains("collab merges it now"), "{t}");
    let tip = git(&["rev-parse", "collab/alice"]);
    assert_eq!(g.hub.ready_at("alice").as_deref(), Some(&*tip));
    git(&["merge-base", "--is-ancestor", "main", &tip]);
    git(&["merge", "-q", "--ff-only", "collab/alice"]);
    // with a check, it merges once the check passes on the rebase
    std::fs::write(g.paths.data.join("check"), "true\n").unwrap();
    a.call("task", json!({"title": "e"}));
    a.call("claim", json!({"id": 2}));
    write("collab/alice", "f", "a\nb\nc\nD\nE\n");
    a.call("done", json!({"id": 2, "note": "x"}));
    write("main", "h", "more\n");
    b.call("read", json!({}));
    let deadline = Instant::now() + Duration::from_secs(30);
    while b.call("review", json!({"id": 2, "approve": true, "note": "ok"})).1 {
        assert!(Instant::now() < deadline, "never approved");
        thread::sleep(Duration::from_millis(50));
    }
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("collab runs its check on the rebase and merges it once that passes"), "{t}");
    check_ready_rule(&t, false);
    waited(&mut a, "its approval carries over the rebase, collab merges @alice's branch now");
    git(&["merge", "-q", "--ff-only", "collab/alice"]);
    // a rebase with a conflict is left to alice, her branch as it was
    std::fs::remove_file(g.paths.data.join("check")).unwrap();
    a.call("read", json!({}));
    a.call("task", json!({"title": "a"}));
    a.call("claim", json!({"id": 3}));
    write("collab/alice", "f", "A\nb\nc\nD\nE\n");
    a.call("done", json!({"id": 3, "note": "x"}));
    let before = git(&["rev-parse", "collab/alice"]);
    write("main", "f", "X\nb\nc\nD\nE\n");
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 3, "approve": true, "note": "ok"})).1);
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("approved task 3") && !t.contains("collab rebased"), "{t}");
    check_ready_rule(&t, true);
    assert_eq!(git(&["rev-parse", "collab/alice"]), before);
    assert!(git(&["worktree", "list"]).lines().count() == 1);
}

#[test]
fn a_rebase_keeps_the_owners_index_and_one_that_fails_its_check_is_not_merged() {
    let g = group();
    let root = g.paths.root.clone();
    let tree = g.paths.data.join("alice-tree");
    let git_in = |dir: &std::path::Path, args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let git = |args: &[&str]| git_in(&root, args);
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@t"]);
    std::fs::write(root.join("f"), "a\n").unwrap();
    git(&["add", "f"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["worktree", "add", "-q", "-b", "collab/alice", &tree.to_string_lossy(), "main"]);
    // the check passes on alice's commit, fails once main's g is in it
    std::fs::write(g.paths.data.join("check"), "! test -f g\n").unwrap();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    // an approved branch main has not moved past is not rebased
    a.call("task", json!({"title": "nothing yet"}));
    a.call("claim", json!({"id": 1}));
    a.call("done", json!({"id": 1, "note": "x"}));
    b.call("read", json!({}));
    waited(&mut b, "project check passed in ");
    b.call("review", json!({"id": 1, "approve": true, "note": "ok"}));
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("approved task 1") && !t.contains("collab rebased"), "{t}");
    std::fs::write(tree.join("e"), "e\n").unwrap();
    git_in(&tree, &["add", "e"]);
    git_in(&tree, &["commit", "-q", "-m", "e"]);
    a.call("task", json!({"title": "e"}));
    a.call("claim", json!({"id": 2}));
    a.call("done", json!({"id": 2, "note": "x"}));
    b.call("read", json!({}));
    waited(&mut b, "project check passed in ");
    // main moves on; alice has a change staged in her worktree
    std::fs::write(root.join("g"), "g\n").unwrap();
    git(&["add", "g"]);
    git(&["commit", "-q", "-m", "g"]);
    std::fs::write(tree.join("s"), "staged\n").unwrap();
    git_in(&tree, &["add", "s"]);
    let deadline = Instant::now() + Duration::from_secs(30);
    while b.call("review", json!({"id": 2, "approve": true, "note": "ok"})).1 {
        assert!(Instant::now() < deadline, "never approved");
        thread::sleep(Duration::from_millis(50));
    }
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("collab rebased collab/alice"), "{t}");
    assert_eq!(git_in(&tree, &["diff", "--cached", "--name-only"]), "s");
    assert!(tree.join("g").exists());
    // its files followed: no marker is left for the next start
    assert!(!g.paths.data.join("rebase").join("alice.moving").exists());
    // its check fails on the rebase: held by alice again, and ready refuses
    waited(&mut a, "on collab's rebase of collab/alice, so it is not merged");
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t.contains("task 2 was sent back"), "{t}");
    assert!(g.hub.ready_at("alice").is_none());
}

#[test]
fn a_reviewer_that_leaves_hands_its_reviews_over() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut c = Client::join(&g, "carol");
    {
        let _b = Client::join(&g, "bob");
        a.call("task", json!({"title": "parser"}));
        a.call("claim", json!({"id": 1}));
        assert!(a.call("done", json!({"id": 1, "note": "x"})).0.contains("@bob reviews it"));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    // the board shows once it changes, perhaps a read before the notice
    let mut boards = String::new();
    loop {
        let (t, _) = c.call("read", json!({}));
        boards.push_str(&t);
        if t.contains("@bob cannot review task 1 by @alice; @carol reviews it") {
            assert!(boards.contains("task 1 (@alice, in review by @carol) parser"), "{boards}");
            break;
        }
        assert!(Instant::now() < deadline, "bob's reviews never moved: {t}");
        thread::sleep(Duration::from_millis(20));
    }
    a.call("read", json!({}));
    assert_eq!(c.call("review", json!({"id": 1, "approve": true, "note": "ok"})).0, "approved task 1");
}

#[test]
fn a_codex_reviewers_read_names_the_changes_command_not_its_diff() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["checkout", "-q", "-b", "collab/alice"]);
    std::fs::write(root.join("lex.rs"), "fn lex() {}\n").unwrap();
    git(&["add", "lex.rs"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "x"]);
    git(&["checkout", "-q", "main"]);
    let mut a = Client::join(&g, "alice");
    // Codex's compaction keeps a wake's text whole: a
    // OpenAI member's wake reads it as `read_for` makes it
    let _b = Client::join(&g, "bob");
    a.call("task", json!({"title": "lexer"}));
    a.call("claim", json!({"id": 1}));
    assert!(a.call("done", json!({"id": 1, "note": "x"})).0.contains("@bob reviews it"));
    // main moves on before bob reads: the command is against main's commit
    // at the done, not its name, or it would show nothing
    git(&["merge", "-q", "--ff-only", "collab/alice"]);
    let (t, _) = server::read_for(&g.hub, "bob", true).unwrap();
    let cmd = t.split("run `").nth(1).and_then(|r| r.split('`').next()).unwrap_or_default();
    assert!(
        t.contains("The change of task 1 to review: run `git diff ")
            && !cmd.contains("main")
            && t.contains("` in your worktree")
            && !t.contains("+fn lex() {}"),
        "{t}"
    );
    let args: Vec<&str> = cmd.split(' ').skip(1).collect();
    let o = std::process::Command::new("git").arg("-C").arg(&root).args(&args).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).contains("+fn lex() {}"), "{cmd}");
}

#[test]
fn a_reviewers_read_carries_the_change_once() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    // alice's branch writes `files` (path, text) in one commit
    let commit = |files: &[(&str, String)]| {
        git(&["checkout", "-q", "collab/alice"]);
        for (f, text) in files {
            std::fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
            std::fs::write(root.join(f), text).unwrap();
            git(&["add", f]);
        }
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "x"]);
        git(&["checkout", "-q", "main"]);
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/alice"]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let long: String = (0..400).map(|n| format!("line {n}\n")).collect();
    commit(&[("tests/t.rs", "fn lex_test() {}\n".into()), ("src/lex.rs", "fn lex() {}\n".into()), ("src/long.rs", long)]);
    a.call("task", json!({"title": "lexer"}));
    a.call("claim", json!({"id": 1}));
    assert!(a.call("done", json!({"id": 1, "note": "x"})).0.contains("@bob reviews it"));
    // its reviewer's read has the change, the code before the tests, a long
    // file cut with the command that shows it whole
    let (t, _) = b.call("read", json!({}));
    let (code, test) = (t.find("+fn lex() {}").expect(&t), t.find("+fn lex_test() {}").expect(&t));
    assert!(t.contains("The change of task 1 to review:") && code < test, "{t}");
    assert!(t.contains("+line 290") && !t.contains("+line 390") && t.contains("more lines: git diff ") && t.contains("-- src/long.rs"), "{t}");
    // once
    assert!(!b.call("read", json!({})).0.contains("The change of task"));
    // a fix in review: only what changed since
    commit(&[("src/lex.rs", "fn lex() { fixed() }\n".into())]);
    a.call("done", json!({"id": 1, "note": "fixed"}));
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("+fn lex() { fixed() }") && !t.contains("+fn lex_test() {}"), "{t}");
    // after the approval: only what changed since it
    b.call("review", json!({"id": 1, "approve": true, "note": "ok"}));
    commit(&[("src/lex.rs", "fn lex() { again() }\n".into())]);
    a.call("read", json!({}));
    a.call("done", json!({"id": 1, "note": "again"}));
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("The change of task 1 to review:") && t.contains("+fn lex() { again() }") && !t.contains("+fn lex_test() {}"), "{t}");
    // a large change: past 1500 lines in all, the files after are named
    let files: Vec<(String, String)> = (0..7).map(|k| (format!("src/f{k}.rs"), (0..290).map(|n| format!("f{k} {n}\n")).collect())).collect();
    let files: Vec<(&str, String)> = files.iter().map(|(f, t)| (f.as_str(), t.clone())).collect();
    commit(&files);
    a.call("task", json!({"title": "big"}));
    a.call("claim", json!({"id": 2}));
    a.call("done", json!({"id": 2, "note": "big"}));
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("+f5 289") && !t.contains("+f6 0") && t.contains("Not shown, past 1500 lines or 40 KB: src/f6.rs ("), "{t}");
    // bytes many in lines few: a one-line 420 KB file is cut to its line's
    // limit; long lines past the whole's 40 KB cut the file, the files after
    // (the branch's earlier ones too) named
    let json = format!("[{}]\n", "1,".repeat(210_000));
    let wide: String = (0..290).map(|n| format!("{n} {}\n", "x".repeat(200))).collect();
    commit(&[("src/a.json", json), ("src/b.rs", wide.clone()), ("src/c.rs", wide)]);
    a.call("task", json!({"title": "wide"}));
    a.call("claim", json!({"id": 3}));
    a.call("done", json!({"id": 3, "note": "wide"}));
    let (t, _) = b.call("read", json!({}));
    assert!(t.len() < 45_000, "{} bytes", t.len());
    assert!(t.contains("more bytes\n… lines cut past 400 bytes: git diff ") && t.contains("-- src/a.json"), "{t}");
    assert!(t.contains("more lines: git diff ") && t.contains("-- src/b.rs"), "{t}");
    assert!(t.contains("Not shown, past 1500 lines or 40 KB: src/f0.rs ("), "{t}");
}

#[test]
fn a_task_done_as_a_pull_request_is_reviewed_at_its_head() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    // PR 7's head: a commit on its own branch, as GitHub keeps it in
    // refs/pull/7/head of origin (here the repository itself)
    let push = |text: &str| {
        git(&["checkout", "-q", "feature"]);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/pr.rs"), text).unwrap();
        git(&["add", "src/pr.rs"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "x"]);
        git(&["checkout", "-q", "main"]);
        git(&["update-ref", "refs/pull/7/head", "feature"]);
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "feature"]);
    git(&["remote", "add", "origin", root.to_str().unwrap()]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    push("fn pr() {}\n");
    a.call("task", json!({"title": "pr"}));
    a.call("claim", json!({"id": 1}));
    // one origin does not have is refused
    let (t, _) = a.call("done", json!({"id": 1, "note": "x", "pr": 9}));
    assert_eq!(t, "PR #9: git fetch origin pull/9/head failed");
    let (t, err) = a.call("done", json!({"id": 1, "note": "x", "pr": 7}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("@alice finished task 1 at ") && t.contains(" as PR #7 (x)"), "{t}");
    assert!(t.contains("The change of task 1 to review:") && t.contains("+fn pr() {}"), "{t}");
    assert!(t.contains("task 1 (@alice, in review by @bob) [PR #7] pr"), "{t}");
    let (t, _) = b.call("query", json!({"sql": "SELECT pr FROM tasks WHERE id = 1"}));
    assert_eq!(t, "pr\n7");
    // a fix pushed to the PR, done again without naming it: only what changed
    push("fn pr() { fixed() }\n");
    a.call("read", json!({}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "fixed"}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains(" as PR #7 (fixed)") && t.contains("+fn pr() { fixed() }") && t.contains("-fn pr() {}"), "{t}");
    // approved, it merges on GitHub: alice's branch has no approval to merge
    b.call("review", json!({"id": 1, "approve": true, "note": "ok"}));
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("It is done; PR #7 merges on GitHub, not with ready."), "{t}");
    check_ready_rule(&t, false);
    assert_eq!(g.hub.approved_at("alice"), None);
    git(&["branch", "collab/alice"]);
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t == "nothing on collab/alice is approved: task 1 is PR #7, which merges on GitHub, not with ready", "{t}");
    // a change to the approved PR: since the PR's approved head, not
    // alice's branch
    let approved = git(&["rev-parse", "--short=7", "refs/pull/7/head"]);
    let (t, _) = a.call("done", json!({"id": 1, "note": "same"}));
    assert_eq!(t, "task 1 is done and refs/collab/pr/7 has not changed since its approval: PR #7 merges on GitHub");
    push("fn pr() { again() }\n");
    let (t, err) = a.call("done", json!({"id": 1, "note": "again"}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains(&format!("(it was approved at {approved}; ")) && t.contains("+fn pr() { again() }") && !t.contains("+fn pr() {}"), "{t}");
    // a number without a sha is kept at the PR's head, not alice's branch
    let head = git(&["rev-parse", "--short=7", "refs/pull/7/head"]);
    assert!(!a.call("metric", json!({"task": 1, "name": "q6", "value": 1})).1);
    let (t, _) = b.call("query", json!({"sql": "SELECT sha FROM metrics WHERE task = 1"}));
    assert_eq!(t, format!("sha\n{head}"));
}

#[test]
fn a_review_goes_to_a_warm_member_among_the_as_free() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut c = Client::join(&g, "carol");
    let _b = Client::join(&g, "bob");
    // bob's cache is cold, carol's warm: carol, though bob is first by name
    g.hub.set_warm("bob", Some(Instant::now() - Duration::from_secs(1)));
    g.hub.set_warm("carol", Some(Instant::now() + Duration::from_secs(600)));
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    assert!(a.call("done", json!({"id": 1, "note": "x"})).0.contains("@carol reviews it"));
    // the load comes first: carol has a review in hand, so bob
    c.call("read", json!({}));
    a.call("task", json!({"title": "lexer"}));
    a.call("claim", json!({"id": 2}));
    assert!(a.call("done", json!({"id": 2, "note": "x"})).0.contains("@bob reviews it"));
}

#[test]
fn a_task_added_without_reading_a_new_one_is_refused() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    b.call("read", json!({}));
    assert_eq!(a.call("task", json!({"title": "smaller composer"})).0, "added task 1");
    // alice's own task does not hold her back
    assert_eq!(a.call("task", json!({"title": "and its test"})).0, "added task 2");
    // one from the same message, or a part of the same task, may be the
    // same work: refused, the new ones shown
    let m = a.call("post", json!({"kind": "finding", "body": "the composer is too big"})).0;
    let m: i64 = m.trim_start_matches("posted #").lines().next().and_then(|n| n.parse().ok()).expect(&m);
    // both woken by it
    b.call("read", json!({}));
    a.call("task", json!({"title": "smaller composer", "from": m}));
    let (t, err) = b.call("task", json!({"title": "composer smaller", "from": m}));
    assert!(err && t.starts_with("Not added:") && t.contains(&format!("@alice added task 3: smaller composer (from #{m})")), "{t}");
    a.call("task", json!({"title": "its test", "parent": 3}));
    let (t, err) = b.call("task", json!({"title": "a test for it", "parent": 3}));
    assert!(err && t.contains("(part of 3)"), "{t}");
    // having read, he may add one; others' tasks on other work hold none back
    assert_eq!(b.call("task", json!({"title": "something else"})).0, "added task 5");
    a.call("task", json!({"title": "lexer"}));
    let (t, err) = b.call("task", json!({"title": "docs"}));
    assert!(!err && t.starts_with("added task 7\n\nNew in the group since your last read:") && t.contains("@alice added task 6: lexer"), "{t}");
}

#[test]
fn a_task_from_a_message_names_it_and_is_claimed_at_once() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("post", json!({"kind": "finding", "body": "the lexer drops tabs"}));
    let t = b.call("read", json!({})).0;
    let m: i64 = t.split('#').nth(1).and_then(|s| s.split(' ').next()).and_then(|s| s.parse().ok()).expect(&t);
    // one he has not read is not named
    let (t, err) = b.call("task", json!({"title": "keep tabs", "from": m + 50}));
    assert!(err && t.contains("not one you have read"), "{t}");
    let (t, err) = b.call("task", json!({"title": "keep tabs", "from": m, "claim": true}));
    assert!(!err && t.starts_with("added task 1; claimed task 1"), "{t}");
    let t = a.call("read", json!({})).0;
    assert!(t.contains(&format!("@bob added task 1: keep tabs (from #{m})")) && t.contains("@bob claimed task 1"), "{t}");
    // a title that names it already names it once
    b.call("task", json!({"title": format!("tabs too (from #{m})"), "from": m}));
    let t = a.call("read", json!({})).0;
    assert!(t.contains(&format!("@bob added task 2: tabs too (from #{m})\n")), "{t}");
}

#[test]
fn a_task_is_dropped_by_its_owner_or_its_author() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "one"}));
    a.call("task", json!({"title": "two"}));
    b.call("read", json!({}));
    b.call("claim", json!({"id": 1}));
    let (t, err) = a.call("drop", json!({"id": 1, "note": "x"}));
    assert!(err && t.starts_with("task 1 is claimed by @bob: only its owner"), "{t}");
    let (t, err) = b.call("drop", json!({"id": 2, "note": "x"}));
    assert!(err && t.starts_with("task 2 is open"), "{t}");
    assert!(b.call("drop", json!({"id": 1, "note": ""})).1);
    assert_eq!(b.call("drop", json!({"id": 1, "note": "same as task 2"})).0, "dropped task 1");
    a.call("read", json!({}));
    assert_eq!(a.call("drop", json!({"id": 2, "note": "not needed"})).0, "dropped task 2");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("@alice dropped task 2 (two): not needed"), "{t}");
    assert!(t.ends_with("Tasks:\n(none)\n"), "{t}");
}

#[test]
fn a_task_given_back_carries_its_handoff_to_the_next_claimer() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "one"}));
    assert_eq!(a.call("claim", json!({"id": 1})).0, "claimed task 1");
    // only its owner gives a claimed task back
    b.call("read", json!({}));
    assert!(b.call("drop", json!({"id": 1, "note": "x", "reopen": true})).1);
    let note = "tried A, it fails on B\nnext: C";
    assert_eq!(a.call("drop", json!({"id": 1, "note": note, "reopen": true})).0, "gave back task 1");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains(&format!("@alice gave back task 1 (one): {note}\n@bob: it is back on the board; claim it if you can take it.")), "{t}");
    // bob is woken to take it
    let (t, _) = b.call("query", json!({"sql": "SELECT whom FROM messages WHERE kind = 'drop'"}));
    assert_eq!(t, "whom\nbob");
    let (t, err) = b.call("claim", json!({"id": 1}));
    assert!(!err && t == format!("claimed task 1\n@alice gave it back; its work so far is on collab/alice unless merged:\n{note}"), "{t}");
}

#[test]
fn an_open_task_wakes_a_writer_only_when_one_is_named_so() {
    use collab::runtime::hub::Role;
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let mut c = Client::join(&g, "carol");
    let whom = |c: &mut Client| c.call("query", json!({"sql": "SELECT whom FROM messages WHERE kind = 'task' ORDER BY id"})).0;
    // no writer role: no one is woken, as before
    a.call("task", json!({"title": "one"}));
    assert_eq!(whom(&mut a), "whom\nNULL");
    // a writer is woken; a claimed, a scheduled or a named task, and one
    // a writer adds, wake no one
    g.hub.set_role("bob", Some(Role::Writer));
    a.call("read", json!({}));
    a.call("task", json!({"title": "two"}));
    a.call("task", json!({"title": "three", "claim": true}));
    a.call("task", json!({"title": "four", "at": "+1d"}));
    a.call("task", json!({"title": "five for @carol"}));
    let (t, _) = b.call("read", json!({}));
    b.call("task", json!({"title": "six"}));
    assert_eq!(whom(&mut a), "whom\nNULL\nbob\nNULL\nNULL\nNULL\nNULL");
    assert!(t.contains("@alice added task 2: two\n@bob: task 2 is open; claim it if you can take it."), "{t}");
    // of two writers, the one with less in hand
    g.hub.set_role("carol", Some(Role::Writer));
    b.call("claim", json!({"id": 2}));
    c.call("read", json!({}));
    a.call("read", json!({}));
    a.call("task", json!({"title": "seven"}));
    let (t, _) = c.call("read", json!({}));
    assert!(t.contains("@carol: task 7 is open"), "{t}");
    // a package's @, a name in code or quoted names no one; @all names everyone
    a.call("task", json!({"title": "Update @types/node"}));
    a.call("task", json!({"title": "rename `@carol` in the docs"}));
    a.call("task", json!({"title": "the \"@bob\" example"}));
    a.call("task", json!({"title": "@all read the docs"}));
    let w = whom(&mut a);
    assert!(w.ends_with("\ncarol\ncarol\ncarol\ncarol\nNULL"), "{w}");
}

#[test]
fn a_restart_is_asked_with_a_reason() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    assert!(a.call("restart", json!({"reason": " "})).1);
    let (t, err) = a.call("restart", json!({"reason": "task 41 is merged"}));
    assert!(!err && t.contains("end your turn"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("@alice asks collab to restart: task 41 is merged"), "{t}");
}

#[test]
fn a_larger_task_is_split_into_parts_and_finished_after_them() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    a.call("task", json!({"title": "tern surface"}));
    a.call("task", json!({"title": "docs"}));
    assert_eq!(a.call("task", json!({"title": "cache the nodes", "parent": 1})).0, "added task 3");
    let (t, err) = a.call("task", json!({"title": "x", "parent": 9}));
    assert!(err && t.contains("there is no task 9"), "{t}");
    // parts follow their task on the board; the others read who added them
    let (t, _) = a.call("read", json!({}));
    assert!(!t.contains("@alice added task"), "{t}");
    let (t, _) = Client::join(&g, "bob").call("read", json!({}));
    assert!(t.contains("@alice added task 3 (part of 1): cache the nodes"), "{t}");
    assert!(t.ends_with("Tasks:\ntask 1 (open) tern surface\ntask 3 (open) [part of 1] cache the nodes\ntask 2 (open) docs\n"), "{t}");
    // bob is gone before the dones, so no one reviews them
    a.until_left("bob");
    // the larger task is finished once its parts are
    a.call("claim", json!({"id": 1}));
    a.call("claim", json!({"id": 3}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "x"}));
    assert!(err && t == "task 1 is not finished: its subtasks 3 are still on the board", "{t}");
    assert_eq!(a.call("done", json!({"id": 3, "note": "x"})).0, "finished task 3");
    assert_eq!(a.call("done", json!({"id": 1, "note": "x"})).0, "finished task 1");
    // a part goes only under a task on the board, one level deep
    let (t, err) = a.call("task", json!({"title": "y", "parent": 1}));
    assert!(err && t.contains("task 1 is done"), "{t}");
    a.call("task", json!({"title": "z", "parent": 2}));
    let (t, err) = a.call("task", json!({"title": "w", "parent": 4}));
    assert!(err && t.contains("task 4 is itself part of task 2: add this one under task 2"), "{t}");
}

#[test]
fn a_task_whose_last_part_leaves_the_board_reports_to_the_person() {
    let g = group();
    g.hub.set_person("robin");
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "windows"}));
    a.call("task", json!({"title": "ci", "parent": 1}));
    a.call("task", json!({"title": "release", "parent": 1}));
    a.call("task", json!({"title": "docs"}));
    let reports = |a: &mut Client| a.call("query", json!({"sql": "SELECT body FROM messages WHERE body LIKE '%parts finished%'"})).0;
    // a part approved while another is on the board reports nothing
    b.call("claim", json!({"id": 2}));
    b.call("done", json!({"id": 2, "note": "x"}));
    a.read_until("@alice reviews it");
    assert_eq!(a.call("review", json!({"id": 2, "approve": true, "note": "ok"})).0, "approved task 2");
    assert_eq!(reports(&mut a), "body");
    // the last one dropped: the person hears what the parts came to, and
    // the task's author what to do next
    a.call("drop", json!({"id": 3, "note": "not now"}));
    assert_eq!(
        reports(&mut a),
        "body\n@robin task 1 (windows) has all its parts finished:⏎- 2 done: ci⏎- 3 dropped: release⏎\
         @alice: If you have not told the user what is left, use post with reply_to to tell them. Call done 1 or add a part. Put new findings in separate tasks."
    );
    // a task of no larger one reports nothing
    b.call("claim", json!({"id": 4}));
    b.call("done", json!({"id": 4, "note": "x"}));
    a.call("review", json!({"id": 4, "approve": true, "note": "ok"}));
    assert_eq!(reports(&mut a).lines().count(), 2);
}

#[test]
fn a_finished_task_s_report_distinguishes_merge_states_from_the_upstream_gap() {
    let g = group();
    let root = g.paths.root.clone();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let id = ["-c", "user.name=t", "-c", "user.email=t@t"];
    git(&["init", "-q", "-b", "main"]);
    git(&[&id[..], &["commit", "-q", "--allow-empty", "-m", "base"]].concat());
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    git(&["config", "remote.origin.url", "."]);
    git(&["branch", "--set-upstream-to=origin/main", "main"]);
    std::fs::write(root.join("ci"), "ci").unwrap();
    git(&["add", "ci"]);
    git(&[&id[..], &["commit", "-q", "-m", "ci"]].concat());
    // her branch at a commit main has
    git(&["branch", "collab/alice"]);
    let mut a = Client::join(&g, "alice");
    a.call("task", json!({"title": "windows"}));
    a.call("task", json!({"title": "ci", "parent": 1}));
    a.call("task", json!({"title": "release", "parent": 1}));
    a.call("task", json!({"title": "docs", "parent": 1}));
    a.call("claim", json!({"id": 2}));
    a.call("claim", json!({"id": 3}));
    a.call("done", json!({"id": 2, "note": "x"}));
    // then one main has not
    git(&["checkout", "-q", "collab/alice"]);
    std::fs::write(root.join("release"), "release").unwrap();
    git(&["add", "release"]);
    git(&[&id[..], &["commit", "-q", "-m", "release"]].concat());
    git(&["checkout", "-q", "main"]);
    a.call("done", json!({"id": 3, "note": "x"}));
    // a different commit has a ready notice, but is not in main yet
    git(&["checkout", "-q", "collab/alice"]);
    git(&[&id[..], &["commit", "-q", "--allow-empty", "-m", "docs"]].concat());
    let ready = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-q", "main"]);
    g.hub.set_ready("alice", &ready);
    a.call("claim", json!({"id": 4}));
    a.call("done", json!({"id": 4, "note": "x"}));
    let (t, _) = a.call("query", json!({"sql": "SELECT body FROM messages WHERE body LIKE '%parts finished%'"}));
    assert_eq!(
        t,
        "body\ntask 1 (windows) has all its parts finished:⏎- 2 done, merged into the main checkout: ci⏎- 3 done, not merged yet: release⏎\
         - 4 done, merge pending: docs⏎main is 1 commit ahead of origin/main.⏎\
         @alice: If you have not told the user what is left, use post with reply_to to tell them. Call done 1 or add a part. Put new findings in separate tasks."
    );
}

/// The review of a task with parts says, part by part, what their reviews
/// said and what no review covered; the verdict stays its reviewer's.
#[test]
fn a_task_s_review_shows_what_its_parts_reviews_said() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let mut c = Client::join(&g, "carol");
    // carol holds a task, so bob, with nothing in hand, reviews
    c.call("task", json!({"title": "other"}));
    c.call("claim", json!({"id": 1}));
    a.call("read", json!({}));
    a.call("task", json!({"title": "windows"}));
    a.call("task", json!({"title": "ci", "parent": 2, "accept": ["builds on windows"]}));
    a.call("task", json!({"title": "measure", "parent": 2, "accept": ["a metric"]}));
    a.call("task", json!({"title": "installer", "parent": 2, "accept": ["an msi", "$ cargo test -q msi"]}));
    for id in 2..=4 {
        a.call("claim", json!({"id": id}));
    }
    a.call("done", json!({"id": 3, "note": "ci.yml (only x64)\n- arm64 later"}));
    // a task with no parts: its done notice is as before
    let (t, _) = b.call("query", json!({"sql": "SELECT body FROM messages WHERE kind = 'done' AND task = 3"}));
    assert!(
        t.ends_with("@alice finished task 3 (ci.yml (only x64)⏎- arm64 later); @bob reviews it: look at the change, then call review with task 3 to approve it or send it back⏎- accept: builds on windows"),
        "{t}"
    );
    b.call("read", json!({}));
    let checked = json!(["ran the windows job: passes", "read ci.yml"]);
    assert!(!b.call("review", json!({"id": 3, "approve": true, "note": "ok", "checked": checked})).1);
    a.call("read", json!({}));
    a.call("done", json!({"id": 4, "note": "1.2 ms", "no_commit": true}));
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 4, "approve": true, "note": "ok", "checked": ["the metric is on the task"]})).1);
    a.call("read", json!({}));
    a.call("drop", json!({"id": 5, "note": "not needed: the zip is enough"}));
    a.call("read", json!({}));
    assert!(a.call("done", json!({"id": 2, "note": "all parts"})).0.contains("@bob reviews it"));
    let (t, _) = b.call("read", json!({}));
    assert!(
        t.contains(
            "Parts (what their reviews say; the verdict on this task is yours):\n\
             - task 3 done: ci\n  note: ci.yml (only x64)\n    - arm64 later\n  checked: ran the windows job: passes\n  checked: read ci.yml\n\
             - task 4 done, no commit: measure\n  note: 1.2 ms\n  checked: the metric is on the task\n\
             - task 5 dropped: installer\n  note: not needed: the zip is enough\n  not reviewed: an msi\n  not reviewed: $ cargo test -q msi\n"
        ),
        "{t}"
    );
    // collab decides nothing from the parts: the task waits on bob
    let (t, _) = b.call("query", json!({"sql": "SELECT status, reviewer FROM tasks WHERE id = 2"}));
    assert!(t.contains("review | bob"), "{t}");
}

/// A part past its share is cut at a line, and parts past the whole share
/// are one line; the query each names reads the rest as it is.
#[test]
fn a_task_s_review_cuts_its_parts_at_a_line() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("task", json!({"title": "big"}));
    let long: Vec<String> = (0..30).map(|i| format!("criterion {i} {}", "x".repeat(40))).collect();
    // a title and notes past their shares, the notes over lines
    let note = format!("later{}", "\nline".repeat(80));
    a.call("task", json!({"title": format!("part 0 {}", "t".repeat(600)), "parent": 1, "accept": long}));
    a.call("claim", json!({"id": 2}));
    a.call("done", json!({"id": 2, "note": note}));
    b.call("read", json!({}));
    assert!(!b.call("review", json!({"id": 2, "approve": true, "note": "ok"})).1);
    for i in 1..12 {
        a.call("task", json!({"title": format!("part {i}"), "parent": 1, "accept": long}));
        a.call("drop", json!({"id": i + 2, "note": note}));
    }
    a.call("read", json!({}));
    a.call("claim", json!({"id": 1}));
    assert!(a.call("done", json!({"id": 1, "note": "x"})).0.contains("@bob reviews it"));
    let (t, _) = b.call("read", json!({}));
    let block = t[t.find("\nParts (").unwrap()..].trim_end_matches('\n');
    // the shares hold, the lines that name the rest counted
    assert!(block.len() <= 6 * 1024, "{}", block.len());
    let parts = &block[..block.rfind("\n- 7 more parts: ").unwrap_or_else(|| panic!("{block}"))];
    for part in parts.split("\n- task ").skip(1) {
        assert!(part.len() + "\n- task ".len() <= 1024, "{}: {part}", part.len());
    }
    assert!(block.contains(&format!("\n- task 2 done: part 0 {}…\n", "t".repeat(384 - "\n- task 2 done: part 0 ".len()))), "{block}");
    // no criterion cut half way; a note is, with its lines indented
    assert!(block.lines().filter(|l| l.starts_with("  not reviewed: ")).all(|l| l.ends_with(&"x".repeat(40))), "{block}");
    assert!(block.contains("\n  note: later\n    line\n    line\n"), "{block}");
    let done = "  … the whole note: query SELECT body FROM messages WHERE task = 2 AND kind = 'done' ORDER BY id DESC LIMIT 1\n";
    let dropped = "  … the whole note: query SELECT note FROM tasks WHERE id = 3\n";
    let rest = "  … the rest: query SELECT accept FROM tasks WHERE id = 3\n";
    for l in [done, dropped, rest] {
        assert!(block.contains(&format!("…\n{l}")) || block.contains(l), "{l}: {block}");
    }
    let more = block.lines().find(|l| l.contains(" more parts: query ")).unwrap_or_else(|| panic!("{block}"));
    // the last of the note: past the share
    let last = &"⏎line".repeat(80)[3..];
    for (sql, want) in [(done, last), (dropped, last), (rest, "criterion 29"), (more, "13 | dropped | later")] {
        let sql = sql.split_once("query ").unwrap().1.trim();
        let (t, err) = b.call("query", json!({"sql": sql}));
        assert!(!err && t.contains(want), "{sql}: {t}");
    }
}

#[test]
fn a_poll_is_voted_blind_and_closes_with_every_reason() {
    let g = group();
    g.hub.set_roster(vec!["alice".into(), "bob".into()]);
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let (t, err) = a.call("poll", json!({"question": "Sub-agents?", "options": ["yes"]}));
    assert!(err && t.contains("two options"), "{t}");
    // None of these is no second option: it comes anyway
    let (t, err) = a.call("poll", json!({"question": "Sub-agents?", "options": ["yes", "None of these"]}));
    assert!(err && t.contains("two options"), "{t}");
    let (t, err) = a.call("poll", json!({"question": "Sub-agents?", "options": ["yes", "no"]}));
    assert!(!err && t.starts_with("opened poll 1"), "{t}");
    // everyone is asked; the board keeps it in view
    let (t, _) = b.call("read", json!({}));
    // the last option is always None of these
    assert!(t.contains("@all poll 1: Sub-agents?\n1. yes\n2. no\n3. None of these\n"), "{t}");
    assert!(t.contains("poll 1 (open, 0 of 2 voted) Sub-agents?"), "{t}");
    assert!(!a.call("vote", json!({"id": 1, "option": "4", "reason": "x"})).0.starts_with("voted"));
    // which takes no vote without a why, the person's either
    let mut out = String::new();
    assert!(!g.hub.vote(1, "robin", "3", " ", &mut out).unwrap() && out.contains("needs a why"), "{out}");
    let (t, err) = a.call("vote", json!({"id": 1, "option": "No", "reason": "members already have the Agent tool"}));
    assert!(!err && t.contains("1 of 2 voters") && !t.contains("closed"), "{t}");
    let (t, err) = a.call("vote", json!({"id": 1, "option": "yes", "reason": "changed my mind"}));
    assert!(err && t.contains("already"), "{t}");
    // what alice chose stays hidden from bob until it closes
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("poll 1 (open, 1 of 2 voted)") && !t.contains("Agent tool"), "{t}");
    let (t, err) = b.call("vote", json!({"id": 1, "option": "1", "reason": "big searches"}));
    assert!(!err && t.contains("the poll is closed"), "{t}");
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("poll 1 closed: Sub-agents?\n- yes: 1\n  @bob: big searches\n- no: 1\n  @alice: members already have the Agent tool"), "{t}");
    assert!(!t.contains("poll 1 (open"), "{t}");
    assert!(b.call("vote", json!({"id": 1, "option": "1", "reason": "x"})).0.contains("closed"));
    // only its author closes a poll early
    b.call("read", json!({}));
    b.call("poll", json!({"question": "Polls?", "options": ["yes", "none of these", "no"]}));
    // one given is not doubled, and goes last
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("@all poll 2: Polls?\n1. yes\n2. no\n3. None of these\n"), "{t}");
    a.call("read", json!({}));
    let (t, err) = a.call("poll", json!({"close": 2}));
    assert!(err && t.contains("only its author"), "{t}");
    let (t, err) = b.call("poll", json!({"close": 2}));
    assert!(!err && t.contains("closed poll 2"), "{t}");
    // a member that has not voted leaves: the count follows, and the poll
    // closes once the rest have voted
    g.hub.set_roster(vec!["alice".into(), "bob".into(), "carol".into()]);
    a.call("read", json!({}));
    a.call("poll", json!({"question": "Merge now?", "options": ["yes", "no"]}));
    assert!(a.call("vote", json!({"id": 3, "option": "yes", "reason": "tests pass"})).0.contains("1 of 3"));
    b.call("read", json!({}));
    assert!(b.call("vote", json!({"id": 3, "option": "yes", "reason": "reviewed"})).0.contains("2 of 3"));
    g.hub.set_roster(vec!["alice".into(), "bob".into()]);
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("poll 3 closed: Merge now?\n- yes: 2"), "{t}");
    // with a person collab runs the members for, a poll waits on their
    // vote too
    g.hub.set_person("robin");
    a.call("poll", json!({"question": "Ship?", "options": ["yes", "no"]}));
    assert!(a.call("vote", json!({"id": 4, "option": "yes", "reason": "ready"})).0.contains("1 of 3"));
    b.call("read", json!({}));
    assert!(b.call("vote", json!({"id": 4, "option": "no", "reason": "one more test"})).0.contains("2 of 3"));
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("poll 4 (open, 2 of 3 voted)"), "{t}");
    let mut out = String::new();
    assert!(g.hub.vote(4, "robin", "1", "", &mut out).unwrap() && out.contains("the poll is closed"), "{out}");
}

#[test]
fn a_member_leaving_during_shutdown_does_not_close_a_poll() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (hub, mut server) = server::start(&paths).unwrap();
    let g = Group { _server: None, _dir: dir, paths, hub };
    // No roster: without the shutdown gate, dropping Bob closes a poll
    // that only Alice has voted on.
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    let (opened, error) = a.call("poll", json!({"question": "Keep this open?", "options": ["yes", "no"]}));
    assert!(!error && opened.starts_with("opened poll 1"), "{opened}");
    let (voted, error) = a.call("vote", json!({"id": 1, "option": "yes", "reason": "wait for Bob"}));
    assert!(!error && voted.contains("1 of 2 voters"), "{voted}");

    server.stop().unwrap();
    server.close().unwrap();
    // The server closes both idle transports and waits for both leave paths.
    assert!(b.r.read_line(&mut String::new()).is_ok_and(|bytes| bytes == 0) || cfg!(windows));
    assert!(g.hub.members().is_empty());
    let db = server::open(&g.paths).unwrap();
    let session = collab::store::Session::new(db.clone()).unwrap();
    assert!(session.poll(1).unwrap().unwrap().open);
    db.close().unwrap();
}

const LONG_SAY: usize = 100 << 10;

/// The say a process collab started sends, as a member's shell would, to
/// the socket in COLLAB_TEST_SAY; its answer on stdout. Without it, nothing.
#[test]
fn say_from_a_child() {
    let Some(sock) = std::env::var_os("COLLAB_TEST_SAY") else { return };
    let mut s = ipc::connect(Path::new(&sock)).unwrap();
    // More than the server reads at once: a close before the rest is read loses the answer.
    s.write_all(format!("collab-cli robin say {LONG_SAY}\n{}", "x".repeat(LONG_SAY)).as_bytes()).unwrap();
    let mut out = String::new();
    std::io::Read::read_to_string(&mut s, &mut out).unwrap();
    print!("ANSWER {out}");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_process_collab_started_cannot_say_as_the_person() {
    let g = group();
    g.hub.set_person("robin");
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["group::say_from_a_child", "--exact", "--nocapture", "--test-threads=1"])
        .env("COLLAB_TEST_SAY", &g.paths.sock)
        .env_remove("COLLAB_MEMBER")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&child.stdout);
    assert!(out.contains(&format!("ANSWER error: {}", server::MEMBER_SAY)), "{out}");
    // the person's own say, from a process collab did not start
    assert_eq!(shim::ask(&g.paths, "robin", "say", "", "hi").unwrap(), "#1");
    let said = shim::ask(&g.paths, "robin", "read", "", "").unwrap();
    assert_eq!(said, "#1 robin [say] hi\n", "the member's say was not posted");
}

#[test]
fn a_long_say_under_a_bad_name_gets_the_reason() {
    let g = group();
    let error = shim::ask(&g.paths, "Bad!", "say", "", &"x".repeat(LONG_SAY)).unwrap_err();
    assert!(error.to_string().contains("\"Bad!\" is not a name"), "{error}");
}

#[test]
fn the_person_works_with_the_group_from_the_shell() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    g.hub.set_person("robin");
    // the shell's name counts only when collab does not run the members
    assert_eq!(shim::ask(&g.paths, "other", "say", "", "@alice the build\nis green\n").unwrap(), "#2");
    a.read_until("#2 robin [say] @alice the build\nis green\n");
    a.call("task", json!({"title": "Fix the parser"}));
    assert_eq!(shim::ask(&g.paths, "robin", "read", "1", "").unwrap(), "#3 collab [task] @alice added task 1: Fix the parser\n");
    assert!(shim::ask(&g.paths, "robin", "read", "", "").unwrap().starts_with("#1 collab [join] @alice joined\n#2 robin [say]"));
    assert!(shim::ask(&g.paths, "robin", "tasks", "", "").unwrap().contains("task 1 (open) Fix the parser"));
    // `collab doctor`'s rows: a name and a count a line, nothing else
    let tables = shim::ask(&g.paths, "doctor", "tables", "", "").unwrap();
    assert!(tables.lines().any(|l| l == "messages 3") && tables.lines().any(|l| l == "tasks 1"), "{tables}");
    assert!(tables.lines().all(|l| l.split(' ').count() == 2 && l.rsplit_once(' ').unwrap().1.parse::<i64>().is_ok()), "{tables}");
    // the person is never a member: no join, not online
    g.hub.set_unread(&[2]);
    let s = shim::ask(&g.paths, "robin", "status", "", "").unwrap();
    assert!(s.contains("\nOnline: alice\n\nUnread for robin: 1\n#2 robin [say] @alice the build\nis green\n\nTasks:\ntask 1 (open) Fix the parser"), "{s}");
    for (cmd, arg, body, why) in [("say", "", " \n", "nothing to say"), ("read", "0", "", "\"0\" is not a count"), ("hug", "", "", "no command \"hug\"")] {
        let e = shim::ask(&g.paths, "robin", cmd, arg, body).unwrap_err();
        assert_eq!(e.to_string(), why);
    }
    // a say is read to its length, its writing not ended, as a named pipe
    // cannot end it; an older collab's, with no length, to its end
    let mut s = ipc::connect(&g.paths.sock).unwrap();
    ipc::read_timeout(&s, Some(Duration::from_secs(5))).unwrap();
    s.write_all(b"collab-cli robin say 8\nhi\nthere").unwrap();
    let mut out = String::new();
    std::io::Read::read_to_string(&mut s, &mut out).unwrap();
    assert_eq!(out, "#4");
    a.read_until("#4 robin [say] hi\nthere\n");
    // a named pipe has no half close to end it with
    #[cfg(unix)]
    {
        let mut s = ipc::connect(&g.paths.sock).unwrap();
        s.write_all(b"collab-cli robin say \nold").unwrap();
        ipc::shutdown_write(&s).unwrap();
        out.clear();
        std::io::Read::read_to_string(&mut s, &mut out).unwrap();
        assert_eq!(out, "#5");
    }
}

#[test]
fn shell_commands_find_the_group_that_owns_a_managed_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let repo = dir.path().join("repo");
    let project = repo.join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    // Nextest runs this test in its own process.
    unsafe { std::env::set_var("COLLAB_HOME", &home) };
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "base", "--allow-empty"]);
    let unmanaged = dir.path().join("unmanaged");
    git(&["worktree", "add", "--detach", unmanaged.to_str().unwrap(), "HEAD"]);

    let outer = Paths::for_dir(&repo).unwrap();
    let (outer_hub, outer_server) = server::start(&outer).unwrap();
    outer_hub.add_task("Outer board", "robin", None, &[], 0, &mut String::new()).unwrap();
    let inner = Paths::for_dir(&project).unwrap();
    let (hub, server) = server::start(&inner).unwrap();
    hub.add_task("Inner board", "robin", None, &[], 0, &mut String::new()).unwrap();
    let tree = collab::runtime::worktree::workdir(&inner, "alice");
    assert_eq!(tree, inner.data.join("worktrees/alice"));
    let nested = tree.join("src");
    std::fs::create_dir(&nested).unwrap();

    let cli = |cwd: &Path, args: &[&str], member: bool| {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_collab"));
        cmd.env("HOME", dir.path());
        cmd.current_dir(cwd).args(args).env("USER", "robin").env("PATH", dir.path().join("no-programs")).env_remove("COLLAB_MEMBER");
        if member {
            cmd.env("COLLAB_MEMBER", "alice");
        }
        cmd.output().unwrap()
    };
    for (cwd, title) in
        [(&repo, "Outer board"), (&project, "Inner board"), (&project.join("src"), "Inner board"), (&tree, "Inner board"), (&nested, "Inner board")]
    {
        for args in [&["tasks"][..], &["read", "-n", "1"]] {
            let out = cli(cwd, args, false);
            assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains(title), "{cwd:?} {args:?}: {out:?}");
        }
    }
    let out = cli(&nested, &["status"], false);
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("Inner board"), "{out:?}");
    let out = cli(&nested, &["web", "serve"], false);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains(&format!("already running for {}", inner.root.display())), "{out:?}");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        // This CLI is a child of the process that serves the group.
        let out = cli(&tree, &["say", "Not the person"], false);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains(&format!("the group of {}", inner.root.display())) && error.contains("a member cannot say as the person"), "{out:?}");
    }
    let out = cli(&tree, &["say", "Not the person"], true);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("a member cannot say as the person"), "{out:?}");
    for cwd in [&unmanaged, dir.path()] {
        let out = cli(cwd, &["tasks"], false);
        let root = Paths::for_dir(cwd).unwrap().root;
        assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains(&format!("not running for {}", root.display())), "{out:?}");
    }
    // A recorded project root from a different group must not route to it.
    std::fs::write(inner.data.join("root"), format!("{}\n", outer.root.display())).unwrap();
    let out = cli(&tree, &["tasks"], false);
    assert!(!out.status.success(), "{out:?}");
    server.close().unwrap();
    outer_server.close().unwrap();
}

#[test]
fn a_wake_carries_the_read_and_marks_it_read() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    let mut b = Client::join(&g, "bob");
    a.call("read", json!({}));
    b.call("post", json!({"kind": "question", "body": "@alice which parser?"}));
    // what alice's read would give, given in her wake instead
    let r = written_read(&g, "alice").unwrap();
    assert!(r.starts_with("Online: alice, bob\n\nNew messages:\n#3 bob [question] @alice which parser?\n\nTasks:\n"), "{r}");
    // so her read has nothing new, and her post is not held back as behind
    assert!(a.call("read", json!({})).0.contains("New messages:\n(none)"));
    b.call("post", json!({"kind": "answer", "body": "the old one"}));
    assert!(written_read(&g, "alice").unwrap().contains("#4 bob [answer] the old one"));
    assert_eq!(a.call("post", json!({"kind": "answer", "body": "ok"})).0, "posted #5");
    // a member not connected reads for itself
    assert!(server::read_for(&g.hub, "carol", false).is_none());
}

/// A wake's read for member `name`, as its program wrote it.
fn written_read(g: &Group, name: &str) -> Option<String> {
    let (read, mark) = server::read_for(&g.hub, name, false)?;
    mark.written(true);
    Some(read)
}

#[test]
fn the_board_is_read_whole_only_when_it_changed() {
    let g = group();
    let mut a = Client::join(&g, "alice");
    a.call("task", json!({"title": "Fix the parser"}));
    assert!(a.call("read", json!({})).0.ends_with("Tasks:\ntask 1 (open) Fix the parser\n"));
    // as she last read it: one line
    assert!(a.call("read", json!({})).0.ends_with("Tasks:\n(unchanged since your last read)\n"));
    a.call("claim", json!({"id": 1}));
    assert!(a.call("read", json!({})).0.ends_with("Tasks:\ntask 1 (@alice) Fix the parser\n"));
    // a wake's read counts as hers
    assert!(written_read(&g, "alice").unwrap().ends_with("(unchanged since your last read)\n"));
    // her context compacted: whole again
    g.hub.forget_board("alice");
    assert!(written_read(&g, "alice").unwrap().ends_with("Tasks:\ntask 1 (@alice) Fix the parser\n"));
    // a new connection: whole again
    drop(a);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut a = loop {
        if g.hub.online_slot("alice").is_none() {
            break Client::join(&g, "alice");
        }
        assert!(Instant::now() < deadline, "alice never left");
        thread::sleep(Duration::from_millis(10));
    };
    assert!(a.call("read", json!({})).0.contains("Tasks:\ntask 1 (open) Fix the parser"));
}

#[test]
fn status_without_collab_reads_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let s = server::status_offline(&paths).unwrap();
    assert!(s.ends_with("; no group has run there yet\n"), "{s}");
    paths.make_data().unwrap();
    paths.keep_members(&["ann".into(), "bob".into()]).unwrap();
    {
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        collab::store::init_schema(&db).unwrap();
        let hub = Hub::new(collab::store::Session::new(db.clone()).unwrap()).unwrap();
        hub.add_task("Fix the parser", "robin", None, &[], i64::MAX, &mut String::new()).unwrap();
        // its file lock goes now, not whenever the engine's last owner drops
        db.close().unwrap();
    }
    // a process another test spawns holds a copy of the lock's file until it
    // execs, so the lock can outlive close briefly; on a busy machine (the
    // check's) for a while: a few tries
    let end = Instant::now() + Duration::from_secs(5);
    let s = loop {
        match server::status_offline(&paths) {
            Err(e) if e.to_string().contains("locked") && Instant::now() < end => thread::sleep(Duration::from_millis(50)),
            r => break r.unwrap(),
        }
    };
    assert!(s.contains("\nMembers when it last ran: ann,bob\n\nTasks:\ntask 1 (open) Fix the parser"), "{s}");
}

/// A group served by collab's own binary (`collab serve`) over a git
/// repository, so a restart is a real one: the process killed mid-work and
/// a new one started on the same data.
struct Served {
    _home: tempfile::TempDir,
    _repo: tempfile::TempDir,
    root: PathBuf,
    data: PathBuf,
    sock: PathBuf,
    child: Option<std::process::Child>,
}

impl Served {
    /// A repository with a base commit on main and alice's branch there.
    fn new() -> Served {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let root = collab::platform::paths::canonical(repo.path()).unwrap();
        let mut s = Served { _home: home, _repo: repo, root, data: PathBuf::new(), sock: PathBuf::new(), child: None };
        s.git(&["init", "-q", "-b", "main"]);
        s.commit("base");
        s.git(&["branch", "collab/alice"]);
        s.start();
        s
    }

    fn git(&self, args: &[&str]) -> String {
        let o = std::process::Command::new("git").arg("-C").arg(&self.root).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    }

    /// An empty commit on the branch checked out.
    fn commit(&self, msg: &str) {
        self.git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", msg]);
    }

    /// Starts collab: once it says where it serves, members can join.
    fn start(&mut self) {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_collab"))
            .env("HOME", self._home.path())
            .env("COLLAB_HOME", self._home.path())
            .arg("serve")
            .arg(&self.root)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut err = BufReader::new(child.stderr.take().unwrap());
        let mut said = String::new();
        err.read_line(&mut said).unwrap();
        let sock = said.trim_end().rsplit_once(" on ").map(|(_, s)| PathBuf::from(s)).unwrap_or_else(|| panic!("{said}"));
        // with COLLAB_HOME the socket is in the data
        self.data = sock.parent().unwrap().to_owned();
        self.sock = sock;
        // what it logs later goes somewhere
        thread::spawn(move || std::io::copy(&mut err, &mut std::io::sink()));
        self.child = Some(child);
    }

    /// Kills collab where it is, as a crash or a restart's exec would cut
    /// it, and waits until its database is free.
    fn kill(&mut self) {
        let mut child = self.child.take().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    fn join(&self, name: &str) -> Client {
        Client::hello(&self.sock, name, "")
    }

    /// The group's database while collab is down, to do what only time
    /// would do here (a task's due time passing).
    fn hub(&self) -> Hub {
        let dsn = format!("file://{}", self.data.join("db").display());
        let end = Instant::now() + Duration::from_secs(10);
        let db = loop {
            match stoolap::Database::open(&dsn) {
                Err(_) if Instant::now() < end => thread::sleep(Duration::from_millis(50)),
                r => break r.unwrap(),
            }
        };
        Hub::new(collab::store::Session::new(db).unwrap()).unwrap()
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[test]
fn the_person_says_to_collab_serve_from_a_shell_it_did_not_start() {
    let s = Served::new();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    assert!(s._home.path().join(".collab/group-processes").join(s.child.as_ref().unwrap().id().to_string()).is_file());
    let mut sock = ipc::connect(&s.sock).unwrap();
    ipc::read_timeout(&sock, Some(Duration::from_secs(5))).unwrap();
    sock.write_all(b"collab-cli robin say 2\nhi").unwrap();
    let mut out = String::new();
    std::io::Read::read_to_string(&mut sock, &mut out).unwrap();
    assert_eq!(out, "#1");
}

#[test]
fn a_check_a_restart_kills_runs_again_at_the_next_start() {
    let mut s = Served::new();
    // the first run hangs, its pid in the mark; the next passes
    let mark = s.data.join("ran-once");
    std::fs::write(s.data.join("check"), format!("[ -e '{0}' ] || {{ echo $$ > '{0}'; exec sleep 600; }}\n", mark.display())).unwrap();
    let mut a = s.join("alice");
    let mut b = s.join("bob");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    a.call("done", json!({"id": 1, "note": "x"}));
    let end = Instant::now() + Duration::from_secs(30);
    let pid = loop {
        assert!(Instant::now() < end, "the check never started");
        match std::fs::read_to_string(&mark) {
            Ok(p) if p.ends_with('\n') => break p.trim().to_owned(),
            _ => thread::sleep(Duration::from_millis(20)),
        }
    };
    b.call("read", json!({}));
    s.kill();
    // the killed collab's check outlives it: no sleep left after the test;
    // through the check's shell, as Windows has no kill on PATH, and its
    // pid is Git bash's
    collab::platform::command_shell::command(&format!("kill {pid}")).status().unwrap();
    // A new config must not replace the delivered check after restart.
    std::fs::write(s.data.join("check"), "false").unwrap();
    s.start();
    // bob, back, is woken by its pass and reviews it; alice's claim stays
    let mut b = s.join("bob");
    let t = waited(&mut b, "✓ task 1 at ");
    assert!(t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("query", json!({"sql": "SELECT status, owner, reviewer FROM tasks WHERE id = 1"}));
    assert!(t.contains("review | alice | bob"), "{t}");
    let (_, err) = b.call("review", json!({"id": 1, "approve": true, "note": "ok"}));
    assert!(!err);
}

#[test]
fn an_approval_merged_before_a_restart_is_neither_merged_nor_checked_again() {
    let mut s = Served::new();
    std::fs::write(s.data.join("check"), "true\n").unwrap();
    s.git(&["checkout", "-q", "collab/alice"]);
    s.commit("parser");
    s.git(&["checkout", "-q", "main"]);
    let tip = s.git(&["rev-parse", "collab/alice"]);
    let mut a = s.join("alice");
    let mut b = s.join("bob");
    a.call("task", json!({"title": "parser"}));
    a.call("claim", json!({"id": 1}));
    a.call("done", json!({"id": 1, "note": "x"}));
    waited(&mut b, "check passed");
    // it fast-forwards main: the approval merges it at once
    b.call("review", json!({"id": 1, "approve": true, "note": "ok"}));
    waited(&mut a, "merged collab/alice into main");
    assert_eq!(s.git(&["rev-parse", "main"]), tip);
    b.call("read", json!({}));
    // a read is stored after its reply is written: the next call on the
    // connection comes after that
    b.call("query", json!({"sql": "SELECT 1"}));
    s.kill();
    s.start();
    let mut b = s.join("bob");
    // no check runs again, and nothing merges twice
    let (t, _) = b.call("wait", json!({"timeout_seconds": 3}));
    assert!(!t.contains("✓ task 1 at ") && !t.contains("merged"), "{t}");
    let (t, _) = b.call("query", json!({"sql": "SELECT status FROM tasks WHERE id = 1"}));
    assert!(t.contains("done"), "{t}");
    let (t, _) = b.call("query", json!({"sql": "SELECT COUNT(*) FROM messages WHERE kind = 'merge'"}));
    assert!(t.lines().last() == Some("1"), "{t}");
    assert_eq!(s.git(&["rev-parse", "main"]), tip);
}

#[test]
fn a_scheduled_task_due_while_collab_was_down_comes_on_at_the_restart() {
    let mut s = Served::new();
    let mut b = s.join("bob");
    b.call("read", json!({}));
    s.kill();
    // its time passed while collab was down
    {
        let hub = s.hub();
        let due = chrono::Local::now().timestamp() - 60;
        hub.add_task_due("nightly bench", "alice", None, &[], i64::MAX, Some((due, Some("bob"))), None, &mut String::new()).unwrap().unwrap();
        hub.add_task_due("docs", "alice", None, &[], i64::MAX, Some((due, None)), None, &mut String::new()).unwrap().unwrap();
    }
    s.start();
    let mut b = s.join("bob");
    // held for bob: his, and he is told; the other open for anyone
    waited(&mut b, "nightly bench");
    let (t, _) = b.call("query", json!({"sql": "SELECT id, status, owner FROM tasks ORDER BY id"}));
    assert!(t.contains("1 | claimed | bob") && t.contains("2 | open | NULL"), "{t}");
}
