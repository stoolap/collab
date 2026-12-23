use super::*;

#[test]
fn spend_says_a_claude_member_on_an_api_key_and_that_its_limits_do_not_come() {
    use super::super::super::{CLAUDE_NO_LIMITS, CLAUDE_PLAN, CLAUDE_ROUTE_UNKNOWN, buffer_text, staged};
    // claude and bob are Claude Code members, alice an OpenAI one; "" is
    // a member with no init yet; "none" pays as its login,
    // "console" is "none" with a Console (API) login
    let draw = |sources: [&str; 2]| {
        use crate::store::Paid;
        let mut app = TerminalApp::new(staged("spend").unwrap());
        for (i, source) in [0, 2].into_iter().zip(sources) {
            let (source, login) = match source {
                "console" => ("none", Paid::Api),
                "none" => ("none", Paid::Plan),
                s => (s, Paid::Unknown),
            };
            app.agents[i].init = (!source.is_empty()).then(|| crate::runtime::member::Init { key_source: source.into(), ..Default::default() });
            app.agents[i].login = login;
        }
        let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 60));
        term.draw(|f| app.draw(f)).unwrap();
        let tern = app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
        (buffer_text(term.backend().buffer(), false), tern)
    };
    let row = |text: &str, name: &str| text.lines().find(|r| r.contains(name)).unwrap_or_else(|| panic!("{name}: {text}")).to_owned();
    // both on a key: the API's dollars, and one line for the limits Claude
    // Code does not send; no plan row nor limit bar; a row the API's
    // dollars only, not its $6.40 and $2.20 from before
    let (text, tern) = draw(["ANTHROPIC_API_KEY", "ANTHROPIC_API_KEY"]);
    let api = "$0.00 API";
    assert!(row(&text, "@claude ·").contains(api) && row(&text, "@bob ·").contains(api), "{text}");
    for both in [&text, &tern] {
        assert!(both.contains("Claude API · $0.00") && both.contains(CLAUDE_NO_LIMITS), "{both}");
        assert!(!both.contains("5-hour limit") && !both.contains(CLAUDE_PLAN), "{both}");
        assert!(both.contains("$6.40 reported") && both.contains("$2.20 reported"), "{both}");
    }
    assert!(tern.contains(api), "{tern}");
    // a Console login and a key: both the API
    let (text, tern) = draw(["console", "ANTHROPIC_API_KEY"]);
    assert!(row(&text, "@claude ·").contains(api) && row(&text, "@bob ·").contains(api), "{text}");
    assert!(text.contains(CLAUDE_NO_LIMITS) && tern.contains(CLAUDE_NO_LIMITS) && tern.contains(api), "{text}{tern}");
    // "none" whose login is not known yet: neither plan nor API
    let mut app = staged("spend").unwrap();
    app.agents[0].init = Some(crate::runtime::member::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = crate::store::Paid::Unknown;
    assert_eq!(app.spend_member_value(&app.agents[0]), "login not known");
    // both on the subscription: the plan row and its limits, no API line;
    // a row names the plan, no dollars
    let (text, tern) = draw(["none", "none"]);
    assert!(row(&text, "@claude ·").contains("Claude plan") && row(&text, "@bob ·").contains("Claude plan"), "{text}");
    for both in [&text, &tern] {
        assert!(both.contains(CLAUDE_PLAN) && both.contains("5-hour limit"), "{both}");
        assert!(!both.contains("Claude API") && !both.contains(CLAUDE_NO_LIMITS), "{both}");
    }
    // one on a key, one on the subscription: the section says the route
    // is not known and shows neither; each row its own route
    let (text, tern) = draw(["ANTHROPIC_API_KEY", "none"]);
    assert!(row(&text, "@claude ·").contains(api) && row(&text, "@bob ·").contains("Claude plan"), "{text}");
    for both in [&text, &tern] {
        assert!(both.contains(CLAUDE_ROUTE_UNKNOWN), "{both}");
        for not in ["Claude API", CLAUDE_NO_LIMITS, CLAUDE_PLAN, "5-hour limit"] {
            assert!(!both.contains(not), "{not}: {both}");
        }
    }
    // not started: the route not known, no API dollars on a row
    let (text, tern) = draw(["", ""]);
    assert!(!row(&text, "@claude ·").contains("API") && !row(&text, "@bob ·").contains("API"), "{text}");
    assert!(!text.contains("5-hour limit") && text.contains(CLAUDE_ROUTE_UNKNOWN), "{text}");
    assert!(tern.contains(CLAUDE_ROUTE_UNKNOWN), "{tern}");
}

/// Spend has a section per provider under its heading, OpenAI then
/// Claude; the ChatGPT plan row only while a member is on the plan now.
#[test]
fn spend_puts_each_provider_under_its_heading() {
    use super::super::super::{CLAUDE_NO_LIMITS, CLAUDE_PLAN, PLAN_USAGE, buffer_text, staged};
    use crate::harness::openai::pricing::{Estimate, Total};
    // claude and bob are Claude Code members, alice an OpenAI one
    let draw = |api: bool, claude_key: bool, alice: crate::harness::Kind| {
        let mut app = TerminalApp::new(staged("spend").unwrap());
        app.agents[1].harness = alice;
        let source = if claude_key { "ANTHROPIC_API_KEY" } else { "none" };
        for i in [0, 2] {
            app.agents[i].init = Some(crate::runtime::member::Init { key_source: source.into(), ..Default::default() });
        }
        if alice == crate::harness::Kind::OpenAi {
            // a plan request and an API one, both earlier
            app.hub.api_spend.record("alice", Total { api: Estimate::count("gpt-5.4", 1, [100, 0, 10], 100), plan_requests: 1, tokens: [100, 0, 10] });
            app.hub.api_spend.select_api(api);
        }
        let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 60));
        term.draw(|f| app.draw(f)).unwrap();
        let tern = app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
        (buffer_text(term.backend().buffer(), false), tern)
    };
    let at = |s: &str, want: &str| s.find(want).unwrap_or_else(|| panic!("{want} missing: {s}"));
    // every member on an API key: no plan row, OpenAI's section first
    let (text, tern) = draw(true, true, crate::harness::Kind::OpenAi);
    assert!(at(&text, "│OpenAI ") < at(&text, "│OpenAI API · ") && at(&text, "OpenAI API") < at(&text, "│Claude "), "{text}");
    assert!(at(&text, "│Claude ") < at(&text, CLAUDE_NO_LIMITS) && !text.contains(PLAN_USAGE), "{text}");
    assert!(at(&tern, "limits-OpenAI") < at(&tern, "api-usage") && at(&tern, "api-exclusions") < at(&tern, "limits-Claude"), "{tern}");
    assert!(at(&tern, "limits-Claude") < at(&tern, CLAUDE_NO_LIMITS) && !tern.contains(PLAN_USAGE), "{tern}");
    // on the plan now, with API spend from before: the plan row alone
    // under OpenAI
    let (text, tern) = draw(false, false, crate::harness::Kind::OpenAi);
    assert!(at(&text, "│OpenAI ") < at(&text, PLAN_USAGE) && at(&text, PLAN_USAGE) < at(&text, "│Claude ") && !text.contains("OpenAI API"), "{text}");
    assert!(at(&text, "│Claude ") < at(&text, CLAUDE_PLAN) && at(&text, CLAUDE_PLAN) < at(&text, "5-hour limit"), "{text}");
    assert!(!text.contains(CLAUDE_NO_LIMITS) && !text.contains("Claude API"), "{text}");
    assert!(at(&tern, "limits-OpenAI") < at(&tern, PLAN_USAGE) && at(&tern, PLAN_USAGE) < at(&tern, "limits-Claude"), "{tern}");
    assert!(!tern.contains("api-usage") && !tern.contains("api-exclusions") && !tern.contains("claude-api"), "{tern}");
    // Claude members only: no OpenAI heading
    let (text, tern) = draw(false, false, crate::harness::Kind::Claude);
    assert!(!text.contains("│OpenAI") && !text.contains(PLAN_USAGE) && at(&text, "│Claude ") < at(&text, "5-hour limit"), "{text}");
    assert!(!tern.contains("limits-OpenAI") && at(&tern, "limits-Claude") < at(&tern, "5-hour limit"), "{tern}");
}

