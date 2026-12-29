use super::compact::{COMPACT_AT, CUT, RETAINED, SUMMARIZE, retained, shortened};
pub(in super::super) use super::fake::answer;
use super::fake::{done, sse};
use super::request::{BUSY, send};
use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::harness::native::Call;

mod explain;
mod images;
mod mcp;
mod tool_calls;

/// A Responses server that answers each request with the next of
/// `answers`, an SSE body, or holds the stream open 10 s for `None`; the
/// requests' bodies are kept, each with its headers under "_head",
/// their names in lower case.
/// An answer's prefix: the server writes the rest as it is, then nothing,
/// and holds the connection open.
const HOLD: &str = "HOLD ";

/// A 200 stream's head.
pub(in super::super) const STREAM: &str = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";

pub(in super::super) fn same_cache_prefix(main: &Value, aside: &Value) {
    fn split(request: &Value) -> (std::collections::BTreeMap<String, Box<RawValue>>, Vec<Box<RawValue>>) {
        let mut fields: std::collections::BTreeMap<String, Box<RawValue>> = serde_json::from_str(request["_raw"].as_str().unwrap()).unwrap();
        let input = serde_json::from_str(fields.remove("input").unwrap().get()).unwrap();
        fields.remove("tool_choice");
        (fields, input)
    }
    let (main_fields, main_input) = split(main);
    let (aside_fields, aside_input) = split(aside);
    assert_eq!(aside["tool_choice"], "none");
    assert_eq!(main_fields.keys().collect::<Vec<_>>(), aside_fields.keys().collect::<Vec<_>>());
    for (key, raw) in main_fields {
        assert_eq!(raw.get(), aside_fields[&key].get(), "{key}");
    }
    assert!(aside_input.len() > main_input.len(), "the aside appends its request");
    for (i, (main, aside)) in main_input.iter().zip(&aside_input).enumerate() {
        assert_eq!(main.get(), aside.get(), "input item {i}");
    }
}

pub(in super::super) fn server(answers: Vec<Option<String>>) -> (String, Arc<Mutex<Vec<Value>>>) {
    server_on(answers, false)
}

pub(in super::super) fn server_on(answers: Vec<Option<String>>, raw: bool) -> (String, Arc<Mutex<Vec<Value>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/responses", l.local_addr().unwrap());
    let got = Arc::new(Mutex::new(Vec::new()));
    let kept = got.clone();
    std::thread::spawn(move || {
        for a in answers {
            let Ok((mut s, _)) = l.accept() else { return };
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut len = 0;
            let mut head = serde_json::Map::new();
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    head.insert(k.to_ascii_lowercase(), v.trim().into());
                }
            }
            if let Some(v) = head.get("content-length") {
                len = v.as_str().unwrap().parse().unwrap();
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let mut parsed: Value = serde_json::from_slice(&body).unwrap();
            // every request (not a test's own body): no top-level
            // instructions; they are the input's first item, a developer
            // message of one text part. The item goes to
            // `_instructions`, so a test reads the input as the
            // conversation's items.
            if let Some(input) = parsed["input"].as_array_mut() {
                let first = input.remove(0);
                let text = first["content"][0]["text"].clone();
                let want = serde_json::json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": text}]});
                assert!(text.is_string() && first == want, "{first}");
                // request-only: no kept or compacted item repeats it
                assert!(!input.iter().any(|i| i["role"] == "developer" && i["content"][0]["text"] == text), "{text}");
                assert!(parsed.get("instructions").is_none(), "{parsed}");
                parsed["_instructions"] = text;
            }
            if raw {
                parsed["_raw"] = String::from_utf8(body).unwrap().into();
            }
            parsed["_head"] = Value::Object(head);
            kept.lock().unwrap().push(parsed);
            let head = STREAM;
            match a {
                // these bytes, then nothing more: held open
                Some(ref raw) if let Some(said) = raw.strip_prefix(HOLD) => {
                    s.write_all(said.as_bytes()).unwrap();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(10));
                        drop(s);
                    });
                }
                // an answer whole, its status line on
                Some(raw) if raw.starts_with("HTTP/") => s.write_all(raw.as_bytes()).unwrap(),
                Some(sse) => s.write_all(format!("{head}{sse}").as_bytes()).unwrap(),
                // held on a thread of its own: the next request is served
                None => {
                    let delta = serde_json::json!({"type": "response.output_text.delta", "delta": "wait"});
                    s.write_all(format!("{head}data: {delta}\n\n").as_bytes()).unwrap();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(10));
                        drop(s);
                    });
                }
            }
        }
    });
    (url, got)
}

pub(in super::super) fn calls(id: &str, name: &str, args: Value) -> String {
    sse(&[call_item(id, name, args), done(50)])
}

fn call_item(id: &str, name: &str, args: Value) -> Value {
    let call = serde_json::json!({"type": "function_call", "call_id": id, "name": name, "arguments": args.to_string()});
    serde_json::json!({"type": "response.output_item.done", "item": call})
}

#[test]
fn attachment_hint_leaves_prose_quotes_and_partial_markers_alone() {
    let specs = specs(&[], true, false);
    let untouched = "Use the words (open it with Read)] without a marker.\n\
                         > [image: /one.png (open it with Read)]\n\
                         #1 robin [say] > [image: /two.png (open it with Read)]\n\
                         The marker is `[image: /three.png (open it with Read)]`.\n\
                         [image:  (open it with Read)]\n\
                         [image: /four.png\n(open it with Read)]\n";
    assert!(matches!(attachment_hint(untouched, &specs), Cow::Borrowed(s) if s == untouched));
    let attachments = "See [image: /one.png (open it with Read)] and [image: /İki [3].png (open it with Read)]\n";
    let expected = "See [image: /one.png (open it with view_image)] and [image: /İki [3].png (open it with view_image)]\n";
    assert_eq!(attachment_hint(&format!("{untouched}{attachments}"), &specs), format!("{untouched}{expected}"));
}

#[test]
fn citation_cleanup_changes_notice_prose_but_not_machine_arguments() {
    let marker = "\u{e200}cite\u{e202}turn4search5\u{e201}";
    let prose = format!("See this. {marker} Next.");
    let command = format!("$ rg '{marker}'");
    let mut args = serde_json::json!({"title": prose, "accept": [&prose, &command], "parent": 12});
    clean_citation_args("task", &mut args);
    assert_eq!(args, serde_json::json!({"title":"See this. Next.", "accept":["See this. Next.", &command], "parent":12}));
    let mut args = serde_json::json!({"note": prose, "shot": format!("image{marker}.png"), "id": 12});
    clean_citation_args("done", &mut args);
    assert_eq!(args, serde_json::json!({"note":"See this. Next.", "shot":format!("image{marker}.png"), "id":12}));
    let mut args = serde_json::json!({"note": prose, "checked": [&prose], "findings": [&command], "nits": [&prose]});
    clean_citation_args("review", &mut args);
    assert_eq!(args, serde_json::json!({"note":"See this. Next.", "checked":["See this. Next."], "findings":[&command], "nits":["See this. Next."]}));
    let mut args = serde_json::from_str(r#"{"body":"See this. \ue200cite\ue202turn4search5\ue201 Next."}"#).unwrap();
    clean_citation_args("post", &mut args);
    assert_eq!(args, serde_json::json!({"body":"See this. Next."}));
    for tool in ["shell", "apply_patch", "query", "mcp__test__post"] {
        let raw = serde_json::json!({"body": prose, "command": command, "patch": prose, "sql": prose});
        let mut args = raw.clone();
        clean_citation_args(tool, &mut args);
        assert_eq!(args, raw);
    }
}

#[test]
fn citation_cleanup_cannot_create_check_directives() {
    let marker = "\u{e200}cite\u{e202}turn4search5\u{e201}";
    let lines = [
        format!("{marker} $ printf ok"),
        format!("First line.\n{marker} $ printf ok"),
        format!("{marker} shot: Look at the panel"),
        format!("{marker} metric: elapsed"),
    ];
    for (tool, field) in [("task", "accept"), ("review", "findings")] {
        let mut args = serde_json::json!({field: lines});
        clean_citation_args(tool, &mut args);
        assert_eq!(args[field], serde_json::json!(lines));
    }
}

#[test]
fn unweb_removes_the_source_instruction_only_with_the_web_line() {
    for sources in ["", WEB_SOURCES] {
        let instructions = format!("Work.{WEB}{sources}\n\nProject text.");
        let (instructions, tools) = super::tools::unweb(&instructions, &specs(&[], true, true));
        assert_eq!(instructions, "Work.\n\nProject text.");
        assert_eq!(tools.get(), specs(&[], true, false).get());
    }
}

/// collab's tools: each call is named in it, and answered `{name} ran`.
struct NoTools(Vec<String>);
impl Tools for NoTools {
    fn call(&mut self, call: &Call, _: &AtomicBool) -> Output {
        self.0.push(call.name.to_owned());
        Output { text: format!("{} ran", call.name), is_error: false }
    }
}

struct Run {
    events: Vec<AgentEvent>,
    items: Vec<Box<RawValue>>,
    /// The collab tools it ran.
    ran: Vec<String>,
    /// Whether a full context compacts itself after the turn.
    auto: bool,
}

/// One turn of member "ann" in `dir`, mode `mode`, against `url`; an
/// Ask is answered with `refuse`.
fn turn(url: &str, dir: &Path, store: &Session, mode: &str, stop: &AtomicBool, on: impl FnMut(&AgentEvent)) -> Run {
    turn_on(Vec::new(), true, url, dir, store, mode, stop, &Live::default(), on)
}

/// turn() on a conversation that holds `items` already, by a member
/// whose full context compacts itself if `auto`, planning while
/// `live` says so.
#[allow(clippy::too_many_arguments)]
fn turn_on(
    items: Vec<Box<RawValue>>,
    auto: bool,
    url: &str,
    dir: &Path,
    store: &Session,
    mode: &str,
    stop: &AtomicBool,
    live: &Live,
    on: impl FnMut(&AgentEvent),
) -> Run {
    let mut login = super::super::auth::Token("test-only-plan-token".into());
    turn_with_login("s1", items, auto, url, dir, store, mode, stop, live, &mut login, on)
}

#[allow(clippy::too_many_arguments)]
fn turn_with_login(
    session: &str,
    mut items: Vec<Box<RawValue>>,
    auto: bool,
    url: &str,
    dir: &Path,
    store: &Session,
    mode: &str,
    stop: &AtomicBool,
    live: &Live,
    login: &mut dyn Login,
    mut on: impl FnMut(&AgentEvent),
) -> Run {
    let (tx, rx): (Sender<Answered>, _) = channel();
    let mut tools = NoTools(Vec::new());
    // the group's data, with no rule of its own: the one the worktree
    // is in (<data>/worktrees/<name>), else one apart from it
    let apart = tempfile::tempdir().unwrap();
    let data = dir.parent().filter(|p| p.ends_with("worktrees")).and_then(Path::parent).unwrap_or(apart.path());
    let mut m = Member {
        url,
        login,
        name: "ann",
        session: session.into(),
        history_route: store.request_route(session).unwrap().unwrap_or_default(),
        dir,
        data,
        store,
        tools: &mut tools,
        instructions: &mut "Work.".to_owned(),
        specs: &mut specs(&[], true, false),
        fresh: &|_, mcp| ("Work.".to_owned(), specs(mcp, true, false)),
        web_ok: &mut false,
        no_images: &mut None,
        rejected_images: &mut RejectedImages::load(store, session).unwrap(),
        efforts: &mut Efforts::default(),
        mcp: None,
        answers: &rx,
        stop,
        live,
        context: 0,
        estimate: 0,
        auto,
        turn: 1,
        seq: 0,
        unrecorded: (0, String::new()),
        refusal: None,
        retry: TurnRetry::Never,
        status: None,
    };
    let mut events = Vec::new();
    m.turn("hi", &Settings { model: "gpt-test", effort: Some("low"), mode, window: None, speed: None }, &mut items, &mut |e| {
        if let AgentEvent::Ask { request_id, .. } | AgentEvent::FileChangeAsk { request_id, .. } = &e {
            tx.send(Answered { id: request_id.clone(), refused: Some("not now".into()), always: false }).unwrap();
        }
        on(&e);
        events.push(e);
    });
    let auto = m.auto;
    Run { events, items, ran: tools.0, auto }
}

#[test]
fn a_credential_transition_keeps_the_old_session_and_rotates_after_the_summary() {
    for prior in [Route::Plan, Route::Api] {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Arc::new(super::super::pricing::Ledger::default());
        let store = db().with_api_spend(Some(&ledger));
        store.save_session("ann", "s1", Some("origin")).unwrap();
        let row = store::Request { name: "ann", session: "s1", turn: 0, seq: 0, kind: "turn", model: "gpt-test", effort: None };
        let usage = responses::Usage::default();
        store.prompt_set("s1", "Work.", Some("[]")).unwrap();
        let ended = store::Ended { usage: &usage, status: Some(200), tries: 1, error: None, ms: 1 };
        store.request_add_attempts(&row, std::iter::once((ended, prior)), Some(prior)).unwrap();
        let mut login: Box<dyn Login> = if prior == Route::Plan {
            super::super::api_key::ApiKey::parse("sk-test".into()).unwrap().with_epoch(ledger.select_api(true).unwrap())
        } else {
            Box::new(super::super::auth::Token("t".into()))
        };
        let items = vec![
            item(&serde_json::json!({"type":"reasoning","encrypted_content":"sealed"})),
            item(&serde_json::json!({"type":"function_call","call_id":"c1","name":"post","arguments":"{}"})),
            item(&serde_json::json!({"type":"function_call_output","call_id":"c1","output":"stored result"})),
        ];
        store.items_add("s1", &items).unwrap();
        // The format of this refusal and acceptance of the projected
        // tool pair are assumptions to check in an approved live trial.
        let body = r#"{"error":{"code":"invalid_encrypted_content"}}"#;
        let refusal = format!("HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        let summary = answer("summary");
        let summary = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nx-ratelimit-remaining-requests: 13\r\n\r\n{summary}",
            summary.len()
        );
        let (url, got) = server(vec![Some(refusal), Some(summary), Some(answer("continue"))]);
        let stop = AtomicBool::new(false);
        let mode = "auto";
        let specs = specs(&[], true, false);
        let side = aside(
            &url,
            &mut *login,
            &store,
            "ann",
            "btw",
            "gpt-test",
            None,
            "Work.",
            &items,
            &specs,
            "s1",
            &|| stop.load(Ordering::Relaxed),
            Duration::from_secs(1),
        );
        assert!(matches!(side, Err(Error::Bad(why)) if why.contains("credential changed")));
        assert!(got.lock().unwrap().is_empty());
        let run = turn_with_login("s1", items, true, &url, dir.path(), &store, mode, &stop, &Live::default(), &mut *login, |_| {});
        assert_eq!(end(&run.events), (false, ""));
        if prior == Route::Plan {
            assert_eq!(ledger.limits("ann", "gpt-test").unwrap().requests.remaining, Some(13));
        } else {
            assert!(ledger.limits("ann", "gpt-test").is_none());
        }
        assert!(run.ran.is_empty());
        let (session, origin) = store.saved_session("ann").unwrap().unwrap();
        assert_ne!(session, "s1");
        assert_eq!(origin.as_deref(), Some("origin"));
        assert!(run.events.windows(2).any(|events| matches!(events,
            [AgentEvent::Session(name), AgentEvent::Compacted { auto: true, summary: Some(summary), .. }]
                if name == &session && summary == "summary")));
        assert_eq!(store.request_route("s1").unwrap(), Some(prior));
        assert_eq!(store.request_route(&session).unwrap(), Some(login.route()));
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0]["input"][0]["encrypted_content"], "sealed");
        assert_eq!(got[1]["input"][0]["call_id"], "c1");
        assert_eq!(output(&got[1], "c1"), "stored result");
        assert_eq!(got[1]["prompt_cache_key"], "s1");
        assert_eq!(got[2]["prompt_cache_key"], session);
        let mut old = Vec::new();
        store.items_of("s1", &mut old).unwrap();
        assert!(encrypted_reasoning(&old[0]));
    }
}

#[test]
fn a_context_length_refusal_is_not_a_credential_transition() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    store.save_session("ann", "s1", None).unwrap();
    store.prompt_set("s1", "Work.", Some("[]")).unwrap();
    let items = vec![item(&serde_json::json!({"type":"reasoning","encrypted_content":"sealed"}))];
    store.items_add("s1", &items).unwrap();
    let body = r#"{"error":{"code":"context_length_exceeded"}}"#;
    let refusal = format!("HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    let (url, got) = server(vec![Some(refusal), Some(answer("a shorter history")), Some(answer("continue"))]);
    let stop = AtomicBool::new(false);
    let mut login = super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let run = turn_with_login("s1", items, true, &url, dir.path(), &store, "auto", &stop, &Live::default(), &mut login, |_| {});
    assert_eq!(end(&run.events), (false, ""));
    assert!(!run.events.iter().any(|e| matches!(e, AgentEvent::CredentialTransition(_))));
    assert_eq!(store.saved_session("ann").unwrap().unwrap().0, "s1");
    assert!(got.lock().unwrap().iter().all(|r| r["prompt_cache_key"] == "s1"));
    assert_eq!(store.request_route("s1").unwrap(), Some(Route::Api));
}

#[test]
fn a_collab_call_is_kept_and_answered_from_calls_when_delivered_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let post = || Some(calls("c1", "post", serde_json::json!({"kind": "answer", "body": "it builds"})));
    let (url, got) = server(vec![post(), Some(answer("ok")), post(), Some(answer("ok"))]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(r.ran, ["post"]);
    assert!(matches!(store.call_of("s1", "c1").unwrap(), Some(store::Call::Done { text, is_error: false }) if text == "post ran"));
    // the same call again: its kept result, the post not made twice
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert!(r.ran.is_empty());
    assert_eq!(output(&got.lock().unwrap()[3], "c1"), "post ran");
}

#[test]
fn a_collab_call_left_started_is_not_run_again_and_says_how_to_check() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    // collab stopped between the post and its result
    store.call_started("s1", "c1", "post").unwrap();
    let (url, got) = server(vec![Some(calls("c1", "post", serde_json::json!({"kind": "answer", "body": "it builds"}))), Some(answer("ok"))]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert!(r.ran.is_empty());
    let out = output(&got.lock().unwrap()[1], "c1");
    assert!(out.starts_with("post not run again") && out.contains("Query your last messages"), "{out}");
}

#[test]
fn a_call_is_run_by_its_name_whatever_its_namespace_and_sent_back_as_it_came() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let shell = |id: &str, ns: Option<&str>| {
        let mut call = serde_json::json!({"type": "function_call", "call_id": id, "name": "shell", "arguments": serde_json::json!({"command": format!("echo {id}")}).to_string()});
        if let Some(ns) = ns {
            call["namespace"] = ns.into();
        }
        call
    };
    let three = [shell("c1", None), shell("c2", Some("")), shell("c3", Some("functions"))];
    let items: Vec<Value> = three.iter().map(|c| serde_json::json!({"type": "response.output_item.done", "item": c})).collect();
    let (url, got) = server(vec![Some(sse(&[items[0].clone(), items[1].clone(), items[2].clone(), done(50)])), Some(answer("ok"))]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let reqs = got.lock().unwrap();
    for (c, id) in three.iter().zip(["c1", "c2", "c3"]) {
        assert_eq!(output(&reqs[1], id), format!("exit code: 0\n{id}\n"));
        // the call goes back with its namespace, as the service sent it
        assert!(reqs[1]["input"].as_array().unwrap().contains(c), "{id}: {}", reqs[1]["input"]);
    }
}

#[test]
fn a_btw_response_cannot_make_a_read_or_change_the_main_history() {
    let store = db();
    store.join("ann").unwrap();
    store.set_seen("ann", 42).unwrap();
    let user = |text| item(&serde_json::json!({"type":"message","role":"user","content":[{"type":"input_text","text":text}]}));
    let main = user("main item");
    store.items_add("s1", std::slice::from_ref(&main)).unwrap();
    let (url, got) = server(vec![Some(calls("side", "read", serde_json::json!({})))]);
    let mut login = super::super::auth::Token("test-only-plan-token".into());
    let tools = RawValue::from_string("[]".into()).unwrap();
    aside(
        &url,
        &mut login,
        &store,
        "ann",
        "btw",
        "gpt-test",
        None,
        "Work.",
        &[main.clone(), user("side only")],
        &tools,
        "s1",
        &|| false,
        Duration::from_secs(5),
    )
    .unwrap();
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["tool_choice"], "none");
    assert_eq!(store.seen_of("ann").unwrap(), 42);
    assert!(store.call_of("s1", "side").unwrap().is_none());
    assert_eq!(kept(&store), [main.get()]);
}

#[test]
fn only_a_read_that_can_move_the_cursor_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let (url, got) = server(vec![
        Some(calls("c1", "read", serde_json::json!({}))),
        Some(calls("c2", "query", serde_json::json!({"sql": "SELECT 1"}))),
        Some(calls("c3", "read", serde_json::json!({"before": 42}))),
        Some(answer("ok")),
        Some(calls("c1", "read", serde_json::json!({}))),
        Some(answer("ok")),
    ]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(r.ran, ["read", "query", "read"]);
    assert!(matches!(store.call_of("s1", "c1").unwrap(), Some(store::Call::Done { text, is_error: false }) if text == "read ran"));
    assert!(store.call_of("s1", "c2").unwrap().is_none());
    assert!(store.call_of("s1", "c3").unwrap().is_none());
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert!(r.ran.is_empty());
    assert_eq!(output(&got.lock().unwrap()[5], "c1"), "read ran");
}

fn db() -> Session {
    let db = stoolap::Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    Session::new(db).unwrap()
}

/// The cost to keep a successful plan request with an unchanged route.
#[test]
#[ignore]
fn keep_plan_request_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let n: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let ledger = std::sync::Arc::new(crate::harness::openai::pricing::Ledger::default());
    let store = db().with_api_spend((std::env::var("LEDGER").as_deref() != Ok("0")).then_some(&ledger));
    let mut row = store::Request { name: "ann", session: "s1", turn: 1, seq: 0, kind: "turn", model: "gpt-test", effort: Some("low") };
    let mut got = Ok(responses::Usage { input: 100, cached: 80, output: 10, reasoning: 4, tier: None });
    let mut tried = Tried::default();
    (tried.tries, tried.status) = (1, Some(200));
    keep(&store, &row, &mut got, &tried).unwrap();
    let (allocs, bytes, start) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
    for seq in 1..=n {
        row.seq = seq as i64;
        std::hint::black_box(keep(&store, &row, &mut got, &tried).unwrap());
    }
    let elapsed = start.elapsed();
    if let Some(n) = std::num::NonZeroU32::new(n) {
        println!(
            "one saved plan request: {} allocations, {} B, {:?}",
            (crate::ALLOCS.load(Relaxed) - allocs) / u64::from(n.get()),
            (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(n.get()),
            elapsed / n.get()
        );
    }
}

