//! An effort change on a model that takes `configuration_update`: one item
//! at the conversation's end, with the request's own effort unchanged.

use super::*;
use crate::harness::openai::models;
use crate::harness::openai::turn::{
    aside,
    tests::{answer, calls, server_on},
};

const SOL: &str = "gpt-6.2-sol";
const ASTRA: &str = "gpt-6.3-astra";
const LUNA: &str = "gpt-6-luna";

/// A member whose plan lists SOL and ASTRA, which take updates, and LUNA,
/// which does not; it starts again on what the store keeps.
struct Fixture {
    own: Own,
    items: Vec<Box<RawValue>>,
    db: stoolap::Database,
    home: tempfile::TempDir,
    got: Arc<Mutex<Vec<Value>>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        models::HOME.set(None);
    }
}

impl Fixture {
    fn new(answers: &[String]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let list = [(SOL, true), (ASTRA, true), (LUNA, false)].map(|(slug, effort_updates)| models::Model {
            slug: slug.into(),
            display_name: slug.into(),
            window: None,
            priority: None,
            tiers: None,
            effort_updates: Some(effort_updates),
        });
        std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&list).unwrap()).unwrap();
        models::HOME.set(Some(home.path().to_owned()));
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db.clone()).unwrap();
        store.prompt_set("s1", "Work.", Some(tools(true, false).get())).unwrap();
        let (url, got) = server_on(answers.iter().cloned().map(Some).collect(), true);
        let (own, items) = own_of(&url, None, db.clone(), Box::new(auth::Token("sk-test".into())), "s1", home.path(), &mpsc::channel().0);
        Self { own, items, db, home, got }
    }

    /// A turn on `text`, or a /compact; `on` sees each event, with how many
    /// requests went before it.
    fn run_with(&mut self, model: &str, effort: Option<&str>, text: Option<&str>, on: impl Fn(&Live, usize)) -> Vec<AgentEvent> {
        let set = Settings { model, effort, mode: "auto", window: None, speed: None };
        let (_tx, rx) = mpsc::channel();
        let (live, got, mut events) = (self.own.live.clone(), self.got.clone(), Vec::new());
        turn(&mut self.own, (text, None, None), &[], &set, &mut self.items, &rx, &AtomicBool::new(false), &mut |event| {
            on(&live, got.lock().unwrap().len());
            events.push(event);
        });
        events
    }

    fn run(&mut self, model: &str, effort: Option<&str>, text: Option<&str>) {
        let events = self.run_with(model, effort, text, |_, _| {});
        assert!(matches!(events.last(), Some(AgentEvent::TurnEnd { is_error: false, .. })), "{text:?}");
    }

    fn restart(&mut self) {
        (self.own, self.items) =
            own_of(&self.own.url, None, self.db.clone(), Box::new(auth::Token("sk-test".into())), "s1", self.home.path(), &mpsc::channel().0);
    }

    /// Each request so far: its own effort, and the levels of its updates.
    fn sent(&self) -> Vec<String> {
        let word = |v: &Value| v.as_str().unwrap_or("-").to_owned();
        let got = self.got.lock().unwrap();
        got.iter()
            .map(|r| {
                let updates = r["input"].as_array().unwrap().iter().filter(|i| i["type"] == "configuration_update");
                std::iter::once(word(&r["reasoning"]["effort"])).chain(updates.map(|i| word(&i["reasoning"]["effort"]))).collect::<Vec<_>>().join(" ")
            })
            .collect()
    }

    /// The bytes of request `n` from its start to its last item.
    fn prefix(&self, n: usize) -> String {
        self.got.lock().unwrap()[n]["_raw"].as_str().unwrap().split_once(r#"],"tools":"#).unwrap().0.to_owned()
    }

    /// The efforts kept in openai_requests.
    fn rows(&self) -> Vec<String> {
        let rows = self.db.query("SELECT effort FROM openai_requests ORDER BY id", ()).unwrap();
        rows.map(|r| r.unwrap().get::<Option<String>>(0).unwrap().unwrap_or("-".into())).collect()
    }
}

fn said(n: usize) -> Vec<String> {
    (0..n).map(|i| answer(&format!("answer {i}"))).collect()
}