#[test]
fn claude_names_its_fable_weekly_limit_in_both_views_and_the_warning() {
    use crate::runtime::member::{AgentEvent, Init};
    let mut app = TerminalApp::offline(&["ann"]);
    app.agents[0].init = Some(Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = crate::store::Paid::Plan;
    let events = crate::harness::claude::events(serde_json::json!({
        "type": "rate_limit_event",
        "rate_limit_info": { "unifiedWindows": {
            "seven_day": { "utilization": 0.91, "resetsAt": 1_800_000_000, "status": "allowed" },
            "seven_day_overage_included": { "utilization": 0.85, "resetsAt": 1_800_000_000, "status": "allowed_warning" },
            "a_new_window": { "utilization": 0.2, "resetsAt": 1_800_000_000, "status": "allowed" }
        } }
    }));
    for event in events {
        if let AgentEvent::Limits(limits) = event {
            app.take_limits(limits);
        }
    }
    assert!(app.entries.iter().any(|e| e.topic == "limit" && e.text.contains("Claude Fable 7-day usage limit is 85% used")));
    app.panel = Some((Panel::Spend, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = super::super::super::buffer_text(term.backend().buffer(), false);
    let tern = app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
    for view in [&terminal, &tern] {
        assert!(view.contains("Fable 7-day limit") && view.contains("a new window limit"), "{view}");
        assert!(view.find("7-day limit").unwrap() < view.find("Fable 7-day limit").unwrap(), "{view}");
        assert!(!view.contains("included overage"), "{view}");
    }
}

#[test]
fn a_claude_member_moved_to_an_api_key_keeps_its_dollars_apart_from_the_route() {
    // $90 spent on the subscription before a restart, then started on a
    // key with no request yet: the $90 is not called the key's bill
    let mut app = super::super::super::staged("spend").unwrap();
    let a = &mut app.agents[0];
    a.carry(&[(90.0, 1000)], Some(90.0));
    a.init = Some(crate::runtime::member::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
    assert_eq!(app.spend_member_value(&app.agents[0]), "$0.00 API");
}

#[cfg(unix)]
fn fake_agy(app: &mut App, dir: &std::path::Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join("agy");
    std::fs::write(
        &path,
        format!("#!/bin/sh\n[ \"$1\" = usage ] && [ \"$2\" = --json ] || exit 1\ncd '{}' || exit 1\necho start >> starts\n{body}\n", dir.display()),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    app.spend.agy = path.display().to_string();
}

#[cfg(unix)]
#[test]
fn antigravity_spend_reuses_recent_quota_and_shares_quota_and_tokens() {
    let mut app = TerminalApp::offline(&["gemini"]);
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "cat quota.json");
    std::fs::write(dir.path().join("quota.json"), include_bytes!("../../../../tests/fixtures/agy-usage.json")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.refresh_antigravity_quota();
    app.submit("/spend");
    assert!(app.spend.quota_read.is_none());
    assert!(!dir.path().join("starts").exists());
    app.panel = None;
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    (app.agents[0].context, app.agents[0].window) = (12_000, 1_000_000);
    app.hub.write(|s| s.add_turn("gemini", 0.0, 0.0, 0, [0, 12000, 7000, 900], None, crate::harness::Kind::Antigravity.provider(), None, true)).unwrap();
    app.submit("/spend");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    app.on_msg(Msg::SpendDetail(0));

    let reset =
        super::super::super::resets_at(chrono::DateTime::parse_from_rfc3339("2030-01-02T09:00:00Z").unwrap().timestamp(), chrono::Local::now()).unwrap();
    let used_first = 1.0 - 0.8018183708190918;
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::super::buffer_text(term.backend().buffer(), false);
    let colored = super::super::super::buffer_text(term.backend().buffer(), true);
    let tern_nodes: Vec<serde_json::Value> = app.spend().into_iter().map(|n| n.to_json()).collect();
    let tern = serde_json::Value::Array(tern_nodes.clone()).to_string();

    let term_first = format!("Gemini Models · 7-day limit  {} 20% · resets {reset}", super::super::super::meter(used_first, 20));
    let term_second = format!("Other Models · 7-day limit  {} 80%", super::super::super::meter(0.8, 20));
    assert!(text.contains(&term_first), "missing {term_first}: {text}");
    let second_line = text.lines().find(|l| l.contains("Other Models · 7-day limit")).unwrap_or_else(|| panic!("{text}"));
    assert!(second_line.contains(&term_second) && !second_line.contains("resets"), "{second_line}");
    assert!(
        colored.contains(&format!("\x1b[36m{}", super::super::super::meter(used_first, 20)))
            && colored.contains(&format!("\x1b[33m{}", super::super::super::meter(0.8, 20))),
        "{colored}"
    );

    let section = tern_nodes.iter().find(|n| n["p"]["key"] == "limits-Antigravity").unwrap_or_else(|| panic!("{tern}"));
    let children = section["c"].as_array().unwrap();
    // heading + timestamp + two quota limit rows
    assert_eq!(children.len(), 4, "{section}");
    let first_caption = format!("Gemini Models · 7-day limit · 20% · resets {reset}");
    assert_eq!(children[2]["c"][0]["p"]["text"].as_str(), Some(first_caption.as_str()), "{section}");
    assert_eq!(children[3]["c"][0]["p"]["text"].as_str(), Some("Other Models · 7-day limit · 80%"), "{section}");
    for (row, want) in [(&children[2], used_first), (&children[3], 0.8)] {
        let bar = &row["c"][1];
        assert_eq!(bar["k"].as_str(), Some("meter"), "{bar}");
        assert_eq!(bar["p"]["style"].as_str(), Some("bar"), "{bar}");
        assert_eq!(bar["p"]["thresholds"], serde_json::json!({"warn": 0.75, "bad": 0.9}), "{bar}");
        assert!((bar["p"]["value"].as_f64().unwrap() - want).abs() < 1e-9, "{bar}");
    }

    for view in [&text, &tern] {
        for wanted in ["12K in, 7K cached, 900 out", "Antigravity quota", "Weekly quota read"] {
            assert!(view.contains(wanted), "missing {wanted}: {view}");
        }
        let lower = view.to_lowercase();
        assert!(!lower.contains("remaining") && !lower.contains("unknown"), "{view}");
        assert!(!view.contains("Fake response text") && !view.contains("Spent $0.00"), "{view}");
    }
    assert!(!tern.contains("$0.00"), "{tern}");
    app.submit("/spend");
    app.info("A new message".into());
    drop(app.spend());
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    let starts = || std::fs::read_to_string(dir.path().join("starts")).unwrap().lines().count();
    assert_eq!(starts(), 1);
    app.panel = None;
    app.submit("/spend");
    let cached = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&cached, Ev::AntigravityQuota(usage) if usage.quota.is_none()));
    app.handle(cached);
    assert_eq!(starts(), 1);
}

#[cfg(unix)]
#[test]
fn antigravity_quota_stop_releases_the_next_turn_and_timeout_is_silent() {
    use crate::runtime::member::AgentEvent;

    let mut app = App::offline(&["gemini"]);
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "if [ ! -f quota.json ]; then exec sleep 30; fi; cat quota.json");
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.submit("/spend");
    let until = Instant::now() + Duration::from_secs(5);
    while !dir.path().join("starts").is_file() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    app.submit("/stop @gemini");
    let stopped = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&stopped, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Err(io::ErrorKind::Interrupted)))));
    app.handle(stopped);
    let view = |app: &App| app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(view(&app).contains("Weekly quota read stopped"));

    let end = || AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never };
    let quota = dir.path().join("quota.json");
    std::fs::write(&quota, include_bytes!("../../../../tests/fixtures/agy-usage.json")).unwrap();
    app.agents[0].stopped = false;
    app.agent_event(0, end());
    let next = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&next, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Ok(_)))));
    app.handle(next);

    std::fs::remove_file(quota).unwrap();
    app.spend.quota_read = None;
    app.read_antigravity_usage(Duration::from_millis(30), false);
    let timed_out = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&timed_out, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Err(io::ErrorKind::TimedOut)))));
    app.handle(timed_out);
    assert!(view(&app).contains("Weekly quota read timed out"));
    assert!(!app.entries.iter().any(|e| e.topic == "limit"));
    app.agent_event(0, end());
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
}

