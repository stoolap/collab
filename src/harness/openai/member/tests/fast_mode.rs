use super::*;
use crate::harness::Speed;
use crate::harness::openai::turn::{
    Pace, aside,
    tests::{answer, server_on},
};

const FAST: &str = r#""service_tier":"priority","#;
const ULTRA: &str = r#""service_tier":"ultrafast","#;

/// `answer`, by a service that says the tier it answered at.
fn answer_at(tier: &str, text: &str) -> String {
    answer(text).replacen(r#""usage":{"#, &format!(r#""service_tier":"{tier}","usage":{{"#), 1)
}

/// The bodies of a turn, a guess, a compaction and three more turns; with
/// `modes`, the speed changes between them.
fn requests(modes: bool) -> (Vec<String>, stoolap::Database) {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let said = [
        answer_at("default", "one"),
        answer_at("priority", "two"),
        answer("go on"),
        answer_at("priority", "the work so far"),
        // the service answered at another speed than the one asked for
        answer_at("default", "three"),
        answer("four"),
        answer("five"),
    ];
    let (url, got) = server_on(said.into_iter().map(Some).collect(), true);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
    drop(go);
    let speed = |n: &mut OpenAi, speed| {
        if modes {
            n.set_speed(speed).unwrap();
        }
    };
    let ends = |wait| assert_eq!(turn_and_next(&events, wait).0.last().map(String::as_str), Some("end: false "));
    n.send("one", &NO_MODEL).unwrap();
    ends(Duration::ZERO);
    speed(&mut n, Some(Speed::Fast));
    n.send("two", &FROM_ROBIN).unwrap();
    ends(Duration::from_secs(5));
    n.compact().unwrap();
    ends(Duration::ZERO);
    n.send("three", &NO_MODEL).unwrap();
    ends(Duration::ZERO);
    speed(&mut n, Some(Speed::Ultrafast));
    n.send("four", &NO_MODEL).unwrap();
    ends(Duration::ZERO);
    speed(&mut n, None);
    n.send("five", &NO_MODEL).unwrap();
    ends(Duration::ZERO);
    let bodies = got.lock().unwrap().iter().map(|r| r["_raw"].as_str().unwrap().to_owned()).collect();
    (bodies, db)
}

/// Only `service_tier` comes and goes with the mode: the instructions, the
/// tools, the earlier items and the cache key are the bytes of a member that
/// never had one.
#[test]
fn a_fast_mode_changes_one_field_of_each_request_and_the_row_keeps_the_tier() {
    let (plain, db) = requests(false);
    assert!(plain.iter().all(|body| !body.contains("service_tier")));
    let tiers = |db: &stoolap::Database| {
        let mut rows = db.query("SELECT kind, tier FROM openai_requests ORDER BY id", ()).unwrap();
        let mut got = Vec::new();
        while rows.advance() {
            let word = |i| rows.current_row().get(i).and_then(|v| v.as_str()).map(str::to_owned);
            got.push((word(0).unwrap(), word(1)));
        }
        got
    };
    // asked for none: what the service said, which is the standard one, or
    // on "priority" that it was not asked for
    assert_eq!(tiers(&db)[0].1, None);

    let (moded, db) = requests(true);
    let field = [None, Some(FAST), Some(FAST), Some(FAST), Some(FAST), Some(ULTRA), None];
    assert_eq!((plain.len(), moded.len()), (field.len(), field.len()));
    for ((plain, moded), field) in plain.iter().zip(&moded).zip(field) {
        match field {
            Some(field) => {
                assert_eq!(moded.matches(field).count(), 1, "{moded}");
                assert_eq!(&moded.replacen(field, "", 1), plain);
            }
            None => assert_eq!(moded, plain),
        }
    }
    let kept = tiers(&db);
    let ultra = crate::openai_accounting::Tier::named("ultrafast").sent_at(chrono::Utc::now()).kept();
    let want = [("turn", None), ("turn", Some("fast")), ("suggest", Some("fast")), ("compact", Some("fast")), ("turn", None), ("turn", ultra), ("turn", None)];
    assert_eq!(kept.iter().map(|(kind, tier)| (kind.as_str(), tier.as_deref())).collect::<Vec<_>>(), want);
}

/// A side question goes at the member's speed.
#[test]
fn a_fast_mode_side_question_asks_for_the_tier() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let (url, got) = server_on(vec![Some(answer("yes")), Some(answer("yes"))], true);
    let items = [item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "why?"}]}))];
    let specs = tools(true, false);
    for speed in [None, Some(Speed::Fast)] {
        let pace = Pace { effort: Some("low"), speed };
        let login = &mut auth::Token("t".into());
        aside(&url, login, &store, "ann", "btw", "gpt-test", pace, "Work.", &items, &specs, "s1", &|| false, Duration::from_secs(5)).unwrap();
    }
    let got = got.lock().unwrap();
    let body = |i: usize| got[i]["_raw"].as_str().unwrap();
    assert!(!body(0).contains("service_tier"));
    assert_eq!(body(1).replacen(FAST, "", 1), body(0));
}

/// The mode set while a request waits: `/stop` still cuts that request at
/// once, and the next one has the mode.
#[test]
fn a_fast_mode_set_during_a_turn_waits_for_the_next_and_stop_still_cuts_it() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let (url, got) = server_on(vec![None, Some(answer("ok"))], true);
    let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
    drop(go);
    n.send("one", &NO_MODEL).unwrap();
    asked(&got, 1);
    n.set_speed(Some(Speed::Fast)).unwrap();
    let start = Instant::now();
    n.interrupt().unwrap();
    turn_and_next(&events, Duration::ZERO);
    assert!(start.elapsed() < Duration::from_secs(5), "/stop cut the wait");
    n.send("two", &NO_MODEL).unwrap();
    turn_and_next(&events, Duration::ZERO);
    let got = got.lock().unwrap();
    let has = |i: usize| got[i]["_raw"].as_str().unwrap().contains(FAST);
    assert_eq!((got.len(), has(0), has(1)), (2, false, true));
}