/// Loopback request, streamed events, Stoolap rows and stream-file save.
/// `N=1000 API=1 cargo test --release --lib successful_stream_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn successful_stream_cost() {
    let n: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(1000);
    let home = tempfile::tempdir().unwrap();
    let mut feed = crate::app::stream_cost_sink(home.path());
    let store = db();
    let (url, _) = server(vec![Some(answer("One local response.")); n as usize + 1]);
    let mut login: Box<dyn Login> = if std::env::var_os("API").is_some() {
        Box::new(super::super::api_key::ApiKey::parse("test-only-key".into()).unwrap())
    } else {
        Box::new(super::super::auth::Token("test-only-plan".into()))
    };
    let (stop, live) = (AtomicBool::new(false), Live::default());
    let mut one = |seq| {
        let run = turn_with_login(&format!("fixture-{seq}"), Vec::new(), false, &url, home.path(), &store, "auto", &stop, &live, &mut *login, |_| {});
        assert!(!end(&run.events).0);
        feed(run.events);
    };
    one(0);
    let (a, b, start) = (crate::ALLOCS.load(Ordering::Relaxed), crate::ALLOC_BYTES.load(Ordering::Relaxed), Instant::now());
    for seq in 1..=n {
        one(seq);
    }
    if n > 0 {
        println!(
            "successful stream: {} allocations, {} B, {:?}",
            (crate::ALLOCS.load(Ordering::Relaxed) - a) / u64::from(n),
            (crate::ALLOC_BYTES.load(Ordering::Relaxed) - b) / u64::from(n),
            start.elapsed() / n
        );
    }
}

/// The conversation kept for session s1, as the turn holds it.
fn kept(store: &Session) -> Vec<String> {
    let mut items = Vec::new();
    store.items_of("s1", &mut items).unwrap();
    items.iter().map(|i| i.get().to_owned()).collect()
}

/// The requests kept, each a row of openai_requests from name to
/// tries, in their order.
fn requests(store: &Session) -> Vec<String> {
    let mut out = String::new();
    let sql = "SELECT name, session, seq, kind, model, effort, input, cached, output, reasoning, status, error, tries FROM openai_requests ORDER BY id";
    store.query(sql, 64 << 10, &mut out).unwrap();
    out.lines().skip(1).filter(|l| !l.starts_with('(')).map(str::to_owned).collect()
}

fn texts(items: &[Box<RawValue>]) -> Vec<String> {
    items.iter().map(|i| i.get().to_owned()).collect()
}

fn end(events: &[AgentEvent]) -> (bool, &str) {
    match events.last() {
        Some(AgentEvent::TurnEnd { is_error, error, .. }) => (*is_error, error),
        _ => panic!("the turn did not end with TurnEnd"),
    }
}

/// A compaction's events in `events`, in order.
fn compactions(events: &[AgentEvent]) -> Vec<&'static str> {
    let said = |e: &AgentEvent| match e {
        AgentEvent::Compacting(true) => Some("start"),
        AgentEvent::Compacting(false) => Some("end"),
        AgentEvent::Compacted { .. } => Some("compacted"),
        _ => None,
    };
    events.iter().filter_map(said).collect()
}

pub(in super::super) fn output(req: &Value, id: &str) -> String {
    let out = req["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output" && i["call_id"] == id);
    out.unwrap_or_else(|| panic!("no output for {id} in {req}"))["output"].as_str().unwrap().to_owned()
}

#[test]
fn a_full_context_is_compacted_before_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let call =
        serde_json::json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": serde_json::json!({"command": "echo hi"}).to_string()});
    let full = serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": COMPACT_AT, "output_tokens": 5}}});
    let thought = serde_json::json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "ENC"});
    let (url, got) = server_on(
        vec![
            Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), full])),
            Some(summed(&[serde_json::json!({"type": "response.output_item.done", "item": thought})], "the work so far")),
            Some(answer("ok")),
        ],
        true,
    );
    // a decision the user keeps comes back beside the summary
    store.post(90_001, "robin", "say", "no sed", &store::About::default()).unwrap();
    store.toggle_kept(90_001).unwrap();
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    assert!(r.events.iter().any(|e| matches!(e,
        AgentEvent::Compacted { auto: true, before, after: 0, summary: Some(summary) }
            if *before == COMPACT_AT + 5 && summary == "the work so far")));
    let reqs = got.lock().unwrap();
    // the compaction's request: the whole conversation, the ask last,
    // with the member's instructions, tools and cache key
    same_cache_prefix(&reqs[0], &reqs[1]);
    let input = reqs[1]["input"].as_array().unwrap();
    let ask = input.last().unwrap()["content"][0]["text"].as_str().unwrap();
    assert_eq!(ask, SUMMARIZE);
    assert!(ask.contains("List the scratch directories and result or measurement files you created and still need."));
    assert!(ask.contains("Give each absolute path with one line on what it holds."));
    assert!(ask.contains("List the questions that you asked and that have no answer, by message ID."));
    assert_eq!(output(&reqs[1], "c1"), "exit code: 0\nhi\n");
    // each request, the compaction's too, names the session as codex does
    for req in reqs.iter() {
        session_named(req, "s1");
        the_route_takes(req);
    }
    // after it: the user's message, the kept decisions, then the
    // summary's text alone
    let after: Vec<&str> = reqs[2]["input"].as_array().unwrap().iter().map(|i| i["type"].as_str().unwrap()).collect();
    assert_eq!(after, ["message", "message", "message"]);
    assert_eq!(reqs[2]["input"][0]["content"][0]["text"], "hi");
    assert_eq!(reqs[2]["input"][1]["content"][0]["text"], format!("{}#90001 robin [say] no sed\n\n", crate::runtime::server::STANDING));
    assert_eq!(reqs[2]["input"][2]["role"], "user");
    assert_eq!(reqs[2]["input"][2]["content"][0]["text"], format!("{SUMMARY}\nthe work so far"));
    assert_eq!(kept(&store), texts(&r.items));
    assert_eq!(r.items.len(), 4, "the user's message, the decisions, the summary and the answer");
}

#[test]
fn a_compaction_moves_to_the_instructions_as_they_are_now_kept_with_its_items_or_neither() {
    let db = stoolap::Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let old = vec![item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]}))];
    store.items_add("s1", &old).unwrap();
    // a session from before its tools were kept
    store.prompt_set("s1", "You are @alice.", None).unwrap();
    let (url, got) = server(vec![Some(summed(&[], "sum")), Some(summed(&[], "sum"))]);
    let mut login = super::super::auth::Token("t".into());
    let mut instructions = "You are @alice.".to_owned();
    let mut tools = specs(&[], false, false);
    let mut m = Member {
        url: &url,
        login: &mut login,
        name: "ann",
        session: "s1".into(),
        history_route: Route::Plan,
        dir: Path::new("."),
        data: Path::new("."),
        store: &store,
        tools: &mut NoTools(Vec::new()),
        instructions: &mut instructions,
        specs: &mut tools,
        fresh: &|_, mcp| ("You are @ann.".to_owned(), specs(mcp, true, false)),
        web_ok: &mut false,
        no_images: &mut None,
        rejected_images: &mut RejectedImages::default(),
        efforts: &mut Efforts::default(),
        mcp: None,
        answers: &channel().1,
        stop: &AtomicBool::new(false),
        live: &Live::default(),
        context: 0,
        estimate: 0,
        auto: true,
        turn: 7,
        seq: 0,
        unrecorded: (0, String::new()),
        refusal: None,
        retry: TurnRetry::Never,
        status: None,
    };
    let set = Settings { model: "gpt-test", effort: None, mode: "auto", window: None, speed: None };
    // the turn before had a context of 1500 tokens
    let usage = responses::Usage { input: 1000, cached: 0, output: 500, reasoning: 0, tier: None };
    let row = store::Request { name: "ann", session: "s1", turn: 6, seq: 0, kind: "turn", model: "gpt-test", effort: None };
    store.request_add(&row, &store::Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 }).unwrap();
    // an older unkept compaction's row with the key the kept one gets
    // (turn 7, seq 1): only the kept request's own row is marked
    let row = store::Request { turn: 7, seq: 1, kind: "compact", ..row };
    store.request_add(&row, &store::Ended { usage: &usage, status: Some(200), error: Some("unkept"), tries: 1, ms: 1 }).unwrap();
    // the instructions cannot be kept: nor are the items, and the
    // member goes on as it was; its answered request stays unkept, as
    // after a crash before items_set, and a restart reads the context
    // the conversation still has
    db.execute("DROP TABLE openai_prompts", ()).unwrap();
    let mut items = old.clone();
    let mut events = Vec::new();
    let failed = m.compact(&set, &mut items, false, &mut |e| events.push(e)).unwrap_err();
    assert!(failed.contains("collab cannot keep the compaction"), "{failed}");
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::Compacted { .. })));
    assert_eq!((texts(&items), kept(&store)), (texts(&old), texts(&old)));
    assert_eq!((m.instructions.as_str(), m.specs.get()), ("You are @alice.", specs(&[], false, false).get()));
    assert_eq!(store.context_in("s1").unwrap(), 1500);
    // kept: the summary's request still sends the old ones, as its
    // prefix is the conversation's; the next request the new ones
    store::init_schema(&db).unwrap();
    m.compact(&set, &mut items, false, &mut |_| {}).unwrap();
    assert_eq!(kept(&store), texts(&items));
    assert_eq!((m.instructions.as_str(), m.specs.get()), ("You are @ann.", specs(&[], true, false).get()));
    let new = Some(("You are @ann.".to_owned(), Some(specs(&[], true, false).get().to_owned())));
    assert_eq!(store.prompt_of("s1").unwrap(), new);
    let old_tools: Value = serde_json::from_str(specs(&[], false, false).get()).unwrap();
    assert!(got.lock().unwrap().iter().all(|r| r["_instructions"] == "You are @alice." && r["tools"] == old_tools));
    // kept with its summary: the context is new, and only that
    // request's row is marked kept, the failed one stays unkept
    assert_eq!(store.context_in("s1").unwrap(), 0);
    let errors: Vec<String> = requests(&store).iter().map(|r| r.split(" | ").nth(11).unwrap().to_owned()).collect();
    assert_eq!(errors, ["NULL", "unkept", "unkept", "NULL"]);
    let keys: Vec<String> = requests(&store).iter().map(|r| r.split(" | ").nth(2).unwrap().to_owned()).collect();
    assert_eq!(keys, ["0", "1", "0", "1"], "the kept row and the older one share their seq");
}

/// `req`'s headers name `session` as its session and thread, and none
/// of codex's own.
fn session_named(req: &Value, session: &str) {
    let head = req["_head"].as_object().unwrap();
    assert_eq!((head["session-id"].as_str(), head["thread-id"].as_str()), (Some(session), Some(session)), "{head:?}");
    assert!(!head.keys().any(|k| k.starts_with("x-codex-") || k == "originator" || k == "x-client-request-id"), "{head:?}");
    assert_eq!(req["prompt_cache_key"], session);
}

/// `req` keeps the official route's limits (SIWC preview-limitations):
/// only the fields it takes, store off and a stream, no system message,
/// and function tools in a namespace only.
fn the_route_takes(req: &Value) {
    const TAKES: [&str; 10] = ["model", "input", "tools", "tool_choice", "parallel_tool_calls", "reasoning", "store", "stream", "include", "prompt_cache_key"];
    // _head and _instructions are the fake server's
    let keys: Vec<&str> = req.as_object().unwrap().keys().map(String::as_str).filter(|k| !k.starts_with('_')).collect();
    assert!(keys.iter().all(|k| TAKES.contains(k)), "{keys:?}");
    assert_eq!((req["store"].as_bool(), req["stream"].as_bool()), (Some(false), Some(true)));
    assert!(req["input"].as_array().unwrap().iter().all(|i| i["role"] != "system"), "{}", req["input"]);
    // the functions in one namespace; the service's web search, a tool
    // it runs, after it
    for space in req["tools"].as_array().unwrap() {
        if space["type"] == "web_search" {
            continue;
        }
        assert_eq!(space["type"], "namespace");
        assert!(space["tools"].as_array().unwrap().iter().all(|t| t["type"] == "function" || t["type"] == "custom"), "{space}");
    }
}

/// A stream's events: `first`, the summary `text` as its message, then
/// its end.
fn summed(first: &[Value], text: &str) -> String {
    let said = serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]});
    let mut events = first.to_vec();
    events.extend([serde_json::json!({"type": "response.output_item.done", "item": said}), done(10)]);
    sse(&events)
}

#[test]
fn a_compaction_with_no_summary_is_asked_once_more_then_ends_auto_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let call = serde_json::json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": serde_json::json!({"command": "true"}).to_string()});
    let full = serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": COMPACT_AT, "output_tokens": 0}}});
    let (url, got) = server(vec![
        Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": call.clone()}), full.clone()])),
        Some(calls("c2", "shell", serde_json::json!({"command": "true"}))),
        // a text with a call is no summary: the text may say only what
        // the call is for
        Some(summed(&[serde_json::json!({"type": "response.output_item.done", "item": call.clone()})], "I check the files first.")),
    ]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    let (failed, why) = end(&r.events);
    assert!(failed && why.contains("called a tool") && why.contains("/compact"), "{why}");
    // its end is said too: the member is not left compacting
    assert_eq!(compactions(&r.events), ["start", "end"]);
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 3, "the turn's request, then the compaction's two");
    assert!(got[1..].iter().all(|req| req["tool_choice"] == "none"));
    assert!(r.ran.is_empty() && !r.auto);
    assert_eq!(r.items.len(), 3, "the message, the call and its output");
    assert_eq!(kept(&store), texts(&r.items));
    // both answers are counted, and a restart reads the context the
    // conversation still has, not a compacted one
    let rows = requests(&store);
    assert_eq!(rows.iter().filter(|r| r.contains("| compact |") && r.contains("| unkept |")).count(), 2, "{rows:?}");
    assert_eq!(store.context_in("s1").unwrap(), COMPACT_AT);
    // auto off: a request refused as too long asks for no summary, and
    // the turn ends with why
    let store = db();
    let refused = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
    let (url, got) = server(vec![Some(refused), Some(summed(&[], "sum"))]);
    let r = turn_on(Vec::new(), false, &url, dir.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), |_| {});
    assert_eq!(end(&r.events), (true, "the conversation is longer than the model's context window"));
    assert_eq!(got.lock().unwrap().len(), 1, "no compaction's request");
    assert!(!r.auto);
    // an empty text is no summary either; one in the second answer is
    let store = db();
    let (url, got) = server(vec![
        Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), full])),
        Some(answer(" ")),
        Some(summed(&[], "sum")),
        Some(answer("ok")),
    ]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    assert!(r.auto);
    assert_eq!(got.lock().unwrap()[3]["input"][1]["content"][0]["text"], format!("{SUMMARY}\nsum"));
}

#[test]
fn a_member_with_a_known_window_compacts_at_90_percent_of_it() {
    assert_eq!(compact_at(None, Route::Plan), COMPACT_AT);
    assert_eq!(compact_at(Some(500_000), Route::Plan), 450_000);
    // the billed API stays under the long-context price step
    for model in ["gpt-6.2-astra", "gpt-6.2-sol", "gpt-5.4"] {
        let window = super::super::models::api_model(model).0;
        assert_eq!(window, Some(1_050_000), "{model}");
        assert_eq!(compact_at(window, Route::Api), COMPACT_AT);
    }
    assert_eq!(compact_at(None, Route::Api), COMPACT_AT);
    assert_eq!(compact_at(Some(200_000), Route::Api), 180_000);
    assert_eq!(COMPACT_AT, 232_560);
}

#[test]
fn stop_in_a_compaction_ends_it_and_keeps_the_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let call = serde_json::json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": serde_json::json!({"command": "true"}).to_string()});
    let full = serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": COMPACT_AT, "output_tokens": 0}}});
    // the compaction's stream sends a delta, then holds
    let (url, got) = server(vec![Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), full])), None]);
    let stop = AtomicBool::new(false);
    let start = Instant::now();
    let r = std::thread::scope(|s| {
        s.spawn(|| {
            while got.lock().unwrap().len() < 2 {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(200));
            stop.store(true, Ordering::Relaxed);
        });
        turn(&url, dir.path(), &store, "auto", &stop, |_| {})
    });
    assert_eq!(end(&r.events), (false, ""));
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!(compactions(&r.events), ["start", "end"], "stopped, its end is said");
    assert!(!r.events.iter().any(|e| matches!(e, AgentEvent::CompactedTools(_))));
    assert_eq!(r.items.len(), 3, "the message, the call and its output");
    assert_eq!(kept(&store), texts(&r.items));
}

#[test]
fn a_request_refused_as_too_long_is_compacted_and_sent_once_more() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
    let (url, got) = server(vec![Some(full.clone()), Some(summed(&[], "sum")), Some(answer("ok"))]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    assert!(r.events.iter().any(|e| matches!(e, AgentEvent::Compacted { auto: true, .. })));
    let reqs = got.lock().unwrap();
    let after: Vec<&str> = reqs[2]["input"].as_array().unwrap().iter().map(|i| i["type"].as_str().unwrap()).collect();
    assert_eq!(after, ["message", "message"]);
    drop(reqs);
    assert_eq!(kept(&store), texts(&r.items));
    attempts_close(&r.events);
    // refused again after the compaction: the turn ends, the message kept
    let (url, got) = server(vec![Some(full.clone()), Some(summed(&[], "sum")), Some(full)]);
    let store = db();
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (true, "the conversation is longer than the model's context window"));
    assert_eq!(got.lock().unwrap().len(), 3);
    assert_eq!(kept(&store), texts(&r.items));
    assert_eq!(r.items.len(), 2, "the user's message and the summary");
}

#[test]
fn a_compaction_too_long_drops_the_oldest_user_turn_and_goes_again() {
    let dir = tempfile::tempdir().unwrap();
    let raw = |v: Value| RawValue::from_string(v.to_string()).unwrap();
    let user = |t: &str| raw(serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": t}]}));
    let said = || raw(serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "ok"}]}));
    let before = vec![
        user("old"),
        raw(serde_json::json!({"type": "function_call", "call_id": "c0", "name": "shell", "arguments": "{}"})),
        raw(serde_json::json!({"type": "function_call_output", "call_id": "c0", "output": "o"})),
        said(),
        user("mid"),
        said(),
    ];
    let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
    let ok = summed(&[], "sum");
    let store = db();
    let (url, got) = server(vec![Some(full.clone()), Some(full.clone()), Some(ok), Some(answer("ok"))]);
    let r = turn_on(before.clone(), true, &url, dir.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    // one start and one end over the cut copies
    assert_eq!(compactions(&r.events), ["start", "compacted", "end"]);
    let reqs = got.lock().unwrap();
    let types = |i: usize| -> Vec<String> { reqs[i]["input"].as_array().unwrap().iter().map(|x| x["type"].as_str().unwrap().to_owned()).collect() };
    // the first compaction sends all; the second starts at "mid", with
    // no output whose call is gone
    assert_eq!(types(1).len(), 8);
    assert_eq!(types(2), ["message", "message", "message", "message"]);
    assert_eq!(reqs[2]["input"][0]["content"][0]["text"], "mid");
    let after: Vec<String> = types(3);
    assert_eq!(after, ["message", "message", "message"], "mid, hi, then the summary");
    drop(reqs);
    assert_eq!(kept(&store), texts(&r.items));
    // nothing left to drop: the turn ends with why, the conversation kept
    let store = db();
    let (url, got) = server(vec![Some(full.clone()), Some(full)]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (true, "the compaction: the conversation is longer than the model's context window"));
    assert_eq!(compactions(&r.events), ["start", "end"]);
    assert_eq!(got.lock().unwrap().len(), 2);
    assert_eq!(kept(&store), texts(&r.items));
}

#[test]
fn a_newest_turn_too_long_alone_is_sent_with_its_outputs_cut() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
    let (url, got) = server(vec![
        Some(calls("c1", "shell", serde_json::json!({"command": "echo hi"}))),
        Some(full.clone()),
        Some(full),
        Some(summed(&[], "sum")),
        Some(answer("ok")),
    ]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let reqs = got.lock().unwrap();
    // the first compaction sends the output whole, the second cut
    assert_eq!(output(&reqs[2], "c1"), "exit code: 0\nhi\n");
    assert_eq!(output(&reqs[3], "c1"), CUT);
    assert!(reqs[3]["input"].as_array().unwrap().iter().any(|i| i["type"] == "function_call" && i["call_id"] == "c1"));
    drop(reqs);
    assert_eq!(kept(&store), texts(&r.items));
}

#[test]
fn a_cut_copy_refused_again_has_one_more_output_cut() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
    let (url, got) = server(vec![
        Some(calls("c1", "shell", serde_json::json!({"command": "echo hi"}))),
        Some(calls("c2", "shell", serde_json::json!({"command": "echo a longer output"}))),
        Some(full.clone()),
        Some(full.clone()),
        Some(full),
        Some(summed(&[], "sum")),
        Some(answer("ok")),
    ]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let reqs = got.lock().unwrap();
    // the first cut copy cuts c2, the larger; refused, the next cuts c1 too
    assert_eq!((output(&reqs[4], "c1").as_str(), output(&reqs[4], "c2").as_str()), ("exit code: 0\nhi\n", CUT));
    assert_eq!((output(&reqs[5], "c1").as_str(), output(&reqs[5], "c2").as_str()), (CUT, CUT));
    drop(reqs);
    assert_eq!(kept(&store), texts(&r.items));
}

#[test]
fn shortened_cuts_the_largest_outputs_until_they_fit() {
    let out = |id: &str, n: usize| item(&serde_json::json!({"type": "function_call_output", "call_id": id, "output": "x".repeat(n)}));
    let big = COMPACT_AT as usize * 4;
    let items = vec![out("a", 10), out("b", big), out("c", big / 2), out("d", 20)];
    let said = |least| {
        let (short, cut) = shortened(&items, least, COMPACT_AT).unwrap();
        let said: Vec<String> = short.iter().map(|i| serde_json::from_str::<Value>(i.get()).unwrap()["output"].as_str().unwrap().to_owned()).collect();
        (said, cut)
    };
    // b alone leaves c's half window, which fits: a, c and d stay
    assert_eq!(said(1), (vec!["x".repeat(10), CUT.into(), "x".repeat(big / 2), "x".repeat(20)], 1));
    // refused again, one more: c, the largest left whole
    assert_eq!(said(2), (vec!["x".repeat(10), CUT.into(), CUT.into(), "x".repeat(20)], 2));
    assert!(shortened(&items, 5, COMPACT_AT).is_none());
    assert!(shortened(&[item(&serde_json::json!({"type": "message", "role": "user", "content": []}))], 1, COMPACT_AT).is_none());
}

#[test]
fn a_side_question_calls_no_tool_and_keeps_nothing() {
    let store = db();
    let (url, got) = server(vec![Some(answer("it builds"))]);
    let input = vec![item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "does it build?"}]}))];
    let login = &mut super::super::auth::Token("t".into());
    let stop = AtomicBool::new(false);
    let (text, _, _) = aside(
        &url,
        login,
        &store,
        "ann",
        "btw",
        "gpt-test",
        Some("low"),
        "Work.",
        &input,
        &specs(&[], true, true),
        "s1",
        &|| stop.load(Ordering::Relaxed),
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(text, "it builds");
    let req = &got.lock().unwrap()[0];
    // the member's tools and cache key, so the prompt cache serves it;
    // no tool may be used, the service's web search neither
    assert_eq!((req["tool_choice"].as_str(), req["prompt_cache_key"].as_str()), (Some("none"), Some("s1")));
    assert_eq!(req["parallel_tool_calls"], true);
    assert_eq!(req["tools"][0]["tools"].as_array().unwrap().len(), 4);
    assert_eq!(req["tools"][1]["type"], "web_search");
    assert_eq!(req["input"][0]["content"][0]["text"], "does it build?");
    session_named(req, "s1");
    the_route_takes(req);
    assert!(kept(&store).is_empty());
    // its request is kept, as the member's
    assert_eq!(requests(&store), ["ann | s1 | 0 | btw | gpt-test | low | 100 | 0 | 5 | 0 | 200 | NULL | 1"]);
}