#[cfg(unix)]
#[test]
fn antigravity_quota_says_each_group_state_and_rearms_at_reset() {
    use crate::runtime::member::AgentEvent;

    let mut app = App::offline(&["gemini"]);
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "cat quota.json");
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    let end = || AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never };
    let fixture: serde_json::Value = serde_json::from_slice(include_bytes!("../../../../tests/fixtures/agy-usage.json")).unwrap();
    let write = |remaining, reset: chrono::DateTime<chrono::Utc>| {
        let mut body = fixture.clone();
        let buckets = body["command"]["data"]["groups"][0]["buckets"].as_array_mut().unwrap();
        buckets[0]["remaining_fraction"] = serde_json::json!(remaining);
        buckets[0]["reset_time"] = serde_json::json!(reset.to_rfc3339());
        buckets.push(serde_json::json!({"id": "gemini-other-weekly", "window": "weekly", "remaining_fraction": 0.8}));
        std::fs::write(dir.path().join("quota.json"), body.to_string()).unwrap();
    };
    let cards = |app: &App| app.entries.iter().filter(|e| e.topic == "limit").count();
    let last_card = |app: &App| app.entries.iter().rposition(|e| e.topic == "limit").unwrap();
    let expire = |app: &mut App| app.spend.quota_read = Instant::now().checked_sub(Duration::from_secs(121));
    let old_reset = chrono::Utc::now() - chrono::TimeDelta::minutes(1);
    write(0.1, old_reset);
    app.refresh_antigravity_quota();
    app.agent_event(0, end());
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert_eq!(cards(&app), 1, "the other group is at exactly 80%");
    // its reset has passed: the card names no time
    assert!(app.entries[last_card(&app)].text.ends_with("Antigravity Gemini Models 7-day usage limit is 90% used"));
    let spend = app.spend().into_iter().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(spend.contains("Gemini Models · 7-day limit · 90%") && spend.contains("Gemini Models · 7-day limit · 20%"), "{spend}");
    assert_eq!(std::fs::read_to_string(dir.path().join("starts")).unwrap().lines().count(), 1);
    app.agent_event(0, end());
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());

    let new_reset = old_reset + chrono::TimeDelta::days(7);
    for (remaining, reset, want) in [(0.1, old_reset, 1), (0.07, old_reset, 1), (0.0, old_reset, 2), (0.0, old_reset, 2), (0.15, new_reset, 3)] {
        expire(&mut app);
        write(remaining, reset);
        app.agent_event(0, end());
        app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert_eq!(cards(&app), want);
        if remaining == 0.0 {
            let i = last_card(&app);
            assert!(app.entries[i].text.contains("is reached"));
            assert_eq!(app.entries[i].detail, "1 rejected");
        }
    }
    assert!(app.entries[last_card(&app)].text.contains("is 85% used"));

    expire(&mut app);
    std::fs::write(dir.path().join("quota.json"), br#"{"response":"fixture@example.invalid"}"#).unwrap();
    app.agent_event(0, end());
    let invalid = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&invalid, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Err(io::ErrorKind::InvalidData)))));
    app.handle(invalid);
    assert_eq!(cards(&app), 3);
    assert!(!app.entries.iter().any(|e| e.text.contains("fixture@example.invalid")));

    expire(&mut app);
    app.spend.agy = dir.path().join("no-agy").display().to_string();
    app.agent_event(0, end());
    let missing = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&missing, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Err(io::ErrorKind::NotFound)))));
    app.handle(missing);
    assert_eq!(cards(&app), 3);
}

#[cfg(unix)]
#[test]
fn closing_cancels_the_antigravity_quota_and_refuses_another_read() {
    let mut app = App::offline(&["gemini"]);
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "exec sleep 30");
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.refresh_antigravity_quota();
    let closing = app.begin_close(server).unwrap();
    let mut stopped = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    if matches!(stopped, Ev::Redraw) {
        stopped = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    assert!(matches!(&stopped, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Err(io::ErrorKind::Interrupted)))));
    app.handle(stopped);
    app.refresh_antigravity_quota();
    assert!(app.spend.quota_read.is_none());
    closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
}

#[cfg(unix)]
#[test]
fn antigravity_spend_isolates_platforms_and_omits_empty_tokens() {
    use crate::harness::Kind;
    use crate::runtime::member::AgentEvent;

    let mut app = TerminalApp::offline(&["alex", "idle"]);
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "cat quota.json");
    std::fs::write(dir.path().join("quota.json"), include_bytes!("../../../../tests/fixtures/agy-usage.json")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);

    // Turns recorded on Claude Code, OpenAI, or before `turns.provider` existed
    // must not be counted as Antigravity tokens after switching @alex to Antigravity.
    app.hub
        .write(|s| {
            s.add_turn("alex", 1.2, 0.0, 40_000, [4, 200_000, 190_000, 8_000], None, None, None, false)?;
            s.add_turn("alex", 2.5, 0.0, 80_000, [2, 80_000, 75_000, 3_000], Some(false), Kind::Claude.provider(), None, false)?;
            s.add_turn("alex", 2.5, 0.0, 30_000, [1, 40_000, 35_000, 1_500], None, Kind::OpenAi.provider(), None, false)
        })
        .unwrap();
    for a in &mut app.agents {
        a.harness = Kind::Antigravity;
        (a.context, a.window) = (12_000, 1_000_000);
    }

    app.submit("/spend");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let empty_term = super::super::super::buffer_text(term.backend().buffer(), false);
    let empty_tern = serde_json::Value::Array(app.spend().into_iter().map(|n| n.to_json()).collect()).to_string();
    for view in [&empty_term, &empty_tern] {
        assert!(!view.contains("recorded turns") && !view.contains('▸'), "fabricated empty tokens: {view}");
    }
    app.on_msg(Msg::SpendDetail(1));
    assert_eq!(app.spend_detail, None, "a member with no tokens opens no row");

    // End-to-end Antigravity turn on @alex records only Antigravity tokens; @idle stays omitted.
    app.panel = None;
    app.agent_event(0, AgentEvent::Used([0, 12_000, 7_000, 900]));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    app.submit("/spend");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let line = "12K in, 7K cached, 900 out in all recorded turns";
    let views = |app: &TerminalApp, term: &mut ratatui::Terminal<ratatui::backend::TestBackend>| {
        term.draw(|f| app.draw(f)).unwrap();
        let text = super::super::super::buffer_text(term.backend().buffer(), false);
        let tern = serde_json::Value::Array(app.spend().into_iter().map(|n| n.to_json()).collect()).to_string();
        [text, tern]
    };
    // closed, as another member's row: ▸ on @alex only, no token line
    for view in views(&app, &mut term) {
        assert!(!view.contains(line), "{view}");
        assert_eq!(view.matches('▸').count(), 1, "expected only @alex to open: {view}");
    }
    app.on_msg(Msg::SpendDetail(0));
    for view in views(&app, &mut term) {
        assert!(view.contains(line) && view.contains('▾'), "{view}");
        assert_eq!(view.matches("recorded turns").count(), 1, "expected only @alex to have a token row: {view}");
    }
    app.on_msg(Msg::SpendDetail(0));
    for view in views(&app, &mut term) {
        assert!(!view.contains(line), "{view}");
    }
}

// Spend with an Antigravity and an OpenAI member, both with tokens, in a
// Tern pane, with no processes or account. OPEN=0 or OPEN=1 opens that
// member's token row; TERMINAL=1 draws the terminal sheet instead.
#[test]
#[ignore]
fn spend_token_rows_shot() {
    let mut app = TerminalApp::offline(&["carbon", "astra"]);
    app.tern = true;
    let [carbon, astra] = &mut app.agents[..] else { unreachable!() };
    carbon.harness = crate::harness::Kind::Antigravity;
    carbon.tokens = [0, 8_500_000, 7_900_000, 49_000];
    astra.harness = crate::harness::Kind::OpenAi;
    astra.model = Some("openai/gpt-6.2-astra".into());
    (astra.context, astra.window) = (132_900, 272_000);
    astra.tokens = [41, 2_400_000, 2_100_000, 38_000];
    app.panel = Some((Panel::Spend, 0));
    if let Some(i) = std::env::var("OPEN").ok().and_then(|n| n.parse().ok()) {
        app.on_msg(Msg::SpendDetail(i));
    }
    if std::env::var_os("TERMINAL").is_some() {
        app.tern = false;
        let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.clear().unwrap();
        for _ in 0..32 {
            term.draw(|f| app.draw(f)).unwrap();
            std::thread::sleep(Duration::from_millis(250));
        }
        return;
    }
    let mut s = connect().expect("run in a Tern pane");
    let sf = s.open(SurfaceOptions::inline().title("Spend").role("omp.session")).unwrap();
    s.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    s.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(8));
}

