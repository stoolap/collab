use super::*;

#[test]
fn completed_tools_without_a_duration_do_not_keep_counting() {
    use crate::runtime::member::{AgentEvent, ApiAttempt};
    let mut app = app();
    app.tern = true;
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    let first = app.entries.len();
    for (name, input) in [("WebSearch", serde_json::json!({"query": "lexer"})), ("WebFetch", serde_json::json!({"url": "https://example.invalid/lexer"}))] {
        app.agent_event(0, AgentEvent::RemoteTool { name: name.into(), input, timing: None });
    }
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Commit));
    for e in &mut app.entries[first..first + 2] {
        assert!(e.kind == Kind::Tool(ToolState::Ok) && e.took.is_none());
        e.since -= Duration::from_secs(3600);
    }
    assert!(app.runs[0].is_none() && app.tools.is_empty());

    let failed = app.entry("alice", Some(0), Kind::Tool(ToolState::Failed), "Bash ended".into(), String::new());
    let ended_ask = app.entry("alice", Some(0), Kind::Ask(AskState::Withdrawn), "Bash withdrawn".into(), String::new());
    let (_, now, lanes) = app.tape_lanes();
    let lane = lanes.iter().find(|lane| lane.key == "alice").unwrap();
    for ix in [first, first + 1, failed, ended_ask] {
        let span = lane.spans.iter().find(|span| span.key == ix).unwrap();
        assert_eq!(span.t1, Some(span.t0 + 1), "a finished {} still runs", span.label);
        if ix != ended_ask {
            let card = app.transcript_node(ix, false, false, true).to_json();
            assert!(["at", "age", "took"].iter().all(|p| card["p"].get(p).is_none()), "{card}");
        }
    }
    assert!(now - lane.spans.iter().find(|span| span.key == first).unwrap().t0 >= 3_599_000);
}

#[test]
fn an_observed_search_wait_is_shared_by_both_front_ends_but_not_saved() {
    use crate::runtime::member::ApiAttempt;
    let mut app = TerminalApp::new(app());
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    let i = app.entries.len();
    let end = Instant::now();
    let start = end - Duration::from_secs(3);
    app.agent_event(0, AgentEvent::RemoteTool { name: "WebSearch".into(), input: serde_json::json!({"query":"lexer"}), timing: Some((start, end)) });
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Commit));
    assert!(app.runs[0].is_none() && app.tools.is_empty() && app.agents[0].calls.is_empty());
    let span = |app: &App| {
        let (begin, now, lanes) = app.tape_lanes();
        let span = lanes.into_iter().find(|lane| lane.key == "alice").unwrap().spans.pop().unwrap();
        (span.t1.unwrap() - span.t0, now - begin)
    };
    let (width, timeline) = span(&app);
    assert_eq!(width, 3000);
    assert!(timeline >= 3000);
    let node = app.transcript_node(i, false, false, true).to_json();
    assert_eq!(node["p"]["took"], 3000);
    let (rows, _) = app.render_entry(&app.entries[i], false, false, 6, 80);
    assert!(rows[0].to_string().contains("WebSearch lexer · 3.0s"));

    app.keep().unwrap();
    app.entries.clear();
    assert!(app.restore());
    assert_eq!(span(&app).0, 1, "history falls back to a closed point");
    let i = app.entries.iter().position(|e| e.text.starts_with("WebSearch lexer")).unwrap();
    assert!(app.transcript_node(i, false, false, true).to_json()["p"].get("took").is_none());
    assert!(!app.render_entry(&app.entries[i], false, false, 6, 80).0[0].to_string().contains("3.0s"));
}

#[test]
fn the_tape_s_task_lanes_are_read_again_only_after_a_new_message() {
    let app = app();
    let tasks = |app: &App| app.tape_lanes().2.into_iter().filter(|l| !l.member).map(|l| l.key).collect::<Vec<_>>();
    app.hub.post(crate::runtime::hub::SYSTEM, "claim", "@ann claimed task 7: Lexer").unwrap();
    assert_eq!(tasks(&app), ["task 7"]);
    let kept = app.surface.flow_lanes.borrow().0;
    assert_eq!(tasks(&app), ["task 7"]);
    assert_eq!(app.surface.flow_lanes.borrow().0, kept);
    // the next notice is on the next frame
    app.hub.post(crate::runtime::hub::SYSTEM, "claim", "@bob claimed task 8: Parser").unwrap();
    assert_eq!(tasks(&app), ["task 7", "task 8"]);
    assert!(app.surface.flow_lanes.borrow().0 > kept);
}