/// A sign-in that renews each refused token.
struct Renews;

impl Login for Renews {
    fn access(&mut self, _: &AtomicBool) -> Result<String, super::super::auth::Failure> {
        Ok("t".into())
    }
    fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, super::super::auth::Failure> {
        Ok(true)
    }
}

/// A guess is sent once; a 401 is not renewed for it.
#[test]
fn a_refused_guess_is_not_sent_again() {
    let store = db();
    let refused = "HTTP/1.1 401 No\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned();
    let (url, got) = server(vec![Some(refused.clone()), Some(refused), Some(answer("x"))]);
    let stop = AtomicBool::new(false);
    let r = aside(
        &url,
        &mut Renews,
        &store,
        "ann",
        "suggest",
        "gpt-test",
        None,
        "Work.",
        &[],
        &specs(&[], true, false),
        "s1",
        &|| stop.load(Ordering::Relaxed),
        Duration::from_secs(5),
    );
    assert!(matches!(r, Err(Error::Status(401, _))));
    assert_eq!(got.lock().unwrap().len(), 1);
    // a side question renews it and asks again
    let r = aside(
        &url,
        &mut Renews,
        &store,
        "ann",
        "btw",
        "gpt-test",
        None,
        "Work.",
        &[],
        &specs(&[], true, false),
        "s1",
        &|| stop.load(Ordering::Relaxed),
        Duration::from_secs(5),
    );
    assert_eq!(r.unwrap().0, "x");
    assert_eq!(got.lock().unwrap().len(), 3);
}

/// The recap is sent once on the plan too: a 401 its sign-in could
/// renew, a 403 and a busy 503 each end it after one POST.
#[test]
fn a_recap_is_sent_once_whatever_the_refusal() {
    let store = db();
    let stop = AtomicBool::new(false);
    for (status, head) in [(401, "401 No"), (403, "403 No"), (503, "503 Busy")] {
        let refused = format!("HTTP/1.1 {head}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        let (url, got) = server(vec![Some(refused.clone()), Some(refused), Some(answer("x"))]);
        let r = aside_capped(
            &url,
            &mut Renews,
            &store,
            "ann",
            "recap",
            "gpt-test",
            None,
            "Recap.",
            &[],
            &specs(&[], true, false),
            "recap:ann",
            Some(600),
            &|| stop.load(Ordering::Relaxed),
            Duration::from_secs(5),
        );
        assert!(matches!(r, Err(Error::Status(s, _)) if s == status), "{status}: {r:?}");
        assert_eq!(got.lock().unwrap().len(), 1, "{status}");
    }
}

#[test]
fn a_side_request_with_no_answer_in_time_ends_without_cancelling_its_caller() {
    // the server sends a first delta and then holds the stream
    let (url, got) = server(vec![None, None]);
    let input = vec![item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "does it build?"}]}))];
    let start = Instant::now();
    let store = db();
    let login = &mut super::super::auth::Token("t".into());
    let stop = AtomicBool::new(false);
    for kind in ["btw", "suggest"] {
        let r = aside(
            &url,
            login,
            &store,
            "ann",
            kind,
            "gpt-test",
            None,
            "Work.",
            &input,
            &specs(&[], true, false),
            "s1",
            &|| stop.load(Ordering::Relaxed),
            SILENCE,
        );
        assert!(matches!(r, Err(Error::Bad(why)) if why.contains("in time")), "{kind}: {r:?}");
        assert!(!stop.load(Ordering::Relaxed), "{kind} cancelled its caller");
    }
    assert!(start.elapsed() < SILENCE * 5, "{:?}", start.elapsed());
    assert_eq!(got.lock().unwrap().len(), 2);
    // The status and the stop are kept for each request.
    assert_eq!(
        requests(&store),
        [
            "ann | s1 | 0 | btw | gpt-test | NULL | 0 | 0 | 0 | 0 | 200 | stopped | 1",
            "ann | s1 | 0 | suggest | gpt-test | NULL | 0 | 0 | 0 | 0 | 200 | stopped | 1",
        ]
    );
}

#[test]
fn a_compaction_keeps_the_latest_user_messages_that_fit() {
    let raw = |j: String| RawValue::from_string(j).unwrap();
    let user = |t: &str| raw(serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": t}]}).to_string());
    let big = "x".repeat(RETAINED);
    let items = vec![
        user("first"),
        // an earlier summary: the new one holds what it said
        user(&format!("{SUMMARY}\nold")),
        // the kept decisions: the compaction adds them anew
        user(&format!("{}#1 robin [say] old rule\n", crate::runtime::server::STANDING)),
        raw(r#"{"type":"message","role":"assistant","content":[]}"#.into()),
        user(&big),
        raw(r#"{"type":"function_call_output","call_id":"c","output":"o"}"#.into()),
        user("last"),
    ];
    let new = retained(&db(), &items, user("new"));
    let said: Vec<&str> = new.iter().map(|i| i.get().split("\"text\":\"").nth(1).map_or(i.get(), |t| t.split('"').next().unwrap())).collect();
    assert_eq!(said, ["first", "last", "new"]);
}

#[test]
fn each_request_tells_its_input_and_output_as_the_context() {
    // The card's share is the last request's
    // input and output, the next request's input, as codex-rs counts
    // total_tokens; its input alone would say 37%, not 51%
    let dir = tempfile::tempdir().unwrap();
    let used =
        |input: u64, output: u64| serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": input, "output_tokens": output}}});
    let call = serde_json::json!({"type": "function_call", "call_id": "c1", "name": "read", "arguments": "{}"});
    let first = sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), used(90_000, 2_000)]);
    let said = serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "ok"}]});
    let second = sse(&[serde_json::json!({"type": "response.output_item.done", "item": said}), used(100_000, 40_000)]);
    let (url, _) = server(vec![Some(first), Some(second)]);
    let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    let told: Vec<u64> = r.events.iter().filter_map(|e| if let AgentEvent::Context(n, _) = e { Some(*n) } else { None }).collect();
    assert_eq!(told, [92_000, 140_000]);
    assert_eq!(told[1] * 100 / 272_000, 51);
}

pub(crate) fn context_from_a_fake_main_response() -> AgentEvent {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = server(vec![Some(sse(&[done(2048)]))]);
    let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    r.events.into_iter().find(|e| matches!(e, AgentEvent::Context(..))).unwrap()
}

#[test]
fn cache_warmth_uses_the_route_model_and_cacheable_input() {
    let usage = responses::Usage { input: 2048, ..Default::default() };
    assert_eq!(cache_ttl(Route::Api, "gpt-6.2-sol", &usage), Some(Duration::from_secs(1800)));
    assert_eq!(cache_ttl(Route::Api, "gpt-5.4", &usage), Some(Duration::from_secs(300)));
    assert_eq!(cache_ttl(Route::Plan, "gpt-6.2-sol", &usage), Some(Duration::from_secs(300)));
    assert_eq!(cache_ttl(Route::Plan, "gpt-6.2-sol", &responses::Usage { input: 1023, ..Default::default() }), None);
}

#[test]
fn an_answer_s_plan_usage_is_told_as_limits_and_none_without_it() {
    // The head's x-codex usage, as a Codex member tells it
    let dir = tempfile::tempdir().unwrap();
    let call = serde_json::json!({"type": "function_call", "call_id": "c1", "name": "read", "arguments": "{}"});
    let head = "HTTP/1.1 200 OK\r\nx-codex-primary-used-percent: 81\r\nx-codex-primary-window-minutes: 300\r\nconnection: close\r\n\r\n";
    let first = format!("{head}{}", sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), done(100)]));
    let (url, _) = server(vec![Some(first), Some(answer("ok"))]);
    let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    let told: Vec<&Vec<Limit>> = r.events.iter().filter_map(|e| if let AgentEvent::Limits(l) = e { Some(l) } else { None }).collect();
    let five = Limit { name: "openai_five_hour".into(), used: 0.81, resets: 0, status: "allowed".into() };
    assert_eq!(told, [&vec![five]], "the second answer has no usage headers");
}

#[test]
fn a_compaction_s_and_a_side_question_s_plan_usage_is_told_too() {
    // An answer of any kind says the plan's usage, not
    // only the turn's
    let head = |used: u32| {
        format!("HTTP/1.1 200 OK\r\nx-codex-secondary-used-percent: {used}\r\nx-codex-secondary-window-minutes: 10080\r\nconnection: close\r\n\r\n")
    };
    let week = |used: f64| vec![Limit { name: "openai_seven_day".into(), used, resets: 0, status: "allowed".into() }];
    let dir = tempfile::tempdir().unwrap();
    let full = serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": COMPACT_AT, "output_tokens": 5}}});
    let call =
        serde_json::json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": serde_json::json!({"command": "echo hi"}).to_string()});
    let (url, _) = server(vec![
        Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), full])),
        Some(format!("{}{}", head(81), summed(&[], "the work so far"))),
        Some(answer("ok")),
    ]);
    let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let told: Vec<&Vec<Limit>> = r.events.iter().filter_map(|e| if let AgentEvent::Limits(l) = e { Some(l) } else { None }).collect();
    assert_eq!(told, [&week(0.81)], "only the compaction's answer has them");
    let (url, _) = server(vec![Some(format!("{}{}", head(90), answer("aside")))]);
    let login = &mut super::super::auth::Token("t".into());
    let got = aside(&url, login, &db(), "ann", "btw", "gpt-test", None, "Work.", &[], &specs(&[], true, false), "s1", &|| false, Duration::from_secs(5));
    assert_eq!(got.unwrap().2, week(0.9));
}

#[test]
fn a_text_answer_is_told_and_the_turn_ends() {
    let dir = tempfile::tempdir().unwrap();
    let (url, got) = server(vec![Some(answer("hello"))]);
    let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    use crate::runtime::member::RequestState::{FirstEvent, Progress, Response};
    assert!(matches!(&r.events[..], [
            AgentEvent::RequestState(Response), AgentEvent::RequestState(FirstEvent), AgentEvent::ApiAttempt(ApiAttempt::Begin), AgentEvent::Delta(d),
            AgentEvent::RequestState(Progress), AgentEvent::Text(t), AgentEvent::RequestState(Progress), AgentEvent::Context(105, None),
            AgentEvent::ApiAttempt(ApiAttempt::Commit), AgentEvent::TurnEnd { is_error: false, .. }
        ] if d == "hello" && t == "hello"));
    let req = &got.lock().unwrap()[0];
    assert_eq!((req["model"].as_str(), req["store"].as_bool(), req["stream"].as_bool()), (Some("gpt-test"), Some(false), Some(true)));
    assert_eq!((req["reasoning"]["effort"].as_str(), req["prompt_cache_key"].as_str()), (Some("low"), Some("s1")));
    assert_eq!(req["input"][0]["content"][0]["text"], "hi");
    // the function tools in one namespace, as the official route asks
    let tools = req["tools"].as_array().unwrap();
    assert_eq!((tools.len(), &tools[0]["type"], &tools[0]["name"]), (1, &Value::from("namespace"), &Value::from("functions")));
    let names: Vec<_> = tools[0]["tools"].as_array().unwrap().iter().map(|t| (t["type"].as_str().unwrap(), t["name"].as_str().unwrap())).collect();
    assert_eq!(names, [("function", "shell"), ("function", "apply_patch"), ("function", "stop_job"), ("function", "view_image")]);
    assert_eq!(r.items.len(), 2, "the user's message and the answer");
    attempts_close(&r.events);
}

/// Each attempt's Begin gets one Commit or one Discard before the next
/// Begin and before the turn ends: the screen never keeps a half.
fn attempts_close(events: &[AgentEvent]) {
    let mut open = false;
    for e in events {
        match e {
            AgentEvent::ApiAttempt(ApiAttempt::Begin) => {
                assert!(!open, "a Begin before the last one closed");
                open = true;
            }
            AgentEvent::ApiAttempt(_) => {
                assert!(open, "a Commit or a Discard with no Begin");
                open = false;
            }
            _ => {}
        }
    }
    assert!(!open, "a Begin with neither a Commit nor a Discard");
}

/// The store refuses the round a 200 answered: the answer is taken back
/// from the screen, none of its calls runs, the turn ends with no retry
/// that would pay for it again, and the paid request's row is kept.
#[test]
fn an_answer_the_store_refuses_is_taken_back_and_runs_no_call() {
    let dir = tempfile::tempdir().unwrap();
    let args = serde_json::json!({"command": ["true"]});
    let call = item(&serde_json::json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": args.to_string()}));
    for api in [false, true] {
        let ledger = std::sync::Arc::new(super::super::pricing::Ledger::default());
        let store = db().with_api_spend(Some(&ledger));
        // the session's prompt, whose route the first API request sets
        store.prompt_set("s1", "Work.", None).unwrap();
        // the same item kept in another session first: a unique index
        // refuses it for s1
        store.items_add("other", std::slice::from_ref(&call)).unwrap();
        store.exec("CREATE UNIQUE INDEX one_item ON openai_items (item)").unwrap();
        let (url, got) = server(vec![Some(calls("c1", "shell", args.clone()))]);
        let mut login: Box<dyn Login> = if api {
            Box::new(super::super::api_key::ApiKey::parse("test-only-key".into()).unwrap())
        } else {
            Box::new(super::super::auth::Token("test-only-plan-token".into()))
        };
        let (stop, live) = (AtomicBool::new(false), Live::default());
        let r = turn_with_login("s1", Vec::new(), true, &url, dir.path(), &store, "auto", &stop, &live, &mut *login, |_| {});
        let (is_error, error) = end(&r.events);
        assert!(is_error && error.starts_with("collab cannot keep the conversation: "), "{error}");
        assert!(matches!(r.events.last(), Some(AgentEvent::TurnEnd { retry: TurnRetry::Never, .. })));
        assert!(!r.events.iter().any(|e| matches!(e, AgentEvent::ApiAttempt(ApiAttempt::Commit))));
        assert!(r.events.iter().any(|e| matches!(e, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)))));
        attempts_close(&r.events);
        assert!(r.ran.is_empty(), "{:?}", r.ran);
        assert!(!r.events.iter().any(|e| matches!(e, AgentEvent::ToolUse { .. })));
        // memory holds what the store holds: the person's message
        assert_eq!(texts(&r.items), kept(&store));
        assert_eq!(r.items.len(), 1);
        assert_eq!(got.lock().unwrap().len(), 1);
        // the request was paid for: its row is kept
        let rows = requests(&store);
        assert!(
            matches!(&rows[..], [row] if row.starts_with("ann | s1 | 0 | turn | gpt-test | low | 50 |") && row.ends_with("| 200 | NULL | 1")),
            "api {api}: {rows:?}"
        );
        assert_eq!(ledger.member("ann").api.requests, u64::from(api));
    }
}

/// A reasoning item whose bytes a parse and serialize would change: a
/// space after a comma, an escaped letter and an escaped slash.
const THOUGHT_ITEM: &str = r#"{"type":"reasoning", "id":"rs_1","summary":[{"type":"summary_text","text":"**Measuring**\n\nOne é."},{"type":"summary_text","text":"**Running**"}],"encrypted_content":"EN\/C+="}"#;

/// A stream of a thought in two summary parts, as the service sends it
/// (codex-api/src/sse/responses.rs), its item THOUGHT_ITEM as it is,
/// then `rest`.
fn thought_stream(rest: &str) -> String {
    let part = |n: u64| serde_json::json!({"type": "response.reasoning_summary_part.added", "item_id": "rs_1", "output_index": 0, "summary_index": n, "part": {"type": "summary_text", "text": ""}});
    let delta = |n: u64, d: &str| serde_json::json!({"type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "output_index": 0, "summary_index": n, "delta": d});
    let events = [part(0), delta(0, "**Measuring**"), delta(0, "\n\nOne é."), part(1), delta(1, "**Running**")];
    format!("{}data: {{\"type\":\"response.output_item.done\",\"item\":{THOUGHT_ITEM}}}\n\n{rest}", sse(&events))
}

/// Two parts of a summary: a paragraph each in the thought shown; the
/// reasoning item kept and sent back byte for byte.
#[test]
fn a_thought_s_summary_parts_are_paragraphs_and_its_item_is_kept_as_sent() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let (url, seen) = server_on(vec![Some(thought_stream(&calls("c1", "good", Value::Null))), Some(answer("ok"))], true);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let pieces: Vec<_> = r
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Preview(Preview::ThoughtDelta(t)) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(pieces, ["**Measuring**", "\n\nOne é.", "\n\n", "**Running**"]);
    let thoughts: Vec<&str> = r.events.iter().filter_map(|e| if let AgentEvent::Thinking(t) = e { Some(t.as_str()) } else { None }).collect();
    assert_eq!(thoughts, ["**Measuring**\n\nOne é.\n\n**Running**"]);
    // kept as it came, and sent so in the next request
    assert_eq!(r.items.iter().filter(|i| i.get() == THOUGHT_ITEM).count(), 1);
    let mut saved = Vec::new();
    store.items_of("s1", &mut saved).unwrap();
    assert_eq!(saved.iter().filter(|i| i.get() == THOUGHT_ITEM).count(), 1);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen[1]["_raw"].as_str().unwrap().contains(THOUGHT_ITEM), "{}", seen[1]["_raw"]);
}

/// A thought's stream through a turn, its parse and the thought shown:
/// `N=2000 cargo test --release --lib thought_stream_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn thought_stream_cost() {
    let n: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(1000);
    let dir = tempfile::tempdir().unwrap();
    let (store, stop) = (db(), AtomicBool::new(false));
    let (url, _) = server(vec![Some(thought_stream(&answer("ok"))); n as usize + 1]);
    let one = || assert!(!end(&turn(&url, dir.path(), &store, "auto", &stop, |_| {}).events).0);
    one();
    let (a, b, start) = (crate::ALLOCS.load(Ordering::Relaxed), crate::ALLOC_BYTES.load(Ordering::Relaxed), Instant::now());
    for _ in 0..n {
        one();
    }
    if n > 0 {
        println!(
            "thought stream: {} allocations, {} B, {:?}",
            (crate::ALLOCS.load(Ordering::Relaxed) - a) / u64::from(n),
            (crate::ALLOC_BYTES.load(Ordering::Relaxed) - b) / u64::from(n),
            start.elapsed() / n
        );
    }
}

/// The group's data with ann's worktree in it.
fn worktree() -> (tempfile::TempDir, std::path::PathBuf) {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("worktrees/ann");
    std::fs::create_dir_all(&dir).unwrap();
    (data, dir)
}