/// `answer`, by a service that says the effort it answered at.
fn answer_at(effort: &str) -> String {
    answer("ok").replacen(r#""usage":{"#, &format!(r#""reasoning":{{"effort":"{effort}","summary":null}},"usage":{{"#), 1)
}

#[test]
fn an_effort_change_is_one_item_at_the_end_also_after_a_restart() {
    let mut f = Fixture::new(&said(6));
    f.run(SOL, Some("low"), Some("one"));
    f.run(SOL, Some("high"), Some("two"));
    f.run(SOL, Some("high"), Some("three"));
    f.restart();
    f.run(SOL, Some("high"), Some("four"));
    f.run(SOL, Some("low"), Some("five"));
    assert_eq!(f.sent(), ["low", "low high", "low high", "low high", "low high low"]);
    assert_eq!(f.rows(), ["low", "high", "high", "high", "low"]);
    for n in 1..5 {
        assert!(f.prefix(n).starts_with(&f.prefix(n - 1)), "request {n} keeps the bytes before it");
    }
    let got = f.got.lock().unwrap();
    let input = got[1]["input"].as_array().unwrap();
    assert_eq!(input.last().unwrap(), &serde_json::json!({"type": "configuration_update", "reasoning": {"effort": "high"}}));
    assert_eq!(input[input.len() - 2]["content"][0]["text"], "two", "after the accepted input");
}

#[test]
fn an_effort_set_during_a_turn_is_in_its_next_request() {
    let mut f = Fixture::new(&[calls("c1", "query", serde_json::json!({"sql": "SELECT 1"})), answer("ok"), answer("ok")]);
    let events = f.run_with(SOL, Some("low"), Some("one"), |live, sent| {
        if sent == 1 {
            live.set_effort(Some("high"));
        }
    });
    assert!(matches!(events.last(), Some(AgentEvent::TurnEnd { is_error: false, .. })));
    assert_eq!(f.sent(), ["low", "low high"]);
    let got = f.got.lock().unwrap();
    assert_eq!(got[1]["input"].as_array().unwrap().iter().rev().nth(1).unwrap()["type"], "function_call_output");
}

#[test]
fn a_compaction_makes_the_new_effort_the_requests_own() {
    let mut f = Fixture::new(&said(5));
    f.run(SOL, Some("low"), Some("one"));
    f.run(SOL, Some("high"), Some("two"));
    f.run(SOL, Some("high"), None);
    f.run(SOL, Some("high"), Some("three"));
    f.restart();
    f.run(SOL, Some("high"), Some("four"));
    // the compaction itself is served by the cache of the turns before it
    assert_eq!(f.sent(), ["low", "low high", "low high", "high", "high"]);
    assert_eq!(f.rows(), ["low", "high", "high", "high", "high"]);
}

/// Two changes with no request between them are one item, and one that is
/// sent stays in each later request.
#[test]
fn only_the_effort_a_request_starts_with_is_added() {
    let mut f = Fixture::new(&said(3));
    f.run(SOL, Some("low"), Some("one"));
    for effort in ["high", "xhigh", "medium"] {
        f.own.live.set_effort(Some(effort));
    }
    f.run(SOL, None, Some("two"));
    f.own.live.set_effort(Some("high"));
    f.own.live.set_effort(Some("medium"));
    f.run(SOL, None, Some("three"));
    assert_eq!(f.sent(), ["low", "low medium", "low medium"]);
}

/// A request that failed keeps its update; the next turn's comes after its
/// own message, so no two updates are neighbours.
#[test]
fn updates_are_never_neighbours_after_a_failed_request() {
    let refusal = "HTTP/1.1 400 No\r\ncontent-length: 2\r\n\r\n{}".to_owned();
    let mut f = Fixture::new(&[answer("ok"), refusal, answer("ok")]);
    f.run(SOL, Some("low"), Some("one"));
    assert!(matches!(f.run_with(SOL, Some("high"), Some("two"), |_, _| {}).last(), Some(AgentEvent::TurnEnd { is_error: true, .. })));
    f.run(SOL, Some("xhigh"), Some("three"));
    assert_eq!(f.sent(), ["low", "low high", "low high xhigh"]);
    let got = f.got.lock().unwrap();
    let kinds: Vec<_> = got[2]["input"].as_array().unwrap().iter().rev().take(4).map(|i| i["type"].as_str().unwrap().to_owned()).collect();
    assert_eq!(kinds, ["configuration_update", "message", "configuration_update", "message"]);
}

/// A member with no effort sends none. Back from a change, the level the
/// service said for such a request is named; `medium` when it never said.
#[test]
fn the_default_comes_back_as_the_level_the_service_said() {
    let mut f = Fixture::new(&[answer_at("low"), answer_at("high"), answer_at("low"), answer_at("low"), answer_at("low")]);
    f.run(SOL, None, Some("one"));
    f.restart();
    f.run(SOL, Some("high"), Some("two"));
    f.run(SOL, None, Some("three"));
    f.run(SOL, None, Some("four"));
    f.run(SOL, Some("low"), Some("five"));
    assert_eq!(f.sent(), ["-", "- high", "- high low", "- high low", "- high low"]);
    assert_eq!(f.rows(), ["-", "high", "low", "low", "low"]);
    drop(f);

    let mut f = Fixture::new(&[answer_at("high"), answer_at("medium")]);
    f.run(SOL, Some("high"), Some("one"));
    f.run(SOL, None, Some("two"));
    assert_eq!(f.sent(), ["high", "high medium"]);
}

/// The level the service said is that model's: another one's first request
/// with no effort says its own.
#[test]
fn the_learned_default_goes_with_a_model_change() {
    let mut f = Fixture::new(&[answer_at("low"), answer_at("high"), answer_at("low"), answer_at("high")]);
    f.run(SOL, None, Some("one"));
    assert_eq!(f.own.store.effort_pin("s1").unwrap().as_deref(), Some("gpt-6.2-sol - low"));
    f.run(ASTRA, None, Some("two"));
    assert_eq!(f.own.store.effort_pin("s1").unwrap().as_deref(), Some("gpt-6.3-astra - high"));
    f.run(ASTRA, Some("low"), Some("three"));
    f.run(ASTRA, None, Some("four"));
    assert_eq!(f.sent(), ["-", "-", "- low", "- low high"]);
    drop(f);

    // never said for the new model: not the old one's
    let mut f = Fixture::new(&[answer_at("low"), answer_at("high"), answer_at("medium")]);
    f.run(SOL, None, Some("one"));
    f.run(ASTRA, Some("high"), Some("two"));
    f.run(ASTRA, None, Some("three"));
    assert_eq!(f.sent(), ["-", "high", "high medium"]);
}

/// After /rewind the effort in force is the kept items' own: an update
/// after the reply is not copied, and the next request adds one only when
/// the member's effort differs from what is left.
#[test]
fn a_rewind_reads_the_effort_from_the_items_left() {
    for (effort, sent) in [("low", "low"), ("high", "low high")] {
        let mut f = Fixture::new(&said(3));
        f.run(SOL, Some("low"), Some("one"));
        let reply = reply_id(&f.items).unwrap();
        // in the reply's own row
        f.own.store.items_add("s1", &[store::effort_item("high")]).unwrap();
        f.restart();
        f.run(SOL, Some("high"), Some("two"));
        assert_eq!(f.sent(), ["low", "low high"]);
        let (session, items, gone) = fork(&f.own.store, "s1", &reply, || "s2".into()).unwrap();
        assert!(gone.is_none() && !items.iter().any(|i| store::effort_of(i).is_some()));
        (f.own, f.items) = own_of(&f.own.url, None, f.db.clone(), Box::new(auth::Token("sk-test".into())), &session, f.home.path(), &mpsc::channel().0);
        assert_eq!(f.items.len(), items.len());
        f.run(SOL, Some(effort), Some("again"));
        assert_eq!(f.sent()[2], sent);
    }
}

#[test]
fn another_model_gets_the_effort_in_the_request_and_no_update() {
    let mut f = Fixture::new(&said(6));
    f.run(LUNA, Some("low"), Some("one"));
    f.run(LUNA, Some("high"), Some("two"));
    assert_eq!(f.sent(), ["low", "high"]);
    assert_eq!(f.own.store.effort_pin("s1").unwrap(), None);
    f.run(SOL, Some("high"), Some("three"));
    f.run(SOL, Some("low"), Some("four"));
    f.run(LUNA, Some("max"), Some("five"));
    f.run(SOL, Some("low"), Some("six"));
    assert_eq!(f.sent()[2..], ["high", "high low", "max", "high low"]);
    assert!(f.prefix(5).starts_with(&f.prefix(3)), "back on the model, its prefix is as it was");
}

#[test]
fn a_refused_update_is_left_out_for_the_run() {
    let body = r#"{"error":{"message":"Invalid value: 'configuration_update'.","type":"invalid_request_error","param":"input[3]","code":"invalid_value"}}"#;
    let refusal = format!("HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    let mut f = Fixture::new(&[answer("ok"), refusal.clone(), answer("ok"), answer("ok"), answer("ok")]);
    f.run(SOL, Some("low"), Some("one"));
    f.run(SOL, Some("high"), Some("two"));
    f.run(SOL, Some("xhigh"), Some("three"));
    assert_eq!(f.sent(), ["low", "low high", "high", "xhigh"]);
    let ask = side(&f, "xhigh");
    assert_eq!((ask, f.sent().last().unwrap().as_str()), (true, "xhigh"));
    drop(f);

    // a refusal with no update in the request is an error, sent once
    let mut f = Fixture::new(&[refusal]);
    let events = f.run_with(LUNA, Some("low"), Some("one"), |_, _| {});
    assert!(matches!(events.last(), Some(AgentEvent::TurnEnd { is_error: true, .. })));
    assert_eq!(f.sent(), ["low"]);
}

/// The retry after a refusal, and each request after it in the turn, go at
/// the effort set last, not at the one the turn began with.
#[test]
fn an_effort_set_during_a_turn_stays_after_its_update_is_refused() {
    let body = r#"{"error":{"message":"Invalid value: 'configuration_update'.","type":"invalid_request_error"}}"#;
    let refusal = format!("HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    let tool = |id: &str| calls(id, "query", serde_json::json!({"sql": "SELECT 1"}));
    let mut f = Fixture::new(&[tool("c1"), refusal, tool("c2"), answer("ok"), answer("ok")]);
    let events = f.run_with(SOL, Some("low"), Some("one"), |live, sent| match sent {
        1 => live.set_effort(Some("high")),
        3 => live.set_effort(Some("xhigh")),
        _ => {}
    });
    assert!(matches!(events.last(), Some(AgentEvent::TurnEnd { is_error: false, .. })));
    assert_eq!(f.sent(), ["low", "low high", "high", "xhigh"]);
    // a compaction too: the turn's settings still say low
    f.run(SOL, Some("low"), None);
    assert_eq!(f.sent()[4], "xhigh");
    assert_eq!(f.rows(), ["low", "high", "high", "xhigh", "xhigh"]);
}

/// The billed API, whose listing says nothing of updates: codex's own list
/// decides, and a refusal is read from the body the error does not show.
#[test]
fn the_billed_api_takes_an_effort_update_and_can_refuse_it() {
    let body = r#"{"error":{"message":"'configuration_update' is not supported.","type":"invalid_request_error"}}"#;
    let refusal = format!("HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    let mut f = Fixture::new(&[answer("ok"), answer("ok"), refusal, answer("ok")]);
    models::HOME.set(None);
    f.own.login.login = Ok(Box::new(crate::harness::openai::api_key::ApiKey::parse("sk-test".into()).unwrap()));
    f.run(SOL, Some("low"), Some("one"));
    f.run(SOL, Some("high"), Some("two"));
    f.run(SOL, Some("high"), Some("three"));
    assert_eq!(f.sent(), ["low", "low high", "low high", "high"]);
    assert!(!models::takes_effort_updates(LUNA, auth::Route::Api));
}

/// Asks a side question on the kept conversation; whether it was answered.
fn side(f: &Fixture, effort: &str) -> bool {
    let store = Session::new(f.db.clone()).unwrap();
    let ask = crate::harness::SideQuestion { session: "s1", active: false, last_reply: "", human: "robin", history: &[], question: "what now?" };
    let items = side_items(&store, &ask).unwrap();
    let mut login = auth::Token("sk-test".into());
    aside(&f.own.url, &mut login, &store, "ann", "btw", SOL, Some(effort), "Work.", &items, &f.own.specs, "s1", &|| false, Duration::from_secs(5)).is_ok()
}

#[test]
fn a_side_question_keeps_the_conversations_effort_and_prefix() {
    let mut f = Fixture::new(&said(3));
    f.run(SOL, Some("low"), Some("one"));
    f.run(SOL, Some("high"), Some("two"));
    assert!(side(&f, "high"));
    assert_eq!(f.sent(), ["low", "low high", "low high"]);
    assert_eq!(f.rows(), ["low", "high", "high"]);
    assert!(f.prefix(2).starts_with(&f.prefix(1)));
}

/// A member on `auto` claims a task and finishes it in one turn: the request
/// after the claim's reply runs at the task's effort. Sent back, its next
/// turn's first request does. No line is added to the conversation.
#[test]
fn a_claimed_tasks_effort_is_in_the_next_request_of_the_turn() {
    use crate::platform::paths::Paths;
    use crate::runtime::{hub::Hub, server::Local};
    let claim = calls("c1", "claim", serde_json::json!({"id": 1}));
    let mut f = Fixture::new(&[claim, answer("done"), answer("fixed")]);
    let paths = Paths::new(f.home.path().to_owned(), f.home.path().join("sock"));
    paths.make_data().unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    hub.write(|s| s.add_task(1, "work", "fay", None, Some("effort: high"))).unwrap();
    f.own.collab = Collab(Some(Local::join(hub.clone(), &paths, "ann").unwrap()));
    // the app's part: it tells the member's program, then lets the reply go
    hub.set_auto_effort(vec!["ann".into()]);
    let (tx, claims) = mpsc::channel::<crate::runtime::hub::Claimed>();
    hub.set_effort_claims(tx);
    let live = f.own.live.clone();
    let app = std::thread::spawn(move || {
        let claimed = claims.recv().unwrap();
        live.set_effort(hub.read(|s| s.member_effort(&claimed.member)).unwrap().map(|(_, effort)| effort));
        claimed.told.send(()).unwrap();
    });
    f.run(SOL, None, Some("one"));
    app.join().unwrap();
    f.run(SOL, Some("high"), Some("two"));
    assert_eq!(f.sent(), ["-", "- high", "- high"]);
    let got = f.got.lock().unwrap();
    let texts = got[2]["input"].as_array().unwrap().iter().filter(|i| i["role"] == "user").count();
    assert_eq!(texts, 2, "the two turns' own messages alone");
}

/// 0.8.0 reads and writes `openai_items (session, item)` with these
/// statements (src/store.rs at v0.8.0): it gets no update, finds the same
/// /rewind point, and 0.9.0 goes on after what it added.
#[test]
fn an_older_collab_reads_the_conversation_with_no_effort_update() {
    let mut f = Fixture::new(&said(3));
    f.run(SOL, Some("low"), Some("one"));
    f.run(SOL, Some("high"), Some("two"));
    let old: Vec<String> =
        f.db.query("SELECT item FROM openai_items WHERE session = $1 ORDER BY id", ("s1",)).unwrap().map(|r| r.unwrap().get::<String>(0).unwrap()).collect();
    assert_eq!((old.len(), f.items.len()), (4, 5));
    assert!(!old.iter().any(|i| i.contains("configuration_update")));
    let old: Vec<_> = old.into_iter().map(|i| RawValue::from_string(i).unwrap()).collect();
    let reply = reply_id(&f.items).unwrap();
    assert_eq!(reply_id(&old).unwrap(), reply);
    f.db.execute(
        "INSERT INTO openai_items (session, item) VALUES ($1, $2)",
        ("s1", r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"from 0.8.0"}]}"#),
    )
    .unwrap();
    f.restart();
    f.run(SOL, Some("high"), Some("three"));
    assert_eq!(f.sent(), ["low", "low high", "low high"]);
    assert!(f.prefix(2).starts_with(&f.prefix(1)));

    // the rewind keeps the update before the reply, and the pin
    let (_, items, gone) = fork(&f.own.store, "s1", &reply, || "s2".into()).unwrap();
    assert!(gone.is_none());
    assert_eq!(items.iter().filter_map(|i| store::effort_of(i)).collect::<Vec<_>>(), ["high"]);
    assert_eq!(f.own.store.effort_pin("s2").unwrap(), f.own.store.effort_pin("s1").unwrap());
    let mut kept = Vec::new();
    f.own.store.items_of("s2", &mut kept).unwrap();
    assert_eq!(kept.iter().map(|i| i.get()).collect::<Vec<_>>(), items.iter().map(|i| i.get()).collect::<Vec<_>>());
}