#[test]
fn task_usage_metrics_record_antigravity_tokens_without_requests() {
    use crate::harness::Kind;
    use crate::runtime::hub::{About, Posted, SYSTEM};
    use crate::runtime::member::AgentEvent;

    let mut app = App::offline(&["alex", "claude"]);
    app.agents[0].harness = Kind::Antigravity;

    let metrics_of = |app: &App, task: i64| -> String {
        app.hub.read(|s| {
            let mut out = String::new();
            s.query(
                &format!(
                    "SELECT name, CAST(value AS INTEGER) AS v, COALESCE(note, '-') AS note \
                     FROM metrics WHERE task = {task} AND author = 'collab' AND name <> 'cost' ORDER BY id"
                ),
                4096,
                &mut out,
            )
            .unwrap();
            out
        })
    };

    // Direct helper cases: all-zero writes nothing; unknown request count with tokens omits `requests`.
    super::super::super::used(&app.hub, 1, [0, 0, 0, 0]).unwrap();
    assert_eq!(metrics_of(&app, 1), "name | v | note");

    // End-to-end delivery for an Antigravity task: claim -> turn with 0 requests & non-zero tokens -> done.
    let mut body = String::new();
    let id = app.hub.add_task("Antigravity metrics", "sam", None, &[], i64::MAX, &mut body).unwrap().unwrap();
    let mut title = String::new();
    app.hub.write(|s| s.claim(id, "alex", &mut title)).unwrap();
    app.posted(Posted {
        id: 10,
        author: SYSTEM.into(),
        kind: "claim".into(),
        body: format!("@alex claimed task {id}: Antigravity metrics"),
        mentions: Vec::new(),
        about: About::of("alex", Some(id), None),
    });
    app.agents[0].status = crate::agents::Status::Working;
    app.agent_event(0, AgentEvent::Used([0, 12_000, 7_000, 900]));
    app.hub.write(|s| s.done(id, "alex", Some("done"), None, &mut title)).unwrap();
    app.posted(Posted {
        id: 11,
        author: SYSTEM.into(),
        kind: "done".into(),
        body: format!("@alex finished task {id}: done"),
        mentions: Vec::new(),
        about: About::of("alex", Some(id), None),
    });
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });

    assert_eq!(
        metrics_of(&app, id),
        "name | v | note\n\
         tokens_input | 12000 | cache reads and writes in it\n\
         tokens_cached | 7000 | -\n\
         tokens_output | 900 | -"
    );

    // Claude/OpenAI tasks with known request count still write `requests` first.
    super::super::super::used(&app.hub, 3, [4, 12_000, 7_000, 900]).unwrap();
    assert_eq!(
        metrics_of(&app, 3),
        "name | v | note\n\
         requests | 4 | -\n\
         tokens_input | 12000 | cache reads and writes in it\n\
         tokens_cached | 7000 | -\n\
         tokens_output | 900 | -"
    );

    drop(app.spend());
}

#[test]
fn task_note_keeps_member_measurements_and_owner_without_raw_usage() {
    use crate::runtime::hub::SYSTEM;

    let app = App::offline(&["alex"]);
    let mut body = String::new();
    let id = app.hub.add_task("Layout", "sam", None, &[], i64::MAX, &mut body).unwrap().unwrap();
    let mut title = String::new();
    app.hub.write(|s| s.claim(id, "alex", &mut title)).unwrap();
    app.hub.write(|s| s.done(id, "alex", Some("done"), None, &mut title)).unwrap();
    super::super::super::used(&app.hub, id, [4, 12_000, 7_000, 900]).unwrap();
    app.hub.add_metric(id, SYSTEM, "group cost", 0.17, Some("$"), None, None).unwrap();
    for v in [12.5, 7.25] {
        app.hub.add_metric(id, "alex", "layout", v, Some("ms"), None, None).unwrap();
    }
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    let phases = app.board_phases(&board).unwrap();
    assert_eq!(phases[0]["items"][0]["note"], "@alex · layout 12.5 → 7.25 ms (2)", "{phases}");
}

/// What Tern's Spend sheet costs a frame for a group of plan and API
/// members with the key's limits.
/// `cargo test --release --lib mixed_spend_frame -- --ignored --nocapture`
#[test]
#[ignore]
fn mixed_spend_frame() {
    use crate::harness::openai::{
        pricing::{Estimate, Total},
        responses::{ApiLimit, ApiLimits},
    };
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["claude", "fable", "astra", "luna", "sol"]);
    for a in &mut app.agents[2..] {
        a.harness = crate::harness::Kind::OpenAi;
        a.model = Some("openai/gpt-6.2-sol".into());
    }
    app.agents[2].carry(&[(90.29, 36_900)], None);
    let ledger = &app.hub.api_spend;
    let epoch = ledger.select_api(true);
    let limits = ApiLimits {
        tokens: ApiLimit { limit: Some(1_000_000), remaining: Some(962_537), reset: Some(Duration::from_millis(2247)) },
        requests: ApiLimit { limit: Some(5000), remaining: Some(4999), reset: Some(Duration::from_millis(12)) },
        ..ApiLimits::default()
    };
    for name in ["astra", "luna", "sol"] {
        ledger.record(
            name,
            Total {
                api: Estimate::count("gpt-6.2-sol", 40, [4_000_000, 3_600_000, 20_000], 120_000),
                plan_requests: 3,
                tokens: [4_000_000, 3_600_000, 20_000],
            },
        );
        ledger.report(ledger.capture(epoch, name).unwrap(), name, "gpt-6.2-sol", limits);
    }
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(20_000);
    drop(std::hint::black_box(app.spend()));
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(app.spend()));
    }
    let took = start.elapsed() / n as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n);
    println!("spend: {allocs} allocations, {bytes} bytes, {took:?} per frame");
}

/// Spend frame with an existing provider limit and two Antigravity weekly quota rows.
#[cfg(unix)]
#[test]
#[ignore]
fn antigravity_spend_frame() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = TerminalApp::offline(&["alice", "gemini"]);
    app.agents[0].init = Some(crate::runtime::member::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = crate::store::Paid::Plan;
    app.limits = vec![crate::runtime::member::Limit { name: "five_hour".into(), used: 0.42, resets: 1_893_574_800, status: String::new() }];
    let a = &mut app.agents[1];
    a.harness = crate::harness::Kind::Antigravity;
    a.model = Some("google/gemini-fixture".into());
    (a.context, a.window) = (12_000, 1_000_000);
    app.hub.write(|s| s.add_turn("gemini", 0.0, 0.0, 0, [0, 12_000, 7_000, 900], None, crate::harness::Kind::Antigravity.provider(), None, true)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "cat quota.json");
    std::fs::write(
        dir.path().join("quota.json"),
        r#"{"command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.8018183708190918,"reset_time":"2030-01-02T09:00:00Z"}]},
            {"name":"Other Models","buckets":[{"id":"other-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.2}]}
        ]}}}"#,
    )
    .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.submit("/spend");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    app.spend_detail = Some(1);
    let n: u32 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(10_000);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    let terminal = std::env::var_os("TERMINAL").is_some();
    let mut frame = || {
        if terminal {
            term.draw(|f| app.draw(f)).unwrap();
        } else {
            drop(std::hint::black_box(app.spend()));
        }
    };
    frame();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        frame();
    }
    let took = start.elapsed();
    if n > 0 {
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
        println!("{:.2} allocations, {:.2} bytes, {:?} per frame", allocs as f64 / f64::from(n), bytes as f64 / f64::from(n), took / n);
    }
}

#[test]
fn the_spend_sheet_charts_the_days_once_a_turn_spent() {
    let mut app = app();
    app.panel = Some((Panel::Spend, 0));
    let sheet = |app: &App| app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    assert!(!sheet(&app).contains("Reported USD by day"));
    // a member's first turn counts none: its cost may be from before
    let end = |app: &mut App, cost: f64| {
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    };
    end(&mut app, 1.0);
    assert!(!sheet(&app).contains("Reported USD by day"));
    // the next adds its spend to today's as it ends
    end(&mut app, 1.75);
    let s = sheet(&app);
    let today = chrono::Local::now().format("%b %-d").to_string();
    for want in ["Reported USD by day · today $0.75", &format!("{today}: $0.75")] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
}