/// view_image's output is the image, as codex gives it; the
/// screens see its name, path, type and size only. A resume sends the item
/// as kept and does not read the file again.
#[test]
fn an_image_goes_as_its_output_and_a_resume_sends_it_as_kept() {
    let (_data, dir) = worktree();
    std::fs::write(dir.join("s.png"), b"\x89PNG\r\n\x1a\none").unwrap();
    let store = db();
    let (url, got) = server(vec![Some(calls("c1", "view_image", serde_json::json!({"path": "s.png"}))), Some(answer("I see it"))]);
    let r = turn(&url, &dir, &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    assert!(r.events.iter().any(
        |e| matches!(e, AgentEvent::ToolUse { id, name, input } if id == "c1" && name == "view_image" && *input == serde_json::json!({"file_path": "s.png"}))
    ));
    assert!(r.events.iter().any(|e| matches!(e, AgentEvent::ToolResult { id, is_error: false, text } if id == "c1" && text == "s.png: PNG, 11 bytes")));
    let told = |e: &AgentEvent| match e {
        AgentEvent::ToolUse { input, .. } => input.to_string(),
        AgentEvent::ToolResult { text, .. } | AgentEvent::Text(text) | AgentEvent::Delta(text) => text.clone(),
        _ => String::new(),
    };
    assert!(r.events.iter().all(|e| !told(e).contains("base64")), "a screen got the image's bytes");
    let image = serde_json::json!([{"type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgpvbmU=", "detail": "high"}]);
    let out = |req: &Value| req["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output").cloned().unwrap();
    let sent = out(&got.lock().unwrap()[1]);
    assert_eq!(sent, serde_json::json!({"type": "function_call_output", "call_id": "c1", "output": image}));
    assert!(store.call_of("s1", "c1").unwrap().is_none(), "it changes nothing: no calls row");
    // its record counts the text the model got: none
    let mut recorded = String::new();
    store.query("SELECT class, bytes, failed FROM openai_tool_calls", 1 << 10, &mut recorded).unwrap();
    assert!(recorded.contains("read | 0 | false"), "{recorded}");
    // the file changes; a resume sends the item kept, byte for byte
    std::fs::write(dir.join("s.png"), b"\x89PNG\r\n\x1a\ntwo").unwrap();
    let mut items = Vec::new();
    store.items_of("s1", &mut items).unwrap();
    let kept = items.iter().find(|i| i.get().contains("input_image")).unwrap().get().to_owned();
    let (url, got) = server(vec![Some(answer("ok"))]);
    let r = turn_on(items, true, &url, &dir, &store, "auto", &AtomicBool::new(false), &Live::default(), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    assert!(r.items.iter().any(|i| i.get() == kept));
    assert_eq!(out(&got.lock().unwrap()[0]), sent);
}

/// An image in the worktree that a group Read rule refuses is refused
/// to view_image too, with Read's reason: by the path given and by a
/// link's real path. An image no rule names opens as before.
#[test]
fn a_worktree_image_a_read_rule_refuses_is_not_viewed() {
    let (data, dir) = worktree();
    std::fs::write(dir.join("secret.png"), b"\x89PNG\r\n\x1a\none").unwrap();
    std::fs::write(dir.join("open.png"), b"\x89PNG\r\n\x1a\none").unwrap();
    std::fs::write(data.path().join(crate::rules::FILE), "Read | secret.png | Do not read this screenshot").unwrap();
    let why = |path: &str| crate::rules::refusal(data.path(), Some("ann"), "Read", &serde_json::json!({ "file_path": path }), &dir, true, false);
    let read = why("secret.png").expect("the rule refuses Read");
    let paths = vec!["secret.png".to_owned(), dir.join("secret.png").display().to_string()];
    #[cfg(unix)]
    let paths = {
        std::os::unix::fs::symlink(dir.join("secret.png"), dir.join("alias.png")).unwrap();
        assert!(why("alias.png").is_none(), "the link's own name is no rule's");
        [paths, vec!["alias.png".to_owned()]].concat()
    };
    for path in paths {
        let (url, got) = server(vec![Some(calls("c1", "view_image", serde_json::json!({ "path": path }))), Some(answer("ok"))]);
        let r = turn(&url, &dir, &db(), "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (false, ""));
        let out = got.lock().unwrap()[1]["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output").cloned().unwrap();
        assert_eq!(out["output"], format!("view_image refused: collab's rule: {read}"), "{path}");
    }
    let (url, got) = server(vec![Some(calls("c1", "view_image", serde_json::json!({"path": "open.png"}))), Some(answer("ok"))]);
    turn(&url, &dir, &db(), "auto", &AtomicBool::new(false), |_| {});
    let out = got.lock().unwrap()[1]["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output").cloned().unwrap();
    assert_eq!(out["output"][0]["image_url"], "data:image/png;base64,iVBORw0KGgpvbmU=");
}

/// An image outside the worktrees and shots, as a Tern
/// attachment, opens in auto with no card; in the default mode the
/// card asks with its real path, and a refusal reads nothing.
#[test]
fn an_attachment_opens_as_the_mode_says() {
    let (_data, dir) = worktree();
    let attachments = tempfile::tempdir().unwrap();
    let file = attachments.path().join("Screenshot 1.png");
    std::fs::write(&file, b"\x89PNG\r\n\x1a\none").unwrap();
    let real = file.canonicalize().unwrap();
    let view = || Some(calls("c1", "view_image", serde_json::json!({"path": file})));
    for mode in ["auto", "default"] {
        let (url, got) = server(vec![view(), Some(answer("ok"))]);
        let r = turn(&url, &dir, &db(), mode, &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (false, ""));
        let asks: Vec<_> =
            r.events.iter().filter_map(|e| if let AgentEvent::Ask { tool, input, .. } = e { Some((tool.as_str(), input)) } else { None }).collect();
        let out = &got.lock().unwrap()[1]["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output").cloned().unwrap()["output"];
        if mode == "auto" {
            assert!(asks.is_empty(), "{asks:?}");
            assert_eq!(out[0]["image_url"], "data:image/png;base64,iVBORw0KGgpvbmU=");
        } else {
            assert_eq!(asks, [("view_image", &serde_json::json!({"file_path": real}))]);
            assert_eq!(out, "view_image refused: not now");
        }
    }
}

/// An image the service refuses (HTTP 400) does not
/// refuse each request after it: its output says why in its place,
/// kept, and the request goes once more; a view_image after it in that
/// run is refused with the reason, and reads nothing.
#[test]
fn a_refused_image_is_replaced_by_why_and_the_request_goes_once_more() {
    let (_data, dir) = worktree();
    std::fs::write(dir.join("s.png"), b"\x89PNG\r\n\x1a\none").unwrap();
    let store = db();
    let body = r#"{"error":{"code":"subscription_sharing_unsupported_capability","message":"no images"}}"#;
    let refused = format!("HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let view = |id: &str| Some(calls(id, "view_image", serde_json::json!({"path": "s.png"})));
    let (url, got) = server(vec![view("c1"), Some(refused), view("c2"), Some(answer("no image"))]);
    let r = turn(&url, &dir, &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 4);
    let output = |req: &Value, id: &str| {
        req["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output" && i["call_id"] == id).unwrap()["output"].clone()
    };
    assert!(output(&got[1], "c1").is_array(), "the first try sends the image");
    let why = output(&got[2], "c1");
    assert_eq!(why, "view_image refused: OpenAI rejected this image. Read a different image.");
    let again = output(&got[3], "c2");
    assert!(again.as_str().unwrap().starts_with("view_image refused: the model's service refused an image in this session (HTTP 400: "), "{again}");
    assert!(got[2..].iter().all(|r| !r.to_string().contains("input_image")));
    assert!(kept(&store).iter().any(|i| i.contains("input_image")), "the store keeps the image");
}

/// A 400 for another cause changes no image: one the
/// service took stays and goes with no resend; a new one goes once
/// without it, and when that is refused too, stays as it was.
#[test]
fn a_400_for_another_cause_keeps_the_images() {
    let (_data, dir) = worktree();
    std::fs::write(dir.join("s.png"), b"\x89PNG\r\n\x1a\none").unwrap();
    let body = r#"{"error":{"code":"subscription_sharing_unsupported_capability","param":"tools[2]"}}"#;
    let refused = format!("HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let view = Some(calls("c1", "view_image", serde_json::json!({"path": "s.png"})));
    // taken: the model's next call follows it
    let store = db();
    let (url, got) = server(vec![view.clone(), Some(calls("c2", "nothing", serde_json::json!({}))), Some(refused.clone())]);
    let r = turn(&url, &dir, &store, "auto", &AtomicBool::new(false), |_| {});
    let unsupported = "This request uses a feature that ChatGPT plan requests in Collab do not support.";
    assert!(end(&r.events).1.starts_with(unsupported), "{:?}", end(&r.events));
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 3, "no resend");
    let (first, last) = (got[1]["input"].as_array().unwrap(), got[2]["input"].as_array().unwrap());
    assert_eq!(first[..], last[..first.len()], "the history goes as it was");
    assert!(kept(&store).iter().any(|i| i.contains("input_image")));
    // new: a refusal that names another part sends nothing again
    for param in ["tools[2]", "input[0].encrypted_content"] {
        let body = format!(r#"{{"error":{{"code":"subscription_sharing_unsupported_capability","param":"{param}"}}}}"#);
        let refused =
            format!("HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        let store = db();
        let (url, got) = server(vec![view.clone(), Some(refused)]);
        let r = turn(&url, &dir, &store, "auto", &AtomicBool::new(false), |_| {});
        assert!(end(&r.events).1.starts_with(unsupported), "{:?}", end(&r.events));
        assert_eq!(got.lock().unwrap().len(), 2, "{param}: no resend");
        assert!(kept(&store).iter().any(|i| i.contains("input_image")), "{param}");
    }
    // new, refused for an image and without it as well: one resend
    let body = r#"{"error":{"code":"invalid_request","message":"The image data you provided does not represent a valid image."}}"#;
    let refused = format!("HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let store = db();
    let (url, got) = server(vec![view, Some(refused.clone()), Some(refused)]);
    let r = turn(&url, &dir, &store, "auto", &AtomicBool::new(false), |_| {});
    assert!(end(&r.events).0);
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 3, "one resend");
    assert!(got[1].to_string().contains("input_image") && !got[2].to_string().contains("input_image"));
    assert!(kept(&store).iter().any(|i| i.contains("input_image")), "the store keeps the image");
    assert!(texts(&r.items).iter().any(|i| i.contains("input_image")), "the conversation keeps the image");
}

/// One turn of member "ann" in `session` with the context `context`, on
/// the items and prefix the store keeps for it, else with the web
/// search: its events, then its instructions and tools after it. A
/// prefix made again says "Now." in place of "Work.".
fn web_turn(url: &str, store: &Session, session: &str, context: u64) -> (Vec<AgentEvent>, String, String) {
    let mut items = Vec::new();
    store.items_of(session, &mut items).unwrap();
    let (dir, (_tx, rx)) = (tempfile::tempdir().unwrap(), channel::<Answered>());
    let (mut instructions, mut tools) = match store.prompt_of(session).unwrap() {
        Some((i, t)) => (i, RawValue::from_string(t.unwrap()).unwrap()),
        None => (format!("Work.{WEB}"), specs(&[], true, true)),
    };
    let mut m = Member {
        url,
        login: &mut super::super::auth::Token("t".into()),
        name: "ann",
        session: session.into(),
        history_route: Route::Plan,
        dir: dir.path(),
        data: dir.path(),
        store,
        tools: &mut NoTools(Vec::new()),
        instructions: &mut instructions,
        specs: &mut tools,
        fresh: &|web, mcp| (if web { format!("Now.{WEB}") } else { "Now.".to_owned() }, specs(mcp, true, web)),
        web_ok: &mut false,
        no_images: &mut None,
        rejected_images: &mut RejectedImages::default(),
        efforts: &mut Efforts::default(),
        mcp: None,
        answers: &rx,
        stop: &AtomicBool::new(false),
        live: &Live::default(),
        context,
        estimate: 0,
        auto: true,
        turn: 1,
        seq: 0,
        unrecorded: (0, String::new()),
        refusal: None,
        retry: TurnRetry::Never,
        status: None,
    };
    let mut events = Vec::new();
    m.turn("find it", &Settings { model: "gpt-test", effort: None, mode: "auto", window: None, speed: None }, &mut items, &mut |e| events.push(e));
    (events, instructions, tools.get().to_owned())
}

/// The service's web search is a line on the screen, its
/// items go back as they came, and the sign-in's state turns ok, so
/// every new session gets it.
#[test]
fn a_web_search_is_a_line_on_the_screen_and_goes_back_as_it_came() {
    let store = db();
    assert!(web_offer(&store, Some(""), "s1"), "the first session tries it");
    assert!(!web_offer(&store, Some(""), "s2"), "alone");
    assert!(!web_offer(&store, None, "s3"), "signed out: none");
    let search = serde_json::json!({"id": "ws_1", "type": "web_search_call", "status": "completed", "action": {"type": "search", "query": "stoolap 0.5.2"}});
    let open =
        serde_json::json!({"id": "ws_2", "type": "web_search_call", "status": "completed", "action": {"type": "open_page", "url": "https://stoolap.io/"}});
    let find = serde_json::json!({"id": "ws_3", "type": "web_search_call", "status": "completed", "action": {"type": "find_in_page", "url": "https://stoolap.io/", "pattern": "index"}});
    let other = serde_json::json!({"id": "ws_4", "type": "web_search_call", "status": "completed", "action": {"type": "new_kind"}, "encrypted_content": "ENC"});
    let said = serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "found"}]});
    let items: Vec<Value> =
        [&search, &open, &find, &other, &said].iter().map(|i| serde_json::json!({"type": "response.output_item.done", "item": i})).collect();
    let mut stream = vec![serde_json::json!({"type":"response.web_search_call.in_progress","item_id":"ws_1","output_index":0,"sequence_number":2})];
    stream.extend(items);
    stream.push(done(100));
    let (url, got) = server(vec![Some(sse(&stream)), Some(answer("ok"))]);
    let (events, ..) = web_turn(&url, &store, "s1", 0);
    assert_eq!(end(&events), (false, ""));
    let timed = events.iter().filter(|e| matches!(e, AgentEvent::RemoteTool { timing: Some(_), .. })).count();
    assert_eq!(timed, 1, "only the search with a start event has a duration");
    let shown: Vec<(&str, Value)> =
        events.iter().filter_map(|e| if let AgentEvent::RemoteTool { name, input, .. } = e { Some((&**name, input.clone())) } else { None }).collect();
    assert_eq!(
        shown,
        [
            ("WebSearch", serde_json::json!({"query": "stoolap 0.5.2"})),
            ("WebFetch", serde_json::json!({"url": "https://stoolap.io/"})),
            ("WebFetch", serde_json::json!({"url": "https://stoolap.io/", "prompt": "index"})),
            ("WebSearch", serde_json::json!({})),
        ]
    );
    assert!(events.iter().all(|e| !matches!(e, AgentEvent::Text(t) | AgentEvent::Delta(t) if t.contains("web_search_call"))), "no raw JSON");
    // kept as the service gave them, and sent back so
    let kept = kept(&store);
    for i in [&search, &open, &find, &other] {
        assert!(kept.contains(&i.to_string()), "{i}");
    }
    assert_eq!(got.lock().unwrap()[0]["tools"][1], serde_json::json!({"type": "web_search", "external_web_access": true}));
    // taken: every new session of the sign-in gets it, a new one tries alone
    assert!(web_offer(&store, Some(""), "s2"));
    assert!(web_offer(&store, Some("2026-12-09T10:00:00Z"), "s4"));
    assert!(!web_offer(&store, Some("2026-12-09T10:00:00Z"), "s5"));
    let (url, got) = server(vec![Some(answer("again"))]);
    web_turn(&url, &store, "s1", 0);
    let input = got.lock().unwrap()[0]["input"].clone();
    for i in [&search, &open, &find, &other] {
        assert!(input.as_array().unwrap().contains(i), "{i}");
    }
}

#[test]
fn split_citation_markers_do_not_show_or_change_replayed_items() {
    let parts = ["Sources. ", "\u{e200}ci", "te\u{e202}turn250998search0", "\u{e202}turn250998search7\u{e201}", " Next."];
    let text = parts.concat();
    let message = serde_json::json!({"type":"message", "role":"assistant", "content":[{"type":"output_text", "text":text}]});
    let deltas: Vec<_> = parts.iter().map(|d| serde_json::json!({"type":"response.output_text.delta", "delta":d})).collect();
    let interrupted = sse(&deltas[..3]);
    let complete = sse(&[deltas, vec![serde_json::json!({"type":"response.output_item.done", "item":message}), done(100)]].concat());
    for (wire, cut) in [(complete, false), (interrupted, true)] {
        let store = db();
        let (url, _) = server(vec![Some(wire)]);
        let (events, ..) = web_turn(&url, &store, "s1", 0);
        assert_eq!(end(&events).0, cut);
        assert!(events.iter().all(|e| !matches!(e, AgentEvent::Delta(t) if t.contains(['\u{e200}', '\u{e201}', '\u{e202}']) || t.contains("turn250998"))));
        if !cut {
            let stream: String = events.iter().filter_map(|e| if let AgentEvent::Delta(t) = e { Some(t.as_str()) } else { None }).collect();
            assert_eq!(stream, "Sources. Next.");
            assert!(events.iter().any(|e| matches!(e, AgentEvent::Text(t) if t == "Sources. Next.")));
            assert!(kept(&store).contains(&message.to_string()), "the stored item retains the raw marker");
        }
    }
}

/// A refused web search ends the turn with why and sends
/// nothing again; the session goes on without it, and no new session of
/// the sign-in gets it until a new sign-in.
#[test]
fn a_refused_web_search_leaves_the_session_and_every_new_one() {
    let store = db();
    assert!(web_offer(&store, Some(""), "s1"));
    let body = r#"{"error":{"code":"subscription_sharing_unsupported_capability","param":"tools[1]"}}"#;
    let refused = format!("HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let (url, got) = server(vec![Some(refused), Some(answer("ok"))]);
    let (events, instructions, tools) = web_turn(&url, &store, "s1", 0);
    let (is_error, why) = end(&events);
    assert!(is_error && why.starts_with("web_search refused: HTTP 400: the ChatGPT plan does not support tools[1]"), "{why}");
    assert!(why.ends_with("This session goes on without it."), "{why}");
    assert_eq!(got.lock().unwrap().len(), 1, "no resend");
    assert_eq!((instructions.as_str(), tools.as_str()), ("Work.", specs(&[], true, false).get()));
    assert_eq!(store.prompt_of("s1").unwrap(), Some(("Work.".to_owned(), Some(specs(&[], true, false).get().to_owned()))));
    for s in ["s1", "s2"] {
        assert!(!web_offer(&store, Some(""), s), "{s}");
    }
    assert!(web_offer(&store, Some("2026-12-09T10:00:00Z"), "s3"), "a new sign-in tries again");
    // another tool's refusal is not the web search's
    assert!(!responses::for_web("the ChatGPT plan does not support tools[12]: collab does not send this request again"));
    assert!(!responses::for_web("the ChatGPT plan does not support input[0].encrypted_content: collab does not send this request again"));
    assert!(responses::for_web("Tool 'web_search' is not supported with this model."));
}

/// A web search the stream did not finish is not kept.
#[test]
fn a_web_search_the_stream_cut_is_not_kept() {
    let store = db();
    web_offer(&store, Some(""), "s1");
    let call = serde_json::json!({"id": "ws_1", "type": "web_search_call", "status": "in_progress", "action": {"type": "search", "query": "q"}});
    let cut = sse(&[serde_json::json!({"type": "response.output_item.added", "item": call})]);
    let (url, _got) = server(vec![Some(cut), Some(answer("ok"))]);
    let (events, ..) = web_turn(&url, &store, "s1", 0);
    assert!(end(&events).0);
    assert!(kept(&store).iter().all(|i| !i.contains("web_search_call")), "{:?}", kept(&store));
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::ToolUse { .. })));
}

/// A compaction refused for the web search is not sent
/// again, and the next turn goes on without it.
#[test]
fn a_compaction_refused_for_the_web_search_ends_and_the_next_turn_goes_without_it() {
    let store = db();
    assert!(web_offer(&store, Some(""), "s1"));
    store.prompt_set("s1", &format!("Work.{WEB}"), Some(specs(&[], true, true).get())).unwrap();
    let body = r#"{"error":{"code":"subscription_sharing_unsupported_capability","param":"tools[1]"}}"#;
    let refused = format!("HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let (url, got) = server(vec![Some(refused), Some(answer("ok"))]);
    let (events, ..) = web_turn(&url, &store, "s1", COMPACT_AT);
    let (is_error, why) = end(&events);
    assert!(is_error && why.starts_with("the compaction: web_search refused: HTTP 400: the ChatGPT plan does not support tools[1]"), "{why}");
    assert!(why.ends_with("This session goes on without it."), "{why}");
    assert_eq!(got.lock().unwrap().len(), 1, "no resend");
    assert_eq!(store.prompt_of("s1").unwrap(), Some(("Work.".to_owned(), Some(specs(&[], true, false).get().to_owned()))));
    assert!(!web_offer(&store, Some(""), "s2"));
    let (url, got) = server(vec![Some(answer("ok"))]);
    let (events, ..) = web_turn(&url, &store, "s1", 0);
    assert_eq!(end(&events), (false, ""));
    let req = &got.lock().unwrap()[0];
    assert_eq!((req["_instructions"].as_str(), req["tools"].as_array().unwrap().len()), (Some("Work."), 1));
}

/// A member that stays open sees a refusal another
/// session got after its own success; a /compact of a copy of the
/// session that tries it goes without it too.
#[test]
fn an_open_member_and_a_compact_see_the_kept_web_search_state() {
    let store = db();
    let web = (format!("Work.{WEB}"), specs(&[], true, true));
    assert!(web_offer(&store, Some(""), "s1"));
    store.prompt_set("s2", &web.0, Some(web.1.get())).unwrap();
    let (url, got) = server(vec![Some(summed(&[], "sum")), Some(answer("ok")), Some(answer("ok")), Some(answer("ok"))]);
    let (dir, (_tx, rx)) = (tempfile::tempdir().unwrap(), channel::<Answered>());
    let (mut instructions, mut tools, mut ok) = (web.0.clone(), web.1.clone(), false);
    let mut login = super::super::auth::Token("t".into());
    let mut m = Member {
        url: &url,
        login: &mut login,
        name: "ann",
        // s2, a copy of s1 while s1 tries it: its /compact goes first
        session: "s2".into(),
        history_route: Route::Plan,
        dir: dir.path(),
        data: dir.path(),
        store: &store,
        tools: &mut NoTools(Vec::new()),
        instructions: &mut instructions,
        specs: &mut tools,
        fresh: &|web, mcp| (if web { format!("Now.{WEB}") } else { "Now.".to_owned() }, specs(mcp, true, web)),
        web_ok: &mut ok,
        no_images: &mut None,
        rejected_images: &mut RejectedImages::default(),
        efforts: &mut Efforts::default(),
        mcp: None,
        answers: &rx,
        stop: &AtomicBool::new(false),
        live: &Live::default(),
        context: 0,
        estimate: 0,
        auto: true,
        turn: 1,
        seq: 0,
        unrecorded: (0, String::new()),
        refusal: None,
        retry: TurnRetry::Never,
        status: None,
    };
    let set = Settings { model: "gpt-test", effort: None, mode: "auto", window: None, speed: None };
    let mut items = Vec::new();
    m.compact(&set, &mut items, false, &mut |_| {}).unwrap();
    assert_eq!(store.prompt_of("s2").unwrap(), Some(("Now.".to_owned(), Some(specs(&[], true, false).get().to_owned()))));
    // s1, open: it takes it, then another session's refusal comes
    (m.session, *m.instructions, *m.specs) = ("s1".into(), web.0.clone(), web.1.clone());
    let mut items = Vec::new();
    m.turn("one", &set, &mut items, &mut |_| {});
    assert!(*m.web_ok, "taken");
    store.web_refused("", "HTTP 400: no").unwrap();
    m.turn("two", &set, &mut items, &mut |_| {});
    m.turn("three", &set, &mut items, &mut |_| {});
    let got = got.lock().unwrap();
    let sent: Vec<usize> = got.iter().map(|r| r["tools"].as_array().unwrap().len()).collect();
    assert_eq!(sent, [1, 2, 1, 1]);
    // the input's first item changes with the instructions once, then
    // stays the same
    let told: Vec<&str> = got[1..].iter().map(|r| r["_instructions"].as_str().unwrap()).collect();
    assert_eq!(told, [web.0.as_str(), "Work.", "Work."]);
}

/// A kept prefix with the web search goes without it when
/// the sign-in may not send it now: a copy (/rewind) of the session
/// that tries it, or a session the refusal of another one came after.
#[test]
fn a_kept_web_search_the_sign_in_may_not_send_is_taken_out() {
    let store = db();
    let web = (format!("Work.{WEB}"), specs(&[], true, true));
    assert!(web_offer(&store, Some(""), "s1"));
    // s2: a copy of s1, as fork keeps it
    for s in ["s1", "s2"] {
        store.prompt_set(s, &web.0, Some(web.1.get())).unwrap();
    }
    let (url, got) = server(vec![Some(answer("ok")), Some(answer("ok"))]);
    let (_, instructions, tools) = web_turn(&url, &store, "s2", 0);
    assert_eq!((instructions.as_str(), tools.as_str()), ("Work.", specs(&[], true, false).get()));
    assert_eq!(store.prompt_of("s2").unwrap(), Some(("Work.".to_owned(), Some(tools))));
    assert_eq!(got.lock().unwrap()[0]["tools"].as_array().unwrap().len(), 1);
    // s1 tries it still, and its success gives it to each session
    let (_, instructions, _) = web_turn(&url, &store, "s1", 0);
    assert_eq!(instructions, web.0);
    assert_eq!(got.lock().unwrap()[1]["tools"][1]["type"], "web_search");
    // s3 had it; another session's refusal comes after: s3 opened again goes without it
    store.prompt_set("s3", &web.0, Some(web.1.get())).unwrap();
    store.web_refused("", "HTTP 400: no").unwrap();
    let (url, got) = server(vec![Some(answer("ok"))]);
    let (_, instructions, _) = web_turn(&url, &store, "s3", 0);
    assert_eq!(instructions, "Work.");
    assert_eq!(got.lock().unwrap()[0]["tools"].as_array().unwrap().len(), 1);
}

/// A compaction's request refused for a new image goes
/// once more without it; the summary keeps no output.
#[test]
fn a_compaction_refused_for_an_image_goes_once_more_without_it() {
    let (_data, dir) = worktree();
    std::fs::write(dir.join("s.png"), b"\x89PNG\r\n\x1a\none").unwrap();
    let store = db();
    let body = r#"{"error":{"code":"subscription_sharing_unsupported_capability","message":"no images"}}"#;
    let refused = format!("HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
    let view = Some(calls("c1", "view_image", serde_json::json!({"path": "s.png"})));
    let (url, got) = server(vec![view, Some(full), Some(refused), Some(summed(&[], "sum")), Some(answer("ok"))]);
    let r = turn(&url, &dir, &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 5);
    assert!(got[2].to_string().contains("input_image"), "the compaction sends the image");
    assert!(!got[3].to_string().contains("input_image"), "and once more without it");
    assert!(kept(&store).iter().all(|i| !i.contains("input_image")));
}

#[test]
fn a_command_runs_is_kept_and_its_output_goes_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let (url, got) = server(vec![Some(calls("c1", "shell", serde_json::json!({"command": "echo hi"}))), Some(answer("done"))]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    // shown as Claude Code's Bash, sent back to the model as its shell
    assert!(
        r.events.iter().any(
            |e| matches!(e, AgentEvent::ToolUse { id, name, input } if id == "c1" && name == "Bash" && *input == serde_json::json!({"command": "echo hi"}))
        )
    );
    assert!(r.events.iter().any(|e| matches!(e, AgentEvent::ToolResult { id, is_error: false, text } if id == "c1" && text == "exit code: 0\nhi\n")));
    assert!(matches!(store.call_of("s1", "c1").unwrap(), Some(store::Call::Done { text, is_error: false }) if text == "exit code: 0\nhi\n"));
    let reqs = got.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(output(&reqs[1], "c1"), "exit code: 0\nhi\n");
    assert!(reqs[1]["input"].as_array().unwrap().iter().any(|i| i["type"] == "function_call" && i["call_id"] == "c1" && i["name"] == "shell"));
    // message, call, its output, answer: all kept, in order
    assert_eq!(r.items.len(), 4);
    assert_eq!(kept(&store), texts(&r.items));
}

#[test]
fn grouped_reads_share_one_response_and_a_failed_read_does_not_skip_the_next() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("present.txt"), "A line\n").unwrap();
    let store = db();
    let first = call_item("missing", "shell", serde_json::json!({"command": "cat missing.txt"}));
    let next = call_item("present", "shell", serde_json::json!({"command": "cat present.txt"}));
    let (url, got) = server(vec![Some(sse(&[first.clone(), next.clone(), done(50)])), Some(answer("done"))]);
    let r = turn(&url, dir.path(), &store, "default", &AtomicBool::new(false), |event| {
        if let AgentEvent::ToolUse { id, .. } = event {
            let kept = kept(&store);
            for call in [&first, &next] {
                assert!(kept.contains(&call["item"].to_string()), "{id} ran before both calls were kept");
            }
        }
    });
    let reqs = got.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    for request in reqs.iter() {
        assert_eq!(request["parallel_tool_calls"], true);
        assert_eq!(request["prompt_cache_key"], "s1");
    }
    assert!(output(&reqs[1], "missing").contains("missing.txt"));
    assert_eq!(output(&reqs[1], "present"), "exit code: 0\nA line\n");
    let outputs: Vec<_> =
        reqs[1]["input"].as_array().unwrap().iter().filter(|i| i["type"] == "function_call_output").filter_map(|i| i["call_id"].as_str()).collect();
    assert_eq!(outputs, ["missing", "present"]);
    assert_eq!(kept(&store), texts(&r.items));
}

