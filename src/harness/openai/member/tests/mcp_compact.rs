use super::*;
use crate::harness::openai::turn::tests::{answer, calls, output, server};
use crate::mcp::fake::{echo, recorded, serve};
use crate::mcp_config;
use serde_json::json;

const FIXTURE: &str = "mcp__fixture__fixture_echo";

struct Fixture {
    own: Own,
    items: Vec<Box<RawValue>>,
    db: stoolap::Database,
    work: tempfile::TempDir,
    mcp: PathBuf,
}

impl Fixture {
    fn new(url: &str) -> Self {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db.clone()).unwrap();
        let specs = tools_with(true, false, &[], false, false, false, false);
        store.prompt_set("s1", "Work.", Some(specs.get())).unwrap();
        store.items_add("s1", &[item(&json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Earlier."}]}))]).unwrap();
        let work = tempfile::tempdir().unwrap();
        let mcp = work.path().join("mcp");
        let (mut own, items) = own_of(url, None, db.clone(), Box::new(auth::Token("sk-test".into())), "s1", work.path(), &mpsc::channel().0);
        own.mcp = Some(mcp.clone());
        Self { own, items, db, work, mcp }
    }

    fn run(&mut self, text: Option<&str>, stop: &AtomicBool) -> Vec<AgentEvent> {
        let set = Settings { model: "gpt-test", effort: None, mode: "auto", window: None };
        let (tx, rx) = mpsc::channel();
        let mut events = Vec::new();
        turn(&mut self.own, (text, None, None), &[], &set, &mut self.items, &rx, stop, &mut |event| {
            if let AgentEvent::McpAsk { request_id, .. } = &event {
                tx.send(Answered { id: request_id.clone(), refused: None, always: false }).unwrap();
            }
            events.push(event);
        });
        events
    }

    fn reopen(&mut self) {
        let (mut own, items) =
            own_of(&self.own.url, None, self.db.clone(), Box::new(auth::Token("sk-test".into())), "s1", self.work.path(), &mpsc::channel().0);
        own.mcp = Some(self.mcp.clone());
        (self.own, self.items) = (own, items);
    }
}

fn offered(body: &Value) -> Vec<Value> {
    super::super::super::turn::mcp_specs(&serde_json::value::to_raw_value(&body["tools"]).unwrap())
}

#[test]
fn compaction_refreshes_only_approved_mcp_tools_and_pairs_the_call_once() {
    let (url, got) = server(vec![
        Some(answer("before")),
        Some(answer("empty summary")),
        Some(answer("add summary")),
        Some(calls("echo", FIXTURE, json!({"text":"hello"}))),
        Some(answer("called")),
        Some(answer("remove summary")),
        Some(answer("after")),
    ]);
    let mut f = Fixture::new(&url);
    let (mcp_url, log) = serve(recorded("call_json"));
    let running = AtomicBool::new(false);
    f.run(Some("before"), &running);
    f.run(None, &running);
    assert!(log.lock().unwrap().is_empty());
    mcp_config::save(&f.mcp, "fixture", &mcp_url, None, &[echo()]).unwrap();
    let events = f.run(None, &running);
    assert!(events.iter().any(|e| matches!(e, AgentEvent::CompactedTools(names) if names == &[FIXTURE])));
    f.run(Some("call the tool"), &running);
    mcp_config::remove(&f.mcp, "fixture").unwrap();
    let events = f.run(None, &running);
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::CompactedTools(_))));
    f.run(Some("removed"), &running);
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 7);
    assert_eq!(offered(&got[0]), offered(&got[1]));
    for index in [0, 1, 2, 6] {
        assert!(offered(&got[index]).is_empty(), "request {index}");
    }
    for index in 3..=5 {
        assert_eq!(offered(&got[index])[0]["name"], FIXTURE);
    }
    for index in [4, 5] {
        let input = got[index]["input"].as_array().unwrap();
        assert_eq!(input.iter().filter(|i| i["type"] == "function_call" && i["call_id"] == "echo").count(), 1);
        assert_eq!(input.iter().filter(|i| i["type"] == "function_call_output" && i["call_id"] == "echo").count(), 1);
        assert_eq!(output(&got[index], "echo"), format!("{}hello", crate::mcp_tools::OUTPUT_HEAD));
    }
    assert_eq!(log.lock().unwrap().iter().filter(|r| r.json()["method"] == "tools/call").count(), 1);
    assert_eq!(f.own.store.prompt_of("s1").unwrap().unwrap().1.as_deref(), Some(f.own.specs.get()));
}

