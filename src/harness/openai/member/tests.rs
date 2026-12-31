use super::*;

mod effort;
mod fast_mode;
mod mcp_compact;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::harness::native::prompt::{JSON_BYTES_PER_TOKEN, PROJECT_DOC_MAX, brief, project_doc, with_users};
use crate::harness::native::thread::Handle as OpenAi;
use crate::harness::{Harness, Turn};

#[test]
fn the_brief_names_the_edit_and_plan_tools() {
    use crate::runtime::mcp::tests::{check_managed_workflow, check_workflow};
    check_workflow(
        |name| brief(name, false).replace(crate::runtime::mcp::PERSONAL_COMMAND, ""),
        "fb22ff269375b3683a274fdf108a4d4ea21a93b4e4e9d630bb1e95e920a1f21a",
    );
    let b = check_managed_workflow(|name| brief(name, false), "1de65fecac9c78ab0e17c5596b50c87cd416c7fdbf0ab2da2c6824f4d835fdee");
    assert!(b.contains("Change files with apply_patch,") && b.contains("call `plan_mode`"));
    const OLD: &str = "Start a CI watch or a long test run with run_in_background, as a plain command. Do not send its output \
to /dev/null or a pipe: collab shows the user its progress from that output. Then end your turn: collab wakes you when it ends. ";
    const WATCHED: &str = "Watch a CI run with `gh run watch ID --exit-status -i 30`. Watch a pull request's checks with \
`gh pr checks N --watch -i 30`. Start it with run_in_background. collab shows the user the progress of `gh`, `cargo` and `go` \
runs that you start by name, also when you filter their output. Start any other long run with run_in_background as a plain \
command, with no pipe or redirect. Then end your turn: collab wakes you when it ends. ";
    assert!(b.contains(OLD));
    assert_eq!(brief("ann", true), b.replace(OLD, WATCHED));
    assert!(b.contains("several coding agents") && !b.contains("Codex"));
    assert!(b.contains("end your turn: collab sends you"));
}

/// The watch is told where the member has one, not on Windows.
#[test]
fn the_instructions_follow_the_watch_of_the_member_s_runs() {
    let root = tempfile::tempdir().unwrap();
    let paths = crate::platform::paths::Paths::new(root.path().to_owned(), root.path().join("sock"));
    std::fs::create_dir_all(paths.data.join("env")).unwrap();
    let told = |watched| instructions("ann", &paths.data, "place", root.path(), root.path(), false, true).contains(&brief("ann", watched));
    assert!(told(false) && !told(true), "no folder");
    crate::runtime::runs::install(&paths, Path::new("/fake/collab")).unwrap();
    assert!(told(crate::runtime::runs::WATCHED) && !told(!crate::runtime::runs::WATCHED));
    std::fs::write(paths.data.join("env/ann"), "COLLAB_RUN_WATCH=0\n").unwrap();
    assert!(told(false) && !told(true));
}

#[test]
fn a_session_saved_before_brief_changes_keeps_its_request_prefix() {
    use super::super::turn::tests::{answer, server_on};
    const SESSION: &str = "before-personal-commands";
    const PRIOR: &str = r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"Check the tests."}]}"#;
    let fresh = brief("ann", false);
    let legacy = fresh.replace(crate::runtime::mcp::PERSONAL_COMMAND, "").replace(crate::runtime::mcp::QUERY_RULE, crate::runtime::mcp::LEGACY_QUERY_RULE);
    let specs = tools(true, false);
    let request = |available: &str| {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db.clone()).unwrap();
        store.prompt_set(SESSION, &legacy, Some(specs.get())).unwrap();
        let items = [RawValue::from_string(PRIOR.into()).unwrap()];
        store.items_add(SESSION, &items).unwrap();
        let (instructions, kept, _) = prompt(&store, SESSION, &items, || (available.into(), specs.clone())).unwrap();
        assert_eq!(instructions, legacy);
        assert_eq!(kept.get(), specs.get());
        let (url, got) = server_on(vec![Some(answer("on it"))], true);
        let (mut member, events, _dir, go) = member_on_session(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), SESSION);
        drop(go);
        member.send("Do the next step.", &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
        got.lock().unwrap()[0]["_raw"].as_str().unwrap().to_owned()
    };
    let before = request(&legacy);
    let after = request(&fresh);
    assert_eq!(before, after, "the first request after resume changed");
    // Count the saved instructions and history as the eligible prefix. The
    // fake server proves byte reuse, not a provider's cache hit or token count.
    let body: std::collections::HashMap<String, &RawValue> = serde_json::from_str(&after).unwrap();
    assert_eq!(body["prompt_cache_key"].get(), format!("\"{SESSION}\""));
    assert_eq!(body["tools"].get(), specs.get());
    let input: Vec<&RawValue> = serde_json::from_str(body["input"].get()).unwrap();
    assert_eq!(input.len(), 3);
    assert_eq!(input[1].get(), PRIOR);
    let eligible = input[0].get().len() + input[1].get().len();
    let total: usize = input.iter().map(|item| item.get().len()).sum();
    eprintln!("Before and after: {eligible}/{total} input item bytes ({:.2}%) can reuse the prefix", 100.0 * eligible as f64 / total as f64);
}

/// The first request of a new member, as collab sends it: its bytes stay
/// those kept in `first_request.json`. A change to code another harness
/// shares with OpenAI may not change them. `COLLAB_GOLDEN=write` writes
/// the file again, for a change meant to change the request.
#[test]
fn a_new_member_s_first_request_is_the_kept_one() {
    use super::super::turn::tests::{answer, server_on};
    const KEPT: &str = "src/harness/openai/member/first_request.json";
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (url, got) = server_on(vec![Some(answer("done"))], true);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
    drop(go);
    n.send("hi", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    let body = got.lock().unwrap()[0]["_raw"].as_str().unwrap().to_owned();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(KEPT);
    if std::env::var_os("COLLAB_GOLDEN").is_some_and(|v| v == "write") {
        std::fs::write(&path, &body).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap();
    assert_eq!(body, expected.strip_suffix('\n').unwrap_or(&expected), "the first request changed");
}

#[test]
fn the_user_s_own_instructions_reach_an_openai_member() {
    let with = with_users("brief", "place", Some("No Co-Author lines.\n"));
    assert!(with.starts_with("brief\n\nplace\n\n") && with.ends_with("CLAUDE.md):\n\nNo Co-Author lines."), "{with}");
    // none written, or an empty file: as it was
    assert_eq!(with_users("brief", "place", None), "brief\n\nplace");
    assert_eq!(with_users("brief", "place", Some(" \n")), "brief\n\nplace");
}

/// An OpenAI member's thread on a fake login that never calls out: its
/// events, and the member.
/// The thread takes no command until `go` is sent or dropped, so a test
/// can queue sends and /stop before it.
fn member() -> (OpenAi, Receiver<(usize, AgentEvent)>, tempfile::TempDir, Sender<()>) {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    member_at("http://127.0.0.1:1/v1/responses", None, db)
}

/// member() on the service at `url`, on `model`, kept in `db`.
fn member_at(url: &str, model: Option<&str>, db: stoolap::Database) -> (OpenAi, Receiver<(usize, AgentEvent)>, tempfile::TempDir, Sender<()>) {
    member_on(url, model, db, Box::new(auth::Token("sk-test".into())))
}

/// member_at() on `login`.
fn member_on(
    url: &str,
    model: Option<&str>,
    db: stoolap::Database,
    login: Box<dyn Login>,
) -> (OpenAi, Receiver<(usize, AgentEvent)>, tempfile::TempDir, Sender<()>) {
    member_on_session(url, model, db, login, "s1")
}

fn member_on_session(
    url: &str,
    model: Option<&str>,
    db: stoolap::Database,
    login: Box<dyn Login>,
    session: &str,
) -> (OpenAi, Receiver<(usize, AgentEvent)>, tempfile::TempDir, Sender<()>) {
    let dir = tempfile::tempdir().unwrap();
    let (tx, events) = mpsc::channel();
    // its jobs, as start() makes them: a connection of their own
    let jobs = native::jobs::Jobs::new(0, tx.clone(), Session::new(db.clone()).unwrap(), session, Some(dir.path().to_path_buf()));
    let (own, items) = own_of(url, model, db, login, session, dir.path(), &tx);
    let (handle, go) = spawn_member(own, items, jobs, tx);
    (handle, events, dir, go)
}

fn spawn_member(own: Own, items: Vec<Box<RawValue>>, jobs: native::jobs::Jobs, tx: Sender<(usize, AgentEvent)>) -> (OpenAi, Sender<()>) {
    let _ = own.live.jobs.set(jobs);
    let live = own.live.clone();
    let (cmds, rx) = mpsc::channel();
    let (answers, answered) = mpsc::channel();
    let (stop, hint) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let cut = Arc::new(AtomicU64::new(0));
    let (flag, hint_, cut_) = (stop.clone(), hint.clone(), cut.clone());
    let (go, held) = mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let _ = held.recv();
        run(own, items, &rx, &answered, &flag, &hint_, &cut_, &mut |e| {
            let _ = tx.send((0, e));
        });
        let _ = tx.send((0, AgentEvent::Exited));
    });
    (OpenAi::new(cmds, answers, stop, hint, cut, live, thread), go)
}

/// What member "ann"'s thread works with in `dir`, on `session` of
/// `db`, and its kept items, as start() makes them.
fn own_of(
    url: &str,
    model: Option<&str>,
    db: stoolap::Database,
    login: Box<dyn Login>,
    session: &str,
    dir: &Path,
    tx: &Sender<(usize, AgentEvent)>,
) -> (Own, Vec<Box<RawValue>>) {
    let store = Session::new(db).unwrap();
    let mut items = Vec::new();
    store.items_of(session, &mut items).unwrap();
    let (instructions, specs) = store.prompt_of(session).unwrap().map_or_else(|| (BASE.into(), tools(true, false)), |(text, specs)| (text, kept_tools(specs)));
    // as start() has it
    let estimate = estimated_context(&instructions, &specs, &items);
    let own = Own {
        name: "ann".into(),
        dir: dir.into(),
        // apart from its dir, where a write runs
        data: dir.join("data"),
        url: url.into(),
        session: session.into(),
        history_route: store.request_route(session).unwrap().unwrap_or_default(),
        instructions,
        specs,
        no_images: None,
        rejected_images: super::super::turn::RejectedImages::default(),
        efforts: super::super::turn::Efforts::load(&store, session).unwrap(),
        mcp: None,
        mcp_due: false,
        web_ok: false,
        place: String::new(),
        root: dir.into(),
        model: model.map(str::to_owned),
        effort: None,
        speed: None,
        mode: "auto".into(),
        live: Arc::new(Live::default()),
        login: SignIn { ix: 0, events: tx.clone(), reply: Reply::NotAsked, starting: false, login: Ok(login), managed: None },
        store,
        context: 0,
        estimate,
        auto: true,
        unkept: false,
        collab: Collab(None),
    };
    (own, items)
}

/// In the child process it starts, true; else runs `test` there alone and
/// false. A closed engine's file lock lives on in a child another test
/// thread forks until it execs, so a test that closes its file database
/// and opens it on a new engine runs where no other test forks.
fn alone(test: &str) -> bool {
    const CHILD: &str = "COLLAB_TEST_ALONE";
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("harness::openai::member::tests::{test}")])
        .env(CHILD, "1")
        .status()
        .unwrap();
    assert!(status.success(), "{test} failed in its own process");
    false
}