#[test]
fn a_grouped_write_and_read_run_in_order_or_the_failed_write_skips_the_read() {
    for mode in ["auto", "default"] {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let write = call_item("write", "shell", serde_json::json!({"command": "touch made.txt"}));
        let read = call_item("read", "shell", serde_json::json!({"command": "cat made.txt"}));
        let (url, got) = server(vec![Some(sse(&[write, read, done(50)])), Some(answer("done"))]);
        let run = turn(&url, dir.path(), &store, mode, &AtomicBool::new(false), |_| {});
        let reqs = got.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert_eq!(dir.path().join("made.txt").exists(), mode == "auto");
        if mode == "auto" {
            assert_eq!(output(&reqs[1], "write"), "exit code: 0\n");
            assert_eq!(output(&reqs[1], "read"), "exit code: 0\n");
        } else {
            assert!(output(&reqs[1], "write").contains("not now"));
            assert_eq!(output(&reqs[1], "read"), "shell not run: an earlier shell call failed.");
            assert!(!run.events.iter().any(|e| matches!(e, AgentEvent::ToolUse { id, .. } if id == "read")));
            assert!(store.call_of("s1", "read").unwrap().is_none());
        }
    }
}

#[test]
fn a_call_already_done_is_answered_from_calls_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    store.call_started("s1", "c1", "shell").unwrap();
    store.call_done("s1", "c1", "exit code: 0\nkept\n", false).unwrap();
    let (url, got) = server(vec![Some(calls("c1", "shell", serde_json::json!({"command": "touch ran"}))), Some(answer("ok"))]);
    turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(output(&got.lock().unwrap()[1], "c1"), "exit code: 0\nkept\n");
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn a_plan_approved_during_the_turn_lets_its_next_call_write() {
    // The approval came while the turn ran; its mode was the
    // turn's start's, so every later write was refused. The turn's mode
    // is plan too for a member started while its plan waited
    for start in ["auto", "plan"] {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let (url, got) = server(vec![
            Some(calls("c1", "shell", serde_json::json!({"command": "touch before"}))),
            Some(calls("c2", "shell", serde_json::json!({"command": "touch after"}))),
            Some(answer("Done.\n<proposed_plan>\n# old\n</proposed_plan>\n")),
        ]);
        let live = Live { planning: AtomicBool::new(true), ..Live::default() };
        let r = turn_on(Vec::new(), true, &url, dir.path(), &store, start, &AtomicBool::new(false), &live, |e| {
            // the person approves as the first call's answer comes
            // back, as OpenAi::set_mode sets it
            if matches!(e, AgentEvent::ToolResult { .. }) {
                *live.mode.lock().unwrap() = Some("auto".into());
                live.planning.store(false, Ordering::SeqCst);
            }
        });
        let got = got.lock().unwrap();
        assert!(output(&got[1], "c1").contains("you are planning"), "{start}: {}", output(&got[1], "c1"));
        assert!(!dir.path().join("before").exists());
        assert_eq!(output(&got[2], "c2"), "exit code: 0\n", "{start}");
        assert!(dir.path().join("after").exists());
        // out of plan mode, a plan block is no plan to post
        assert!(!r.events.iter().any(|e| matches!(e, AgentEvent::Ask { .. })), "{start}");
    }
}

#[test]
fn a_refused_call_never_runs() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    // plan mode refuses; the default mode asks, and the person refuses
    for (mode, why) in [("plan", "planning"), ("default", "not now")] {
        let (url, got) = server(vec![Some(calls("c1", "shell", serde_json::json!({"command": "touch ran"}))), Some(answer("ok"))]);
        let r = turn(&url, dir.path(), &store, mode, &AtomicBool::new(false), |_| {});
        let out = output(&got.lock().unwrap()[1], "c1");
        assert!(out.starts_with("shell refused: ") && out.contains(why), "{mode}: {out}");
        assert_eq!(r.events.iter().any(|e| matches!(e, AgentEvent::Ask { .. })), mode == "default");
        assert!(store.call_of("s1", "c1").unwrap().is_none(), "{mode}: a refused call was kept");
        assert!(!dir.path().join("ran").exists(), "{mode}: the command ran");
    }
}

/// A provider's call id that starts as a plan's Ask does (`PLAN_ASK`) is
/// the card's id while the call waits on it, and no more after: the
/// person's answer then reaches the call (thread::Handle::answer).
#[test]
fn native_start_safety_a_call_id_like_a_plan_s_waits_on_its_own_card() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let live = Live::default();
    let id = format!("{PLAN_ASK}call_1");
    let (url, got) = server(vec![Some(calls(&id, "shell", serde_json::json!({"command": "touch ran"}))), Some(answer("ok"))]);
    let mut waited = false;
    turn_on(Vec::new(), false, &url, dir.path(), &store, "default", &AtomicBool::new(false), &live, |e| {
        if let AgentEvent::Ask { request_id, .. } = e {
            waited = request_id == &id && live.waits_on(&id);
        }
    });
    assert!(waited, "the card's id was not set before it showed");
    assert!(!live.waits_on(&id), "the card's id outlived its wait");
    assert!(output(&got.lock().unwrap()[1], &id).contains("not now"));
}

/// Two calls of one reply that each ask: each card waits alone, its own
/// id only, and each answer goes to its own call.
#[test]
fn native_start_safety_two_cards_of_one_reply_wait_one_at_a_time() {
    let (_data, dir) = worktree();
    let attachments = tempfile::tempdir().unwrap();
    let store = db();
    let live = Live::default();
    let call = |id: &str, file: &str| {
        let path = attachments.path().join(file);
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nimage").unwrap();
        call_item(id, "view_image", serde_json::json!({"path": path}))
    };
    let (a, b) = (format!("{PLAN_ASK}a"), "b".to_owned());
    let reply = sse(&[call(&a, "one.png"), call(&b, "two.png"), done(50)]);
    let (url, got) = server(vec![Some(reply), Some(answer("ok"))]);
    let mut asked = Vec::new();
    turn_on(Vec::new(), false, &url, &dir, &store, "default", &AtomicBool::new(false), &live, |e| {
        if let AgentEvent::Ask { request_id, .. } = e {
            let other = if *request_id == a { &b } else { &a };
            assert!(live.waits_on(request_id) && !live.waits_on(other), "{request_id}");
            asked.push(request_id.clone());
        }
    });
    assert_eq!(asked, [a.clone(), b.clone()]);
    let got = got.lock().unwrap();
    assert!(output(&got[1], &a).contains("not now") && output(&got[1], &b).contains("not now"));
}

#[test]
fn a_plan_block_in_plan_mode_is_asked_and_the_turn_ends_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let plan = "Here it is.\n<proposed_plan>\n# Add x\n1. the lexer\n</proposed_plan>\n";
    let asks =
        |r: &Run| -> Vec<(String, String, Value)> {
            r.events
                .iter()
                .filter_map(|e| {
                    if let AgentEvent::Ask { request_id, tool, input, .. } = e { Some((request_id.clone(), tool.clone(), input.clone())) } else { None }
                })
                .collect()
        };
    // the Ask is the turn's last word before its end: nothing waits for it
    let (url, _) = server(vec![Some(answer(plan))]);
    let r = turn(&url, dir.path(), &db(), "plan", &AtomicBool::new(false), |_| {});
    assert!(matches!(&r.events[r.events.len() - 2..], [AgentEvent::Ask { .. }, AgentEvent::TurnEnd { is_error: false, .. }]));
    let [(id, tool, input)] = &asks(&r)[..] else { panic!("one ask") };
    assert!(id.starts_with(PLAN_ASK) && tool == "ExitPlanMode", "{id} {tool}");
    assert_eq!(input["plan"], "# Add x\n1. the lexer");
    // a draft and its fix in one message: one Ask, with the fix
    let (url, _) = server(vec![Some(answer(&format!("{plan}No, better:\n<proposed_plan>\n# Add y\n</proposed_plan>\n")))]);
    let r = turn(&url, dir.path(), &db(), "plan", &AtomicBool::new(false), |_| {});
    let [(_, _, input)] = &asks(&r)[..] else { panic!("one ask") };
    assert_eq!(input["plan"], "# Add y");
    // not in plan mode, or no block: no plan
    let (url, _) = server(vec![Some(answer(plan))]);
    assert!(asks(&turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {})).is_empty());
    let (url, _) = server(vec![Some(answer("ok, waiting"))]);
    assert!(asks(&turn(&url, dir.path(), &db(), "plan", &AtomicBool::new(false), |_| {})).is_empty());
    // a block kept from before a restart is not asked again: only this
    // turn's last message is read
    let before = vec![item(&serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": plan}]}))];
    let (url, _) = server(vec![Some(answer("still waiting"))]);
    assert!(asks(&turn_on(before, true, &url, dir.path(), &db(), "plan", &AtomicBool::new(false), &Live::default(), |_| {})).is_empty());
}

#[test]
fn a_plan_block_stands_between_its_tag_lines() {
    assert_eq!(proposed("a\n  <proposed_plan>\nplan\n</proposed_plan>  \nb"), Some("plan"));
    // one left open runs to the end, as codex-rs's parser closes it
    assert_eq!(proposed("<proposed_plan>\nplan\nmore"), Some("plan\nmore"));
    // a tag with text on its line is no tag; an empty block is no plan
    assert_eq!(proposed("see <proposed_plan>\nplan\n</proposed_plan>"), None);
    assert_eq!(proposed("<proposed_plan>\n\n</proposed_plan>"), None);
    // of two blocks, the last: a draft then its fix is the fix
    let two = "<proposed_plan>\ndraft\n</proposed_plan>\nBetter:\n<proposed_plan>\nfixed\n</proposed_plan>\n";
    assert_eq!(proposed(two), Some("fixed"));
    assert_eq!(proposed("<proposed_plan>\ndraft\n</proposed_plan>\n<proposed_plan>\nfixed"), Some("fixed"));
    // the stream shows what stands outside every block, by the same rule
    assert_eq!(unplanned("a\n  <proposed_plan>\nplan\n</proposed_plan>  \nb"), "a\nb");
    assert_eq!(unplanned("a\n<proposed_plan>\nplan\nmore"), "a\n");
    assert_eq!(unplanned("see <proposed_plan>\nplan\n</proposed_plan>"), "see <proposed_plan>\nplan\n</proposed_plan>");
    assert_eq!(unplanned(two), "Better:\n");
}

#[test]
fn a_plan_block_shows_on_its_card_only_and_is_kept_whole() {
    // as a member once saw it: the plan showed twice, the first time with its
    // tags. The deltas split a tag line, as the service may
    let dir = tempfile::tempdir().unwrap();
    let text = "Here it is.\n<proposed_plan>\n# Add x\n1. the lexer\n</proposed_plan>\nAsk me.";
    let parts = ["Here it", " is.\n<propo", "sed_plan>\n# Add", " x\n1. the lexer\n</proposed_", "plan>\nAsk me."];
    let mut events: Vec<Value> = parts.iter().map(|d| serde_json::json!({"type": "response.output_text.delta", "delta": d})).collect();
    events.push(serde_json::json!({"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]}}));
    events.push(done(100));
    let shown = |r: &Run, delta: bool| -> String {
        r.events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Delta(t) if delta => Some(t.as_str()),
                AgentEvent::Text(t) if !delta => Some(t.as_str()),
                _ => None,
            })
            .collect()
    };
    let store = db();
    let (url, _) = server(vec![Some(sse(&events))]);
    let r = turn(&url, dir.path(), &store, "plan", &AtomicBool::new(false), |_| {});
    assert_eq!(shown(&r, true), "Here it is.\n", "whole lines outside the block, the last one at its end");
    assert_eq!(shown(&r, false), "Here it is.\nAsk me.");
    assert!(r.events.iter().any(|e| matches!(e, AgentEvent::Ask { input, .. } if input["plan"] == "# Add x\n1. the lexer")));
    // the item kept and replayed is the service's, tags and all
    let mut items = Vec::new();
    store.items_of("s1", &mut items).unwrap();
    assert_eq!(text_of(items.last().unwrap(), "assistant", "output_text").as_deref(), Some(text));
    // a message that is only a plan shows nothing but its card
    let (url, _) = server(vec![Some(answer("<proposed_plan>\n# Add x\n</proposed_plan>\n"))]);
    let r = turn(&url, dir.path(), &db(), "plan", &AtomicBool::new(false), |_| {});
    assert_eq!((shown(&r, true), shown(&r, false)), (String::new(), String::new()));
    // out of plan mode, the text shows as it came
    let (url, _) = server(vec![Some(sse(&events))]);
    let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    assert_eq!((shown(&r, true), shown(&r, false)), (text.to_owned(), text.to_owned()));
}

#[test]
fn a_patch_is_applied_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let patch = "*** Begin Patch\n*** Add File: a.txt\n+one\n*** End Patch";
    let (url, got) = server(vec![Some(calls("p1", "apply_patch", serde_json::json!({"patch": patch}))), Some(answer("ok"))]);
    let run = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "one\n");
    assert!(output(&got.lock().unwrap()[1], "p1").contains("A a.txt"));
    assert!(matches!(store.call_of("s1", "p1").unwrap(), Some(store::Call::Done { is_error: false, .. })));
    assert!(!run.events.iter().any(|e| matches!(e, AgentEvent::PatchRecorded { .. })));
}

#[test]
fn refused_single_file_patch_records_no_file_changes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("blocked.txt")).unwrap();
    let patch = "*** Begin Patch\n*** Add File: blocked.txt\n+one\n*** End Patch";
    let args = serde_json::json!({"patch": patch});
    for mode in ["auto", "plan"] {
        let store = db();
        let (url, got) = server(vec![Some(calls("p1", "apply_patch", args.clone())), Some(answer("ok"))]);
        let run = turn(&url, dir.path(), &store, mode, &AtomicBool::new(false), |_| {});
        let pair = run.events.windows(2).find(|pair| matches!(&pair[1], AgentEvent::ToolResult { id, is_error: true, .. } if id == "p1")).unwrap();
        assert!(matches!(&pair[0], AgentEvent::PatchRecorded { id, patch } if id == "p1" && !patch.uncertain && patch.files.is_empty()));
        let AgentEvent::ToolResult { text, .. } = &pair[1] else { unreachable!() };
        assert!(text.starts_with("apply_patch refused:"), "{text}");
        assert_eq!(output(&got.lock().unwrap()[1], "p1"), *text);
        assert!(dir.path().join("blocked.txt").is_dir());
    }
}

#[test]
fn multi_file_patch_records_display_data_without_changing_model_items() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let patch = "*** Begin Patch\n*** Add File: a.txt\n+one\n*** Add File: b.txt\n+two\n+three\n*** End Patch";
    let args = serde_json::json!({"patch": patch});
    let (url, got) = server(vec![Some(calls("p1", "apply_patch", args.clone())), Some(answer("ok"))]);
    let run = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    let record = run
        .events
        .iter()
        .find_map(|e| match e {
            AgentEvent::PatchRecorded { id, patch } if id == "p1" && !patch.uncertain => Some(patch),
            _ => None,
        })
        .unwrap();
    assert_eq!(record.counts(), (3, 0));
    assert_eq!(record.files[1].hunks[0].lines, ["+two", "+three"]);
    let said = "Success. Updated the following files:\nA a.txt\nA b.txt";
    assert_eq!(output(&got.lock().unwrap()[1], "p1"), said);
    let mut items = Vec::new();
    store.items_of("s1", &mut items).unwrap();
    let kept: Vec<_> = items.iter().filter(|item| item.get().contains(r#""call_id":"p1""#)).collect();
    assert_eq!(kept.len(), 2);
    let exact: Vec<_> = kept.iter().map(|item| item.get().to_owned()).collect();
    assert_eq!(serde_json::from_str::<Value>(kept[0].get()).unwrap()["arguments"], args.to_string());
    assert_eq!(kept[1].get(), serde_json::json!({"type": "function_call_output", "call_id": "p1", "output": said}).to_string());
    let (url, got) = server_on(vec![Some(answer("still here"))], true);
    turn_on(items, true, &url, dir.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), |_| {});
    let got = got.lock().unwrap();
    let body = got[0]["_raw"].as_str().unwrap();
    assert!(exact.iter().all(|item| body.contains(item)), "{body}");
    assert_eq!(got[0]["prompt_cache_key"], "s1");
}

#[test]
fn a_multi_file_patch_with_an_interrupted_result_is_not_run_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let patch = "*** Begin Patch\n*** Add File: a.txt\n+one\n*** Add File: b.txt\n+two\n*** End Patch";
    // The process wrote both files, then stopped before it could keep the result.
    store.call_started("s1", "p1", "apply_patch").unwrap();
    std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "two\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "edited since then\n").unwrap();
    let (url, got) = server(vec![Some(calls("p1", "apply_patch", serde_json::json!({"patch": patch}))), Some(answer("ok"))]);
    let run = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(std::fs::read_to_string(dir.path().join("b.txt")).unwrap(), "edited since then\n");
    assert!(run.events.iter().any(|e| matches!(e, AgentEvent::PatchRecorded { id, patch } if id == "p1" && patch.uncertain && patch.files.is_empty())));
    assert!(output(&got.lock().unwrap()[1], "p1").starts_with("apply_patch not run again:"));
}

#[test]
fn calls_are_shown_as_claude_code_names_them() {
    // The screens read Edit, Write and mcp__collab__*, not
    // the model's JSON; the request keeps the model's names
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    let update = "*** Begin Patch\n*** Update File: a.txt\n@@\n one\n-two\n+TWO\n three\n@@\n-four\n+FOUR\n*** End Patch";
    let add = "*** Begin Patch\n*** Add File: b.txt\n+new\n+file\n*** End Patch";
    let (url, got) = server(vec![
        Some(calls("p1", "apply_patch", serde_json::json!({"patch": update}))),
        Some(calls("p2", "apply_patch", serde_json::json!({"patch": add}))),
        Some(calls("c1", "post", serde_json::json!({"kind": "answer", "body": "it builds"}))),
        Some(answer("ok")),
    ]);
    let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    let used: Vec<(&str, &Value)> =
        r.events.iter().filter_map(|e| if let AgentEvent::ToolUse { name, input, .. } = e { Some((&**name, input)) } else { None }).collect();
    let at = |f: &str| dir.path().join(f).display().to_string();
    let edits = serde_json::json!([{"old_string": "one\ntwo\nthree", "new_string": "one\nTWO\nthree"}, {"old_string": "four", "new_string": "FOUR"}]);
    assert_eq!(
        used,
        [
            ("MultiEdit", &serde_json::json!({"file_path": at("a.txt"), "edits": edits})),
            ("Write", &serde_json::json!({"file_path": at("b.txt"), "content": "new\nfile"})),
            ("mcp__collab__post", &serde_json::json!({"kind": "answer", "body": "it builds"})),
        ]
    );
    let reqs = got.lock().unwrap();
    let names: Vec<&str> = reqs[3]["input"].as_array().unwrap().iter().filter(|i| i["type"] == "function_call").filter_map(|i| i["name"].as_str()).collect();
    assert_eq!(names, ["apply_patch", "apply_patch", "post"]);
}

/// A call's arguments as the service streams them (developers.openai.com
/// streaming events: output_item.added, function_call_arguments.delta),
/// a few bytes a piece, then its whole item.
fn written_call(id: &str, name: &str, args: Value, piece: usize) -> String {
    let item = |arguments: &str| serde_json::json!({"type": "function_call", "id": "fc_1", "call_id": id, "name": name, "arguments": arguments});
    let args = args.to_string();
    let mut events = vec![serde_json::json!({"type": "response.output_item.added", "output_index": 0, "item": item("")})];
    let bytes: Vec<char> = args.chars().collect();
    for chunk in bytes.chunks(piece) {
        let delta: String = chunk.iter().collect();
        events.push(serde_json::json!({"type": "response.function_call_arguments.delta", "item_id": "fc_1", "output_index": 0, "delta": delta}));
    }
    events.push(serde_json::json!({"type": "response.output_item.done", "output_index": 0, "item": item(&args)}));
    events.push(done(50));
    sse(&events)
}

/// A new file's content comes in pieces under the finished call's id.
#[test]
fn an_added_file_previews_its_new_source_as_openai_writes_it() {
    let dir = tempfile::tempdir().unwrap();
    let add = "*** Begin Patch\n*** Add File: b.txt\n+new\n+file\n*** End Patch";
    let (url, _got) = server(vec![Some(written_call("c1", "apply_patch", serde_json::json!({"patch": add}), 3)), Some(answer("ok"))]);
    let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    let mut shown: Vec<_> = r
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Preview(Preview::Call { id, tool, path, lines, .. }) => Some(format!("{id} {tool} {path:?} {lines}")),
            AgentEvent::ToolUse { id, name, .. } => Some(format!("{id} {name} used")),
            _ => None,
        })
        .collect();
    shown.dedup();
    assert_eq!(shown, ["c1 Edit None 0", "c1 Write Some(\"b.txt\") 0", "c1 Write Some(\"b.txt\") 1", "c1 Write Some(\"b.txt\") 2", "c1 Write used"]);
    let source: String = r
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Preview(Preview::Call { text, .. }) => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(source, "new\nfile\n");
}

