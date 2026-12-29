//! The record of each tool call in openai_tool_calls.

use super::*;

const COLUMNS: &str = "SELECT class, task, bytes, failed, request, member, session FROM openai_tool_calls ORDER BY id";

/// The rows as `query` gives them to a member.
fn recorded(store: &Session) -> Vec<String> {
    let mut out = String::new();
    store.query(COLUMNS, 64 << 10, &mut out).unwrap();
    out.lines().skip(1).filter(|l| !l.starts_with('(')).map(str::to_owned).collect()
}

fn one(id: &str, name: &str, args: Value) -> Value {
    call_item(id, name, args)
}

#[test]
fn each_call_leaves_one_row_with_its_class_and_nothing_it_said() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zebrafile.txt"), "quaggaline\n").unwrap();
    let store = db();
    let shell = |id: &str, command: &str| one(id, "shell", serde_json::json!({ "command": command }));
    let patch = "*** Begin Patch\n*** Add File: okapifile.txt\n+tapirline\n*** End Patch";
    let round = sse(&[
        shell("c1", "cat zebrafile.txt"),
        one("c2", "claim", serde_json::json!({"id": 7})),
        shell("c3", "grep -rn quagga ."),
        one("c4", "apply_patch", serde_json::json!({ "patch": patch })),
        shell("c5", "mv zebrafile.txt okapi2.txt"),
        shell("c6", "cargo --version"),
        shell("c7", "ls missingzebra"),
        done(50),
    ]);
    let (url, got) = server(vec![Some(round), Some(calls("d1", "query", serde_json::json!({"sql": "SELECT 1"}))), Some(answer("ok"))]);
    store.exec("INSERT INTO tasks (id, title, status, author) VALUES (7, 't', 'open', 'robin')").unwrap();
    let run = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |e| {
        if matches!(e, AgentEvent::ToolResult { id, .. } if id == "c2") {
            store.exec("UPDATE tasks SET status = 'claimed', owner = 'ann' WHERE id = 7").unwrap();
        }
    });
    assert_eq!(end(&run.events), (false, ""));
    assert!(dir.path().join("okapi2.txt").exists() && dir.path().join("okapifile.txt").exists());

    let reqs = got.lock().unwrap();
    let last = reqs.last().unwrap();
    let row = |id: &str, class: &str, task: &str, failed: bool, request: u8| {
        format!("{class} | {task} | {} | {failed} | {request} | ann | s1", output(last, id).len())
    };
    let rows = recorded(&store);
    assert_eq!(
        rows,
        [
            row("c1", "read", "NULL", false, 1),
            row("c2", "collab", "NULL", false, 1),
            row("c3", "search", "7", false, 1),
            row("c4", "edit", "7", false, 1),
            row("c5", "edit", "7", false, 1),
            row("c6", "build_test", "7", false, 1),
            row("c7", "search", "7", true, 1),
            row("d1", "collab", "7", false, 2),
        ]
    );
    let mut all = String::new();
    store.query("SELECT * FROM openai_tool_calls", 64 << 10, &mut all).unwrap();
    for said in ["zebra", "quagga", "okapi", "tapir", "grep", "cat ", "cargo", "SELECT 1"] {
        assert!(!all.contains(said), "{said}: {all}");
    }
}

#[test]
fn a_stopped_turn_records_the_calls_it_did_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let stop = AtomicBool::new(false);
    let reply = sse(&[one("c1", "shell", serde_json::json!({"command": "touch a.txt"})), one("c2", "post", serde_json::json!({"body": "b"})), done(50)]);
    let (url, _) = server(vec![Some(reply)]);
    turn(&url, dir.path(), &store, "auto", &stop, |e| {
        if matches!(e, AgentEvent::ApiAttempt(ApiAttempt::Commit)) {
            stop.store(true, Ordering::Relaxed);
        }
    });
    let bytes = |name: &str| format!("{name} not run: the turn stopped before the call.").len();
    assert_eq!(
        recorded(&store),
        [format!("edit | NULL | {} | true | 1 | ann | s1", bytes("shell")), format!("collab | NULL | {} | true | 1 | ann | s1", bytes("post"))]
    );
}

/// collab ended after a call's effect and before its output was kept: the
/// resume writes the call's row, and a second resume writes none.
#[test]
fn a_call_cut_by_a_restart_is_recorded_once() {
    let store = db();
    let row = store::Request { name: "ann", session: "s1", turn: 1, seq: 0, kind: "turn", model: "gpt-test", effort: None };
    let ended = store::Ended { usage: &responses::Usage::default(), status: Some(200), tries: 1, error: None, ms: 1 };
    let request = store.request_add(&row, &ended).unwrap();
    store.request_add(&store::Request { kind: "btw", ..row }, &ended).unwrap();
    store.exec("INSERT INTO tasks (id, title, status, author, owner) VALUES (7, 't', 'claimed', 'robin', 'ann')").unwrap();
    let call =
        |id: &str, name: &str, args: Value| item(&serde_json::json!({"type": "function_call", "call_id": id, "name": name, "arguments": args.to_string()}));
    let mut items = vec![call("c1", "shell", serde_json::json!({"command": "rg x src"})), call("c2", "apply_patch", serde_json::json!({"patch": "p"}))];
    store.items_add("s1", &items).unwrap();
    store.call_started("s1", "c1", "shell").unwrap();
    store.call_done("s1", "c1", "exit code: 0\none\n", false).unwrap();
    store.call_started("s1", "c2", "apply_patch").unwrap();

    crate::harness::openai::member::answer_open(&store, "s1", &mut items).unwrap();
    let rows =
        [format!("search | 7 | 17 | false | {request} | ann | s1"), format!("edit | 7 | {} | true | {request} | ann | s1", unknown("apply_patch").len())];
    assert_eq!(recorded(&store), rows);
    let mut again = Vec::new();
    store.items_of("s1", &mut again).unwrap();
    crate::harness::openai::member::answer_open(&store, "s1", &mut again).unwrap();
    assert_eq!(recorded(&store), rows);
    assert_eq!(kept(&store), texts(&items));
}