#[test]
fn a_credential_transition_retries_after_reopen_and_after_rewind() {
    if !alone("a_credential_transition_retries_after_reopen_and_after_rewind") {
        return;
    }
    use super::super::turn::tests::{answer, calls, output, server};
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    let open = || {
        let db = stoolap::Database::open(&dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        db
    };
    let refused = r#"{"error":{"code":"invalid_encrypted_content"}}"#;
    let refusal = format!("HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{refused}", refused.len());
    let sealed = r#"data: {"type":"response.output_item.done","item":{"type":"reasoning","encrypted_content":"sealed"}}"#;
    let first = format!("{sealed}\n\n{}", answer("old reply"));
    let summary = answer("uncommitted summary");
    let (partial, completed) = summary.rsplit_once("data: ").unwrap();
    assert!(partial.contains("response.output_item.done") && completed.contains("response.completed"));
    let (url, got) = server(vec![
        Some(calls("call-1", "shell", serde_json::json!({"command":"touch marker"}))),
        Some(first),
        Some(refusal.clone()),
        Some(partial.to_owned()),
        Some(refusal.clone()),
        Some(answer("kept summary")),
        Some(answer("resumed")),
        Some(refusal),
        Some(answer("rewind summary")),
        Some(answer("rewound")),
    ]);

    let at = {
        let db = open();
        let store = Session::new(db.clone()).unwrap();
        store.save_session("ann", "s1", Some("origin")).unwrap();
        store.prompt_set("s1", BASE, Some(tools(true, false).get())).unwrap();
        store.post(1, "robin", "say", "old rule", &crate::store::About::default()).unwrap();
        store.toggle_kept(1).unwrap();
        let login = Box::new(super::super::api_key::ApiKey::parse("sk-test".into()).unwrap());
        let (mut n, events, work, go) = member_on(&url, Some("openai/gpt-test"), db, login);
        drop(go);
        n.send("do it once", &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
        assert!(work.path().join("marker").is_file());
        n.kill();
        n.wait();
        assert_eq!(store.request_route("s1").unwrap(), Some(auth::Route::Api));
        let mut items = Vec::new();
        store.items_of("s1", &mut items).unwrap();
        reply_id(&items).unwrap()
    };
    let ask = |db, session: &str, text: &str, ok| {
        let login = Box::new(auth::Token("test-plan".into()));
        let (mut n, events, work, go) = member_on_session(&url, Some("openai/gpt-test"), db, login, session);
        drop(go);
        n.send(text, &NO_MODEL).unwrap();
        let (events, _) = turn_and_next(&events, Duration::ZERO);
        let last = events.last().unwrap();
        if ok {
            assert_eq!(last, "end: false ");
        } else {
            assert!(last.contains("connection closed before the response completed"), "{last}");
        }
        n.kill();
        n.wait();
        assert!(!work.path().join("marker").exists(), "the saved tool must not run again");
    };
    ask(open(), "s1", "change credential", false);
    {
        let store = Session::new(open()).unwrap();
        assert_eq!(store.saved_session("ann").unwrap().unwrap().0, "s1");
        assert_eq!(store.request_route("s1").unwrap(), Some(auth::Route::Api));
        store.toggle_kept(1).unwrap();
        store.post(906, "robin", "say", "Use apply_patch for edits.", &crate::store::About::default()).unwrap();
        store.toggle_kept(906).unwrap();
    }
    ask(open(), "s1", "try again", true);
    let (resumed, forked) = {
        let store = Session::new(open()).unwrap();
        let (resumed, origin) = store.saved_session("ann").unwrap().unwrap();
        assert_ne!(resumed, "s1");
        assert_eq!(origin.as_deref(), Some("origin"));
        assert_eq!(store.request_route(&resumed).unwrap(), Some(auth::Route::Plan));
        let (forked, _, gone) = fork(&store, "s1", &at, || "rewind".into()).unwrap();
        assert!(gone.is_none());
        store.save_session("ann", &forked, Some("origin")).unwrap();
        (resumed, forked)
    };
    ask(open(), &forked, "back to the old reply", true);
    let store = Session::new(open()).unwrap();
    let rewound = store.saved_session("ann").unwrap().unwrap().0;
    assert_ne!(rewound, forked);
    assert_eq!(store.request_route(&rewound).unwrap(), Some(auth::Route::Plan));
    let only_standing = |body: &Value| texts(body).into_iter().filter(|text| text.starts_with(crate::runtime::server::STANDING)).collect::<Vec<_>>();
    let current = format!("{}#906 robin [say] Use apply_patch for edits.\n\n", crate::runtime::server::STANDING);
    let old = format!("{}#1 robin [say] old rule\n\n", crate::runtime::server::STANDING);
    for (session, expected) in [("s1", &old), (resumed.as_str(), &current), (rewound.as_str(), &current)] {
        let mut items = Vec::new();
        store.items_of(session, &mut items).unwrap();
        assert_eq!(only_standing(&serde_json::json!({"input": items})), [expected.as_str()], "{session}");
    }
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 10);
    for (reject, summarize, old) in [(2, 3, "s1"), (4, 5, "s1"), (7, 8, forked.as_str())] {
        assert_eq!(got[reject]["prompt_cache_key"], old);
        assert_eq!(got[summarize]["prompt_cache_key"], old);
        assert!(got[reject]["input"].as_array().unwrap().iter().any(|item| item["encrypted_content"] == "sealed"));
        assert!(got[summarize]["input"].as_array().unwrap().iter().all(|item| item.get("encrypted_content").is_none()));
        assert_eq!(output(&got[summarize], "call-1"), output(&got[1], "call-1"));
    }
    assert_eq!(got[6]["prompt_cache_key"], resumed);
    assert_eq!(only_standing(&got[6]), [current.as_str()]);
    assert!(texts(&got[6]).iter().any(|t| t.contains("kept summary")));
    assert!(texts(&got[6]).iter().all(|t| !t.contains("uncommitted summary")));
    assert_eq!(got[9]["prompt_cache_key"], rewound);
    assert_eq!(only_standing(&got[9]), [current.as_str()]);
    assert!(texts(&got[8]).iter().all(|t| t != "try again"));
    assert!(texts(&got[9]).iter().any(|t| t.contains("rewind summary")));
}

const NO_MODEL: Turn = Turn { model: None, effort: None, planning: false, suggest: None };

/// A turn the person's post starts: its member guesses @robin's next
/// message after it.
const FROM_ROBIN: Turn = Turn { model: None, effort: None, planning: false, suggest: Some("robin") };

/// The events up to the next turn's end, and the one after it within
/// `after`, if any, each as label() names it.
fn turn_and_next(events: &Receiver<(usize, AgentEvent)>, after: Duration) -> (Vec<String>, Option<String>) {
    let mut got = Vec::new();
    loop {
        let e = events.recv_timeout(Duration::from_secs(5)).unwrap().1;
        let end = matches!(e, AgentEvent::TurnEnd { .. });
        got.push(label(&e));
        if end {
            return (got, events.recv_timeout(after).ok().map(|e| label(&e.1)));
        }
    }
}

fn label(e: &AgentEvent) -> String {
    match e {
        AgentEvent::Suggestion(s) => format!("suggestion: {s}"),
        AgentEvent::TurnEnd { is_error, error, .. } => format!("end: {is_error} {error}"),
        _ => "other".into(),
    }
}

fn texts(body: &Value) -> Vec<String> {
    body["input"].as_array().unwrap().iter().map(|i| i["content"][0]["text"].as_str().unwrap_or_default().to_owned()).collect()
}

/// The events up to the next job's end.
fn job_ended(events: &Receiver<(usize, AgentEvent)>) {
    while !matches!(events.recv_timeout(Duration::from_secs(10)).unwrap().1, AgentEvent::JobEnded) {}
}

/// A background command returns at once and the turn ends; its end comes
/// in the turn collab starts for it, once: a second wake sends nothing.
#[test]
fn a_background_job_s_end_wakes_the_member_once() {
    use super::super::turn::tests::{answer, calls, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let job = serde_json::json!({"command": "sleep 0.3; echo \"$COLLAB_TEST_BUILD_RESULT\"", "run_in_background": true});
    let (url, got) = server(vec![Some(calls("c1", "shell", job)), Some(answer("waiting")), Some(answer("seen"))]);
    let (mut n, events, dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    std::fs::create_dir_all(dir.path().join("data/env")).unwrap();
    std::fs::write(dir.path().join("data/env/ann"), "COLLAB_TEST_BUILD_RESULT=built\n").unwrap();
    drop(go);
    let begun = Instant::now();
    n.send("build it", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    assert!(begun.elapsed() < Duration::from_millis(300), "the turn waited for the job");
    let output = got.lock().unwrap()[1]["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output").unwrap()["output"].clone();
    let output = output.as_str().unwrap();
    assert!(output.starts_with("Command running in background with ID: b"), "{output}");
    assert!(output.contains(&format!(". Output is being written to: {}", dir.path().display())), "{output}");
    job_ended(&events);
    n.wake_jobs(&NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    let read = texts(&got.lock().unwrap()[2]).pop().unwrap();
    assert!(read.starts_with("[collab] Background job b") && read.contains("ended with exit code 0 after") && read.ends_with(":\nbuilt"), "{read}");
    // nothing left to read: no request
    n.wake_jobs(&NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    assert_eq!(got.lock().unwrap().len(), 3);
    assert!(Session::new(db).unwrap().jobs_untold("s1").unwrap().is_empty());
}

/// The end of a job a restart stopped goes with the member's next
/// message, kept before the request goes out: no turn of its own, and no
/// second time after a stop or another restart.
#[test]
fn a_stopped_job_s_end_goes_once_with_the_next_message() {
    use super::super::turn::tests::{STREAM, answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (url, got) = server(vec![Some(format!("HOLD {STREAM}")), Some(answer("done"))]);
    let dir = tempfile::tempdir().unwrap();
    let (tx, events) = mpsc::channel();
    let jobs = || native::jobs::Jobs::new(0, tx.clone(), Session::new(db.clone()).unwrap(), "s1", Some(dir.path().to_path_buf()));
    let untold = || Session::new(db.clone()).unwrap().jobs_untold("s1").unwrap().len();
    let before = jobs();
    before.start("sleep 30", dir.path(), Default::default(), Duration::from_secs(60), &AtomicBool::new(false)).unwrap();
    before.stop_all();
    assert_eq!(untold(), 1);
    let after = jobs();
    assert!(after.load());
    let (own, items) = own_of(&url, Some("openai/gpt-test"), db.clone(), Box::new(auth::Token("sk-test".into())), "s1", dir.path(), &tx);
    let (mut n, go) = spawn_member(own, items, after, tx.clone());
    drop(go);
    n.send("go on", &NO_MODEL).unwrap();
    asked(&got, 1);
    let read = texts(&got.lock().unwrap()[0]).pop().unwrap();
    assert!(read.starts_with("go on\n\n[collab] Background job b") && read.contains("collab closed or restarted while it ran"), "{read}");
    assert_eq!(untold(), 0, "kept before its request is answered");
    n.interrupt().unwrap();
    turn_and_next(&events, Duration::ZERO);
    // nothing left to read: no request
    n.wake_jobs(&NO_MODEL).unwrap();
    turn_and_next(&events, Duration::ZERO);
    assert_eq!(got.lock().unwrap().len(), 1);
    n.send("and now", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    let got = got.lock().unwrap();
    let (first, second) = (got[0]["input"].as_array().unwrap(), got[1]["input"].as_array().unwrap());
    assert_eq!(first[..], second[..first.len()], "the items before stay as they were");
    assert_eq!(texts(&got[1]).iter().filter(|t| t.contains("[collab] Background job ")).count(), 1);
    assert!(!jobs().load());
}

/// A compaction takes no job's end, neither of one a restart stopped nor
/// of one that ended: both go once with the message after it.
#[test]
fn a_compaction_leaves_the_jobs_ends_to_the_next_message() {
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (url, got) = server(vec![Some(answer("the work so far")), Some(answer("seen"))]);
    let dir = tempfile::tempdir().unwrap();
    let (tx, events) = mpsc::channel();
    let store = || Session::new(db.clone()).unwrap();
    let jobs = || native::jobs::Jobs::new(0, tx.clone(), store(), "s1", Some(dir.path().to_path_buf()));
    let start = |jobs: &native::jobs::Jobs, command| {
        jobs.start(command, dir.path(), Default::default(), Duration::from_secs(60), &AtomicBool::new(false)).unwrap();
    };
    let asked = item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "build it"}]}));
    store().items_add("s1", &[asked]).unwrap();
    let before = jobs();
    start(&before, "sleep 30");
    before.stop_all();
    let after = jobs();
    assert!(after.load());
    start(&after, "echo built");
    job_ended(&events);
    let (own, items) = own_of(&url, Some("openai/gpt-test"), db.clone(), Box::new(auth::Token("sk-test".into())), "s1", dir.path(), &tx);
    let (mut n, go) = spawn_member(own, items, after, tx.clone());
    drop(go);
    n.compact().unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    assert_eq!(store().jobs_untold("s1").unwrap().len(), 2, "the compaction took none");
    n.send("go on", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    // nothing left to read: no request
    n.wake_jobs(&NO_MODEL).unwrap();
    turn_and_next(&events, Duration::ZERO);
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 2);
    assert!(!texts(&got[0]).iter().any(|t| t.contains("Background job")));
    let read = texts(&got[1]);
    assert!(read.iter().any(|t| t.contains("the work so far")), "{read:?}");
    let ends = read.last().unwrap();
    assert!(ends.starts_with("go on\n\n") && ends.contains("collab closed or restarted while it ran") && ends.ends_with("built"), "{ends}");
    assert_eq!(read.iter().map(|t| t.matches("[collab] Background job ").count()).sum::<usize>(), 2);
    assert!(store().jobs_untold("s1").unwrap().is_empty());
}

/// A job that ends while its member's turn runs is read in that turn's
/// next request, after the call outputs; the wake after the turn sends
/// nothing.
#[test]
fn a_job_that_ends_in_a_turn_goes_with_its_next_request() {
    use super::super::turn::tests::{answer, calls, output, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let shell =
        |id, command, background| Some(calls(id, "shell", serde_json::json!({"command": command, "run_in_background": background, "timeout_ms": 10000})));
    let quick = "while [ ! -f finish-quick ]; do sleep 0.02; done; echo quick";
    let hold = "while [ ! -f finish-hold ]; do sleep 0.02; done";
    let (url, got) = server(vec![shell("c1", quick, true), shell("c2", hold, false), Some(answer("done"))]);
    let dir = tempfile::tempdir().unwrap();
    let tree = dir.path().join("worktrees/ann");
    std::fs::create_dir_all(&tree).unwrap();
    let (tx, events) = mpsc::channel();
    let jobs = native::jobs::Jobs::new(0, tx.clone(), Session::new(db.clone()).unwrap(), "s1", Some(dir.path().to_path_buf()));
    let (mut own, items) = own_of(&url, Some("openai/gpt-test"), db.clone(), Box::new(auth::Token("sk-test".into())), "s1", &tree, &tx);
    own.data = dir.path().into();
    let (mut n, go) = spawn_member(own, items, jobs, tx);
    drop(go);
    n.send("build it", &NO_MODEL).unwrap();
    asked(&got, 2);
    let started = output(&got.lock().unwrap()[1], "c1");
    assert!(started.starts_with("Command running in background with ID: b"), "{started}");
    std::fs::write(tree.join("finish-quick"), "").unwrap();
    // JobEnded follows the write to the store and the push to the inbox.
    job_ended(&events);
    std::fs::write(tree.join("finish-hold"), "").unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    assert_eq!(output(&got.lock().unwrap()[2], "c2"), "exit code: 0\n");
    let input = got.lock().unwrap()[2]["input"].as_array().unwrap().clone();
    let last = &input[input.len() - 1];
    assert_eq!((&last["role"], &input[input.len() - 2]["call_id"]), (&Value::from("user"), &Value::from("c2")));
    let read = last["content"][0]["text"].as_str().unwrap();
    assert!(read.contains("ended with exit code 0") && read.ends_with(":\nquick"), "{read}");
    assert_eq!(input.iter().filter(|i| i["content"][0]["text"].as_str().is_some_and(|text| text.starts_with("[collab] Background job "))).count(), 1);
    n.wake_jobs(&NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    assert_eq!(got.lock().unwrap().len(), 3);
    assert!(Session::new(db).unwrap().jobs_untold("s1").unwrap().is_empty());
}

/// A Steer message while a command runs moves the command to a background
/// job and goes in the same turn: the call's one result names the job, a
/// call after it does not run, and the next request adds both after the
/// items sent before, on the same cache key. A second message goes with
/// the first; none is taken when no command runs.
#[test]
fn a_steer_message_moves_the_running_command_and_goes_in_the_same_turn() {
    use super::super::turn::fake::{answer, done, sse};
    use super::super::turn::tests::server;
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let call = |id: &str, command: &str| {
        let args = serde_json::json!({ "command": command }).to_string();
        serde_json::json!({"type": "response.output_item.done", "item": {"type": "function_call", "call_id": id, "name": "shell", "arguments": args}})
    };
    let two = sse(&[call("c1", "echo started; sleep 1; echo finished"), call("c2", "touch ran"), done(50)]);
    let (url, got) = server(vec![Some(two), Some(answer("seen"))]);
    let (mut n, events, dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    assert!(!n.steer(41, "no command runs").unwrap());
    n.send("build it", &NO_MODEL).unwrap();
    while !matches!(events.recv_timeout(Duration::from_secs(5)).unwrap().1, AgentEvent::ToolUse { ref id, .. } if id == "c1") {}
    std::thread::sleep(Duration::from_millis(300));
    assert!(n.steer(42, "#42 robin: look at this").unwrap());
    assert!(n.steer(43, "#43 robin: and this").unwrap());
    let mut taken = Vec::new();
    loop {
        match events.recv_timeout(Duration::from_secs(5)).unwrap().1 {
            AgentEvent::SteerTaken(post) => taken.push(post),
            AgentEvent::SteerReturned(_) | AgentEvent::SteerCancelled(_) => panic!("a message was not taken"),
            AgentEvent::TurnEnd { is_error, .. } => {
                assert!(!is_error);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(taken, [42, 43]);
    assert!(!n.steer(44, "the turn ended").unwrap());
    let bodies = got.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["prompt_cache_key"], bodies[1]["prompt_cache_key"]);
    let (first, second) = (bodies[0]["input"].as_array().unwrap(), bodies[1]["input"].as_array().unwrap());
    assert_eq!(second[..first.len()], first[..]);
    // each call has one result, and the message comes after them all
    let kinds: Vec<&str> = second[first.len()..].iter().map(|i| i["type"].as_str().unwrap_or("message")).collect();
    assert_eq!(kinds, ["function_call", "function_call", "function_call_output", "function_call_output", "message"]);
    let output = |id: &str| second.iter().find(|i| i["type"] == "function_call_output" && i["call_id"] == id).unwrap()["output"].as_str().unwrap().to_owned();
    let moved = output("c1");
    assert!(moved.starts_with("Command running in background with ID: b"), "{moved}");
    assert!(moved.ends_with(". collab moved this command to the background because the person sent you a message."), "{moved}");
    assert_eq!(output("c2"), crate::harness::native::run::steered_out("shell"));
    assert_eq!(texts(&bodies[1]).pop().unwrap(), "#42 robin: look at this\n\n#43 robin: and this");
    assert!(!dir.path().join("ran").exists());
    // the call keeps the one result; the job ends with all its output
    let store = Session::new(db).unwrap();
    assert!(matches!(store.call_of("s1", "c1").unwrap(), Some(crate::store::Call::Done { text, is_error: false }) if text == moved));
    job_ended(&events);
    let ended = store.jobs_untold("s1").unwrap();
    assert_eq!(ended.len(), 1);
    assert!(ended[0].1.contains("ended with exit code 0") && ended[0].1.ends_with(":\nstarted\nfinished"), "{}", ended[0].1);
}

/// A session kept from before background jobs offers no such option: a
/// command asked to run in the background runs as before.
#[test]
fn a_session_without_the_option_runs_a_background_command_in_the_foreground() {
    use super::super::turn::tests::{answer, calls, server_on};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let old = r#"[{"type":"namespace","name":"functions","description":"","tools":[{"type":"function","name":"shell","parameters":{}}]}]"#;
    Session::new(db.clone()).unwrap().prompt_set("s1", BASE, Some(old)).unwrap();
    let job = serde_json::json!({"command": "echo here", "run_in_background": true});
    let (url, got) = server_on(vec![Some(calls("c1", "shell", job)), Some(answer("ok"))], true);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
    drop(go);
    n.send("run it", &NO_MODEL).unwrap();
    turn_and_next(&events, Duration::ZERO);
    let bodies = got.lock().unwrap();
    // the kept tools go as they were, byte for byte
    for body in bodies.iter() {
        assert!(body["_raw"].as_str().unwrap().contains(&format!("\"tools\":{old}")), "{}", body["_raw"]);
    }
    let output = bodies[1]["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output").unwrap()["output"].clone();
    assert_eq!(output, "exit code: 0\nhere\n");
}

#[test]
fn a_new_attachment_names_the_image_tool_only_if_the_session_has_it() {
    use super::super::turn::tests::{answer, server};
    let old = "#1 robin [say] See [image: /tmp/my shot.png (open it with Read)]";
    let new = "#1 robin [say] See [image: /tmp/my shot.png (open it with view_image)]";
    let old_user = item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": old}]}));
    for (specs, expected) in [(None, old), (Some(tools(false, false)), old), (Some(tools(true, false)), new)] {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db.clone()).unwrap();
        store.prompt_set("s1", BASE, specs.as_deref().map(RawValue::get)).unwrap();
        store.items_add("s1", std::slice::from_ref(&old_user)).unwrap();
        let (url, got) = server(vec![Some(answer("ok")), Some(answer("continue")), Some(answer("ok"))]);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send(old, &FROM_ROBIN).unwrap();
        let (end, next) = turn_and_next(&events, Duration::from_secs(5));
        assert_eq!(end.last().map(String::as_str), Some("end: false "));
        assert_eq!(next.as_deref(), Some("suggestion: continue"));
        drop(n);
        let mut kept = Vec::new();
        store.items_of("s1", &mut kept).unwrap();
        assert_eq!(kept[0].get(), old_user.get());
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
        drop(go);
        n.send("continue", &NO_MODEL).unwrap();
        let (end, _) = turn_and_next(&events, Duration::ZERO);
        assert_eq!(end.last().map(String::as_str), Some("end: false "));
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 3);
        let from_store: Value = serde_json::from_str(kept[1].get()).unwrap();
        for request in got.iter() {
            assert_eq!(texts(request)[..2], [old, expected]);
            assert_eq!(request["input"][1], from_store);
        }
    }
}

/// After a turn @robin's post started, one request on the
/// conversation with the ask last guesses their next message: the
/// same instructions, tools and cache key, no tool call. The
/// conversation does not keep the ask: the next turn sends none.
#[test]
fn a_turn_the_person_started_ends_with_a_guess_at_their_next_message() {
    use super::super::turn::tests::{answer, same_cache_prefix, server_on};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (url, got) = server_on(vec![Some(answer("The tests pass.")), Some(answer("  run clippy too\nand more")), Some(answer("ok"))], true);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    n.send("check the tests", &FROM_ROBIN).unwrap();
    let (ended, next) = turn_and_next(&events, Duration::from_secs(5));
    assert_eq!(ended.last().map(String::as_str), Some("end: false "));
    assert_eq!(next.as_deref(), Some("suggestion: run clippy too"));
    // the next turn, a wake: no guess after it
    n.send("go on", &NO_MODEL).unwrap();
    let (_, after) = turn_and_next(&events, Duration::from_millis(500));
    assert!(after.is_none(), "{after:?}");
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 3);
    let (main, guess, next) = (&got[0], &got[1], &got[2]);
    same_cache_prefix(main, guess);
    // the conversation, its answer, then the ask
    let mut asked = texts(guess);
    let ask = asked.pop().unwrap();
    assert!(ask.contains("next message that @robin will probably send"), "{ask}");
    let mut conversation = texts(main);
    conversation.push("The tests pass.".into());
    assert_eq!(asked, conversation);
    assert!(texts(next).iter().all(|t| !t.contains("will probably send")), "the ask was kept");
    let mut out = String::new();
    Session::new(db).unwrap().query("SELECT kind FROM openai_requests ORDER BY id", 4096, &mut out).unwrap();
    let kinds: Vec<&str> = out.lines().skip(1).filter(|l| !l.starts_with('(')).map(str::trim).collect();
    assert_eq!(kinds, ["turn", "suggest", "turn"]);
}

/// Plan mode holds while collab says so, and ends as the
/// person approves, also for a send already in the channel.
#[test]
fn a_plan_sent_back_still_refuses_a_write_and_an_approved_one_does_not() {
    use super::super::turn::tests::{answer, calls, output, server};
    let touch = |f: &str| Some(calls(f, "shell", serde_json::json!({"command": format!("touch {f}")})));
    let (url, got) = server(vec![touch("a"), Some(answer("x")), touch("b"), Some(answer("x")), touch("c"), Some(answer("x"))]);
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (mut n, events, dir, go) = member_at(&url, Some("openai/gpt-test"), db);
    let plan = Turn { planning: true, ..NO_MODEL };
    // its own mode plan, as for one started while its plan waits
    n.set_mode("plan").unwrap();
    drop(go);
    n.send("plan it", &plan).unwrap();
    turn_and_next(&events, Duration::ZERO);
    // sent back: it plans still
    n.send("sent back", &plan).unwrap();
    turn_and_next(&events, Duration::ZERO);
    // approved: collab leaves plan mode first, then sends the verdict
    n.set_mode("auto").unwrap();
    n.send("approved", &NO_MODEL).unwrap();
    turn_and_next(&events, Duration::ZERO);
    let got = got.lock().unwrap();
    for (req, f) in [(1, "a"), (3, "b")] {
        assert!(output(&got[req], f).contains("you are planning"), "{f}: {}", output(&got[req], f));
        assert!(!dir.path().join(f).exists(), "{f}");
    }
    assert_eq!(output(&got[5], "c"), "exit code: 0\n");
    assert!(dir.path().join("c").exists());
}

/// A send that plans, still in the channel as the plan is approved:
/// its turn writes.
#[test]
fn a_plan_approved_before_its_send_runs_lets_that_turn_write() {
    use super::super::turn::tests::{answer, calls, output, server};
    let (url, got) = server(vec![Some(calls("a", "shell", serde_json::json!({"command": "touch a"}))), Some(answer("x"))]);
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (mut n, events, dir, go) = member_at(&url, Some("openai/gpt-test"), db);
    n.send("plan it", &Turn { planning: true, ..NO_MODEL }).unwrap();
    n.set_mode("auto").unwrap();
    go.send(()).unwrap();
    turn_and_next(&events, Duration::ZERO);
    assert_eq!(output(&got.lock().unwrap()[1], "a"), "exit code: 0\n");
    assert!(dir.path().join("a").exists());
}

/// Waits until the server got `n` requests.
fn asked(got: &std::sync::Mutex<Vec<Value>>, n: usize) {
    let end = Instant::now() + Duration::from_secs(5);
    while got.lock().unwrap().len() < n {
        assert!(Instant::now() < end, "no request {n}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_side_timeout_leaves_the_group_accepting_connections_turns_and_checks() {
    use super::super::turn::{
        aside,
        tests::{answer, server as responses},
    };
    use crate::platform::paths::Paths;
    use crate::runtime::server;

    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into(), dir.path().join("group.sock"));
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&paths.root).args(args).output().unwrap().status.success());
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=Test", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["branch", "collab/ann"]);
    let (hub, group) = server::start(&paths).unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let (url, got) = responses(vec![None, Some(answer("next turn"))]);
    let error = aside(
        &url,
        &mut auth::Token("sk-test".into()),
        &store,
        "ann",
        "btw",
        "gpt-test",
        None,
        BASE,
        &[],
        &tools(true, false),
        "s1",
        &|| hub.is_stopping(),
        Duration::from_millis(300),
    )
    .unwrap_err();
    assert!(error.to_string().contains("in time"), "{error}");
    assert_eq!(got.lock().unwrap().len(), 1);
    let status = crate::cli::shim::ask(&paths, "person", "status", "", "").unwrap();
    assert!(!status.is_empty());

    let mut local = server::Local::join(hub.clone(), &paths, "ann").unwrap();
    let stop = AtomicBool::new(false);
    let mut call = |name, args: Value| {
        let (text, failed) = local.call(name, Some(&item(&args)), "call", &stop);
        assert!(!failed, "{name}: {text}");
    };
    call("task", serde_json::json!({"title": "check", "accept": ["$ true"]}));
    call("claim", serde_json::json!({"id": 1}));
    call("done", serde_json::json!({"id": 1, "note": "check result", "no_commit": true}));
    let (mut member, events, _worktree, go) = member_at(&url, Some("openai/gpt-test"), db);
    drop(go);
    member.send("go on", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));

    let start = Instant::now();
    while !store.passed_since_done(1).unwrap() {
        assert!(start.elapsed() < Duration::from_secs(5), "the group did not process the check result");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop((member, local, store));
    group.close().unwrap();
}

#[test]
fn a_side_stop_before_or_during_the_stream_does_not_close_the_group() {
    use super::super::turn::{aside, tests::server};

    for (before, shutdown) in [(true, false), (false, false), (false, true)] {
        let (url, got) = server(vec![None]);
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db).unwrap();
        let closing = AtomicBool::new(false);
        let stop = AtomicBool::new(before);
        let run = SideRun::Exchange(Box::new(move |cancelled| {
            aside(
                &url,
                &mut auth::Token("sk-test".into()),
                &store,
                "ann",
                "btw",
                "gpt-test",
                None,
                BASE,
                &[],
                &tools(true, false),
                "s1",
                cancelled,
                Duration::from_secs(10),
            )
            .map(|(text, _, limits)| SideAnswer::Text { text, cost: None, cached: 0, limits })
            .map_err(|e| io::Error::other(e.to_string()))
        }));
        let start = Instant::now();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| run.run(&closing, &stop));
            if !before {
                asked(&got, 1);
                let flag = if shutdown { &closing } else { &stop };
                flag.store(true, Ordering::Release);
            }
            assert!(worker.join().unwrap().unwrap_err().to_string().contains("stopped"));
        });
        assert_eq!(got.lock().unwrap().len(), usize::from(!before));
        assert_eq!(closing.load(Ordering::Acquire), shutdown);
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}

/// A new send cuts a guess still asked: no suggestion comes, and the
/// next turn runs at once; so does /stop.
#[test]
fn a_send_or_stop_cuts_the_guess_and_a_long_or_failed_one_shows_nothing() {
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let long = "word ".repeat(21);
    let refused = "HTTP/1.1 503 No\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}".to_owned();
    let answers = vec![Some(answer("a")), None, Some(answer("b")), None, Some(answer("c")), Some(answer(&long)), Some(answer("d")), Some(refused)];
    let (url, got) = server(answers);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    n.send("one", &FROM_ROBIN).unwrap();
    turn_and_next(&events, Duration::ZERO);
    // the guess's stream is held open: the next send cuts it
    asked(&got, 2);
    let start = Instant::now();
    n.send("two", &FROM_ROBIN).unwrap();
    let (ended, next) = turn_and_next(&events, Duration::ZERO);
    assert!(ended.iter().all(|e| !e.starts_with("suggestion")), "{ended:?}");
    assert!(start.elapsed() < Duration::from_secs(5), "the guess was not cut");
    assert!(next.is_none(), "{next:?}");
    // the second guess is held too: /stop on the ended turn cuts it
    asked(&got, 4);
    n.hush();
    // its row comes once the stream is cut, long before the hold ends
    let store = Session::new(db.clone()).unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        let mut out = String::new();
        store.query("SELECT error FROM openai_requests WHERE kind = 'suggest' AND error = 'stopped'", 4096, &mut out).unwrap();
        if out.lines().skip(1).filter(|l| !l.starts_with('(')).count() == 2 {
            break;
        }
        assert!(Instant::now() < end, "the guess was not cut: {out}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(events.try_recv().is_err(), "a guess showed");
    n.send("three", &FROM_ROBIN).unwrap();
    // a long guess shows nothing
    let (ended, next) = turn_and_next(&events, Duration::from_millis(500));
    assert!(ended.iter().chain(&next).all(|e| !e.starts_with("suggestion")), "{ended:?} {next:?}");
    // a refused one neither, and it is not sent again
    n.send("four", &FROM_ROBIN).unwrap();
    let (_, next) = turn_and_next(&events, Duration::from_millis(500));
    assert!(next.is_none(), "{next:?}");
    assert_eq!(got.lock().unwrap().len(), 8);
}

/// A login whose first token is good; then the person must sign in.
struct EndsAfterOne(u32);

impl Login for EndsAfterOne {
    fn access(&mut self, _: &AtomicBool) -> Result<String, Failure> {
        self.0 += 1;
        if self.0 == 1 { Ok("t".into()) } else { Err(Failure::SignIn("signed out".into())) }
    }
    fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, Failure> {
        Ok(false)
    }
}

#[test]
fn signing_in_with_an_api_key_does_not_resume_a_waiting_plan_request() {
    let home = tempfile::tempdir().unwrap();
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Arc::new(crate::runtime::hub::Hub::new(Session::new(db).unwrap()).unwrap());
    let stop = AtomicBool::new(false);
    let (tx, _) = mpsc::channel();
    let (reply, rx) = mpsc::channel();
    let mut pending = SignIn {
        ix: 0,
        events: tx,
        reply: Reply::Waiting(rx, Instant::now() + Duration::from_secs(1)),
        starting: false,
        login: Err(Failure::SignIn(auth::NOT_SIGNED_IN.into())),
        managed: Some(Some(hub.clone())),
    };
    hub.openai_selection.lock().unwrap().test_api =
        Some(crate::openai_accounting::TestApi { url: "http://127.0.0.1:1/v1".into(), home: home.path().to_owned(), env: Some("test-api-key".into()) });
    reply.send(()).unwrap();
    assert!(matches!(pending.access(&stop), Err(Failure::Other(message)) if message.as_str().contains("Send the request again")));
    assert_eq!(pending.route(), auth::Route::Plan);
    pending.prepare().unwrap();
    assert_eq!(pending.route(), auth::Route::Api);
}

/// A member's sign-in request says why, as its
/// login failed: none kept, or one that can no longer be used (a
/// refused refresh: login's tests give its failure that need).
#[test]
fn a_sign_in_request_says_why() {
    use crate::runtime::member::sign_in::Need;
    struct Fails(Failure);
    impl Login for Fails {
        fn access(&mut self, _: &AtomicBool) -> Result<String, Failure> {
            Err(self.0.clone())
        }
        fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, Failure> {
            Ok(false)
        }
    }
    for (failure, need) in [(auth::NOT_SIGNED_IN, Need::Missing), ("signed out", Need::Ended)] {
        let (tx, events) = mpsc::channel();
        let login: Box<dyn Login> = Box::new(Fails(Failure::SignIn(failure.into())));
        let mut s = SignIn { ix: 0, events: tx, reply: Reply::NotAsked, starting: false, login: Ok(login), managed: None };
        let asked = std::thread::spawn(move || s.access(&AtomicBool::new(false)));
        let Ok((0, AgentEvent::LoginNeeded(Provider::Codex, got, reply))) = events.recv_timeout(Duration::from_secs(5)) else { panic!("no sign-in asked") };
        assert_eq!(got, need, "{failure}");
        // the window canceled: the access fails, nothing waits on
        drop(reply);
        assert!(asked.join().unwrap().is_err());
    }
}

/// A guess whose sign-in ended asks nobody to sign in,
/// sends nothing and keeps no request.
#[test]
fn a_guess_never_asks_for_a_sign_in() {
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (url, got) = server(vec![Some(answer("a")), Some(answer("b"))]);
    let (mut n, events, _dir, go) = member_on(&url, Some("openai/gpt-test"), db.clone(), Box::new(EndsAfterOne(0)));
    drop(go);
    n.send("one", &FROM_ROBIN).unwrap();
    let (ended, next) = turn_and_next(&events, Duration::from_millis(500));
    assert_eq!(ended.last().map(String::as_str), Some("end: false "));
    // no LoginNeeded, no suggestion: nothing after the turn's end
    assert!(next.is_none(), "{next:?}");
    assert_eq!(got.lock().unwrap().len(), 1);
    let mut out = String::new();
    Session::new(db).unwrap().query("SELECT kind FROM openai_requests", 4096, &mut out).unwrap();
    let kinds: Vec<&str> = out.lines().skip(1).filter(|l| !l.starts_with('(')).map(str::trim).collect();
    assert_eq!(kinds, ["turn"]);
}

/// Once the plan's usage limit refused a request of this
/// run, its service's members guess no more.
#[test]
fn no_guess_once_the_plan_s_usage_is_low() {
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let body = r#"{"error":{"code":"subscription_sharing_usage_unavailable","message":"m"}}"#;
    let low = format!("HTTP/1.1 503 No\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let (url, got) = server(vec![Some(answer("a")), Some(low), Some(answer("b"))]);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
    drop(go);
    n.send("one", &FROM_ROBIN).unwrap();
    turn_and_next(&events, Duration::from_millis(500));
    assert!(super::super::low(&url, &auth::Token("sk-test".into())));
    n.send("two", &FROM_ROBIN).unwrap();
    let (_, next) = turn_and_next(&events, Duration::from_millis(500));
    assert!(next.is_none(), "{next:?}");
    assert_eq!(got.lock().unwrap().len(), 3);
}

/// A token whose sign-in the test names: another account's sign-in on
/// the same service.
struct Named(Arc<Mutex<&'static str>>);

impl Login for Named {
    fn access(&mut self, _: &AtomicBool) -> Result<String, Failure> {
        Ok("t".into())
    }
    fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, Failure> {
        Ok(false)
    }
    fn sign_in(&self) -> Option<String> {
        Some((*self.0.lock().unwrap()).to_owned())
    }

    fn quota_id(&self) -> Option<super::super::QuotaId> {
        Some(super::super::QuotaId::Signed { account: self.sign_in()?, generation: "test".into() })
    }
}

/// While a window of the plan was last told at 80% or over,
/// no guess; an answer that tells only another window keeps it so;
/// one that tells it less starts them again. Another
/// sign-in's usage does not stop them.
#[test]
fn no_guess_while_a_plan_window_is_at_80_percent() {
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let head = |five: Option<u32>, week: Option<u32>| {
        let five = five.map(|u| format!("x-codex-primary-used-percent: {u}\r\nx-codex-primary-window-minutes: 300\r\n")).unwrap_or_default();
        let week = week.map(|u| format!("x-codex-secondary-used-percent: {u}\r\nx-codex-secondary-window-minutes: 10080\r\n")).unwrap_or_default();
        format!("HTTP/1.1 200 OK\r\n{five}{week}connection: close\r\n\r\n")
    };
    let (url, got) = server(vec![
        Some(format!("{}{}", head(Some(20), Some(81)), answer("a"))),
        Some(format!("{}{}", head(Some(20), None), answer("b"))),
        Some(format!("{}{}", head(None, Some(79)), answer("c"))),
        Some(answer("go on")),
        Some(format!("{}{}", head(None, Some(85)), answer("d"))),
        Some(answer("e")),
        Some(answer("as b")),
    ]);
    let who = Arc::new(Mutex::new("a"));
    let (mut n, events, _dir, go) = member_on(&url, Some("openai/gpt-test"), db, Box::new(Named(who.clone())));
    drop(go);
    let mut turn = |text: &str, wait: Duration| {
        n.send(text, &FROM_ROBIN).unwrap();
        turn_and_next(&events, wait).1
    };
    let short = Duration::from_millis(500);
    // the week at 81%: none
    assert_eq!(turn("one", short), None);
    // only the five hours told: the week's 81% stays
    assert_eq!(turn("two", short), None);
    assert_eq!(got.lock().unwrap().len(), 2);
    // the week at 79%: one again
    assert_eq!(turn("three", Duration::from_secs(5)).as_deref(), Some("suggestion: go on"));
    // the week at 85% under a; b signs in, its answer tells none
    assert_eq!(turn("four", short), None);
    *who.lock().unwrap() = "b";
    assert_eq!(turn("five", Duration::from_secs(5)).as_deref(), Some("suggestion: as b"));
}

/// The next event: a turn's end, as (is_error, error).
fn ended(events: &Receiver<(usize, AgentEvent)>) -> (bool, String) {
    match events.recv_timeout(Duration::from_secs(5)).unwrap().1 {
        AgentEvent::TurnEnd { is_error, error, .. } => (is_error, error),
        _ => panic!("not a turn's end"),
    }
}

#[test]
fn a_send_stopped_before_the_thread_takes_it_never_runs() {
    let (mut n, events, _dir, go) = member();
    n.send("one", &NO_MODEL).unwrap();
    n.send("two", &NO_MODEL).unwrap();
    n.interrupt().unwrap();
    n.send("three", &NO_MODEL).unwrap();
    go.send(()).unwrap();
    // a send that ran would end with "no model"; a cut one, stopped
    assert_eq!(ended(&events), (false, String::new()));
    assert_eq!(ended(&events), (false, String::new()));
    let (is_error, error) = ended(&events);
    assert!(is_error && error.contains("no model"), "the send after /stop runs: {error}");
}

/// A member with no login in `dir` on session "s1" of `db`, its start's
/// sign-in window open: its reply comes on `window`.
fn waiting_sign_in(db: &stoolap::Database, dir: &Path, window: Receiver<()>) -> (OpenAi, Receiver<(usize, AgentEvent)>, Sender<()>) {
    crate::store::init_schema(db).unwrap();
    let (tx, events) = mpsc::channel();
    let jobs = native::jobs::Jobs::new(0, tx.clone(), Session::new(db.clone()).unwrap(), "s1", Some(dir.to_path_buf()));
    let (mut own, items) =
        own_of("http://127.0.0.1:1/v1/responses", Some("openai/gpt-test"), db.clone(), Box::new(auth::Token("unused".into())), "s1", dir, &tx);
    own.login.login = Err(Failure::SignIn(auth::NOT_SIGNED_IN.into()));
    own.login.reply = Reply::Waiting(window, Instant::now() + Duration::from_secs(60));
    let (n, go) = spawn_member(own, items, jobs, tx);
    (n, events, go)
}

/// A /stop before the first turn, or in it before it waits on the
/// start's window, closes that window and says the sign-in stopped.
#[test]
fn a_stop_before_or_in_the_first_turn_closes_the_start_s_sign_in_window() {
    let dir = tempfile::tempdir().unwrap();
    let (reply, window) = mpsc::channel();
    let (mut n, events, go) = waiting_sign_in(&stoolap::Database::open_in_memory().unwrap(), dir.path(), window);
    n.send("one", &NO_MODEL).unwrap();
    n.interrupt().unwrap();
    go.send(()).unwrap();
    assert_eq!(ended(&events), (true, SIGN_IN_STOPPED.into()));
    assert!(reply.send(()).is_err(), "the window stayed open");

    let (db, dir) = (stoolap::Database::open_in_memory().unwrap(), tempfile::tempdir().unwrap());
    let (reply, window) = mpsc::channel();
    let (mut n, events, go) = waiting_sign_in(&db, dir.path(), window);
    let store = Session::new(db).unwrap();
    n.send("two", &NO_MODEL).unwrap();
    go.send(()).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let mut items = Vec::new();
    while items.is_empty() && Instant::now() < end {
        store.items_of("s1", &mut items).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!items.is_empty(), "the turn kept no message");
    n.interrupt().unwrap();
    let (ended, _) = turn_and_next(&events, Duration::ZERO);
    assert_eq!(ended.last().map(String::as_str), Some(format!("end: true {SIGN_IN_STOPPED}").as_str()), "{ended:?}");
    assert!(reply.send(()).is_err(), "the window stayed open");
}

/// A /compact still in the channel at a /stop never starts; one /stop
/// cuts while its request runs ends at once.
#[test]
fn a_compact_stopped_before_or_while_it_runs_ends_with_no_request_after() {
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    kept_session(&db, 20_000, 2);
    let (url, got) = server(vec![None, Some(answer("sum"))]);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
    n.compact().unwrap();
    n.interrupt().unwrap();
    go.send(()).unwrap();
    assert_eq!(ended(&events), (false, String::new()));
    std::thread::sleep(Duration::from_millis(200));
    assert!(got.lock().unwrap().is_empty(), "the compact cut ran");
    // while its request waits on the server
    n.compact().unwrap();
    let start = Instant::now();
    while got.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let start = Instant::now();
    n.interrupt().unwrap();
    let (ended, _) = turn_and_next(&events, Duration::ZERO);
    assert!(ended.last().is_some_and(|e| e.starts_with("end: ")), "{ended:?}");
    assert!(start.elapsed() < Duration::from_secs(5), "/stop cut the wait");
    assert_eq!(got.lock().unwrap().len(), 1);
}

/// A send that comes while a compaction's request runs is not lost: it
/// waits in the channel and goes after the compaction, on its summary.
#[test]
fn a_send_during_a_compaction_goes_after_it_on_the_summary() {
    use super::super::turn::tests::{STREAM, answer};
    use std::io::{BufRead, BufReader, Read, Write};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    kept_session(&db, 20_000, 2);
    // a server that says when a request came and answers the first only
    // when the test lets it
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/responses", l.local_addr().unwrap());
    let (asked, came) = std::sync::mpsc::channel::<String>();
    let (let_go, gate) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        for (i, said) in ["the handoff note", "ok"].into_iter().enumerate() {
            let Ok((mut s, _)) = l.accept() else { return };
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            asked.send(String::from_utf8(body).unwrap()).unwrap();
            if i == 0 && gate.recv_timeout(Duration::from_secs(5)).is_err() {
                return;
            }
            s.write_all(format!("{STREAM}{}", answer(said)).as_bytes()).unwrap();
        }
    });
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
    n.compact().unwrap();
    go.send(()).unwrap();
    let first = came.recv_timeout(Duration::from_secs(5)).expect("the compaction's request");
    assert!(first.contains(crate::harness::native::prompt::SUMMARIZE.split('.').next().unwrap()), "{first}");
    // the compaction waits on its answer while the send comes
    n.send("after the compaction", &NO_MODEL).unwrap();
    let_go.send(()).unwrap();
    let mut ends = 0;
    while ends < 2 {
        if let AgentEvent::TurnEnd { is_error, error, .. } = events.recv_timeout(Duration::from_secs(5)).unwrap().1 {
            assert!(!is_error, "{error}");
            ends += 1;
        }
    }
    let next = came.recv_timeout(Duration::from_secs(5)).expect("the send's request");
    let (summary, sent) = (next.find("the handoff note"), next.find("after the compaction"));
    assert!(summary.is_some() && sent.is_some() && summary < sent, "{next}");
}

/// A request whose openai_requests row cannot be kept is not sent again
/// and the turn ends well; one line before its end says why.
#[test]
fn a_request_not_recorded_is_told_once_and_the_turn_goes_on() {
    use super::super::turn::tests::{answer, server};
    for attempts in [1, 2] {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let mut replies = vec![Some(answer("ok")), Some(answer("again"))];
        if attempts == 2 {
            replies.insert(0, Some("HTTP/1.1 503 Busy\r\ncontent-length: 0\r\n\r\n".into()));
        }
        let (url, got) = server(replies);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        db.execute("DROP TABLE openai_requests", ()).unwrap();
        n.send("hi", &NO_MODEL).unwrap();
        let mut told = Vec::new();
        let end = loop {
            match events.recv_timeout(Duration::from_secs(5)).unwrap().1 {
                AgentEvent::Unrecorded(count, why) => told.push((count, why)),
                AgentEvent::TurnEnd { is_error, error, .. } => break (is_error, error),
                _ => {}
            }
        };
        assert_eq!(end, (false, String::new()));
        assert_eq!(got.lock().unwrap().len(), attempts as usize, "no resend after record failure");
        assert!(matches!(&told[..], [(n, why)] if *n == attempts && why.contains("openai_requests")), "{told:?}");
    }
}

/// A turn a request's HTTP status refused says that status just before
/// its end; a failure the stream gives with no status says none.
#[test]
fn a_failed_turn_says_its_requests_status() {
    use super::super::turn::tests::server;
    let body = r#"{"error":{"message":"The model does not exist."}}"#;
    let refused = format!("HTTP/1.1 400 No\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let stream = "data: {\"type\":\"error\",\"message\":\"boom\"}\n\n";
    let failed = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{stream}", stream.len());
    for (reply, want) in [(refused, vec![400]), (failed, vec![])] {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let (url, _) = server(vec![Some(reply)]);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
        drop(go);
        n.send("hi", &NO_MODEL).unwrap();
        let mut statuses = Vec::new();
        let end = loop {
            match events.recv_timeout(Duration::from_secs(5)).unwrap().1 {
                AgentEvent::FailStatus(s) => statuses.push(s),
                AgentEvent::TurnEnd { is_error, .. } => break is_error,
                _ => {}
            }
        };
        assert!(end);
        assert_eq!(statuses, want);
    }
}

#[test]
fn kill_with_sends_queued_runs_none_and_ends() {
    let (mut n, events, _dir, go) = member();
    n.send("one", &NO_MODEL).unwrap();
    n.send("two", &NO_MODEL).unwrap();
    n.kill();
    go.send(()).unwrap();
    let start = Instant::now();
    n.wait();
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(matches!(events.recv_timeout(Duration::from_secs(1)).unwrap().1, AgentEvent::Exited), "no turn ran");
}

#[test]
fn a_turn_with_no_model_ends_with_why_and_the_member_goes_on() {
    let (mut n, events, _dir, _) = member();
    n.send("hi", &NO_MODEL).unwrap();
    let (_, e) = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(e, AgentEvent::TurnEnd { is_error: true, error, .. } if error.contains("no model")));
    n.set_mode("plan").unwrap();
    n.compact().unwrap();
    let (_, e) = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(e, AgentEvent::TurnEnd { is_error: true, .. }));
}

#[test]
fn the_project_s_agents_md_is_the_worktree_s_else_the_main_checkout_s() {
    let (dir, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    assert_eq!(project_doc(dir.path(), root.path()), None, "no file adds nothing");
    std::fs::write(root.path().join("AGENTS.md"), "\nmain rules\n").unwrap();
    assert_eq!(project_doc(dir.path(), root.path()).as_deref(), Some("main rules"));
    // an empty file in the worktree is none: the main checkout's holds
    std::fs::write(dir.path().join("AGENTS.md"), " \n").unwrap();
    assert_eq!(project_doc(dir.path(), root.path()).as_deref(), Some("main rules"));
    std::fs::write(dir.path().join("AGENTS.md"), "worktree rules").unwrap();
    assert_eq!(project_doc(dir.path(), root.path()).as_deref(), Some("worktree rules"));
    // a long file is read to codex's limit only; the limit falls in the
    // middle of an é here, which goes whole
    let long = format!("a{}", "é".repeat(PROJECT_DOC_MAX));
    assert!(long.len() > 2 * PROJECT_DOC_MAX && !long.is_char_boundary(PROJECT_DOC_MAX));
    std::fs::write(dir.path().join("AGENTS.md"), &long).unwrap();
    let cut = project_doc(dir.path(), root.path()).unwrap();
    assert_eq!(cut.len(), PROJECT_DOC_MAX - 1);
    assert!(long.starts_with(&cut));
}

#[test]
fn the_tools_are_the_own_then_collab_s_in_order_without_wait() {
    let all: Value = serde_json::from_str(tools(true, false).get()).unwrap();
    assert_eq!((all.as_array().unwrap().len(), &all[0]["type"]), (1, &Value::from("namespace")));
    // the service's web search goes after the namespace, as codex sends it
    let web: Value = serde_json::from_str(tools(true, true).get()).unwrap();
    assert_eq!((&web[0], &web[1]), (&all[0], &serde_json::json!({"type": "web_search", "external_web_access": true})));
    assert_eq!(web.as_array().unwrap().len(), 2);
    let list = all[0]["tools"].as_array().unwrap();
    let names: Vec<&str> = list.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let mcp: Value = serde_json::from_str(crate::runtime::mcp::TOOLS).unwrap();
    let collab: Vec<&str> = mcp["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).filter(|n| !matches!(*n, "wait" | "ask")).collect();
    assert_eq!(names[..4], ["shell", "apply_patch", "stop_job", "view_image"]);
    assert_eq!(names[4..], collab[..]);
    assert!(names.contains(&"plan_mode"));
    // one name, one tool: collab's do not take the own tools' names
    let mut unique = names.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), names.len());
    assert!(list[2..].iter().all(|t| t["type"] == "function" && t["strict"] == false && t["parameters"]["type"] == "object"));
    // the same bytes each time: a turn's and a side question's prefix
    assert_eq!(tools(true, true).get(), tools(true, true).get());
    // a session from before view_image: the same list without it, and
    // query's description from before the asks table
    let old: Value = serde_json::from_str(tools(false, false).get()).unwrap();
    let mut without = all.clone();
    let rest = without[0]["tools"].as_array_mut().unwrap();
    rest.remove(3);
    assert!(rest.iter().any(|t| t["name"] == "query" && t["description"].as_str().unwrap().contains("; asks (id")));
    crate::runtime::mcp::before_asks(rest);
    assert_eq!(old, without);
    // what a session kept goes as it is; none, or no JSON, is the old list
    assert_eq!(kept_tools(Some("[1]".into())).get(), "[1]");
    assert_eq!(kept_tools(None).get(), tools(false, false).get());
    assert_eq!(kept_tools(Some("not json".into())).get(), tools(false, false).get());
    assert!(!has_questions(&kept_tools(None)));
    assert!(has_questions(&tools_with(true, false, &[], true, false, false, false)));
}

#[test]
fn the_instructions_hold_the_project_s_agents_md() {
    // the same file makes the same bytes, so a prefix made from them
    // stays in the prompt cache
    let (dir, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let home = tempfile::tempdir().unwrap();
    let brief = brief("ann", false);
    let now = || instructions_at(&brief, "", dir.path(), root.path(), false, true, Some(home.path()));
    assert!(!now().contains("AGENTS.md"));
    std::fs::write(dir.path().join("AGENTS.md"), "worktree rules").unwrap();
    let said = now();
    assert!(said.ends_with("The project's own instructions (its AGENTS.md):\n\nworktree rules"), "{said}");
    assert_eq!(said, now());
    // the web line only with the web search, at BASE's end
    assert!(!said.contains("web_search"));
    assert!(!said.contains(WEB_SOURCES));
    let web = instructions_at(&brief, "", dir.path(), root.path(), true, true, Some(home.path()));
    assert_eq!(web.replacen(&format!("{WEB}{WEB_SOURCES}"), "", 1), said);
    assert!(web.starts_with(&format!("{BASE}{WEB}{WEB_SOURCES}\n\n")));
    // the user's skills come after it
    let at = home.path().join(".claude/skills/pin");
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(at.join("SKILL.md"), "---\nname: pin\ndescription: Pin a run.\n---\n").unwrap();
    let said = now();
    let list = super::super::skills::list(Some(home.path()), dir.path(), root.path()).unwrap();
    assert!(said.ends_with(&format!("worktree rules\n\n{list}")), "{said}");
    assert!(list.ends_with(&format!("- pin: Pin a run. ({})", at.join("SKILL.md").display())));
    // its parts by size for the Context window, the skills
    // found after an AGENTS.md that quotes their intro
    assert_eq!((estimated_tokens(43, false), estimated_tokens(41, true)), (10, 10));
    let est = |bytes: usize, json: bool| estimated_tokens(bytes, json);
    let doc = format!("worktree rules\n\n{}", super::super::skills::INTRO);
    std::fs::write(dir.path().join("AGENTS.md"), &doc).unwrap();
    let said = now();
    let system = said.find(AGENTS_HEAD).unwrap();
    let web_only = Some(r#"[{"type":"web_search"}]"#.to_owned());
    assert_eq!(
        prompt_tokens(&said, web_only.clone()),
        [est(system, false), est(AGENTS_HEAD.len() + doc.len(), false), est(2 + list.len(), false), est(23, true)]
    );
    // a quote with no list after it is AGENTS.md's, and a split by a
    // character of two or more bytes is no panic
    std::fs::remove_dir_all(&at).unwrap();
    for doc in [format!("€\n\n{}", super::super::skills::INTRO), format!("€\n\n{} and more", super::super::skills::INTRO)] {
        std::fs::write(dir.path().join("AGENTS.md"), &doc).unwrap();
        let said = now();
        assert_eq!(prompt_tokens(&said, web_only.clone()), [est(system, false), est(AGENTS_HEAD.len() + doc.len(), false), 0, est(23, true)], "{doc}");
    }
    // none of either: all is the system prompt's; no kept tools, the old list
    assert_eq!(prompt_tokens(BASE, None), [est(BASE.len(), false), 0, 0, est(tools(false, false).get().len(), true)]);
}

#[test]
fn a_kept_web_prompt_does_not_gain_the_source_instruction() {
    let db = stoolap::Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let old = instruction_base(true, false);
    let specs = tools(true, true);
    store.prompt_set("old", &old, Some(specs.get())).unwrap();
    let (kept, _, _) = prompt(&store, "old", &[], || panic!("do not build a new prompt")).unwrap();
    assert_eq!(kept, old);
    let (fresh, _, _) = prompt(&store, "new", &[], || (instruction_base(true, true).into_owned(), specs)).unwrap();
    assert_eq!(fresh.strip_suffix(WEB_SOURCES), Some(old.as_ref()));
}

#[test]
fn a_kept_session_goes_on_and_one_with_nothing_kept_is_new() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let kept: Vec<Box<RawValue>> = [r#"{"type":"message","role":"user"}"#, r#"{"type":"message","role":"assistant"}"#]
        .iter()
        .map(|s| RawValue::from_string((*s).into()).unwrap())
        .collect();
    store.items_add("s1", &kept).unwrap();
    let home = tempfile::tempdir().unwrap();
    let (session, items, gone) = resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
    assert_eq!((session.as_str(), gone), ("s1", None));
    assert_eq!(items.iter().map(|i| i.get()).collect::<Vec<_>>(), kept.iter().map(|i| i.get()).collect::<Vec<_>>());
    // a codex thread with no rollout is gone, and says why; no session asked is new
    let (session, items, gone) = resume(&store, home.path(), Some("thread-1"), || "new".into()).unwrap();
    assert_eq!((session.as_str(), items.len(), gone.as_deref()), ("new", 0, Some("no rollout of thread thread-1")));
    let (session, items, gone) = resume(&store, home.path(), None, || "new".into()).unwrap();
    assert_eq!((session.as_str(), items.len(), gone), ("new", 0, None));
}

/// Session "s1" kept in `db`: `turns` user messages, of BASE's
/// instructions and tools, estimated at `tokens` in all.
fn kept_session(db: &stoolap::Database, tokens: u64, turns: usize) {
    let msg = |n: usize| item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "a".repeat(n)}]}));
    let specs = tools(true, false);
    let mut items: Vec<_> = (0..turns).map(|_| msg(0)).collect();
    let each = (tokens - estimated_context(BASE, &specs, &items)) as f64 * JSON_BYTES_PER_TOKEN / turns as f64;
    items = (0..turns).map(|_| msg(each as usize)).collect();
    // the last one to the token
    let mut n = each as usize;
    while estimated_context(BASE, &specs, &items) != tokens {
        n = if estimated_context(BASE, &specs, &items) < tokens { n + 1 } else { n - 1 };
        items[turns - 1] = msg(n);
    }
    Session::new(db.clone()).unwrap().items_add("s1", &items).unwrap();
}