#[test]
fn a_service_refusal_keeps_mcp_out_after_restart_and_a_later_compaction() {
    let why = json!({"error":{"message":format!("Invalid schema for function '{FIXTURE}'.")}}).to_string();
    let refused = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{why}", why.len());
    let (url, got) = server(vec![Some(answer("summary")), Some(refused), Some(answer("second summary")), Some(answer("after"))]);
    let mut f = Fixture::new(&url);
    let (mcp_url, log) = serve(recorded("call_json"));
    mcp_config::save(&f.mcp, "fixture", &mcp_url, None, &[echo()]).unwrap();
    assert!(!f.own.store.mcp_refused("s1").unwrap());
    let running = AtomicBool::new(false);
    f.run(None, &running);
    let refusal = f.run(Some("try the list"), &running);
    assert!(refusal.iter().any(|e| matches!(e, AgentEvent::TurnEnd { error, .. } if error.ends_with("This session goes on without MCP tools."))));
    assert!(f.own.store.mcp_refused("s1").unwrap());
    let reply = reply_id(&f.items).unwrap();
    fork(&f.own.store, "s1", &reply, || "rewound".into()).unwrap();
    assert!(f.own.store.mcp_refused("rewound").unwrap());
    let before = log.lock().unwrap().len();
    f.reopen();
    f.run(None, &running);
    f.run(Some("go on"), &running);
    assert_eq!(log.lock().unwrap().len(), before);
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 4);
    assert_eq!(offered(&got[1])[0]["name"], FIXTURE);
    assert!(offered(&got[2]).is_empty() && offered(&got[3]).is_empty());
    assert!(f.own.store.mcp_refused("s1").unwrap());
}

#[test]
fn an_unavailable_mcp_server_does_not_block_the_summary_or_the_native_upgrade() {
    let (url, _) = server(vec![Some(answer("summary"))]);
    let mut f = Fixture::new(&url);
    let (mcp_url, _) = serve(|_| Some(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec()));
    mcp_config::save(&f.mcp, "fixture", &mcp_url, None, &[echo()]).unwrap();
    let old = tools_with(true, false, &[super::super::super::turn::mcp_spec(FIXTURE, &echo())], false, false, false, false);
    f.own.store.prompt_set("s1", "Work.", Some(old.get())).unwrap();
    f.reopen();
    let events = f.run(None, &AtomicBool::new(false));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Compacted { .. })));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Text(note) if note.contains("Run /compact"))));
    assert!(has_function(&f.own.specs, "job_status"));
    assert!(super::super::super::turn::mcp_specs(&f.own.specs).is_empty());
    assert!(!f.own.store.mcp_refused("s1").unwrap());
}

#[test]
fn stop_during_mcp_discovery_keeps_the_old_list_and_items() {
    let (url, _) = server(vec![Some(answer("summary"))]);
    let mut f = Fixture::new(&url);
    let stop = Arc::new(AtomicBool::new(false));
    let during = stop.clone();
    let (mcp_url, got) = serve(move |_| {
        during.store(true, Ordering::Release);
        None
    });
    mcp_config::save(&f.mcp, "fixture", &mcp_url, None, &[echo()]).unwrap();
    let old = f.own.store.prompt_of("s1").unwrap();
    let old_items = f.items.iter().map(|item| item.get().to_owned()).collect::<Vec<_>>();
    let start = Instant::now();
    let events = f.run(None, &stop);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(got.lock().unwrap().len(), 1);
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::Compacted { .. } | AgentEvent::CompactedTools(_) | AgentEvent::McpNotice(_))));
    assert_eq!(f.own.store.prompt_of("s1").unwrap(), old);
    assert_eq!(f.items.iter().map(|item| item.get()).collect::<Vec<_>>(), old_items);
    f.reopen();
    assert_eq!(f.items.iter().map(|item| item.get()).collect::<Vec<_>>(), old_items);
}