#[test]
fn a_task_is_a_lane_of_its_stages_on_the_tape() {
    let n = |kind: &str, body: &str, at: i64| (kind.to_owned(), body.to_owned(), at, crate::runtime::hub::About::default());
    // a notice that says whose and which task it is: those, not its text
    let about = |kind: &str, body: &str, at: i64, who: &str, step: Option<&str>| {
        (kind.to_owned(), body.to_owned(), at, crate::runtime::hub::About::of(who, Some(13), step))
    };
    let flow = [
        n("claim", "@ann claimed task 7: Lexer", 10),
        n("done", "@ann finished task 7 at abc (x); @bob reviews it once its check passes", 20),
        n("check", "✓ task 7's check passed at abc in 0m10s: @bob reviews it", 30),
        n("review", "@bob sent back task 7 by @ann (Lexer): a.rs:1", 40),
        n("done", "@ann finished task 7 at abd (y); @bob reviews it once its check passes", 50),
        n("review", "@collab sent back task 7 by @ann (Lexer): its check failed at abd", 60),
        n("done", "@ann finished task 7 at abe (z); @bob reviews it once its check passes", 70),
        n("check", "✓ task 7's check passed at abe in 0m10s: @bob reviews it", 80),
        n("review", "@bob approved task 7 by @ann (Lexer): ok", 90),
        n("claim", "@bob claimed task 8: Parser", 95),
        n("merge", "merged collab/bob into master (a..b): 1 file changed", 97),
        n("merge", "merged collab/ann into master (a..c): 1 file changed", 100),
        n("check", "✓ task 6's check passed at f00 in 0m09s: its approval carries over the rebase, @bob can call ready", 98),
        // alone: approved as it is, its check no stage of its own
        n("done", "@ann finished task 9 at f01 (w)", 99),
        n("check", "✓ task 9's check passed at f01 in 0m09s", 99),
        // a note that says "reviews it" is the member's, not collab's
        n("done", "@ann finished task 10 at f02 (as @bob reviews it; so ann waits)\n- accept: x (y); @z reviews it", 99),
        n("done", "@ann finished task 11 at f03; @bob reviews it: look at the change, then call review with task 11", 99),
        // done again with no note: its since clause holds a "; " of its own
        n("done", "@ann finished task 12 at f04; @bob reviews it once its check passes (it was approved at f01; only what changed since: git range-diff)", 99),
        about("claim", "@ann claimed task 1: x", 101, "cy", None),
        about("done", "@ann finished task 1 at f05 (x)", 102, "cy", Some("done.check")),
        about("check", "✓ task 1's check passed: @bob reviews it", 103, "cy", Some("check.alone")),
        about("merge", "@ann collab/ann does not fast-forward master", 104, "cy", Some("merge.fail")),
        about("merge", "merged collab/ann into master (a..d): 1 file changed", 105, "cy", Some("merge.ok")),
    ];
    let lanes = task_lanes(&flow);
    fn s(l: &tape::TaskLane) -> Vec<(&str, i64, Option<i64>, bool)> {
        l.stages.iter().map(|(label, t0, t1, err)| (label.as_str(), *t0, *t1, *err)).collect()
    }
    assert_eq!(
        s(&lanes[0]),
        [
            ("@ann works on it", 10, Some(20), false),
            ("check", 20, Some(30), false),
            ("@bob sent it back", 30, Some(40), true),
            ("@ann fixes it", 40, Some(50), false),
            ("check failed", 50, Some(60), true),
            ("@ann fixes it", 60, Some(70), false),
            ("check", 70, Some(80), false),
            ("@bob approved it", 80, Some(90), false),
            ("merged", 90, Some(100), false),
        ]
    );
    assert!(lanes[0].merged && lanes[0].owner == "ann");
    // bob's merge brings none of his: task 8 is still at work
    assert_eq!((s(&lanes[1]), lanes[1].merged), (vec![("@bob works on it", 95, None, false)], false));
    // a lane whose claim is older than the notices: no owner, a rebase's
    // check leaves it waiting for its merge
    assert_eq!((lanes[2].id, lanes[2].owner.as_str(), s(&lanes[2])), (6, "", vec![("waits for merge", 98, None, false)]));
    assert_eq!((lanes[3].id, s(&lanes[3])), (9, vec![("waits for merge", 99, None, false)]));
    assert_eq!((lanes[4].id, s(&lanes[4])), (10, vec![("waits for merge", 99, None, false)]));
    assert_eq!((lanes[5].id, s(&lanes[5])), (11, vec![("review", 99, None, false)]));
    assert_eq!((lanes[6].id, s(&lanes[6])), (12, vec![("check", 99, None, false)]));
    assert_eq!(
        (lanes[7].id, lanes[7].owner.as_str(), s(&lanes[7]), lanes[7].merged),
        (13, "cy", vec![("@cy works on it", 101, Some(102), false), ("check", 102, Some(103), false), ("merged", 103, Some(105), false)], true)
    );

    // on the Tape, under the members: its spans, its owner and title
    let mut app = app();
    // the stream begins before the notices: what ended before it is not drawn
    app.info("collab for the project".into());
    std::thread::sleep(Duration::from_millis(5));
    app.hub.post("collab", "claim", "@alice claimed task 3: Lexer: numbers").unwrap();
    app.titles.insert(3, "Lexer: numbers".into());
    app.hub.post("collab", "done", "@alice finished task 3 at abc (x); @bob reviews it: look at the change, then call review with task 3").unwrap();
    app.hub.post("collab", "drop", "@alice dropped task 2 (Old): not needed").unwrap();
    app.tape = true;
    let layer = app.view().regions()[2].expect("the layer").to_json();
    let t = layer["c"].as_array().unwrap().iter().find(|n| n["p"]["role"] == "omp.overlay.tape").cloned().unwrap()["c"][0].clone();
    let lane = t["c"].as_array().unwrap().iter().find(|l| l["p"]["ref"] == "task 3").cloned().expect("task 3's lane");
    assert_eq!(
        (&lane["p"]["kind"], &lane["p"]["status"], &lane["p"]["meta"]),
        (&serde_json::json!("job"), &serde_json::json!("running"), &serde_json::json!("@alice · Lexer: numbers"))
    );
    let spans: Vec<_> = lane["c"].as_array().unwrap().iter().map(|s| (s["p"]["label"].clone(), s["p"]["state"].clone(), s["p"].get("t1").is_some())).collect();
    assert_eq!(
        spans,
        [(serde_json::json!("@alice works on it"), serde_json::json!("ok"), true), (serde_json::json!("review"), serde_json::json!("run"), false)]
    );
    // a drop with no stage open: its lane is stopped, with nothing on it
    // since the stream began
    assert!(t["c"].as_array().unwrap().iter().all(|l| l["p"]["ref"] != "task 2"));
}