/// The kinds of the requests kept in `db`, in order.
fn kinds(db: &stoolap::Database) -> Vec<String> {
    let mut out = String::new();
    Session::new(db.clone()).unwrap().query("SELECT kind FROM openai_requests ORDER BY id", 4096, &mut out).unwrap();
    out.lines().skip(1).filter(|l| !l.starts_with('(')).map(|l| l.trim().to_owned()).collect()
}

/// A conversation it goes on with (a codex thread, a session
/// after a restart) is estimated before its first request: one past
/// 90% of the window compacts first, not after a refusal; near the
/// line, 89% does not, 91% does.
#[test]
fn a_full_conversation_it_goes_on_with_compacts_before_its_first_request() {
    use super::super::turn::WINDOW;
    use super::super::turn::tests::{answer, server};
    for (share, want) in [(89, vec!["turn"]), (91, vec!["compact", "turn"])] {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        kept_session(&db, WINDOW * share / 100, 4);
        let (url, got) = server(vec![Some(answer(if want.len() == 2 { "sum" } else { "ok" })), Some(answer("ok"))]);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send("go on", &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "), "{share}%");
        assert_eq!(kinds(&db), want, "{share}%");
        let got = got.lock().unwrap();
        let offered = |req: &Value| has_function(&serde_json::value::to_raw_value(&req["tools"]).unwrap(), "job_status");
        assert!(!offered(&got[0]));
        assert_eq!(offered(got.last().unwrap()), share == 91);
    }
}

#[test]
fn compaction_keeps_current_tools_and_answers_them_without_rejoining() {
    use super::super::turn::tests::{answer, calls, output, server};
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let paths = crate::platform::paths::Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    let (hub, _server) = crate::runtime::server::start(&paths).unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let old = tools_with(true, false, &[], false, false, false, false);
    store.prompt_set("s1", "Old instructions.", Some(old.get())).unwrap();
    store.items_add("s1", &[item(&json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Earlier."}]}))]).unwrap();

    let shot = paths.data.join("shot.png");
    let mut encoder = png::Encoder::new(std::fs::File::create(&shot).unwrap(), 1, 1);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0]).unwrap();
    writer.finish().unwrap();
    let (tx, events) = mpsc::channel();
    let jobs = native::jobs::Jobs::new(0, tx.clone(), Session::new(db.clone()).unwrap(), "s1", Some(paths.data.clone()));
    let (job, _) = jobs.start("echo built", dir.path(), Default::default(), Duration::from_secs(5), &AtomicBool::new(false)).unwrap();
    job_ended(&events);
    let questions: Value = serde_json::from_str(include_str!("../../../app/question-example.json")).unwrap();
    let browser = crate::browser::available().then(|| browser_spec_of(crate::runtime::mcp::Query::Visual));
    let mut replies = vec![
        Some(answer("before compaction")),
        Some(answer("summary")),
        Some(calls("status", "job_status", json!({"id":job}))),
        Some(calls("shot", "compare_shots", json!({"before":shot,"after":shot}))),
        Some(calls("edit", "task_accept", json!({"id":1,"add":["another check"]}))),
        Some(calls("ask", "ask", json!({"questions":questions}))),
    ];
    if browser.is_some() {
        replies.push(Some(calls("browser", "browser", json!({"steps":[{"op":"eval","js":"2 + 3"}]}))));
    }
    replies.push(Some(answer("done")));
    let (url, got) = server(replies);
    let (mut own, items) = own_of(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), "s1", dir.path(), &tx);
    let mut local = crate::runtime::server::Local::join(hub.clone(), &paths, "ann").unwrap().with_questions(false).with_task_edits(false);
    let args = serde_json::value::to_raw_value(&json!({"title":"Check the parser"})).unwrap();
    assert!(!local.call("task", Some(&args), "setup", &AtomicBool::new(false)).1);
    local.kept(true);
    own.collab = Collab(Some(local));
    let (mut member, go) = spawn_member(own, items, jobs, tx);
    drop(go);
    assert!(!member.quick_tasks());
    member.send("Use the old list.", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    member.compact().unwrap();
    let mut added = Vec::new();
    loop {
        match events.recv_timeout(Duration::from_secs(5)).unwrap().1 {
            AgentEvent::CompactedTools(names) => added = names,
            AgentEvent::TurnEnd { is_error, error, .. } => {
                assert!(!is_error, "{error}");
                break;
            }
            _ => {}
        }
    }
    for name in ["job_status", "compare_shots", "task_accept.add", "task.rename", "post.retry", "ask", "task.quick"] {
        assert!(added.iter().any(|tool| tool == name), "missing {name}: {added:?}");
    }
    assert!(member.quick_tasks());
    member.send("Use the new tools.", &NO_MODEL).unwrap();
    let last = turn_and_next(&events, Duration::ZERO).0;
    // The server's threads hold the hub, so its browser would stay open until the test process ends.
    hub.personal_mcp.browser.end_member("ann");
    assert_eq!(last.last().map(String::as_str), Some("end: false "));
    let got = got.lock().unwrap();
    assert_eq!(added.iter().any(|tool| tool == "browser"), browser.is_some());
    let new = tools_with(true, false, browser.as_slice(), true, true, true, true);
    for request in &got[..2] {
        assert_eq!(request["tools"], serde_json::from_str::<Value>(old.get()).unwrap());
    }
    for request in &got[2..] {
        assert_eq!(request["tools"], serde_json::from_str::<Value>(new.get()).unwrap());
        assert_eq!(request["prompt_cache_key"], "s1");
    }
    assert!(output(&got[3], "status").contains("built"));
    assert_eq!(output(&got[4], "shot"), "Same pixels (1x1).");
    assert!(output(&got[5], "edit").contains("Changed acceptance criteria"));
    assert!(output(&got[6], "ask").contains("sent. The answer comes as a message."));
    if browser.is_some() {
        assert_eq!(output(&got[7], "browser").lines().next(), Some("1. eval: 5"));
    }
    assert_eq!(store.accept(1).unwrap(), "another check");
    assert_eq!(store.pending_questions().unwrap().len(), 1);
    assert_eq!(store.prompt_of("s1").unwrap().unwrap().1.as_deref(), Some(new.get()));
}

/// One larger than the window: the compaction's own request
/// leaves the oldest user turns out until it fits, so no request is
/// refused; after it, a restart estimates the summary and does not
/// compact again.
#[test]
fn one_larger_than_the_window_is_compacted_in_a_request_that_fits() {
    use super::super::turn::WINDOW;
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    kept_session(&db, WINDOW * 3 / 2, 6);
    let (url, got) = server(vec![Some(answer("sum")), Some(answer("ok")), Some(answer("ok"))]);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    n.send("go on", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    assert_eq!(kinds(&db), ["compact", "turn"]);
    let (size, input) = first_request(&got);
    // 3 of the 6 turns, 64.6k tokens each, and the ask for a summary
    assert!(size <= WINDOW && input.len() == 4, "{size} tokens in {} items", input.len());
    drop(n);
    // a restart on the compacted session: its summary is small
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    n.send("and now", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    assert_eq!(kinds(&db), ["compact", "turn", "turn"]);
}

/// The first request `got`: its tokens as [`estimated_context`] counts
/// them, and its items.
fn first_request(got: &std::sync::Mutex<Vec<serde_json::Value>>) -> (u64, Vec<serde_json::Value>) {
    let sent = got.lock().unwrap()[0].clone();
    let input: Vec<Box<RawValue>> = sent["input"].as_array().unwrap().iter().map(|i| RawValue::from_string(i.to_string()).unwrap()).collect();
    let size = estimated_context(sent["_instructions"].as_str().unwrap(), &RawValue::from_string(sent["tools"].to_string()).unwrap(), &input);
    (size, sent["input"].as_array().unwrap().clone())
}

/// A conversation that fills the window to the token
/// leaves room for the ask for a summary in its first request.
#[test]
fn a_conversation_that_fills_the_window_is_cut_for_the_ask_too() {
    use super::super::turn::WINDOW;
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    kept_session(&db, WINDOW, 4);
    let (url, got) = server(vec![Some(answer("sum")), Some(answer("ok"))]);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    n.send("go on", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    assert_eq!(kinds(&db), ["compact", "turn"]);
    let (size, input) = first_request(&got);
    // 3 of the 4 turns, and the ask
    assert!(size <= WINDOW && input.len() == 4, "{size} tokens in {} items", input.len());
}

/// One user turn whose tool output is past the window
/// alone: the output is cut before the first request, its call kept
/// with it.
#[test]
fn one_turn_past_the_window_has_its_output_cut_before_the_first_request() {
    use super::super::turn::WINDOW;
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let items = [
        serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "read the log"}]}),
        serde_json::json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": "{\"command\":\"cat log\"}"}),
        serde_json::json!({"type": "function_call_output", "call_id": "c1", "output": "a".repeat(WINDOW as usize * 6)}),
    ];
    Session::new(db.clone()).unwrap().items_add("s1", &items.iter().map(item).collect::<Vec<_>>()).unwrap();
    let (url, got) = server(vec![Some(answer("sum")), Some(answer("ok"))]);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    n.send("go on", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    assert_eq!(kinds(&db), ["compact", "turn"]);
    let (size, input) = first_request(&got);
    assert!(size <= WINDOW, "{size} tokens");
    assert_eq!(input.len(), 4);
    assert_eq!((&input[1]["call_id"], &input[2]["call_id"]), (&serde_json::json!("c1"), &serde_json::json!("c1")));
    assert!(input[2]["output"].as_str().unwrap().len() < 100, "{}", input[2]["output"]);
}

/// /stop while the compaction before the first request
/// runs ends the turn with the conversation as it was kept; the next
/// start decides the same.
#[test]
fn a_stop_in_the_compaction_before_the_first_request_keeps_the_conversation() {
    use super::super::turn::WINDOW;
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    kept_session(&db, WINDOW * 95 / 100, 4);
    let mut before = Vec::new();
    Session::new(db.clone()).unwrap().items_of("s1", &mut before).unwrap();
    let (url, got) = server(vec![None, Some(answer("sum")), Some(answer("ok"))]);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    n.send("go on", &NO_MODEL).unwrap();
    // the compaction's request waits on the server
    let start = Instant::now();
    while got.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let start = Instant::now();
    n.interrupt().unwrap();
    let (ended, _) = turn_and_next(&events, Duration::ZERO);
    assert!(ended.last().is_some_and(|e| e.starts_with("end: ")), "{ended:?}");
    assert!(start.elapsed() < Duration::from_secs(5), "/stop cut the wait");
    // kept as it was, the message too
    let mut after = Vec::new();
    Session::new(db.clone()).unwrap().items_of("s1", &mut after).unwrap();
    assert_eq!(after[..before.len()].iter().map(|i| i.get()).collect::<Vec<_>>(), before.iter().map(|i| i.get()).collect::<Vec<_>>());
    drop(n);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    n.send("go on", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    assert_eq!(kinds(&db).iter().filter(|k| *k == "compact").count(), 2, "{:?}", kinds(&db));
}

/// What the estimate costs a member's start:
/// a 1 MB conversation of text, tool calls and reasoning, and a 20 MB
/// one that holds 16 images of 1 MB too. Run alone:
/// cargo test --release estimate_cost -- --ignored --nocapture
#[test]
#[ignore]
fn estimate_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let raw = |v: Value| RawValue::from_string(v.to_string()).unwrap();
    // a round as a turn keeps it: ~10 KB
    let round = |n: usize| {
        [
            raw(serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": format!("ask {n}\n{}", "x".repeat(2_000))}]})),
            raw(serde_json::json!({"type": "reasoning", "summary": [], "encrypted_content": "e".repeat(3_000)})),
            raw(serde_json::json!({"type": "function_call", "call_id": format!("c{n}"), "name": "shell", "arguments": "{\"command\":\"cargo test -q\"}"})),
            raw(serde_json::json!({"type": "function_call_output", "call_id": format!("c{n}"), "output": "ok \"quoted\"\n".repeat(300)})),
            raw(serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "done ".repeat(200)}]})),
        ]
    };
    let small: Vec<Box<RawValue>> = (0..100).flat_map(round).collect();
    let mut large: Vec<Box<RawValue>> = (0..400).flat_map(round).collect();
    let url = format!("data:image/png;base64,{}", "A".repeat(1 << 20));
    large.extend(
        (0..16).map(|n| {
            raw(serde_json::json!({"type": "function_call_output", "call_id": format!("i{n}"), "output": [{"type": "input_image", "image_url": url}]}))
        }),
    );
    let specs = tools(true, false);
    for (what, items) in [("1 MB", &small), ("20 MB with 16 images", &large)] {
        let bytes: usize = items.iter().map(|i| i.get().len()).sum();
        let (allocs, heap) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        let tokens = estimated_context(BASE, &specs, items);
        let took = start.elapsed();
        let (allocs, heap) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - heap);
        println!("{what}: {bytes} bytes, {} items, {tokens} tokens: {took:?}, {allocs} allocations, {heap} bytes", items.len());
    }
}