#[test]
fn the_api_view_has_no_plan_limit_or_plan_link() {
    use crate::harness::openai::{
        pricing::{Estimate, Total},
        responses::ApiLimits,
    };
    let mut app = app();
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].model = Some("openai/gpt-5.4".into());
    app.sign_stamp.2 = true;
    let name = &app.agents[0].name;
    let ledger = &app.hub.api_spend;
    let epoch = ledger.select_api(true);
    ledger.record(name, Total { api: Estimate::count("unknown", 1, [100, 0, 10], 100), plan_requests: 1, tokens: [100, 0, 10] });
    let mut report = ApiLimits::default();
    report.requests.remaining = Some(17);
    let attempt = ledger.capture(epoch, name).unwrap();
    ledger.report(attempt, name, "gpt-5.4", report);
    app.limits.push(crate::runtime::member::Limit {
        name: format!("{}five_hour", super::super::super::OPENAI_LIMIT),
        used: 0.91,
        resets: 0,
        status: "allowed".into(),
    });
    let view = |app: &App| app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
    let api = view(&app);
    for want in ["limits-OpenAI", "OpenAI API", "price unknown", "\"requests 17 left\"", "100 in (0% cached) · 10 out"] {
        assert!(api.contains(want), "{want}: {api}");
    }
    // an earlier plan request does not keep the plan row
    assert!(!api.contains("ChatGPT plan · subscription"), "{api}");
    // the key's limits are one line, not one under each member
    assert!(!api.contains("api-limits-0") && !api.contains("\"api-0\"") && api.matches("17 left").count() == 1, "{api}");
    assert!(!api.contains("Manage ChatGPT usage") && !api.contains("91%"), "{api}");
    let members = app.members_picker().to_json().to_string();
    assert!(members.contains("· API") && members.contains("17 left"), "{members}");
    ledger.select_api(false);
    ledger.report(attempt, name, "gpt-5.4", report);
    let plan = view(&app);
    assert!(plan.contains("Manage ChatGPT usage") && plan.contains("91%") && !plan.contains("17 left"), "{plan}");
    // on the plan no API dollars, though some are kept
    assert!(plan.contains("· ChatGPT plan\"") && !plan.contains("OpenAI API") && !plan.contains("api-exclusions"), "{plan}");
    // signed out: no plan, no limits, one line that says so
    app.sign_stamp.2 = false;
    let out = view(&app);
    assert!(!out.contains("ChatGPT plan") && !out.contains("91%") && !out.contains("Manage ChatGPT usage"), "{out}");
    assert!(out.contains("\"signed-out\"") && out.contains("· not signed in\""), "{out}");

    // no OpenAI member and no key: no OpenAI section
    app.limits.clear();
    app.agents[0].harness = crate::harness::Kind::Claude;
    for removed in [false, true] {
        app.agents[0].removed = removed;
        let history = view(&app);
        assert!(!history.contains("OpenAI") && !history.contains("Manage ChatGPT usage"), "{history}");
    }
}