/// An updated file's lines come signed, its headers left out, and the
/// card counts the lines it adds.
#[test]
fn an_updated_file_previews_its_signed_lines_as_openai_writes_them() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "keep\none\n").unwrap();
    let update = "*** Begin Patch\n*** Update File: a.txt\n@@\n keep\n-one\n+ONE\n+TWO\n*** End Patch";
    let (url, _got) = server(vec![Some(written_call("c1", "apply_patch", serde_json::json!({"patch": update}), 3)), Some(answer("ok"))]);
    let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    let (mut source, mut last) = (String::new(), String::new());
    for e in &r.events {
        if let AgentEvent::Preview(Preview::Call { tool, path, lines, text, .. }) = e {
            source.push_str(&text.text);
            last = format!("{tool} {path:?} {lines}");
        }
    }
    assert_eq!((source.as_str(), last.as_str()), (" keep\n-one\n+ONE\n+TWO\n", "Edit Some(\"a.txt\") 2"));
}

#[test]
fn a_patch_asked_shows_each_file_it_changes() {
    // an approval runs the whole patch, so its card
    // names every file, a move's new path too, and holds the patch whole
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    let patch = "*** Begin Patch\n*** Update File: a.txt\n*** Move to: c.txt\n@@\n-one\n+ONE\n*** Add File: b.txt\n+two\n*** End Patch";
    let (url, _got) = server(vec![Some(calls("p1", "apply_patch", serde_json::json!({"patch": patch}))), Some(answer("ok"))]);
    let r = turn(&url, dir.path(), &db(), "default", &AtomicBool::new(false), |_| {});
    let asked: Vec<_> = r
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::FileChangeAsk { tool, input, target, .. } => Some((tool.as_str(), input, target.as_str())),
            _ => None,
        })
        .collect();
    let [(tool, input, target)] = asked[..] else { panic!("{asked:?}") };
    assert_eq!((tool, &input["file_path"]), ("Edit", &Value::from(dir.path().join("a.txt").display().to_string())));
    assert_eq!(input["changes"], serde_json::json!(["move a.txt to c.txt", "add b.txt"]));
    assert_eq!(input["patch"], patch);
    assert_eq!(target, "move a.txt to c.txt, add b.txt");
    // refused: nothing changed
    assert!(!dir.path().join("b.txt").exists() && !dir.path().join("c.txt").exists());
}

#[test]
fn stop_in_the_stream_ends_the_turn_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _got) = server(vec![None]);
    let stop = AtomicBool::new(false);
    let start = Instant::now();
    let r = turn(&url, dir.path(), &db(), "auto", &stop, |e| {
        if matches!(e, AgentEvent::Delta(_)) {
            stop.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(end(&r.events), (false, ""));
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    attempts_close(&r.events);
}

#[test]
fn stop_before_grouped_calls_gives_each_an_output_without_running_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let stop = AtomicBool::new(false);
    let reply = sse(&[
        call_item("first", "shell", serde_json::json!({"command": "touch first.txt"})),
        call_item("next", "shell", serde_json::json!({"command": "touch next.txt"})),
        done(50),
    ]);
    let (url, got) = server(vec![Some(reply)]);
    let run = turn(&url, dir.path(), &store, "auto", &stop, |event| {
        if matches!(event, AgentEvent::ApiAttempt(ApiAttempt::Commit)) {
            stop.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(end(&run.events), (false, ""));
    assert_eq!(got.lock().unwrap().len(), 1);
    assert_eq!(kept(&store), texts(&run.items));
    assert_group_stopped(&run.items, &["first", "next"]);
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

fn assert_group_stopped(items: &[Box<RawValue>], ids: &[&str]) {
    let replies: Vec<Value> = items
        .iter()
        .filter_map(|item| serde_json::from_str(item.get()).ok())
        .filter(|item: &Value| item["type"] == "function_call_output" && item["output"].as_str().unwrap().contains("the turn stopped before the call"))
        .collect();
    assert_eq!(replies.iter().filter_map(|item| item["call_id"].as_str()).collect::<Vec<_>>(), ids);
}

#[test]
fn stop_in_a_command_ends_its_group_and_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    // the pids written out of the worktree: a redirect in it is refused
    let outer = tempfile::tempdir().unwrap();
    let f = outer.path().join("pids");
    let cmd = format!("sleep 300 & echo $$ $! > {}; sleep 300", f.display());
    let reply = sse(&[
        call_item("c1", "shell", serde_json::json!({"command": cmd})),
        call_item("later", "shell", serde_json::json!({"command": "touch later.txt"})),
        done(50),
    ]);
    let (url, got) = server(vec![Some(reply), Some(answer("never"))]);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let setter = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some((a, b)) = std::fs::read_to_string(&f).unwrap_or_default().trim().split_once(' ') {
                let p: (i32, i32) = (a.parse().unwrap(), b.parse().unwrap());
                stop2.store(true, Ordering::Relaxed);
                return p;
            }
            assert!(Instant::now() < deadline, "the command never wrote its pids");
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let r = turn(&url, dir.path(), &store, "auto", &stop, |_| {});
    let (leader, child) = setter.join().unwrap();
    assert_eq!(end(&r.events), (false, ""));
    assert_eq!(got.lock().unwrap().len(), 1, "a request went after /stop");
    assert!(r.items.iter().any(|item| item.get().contains("stopped: the person stopped the turn")));
    assert_group_stopped(&r.items, &["later"]);
    assert!(!dir.path().join("later.txt").exists());
    // a stopped turn is kept too, its call with its output
    assert_eq!(kept(&store), texts(&r.items));
    assert!(matches!(store.call_of("s1", "c1").unwrap(), Some(store::Call::Done { is_error: true, .. })));
    let deadline = Instant::now() + Duration::from_secs(3);
    // SAFETY: signal 0 only asks whether the target exists
    let gone = |t: i32| unsafe { libc::kill(t, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    while !(gone(-leader) && gone(child)) {
        assert!(Instant::now() < deadline, "group {leader} or its child {child} lives on");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_failed_response_ends_the_turn_with_its_error() {
    let dir = tempfile::tempdir().unwrap();
    let failed = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"message": "usage limit reached"}}})]);
    let (url, _got) = server(vec![Some(failed)]);
    let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    let (is_error, why) = end(&r.events);
    assert!(is_error && why.starts_with("OpenAI did not complete the response. ") && !why.contains("usage limit reached"), "{why}");
}

#[test]
fn a_plan_limit_stream_code_survives_a_matching_prompt() {
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let code = super::super::USAGE_LIMIT;
    let failed = sse(&[serde_json::json!({"type":"error","code":code,"message":"fixture private plan data"})]);
    let (url, seen) = server(vec![Some(failed), Some(answer("not sent"))]);
    let mut login = super::super::auth::Token("fake-plan-token".into());
    let mut tried = Tried::default();
    let mut got = send(&url, &mut login, "s1", format!(r#"{{"input":"{code}"}}"#).as_bytes(), &AtomicBool::new(false), &|| false, true, &mut tried, |_| {});
    let row = store::Request { name: "ann", session: "s1", turn: 1, seq: 0, kind: "btw", model: "gpt-test", effort: None };
    let store = db();
    keep(&store, &row, &mut got, &tried).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(store.side_refused("s1", code, 1).unwrap());
    assert!(!got.unwrap_err().to_string().contains("fixture private plan data"));
}

#[test]
fn only_a_plan_code_on_the_plan_route_sets_a_typed_hold() {
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let code = super::super::USAGE_LIMIT;
    for (api, error, limit) in [
        (false, serde_json::json!({"type":"error","code":code}), true),
        (true, serde_json::json!({"type":"error","code":code}), false),
        (false, serde_json::json!({"type":"error","message":code}), false),
        (false, serde_json::json!({"type":"error","code":format!("{code}_other")}), false),
    ] {
        let (url, seen) = server(vec![Some(sse(&[error])), Some(answer("not sent"))]);
        let mut login: Box<dyn Login> = if api {
            Box::new(super::super::api_key::ApiKey::parse("sk-test".into()).unwrap())
        } else {
            Box::new(super::super::auth::Token("fake-plan-token".into()))
        };
        let store = db();
        let run = turn_with_login("s1", Vec::new(), false, &url, home.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), &mut *login, |_| {});
        assert!(end(&run.events).0);
        assert_eq!(seen.lock().unwrap().len(), 1);
        let Some(AgentEvent::TurnEnd { retry, .. }) = run.events.last() else { panic!("missing TurnEnd") };
        assert_eq!(*retry == TurnRetry::PlanLimit, limit);
    }
}

#[test]
fn a_plan_stream_quota_error_does_not_mention_api_credit() {
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let failed = sse(&[serde_json::json!({"type":"error","code":"insufficient_quota","message":"fixture private plan data"})]);
    let (url, seen) = server(vec![Some(failed), Some(answer("not sent"))]);
    let run = turn(&url, home.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
    let (failed, said) = end(&run.events);
    assert!(failed);
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(!said.contains("project's credit") && !said.contains("fixture private plan data"), "{said}");
    assert!(matches!(run.events.last(), Some(AgentEvent::TurnEnd { retry: TurnRetry::Never, .. })));
}

#[test]
fn a_plan_http_refusal_keeps_provider_text_out_of_the_turn_error_and_store() {
    let dir = tempfile::tempdir().unwrap();
    let private = "fixture private provider text";
    let token = "test-only-plan-token";
    for (body, visible, stored) in [
        (private.to_owned(), "(request, HTTP 400)", "status"),
        (serde_json::json!({"detail": private}).to_string(), "(request, HTTP 400)", "status"),
        (serde_json::json!({"error": {"code": "unknown_code", "message": private}}).to_string(), "HTTP 400, unrecognized code)", "unrecognized code"),
        (serde_json::json!({"error": {"code": token, "type": "unknown_type"}}).to_string(), "HTTP 400, unrecognized code)", "unrecognized code"),
        (
            serde_json::json!({"error": {"code": "subscription_sharing_unsupported_capability", "param": private}}).to_string(),
            "This request uses a feature that ChatGPT plan requests in Collab do not support.",
            "subscription_sharing_unsupported_capability",
        ),
    ] {
        let store = db();
        let response = format!("HTTP/1.1 400 Bad Request\r\nx-request-id: {token}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        let (url, seen) = server(vec![Some(response)]);
        let run = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        let (failed, why) = end(&run.events);
        assert!(failed && why.contains("400"), "{why}");
        assert!(why.contains(visible) && !why.contains(private) && !why.contains(token), "{why}");
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(requests(&store), [format!("ann | s1 | 0 | turn | gpt-test | low | 0 | 0 | 0 | 0 | 400 | {stored} | 1")]);
    }
}

#[test]
fn each_request_is_kept_with_its_tokens_status_and_error() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    // a round with a call and a cache read, then the answer
    let usage = serde_json::json!({"input_tokens": 50, "input_tokens_details": {"cached_tokens": 40}, "output_tokens": 7, "output_tokens_details": {"reasoning_tokens": 3}});
    let call = serde_json::json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": serde_json::json!({"command": "true"}).to_string()});
    let round = sse(&[
        serde_json::json!({"type": "response.output_item.done", "item": call}),
        serde_json::json!({"type": "response.completed", "response": {"usage": usage}}),
    ]);
    let (url, _got) = server(vec![Some(round), Some(answer("ok"))]);
    turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(
        requests(&store),
        ["ann | s1 | 0 | turn | gpt-test | low | 50 | 40 | 7 | 3 | 200 | NULL | 1", "ann | s1 | 1 | turn | gpt-test | low | 100 | 0 | 5 | 0 | 200 | NULL | 1"]
    );
    // a refusal: its status and code, no token, nothing of its body
    let store = db();
    let body = r#"{"error":{"code":"subscription_sharing_user_not_eligible","message":"secret detail"}}"#;
    let refused = format!("HTTP/1.1 403 Forbidden\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let (url, _got) = server(vec![Some(refused)]);
    turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(requests(&store), ["ann | s1 | 0 | turn | gpt-test | low | 0 | 0 | 0 | 0 | 403 | subscription_sharing_user_not_eligible | 1"]);
    // a failure in the stream, with no code: collab's word for it
    let store = db();
    let failed = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"message": "usage limit reached"}}})]);
    let (url, _got) = server(vec![Some(failed)]);
    turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(requests(&store), ["ann | s1 | 0 | turn | gpt-test | low | 0 | 0 | 0 | 0 | 200 | failed | 1"]);
}