/// What the estimate counts: an image at codex's 1844 tokens, not its
/// bytes; encrypted reasoning at 3/4 of its length less 650 bytes.
#[test]
fn an_image_and_encrypted_reasoning_are_estimated_as_codex_does() {
    let raw = |v: Value| RawValue::from_string(v.to_string()).unwrap();
    let url = format!("data:image/png;base64,{}", "A".repeat(400_000));
    let image = raw(serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_image", "image_url": url}]}));
    let none = raw(serde_json::json!({"type": "message", "role": "user", "content": []}));
    assert_eq!(estimated_item(&image), estimated_item(&none) + 1844 + 9, "1844 and the part's own JSON");
    let shot = raw(serde_json::json!({"type": "function_call_output", "call_id": "c", "output": [{"type": "input_image", "image_url": url}]}));
    let none = raw(serde_json::json!({"type": "function_call_output", "call_id": "c", "output": []}));
    assert_eq!(estimated_item(&shot), estimated_item(&none) + 1844 + 9);
    let sealed = raw(serde_json::json!({"type": "reasoning", "summary": [], "encrypted_content": "x".repeat(4_000)}));
    let open = raw(serde_json::json!({"type": "reasoning", "summary": [], "encrypted_content": ""}));
    assert_eq!(estimated_item(&sealed), estimated_item(&open) + (3_000_u64 - 650).div_ceil(4));
    // text: its JSON at 4.1 bytes a token
    let text = raw(serde_json::json!({"type": "function_call_output", "call_id": "c", "output": "b".repeat(4_100)}));
    assert_eq!(estimated_item(&text), estimated_tokens(text.get().len(), true));
}

#[test]
fn a_codex_thread_goes_on_from_its_rollout_read_once() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("sessions/2026/12/07");
    std::fs::create_dir_all(&dir).unwrap();
    let rollout = dir.join("rollout-2026-12-07T10-00-00-t1.jsonl");
    let lines = [
        r#"{"ordinal":0,"type":"session_meta","payload":{"id":"t1"}}"#,
        r#"{"ordinal":1,"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}}"#,
        r#"{"ordinal":2,"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"hello"}]}}"#,
    ];
    std::fs::write(&rollout, lines.join("\n")).unwrap();
    let (session, items, gone) = resume(&store, home.path(), Some("t1"), || "new".into()).unwrap();
    assert_eq!((session.as_str(), items.len(), gone), ("t1", 2, None), "the thread's id goes on");
    // kept: the next start reads the store, not the rollout
    std::fs::remove_file(&rollout).unwrap();
    let (session, again, _) = resume(&store, home.path(), Some("t1"), || "new".into()).unwrap();
    assert_eq!(session, "t1");
    assert_eq!(again.iter().map(|i| i.get()).collect::<Vec<_>>(), items.iter().map(|i| i.get()).collect::<Vec<_>>());
    // a rollout with no message the member can use is gone too
    std::fs::write(dir.join("rollout-2026-12-07T11-00-00-t3.jsonl"), r#"{"ordinal":0,"type":"session_meta","payload":{"id":"t3"}}"#).unwrap();
    let (_, _, gone) = resume(&store, home.path(), Some("t3"), || "new".into()).unwrap();
    assert_eq!(gone.as_deref(), Some("thread t3 holds no message"));
    // back on codex, the OpenAI rows move to a name of their own: the
    // next move reads the thread again, with what codex added
    store.openai_move("t1", "t1~openai-1").unwrap();
    let mut moved = Vec::new();
    store.items_of("t1~openai-1", &mut moved).unwrap();
    assert_eq!(moved.len(), 2);
    // a call codex ended before its output is not read: only messages
    // are, so no call is left open
    let call = r#"{"ordinal":3,"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"c1","arguments":"{}"}}"#;
    let later = r#"{"ordinal":4,"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"later"}]}}"#;
    std::fs::write(&rollout, [&lines[..], &[call, later]].concat().join("\n")).unwrap();
    let (session, items, _) = resume(&store, home.path(), Some("t1"), || "new".into()).unwrap();
    assert_eq!((session.as_str(), items.len()), ("t1", 3));
    assert!(items.iter().all(|i| !i.get().contains("c1")) && items[2].get().contains("later"));
    let mut kept = Vec::new();
    store.items_of("t1", &mut kept).unwrap();
    assert_eq!(kept.len(), 3);
}

/// A codex thread moved to OpenAI goes to the
/// service once in its first request, the OpenAI answer is kept across
/// a restart, and moved aside, the thread is read again with what codex
/// added after it, without the OpenAI turns.
#[test]
fn a_thread_moved_to_openai_is_sent_once_and_its_openai_turns_kept() {
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("sessions/2026/12/08");
    std::fs::create_dir_all(&dir).unwrap();
    let rollout = dir.join("rollout-2026-12-08T10-00-00-s1.jsonl");
    let say = |n: u32, role: &str, kind: &str, text: &str| {
        format!(r#"{{"ordinal":{n},"type":"response_item","payload":{{"type":"message","role":"{role}","content":[{{"type":"{kind}","text":"{text}"}}]}}}}"#)
    };
    let lines = [
        r#"{"ordinal":0,"type":"session_meta","payload":{"id":"s1"}}"#.to_owned(),
        say(1, "user", "input_text", "on codex"),
        say(2, "assistant", "output_text", "codex says"),
    ];
    std::fs::write(&rollout, lines.join("\n")).unwrap();
    resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
    let (url, got) = server(vec![Some(answer("openai says")), Some(answer("ok"))]);
    for ask in ["on openai", "after a restart"] {
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send(ask, &NO_MODEL).unwrap();
        let (end, _) = turn_and_next(&events, Duration::ZERO);
        assert_eq!(end.last().map(String::as_str), Some("end: false "));
    }
    let got = got.lock().unwrap();
    assert_eq!(texts(&got[0]), ["on codex", "codex says", "on openai"]);
    assert_eq!(texts(&got[1]), ["on codex", "codex says", "on openai", "openai says", "after a restart"]);
    // moved back and to OpenAI again: the thread with codex's turn after it
    store.openai_move("s1", "s1~openai-1").unwrap();
    let more = [lines[0].clone(), lines[1].clone(), lines[2].clone(), say(3, "user", "input_text", "back on codex")];
    std::fs::write(&rollout, more.join("\n")).unwrap();
    let (_, items, _) = resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
    let text = |i: &RawValue| serde_json::from_str::<Value>(i.get()).unwrap()["content"][0]["text"].as_str().unwrap().to_owned();
    assert_eq!(items.iter().map(|i| text(i)).collect::<Vec<_>>(), ["on codex", "codex says", "back on codex"]);
    let mut kept = Vec::new();
    store.items_of("s1~openai-1", &mut kept).unwrap();
    assert_eq!(kept.len(), 6, "the OpenAI turns stay saved");
}

/// A session begun on the old "native/X" goes on as
/// "openai/X" with the same model, instructions, tools and cache key,
/// its conversation the one before and the new turn after it.
#[test]
fn a_session_begun_on_the_old_prefix_goes_on_with_the_same_bytes() {
    use super::super::turn::tests::{answer, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (url, got) = server(vec![Some(answer("one")), Some(answer("two"))]);
    for (model, ask) in [("native/gpt-test", "first"), ("openai/gpt-test", "after the rename")] {
        let (mut n, events, _dir, go) = member_at(&url, Some(model), db.clone());
        drop(go);
        n.send(ask, &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    }
    let got = got.lock().unwrap();
    for key in ["model", "_instructions", "tools", "prompt_cache_key"] {
        assert_eq!(got[0][key], got[1][key], "{key}");
    }
    assert_eq!(got[1]["model"], "gpt-test");
    assert_eq!(texts(&got[1]), ["first", "one", "after the rename"]);
}

#[test]
fn an_advisor_report_appends_only_the_new_turn() {
    use super::super::turn::tests::{answer, server};
    use crate::runtime::hub::REPORT_INSTRUCTION;

    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (url, got) = server(vec![Some(answer("prior reply")), Some(answer("next reply"))]);
    let (mut member, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
    drop(go);
    for text in ["prior turn", REPORT_INSTRUCTION] {
        member.send(text, &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    }
    let got = got.lock().unwrap();
    for key in ["model", "_instructions", "tools", "prompt_cache_key"] {
        assert_eq!(got[0][key], got[1][key], "{key}");
    }
    let earlier = got[0]["input"].as_array().unwrap();
    let report = got[1]["input"].as_array().unwrap();
    assert_eq!(&report[..earlier.len()], earlier);
    assert_eq!(texts(&got[1]), ["prior turn", "prior reply", REPORT_INSTRUCTION]);
}

#[test]
fn a_migrated_disk_session_replays_its_raw_items_and_cache_key() {
    if !alone("a_migrated_disk_session_replays_its_raw_items_and_cache_key") {
        return;
    }
    use super::super::turn::tests::{answer, server_on};
    use crate::store::openai_migration;
    let disk = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", disk.path().join("db").display());
    let legacy = stoolap::Database::open(&dsn).unwrap();
    openai_migration::old_schema(&legacy);
    let session = "native-saved";
    let item = r#"{ "type":"reasoning", "id":"rs_test", "encrypted_content":"unchanged", "summary":[] }"#;
    legacy.execute("INSERT INTO sessions (name, session) VALUES ('ann', $1)", (session,)).unwrap();
    legacy.execute("INSERT INTO native_items (session, item) VALUES ($1, $2)", (session, item)).unwrap();
    legacy.execute("INSERT INTO native_prompts (session, instructions) VALUES ($1, 'the kept instructions')", (session,)).unwrap();
    drop(legacy);

    let db = stoolap::Database::open(&dsn).unwrap();
    openai_migration::init(&db, disk.path()).unwrap();
    let saved = Session::new(db.clone()).unwrap().saved_session("ann").unwrap().unwrap().0;
    assert_eq!(saved, session);
    let (url, got) = server_on(vec![Some(answer("continued"))], true);
    let (mut n, events, _dir, go) = member_on_session(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), &saved);
    drop(go);
    n.send("go on", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    n.kill();
    assert!(matches!(events.recv_timeout(Duration::from_secs(5)), Ok((_, AgentEvent::Exited))), "the member did not close its disk session");
    assert!(n.wait());
    let got = got.lock().unwrap();
    assert_eq!(got[0]["prompt_cache_key"], session);
    assert_eq!(got[0]["_instructions"], "the kept instructions");
    assert!(got[0]["_raw"].as_str().unwrap().contains(item));
}

/// A session saved before move_lines was listed goes on with
/// the tools and instructions it was sent with, its items and its
/// call/output pairs byte for byte; move_lines comes with a new session.
#[test]
fn a_session_saved_before_move_lines_goes_on_with_its_own_tools() {
    use super::super::turn::tests::{answer, server_on};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let mut old: Value = serde_json::from_str(tools(false, false).get()).unwrap();
    // collab's tools sit in a namespace among the others
    for spec in old.as_array_mut().unwrap() {
        if let Some(inner) = spec["tools"].as_array_mut() {
            inner.retain(|t| t["name"] != "move_lines");
        }
    }
    let old = old.to_string();
    let items = [
        r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"split it"}]}"#,
        r#"{"type":"function_call","call_id":"c1","name":"apply_patch","arguments":"{\"patch\":\"x\"}"}"#,
        r#"{"type":"function_call_output","call_id":"c1","output":"Success."}"#,
    ];
    let raw: Vec<Box<RawValue>> = items.iter().map(|s| RawValue::from_string((*s).into()).unwrap()).collect();
    store.items_add("before-1099", &raw).unwrap();
    // Even an obsolete tool note stays in the saved prefix.
    let kept = "`COLLAB_TOOLS=default collab` gives the full set.";
    store.prompt_set("before-1099", kept, Some(&old)).unwrap();
    store.call_started("before-1099", "c1", "apply_patch").unwrap();
    store.call_done("before-1099", "c1", "Success.", false).unwrap();
    db.execute("INSERT INTO sessions (name, session) VALUES ('ann', 'before-1099')", ()).unwrap();
    let (url, got) = server_on(vec![Some(answer("went on"))], true);
    let (mut n, events, _dir, go) = member_on_session(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), "before-1099");
    drop(go);
    n.send("go on", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    let got = got.lock().unwrap();
    let sent: Value = serde_json::from_str(got[0]["_raw"].as_str().unwrap()).unwrap();
    assert_eq!(sent["tools"].to_string(), old, "the tools it was sent with");
    assert!(!sent["tools"].to_string().contains("move_lines"));
    assert!(!sent["tools"].to_string().contains(r#""name":"ask""#));
    assert_eq!(sent["prompt_cache_key"], "before-1099");
    assert_eq!((sent["input"][0]["role"].as_str(), sent["input"][0]["content"][0]["text"].as_str()), (Some("developer"), Some(kept)));
    let body = got[0]["_raw"].as_str().unwrap();
    assert!(items.iter().all(|i| body.contains(i)), "{body}");
    let input = sent["input"].as_array().unwrap();
    let pairs = |kind: &str| input.iter().filter(|i| i["type"] == kind && i["call_id"] == "c1").count();
    assert_eq!((pairs("function_call"), pairs("function_call_output")), (1, 1));
    // a new session gets move_lines
    assert!(tools(false, false).get().contains(r#""name":"move_lines""#));
}

#[test]
fn a_new_job_status_session_sends_its_tool_and_keeps_the_cache_key() {
    use super::super::turn::tests::{answer, calls, server_on};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let session = "job-status-session";
    let (_, specs, _) = prompt(&store, session, &[], || (BASE.into(), tools_with(true, false, &[], false, true, true, true))).unwrap();
    assert!(has_function(&specs, "compare_shots"));
    assert!(has_function(&specs, "job_status"));
    assert!(has_task_edits(&specs));
    assert!(!has_function(&kept_tools(None), "job_status"));
    assert!(!has_task_edits(&kept_tools(None)));
    let (url, got) = server_on(vec![Some(calls("j1", "job_status", serde_json::json!({"id": "b123456"}))), Some(answer("done"))], true);
    let (mut member, events, _dir, go) = member_on_session(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), session);
    drop(go);
    member.send("check that job", &NO_MODEL).unwrap();
    assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 2);
    let expected: Value = serde_json::from_str(specs.get()).unwrap();
    for request in got.iter() {
        assert_eq!(request["prompt_cache_key"], session);
        assert_eq!(request["tools"], expected);
    }
    let outcomes: Vec<_> = got[1]["input"].as_array().unwrap().iter().filter(|i| i["type"] == "function_call_output" && i["call_id"] == "j1").collect();
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0]["output"].as_str().unwrap().contains("job_status refused"));
}

#[test]
fn native_compare_shots_sends_the_summary_and_two_images_in_one_output() {
    use super::super::turn::tests::{answer, calls, server_on};
    use crate::platform::paths::Paths;
    use crate::runtime::{hub::Hub, server::Local};
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths.make_data().unwrap();
    let shots = paths.data.join("shots");
    std::fs::create_dir_all(&shots).unwrap();
    for (name, sample) in [("a.png", 0), ("b.png", 255)] {
        let file = std::fs::File::create(shots.join(name)).unwrap();
        let mut writer = png::Encoder::new(file, 1, 1);
        writer.set_color(png::ColorType::Grayscale);
        let mut writer = writer.write_header().unwrap();
        writer.write_image_data(&[sample]).unwrap();
        writer.finish().unwrap();
    }
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
    let store = Session::new(db.clone()).unwrap();
    let (_, specs, _) = prompt(&store, "s1", &[], || (BASE.into(), tools_with(true, false, &[], false, false, false, true))).unwrap();
    let args = json!({"before": shots.join("a.png"), "after": shots.join("b.png")});
    let (url, got) = server_on(vec![Some(calls("cmp", "compare_shots", args)), Some(answer("done"))], true);
    let (tx, _events) = mpsc::channel();
    let (mut own, mut items) = own_of(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), "s1", dir.path(), &tx);
    own.collab = Collab(Some(Local::join(hub, &paths, "ann").unwrap()));
    let (_, answers) = mpsc::channel();
    let settings = Settings { model: "gpt-test", effort: None, mode: "default", window: None, speed: None };
    assert!(turn(&mut own, (Some("compare"), None, None), &[], &settings, &mut items, &answers, &AtomicBool::new(false), &mut |_| {}));
    let got = got.lock().unwrap();
    let outputs: Vec<_> = got[1]["input"].as_array().unwrap().iter().filter(|i| i["type"] == "function_call_output").collect();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0]["call_id"], "cmp");
    assert_eq!(got[1]["prompt_cache_key"], "s1");
    assert_eq!(got[1]["tools"], serde_json::from_str::<Value>(specs.get()).unwrap());
    let parts = outputs[0]["output"].as_array().unwrap();
    assert_eq!(parts.len(), 3);
    assert!(parts[0]["text"].as_str().unwrap().contains("Changed pixels: 1"));
    for image in &parts[1..] {
        assert_eq!(image["type"], "input_image");
        assert!(image["image_url"].as_str().unwrap().starts_with("data:image/png;base64,"));
    }
    assert_ne!(parts[1]["image_url"], parts[2]["image_url"]);
}