#[test]
fn the_usage_limits_are_in_the_spend_sheet_and_a_warning_is_said_once() {
    use crate::runtime::member::{AgentEvent, Limit};
    let mut app = app();
    let limits = |used: f64, status: &str| {
        AgentEvent::Limits(vec![Limit { name: "seven_day".into(), used, resets: chrono::Local::now().timestamp() + 3600, status: status.into() }])
    };
    let cards = |app: &App| app.entries.iter().filter(|e| e.topic == "limit").count();
    // on a subscription: Spend shows its limits
    app.agents[0].init = Some(crate::runtime::member::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = crate::store::Paid::Plan;
    let card = |app: &App| app.node(app.entries.iter().rposition(|e| e.topic == "limit").unwrap(), false, false).to_json().to_string();
    app.agent_event(0, limits(0.75, "allowed"));
    assert_eq!(cards(&app), 0);
    app.panel = Some((Panel::Spend, 0));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for want in ["7-day limit · 75%", " · resets "] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // every member's calls report it: one word as it turns, another
    // when it is reached
    app.agent_event(0, limits(0.92, "allowed_warning"));
    app.agent_event(0, limits(0.93, "allowed_warning"));
    // a card: a gauge, the head in bold, when it resets, its bar
    assert_eq!(cards(&app), 1);
    let c = card(&app);
    for want in ["The account's Claude 7-day usage limit is 92% used", " · resets ", "\"gauge\"", "\"92%\"", "\"warning\""] {
        assert!(c.contains(want), "{want} missing: {c}");
    }
    app.agent_event(0, limits(1.0, "rejected"));
    assert_eq!(cards(&app), 2);
    let c = card(&app);
    assert!(c.contains("The account's Claude 7-day usage limit is reached") && c.contains("\"error\""), "{c}");
    // an event with only the other window keeps this one, and its
    // state, so it is not said again when it comes back
    app.agent_event(0, AgentEvent::Limits(vec![Limit { name: "five_hour".into(), used: 0.1, resets: 0, status: "allowed".into() }]));
    assert_eq!(app.limits.len(), 2);
    app.agent_event(0, limits(1.0, "rejected"));
    assert_eq!(cards(&app), 2);
    // an OpenAI member's plan's are under OpenAI; its row is its plan's,
    // not $0.00; with no Claude member no Claude limits
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.sign_stamp.2 = true;
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    assert!(s.contains(crate::app::PLAN_USAGE) && !s.contains("-hour limit") && !s.contains("-day limit"), "{s}");
    app.agent_event(0, AgentEvent::Limits(vec![Limit { name: "openai_seven_day".into(), used: 0.85, resets: 0, status: "allowed".into() }]));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for want in ["limits-OpenAI", "7-day limit · 85%", "ChatGPT plan"] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    assert!(!s.contains("limits-Claude") && !s.contains("7-day limit · 100%"), "{s}");
}

/// A limit whose reset time has passed shows no reset time: Tern and the
/// terminal say its share is old and fade its bar until a new one comes.
#[test]
fn a_limit_past_its_reset_is_said_to_be_old_and_faded() {
    use crate::runtime::member::{AgentEvent, Limit};
    let mut app = TerminalApp::new(app());
    app.agents[0].init = Some(crate::runtime::member::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = crate::store::Paid::Plan;
    let past = chrono::Local::now().timestamp() - 60;
    app.agent_event(0, AgentEvent::Limits(vec![Limit { name: "seven_day".into(), used: 0.93, resets: past, status: "allowed".into() }]));
    app.panel = Some((Panel::Spend, 0));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    let caption = format!("7-day limit · 93% · {}", super::super::super::RESET_PASSED);
    assert!(s.contains(&caption) && s.contains("\"role\":\"collab.stale\"") && !s.contains("resets"), "{s}");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::super::buffer_text(term.backend().buffer(), false);
    let colored = super::super::super::buffer_text(term.backend().buffer(), true);
    let line = format!("7-day limit  {} 93% · {}", super::super::super::meter(0.93, 20), super::super::super::RESET_PASSED);
    assert!(text.contains(&line), "missing {line}: {text}");
    assert!(colored.contains(&format!("\x1b[90m{}", super::super::super::meter(0.93, 20))), "{colored}");
}

#[test]
fn spend_thresholds_include_antigravity_context_history() {
    let mut app = TerminalApp::offline(&["alice", "olga", "gemini"]);
    app.agents[0].contexts.extend([100_000, 30_000]);
    app.agents[1].harness = crate::harness::Kind::OpenAi;
    app.agents[1].contexts.extend([60_000, 120_000, 80_000]);
    let a = &mut app.agents[2];
    a.harness = crate::harness::Kind::Antigravity;
    a.contexts.extend([40_000, 20_000]);
    app.panel = Some((Panel::Spend, 0));
    app.spend_detail = Some(2);

    // collab compacts every platform's members alike: one chart, a series
    // each, its thresholds said for all
    let nodes: Vec<_> = app.spend().iter().map(Node::to_json).collect();
    let all = &nodes.iter().find(|n| n["p"]["key"] == "contexts").unwrap()["p"];
    assert_eq!(
        all["series"],
        serde_json::json!([
            {"label": "@alice", "token": "accent", "values": [100.0, 30.0]},
            {"label": "@olga", "token": "syntaxNumber", "values": [60.0, 120.0, 80.0]},
            {"label": "@gemini", "token": "warning", "values": [40.0, 20.0]}
        ])
    );
    assert_eq!(all["marks"][0]["value"], 100.0);
    assert_eq!(
        all["summary"],
        "context at each turn's end; a merge compacts past 100K, a turn past 150K (200K with a task); each only 20K above the size after a compaction"
    );
    assert_eq!(nodes.iter().filter(|n| n["p"]["key"].as_str().is_some_and(|k| k.starts_with("contexts"))).count(), 1);

    // the terminal: the same words once, a legend, and one plot with a dot color a member
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 60)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = super::super::super::buffer_text(term.backend().buffer(), false);
    assert_eq!(s.matches("context at each turn's end").count(), 1, "{s}");
    assert!(s.contains("each only 20K above the size after a compaction") && !s.contains("collab does not auto-compact"), "{s}");
    assert!(s.contains("● @alice 30K  ● @olga 80K  ● @gemini 20K"), "{s}");
    assert!(s.contains("120K ") && s.contains("100K ") && s.contains("┄") && s.contains("  0K "), "{s}");
    let dots: std::collections::HashSet<_> = term.backend().buffer().content.iter().filter(|c| c.symbol() == "•").map(|c| c.fg).collect();
    assert_eq!(dots.len(), 3, "{s}");
}

#[test]
fn spend_context_menu_keeps_colors_and_picks_only_charted_members() {
    let mut app = App::offline(&["alice", "bob", "carol", "dave"]);
    for (a, v) in app.agents.iter_mut().zip([[20_000, 40_000], [300_000, 280_000], [50_000, 20_000]]) {
        a.contexts.extend(v);
    }
    app.on_msg(Msg::Spend);
    // the drawn series, and each checkbox's label and state while Members is open
    let graph = |app: &App| {
        let nodes: Vec<_> = app.spend().iter().map(Node::to_json).collect();
        let node = |key| nodes.iter().find(|n| n["p"]["key"] == key).unwrap();
        let menu = node("context-menu");
        let boxes = menu["c"][1]["c"].as_array().map_or(Vec::new(), |labels| {
            labels.iter().map(|l| (l["c"][1]["p"]["text"].as_str().unwrap().to_owned(), l["c"][0]["p"]["checked"].as_bool().unwrap())).collect()
        });
        (node("contexts")["p"]["series"].as_array().unwrap().clone(), boxes)
    };
    let button = |app: &App| app.spend().iter().map(Node::to_json).find(|n| n["p"]["key"] == "context-menu").unwrap()["c"][0]["p"]["text"].clone();
    assert_eq!(button(&app), "Members");
    let (all, boxes) = graph(&app);
    assert_eq!((all.len(), boxes.len()), (3, 0));
    // tern's own legend names the lines: no buttons of collab's, no rule
    assert_eq!(all.iter().map(|s| s["label"].as_str().unwrap()).collect::<Vec<_>>(), ["@alice", "@bob", "@carol"]);
    assert!(!SHEET.contains("context-legend") && !SHEET.contains(".lg"));
    app.on_msg(Msg::SpendContext(3));
    assert_eq!(graph(&app).0, all);
    app.on_msg(Msg::SpendMembers(true));
    let boxes = graph(&app).1;
    assert_eq!(boxes, [("@alice".to_owned(), false), ("@bob".to_owned(), false), ("@carol".to_owned(), false)]);
    app.on_msg(Msg::SpendMembers(false));

    // Members opens and closes the row of tern's checkboxes; a flip in it
    // reaches collab as the terminal legend's click does
    let events = [
        (r#"{"ev":"action","sf":"s1","id":"layer.context-menu.members","act":"click"}"#, true),
        (r#"{"ev":"action","sf":"s1","id":"layer.context-menu.members","act":"click"}"#, false),
        (r#"{"ev":"action","sf":"s1","id":"layer.context-menu.members","act":"click"}"#, true),
        (r#"{"ev":"change","sf":"s1","id":"layer.context-menu.context-members.0.0","name":"member","value":"0","checked":true}"#, true),
    ];
    let fake = Fake(Default::default(), events.iter().map(|(e, _)| format!("\x1b_tsp;e;{e}\x1b\\").into_bytes()).collect());
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    for (event, open) in events {
        let menu = app.spend().into_iter().find(|n| n.to_json()["p"]["key"] == "context-menu").unwrap();
        session.render(sf, View::new().main(ui::col()).layer(ui::col().child(menu))).unwrap();
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for {event}") };
        app.on_msg(msg);
        assert_eq!(app.spend.context_menu, open, "{event}");
    }
    assert_eq!(graph(&app).0, [all[0].clone()]);
    app.on_msg(Msg::SpendContext(2));
    let (drawn, boxes) = graph(&app);
    assert_eq!(drawn, [all[0].clone(), all[2].clone()]);
    assert_eq!(boxes.iter().map(|(_, on)| *on).collect::<Vec<_>>(), [true, false, true]);
    // the closed button tells the chart is narrowed
    app.on_msg(Msg::SpendMembers(false));
    assert_eq!(graph(&app).1, []);
    assert_eq!(button(&app), "Members · 2");

    app.on_msg(Msg::SpendContext(0));
    assert_eq!(graph(&app).0, [all[2].clone()]);
    app.on_msg(Msg::SpendContext(2));
    assert_eq!(graph(&app).0, all);

    app.on_msg(Msg::SpendContext(0));
    app.on_msg(Msg::ClosePanel);
    app.on_msg(Msg::SpendContext(1));
    app.on_msg(Msg::Spend);
    assert_eq!(graph(&app).0, all);

    app.on_msg(Msg::SpendContext(0));
    app.agents[0].contexts.clear();
    assert_eq!(graph(&app).0, [all[1].clone(), all[2].clone()]);
    app.on_msg(Msg::SpendContext(2));
    app.remove("carol");
    assert_eq!(graph(&app).0, [all[1].clone()]);
    app.agents[2].removed = false;
    assert_eq!(graph(&app).0, [all[1].clone(), all[2].clone()]);

    app.agents[2].contexts[1] = 22_000;
    assert_eq!(graph(&app).0[1]["values"], serde_json::json!([50.0, 22.0]));
}

#[test]
fn clicking_the_terminal_context_legend_filters_the_plot_and_its_scale() {
    let mut app = TerminalApp::offline(&["alice", "bob", "gemini", "carol"]);
    for (a, c) in app.agents.iter_mut().zip([50_000, 300_000, 20_000, 240_000]) {
        a.contexts.push(c);
    }
    app.panel = Some((Panel::Spend, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(42, 25)).unwrap();
    let draw = |term: &mut ratatui::Terminal<ratatui::backend::TestBackend>, app: &TerminalApp| {
        term.draw(|f| app.draw(f)).unwrap();
        super::super::super::buffer_text(term.backend().buffer(), false)
    };
    let click = |screen: &str, name: &str, app: &mut TerminalApp| {
        let (y, x) = screen.lines().enumerate().find_map(|(y, s)| s.find(name).map(|x| (y, s[..x].chars().count()))).expect("visible legend name");
        app.click(ratatui::layout::Position::new(x as u16, y as u16));
    };
    let all = draw(&mut term, &app);
    assert!(all.contains("300K "));
    click(&all, "@alice 50K", &mut app);
    assert_eq!(app.context_selection(), [0]);
    let filtered = draw(&mut term, &app);
    assert!(filtered.contains("│100K ") || filtered.contains("│ 100K "), "{filtered}");
    assert!(!filtered.contains("│300K ") && !filtered.contains("│ 300K "), "{filtered}");
    click(&filtered, "@gemini 20K", &mut app);
    assert_eq!(app.context_selection(), [0, 2]);
    let _ = draw(&mut term, &app);
    app.panel = Some((Panel::Spend, 3));
    let scrolled = draw(&mut term, &app);
    click(&scrolled, "@gemini 20K", &mut app);
    assert_eq!(app.context_selection(), [0]);
    let scrolled = draw(&mut term, &app);
    click(&scrolled, "@alice 50K", &mut app);
    assert!(app.context_selection().is_empty());
}

#[test]
fn the_terminal_context_chart_draws_one_sample_once_and_keeps_every_key() {
    // a new member's one turn is one dot, not a line across the chart
    let one = [40.0];
    let plotted = super::super::super::render::plot(&[(ratatui::style::Color::Cyan, &one)], Some(100.0), "K", 60, 6);
    let dots: usize = plotted.iter().flat_map(|l| &l.spans).filter(|s| s.content.starts_with('•')).map(|s| s.content.chars().count()).sum();
    assert_eq!(dots, 1);

    // a narrow terminal wraps the legend: the last member's key stays
    let mut app = TerminalApp::offline(&["alice", "olga", "gemini"]);
    for (a, c) in app.agents.iter_mut().zip([30_000, 80_000, 20_000]) {
        a.contexts.push(c);
    }
    app.panel = Some((Panel::Spend, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 60)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = super::super::super::buffer_text(term.backend().buffer(), false);
    assert!(s.contains("● @gemini 20K"), "{s}");
    let dots = term.backend().buffer().content.iter().filter(|c| c.symbol() == "•").count();
    assert_eq!(dots, 3, "{s}");
}

/// The Spend sheet's frame with a Claude, an OpenAI and an Antigravity
/// member's context histories: FRAMES frames (10000), Tern's nodes or, with
/// TERMINAL set, the terminal's draw.
#[test]
#[ignore]
fn spend_contexts_frame() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = TerminalApp::offline(&["alice", "olga", "gemini"]);
    app.agents[1].harness = crate::harness::Kind::OpenAi;
    app.agents[2].harness = crate::harness::Kind::Antigravity;
    for (i, a) in app.agents.iter_mut().enumerate() {
        a.contexts.extend((0..50u64).map(|t| 20_000 + (t * 7_919 + i as u64 * 13_000) % 180_000));
    }
    app.panel = Some((Panel::Spend, 0));
    let n: u32 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(10_000);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 50)).unwrap();
    let terminal = std::env::var_os("TERMINAL").is_some();
    let mut frame = || {
        if terminal {
            term.draw(|f| app.draw(f)).unwrap();
        } else {
            drop(std::hint::black_box(app.spend()));
        }
    };
    frame();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        frame();
    }
    let took = start.elapsed();
    if n > 0 {
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
        println!("{:.2} allocations, {:.2} bytes, {:?} per frame", allocs as f64 / n as f64, bytes as f64 / n as f64, took / n);
    }
}

#[test]
fn the_spend_seg_opens_what_the_group_spent() {
    let mut app = app();
    app.tern = true;
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let sheet = |app: &App| {
        let view = app.view();
        let mut o = view.regions()[2].expect("the layer").child_nodes()[0].to_json();
        assert_eq!((&o["p"]["head"], &o["p"]["actions"]["outside"]), (&serde_json::json!("Usage"), &serde_json::json!("close")));
        // the provider sections are spend_puts_each_provider_under_its_heading's
        if let Some(c) = o["c"].as_array_mut() {
            c.retain(|n| !n["p"]["key"].as_str().is_some_and(|k| k.starts_with("limits-")));
        }
        // a window in the middle, as the Branch picker: no side, large, dimmed behind
        assert_eq!((&o["p"]["side"], &o["p"]["size"], &o["p"]["modal"]), (&serde_json::Value::Null, &serde_json::json!("lg"), &serde_json::json!(true)));
        o
    };
    // nothing measured yet: the spend tile and the members, no means
    app.agents[0].on_turn_end(Some(1.5), 0);
    (app.agents[0].context, app.agents[0].window) = (130_000, 1_000_000);
    app.open_spend();
    let o = sheet(&app);
    // tern's documented stat tiles, not omp's usage roles
    assert_eq!(o["c"][0]["k"], serde_json::json!("stats"));
    let tiles = o["c"][0]["p"]["items"].as_array().unwrap();
    assert_eq!(tiles.len(), 1);
    assert_eq!(tiles[0]["value"], serde_json::json!("$1.50"));
    let members = o["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "members").unwrap().to_string();
    // Alice's login route is unknown but her reported USD is known.
    assert!(members.contains("@alice") && members.contains("$1.50 reported") && members.contains("login not known"), "{members}");
    // each merge's group cost and each task's cost: their means, and
    // the merges in task order as a line
    // a cost never counted, $0, is no task's cost
    for (task, name, v) in [(7, "group cost", 4.0), (8, "group cost", 2.0), (8, "cost", 1.0), (9, "cost", 0.0), (9, "group cost", 0.0)] {
        app.hub.add_metric(task, "collab", name, v, Some("$"), None, None).unwrap();
    }
    // a part a member gave back is no task's cost
    app.hub.add_cost_part(8, 50.0, crate::store::Paid::Api).unwrap();
    let o = sheet(&app);
    let tiles = o["c"][0]["p"]["items"].as_array().unwrap();
    let said: Vec<_> = tiles.iter().map(|t| (t["label"].clone(), t["value"].clone(), t["sub"].clone())).collect();
    assert_eq!(
        said,
        [
            (serde_json::json!("Reported USD"), serde_json::json!("$1.50"), serde_json::json!("from reports")),
            (serde_json::json!("USD per merge"), serde_json::json!("$3.00"), serde_json::json!("mean of 2")),
            (serde_json::json!("USD per task"), serde_json::json!("$1.00"), serde_json::json!("mean of 1")),
        ]
    );
    let chart = o["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "merges").unwrap().to_string();
    assert!(chart.contains("Reported USD per merge · $4.00 → $2.00"), "{chart}");
    // each member's context at its turns' ends: a compaction is a drop,
    // the merge's threshold a mark
    app.agents[0].on_turn_end(Some(1.5), 0);
    app.agents[0].context = 40_000;
    app.agents[0].on_turn_end(Some(1.6), 0);
    let o = sheet(&app);
    let p = &o["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "contexts").expect("the context chart")["p"];
    assert_eq!(p["series"], serde_json::json!([{"label": "@alice", "token": "accent", "values": [130.0, 40.0]}]));
    assert_eq!(p["marks"][0]["value"], serde_json::json!(100.0));
    let ix = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash x".into(), String::new());
    app.entries[ix].at = "14:03".into();
    let o = sheet(&app);
    let keys: Vec<_> = o["c"].as_array().unwrap().iter().filter_map(|n| n["p"]["key"].as_str()).collect();
    assert!(!keys.contains(&"activity"), "old tool-call map is present");
    assert!(keys.windows(2).any(|pair| pair == ["activity-calendar", "members"]), "{keys:?}");
    // past MERGE_POINTS merges the line has the last ones, the tile all
    // of them
    for task in 10..10 + MERGE_POINTS as i64 {
        app.hub.add_metric(task, "collab", "group cost", task as f64, Some("$"), None, None).unwrap();
    }
    let o = sheet(&app);
    assert_eq!(o["c"][0]["p"]["items"][1]["sub"], serde_json::json!(format!("mean of {}", MERGE_POINTS + 2)));
    let merge = |o: &serde_json::Value| o["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "merges").unwrap()["p"].clone();
    let p = merge(&o);
    assert_eq!(p["series"].as_array().unwrap().len(), MERGE_POINTS);
    assert!(p["series"].as_array().unwrap().iter().all(|point| point.get("title").is_none()));
    let summary = format!("Reported USD per merge, the {MERGE_POINTS} highest-numbered tasks · $10.00 → ${:.2}", (9 + MERGE_POINTS) as f64);
    assert_eq!(p["summary"], serde_json::json!(summary));
    // a low-numbered task merged last: in the tile's mean, not in the
    // line of the highest-numbered tasks, as its summary says
    app.hub.add_metric(5, "collab", "group cost", 50.0, Some("$"), None, None).unwrap();
    let o = sheet(&app);
    assert_eq!(o["c"][0]["p"]["items"][1]["sub"], serde_json::json!(format!("mean of {}", MERGE_POINTS + 3)));
    let p = merge(&o);
    assert_eq!((p["series"].as_array().unwrap().len(), &p["summary"]), (MERGE_POINTS, &serde_json::json!(summary)));
    app.surface.browser = true;
    let web = app.spend().into_iter().map(|node| node.to_json()).find(|node| node["p"]["key"] == "merges").unwrap();
    let points = web["p"]["series"].as_array().unwrap();
    for (task, point) in (10..10 + MERGE_POINTS).zip(points) {
        assert_eq!(point["value"], serde_json::json!(task as f64));
        assert_eq!(point["title"], serde_json::json!(format!("Task {task}")));
        assert!(point.get("label").is_none());
    }
    app.surface.browser = false;
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn spend_lists_members_in_name_order() {
    let names = ["claude", "z", "clara"];
    let app = App::offline(&names);
    let spend = app.spend();
    let list = spend.iter().find(|node| node.props()["key"] == "members").unwrap();
    let listed: Vec<_> = list.child_nodes().iter().map(|node| node.props()["label"].as_str().unwrap()).collect();
    assert_eq!(listed, ["@clara", "@claude", "@z"]);
}

#[test]
fn the_context_picker_says_a_member_in_a_turn_answers_after_it() {
    let mut app = app();
    app.tern = true;
    app.agents[0].status = Status::Working;
    (app.agents[0].context, app.agents[0].window) = (40_000, 1_000_000);
    app.submit("/context");
    let picker = app.context_picker().to_json().to_string();
    assert!(picker.contains("40k of 1m tokens; its table by category comes once @alice's turn ends") && picker.contains("\"asked\""), "{picker}");
    // compacted, its size is unknown until its next reply counts it, not 0K
    app.agents[0].context = 0;
    let picker = app.context_picker().to_json().to_string();
    assert!(picker.contains("? of 1m tokens; its table") && !picker.contains("\"0 of"), "{picker}");
    app.agents[0].context = 40_000;
    // its close and count are Tern's own: its esc key, Done on phones (1692)
    assert!(picker.contains(r#""role":"collab.context""#) && !SHEET.contains(".pk-esc::before") && !SHEET.contains("\n.pk-count {"), "{picker}");
    // a saved table shows at once, its messages at the count now
    let row = |c: &str, n: u64, s: f64| (c.to_owned(), n, s);
    let u = crate::app::Usage {
        model: "m".into(),
        used: 30_000,
        window: 1_000_000,
        rows: vec![row("System prompt", 20_000, 2.0), row("Messages", 10_000, 1.0), row("Free space", 970_000, 97.0)],
        request_cache: None,
    };
    app.usages.insert("alice".into(), u);
    let picker = app.context_picker().to_json().to_string();
    assert!(!picker.contains("its table by category") && picker.contains("40k of 1m") && picker.contains("20k · 2%"), "{picker}");
}

#[test]
fn the_context_picker_does_not_promise_antigravity_categories() {
    let mut app = app();
    app.tern = true;
    let a = &mut app.agents[0];
    (a.harness, a.status) = (crate::harness::Kind::Antigravity, Status::Working);
    (a.context, a.window) = (326_600, 1_000_000);
    app.submit("/context");
    let picker = app.context_picker().to_json().to_string();
    assert!(picker.contains("326.6k of 1m tokens. Antigravity does not report context by category."), "{picker}");
    assert!(!picker.contains("comes once") && !picker.contains("\"asked\""), "{picker}");
    app.agents[0].window = 0;
    let picker = app.context_picker().to_json().to_string();
    assert!(picker.contains("326.6k tokens. Antigravity does not report context by category."), "{picker}");
}

/// tern's Context list, its table and the
/// member's card say one size, of the model it runs, in one form, where a
/// turn's end says 1m for each.
#[test]
fn the_context_list_its_table_and_the_card_say_one_size() {
    use crate::runtime::member::AgentEvent;
    for (model, window, said) in [("claude-fable-5-2", 1_000_000, "1m"), ("claude-opus-5-5", 400_000, "400k"), ("claude-sonnet-5-5", 200_000, "200k")] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();
        app.tern = true;
        app.paths = crate::platform::paths::Paths::new(dir.path().into(), dir.path().join("unused.sock"));
        app.agent_event(0, AgentEvent::Init(crate::runtime::member::Init { model: model.into(), ..Default::default() }));
        app.agents[0].context_asked = true;
        app.agent_event(0, AgentEvent::CommandReply(crate::app::tests::context_table(model, said)));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
        app.submit("/context");
        let picker = app.context_picker().to_json().to_string();
        let size = format!("129.5k of {said}");
        assert!(picker.contains(&format!(r#""{size} tokens""#)) && picker.contains(&format!(r#""{size}""#)), "{model}: {picker}");
        let card = tray_card(&app.agents[0], None, "").to_json();
        let meter = card.to_string();
        let value = 129_500.0 / window as f64;
        assert!(meter.contains(&format!(r#""value":{value}"#)), "{model}: {meter}");
    }
}

/// An OpenAI member's Context is its last request's tokens, not
/// the wrapper's "total tokens only"; compacted or with none, it says why.
#[test]
fn the_context_picker_shows_an_openai_members_last_request() {
    let mut app = app();
    app.tern = true;
    let a = &mut app.agents[0];
    (a.harness, a.model, a.status) = (crate::harness::Kind::OpenAi, Some("openai/gpt-daybreak-blue-latest".into()), Status::Idle);
    (a.context, a.window) = (0, 272_000);
    app.submit("/context");
    let picker = |app: &App| app.context_picker().to_json().to_string();
    let p = picker(&app);
    assert!(p.contains("@alice has sent no request in this conversation") && !p.contains("total tokens only"), "{p}");
    // input 100K of which 80K cached, output 2K of which 1.5K reasoning;
    // its kept prompt's parts by size, the rest its messages
    (app.agents[0].context, app.agents[0].last) = (102_000, [100_000, 80_000, 2_000, 1_500]);
    app.agents[0].session = Some("s1".into());
    app.agents[0].prompt_tokens = Some(("s1".into(), [1_100, 700, 400, 3_200]));
    let p = picker(&app);
    for row in [
        r#""total":"gpt-daybreak-blue-latest""#,
        r#""last request · cached 80K · new 20K""#,
        "102k of 272k",
        "System prompt ~",
        "1.1k · 0.4%",
        "AGENTS.md ~",
        "Skills ~",
        "Tools ~",
        "3.2k · 1.2%",
        "Messages",
        "94.6k · 34.8%",
        "Reasoning",
        "1.5k",
        "Answer",
        "500",
        "Free space",
        "142.8k",
        "Autocompact buffer",
        "27.2k · 10%",
    ] {
        assert!(p.contains(row), "{row}: {p}");
    }
    // after a restart, before its first turn: its session's, not "no context"
    app.agents[0].status = Status::NotStarted;
    let p = picker(&app);
    assert!(p.contains("Messages") && !p.contains("is not running"), "{p}");
    // compacted: the last request held the context before it
    (app.agents[0].context, app.agents[0].last_compact) = (0, true);
    let p = picker(&app);
    assert!(p.contains("@alice's context was compacted: its size comes with its next request") && !p.contains("Messages"), "{p}");
    app.agents[0].status = Status::Idle;
    let p = picker(&app);
    // the word, not "?", in the list and on its card; no empty bar
    assert!(p.contains("compacted · 272k tokens") && !p.contains("? of"), "{p}");
    let card = tray_card(&app.agents[0], None, "").to_json().to_string();
    assert!(card.contains(r#""compacted""#) && !card.contains("\"meter\""), "{card}");
    // its next request counts it: the word goes
    app.agent_event(0, crate::runtime::member::AgentEvent::Context(30_000, None));
    let card = tray_card(&app.agents[0], None, "").to_json().to_string();
    assert!(!card.contains(r#""compacted""#) && card.contains("\"meter\""), "{card}");
    assert!(picker(&app).contains("30k of 272k tokens"));
    // a session with no request at all keeps "?"
    (app.agents[0].context, app.agents[0].last_compact, app.agents[0].last) = (0, false, [0; 4]);
    assert!(picker(&app).contains("? of 272k tokens"));
    app.agents[0].status = Status::NotStarted;
    assert!(picker(&app).contains("@alice has sent no request in this conversation"));
}

#[test]
fn a_saved_context_table_is_brought_to_the_count_now() {
    let row = |c: &str, n: u64, s: f64| (c.to_owned(), n, s);
    let u = crate::app::Usage {
        model: "m".into(),
        used: 30_000,
        window: 1_000_000,
        rows: vec![row("System prompt", 20_000, 2.0), row("Messages", 10_000, 1.0), row("Free space", 970_000, 97.0)],
        request_cache: None,
    };
    let now = super::super::super::live(&u, 45_000);
    assert_eq!(now.used, 45_000);
    assert_eq!(now.rows, [row("System prompt", 20_000, 2.0), row("Messages", 25_000, 2.5), row("Free space", 955_000, 95.5)]);
    // no count yet: the table as it was
    assert_eq!(super::super::super::live(&u, 0), u);
}

#[test]
fn the_chatgpt_plan_and_usage_link_appear_in_spend_not_on_the_card() {
    let mut app = app();
    app.tern = true;
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].model = Some("openai/gpt-6-sol".into());
    app.agents[0].tokens = [1, 16_000, 15_000, 324];
    app.sign_stamp.2 = true;
    for status in [Status::Idle, Status::NotStarted] {
        app.agents[0].status = status;
        let card = tray_card(&app.agents[0], None, "").to_json();
        assert_eq!(card["c"].as_array().unwrap().len(), 3, "{card}");
        let card = card.to_string();
        assert!(!card.contains("ChatGPT plan") && !card.contains(crate::harness::openai::MANAGE_USAGE), "{card}");
    }
    app.panel = Some((Panel::Spend, 0));
    let view = |app: &App| app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
    let label = "Manage ChatGPT usage";
    let counts = "16K in, 15K cached, 324 out in 1 request";
    let screen = view(&app);
    assert!(screen.contains("ChatGPT plan") && screen.contains(crate::harness::openai::MANAGE_USAGE), "{screen}");
    assert!(screen.find("ChatGPT plan").unwrap() < screen.find(label).unwrap(), "{screen}");
    assert!(!screen.contains(counts), "{screen}");
    app.on_msg(Msg::SpendDetail(0));
    assert!(view(&app).contains(counts));
    app.on_msg(Msg::SpendDetail(0));
    assert!(!view(&app).contains(counts));
    app.on_msg(Msg::SpendDetail(0));
    app.on_msg(Msg::ClosePanel);
    app.on_msg(Msg::Spend);
    assert!(!view(&app).contains(counts));
    app.agents[0].harness = crate::harness::Kind::Claude;
    assert!(!view(&app).contains(label));
}