#[test]
fn a_stopped_request_and_a_compaction_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let (url, _got) = server(vec![None]);
    let stop = AtomicBool::new(false);
    turn(&url, dir.path(), &store, "auto", &stop, |e| {
        if matches!(e, AgentEvent::Delta(_)) {
            stop.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(requests(&store), ["ann | s1 | 0 | turn | gpt-test | low | 0 | 0 | 0 | 0 | 200 | stopped | 1"]);
    // refused as too long, compacted, sent once more: three in the turn
    let store = db();
    let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
    let (url, _got) = server(vec![Some(full), Some(summed(&[], "sum")), Some(answer("ok"))]);
    turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(
        requests(&store),
        [
            "ann | s1 | 0 | turn | gpt-test | low | 0 | 0 | 0 | 0 | 200 | context_length_exceeded | 1",
            "ann | s1 | 1 | compact | gpt-test | low | 10 | 0 | 5 | 0 | 200 | NULL | 1",
            "ann | s1 | 2 | turn | gpt-test | low | 100 | 0 | 5 | 0 | 200 | NULL | 1",
        ]
    );
}

#[test]
fn a_refusal_and_its_retry_are_kept_in_order() {
    let store = db();
    let busy = "HTTP/1.1 503 Busy\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned();
    let (url, _got) = server(vec![Some(busy), Some(answer("ok"))]);
    let mut login = super::super::auth::Token("t".into());
    let mut m = Member {
        url: &url,
        login: &mut login,
        name: "ann",
        session: "s1".into(),
        history_route: Route::Plan,
        dir: Path::new("."),
        data: Path::new("."),
        store: &store,
        tools: &mut NoTools(Vec::new()),
        instructions: &mut "Work.".to_owned(),
        specs: &mut specs(&[], true, false),
        fresh: &|_, mcp| ("Work.".to_owned(), specs(mcp, true, false)),
        web_ok: &mut false,
        no_images: &mut None,
        rejected_images: &mut RejectedImages::default(),
        efforts: &mut Efforts::default(),
        mcp: None,
        answers: &channel().1,
        stop: &AtomicBool::new(false),
        live: &Live::default(),
        context: 0,
        estimate: 0,
        auto: true,
        turn: 7,
        seq: 0,
        unrecorded: (0, String::new()),
        refusal: None,
        retry: TurnRetry::Never,
        status: None,
    };
    let set = Settings { model: "gpt-test", effort: None, mode: "auto", window: None, speed: None };
    assert!(m.request("turn", &set, b"{}", |_| {}).0.is_ok());
    assert_eq!(
        requests(&store),
        [
            "ann | s1 | 0 | turn | gpt-test | NULL | 0 | 0 | 0 | 0 | 503 | status | 1",
            "ann | s1 | 0 | turn | gpt-test | NULL | 100 | 0 | 5 | 0 | 200 | NULL | 1",
        ]
    );
}

/// The Resending events of a turn, in order.
fn resends(events: &[AgentEvent]) -> Vec<bool> {
    events.iter().filter_map(|e| if let AgentEvent::Resending(on) = e { Some(*on) } else { None }).collect()
}

/// The silence that ends a stream in these tests. It is longer than a loaded machine gives a test no CPU.
const SILENCE: Duration = Duration::from_secs(2);

#[test]
fn screen_progress_before_any_output_does_not_prevent_a_resend() {
    use crate::runtime::member::RequestState::{FirstEvent, Progress, Response};
    super::request::IDLE_FOR.set(SILENCE);
    let (dir, store) = (tempfile::tempdir().unwrap(), db());
    let said = sse(&[
        serde_json::json!({"type": "response.created", "sequence_number": 0, "response": {"id": "r1", "status": "in_progress", "output": []}}),
        serde_json::json!({"type": "response.in_progress", "sequence_number": 1, "response": {"id": "r1", "status": "in_progress", "output": []}}),
        serde_json::json!({"type": "response.output_item.added", "sequence_number": 2, "output_index": 0,
            "item": {"type": "function_call", "id": "fc1", "call_id": "c1", "name": "shell", "arguments": "", "status": "in_progress"}}),
        serde_json::json!({"type": "response.function_call_arguments.delta", "sequence_number": 3, "item_id": "fc1", "output_index": 0, "delta": "{"}),
    ]);
    let (url, got) = server(vec![Some(format!("{HOLD}{STREAM}{said}")), Some(answer("ok"))]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    use AgentEvent::RequestState as State;
    assert!(
        matches!(
            &r.events[..],
            [
                State(Response),
                State(FirstEvent),
                AgentEvent::ApiAttempt(ApiAttempt::Begin),
                // Four stream events, then the end of the first attempt:
                // the call's card opens at its first piece, and goes with
                // the attempt.
                State(Progress),
                State(Progress),
                AgentEvent::Preview(Preview::Call { .. }),
                State(Progress),
                State(Progress),
                AgentEvent::ApiAttempt(ApiAttempt::Discard(None)),
                AgentEvent::Resending(true),
                ..
            ]
        ),
        "each stream event must advance the screen timer, a call's first piece by its card"
    );
    assert_eq!(resends(&r.events), [true, false]);
    assert!(r.ran.is_empty(), "partial arguments must not start a tool");
    let got = got.lock().unwrap();
    // the same bytes, prompt_cache_key and session headers too
    assert_eq!(got.len(), 2);
    assert_eq!(got[0], got[1]);
    let rows = requests(&store);
    assert_eq!(rows.len(), 2);
    assert!(rows[0].ends_with("| 200 | idle | 1") && rows[1].ends_with("| 200 | NULL | 1"), "{rows:?}");
}

#[test]
fn a_stream_silent_after_an_item_is_not_sent_again() {
    super::request::IDLE_FOR.set(SILENCE);
    let (dir, store) = (tempfile::tempdir().unwrap(), db());
    let call = serde_json::json!({"type": "function_call", "call_id": "c1", "name": "bad", "arguments": "{}"});
    let said = sse(&[serde_json::json!({"type": "response.output_item.done", "item": call})]);
    let (url, got) = server(vec![Some(format!("{HOLD}{STREAM}{said}")), Some(answer("never"))]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    let (is_error, error) = end(&r.events);
    assert!(is_error && error.contains("sent nothing for too long"), "{error}");
    assert!(r.ran.is_empty());
    assert!(resends(&r.events).is_empty());
    assert_eq!(got.lock().unwrap().len(), 1);
    let rows = requests(&store);
    assert!(rows.len() == 1 && rows[0].ends_with("| 200 | idle | 1"), "{rows:?}");
}

/// No 200 came: the service may hold the request, so it is not sent again.
#[test]
fn a_silence_before_the_answer_s_head_is_not_sent_again() {
    super::request::IDLE_FOR.set(SILENCE);
    let (dir, store) = (tempfile::tempdir().unwrap(), db());
    let (url, got) = server(vec![Some(HOLD.into()), Some(answer("never"))]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert!(end(&r.events).1.contains("sent nothing for too long"));
    assert!(resends(&r.events).is_empty());
    assert_eq!(got.lock().unwrap().len(), 1);
    let rows = requests(&store);
    assert!(rows.len() == 1 && rows[0].ends_with("| NULL | idle | 1"), "{rows:?}");
}

#[test]
fn a_second_silence_ends_the_turn() {
    super::request::IDLE_FOR.set(SILENCE);
    let (dir, store) = (tempfile::tempdir().unwrap(), db());
    let silent = format!("{HOLD}{STREAM}");
    let (url, got) = server(vec![Some(silent.clone()), Some(silent), Some(answer("never"))]);
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert!(end(&r.events).1.contains("sent nothing for too long"));
    assert_eq!(resends(&r.events), [true, false]);
    assert_eq!(got.lock().unwrap().len(), 2);
    let rows = requests(&store);
    assert!(rows.len() == 2 && rows.iter().all(|r| r.ends_with("| 200 | idle | 1")), "{rows:?}");
}

#[test]
fn stop_ends_the_silent_wait_and_the_resend() {
    // stopped as the server has the first request, in its wait; or as it
    // has the resend, in the resend's (the first wait ends at IDLE)
    for (idle, sent) in [(10_000, 1), (1000, 2)] {
        super::request::IDLE_FOR.set(Duration::from_millis(idle));
        let (dir, store) = (tempfile::tempdir().unwrap(), db());
        let silent = format!("{HOLD}{STREAM}");
        let (url, got) = server(vec![Some(silent.clone()), Some(silent)]);
        let stop = Arc::new(AtomicBool::new(false));
        let (set, seen) = (stop.clone(), got.clone());
        std::thread::spawn(move || {
            while seen.lock().unwrap().len() < sent {
                std::thread::sleep(Duration::from_millis(5));
            }
            set.store(true, Ordering::Relaxed);
        });
        let start = Instant::now();
        let r = turn(&url, dir.path(), &store, "auto", &stop, |_| {});
        assert!(start.elapsed() < Duration::from_millis(idle * sent as u64), "{:?}", start.elapsed());
        assert_eq!(got.lock().unwrap().len(), sent);
        assert_eq!(resends(&r.events), if sent == 2 { vec![true, false] } else { Vec::new() });
        let rows = requests(&store);
        assert_eq!(rows.len(), sent);
        assert!(rows[sent - 1].ends_with("| stopped | 1"), "{rows:?}");
        if sent == 2 {
            assert!(rows[0].ends_with("| idle | 1"), "{rows:?}");
        }
    }
}

#[test]
fn api_retry_replays_raw_bytes_and_keeps_only_the_successful_attempt() {
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let failed = sse(&[
        serde_json::json!({"type":"response.output_text.delta","delta":"partial attempt"}),
        serde_json::json!({"type":"response.output_item.done","item":{"type":"function_call","call_id":"discarded","name":"bad","arguments":"{}"}}),
        serde_json::json!({"type":"error","code":"rate_limit_exceeded","message":"private"}),
    ]);
    let mut success = answer("successful attempt");
    let done = sse(&[done(100)]);
    success.truncate(success.len() - done.len());
    success.push_str(&calls("kept", "good", Value::Null));
    let rate = format!("HTTP/1.1 200 OK\r\nretry-after: 0\r\ncontent-length: {}\r\n\r\n{failed}", failed.len());
    let (url, seen) = server_on(vec![Some(rate), Some(success), Some(answer("all done"))], true);
    let store = db();
    let mut login = super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let r = turn_with_login("s1", Vec::new(), false, &url, home.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), &mut login, |_| {});
    assert_eq!(r.ran, ["good"]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0]["_raw"], seen[1]["_raw"]);
    assert_eq!(seen[1]["prompt_cache_key"], "s1");
    assert_eq!(seen[0]["_head"]["authorization"], seen[1]["_head"]["authorization"]);
    let history = seen[2]["input"].to_string();
    assert!(!history.contains("discarded") && !history.contains("partial attempt"));
    assert_eq!(history.matches(r#""type":"function_call""#).count(), 1);
    assert_eq!(history.matches(r#""type":"function_call_output""#).count(), 1);
    let mut saved = Vec::new();
    store.items_of("s1", &mut saved).unwrap();
    let saved = saved.iter().map(|item| item.get()).collect::<Vec<_>>().join("\n");
    assert!(!saved.contains("discarded") && !saved.contains("partial attempt"));
    assert_eq!(saved.matches(r#""type":"function_call""#).count(), 1);
    assert_eq!(saved.matches(r#""type":"function_call_output""#).count(), 1);
    let failure = r.events.iter().position(|e| matches!(e, AgentEvent::ApiAttempt(ApiAttempt::Discard(Some(_))))).unwrap();
    assert!(r.events[..failure].iter().any(|e| matches!(e, AgentEvent::Delta(s) if s == "partial attempt")));
    assert!(r.events[failure..].iter().any(|e| matches!(e, AgentEvent::Delta(s) if s == "successful attempt")));
}

#[test]
fn api_retry_prices_each_attempt_at_its_own_context_size() {
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let failed = sse(&[serde_json::json!({"type":"response.failed","response":{
        "error":{"code":"rate_limit_exceeded"},"usage":{"input_tokens":150_000,"output_tokens":3}
    }})]);
    let first = format!("HTTP/1.1 200 OK\r\nretry-after: 0\r\ncontent-length: {}\r\n\r\n{failed}", failed.len());
    let (url, seen) = server(vec![Some(first), Some(format!("{STREAM}{}", sse(&[done(150_000)])))]);
    let mut tried = Tried::default();
    let mut login = super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let api = request::ApiRetry { name: "", deadline: None, ledger: None, epoch: None };
    let mut got = send_on(&url, &mut login, "s1", b"{}", &AtomicBool::new(false), &|| false, true, &mut tried, Some(api), |_| {});
    assert!(got.is_ok(), "{got:?}");
    assert_eq!(seen.lock().unwrap().len(), 2);
    let store = db();
    let row = store::Request { name: "ann", session: "s1", turn: 1, seq: 0, kind: "turn", model: "gpt-5.4", effort: None };
    keep(&store, &row, &mut got, &tried).unwrap();
    let cost = store.api_spend().unwrap()["ann"].api;
    assert!(!cost.long_context, "two 150k requests must not be priced as a single 300k request: {cost:?}");
    assert_eq!(cost.requests, 2);
    assert_eq!(store.turn_requests("s1", 0).unwrap()[0], 300_000);
    let rows = requests(&store);
    assert!(rows[0].ends_with("| 150000 | 0 | 3 | 0 | 200 | rate_limit_exceeded | 1"), "{rows:?}");
    assert!(rows[1].ends_with("| 150000 | 0 | 5 | 0 | 200 | NULL | 1"), "{rows:?}");
    assert_eq!(store.context_in("s1").unwrap(), 150_005);
    let refused = store::Ended { usage: &responses::Usage::default(), status: Some(503), error: Some("status"), tries: 1, ms: 1 };
    store.request_add_on(&row, &refused, Route::Api).unwrap();
    assert_eq!(store.context_in("s1").unwrap(), 150_005);
}

#[test]
#[ignore]
fn keep_single_attempt_cost() {
    let n: u32 = std::env::var("N").unwrap().parse().unwrap();
    let store = db();
    let mut got = Ok(responses::Usage { input: 150_000, output: 5, ..Default::default() });
    let mut tried = Tried::default();
    (tried.tries, tried.route, tried.status) = (1, Route::Api, Some(200));
    let mut row = store::Request { name: "ann", session: "s1", turn: 1, seq: 0, kind: "turn", model: "gpt-5.4", effort: None };
    let (a, b, start) = (crate::ALLOCS.load(Ordering::Relaxed), crate::ALLOC_BYTES.load(Ordering::Relaxed), Instant::now());
    for seq in 0..n {
        row.seq = seq.into();
        std::hint::black_box(keep(&store, &row, &mut got, &tried).unwrap());
    }
    let elapsed = start.elapsed().as_nanos();
    let (a, b) = (crate::ALLOCS.load(Ordering::Relaxed) - a, crate::ALLOC_BYTES.load(Ordering::Relaxed) - b);
    println!("keep {n}: {elapsed} ns, {a} allocations, {b} bytes");
}

#[test]
fn plan_stream_retry_discards_partial_items_and_counts_reported_usage() {
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let failed = sse(&[
        serde_json::json!({"type":"response.output_text.delta","delta":"partial attempt"}),
        serde_json::json!({"type":"response.output_item.done","item":{"type":"function_call","call_id":"discarded","name":"bad","arguments":"{}"}}),
        serde_json::json!({"type":"response.failed","response":{"error":{"type":"server_error","code":"server_is_overloaded","message":"private account text"},"usage":{"input_tokens":17,"output_tokens":3}}}),
    ]);
    let error = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{failed}", failed.len());
    let (url, seen) = server_on(vec![Some(error), Some(format!("{STREAM}{}", calls("kept", "good", Value::Null))), Some(answer("done"))], true);
    let store = db();
    let r = turn(&url, home.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    assert_eq!(r.ran, ["good"]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0]["_raw"], seen[1]["_raw"]);
    assert_eq!(seen[0]["prompt_cache_key"], seen[1]["prompt_cache_key"]);
    assert!(!seen[2]["input"].to_string().contains("discarded"));
    let mut saved = Vec::new();
    store.items_of("s1", &mut saved).unwrap();
    assert!(!saved.iter().any(|item| item.get().contains("discarded")));
    assert!(r.events.iter().any(|e| matches!(e, AgentEvent::RequestRetry(s) if s.contains("attempt 1") && s.contains("server_is_overloaded"))));
    assert!(r.events.iter().any(|e| matches!(e, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)))));
    let rows = requests(&store);
    assert_eq!(rows.len(), 3);
    assert!(rows[0].ends_with("| 17 | 0 | 3 | 0 | 200 | server_is_overloaded | 1"), "{rows:?}");
    assert!(rows[1].ends_with("| 50 | 0 | 5 | 0 | 200 | NULL | 1"), "{rows:?}");
    assert_eq!(store.turn_requests("s1", 0).unwrap(), [167, 0, 13]);
    let log = std::fs::read_to_string(super::super::failures::path().unwrap()).unwrap();
    assert!(log.contains("server_is_overloaded") && log.contains("\"retried\":true") && !log.contains("private account text"));
}

#[test]
fn plan_stream_retry_stops_before_or_during_its_wait() {
    for delay in [Duration::ZERO, Duration::from_millis(125)] {
        let failed = sse(&[serde_json::json!({"type":"error","code":"server_is_overloaded"})]);
        let error = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{failed}", failed.len());
        let (url, seen) = server(vec![Some(error), Some(answer("not sent"))]);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let mut tried = Tried::default();
        let result = send(&url, &mut super::super::auth::Token("fake".into()), "s1", b"{}", &stop, &|| false, true, &mut tried, |e| {
            if matches!(e, Event::Retrying(_)) {
                if delay.is_zero() {
                    flag.store(true, Ordering::Relaxed);
                } else {
                    let flag = flag.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(delay);
                        flag.store(true, Ordering::Relaxed);
                    });
                }
            }
        });
        assert!(matches!(result, Err(Error::Stopped)), "{result:?}");
        assert_eq!((seen.lock().unwrap().len(), tried.tries, tried.api_failures[0].retried), (1, 1, false));
    }
}

pub(crate) const RETRY_FIXTURE_SECRETS: [&str; 3] = ["private account text", "person@private.example", "fixture-secret-key"];

pub(crate) fn fake_busy_retry() -> AgentEvent {
    use crate::runtime::member::RequestState;
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let body = serde_json::json!({"error":{"code":"server_is_overloaded","message": RETRY_FIXTURE_SECRETS.join(" ")}});
    let busy = format!("HTTP/1.1 503 Busy\r\ncontent-length: {}\r\n\r\n{body}", body.to_string().len());
    let (url, seen) = server(vec![Some(busy), Some(answer("not sent"))]);
    let stop = AtomicBool::new(false);
    let mut login = super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let r = turn_with_login("s1", Vec::new(), false, &url, home.path(), &db(), "auto", &stop, &Live::default(), &mut login, |e| {
        if matches!(e, AgentEvent::RequestState(RequestState::Retry { .. })) {
            stop.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(seen.lock().unwrap().len(), 1);
    let log = std::fs::read_to_string(super::super::failures::path().unwrap()).unwrap();
    assert!(log.contains("503"));
    for secret in RETRY_FIXTURE_SECRETS {
        assert!(!log.contains(secret));
    }
    r.events.into_iter().find(|e| matches!(e, AgentEvent::RequestState(RequestState::Retry { status: Some(503), next: 1, limit: 3, .. }))).unwrap()
}

#[test]
fn plan_stream_terminal_errors_show_safe_details_without_retrying() {
    for (code, shown) in [
        ("invalid_request_error", "OpenAI rejected the request"),
        ("insufficient_quota", "The request hit a billing or usage limit. "),
        ("subscription_sharing_usage_limit_exceeded", "subscription_sharing_usage_limit_exceeded"),
        ("unknown_provider_error", "(request, unrecognized code)"),
        ("org-fake-account", "(request, unrecognized code)"),
    ] {
        let home = tempfile::tempdir().unwrap();
        super::super::models::HOME.set(Some(home.path().to_owned()));
        let failed = sse(&[serde_json::json!({"type":"error","error":{"code":code,"type":"request_error","message":"private account text\nnext line"}})]);
        let error = format!("{STREAM}{failed}");
        let (url, seen) = server(vec![Some(error), Some(answer("not sent"))]);
        let result = turn(&url, home.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
        let (failed, why) = end(&result.events);
        assert!(failed && why.contains(shown), "{why}");
        assert!(!why.contains("private account text") && !why.contains("org-fake-account"), "{why}");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}

#[test]
fn an_early_eof_retries_only_within_the_busy_budget() {
    let dir = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(dir.path().to_owned()));
    let cut = format!("{STREAM}{}", sse(&[serde_json::json!({"type":"response.output_text.delta","delta":"unfinished"})]));
    let (url, seen) = server(vec![Some(cut); BUSY.len() + 1]);
    let store = db();
    let result = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    let (failed, why) = end(&result.events);
    assert!(failed && why.contains("Choose Retry") && why.contains("connection closed"), "{why}");
    assert!(matches!(result.events.last(), Some(AgentEvent::TurnEnd { retry: TurnRetry::Never, .. })));
    assert_eq!(seen.lock().unwrap().len(), BUSY.len() + 1);
    assert_eq!(result.events.iter().filter(|e| matches!(e, AgentEvent::RequestRetry(_))).count(), BUSY.len());
    assert!(result.ran.is_empty());
}

#[test]
fn api_rate_wait_obeys_stop_and_does_not_log_an_unsent_retry() {
    for during_wait in [false, true] {
        let refused = r#"{"error":{"code":"rate_limit_exceeded"}}"#;
        let response = format!("HTTP/1.1 429 No\r\nretry-after: 60\r\ncontent-length: {}\r\n\r\n{refused}", refused.len());
        let (url, seen) = server(vec![Some(response), Some(answer("unexpected retry"))]);
        let stop = AtomicBool::new(false);
        let mut login = super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
        let mut tried = Tried::default();
        let api = ApiRetry { name: "ann", deadline: None, ledger: None, epoch: None };
        let mut showed_wait = false;
        let result = std::thread::scope(|s| {
            send_on(&url, &mut login, "s1", b"{}", &stop, &|| false, true, &mut tried, Some(api), |event| match event {
                Event::ApiAttempt(ApiAttempt::Begin) if !during_wait => stop.store(true, Ordering::Relaxed),
                Event::ApiAttempt(ApiAttempt::Discard(Some(until))) => {
                    showed_wait = true;
                    assert!(until > Instant::now() + Duration::from_secs(59));
                    let stop = &stop;
                    s.spawn(move || {
                        std::thread::sleep(Duration::from_millis(25));
                        stop.store(true, Ordering::Relaxed);
                    });
                }
                _ => {}
            })
        });
        assert!(matches!(result, Err(Error::Stopped)));
        assert_eq!(showed_wait, during_wait);
        let posts = seen.lock().unwrap().len();
        assert_eq!(posts, usize::from(during_wait));
        assert!(tried.api_failures.iter().all(|f| !f.retried));
    }
}

#[test]
fn a_provider_tool_prevents_rate_limit_and_transient_stream_retries() {
    for code in ["rate_limit_exceeded", "server_is_overloaded"] {
        let home = tempfile::tempdir().unwrap();
        super::super::models::HOME.set(Some(home.path().to_owned()));
        let failed = sse(&[serde_json::json!({"type":"response.web_search_call.in_progress"}), serde_json::json!({"type":"error","code":code})]);
        let error = format!("HTTP/1.1 200 OK\r\nretry-after: 0\r\ncontent-length: {}\r\n\r\n{failed}", failed.len());
        let (url, seen) = server(vec![Some(error), Some(answer("not sent"))]);
        let mut login = super::super::api_key::ApiKey::parse("test-only-api-token".into()).unwrap();
        let result = turn_with_login("s1", Vec::new(), false, &url, home.path(), &db(), "auto", &AtomicBool::new(false), &Live::default(), &mut login, |_| {});
        assert!(end(&result.events).0, "{code}");
        assert_eq!(seen.lock().unwrap().len(), 1, "{code}");
    }
}

#[test]
fn the_stream_diagnostic_drops_fields_containing_a_short_key() {
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let failed = sse(&[serde_json::json!({"type":"error","error":{"code":"echo_qZ9_x","type":"provider_error"}})]);
    let (url, _) = server(vec![Some(format!("{STREAM}{failed}"))]);
    let mut login = super::super::auth::Token("qZ9".into());
    let result = turn_with_login("s1", Vec::new(), false, &url, home.path(), &db(), "auto", &AtomicBool::new(false), &Live::default(), &mut login, |_| {});
    let (failed, why) = end(&result.events);
    let log = std::fs::read_to_string(super::super::failures::path().unwrap()).unwrap();
    assert!(failed && why.contains("(request, unrecognized code)") && !why.contains("qZ9"), "{why}");
    assert!(log.contains("unrecognized code") && !log.contains("provider_error") && !log.contains("qZ9"));
}

#[test]
fn policy_refusal_keeps_its_code_without_retrying_or_exposing_the_message() {
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let failed = sse(&[serde_json::json!({
        "type": "error",
        "error": {"code": "cyber_policy", "type": "invalid_request", "message": "private fixture message"}
    })]);
    let (url, seen) = server(vec![Some(failed), Some(answer("not sent"))]);
    let input = item(
        &serde_json::json!({"type":"message", "role":"user", "content":[{"type":"input_text", "text":"Fixture terms: cyber_policy and invalid_request."}]}),
    );
    let result = turn_on(vec![input], true, &url, home.path(), &db(), "auto", &AtomicBool::new(false), &Live::default(), |_| {});
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0]["input"].to_string().contains("cyber_policy and invalid_request"));
    let log = std::fs::read_to_string(super::super::failures::path().unwrap()).unwrap();
    let row: Value = serde_json::from_str(log.trim()).unwrap();
    assert_eq!((row["code"].as_str(), row["type"].as_str()), (Some("cyber_policy"), Some("invalid_request")), "{row}");
    assert_eq!(row["retried"], false);
    assert!(matches!(
        result.events.last(),
        Some(AgentEvent::TurnEnd { is_error: true, retry: TurnRetry::Refused("OpenAI blocked this request under its cybersecurity policy."), .. })
    ));
    assert!(!result.events.iter().any(|e| matches!(e, AgentEvent::RequestRetry(_))));
    let (_, why) = end(&result.events);
    assert_eq!(
        why,
        "OpenAI blocked this request under its cybersecurity policy. Collab did not retry it. Retry asks the member to continue. (request, cyber_policy)"
    );
    assert!(!why.contains("private fixture message") && !log.contains("private fixture message"));
    assert!(!result.items.iter().any(|item| item.get().contains("private fixture message")));
}

#[test]
fn api_rate_wait_uses_recent_limits_from_the_same_key_and_respects_its_budget() {
    let ledger = super::super::pricing::Ledger::default();
    let epoch = ledger.select_api(true);
    let now = Instant::now();
    let limits =
        responses::ApiLimits { tokens: responses::ApiLimit { reset: Some(Duration::from_secs(59)), remaining: Some(0), limit: None }, ..Default::default() };
    ledger.report_at(ledger.capture(epoch, "bob").unwrap(), "bob", "gpt-test", limits, now - Duration::from_secs(10));
    let mut api = ApiRetry { name: "", deadline: None, ledger: Some(&ledger), epoch };
    let failure = responses::ApiFailure { kind: Some("tokens"), ..Default::default() };
    assert_eq!(api.delay(None, &failure, now), Some(Duration::from_secs(49)));
    assert_eq!(api.delay(None, &failure, now + Duration::from_secs(60)), Some(Duration::from_secs(60)));
    assert_eq!(api.delay(Some(Duration::from_secs(66)), &failure, now), None);
    api.deadline = Some(now + Duration::from_secs(12));
    assert_eq!(api.delay(None, &failure, now), None);
    assert!(api.active());
    ledger.select_api(true);
    assert!(!api.active());
    api.deadline = None;
    assert_eq!(api.delay(None, &failure, now), Some(Duration::from_secs(60)));
}

#[test]
fn api_rate_retry_revalidates_the_saved_key_before_sending() {
    use super::super::{api_key, auth};
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let key = api_key::ApiKey::parse("test-only-key".into()).unwrap();
    api_key::Saved { key, models: None }.write(home.path()).unwrap();
    let refusal = "HTTP/1.1 429 Limited\r\nretry-after: 0\r\ncontent-length: 2\r\n\r\n{}";
    let (url, seen) = server(vec![Some(refusal.into()), Some(answer("unexpected retry"))]);
    let hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(db()).unwrap());
    hub.openai_selection.lock().unwrap().test_api = Some(crate::openai_accounting::TestApi { url: url.clone(), home: home.path().to_owned(), env: None });
    let mut login = auth::effective(Some(&hub)).unwrap().1.unwrap();
    let api = ApiRetry { name: "", deadline: None, ledger: Some(&hub.api_spend), epoch: login.api_epoch() };
    let mut tried = Tried::default();
    let error = send_on(&url, &mut *login, "s1", b"{}", &AtomicBool::new(false), &|| false, true, &mut tried, Some(api), |event| {
        if matches!(event, Event::ApiAttempt(ApiAttempt::Discard(Some(_)))) {
            assert!(api_key::Saved::remove(home.path()).unwrap());
        }
    })
    .unwrap_err();
    assert!(error.to_string().contains("credential changed"));
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(!tried.api_failures[0].retried);
}

/// Ultrafast's price is the one of the day a try was sent, not of the day
/// it was answered, with a tier in the answer or none; the next try has the
/// price of its own day.
#[test]
fn fast_mode_ultrafast_is_priced_by_the_day_each_try_was_sent() {
    use super::request::TODAY;
    let at = |time: &str| Some(chrono::DateTime::parse_from_rfc3339(time).unwrap().to_utc());
    let (before, after) = (at("2027-02-28T23:59:59-08:00"), at("2027-03-01T00:00:01-08:00"));
    let pace = Pace { effort: None, speed: Some(Speed::Ultrafast) };
    for said in [Some("ultrafast"), None] {
        let end = |kind: &str| {
            let mut response = serde_json::json!({"usage": {"input_tokens": 100, "output_tokens": 5}});
            if let Some(tier) = said {
                response["service_tier"] = tier.into();
            }
            if kind == "response.failed" {
                response["error"] = serde_json::json!({"code": "server_error", "message": "busy"});
            }
            sse(&[serde_json::json!({"type": "response.output_text.delta", "delta": "a"}), serde_json::json!({"type": kind, "response": response})])
        };
        let (url, _) = server(vec![Some(end("response.completed")), Some(end("response.failed")), Some(end("response.completed"))]);
        let db = stoolap::Database::open_in_memory().unwrap();
        store::init_schema(&db).unwrap();
        let store = Session::new(db.clone()).unwrap();
        let row = store::Request { name: "ann", session: "s1", turn: 1, seq: 0, kind: "turn", model: "gpt-6.2-sol", effort: None };
        for _ in 0..2 {
            TODAY.set(before);
            let mut tried = pace.untried();
            // the day changes once the answer has begun
            let mut got = send(&url, &mut super::super::auth::Token("t".into()), "s1", b"{}", &AtomicBool::new(false), &|| false, true, &mut tried, |e| {
                if matches!(e, Event::Text(_)) {
                    TODAY.set(after);
                }
            });
            assert!(got.is_ok());
            keep(&store, &row, &mut got, &tried);
        }
        TODAY.set(None);
        let mut rows = db.query("SELECT tier FROM openai_requests ORDER BY id", ()).unwrap();
        let mut tiers = Vec::new();
        while rows.advance() {
            tiers.push(rows.current_row().get(0).and_then(|v| v.as_str()).map(str::to_owned));
        }
        assert_eq!(tiers.iter().map(Option::as_deref).collect::<Vec<_>>(), [Some("ultrafast_intro"), Some("ultrafast_intro"), Some("ultrafast")], "{said:?}");
    }
}

#[test]
fn api_rate_retry_has_a_two_retry_cap() {
    let refusal = "HTTP/1.1 429 Limited\r\nretry-after: 0\r\ncontent-length: 2\r\n\r\n{}";
    let (url, seen) = server(vec![Some(refusal.into()), Some(refusal.into()), Some(refusal.into()), Some(answer("unexpected"))]);
    let mut login = super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let mut tried = Tried::default();
    let api = ApiRetry { name: "", deadline: None, ledger: None, epoch: None };
    let mut error = send_on(&url, &mut login, "s1", b"{}", &AtomicBool::new(false), &|| false, true, &mut tried, Some(api), |_| {}).unwrap_err();
    tried.say(&mut error);
    assert_eq!(
        error.to_string(),
        "The OpenAI API is limiting requests. Collab waited and tried again, and the limit still holds. Try again later. (request, HTTP 429)"
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
    assert_eq!(tried.api_failures.iter().map(|f| f.retried).collect::<Vec<_>>(), [true, true, false]);
}

#[test]
fn an_api_quota_failure_says_what_to_check_without_retrying() {
    for status in [200, 429, 503] {
        let quota = r#"{"code":"insufficient_quota","message":"private service text"}"#;
        let body = if status == 200 { format!("data: {{\"type\":\"error\",\"error\":{quota}}}\n\n") } else { format!(r#"{{"error":{quota}}}"#) };
        let refusal = format!("HTTP/1.1 {status} Test\r\nretry-after: 1\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        let (url, seen) = server(vec![Some(refusal), Some(answer("unexpected retry"))]);
        let mut login = super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
        let mut tried = Tried::default();
        let mut error = send(&url, &mut login, "s1", b"{}", &AtomicBool::new(false), &|| true, true, &mut tried, |_| {}).unwrap_err();
        assert_eq!(matches!(error, Error::Status(s, _) if s == status), status != 200);
        tried.say(&mut error);
        assert!(error.to_string().starts_with("The API project hit a billing or usage limit. "));
        assert!(!error.to_string().contains("private service text"));
        assert_eq!((seen.lock().unwrap().len(), tried.tries), (1, 1));
    }
}

#[test]
fn an_api_key_refusal_takes_precedence_over_quota_and_rate_codes() {
    for (status, message) in [(401, "did not accept the API key"), (403, "does not have access")] {
        for code in ["rate_limit_exceeded", "insufficient_quota"] {
            let body = format!(r#"{{"error":{{"code":"{code}"}}}}"#);
            let refusal = format!("HTTP/1.1 {status} No\r\nretry-after: 1\r\ncontent-length: {}\r\n\r\n{body}", body.len());
            let (url, seen) = server(vec![Some(refusal), Some(answer("unexpected retry"))]);
            let mut login = super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
            let mut tried = Tried::default();
            let mut error = send(&url, &mut login, "s1", b"{}", &AtomicBool::new(false), &|| true, true, &mut tried, |_| {}).unwrap_err();
            tried.say(&mut error);
            assert!(matches!(error, Error::Status(s, ref text) if s == status && text.contains(message)), "{code}: {error}");
            assert_eq!(tried.api_failures[0].refusal(), responses::ApiRefusal::Other, "{status}: {code}");
            assert_eq!((seen.lock().unwrap().len(), tried.tries), (1, 1));
        }
    }
}

#[test]
fn api_refusal_stops_without_a_plan_hold_or_a_credential_retry() {
    let secret = "sk-test-never-print";
    // not a plain code: the error line shows it not
    let echoed = "never print";
    let body = format!(r#"{{"error":{{"code":"{echoed}","message":"{secret}"}}}}"#);
    let refusal = format!(
        "HTTP/1.1 401 No\r\ncontent-length: {}\r\nx-request-id: {echoed}\r\nx-codex-primary-used-percent: 100\r\nx-ratelimit-remaining-requests: 0\r\nx-ratelimit-reset-requests: 1m2.5s\r\n\r\n{body}",
        body.len()
    );
    let (url, seen) = server(vec![Some(refusal), Some(answer("unexpected retry"))]);
    let mut login = super::super::api_key::ApiKey::parse(secret.into()).unwrap();
    let mut tried = Tried::default();
    let mut err = send(&url, &mut login, "s1", b"{}", &AtomicBool::new(false), &|| true, true, &mut tried, |_| {}).unwrap_err();
    tried.say(&mut err);
    assert!(matches!(err, Error::Status(401, ref text) if text.contains("did not accept the API key")));
    assert!(!err.to_string().contains(echoed));
    assert_eq!((seen.lock().unwrap().len(), tried.tries, tried.code), (1, 1, None));
    assert!(tried.limits.is_empty());
    let limits = tried.api_limits.unwrap();
    assert_eq!(limits.requests.remaining, Some(0));
    assert_eq!(limits.requests.reset, Some(Duration::from_millis(62_500)));
}

/// A failed API response is a line of the local log, with
/// the codes the service gave and no key, prompt, item or free text of
/// the service, which may quote them; its error line
/// names its code and the log.
#[test]
fn a_failed_api_response_is_logged_without_the_key_or_the_prompt() {
    // plain as a code is: only that it is in the request drops it
    let (key, prompt) = ("sk-test-marker-key", "marker-prompt-text");
    let home = tempfile::tempdir().unwrap();
    super::super::models::HOME.set(Some(home.path().to_owned()));
    let log = super::super::failures::path().unwrap();
    let echo = format!("Rate limit reached; key {key}; input {prompt}");
    let failed = serde_json::json!({"type": "response.failed", "response": {"error": {"code": "rate_limit_exceeded", "message": echo}}});
    let incomplete = serde_json::json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": "max_output_tokens"}}});
    let refused = serde_json::json!({"error": {"code": "rate_limit_exceeded", "type": "tokens", "message": "Rate limit reached", "param": null}}).to_string();
    let sse = |e: serde_json::Value| format!("HTTP/1.1 200 OK\r\nx-request-id: req-1\r\ncontent-length: {0}\r\n\r\ndata: {e}\n\n", e.to_string().len() + 8);
    let head = "x-request-id: req_6b8f0c2a9e4d4f1b\r\nx-ratelimit-remaining-tokens: 12\r\nx-ratelimit-reset-tokens: 59s\r\n";
    let busy = r#"{"error":{"code":"server_is_overloaded","type":"server_error","message":"Rate limit reached","param":null}}"#;
    // the connection closes before response.completed
    let ended = "HTTP/1.1 200 OK\r\nx-request-id: req-5\r\n\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"a\"}\n\n";
    // ... or before the body its head promised
    let cut = "HTTP/1.1 200 OK\r\ncontent-length: 500\r\n\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"a\"}\n\n";
    // a service that echoes the request: not JSON, then in each text
    let echoed = format!("bad request: {echo}");
    let quoted = serde_json::json!({"error": {"code": key, "type": prompt, "message": echo}}).to_string();
    let as_code = serde_json::json!({"error": {"code": prompt, "type": "invalid_request_error", "message": echo}}).to_string();
    let as_reason = serde_json::json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": prompt}}});
    let (url, seen) = server(vec![
        Some(sse(failed)),
        Some(sse(incomplete)),
        Some(format!("HTTP/1.1 429 Too Many\r\n{head}content-length: {}\r\n\r\n{refused}", refused.len())),
        Some(answer("ok")),
        Some(format!("HTTP/1.1 503 Busy\r\ncontent-length: {}\r\n\r\n{busy}", busy.len())),
        Some(ended.into()),
        Some(format!("HTTP/1.1 400 No\r\nx-request-id: {key}\r\ncontent-length: {}\r\n\r\n{echoed}", echoed.len())),
        Some(format!("HTTP/1.1 400 No\r\nx-request-id: {prompt}\r\ncontent-length: {}\r\n\r\n{quoted}", quoted.len())),
        Some(format!("HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{as_code}", as_code.len())),
        Some(sse(as_reason)),
        Some(cut.into()),
        Some(sse(serde_json::json!({"type": "error", "code": "server_error", "message": "Rate limit reached"}))),
    ]);
    let store = db();
    let body = serde_json::json!({"input": prompt}).to_string();
    let row = store::Request { name: "ann", session: "s1", turn: 1, seq: 0, kind: "turn", model: "gpt-test", effort: None };
    let (mut said, mut told) = (Vec::new(), Vec::new());
    let blocked = tempfile::tempdir().unwrap();
    std::fs::create_dir(blocked.path().join("openai-api-errors.log")).unwrap();
    for (i, retry) in [false, false, false, false, true, false, false, false, false, false, false].into_iter().enumerate() {
        if i == 10 {
            super::super::models::HOME.set(Some(blocked.path().to_owned()));
        }
        let mut login = super::super::api_key::ApiKey::parse(key.into()).unwrap();
        let mut tried = Tried::default();
        let mut got = send(&url, &mut login, "s1", body.as_bytes(), &AtomicBool::new(false), &|| false, retry, &mut tried, |e| told.push(format!("{e:?}")));
        keep(&store, &row, &mut got, &tried);
        said.push(got.as_ref().map_or_else(ToString::to_string, |_| "ok".into()));
    }
    assert_eq!(said[3], "ok");
    // each names the log: the refusals that echoed the request, the stream
    // that ended and the one cut short too
    let rejected = "OpenAI rejected the request. The answer names no cause. Copy the details if you report it.";
    let closed = "The connection closed before the response completed. Try again. (request)";
    for (i, line) in [
        (0, "The OpenAI API is limiting requests. Wait a moment, then try again. (request, rate_limit_exceeded)"),
        (1, "The response reached its output limit. Ask for a shorter answer or split the request. (request, max_output_tokens)"),
        (2, "The OpenAI API is limiting requests. Wait a moment, then try again. (request, HTTP 429, rate_limit_exceeded)"),
        (4, closed),
        (5, &format!("{rejected} (request, HTTP 400)")),
        (6, &format!("{rejected} (request, HTTP 400, unrecognized code)")),
        (7, &format!("{rejected} (request, HTTP 400, unrecognized code)")),
        (8, "OpenAI did not complete the response. Try again. If it repeats, copy the details for a report. (request, unrecognized code)"),
        (9, closed),
    ] {
        assert_eq!(said[i], format!("{line}. Details: {}", log.display()), "{i}");
    }
    assert!(seen.lock().unwrap().iter().all(|r| r["input"] == prompt), "the requests carried the prompt");
    // nothing the service said in free text, nor the key or prompt it
    // echoed, reaches the log, the error line, the events the turn is
    // told, or Stoolap
    let mut all = requests(&store).join("\n");
    all.push_str(&told.join("\n"));
    all.push_str(&said.join("\n"));
    let text = std::fs::read_to_string(&log).unwrap();
    all.push_str(&text);
    assert!(!all.contains("Rate limit reached") && !all.contains("ApiFailure"), "{all}");
    assert!(!all.contains(key) && !all.contains("marker") && !all.contains("Bearer"), "{all}");
    let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 10, "a completed response writes nothing: {text}");
    let field = |i: usize, f: &str| lines[i][f].clone();
    // each try a line: the 503 was tried again, and its stream ended
    assert_eq!((field(3, "event"), field(3, "status"), field(3, "try"), field(3, "retried")), ("http".into(), 503.into(), 1.into(), true.into()));
    assert_eq!((field(4, "event"), field(4, "request_id"), field(4, "try"), field(4, "retried")), ("eof".into(), "req-5".into(), 2.into(), false.into()));
    let none = serde_json::Value::Null;
    assert_eq!((field(5, "event"), field(5, "status"), field(5, "code"), field(5, "request_id")), ("http".into(), 400.into(), none.clone(), none.clone()));
    // a line names each text not kept, and the message only by length
    assert_eq!((field(5, "dropped"), field(5, "message_bytes")), (serde_json::json!(["request_id"]), echoed.len().into()));
    assert_eq!((field(6, "dropped"), field(6, "message_bytes")), (serde_json::json!(["request_id"]), echo.len().into()));
    assert_eq!((field(2, "dropped"), field(4, "dropped")), (serde_json::json!([]), serde_json::json!([])));
    // the prompt as each text, apart: only that it is not listed; a code
    // of the API stays
    let unknown = || serde_json::Value::from(crate::harness::notice::UNKNOWN_CODE);
    assert_eq!((field(6, "code"), field(6, "type"), field(6, "request_id")), (unknown(), unknown(), none));
    assert_eq!((field(7, "code"), field(7, "type")), (unknown(), "invalid_request_error".into()));
    assert_eq!((field(8, "event"), field(8, "reason"), field(8, "request_id")), ("response.incomplete".into(), unknown(), "req-1".into()));
    assert_eq!((field(9, "event"), field(9, "status")), ("eof".into(), 200.into()));
    // a log that cannot be written says so on the error line
    assert!(said[10].ends_with("(request, server_error). Collab cannot write the OpenAI API error log."), "{}", said[10]);
    assert_eq!(
        (field(0, "event"), field(0, "code"), field(0, "status"), field(0, "request_id")),
        ("response.failed".into(), "rate_limit_exceeded".into(), 200.into(), "req-1".into())
    );
    assert_eq!((field(1, "event"), field(1, "reason")), ("response.incomplete".into(), "max_output_tokens".into()));
    assert_eq!(
        (field(2, "event"), field(2, "status"), field(2, "type"), field(2, "request_id")),
        ("http".into(), 429.into(), "tokens".into(), "req_6b8f0c2a9e4d4f1b".into())
    );
    assert_eq!(field(2, "tokens"), serde_json::json!({"remaining": 12, "reset_ms": 59000}));
    assert_eq!((field(2, "member"), field(2, "model"), field(2, "kind")), ("ann".into(), "gpt-test".into(), "turn".into()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&log).unwrap().permissions().mode() & 0o777, 0o600);
    }
    super::super::models::HOME.set(None);
}

#[test]
fn stop_before_and_during_an_api_request() {
    let (url, seen) = server(vec![None]);
    let stop = AtomicBool::new(true);
    let mut login = super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let mut tried = Tried::default();
    let mut run = |tried: &mut Tried| send(&url, &mut login, "s1", b"{}", &stop, &|| false, true, tried, |_| {});
    assert!(matches!(run(&mut tried), Err(Error::Stopped)));
    assert_eq!(tried.tries, 0);

    stop.store(false, Ordering::Relaxed);
    let start = Instant::now();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            while seen.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(10));
            }
            stop.store(true, Ordering::Relaxed);
        });
        run(&mut tried)
    });
    assert!(matches!(result, Err(Error::Stopped)), "{result:?}");
    assert_eq!((seen.lock().unwrap().len(), tried.tries), (1, 1));
    assert!(start.elapsed() < Duration::from_secs(3));
    // /stop is no failure of the service: the log has no line of it
    assert!(tried.api_failures.is_empty());
}

#[test]
fn a_refusal_is_sent_again_only_as_the_errors_page_allows() {
    let refusal = |status: u16, code: &str| {
        let body = format!(r#"{{"error":{{"code":"{code}","message":"m"}}}}"#);
        Some(format!("HTTP/1.1 {status} No\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()))
    };
    // refused for good: one POST each, its code kept
    for (status, code) in [
        (429, "subscription_sharing_usage_limit_exceeded"),
        (403, "subscription_sharing_user_not_eligible"),
        (403, "chatpass_v2_scope_not_authorized"),
        (400, "subscription_sharing_unsupported_capability"),
    ] {
        let (url, got) = server(vec![refusal(status, code), Some(answer("ok"))]);
        let mut tried = Tried::default();
        let r = send(&url, &mut super::super::auth::Token("t".into()), "s1", b"{}", &AtomicBool::new(false), &|| false, true, &mut tried, |_| {});
        assert!(matches!(r, Err(Error::Status(s, _)) if s == status), "{code}");
        assert_eq!((got.lock().unwrap().len(), tried.tries, tried.code), (1, 1, Some(code)));
    }
    // not available now: BUSY's waits, then it ends, the credential kept
    let busy = refusal(503, "subscription_sharing_user_unavailable");
    let (url, got) = server(vec![busy.clone(), busy.clone(), busy.clone(), busy.clone(), busy, Some(answer("ok"))]);
    let mut tried = Tried::default();
    let r = send(&url, &mut super::super::auth::Token("t".into()), "s1", b"{}", &AtomicBool::new(false), &|| false, true, &mut tried, |_| {});
    assert!(matches!(r, Err(Error::Status(503, _))));
    assert_eq!((got.lock().unwrap().len(), tried.tries), (BUSY.len() + 1, 4));
}

#[test]
fn a_side_question_the_usage_limit_refuses_in_a_503_s_wait_holds_the_next_try() {
    let dir = tempfile::tempdir().unwrap();
    let db = stoolap::Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let busy = "HTTP/1.1 503 No\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}".to_owned();
    let (url, got) = server(vec![Some(busy), Some(answer("ok"))]);
    let body = r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"m"}}"#;
    let limit = format!("HTTP/1.1 429 No\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let (side, asked) = server(vec![Some(limit)]);
    // the main request gets its 503; in BUSY's first wait a side
    // question on its own thread and store is refused with the limit
    let main = got.clone();
    let refused = std::thread::spawn(move || {
        while main.lock().unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let store = Session::new(db).unwrap();
        let tools = RawValue::from_string("[]".into()).unwrap();
        let mut login = super::super::auth::Token("t".into());
        aside(&side, &mut login, &store, "ann", "btw", "gpt-test", None, "Work.", &[], &tools, "s1", &|| false, Duration::from_secs(5)).unwrap_err()
    });
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
    assert!(matches!(refused.join().unwrap(), Error::PlanRefused { limited: true, .. }));
    assert_eq!((asked.lock().unwrap().len(), got.lock().unwrap().len()), (1, 1), "no try after the wait");
    let end = r.events.iter().find_map(|e| if let AgentEvent::TurnEnd { is_error: true, error, .. } = e { Some(error) } else { None });
    assert!(end.is_some_and(|e| e.contains(super::super::USAGE_LIMIT)), "{end:?}");
    // the hold is kept as the request's end, with the one try it made
    assert!(requests(&store).iter().any(|r| r.contains("turn") && r.contains("subscription_sharing_usage_limit_exceeded | 1")), "{:?}", requests(&store));
}

#[test]
fn a_side_question_the_usage_limit_refuses_holds_the_turn_s_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let db = stoolap::Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    // a refusal from before the turn began holds nothing: Retry began it
    let none = responses::Usage::default();
    let old = store::Request { name: "ann", session: "s1", turn: 0, seq: 0, kind: "btw", model: "gpt-test", effort: None };
    let ended = store::Ended { usage: &none, status: Some(429), error: Some(super::super::USAGE_LIMIT), tries: 1, ms: 1 };
    store.request_add(&old, &ended).unwrap();
    let body = r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"m"}}"#;
    let limit = format!("HTTP/1.1 429 No\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let (side, asked) = server(vec![Some(limit)]);
    let post = calls("c1", "post", serde_json::json!({"kind": "answer", "body": "it builds"}));
    let (url, got) = server(vec![Some(post), Some(answer("ok"))]);
    // while the turn runs its call, a side question on its own thread
    // and its own store is refused with the plan's usage limit
    let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |e| {
        if matches!(e, AgentEvent::ToolUse { .. }) {
            let (side, db) = (side.clone(), db.clone());
            std::thread::spawn(move || {
                let store = Session::new(db).unwrap();
                let tools = RawValue::from_string("[]".into()).unwrap();
                let mut login = super::super::auth::Token("t".into());
                aside(&side, &mut login, &store, "ann", "btw", "gpt-test", None, "Work.", &[], &tools, "s1", &|| false, Duration::from_secs(5)).unwrap_err()
            })
            .join()
            .unwrap();
        }
    });
    assert_eq!(r.ran, ["post"]);
    assert_eq!((asked.lock().unwrap().len(), got.lock().unwrap().len()), (1, 1), "the call's output is not sent");
    let end = r.events.iter().find_map(|e| if let AgentEvent::TurnEnd { is_error: true, error, .. } = e { Some(error) } else { None });
    assert!(end.is_some_and(|e| e.contains(super::super::USAGE_LIMIT) && e.contains(super::super::MANAGE_USAGE)), "{end:?}");
    // the old refusal, the main POST and the side one; the held request
    // is not counted
    assert_eq!(store.requests_in("s1", 0).unwrap().1[0], 3);
}

#[test]
fn a_side_refusal_while_login_waits_prevents_the_main_post() {
    struct Wait<F>(Option<F>);
    impl<F: FnOnce() + Send> Login for Wait<F> {
        fn access(&mut self, _: &AtomicBool) -> Result<String, super::super::auth::Failure> {
            self.0.take().unwrap()();
            Ok("signed-in".into())
        }
        fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, super::super::auth::Failure> {
            Ok(false)
        }
    }
    let db = stoolap::Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let (url, sent) = server(vec![Some(answer("must not be sent"))]);
    let body = r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}"#;
    let limit = format!("HTTP/1.1 429 No\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let (side, asked) = server(vec![Some(limit)]);
    let mut login = Wait(Some(move || {
        // The side question finishes before the fake sign-in returns.
        let store = Session::new(db).unwrap();
        let tools = RawValue::from_string("[]".into()).unwrap();
        let mut token = super::super::auth::Token("side-token".into());
        assert!(matches!(
            aside(&side, &mut token, &store, "ann", "btw", "gpt-test", None, "Work.", &[], &tools, "s1", &|| false, Duration::from_secs(5)),
            Err(Error::PlanRefused { limited: true, .. })
        ));
    }));
    let mut tried = Tried::default();
    let held = || store.side_refused("s1", super::super::USAGE_LIMIT, 0).unwrap();
    assert!(!held());
    let got = send(&url, &mut login, "s1", b"{}", &AtomicBool::new(false), &held, true, &mut tried, |_| {});
    assert!(matches!(got, Err(Error::Status(429, _))));
    assert_eq!((asked.lock().unwrap().len(), sent.lock().unwrap().len(), tried.tries), (1, 0, 0));
}

/// A sign-in that cannot give a token.
struct NoSignIn;

impl Login for NoSignIn {
    fn access(&mut self, _: &AtomicBool) -> Result<String, super::super::auth::Failure> {
        Err("signed out".into())
    }
    fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, super::super::auth::Failure> {
        Ok(false)
    }
}

#[test]
fn a_stop_after_a_post_is_kept_but_a_failed_sign_in_before_a_post_is_not() {
    let store = db();
    let body = r#"{"error":{"code":"server_is_overloaded","message":"busy"}}"#;
    let busy = format!("HTTP/1.1 503 Busy\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let (url, got) = server(vec![Some(busy)]);
    let stop = AtomicBool::new(false);
    let mut login = super::super::auth::Token("t".into());
    let mut m = Member {
        url: &url,
        login: &mut login,
        name: "ann",
        session: "s1".into(),
        history_route: Route::Plan,
        dir: Path::new("."),
        data: Path::new("."),
        store: &store,
        tools: &mut NoTools(Vec::new()),
        instructions: &mut "Work.".to_owned(),
        specs: &mut specs(&[], true, false),
        fresh: &|_, mcp| ("Work.".to_owned(), specs(mcp, true, false)),
        web_ok: &mut false,
        no_images: &mut None,
        rejected_images: &mut RejectedImages::default(),
        efforts: &mut Efforts::default(),
        mcp: None,
        answers: &channel().1,
        stop: &stop,
        live: &Live::default(),
        context: 0,
        estimate: 0,
        auto: true,
        turn: 7,
        seq: 0,
        unrecorded: (0, String::new()),
        refusal: None,
        retry: TurnRetry::Never,
        status: None,
    };
    let set = Settings { model: "gpt-test", effort: None, mode: "auto", window: None, speed: None };
    // /stop while it waits to try the 503 again: one POST, its status, stopped
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            stop.store(true, Ordering::Relaxed);
        });
        assert!(matches!(m.request("turn", &set, b"{}", |_| {}), (Err(Error::Stopped), _, _)));
    });
    assert_eq!(got.lock().unwrap().len(), 1);
    assert_eq!(requests(&store), ["ann | s1 | 0 | turn | gpt-test | NULL | 0 | 0 | 0 | 0 | 503 | stopped | 1"]);
    // a sign-in that fails before any POST: no try, no status
    let store = db();
    let (stop, mut login) = (AtomicBool::new(false), NoSignIn);
    m.store = &store;
    m.stop = &stop;
    m.login = &mut login;
    assert!(matches!(m.request("turn", &set, b"{}", |_| {}), (Err(Error::Failed(_)), None, _)));
    assert!(requests(&store).is_empty());
}

/// A background command waits on the mode and the card as a foreground
/// one: plan refuses it, default asks with a card that says it runs in
/// the background and how long it may; refused, no job starts.
#[test]
fn a_background_command_is_refused_and_asked_as_in_the_foreground() {
    for mode in ["plan", "default"] {
        let dir = tempfile::tempdir().unwrap();
        let (tx, jobs_told) = channel();
        let live = Live::default();
        let _ = live.jobs.set(crate::harness::native::jobs::Jobs::new(0, tx, db(), "s1", Some(dir.path().to_path_buf())));
        let job = serde_json::json!({"command": "touch made", "run_in_background": true});
        let (url, got) = server(vec![Some(calls("c1", "shell", job)), Some(answer("ok"))]);
        let mut card = None;
        turn_on(Vec::new(), true, &url, dir.path(), &db(), mode, &AtomicBool::new(false), &live, |e| {
            if let AgentEvent::Ask { input, .. } = e {
                card = Some(input.clone());
            }
        });
        let expected = (mode == "default").then(|| serde_json::json!({"command": "touch made", "run_in_background": true, "timeout": 1_800_000}));
        assert_eq!(card, expected, "{mode}");
        let input = got.lock().unwrap()[1]["input"].clone();
        let output = input.as_array().unwrap().iter().find(|i| i["type"] == "function_call_output").unwrap()["output"].as_str().unwrap().to_owned();
        assert!(output.starts_with("shell refused"), "{mode}: {output}");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!dir.path().join("made").exists(), "{mode}: the command ran");
        assert!(jobs_told.try_recv().is_err(), "{mode}: a job started");
    }
}