#[cfg(target_os = "linux")]
#[test]
fn native_browser_site_uses_only_the_kept_session_capability() {
    use super::super::turn::tests::{answer, calls, server_on};
    use crate::mcp_tools::Approval;
    use crate::platform::paths::Paths;
    use crate::runtime::{forward::Card, hub::Hub, server::Local};
    use serde_json::json;

    if !crate::browser::available() {
        return;
    }
    for sites in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::new(root.path().to_owned(), root.path().join("sock"));
        paths.make_data().unwrap();
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
        let store = Session::new(db.clone()).unwrap();
        use crate::runtime::mcp::Query;
        let browser = browser_spec_of(if sites { Query::Site } else { Query::Visual });
        let (_, specs, _) =
            prompt(&store, "s1", &[], || (BASE.into(), tools_with(true, false, std::slice::from_ref(&browser), true, false, false, false))).unwrap();
        assert_eq!(kept_browser(&specs), Some(browser));
        let args = json!({"steps":[{"op":"open","url":"http://site.test/path?secret=value"}]});
        let (url, got) = server_on(vec![Some(calls("open", "browser", args)), Some(answer("done"))], true);
        let (tx, _events) = mpsc::channel();
        let (mut own, mut items) = own_of(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), "s1", root.path(), &tx);
        own.collab = Collab(Some(Local::join(hub.clone(), &paths, "ann").unwrap()));
        let (cards, rx) = mpsc::channel();
        let rx = Mutex::new(rx);
        hub.set_forwarded(cards, false);
        std::thread::scope(|scope| {
            let answer = sites.then(|| {
                scope.spawn(|| {
                    let (_, card) = rx.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap();
                    let Card::Ask { event, answer, .. } = card else { panic!("Expected the origin card") };
                    assert!(matches!(*event, AgentEvent::BrowserAsk { origin, .. } if origin == "http://site.test:80"));
                    answer.send(Approval::Deny).unwrap();
                })
            });
            let (_, answers) = mpsc::channel();
            let settings = Settings { model: "gpt-test", effort: None, mode: "default", window: None, speed: None };
            assert!(turn(&mut own, (Some("open a site"), None, None), &[], &settings, &mut items, &answers, &AtomicBool::new(false), &mut |_| {}));
            if let Some(answer) = answer {
                answer.join().unwrap();
            }
        });
        assert!(rx.lock().unwrap().try_recv().is_err());
        let got = got.lock().unwrap();
        assert_eq!(got[1]["tools"], serde_json::from_str::<Value>(specs.get()).unwrap());
        let response = got[1]["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output").unwrap();
        let text = response["output"].as_str().unwrap();
        if sites {
            assert!(text.contains("Site approval was denied for http://site.test:80") && !text.contains("secret"), "{text}");
            assert!(hub.personal_mcp.browser.process("ann").is_none());
        } else {
            assert!(text.contains("Blocked: site.test:80"), "{text}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn native_browser_shot_sends_steps_and_one_image_or_refuses_before_open() {
    use super::super::turn::tests::{answer, calls, server_on};
    use crate::platform::paths::Paths;
    use crate::runtime::{hub::Hub, server::Local};
    use serde_json::json;
    if !crate::browser::available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths.make_data().unwrap();
    std::fs::write(
        dir.path().join("fixture.html"),
        r#"<!doctype html><button onclick="document.querySelector('p').textContent='Approved'">Approve</button><p id="status">Waiting</p>"#,
    )
    .unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
    let store = Session::new(db.clone()).unwrap();
    let (_, specs, _) = prompt(&store, "s1", &[], || (BASE.into(), tools_with(true, false, &[browser_spec()], false, false, false, false))).unwrap();
    let (args, change) = if let Some(replay) = std::env::var_os("COLLAB_BROWSER_WEB_FIXTURE") {
        let worktrees = paths.data.join("worktrees");
        std::fs::create_dir_all(&worktrees).unwrap();
        std::os::unix::fs::symlink(std::fs::canonicalize(replay).unwrap(), worktrees.join("ann")).unwrap();
        (
            json!({"steps":[
                {"op":"open","file":"site-replay.html"}, {"op":"click","target":"button[data-id$='.plan.actions.approve']"}, {"op":"read"}, {"op":"shot"}
            ]}),
            "Approved plan #2.",
        )
    } else {
        (
            json!({"steps":[{"op":"open","file":"fixture.html"}, {"op":"click","target":"button"}, {"op":"read","target":"#status"}, {"op":"shot"}]}),
            "Section text:\nApproved",
        )
    };
    let (url, got) = server_on(
        vec![Some(calls("no", "browser", args.clone())), Some(answer("cannot see")), Some(calls("yes", "browser", args)), Some(answer("done"))],
        true,
    );
    let (tx, _events) = mpsc::channel();
    let (mut own, mut items) = own_of(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), "s1", dir.path(), &tx);
    own.collab = Collab(Some(Local::join(hub.clone(), &paths, "ann").unwrap()));
    let (_, answers) = mpsc::channel();
    let stop = AtomicBool::new(false);
    let settings = Settings { model: "gpt-test", effort: None, mode: "default", window: None, speed: None };
    let mut events = Vec::new();
    own.no_images = Some("the test endpoint takes no images".into());
    assert!(turn(&mut own, (Some("try without images"), None, None), &[], &settings, &mut items, &answers, &stop, &mut |e| events.push(e)));
    assert!(hub.personal_mcp.browser.process("ann").is_none());
    assert!(store.call_of("s1", "no").unwrap().is_none());
    own.no_images = None;
    assert!(turn(&mut own, (Some("try with images"), None, None), &[], &settings, &mut items, &answers, &stop, &mut |e| events.push(e)));
    let got = got.lock().unwrap();
    let result = |at: usize, id: &str| {
        &got[at]["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output" && i["call_id"] == id).unwrap()["output"]
    };
    assert_eq!(result(1, "no"), "Shot refused: the test endpoint takes no images. No step ran.");
    assert_eq!(got[3]["tools"], serde_json::from_str::<Value>(specs.get()).unwrap());
    let parts = result(3, "yes").as_array().unwrap();
    assert_eq!(parts.len(), 2);
    let text = parts[0]["text"].as_str().unwrap();
    assert_eq!(parts[0]["type"], "input_text");
    assert!(text.contains("2. click:") && text.contains("3. read:") && text.contains(change) && text.contains("4. shot:"), "{text}");
    assert_eq!(parts[1]["type"], "input_image");
    let jpeg = parts[1]["image_url"].as_str().unwrap().strip_prefix("data:image/jpeg;base64,").unwrap();
    crate::browser::assert_jpeg_reply(jpeg, text, "Viewport");
    let Some(store::Call::Done { text, is_error: false }) = store.call_of("s1", "yes").unwrap() else { panic!("missing kept shot") };
    let kept = crate::browser::Output::from_record(text, false).image.unwrap();
    assert!(kept.mime_and_data() == ("image/jpeg", jpeg), "Kept image differs");
    let mut interrupted = vec![item(&json!({"type":"function_call", "name":"browser", "call_id":"yes", "arguments":"{}"}))];
    give_outputs(&store, "s1", &mut interrupted, false).unwrap();
    let recovered: Value = serde_json::from_str(interrupted[1].get()).unwrap();
    assert!(&recovered["output"] == result(3, "yes"), "Recovered browser output differs");
    assert!(
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolResult { text, .. } => Some(text),
                _ => None,
            })
            .all(|text| !text.contains(jpeg))
    );
    let (pid, profile) = hub.personal_mcp.browser.process("ann").unwrap();
    hub.personal_mcp.browser.end_member("ann");
    assert!(!profile.exists() && !Path::new("/proc").join(pid.to_string()).exists());
}

#[test]
fn native_question_runs_through_openai_in_plan_and_auto() {
    use super::super::turn::tests::{answer, calls, server_on};
    use crate::platform::paths::Paths;
    use crate::runtime::{hub::Hub, server::Local};
    use crate::store::questions::Answer;
    use serde_json::json;

    let questions: Value = serde_json::from_str(include_str!("../../../app/question-example.json")).unwrap();
    for mode in ["plan", "auto"] {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        paths.make_data().unwrap();
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
        hub.set_person("robin");
        hub.set_roster(vec!["ann".into(), "bob".into()]);
        let (posts, listener) = mpsc::channel();
        hub.set_listener(posts);
        let (url, http) = server_on(vec![Some(calls("q1", "ask", json!({"questions": questions}))), Some(answer("asked")), Some(answer("continued"))], true);
        let (tx, _events) = mpsc::channel();
        let store = Session::new(db.clone()).unwrap();
        let fresh = || (BASE.to_owned(), tools_with(true, false, &[], true, false, false, false));
        let (_, kept, _) = prompt(&store, "s1", &[], fresh).unwrap();
        let (mut own, mut items) = own_of(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), "s1", dir.path(), &tx);
        own.collab = Collab(Some(Local::join(hub.clone(), &paths, "ann").unwrap()));
        own.live.planning.store(mode == "plan", Ordering::Release);
        let (_, answers) = mpsc::channel();
        let stop = AtomicBool::new(false);
        let set = Settings { model: "gpt-test", effort: None, mode, window: None, speed: None };
        let mut events = Vec::new();
        assert!(turn(&mut own, (Some("ask for a choice"), None, None), &[], &set, &mut items, &answers, &stop, &mut |e| events.push(e)));
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Ask { .. })));
        let opening = listener.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(opening.mentions, ["robin"]);
        let chosen = [Answer { selected: vec![0], other: String::new() }, Answer { selected: vec![0, 1], other: " @bob and @all are literal here. ".into() }];
        assert!(hub.answer_question(opening.id, "robin", Some(&chosen), true).unwrap());
        let outcome = listener.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(outcome.mentions, ["ann"]);
        let wake = crate::runtime::hub::QuestionWake::new(&hub, "ann", vec![outcome.id]);
        assert!(turn(&mut own, (Some(&outcome.body), Some(&wake), None), &[], &set, &mut items, &answers, &stop, &mut |_| {}));
        assert!(hub.read(Session::question_deliveries).unwrap().is_empty());
        assert!(!turn(&mut own, (Some(&outcome.body), Some(&wake), None), &[], &set, &mut items, &answers, &stop, &mut |_| {}));
        assert_eq!(items.iter().filter(|i| i.get().contains("literal here")).count(), 1);
        let http = http.lock().unwrap();
        let requests: Vec<Value> = http.iter().map(|r| serde_json::from_str(r["_raw"].as_str().unwrap()).unwrap()).collect();
        assert_eq!(requests.len(), 3);
        assert!(requests.iter().all(|r| r["prompt_cache_key"] == "s1"));
        let tools_field = format!(r#""tools":{}"#, kept.get());
        assert!(http.iter().all(|r| r["_raw"].as_str().unwrap().contains(&tools_field)));
        let reply = requests[1]["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output" && i["call_id"] == "q1").unwrap();
        assert_eq!(reply["output"], format!("Question #{} sent. The answer comes as a message. End your turn.", opening.id));
        assert_eq!(requests[2]["input"].as_array().unwrap().iter().filter(|i| i.to_string().contains("literal here")).count(), 1);
    }
}

/// collab ends when the text of an allowed post to another project went and
/// its result is not kept. The next start sends nothing and asks nothing: the
/// model reads that the result is unknown. A kept result comes back as it is.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_restart_does_not_repeat_a_post_to_another_project() {
    use super::super::turn::tests::{answer, calls, output, server};
    use crate::mcp_tools::Approval;
    use crate::platform::{ipc, paths::Paths};
    use crate::runtime::{forward::Card, hub::Hub, server::Local};
    use serde_json::json;
    use std::io::{BufRead, BufReader, Read, Write};

    let temp = tempfile::tempdir().unwrap();
    // SAFETY: nextest gives each test a process, and no thread runs yet.
    unsafe { std::env::set_var("COLLAB_HOME", temp.path().join("h")) };
    let group = |name: &str| {
        let root = temp.path().join(name);
        std::fs::create_dir(&root).unwrap();
        let paths = Paths::for_dir(&root).unwrap();
        paths.make_data().unwrap();
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        (paths, db)
    };
    let ((here, db), (there, _db)) = (group("Paper Kite"), group("Green Fern"));
    let listener = ipc::bind(&there.sock).unwrap();
    // The other group takes the text. What the store holds then is what a
    // restart finds.
    let (seen, at_end) = (Session::new(db.clone()).unwrap(), stoolap::Database::open_in_memory().unwrap());
    crate::store::init_schema(&at_end).unwrap();
    let found = Session::new(at_end.clone()).unwrap();
    let other = std::thread::spawn(move || {
        loop {
            let mut stream = ipc::next(&listener).unwrap();
            let mut reader = BufReader::new(ipc::clone(&stream).unwrap());
            let mut head = String::new();
            // a look whether the group runs says nothing
            if reader.read_line(&mut head).is_ok_and(|n| n > 0) {
                stream.write_all(b"ok\n").unwrap();
                let mut body = [0; 3];
                reader.read_exact(&mut body).unwrap();
                assert_eq!(&body, b"Hi.");
                let mut items = Vec::new();
                seen.items_of("s1", &mut items).unwrap();
                found.items_add("s1", &items).unwrap();
                assert!(matches!(seen.call_of("s1", "c1").unwrap(), Some(store::Call::Started(_))));
                found.call_started("s1", "c1", "post").unwrap();
                return listener;
            }
        }
    });

    let hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
    let (tx, cards) = mpsc::channel();
    hub.set_forwarded(tx, false);
    let person = std::thread::spawn(move || {
        let Ok((_, Card::Ask { answer, .. })) = cards.recv_timeout(Duration::from_secs(10)) else { panic!("no card") };
        answer.send(Approval::Once).unwrap();
        cards
    });
    let go = |db: &stoolap::Database, text: &str, answers: Vec<Option<String>>| {
        let (url, got) = server(answers);
        let (tx, _events) = mpsc::channel();
        let (mut own, _) = own_of(&url, Some("openai/gpt-test"), db.clone(), Box::new(auth::Token("sk-test".into())), "s1", temp.path(), &tx);
        own.collab = Collab(Some(Local::join(hub.clone(), &here, "ann").unwrap()));
        let (_, mut items, _) = resume(&own.store, temp.path(), Some("s1"), || "s1".into()).unwrap();
        let (_, answers) = mpsc::channel();
        let set = Settings { model: "gpt-test", effort: None, mode: "auto", window: None, speed: None };
        assert!(turn(&mut own, (Some(text), None, None), &[], &set, &mut items, &answers, &AtomicBool::new(false), &mut |_| {}));
        got.lock().unwrap().last().unwrap().clone()
    };
    let post = json!({"kind": "finding", "body": "Hi.", "to": there.root.display().to_string()});
    let kept = go(&db, "Tell them.", vec![Some(calls("c1", "post", post)), Some(answer("ok"))]);
    let (listener, cards) = (other.join().unwrap(), person.join().unwrap());
    listener.set_nonblocking(true).unwrap();
    while listener.accept().is_ok() {}

    let lost = go(&at_end, "Go on.", vec![Some(answer("ok"))]);
    let told = output(&lost, "c1");
    assert!(told.contains("its result is unknown") && told.ends_with("Do not repeat a post that had `to`: tell the person."), "{told}");
    let again = go(&db, "Go on.", vec![Some(answer("ok"))]);
    let told = output(&again, "c1");
    assert!(told.starts_with("The message was sent, but the other group did not confirm it.") && told == output(&kept, "c1"), "{told}");
    for request in [&lost, &again] {
        let outputs = request["input"].as_array().unwrap().iter().filter(|i| i["type"] == "function_call_output" && i["call_id"] == "c1");
        assert_eq!(outputs.count(), 1);
    }
    assert!(listener.accept().is_err() && cards.try_recv().is_err(), "sent or asked again");
}

#[test]
fn a_rewind_forks_the_conversation_at_a_reply_and_keeps_the_old_one() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let raw = |s: &str| RawValue::from_string(s.into()).unwrap();
    let all = vec![
        raw(r#"{"type":"message","role":"user","content":"one"}"#),
        raw(r#"{"type":"message","role":"assistant","content":"first"}"#),
        raw(r#"{"type":"message","role":"user","content":"two"}"#),
        raw(r#"{"type":"message","role":"assistant","content":"second"}"#),
    ];
    let texts = |items: &[Box<RawValue>]| items.iter().map(|i| i.get().to_owned()).collect::<Vec<_>>();
    store.items_add("s1", &all).unwrap();
    store.prompt_set("s1", "you are @ann", Some("[1]")).unwrap();
    store.set_prompt_route("s1", auth::Route::Api).unwrap();
    // the reply id after "first", as its turn's end told it
    let at = reply_id(&all[..2]).unwrap();
    assert_ne!(Some(&at), reply_id(&all).as_ref());
    let (session, items, gone) = fork(&store, "s1", &at, || "s2".into()).unwrap();
    assert_eq!((session.as_str(), gone), ("s2", None));
    assert_eq!(texts(&items), texts(&all[..2]));
    let (mut kept, mut old) = (Vec::new(), Vec::new());
    store.items_of("s2", &mut kept).unwrap();
    store.items_of("s1", &mut old).unwrap();
    assert_eq!((texts(&kept), texts(&old)), (texts(&all[..2]), texts(&all)), "the fork is kept, the old one stays whole");
    // it goes on with the instructions and tools its prefix was sent with
    assert_eq!(store.prompt_of("s2").unwrap(), Some(("you are @ann".to_owned(), Some("[1]".to_owned()))));
    assert_eq!(store.request_route("s2").unwrap(), Some(auth::Route::Api));
    let (copy, _, _) = fork(&store, "s2", &at, || "copy-of-copy".into()).unwrap();
    assert_eq!(store.request_route(&copy).unwrap(), Some(auth::Route::Api));
    // a compaction since replaced the reply: a new empty session, and why
    store.items_set("s1", &[raw(r#"{"type":"message","role":"user","content":"two"}"#), raw(r#"{"type":"compaction"}"#)], None, None).unwrap();
    let (session, items, gone) = fork(&store, "s1", &at, || "s3".into()).unwrap();
    assert_eq!((session.as_str(), items.len()), ("s3", 0));
    assert!(gone.is_some_and(|w| w.contains("compaction")));
    // an id that is not one goes the same way
    assert!(fork(&store, "s1", "x", || "s4".into()).unwrap().2.is_some());
}

#[test]
fn clear_leaves_rejected_images_with_the_old_conversation_and_rewind_copies_them() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let home = tempfile::tempdir().unwrap();
    let items = [item(&serde_json::json!({"type": "message", "role": "assistant", "content": "done"}))];
    store.items_add("s1", &items).unwrap();
    store.save_session("ann", "s1", None).unwrap();
    let record = r#"{"sample-digest":false}"#;
    store.keep_rejected_images("s1", record).unwrap();
    store.forget_session("ann").unwrap();
    let saved = store.saved_session("ann").unwrap();
    let (fresh, empty, _) = resume(&store, home.path(), saved.as_ref().map(|(s, _)| s.as_str()), || "fresh".to_owned()).unwrap();
    assert!(empty.is_empty() && store.rejected_images(&fresh).unwrap().is_none());
    let (old, kept, _) = resume(&store, home.path(), Some("s1"), || panic!("old session disappeared")).unwrap();
    assert_eq!(store.rejected_images(&old).unwrap().as_deref(), Some(record));
    let (copy, forked, gone) = fork(&store, &old, &reply_id(&kept).unwrap(), || "copy".to_owned()).unwrap();
    assert!(gone.is_none() && kept[0].get() == forked[0].get());
    assert_eq!(store.rejected_images(&copy).unwrap().as_deref(), Some(record));
}

#[test]
fn a_read_cut_around_the_cursor_write_resumes_with_one_appended_output() {
    for kept_result in [None, Some(false), Some(true)] {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::platform::paths::Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db.clone()).unwrap();
        let hub = Arc::new(crate::runtime::hub::Hub::new(Session::new(db.clone()).unwrap()).unwrap());
        let mut local = crate::runtime::server::Local::join(hub.clone(), &paths, "ann").unwrap();
        let msg = hub.post("robin", "say", "a new note").unwrap();
        let call = item(&serde_json::json!({"type":"function_call","call_id":"c1","name":"read","arguments":"{}"}));
        store.items_add("s1", std::slice::from_ref(&call)).unwrap();
        let observed = kept_result.map(|keep| {
            store.call_started("s1", "c1", "read").unwrap();
            let (text, error) = local.call("read", None, "c1", &AtomicBool::new(false));
            assert!(!error && text.contains("a new note"));
            if keep {
                store.call_done("s1", "c1", &text, false).unwrap();
                local.kept(true);
            }
            text
        });
        // the read is stored only with the call's kept result
        let seen = store.seen_of("ann").unwrap();
        assert_eq!(seen >= msg, kept_result == Some(true));
        drop(local);
        drop(hub);
        drop(store);
        db.close().unwrap();

        let store = Session::new(stoolap::Database::open(&paths.dsn).unwrap()).unwrap();
        let (_, items, _) = resume(&store, dir.path(), Some("s1"), || "new".into()).unwrap();
        let after = store.seen_of("ann").unwrap();
        assert_eq!(after >= msg, kept_result == Some(true));
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].get(), call.get());
        let output: Value = serde_json::from_str(items[1].get()).unwrap();
        assert_eq!(output["type"], "function_call_output");
        assert_eq!(output["call_id"], "c1");
        if kept_result == Some(true) {
            assert_eq!(output["output"].as_str(), observed.as_deref());
        } else {
            assert_eq!(output["output"], "The read position may have moved. Use query to check recent messages.");
        }
        let (_, again, _) = resume(&store, dir.path(), Some("s1"), || "new".into()).unwrap();
        assert_eq!(again.iter().map(|item| item.get()).collect::<Vec<_>>(), items.iter().map(|item| item.get()).collect::<Vec<_>>());
        assert_eq!(store.seen_of("ann").unwrap(), after);
    }
}

#[test]
fn a_call_cut_by_collab_s_end_gets_its_output_on_resume() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    // a round kept before its calls ran, and collab ended: c1 had
    // finished, c2 was running, c0 was answered in a round before
    let round: Vec<Box<RawValue>> = [
        r#"{"type":"function_call","call_id":"c0","name":"shell","arguments":"{}"}"#,
        r#"{"type":"function_call_output","call_id":"c0","output":"zero"}"#,
        r#"{"type":"message","role":"user"}"#,
        r#"{"type":"function_call","call_id":"c1","name":"shell","arguments":"{}"}"#,
        r#"{"type":"function_call","call_id":"c2","name":"apply_patch","arguments":"{}"}"#,
        // Without a journal row this could be an older read. Do not assume
        // its cursor is unchanged.
        r#"{"type":"function_call","call_id":"c3","name":"read","arguments":"{}"}"#,
        // an image read neither: the file is not read on resume
        r#"{"type":"function_call","call_id":"c4","name":"view_image","arguments":"{\"path\":\"s.png\"}"}"#,
        r#"{"type":"function_call","call_id":"c5","name":"read","arguments":"{\"before\":42}"}"#,
    ]
    .iter()
    .map(|s| RawValue::from_string((*s).into()).unwrap())
    .collect();
    store.items_add("s1", &round).unwrap();
    store.call_started("s1", "c1", "shell").unwrap();
    store.call_done("s1", "c1", "exit code: 0\none\n", false).unwrap();
    store.call_started("s1", "c2", "apply_patch").unwrap();
    let home = tempfile::tempdir().unwrap();
    let (_, items, _) = resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
    let out = |id: &str| -> Vec<String> {
        items
            .iter()
            .map(|i| serde_json::from_str::<serde_json::Value>(i.get()).unwrap())
            .filter(|v| v["type"] == "function_call_output" && v["call_id"] == id)
            .map(|v| v["output"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(out("c0"), ["zero"]);
    assert_eq!(out("c1"), ["exit code: 0\none\n"], "the kept result");
    assert!(matches!(&out("c2")[..], [t] if t.starts_with("apply_patch not run again: collab stopped while it ran")));
    assert_eq!(out("c3"), ["The read position may have moved. Use query to check recent messages."]);
    assert_eq!(out("c4"), ["view_image not run: collab stopped first. Call it again."]);
    assert_eq!(out("c5"), ["read not run: collab stopped first. Call it again."]);
    assert_eq!(items.len(), 13);
    // the outputs are kept: a second resume adds none
    let (_, again, _) = resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
    assert_eq!(again.iter().map(|i| i.get()).collect::<Vec<_>>(), items.iter().map(|i| i.get()).collect::<Vec<_>>());
}

/// A call's output the store refuses: the member reads its conversation
/// again from the store, the call answered by its kept result, and runs
/// no call again; the next request holds what the store holds.
#[test]
fn a_failed_write_after_a_call_sends_only_what_the_store_keeps() {
    use super::super::turn::tests::{answer, calls, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    // the call's output, kept in another session first: a unique item
    // refuses it for s1
    let refused = "post refused: collab's tools are not here.";
    let output = item(&serde_json::json!({"type": "function_call_output", "call_id": "c1", "output": refused}));
    let store = Session::new(db.clone()).unwrap();
    store.items_add("other", std::slice::from_ref(&output)).unwrap();
    db.execute("CREATE UNIQUE INDEX one_item ON openai_items (item)", ()).unwrap();
    let (url, got) = server(vec![Some(calls("c1", "post", serde_json::json!({"body": "x"}))), Some(answer("ok"))]);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    // a turn's end, and the reply ids it told for /rewind
    let ends = || {
        let mut replies = Vec::new();
        loop {
            match events.recv_timeout(Duration::from_secs(5)).unwrap().1 {
                AgentEvent::Reply(id) => replies.push(id),
                e @ AgentEvent::TurnEnd { .. } => return (label(&e), replies),
                _ => {}
            }
        }
    };
    n.send("one", &NO_MODEL).unwrap();
    let (end, replies) = ends();
    assert!(end.starts_with("end: true collab cannot keep the conversation"), "{end}");
    // its id would name an output the store lacks
    assert_eq!(replies, Vec::<String>::new());
    // the store still refuses: no request goes
    n.send("two", &NO_MODEL).unwrap();
    let (end, replies) = ends();
    assert!(end.starts_with("end: true collab cannot keep the conversation"), "{end}");
    assert_eq!(replies, Vec::<String>::new());
    assert_eq!(got.lock().unwrap().len(), 1);
    db.execute("DROP INDEX one_item ON openai_items", ()).unwrap();
    n.send("three", &NO_MODEL).unwrap();
    let (end, replies) = ends();
    assert_eq!(end, "end: false ");
    let kept = || {
        let mut items = Vec::new();
        store.items_of("s1", &mut items).unwrap();
        items.iter().map(|i| serde_json::from_str::<Value>(i.get()).unwrap()).collect::<Vec<_>>()
    };
    let sent = got.lock().unwrap()[1]["input"].as_array().unwrap().clone();
    let all = kept();
    // the request is the store's items before the answer to it
    assert_eq!(sent, all[..all.len() - 1]);
    // the reply told is one the store holds: /rewind forks at it
    let mut held = Vec::new();
    store.items_of("s1", &mut held).unwrap();
    assert_eq!(replies, [reply_id(&held).unwrap()]);
    assert_eq!(reply_at(&held, &replies[0]), Some(held.len()));
    let outputs: Vec<_> = sent.iter().filter(|i| i["type"] == "function_call_output").collect();
    assert_eq!(outputs.len(), 1, "{sent:?}");
    assert_eq!((&outputs[0]["call_id"], &outputs[0]["output"]), (&Value::from("c1"), &Value::from(refused)));
    let users: Vec<_> = texts(&got.lock().unwrap()[1]).into_iter().filter(|t| ["one", "two", "three"].contains(&t.as_str())).collect();
    // "two" ended before the store took it
    assert_eq!(users, ["one", "three"]);
    // a restart goes on with the same items
    let home = tempfile::tempdir().unwrap();
    let (_, again, _) = resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
    assert_eq!(again.iter().map(|i| serde_json::from_str::<Value>(i.get()).unwrap()).collect::<Vec<_>>(), all);
}

/// The answer's round the store refuses: no call of it runs, and the
/// next request holds what the store holds, not the answer.
#[test]
fn a_refused_answer_is_not_sent_again_and_its_call_never_runs() {
    use super::super::turn::tests::{answer, calls, server};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let args = serde_json::json!({"body": "x"});
    let call = item(&serde_json::json!({"type": "function_call", "call_id": "c1", "name": "post", "arguments": args.to_string()}));
    let store = Session::new(db.clone()).unwrap();
    store.items_add("other", std::slice::from_ref(&call)).unwrap();
    db.execute("CREATE UNIQUE INDEX one_item ON openai_items (item)", ()).unwrap();
    let (url, got) = server(vec![Some(calls("c1", "post", args)), Some(answer("ok"))]);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    // a turn's end, and whether a call showed in it
    let end = || {
        let mut called = false;
        loop {
            match events.recv_timeout(Duration::from_secs(5)).unwrap().1 {
                e @ AgentEvent::TurnEnd { .. } => return (label(&e), called),
                AgentEvent::ToolUse { .. } => called = true,
                _ => {}
            }
        }
    };
    n.send("one", &NO_MODEL).unwrap();
    let (first, called) = end();
    assert!(first.starts_with("end: true collab cannot keep the conversation"), "{first}");
    assert!(!called);
    db.execute("DROP INDEX one_item ON openai_items", ()).unwrap();
    n.send("two", &NO_MODEL).unwrap();
    assert_eq!(end(), ("end: false ".to_owned(), false));
    let mut held = Vec::new();
    store.items_of("s1", &mut held).unwrap();
    let held: Vec<Value> = held.iter().map(|i| serde_json::from_str(i.get()).unwrap()).collect();
    let sent = got.lock().unwrap()[1]["input"].as_array().unwrap().clone();
    // the second request is the store's items before its answer
    assert_eq!(sent, held[..held.len() - 1]);
    assert!(!sent.iter().any(|i| i["call_id"] == "c1"), "{sent:?}");
    assert_eq!(got.lock().unwrap().len(), 2);
}

#[test]
fn kill_ends_the_thread_and_says_so() {
    let (mut n, events, _dir, _) = member();
    let start = Instant::now();
    n.kill();
    n.wait();
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(matches!(events.recv_timeout(Duration::from_secs(1)).unwrap().1, AgentEvent::Exited));
    assert!(n.send("hi", &NO_MODEL).is_err());
}

/// A new session's first turn adds the approved MCP tools to its tools,
/// kept with the session. With no server the tools stay the same bytes
/// and nothing is kept anew; /stop during discovery ends the turn, and
/// the next turn tries again.
#[test]
fn a_new_session_s_first_turn_offers_the_approved_mcp_tools() {
    use crate::mcp::fake::{echo, recorded, serve};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (tx, _rx) = mpsc::channel();
    let work = tempfile::tempdir().unwrap();
    let settings = work.path().join("mcp");
    let (mut own, items) = own_of("http://127.0.0.1:1/v1/responses", None, db, Box::new(auth::Token("sk-test".into())), "s1", work.path(), &tx);
    (own.mcp, own.mcp_due) = (Some((settings.clone(), 0)), true);
    let before = own.specs.get().to_owned();
    let mut events = Vec::new();
    assert!(offer_mcp(&mut own, &items, &AtomicBool::new(false), &mut |e| events.push(e)));
    assert_eq!((own.specs.get(), own.mcp_due, events.len()), (before.as_str(), false, 0));
    assert_eq!(own.store.prompt_of("s1").unwrap(), None);

    let (url, log) = serve(recorded("call_json"));
    crate::mcp_config::save(&settings, "fixture", &url, None, &[echo()]).unwrap();
    own.mcp_due = true;
    assert!(!offer_mcp(&mut own, &items, &AtomicBool::new(true), &mut |e| events.push(e)));
    assert!(matches!(events[..], [AgentEvent::TurnEnd { is_error: false, .. }]));
    assert!(own.mcp_due && log.lock().unwrap().is_empty());
    assert_eq!(own.specs.get(), before);

    assert!(offer_mcp(&mut own, &items, &AtomicBool::new(false), &mut |_| {}));
    let mcp = super::super::turn::mcp_specs(&own.specs);
    assert_eq!(mcp, [super::super::turn::mcp_spec("mcp__fixture__fixture_echo", &echo())]);
    assert_eq!(own.specs.get(), tools_with(true, false, &mcp, false, false, false, false).get());
    assert_eq!(own.store.prompt_of("s1").unwrap().unwrap().1.as_deref(), Some(own.specs.get()));
}

#[test]
fn a_new_openai_session_omits_project_disabled_mcp_without_discovery() {
    use crate::mcp::fake::{echo, recorded, serve};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().join("mcp");
    let (url, log) = serve(recorded("call_json"));
    crate::mcp_config::save(&dir, "fixture", &url, None, &[echo()]).unwrap();
    let make = |root, session| {
        let (mut own, items) =
            own_of("http://127.0.0.1:1/v1/responses", None, db.clone(), Box::new(auth::Token("fake".into())), session, root, &mpsc::channel().0);
        (own.mcp, own.mcp_due) = (Some((dir.clone(), crate::platform::paths::project_id(root))), true);
        (own, items)
    };
    crate::mcp_config::set_project_disabled(&dir, "fixture", crate::platform::paths::project_id(work.path()), true).unwrap();
    let (mut off, items) = make(work.path(), "project-off");
    let stop = AtomicBool::new(false);
    assert!(offer_mcp(&mut off, &items, &stop, &mut |_| {}));
    assert!(super::super::turn::mcp_specs(&off.specs).is_empty());
    assert!(log.lock().unwrap().is_empty());

    let (mut on, items) = make(&work.path().join("other-project"), "project-on");
    assert!(offer_mcp(&mut on, &items, &stop, &mut |_| {}));
    assert_eq!(super::super::turn::mcp_specs(&on.specs).len(), 1);
    assert!(!log.lock().unwrap().is_empty());
}

/// collab stops after a new session kept its tools, before its first
/// request: the start after offers the MCP tools still. An offer kept
/// before is replaced, though it has no tool now. A session with items
/// keeps its tools.
#[test]
fn a_restart_before_the_first_request_offers_the_mcp_tools() {
    use crate::mcp::fake::{echo, recorded, serve};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let fresh = || (BASE.to_owned(), tools(true, false));
    let (_, specs, due) = prompt(&store, "s1", &[], fresh).unwrap();
    assert!(due);
    // the restart: the kept prompt, no items
    let (_, kept, due) = prompt(&store, "s1", &[], || unreachable!()).unwrap();
    assert_eq!((kept.get(), due), (specs.get(), true));
    let item = RawValue::from_string(r#"{"type":"message"}"#.into()).unwrap();
    assert!(!prompt(&store, "s1", &[item], || unreachable!()).unwrap().2);

    let (tx, _rx) = mpsc::channel();
    let work = tempfile::tempdir().unwrap();
    let settings = work.path().join("mcp");
    let (url, _log) = serve(recorded("call_json"));
    crate::mcp_config::save(&settings, "fixture", &url, None, &[echo()]).unwrap();
    let (mut own, items) = own_of("http://127.0.0.1:1/v1/responses", None, db.clone(), Box::new(auth::Token("sk-test".into())), "s1", work.path(), &tx);
    (own.mcp, own.mcp_due) = (Some((settings.clone(), 0)), true);
    assert!(offer_mcp(&mut own, &items, &AtomicBool::new(false), &mut |_| {}));
    assert_eq!(super::super::turn::mcp_specs(&own.specs).len(), 1);

    // stopped again; the person removed the server before the next start
    crate::mcp_config::remove(&settings, "fixture").unwrap();
    let (mut own, items) = own_of("http://127.0.0.1:1/v1/responses", None, db, Box::new(auth::Token("sk-test".into())), "s1", work.path(), &tx);
    (own.mcp, own.mcp_due) = (Some((settings, 0)), prompt(&store, "s1", &items, || unreachable!()).unwrap().2);
    assert!(own.mcp_due && offer_mcp(&mut own, &items, &AtomicBool::new(false), &mut |_| {}));
    assert_eq!((own.specs.get(), own.store.prompt_of("s1").unwrap().unwrap().1.as_deref()), (specs.get(), Some(specs.get())));
}

/// The recap's records, as the screen sends them.
const RECORDS: &str = "<records>\nMerged: #5 Fix the lexer\nRunning: none\nWaiting for the person: plan #12\n</records>";

/// recap() for member ann on the fake service's `answers`, with a test
/// API key: its run, the requests the service saw, and the store.
struct Recap {
    answer: io::Result<SideAnswer>,
    got: Vec<Value>,
    store: Session,
    // Keep the directory until the returned store closes.
    _home: tempfile::TempDir,
}

fn recap_on(answers: Vec<Option<String>>) -> Recap {
    use super::super::turn::tests::server;
    let (url, got) = server(answers);
    let home = tempfile::tempdir().unwrap();
    let paths = crate::platform::paths::Paths::new(home.path().to_owned(), home.path().join("sock"));
    paths.make_data().unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Arc::new(crate::runtime::hub::Hub::new(Session::new(db.clone()).unwrap()).unwrap());
    let base = url.trim_end_matches("/responses").to_owned();
    hub.openai_selection.lock().unwrap().test_api =
        Some(crate::openai_accounting::TestApi { url: base, home: home.path().to_owned(), env: Some("test-api-key".into()) });
    let launch = Launch {
        name: "ann",
        dir: home.path(),
        paths: &paths,
        model: Some("openai/gpt-test"),
        effort: Some("high"),
        speed: Some(crate::harness::Speed::Fast),
        session: Some("s1"),
        origin: None,
        rewind_at: None,
        place: "Test.",
        mode: "",
        edits: false,
        group: None,
        hub: Some(&hub),
    };
    let run = (FEATURES.recap.unwrap())(&launch, RECORDS, None).unwrap();
    let answer = run.run(hub.stop_flag(), &AtomicBool::new(false));
    let got = got.lock().unwrap().clone();
    Recap { answer, got, store: Session::new(db).unwrap(), _home: home }
}

/// The recap is one request with no tools and no history, on its own
/// cache key, capped, kept as kind recap; the member's conversation
/// stays as it was.
#[test]
fn a_recap_is_one_request_without_tools_or_history() {
    use super::super::turn::tests::answer;
    let recap = recap_on(vec![Some(answer("Task #5 merged. Approve plan #12."))]);
    let Recap { answer, got, store, .. } = &recap;
    assert!(matches!(answer, Ok(SideAnswer::Text { text, .. }) if text == "Task #5 merged. Approve plan #12."), "{answer:?}");
    let req = &got[0];
    assert_eq!(req["_instructions"], crate::harness::RECAP_PROMPT);
    assert_eq!(req["input"].as_array().unwrap().len(), 1);
    assert_eq!((req["input"][0]["role"].as_str(), req["input"][0]["content"][0]["text"].as_str()), (Some("user"), Some(RECORDS)));
    assert_eq!(req["tools"], serde_json::json!([]));
    assert_eq!((req["tool_choice"].as_str(), req["store"].as_bool()), (Some("none"), Some(false)));
    assert_eq!((req["prompt_cache_key"].as_str(), req["max_output_tokens"].as_u64()), (Some("recap:ann"), Some(u64::from(RECAP_OUTPUT))));
    assert_eq!(req["reasoning"]["effort"], "low");
    let mut out = String::new();
    store.query("SELECT name, session, kind, effort FROM openai_requests", 4096, &mut out).unwrap();
    let rows: Vec<&str> = out.lines().skip(1).filter(|l| !l.starts_with('(')).collect();
    assert_eq!(rows, ["ann | recap:ann | recap | low"]);
    let mut items = Vec::new();
    store.items_of("s1", &mut items).unwrap();
    assert!(items.is_empty());
}

/// On the same full conversation, the two inputs the plan weighed, as the
/// service gets them: (a) a copy of the member's conversation with a
/// recap question, as /btw sends it; (b) the recap, the records alone.
/// The member's conversation and cache key stay as they were.
/// `RECAP_BODIES=<dir>` keeps both bodies there, to count their tokens.
#[test]
fn the_recap_sends_a_small_part_of_a_conversation_copy() {
    use super::super::turn::tests::{answer, server_on};
    let (url, got) = server_on(vec![Some(answer("copy")), Some(answer("records"))], true);
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    // 80 turns of a member's work, each a person's message and a reply
    let line = "The lexer reads tabs as one column; the parser test covers the case and clippy is clean. ";
    let items: Vec<Box<RawValue>> = (0..160)
        .map(|i| {
            let (role, kind) = if i % 2 == 0 { ("user", "input_text") } else { ("assistant", "output_text") };
            item(&serde_json::json!({"type": "message", "role": role, "content": [{"type": kind, "text": line.repeat(12)}]}))
        })
        .collect();
    store.items_add("s1", &items).unwrap();
    let before = {
        let mut kept = Vec::new();
        store.items_of("s1", &mut kept).unwrap();
        kept.iter().map(|i| i.get().to_owned()).collect::<Vec<_>>()
    };
    let mut copy = items.clone();
    let question = format!("{}\n\n{RECORDS}", crate::harness::RECAP_PROMPT);
    copy.push(item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": question}]})));
    let specs = tools(true, false);
    let stop = AtomicBool::new(false);
    let login = &mut auth::Token("t".into());
    let cancelled = || stop.load(Ordering::Relaxed);
    let instructions = with_users(BASE, "Test.", None);
    super::super::turn::aside(&url, login, &store, "ann", "btw", "gpt-test", None, &instructions, &copy, &specs, "s1", &cancelled, Duration::from_secs(5))
        .unwrap();
    let records = [item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": RECORDS}]}))];
    let tools = RawValue::from_string("[]".into()).unwrap();
    let (text, ..) = super::super::turn::aside_capped(
        &url,
        login,
        &store,
        "ann",
        "recap",
        "gpt-test",
        Some("low"),
        crate::harness::RECAP_PROMPT,
        &records,
        &tools,
        "recap:ann",
        Some(RECAP_OUTPUT),
        &cancelled,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(text, "records");
    let got = got.lock().unwrap();
    let (a, b) = (got[0]["_raw"].as_str().unwrap(), got[1]["_raw"].as_str().unwrap());
    println!("conversation copy (a): {} bytes; records (b): {} bytes", a.len(), b.len());
    if let Some(dir) = std::env::var_os("RECAP_BODIES") {
        std::fs::write(Path::new(&dir).join("a.json"), a).unwrap();
        std::fs::write(Path::new(&dir).join("b.json"), b).unwrap();
    }
    assert!(b.len() * 20 < a.len(), "{} of {}", b.len(), a.len());
    // the copy goes on the member's cache key; the recap on its own
    assert_eq!((got[0]["prompt_cache_key"].as_str(), got[1]["prompt_cache_key"].as_str()), (Some("s1"), Some("recap:ann")));
    let mut after = Vec::new();
    store.items_of("s1", &mut after).unwrap();
    assert_eq!(after.iter().map(|i| i.get().to_owned()).collect::<Vec<_>>(), before);
}

/// After a restart, a member's kept conversation may end in calls with no
/// output. A side question's copy gives each one output, as its resume
/// will: a kept result comes back, an unknown one is said so and runs
/// nothing. The service sees each call's output once; the member's
/// conversation and call records stay as they were.
#[test]
fn a_side_question_after_a_restart_answers_each_open_call_once() {
    use super::super::turn::tests::{answer, server_on};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let mcp = format!("{}docs__search", crate::mcp_tools::OPENAI);
    let call = |id: &str, name: &str| item(&serde_json::json!({"type": "function_call", "call_id": id, "name": name, "arguments": "{}"}));
    let items = vec![
        item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "go"}]})),
        call("done", "shell"),
        call("mcp", &mcp),
        call("lost", "shell"),
    ];
    store.items_add("s1", &items).unwrap();
    store.call_started("s1", "done", "shell").unwrap();
    store.call_done("s1", "done", "exit code: 0\n", false).unwrap();
    store.call_started("s1", "mcp", &mcp).unwrap();
    let kept = |store: &Session| {
        let mut kept = Vec::new();
        store.items_of("s1", &mut kept).unwrap();
        kept.iter().map(|i| i.get().to_owned()).collect::<Vec<_>>()
    };
    let before = kept(&store);
    let side = crate::harness::SideQuestion { session: "s1", active: false, last_reply: "", human: "robin", history: &[], question: "what now?" };
    let copy = side_items(&store, &side).unwrap();

    let (url, got) = server_on(vec![Some(answer("copy"))], false);
    let stop = AtomicBool::new(false);
    let cancelled = || stop.load(Ordering::Relaxed);
    let specs = tools(true, false);
    super::super::turn::aside(
        &url,
        &mut auth::Token("t".into()),
        &store,
        "ann",
        "btw",
        "gpt-test",
        None,
        "Work.",
        &copy,
        &specs,
        "s1",
        &cancelled,
        Duration::from_secs(5),
    )
    .unwrap();
    let input = got.lock().unwrap()[0]["input"].as_array().unwrap().clone();
    let output = |id: &str| -> Vec<String> {
        input.iter().filter(|i| i["type"] == "function_call_output" && i["call_id"] == id).map(|i| i["output"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(output("done"), ["exit code: 0\n"]);
    assert_eq!(output("mcp"), [super::super::turn::unknown(&mcp)]);
    assert_eq!(output("lost"), [super::super::turn::unknown("shell")]);

    // nothing kept: the conversation, and the MCP call still started
    assert_eq!(kept(&store), before);
    assert!(matches!(store.call_of("s1", "mcp").unwrap(), Some(store::Call::Started(_))));
    // while a turn runs, the copy still ends at its last reply, the
    // question after it
    let reply = reply_id(&items[..1]).unwrap();
    let active = crate::harness::SideQuestion { active: true, last_reply: &reply, ..side };
    let cut = side_items(&store, &active).unwrap();
    assert_eq!((cut.len(), cut[0].get()), (2, items[0].get()));
    // the resume then keeps the same outputs: the copy was its prefix
    let mut resumed = items.clone();
    answer_open(&store, "s1", &mut resumed).unwrap();
    let n = resumed.len();
    assert_eq!(resumed.iter().map(|i| i.get()).collect::<Vec<_>>(), copy[..n].iter().map(|i| i.get()).collect::<Vec<_>>());
    answer_open(&store, "s1", &mut resumed).unwrap();
    assert_eq!(resumed.len(), n, "a second resume added another output for a closed call");
    assert_eq!(kept(&store), resumed.iter().map(|i| i.get()).collect::<Vec<_>>());
}

/// A refused key is a refusal the screen reads: the recap on its own
/// stops; other failures are not.
#[test]
fn a_refused_recap_says_so() {
    let answer_to = |head: &str, body: &str| {
        format!("HTTP/1.1 {head}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
    };
    let limit = r#"{"error":{"type":"requests","code":"rate_limit_exceeded","message":"Rate limit reached. Please try again in 1s."}}"#;
    for (head, body, refused) in [("401 No", "", true), ("403 No", "", true), ("503 Busy", "", false), ("429 Slow", limit, false), ("400 No", "", false)] {
        let a = answer_to(head, body);
        let recap = recap_on(vec![Some(a.clone()), Some(a.clone()), Some(a)]);
        assert_eq!(recap.answer.unwrap_err().kind() == io::ErrorKind::PermissionDenied, refused, "{head}");
        // one POST: no renewal, no wait for a busy service or a rate limit
        assert_eq!(recap.got.len(), 1, "{head}");
    }
}

#[test]
fn a_recap_uses_the_typed_plan_refusal_not_the_message() {
    use super::super::turn::tests::server;
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let tools = RawValue::from_string("[]".into()).unwrap();
    let code = super::super::USAGE_LIMIT;
    for (status, body, refused) in [
        (200, format!("data: {{\"type\":\"error\",\"code\":\"{code}\"}}\n\n"), true),
        (200, format!("data: {{\"type\":\"error\",\"message\":\"{code}\"}}\n\n"), false),
        (400, format!("{{\"error\":{{\"message\":\"{code}\"}}}}"), false),
    ] {
        let reply = format!("HTTP/1.1 {status} Fixture\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        let (url, sent) = server(vec![Some(reply)]);
        let mut login = auth::Token("fake-plan-token".into());
        let error = super::super::turn::aside_capped(
            &url,
            &mut login,
            &store,
            "ann",
            "recap",
            "gpt-test",
            None,
            "Work.",
            &[],
            &tools,
            "recap:ann",
            Some(RECAP_OUTPUT),
            &|| false,
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert_eq!(recap_error(error).kind() == io::ErrorKind::PermissionDenied, refused);
        assert_eq!(sent.lock().unwrap().len(), 1);
    }
}

/// /stop before the recap's request sends none; /stop while it runs
/// ends it at once.
#[test]
fn stop_ends_a_recap_before_and_while_it_runs() {
    use super::super::turn::tests::server;
    let (url, got) = server(vec![None]);
    let home = tempfile::tempdir().unwrap();
    let paths = crate::platform::paths::Paths::new(home.path().to_owned(), home.path().join("sock"));
    paths.make_data().unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Arc::new(crate::runtime::hub::Hub::new(Session::new(db).unwrap()).unwrap());
    let base = url.trim_end_matches("/responses").to_owned();
    hub.openai_selection.lock().unwrap().test_api =
        Some(crate::openai_accounting::TestApi { url: base, home: home.path().to_owned(), env: Some("test-api-key".into()) });
    let launch = Launch {
        name: "ann",
        dir: home.path(),
        paths: &paths,
        model: Some("openai/gpt-test"),
        effort: None,
        speed: None,
        session: None,
        origin: None,
        rewind_at: None,
        place: "Test.",
        mode: "",
        edits: false,
        group: None,
        hub: Some(&hub),
    };
    let recap = FEATURES.recap.unwrap();
    let r = recap(&launch, RECORDS, None).unwrap().run(hub.stop_flag(), &AtomicBool::new(true));
    assert_eq!(r.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(got.lock().unwrap().is_empty());
    let stop = Arc::new(AtomicBool::new(false));
    let later = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        later.store(true, Ordering::Release);
    });
    let start = Instant::now();
    assert!(recap(&launch, RECORDS, None).unwrap().run(hub.stop_flag(), &stop).is_err());
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    assert_eq!(got.lock().unwrap().len(), 1);
}
