use super::*;
use crate::agents::ContextFor;

#[test]
fn codex_context_is_not_requested_after_a_turn_or_from_the_picker() {
    let mut app = app();
    app.tern = true;
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    app.submit("/context @alice");
    assert!(!app.events.context_auto.contains("alice"));
    assert!(!app.agents[0].context_waits());
    assert!(!shown(&app).iter().any(|t| t.contains("could not reach @alice")));
}

#[test]
fn a_context_reply_goes_to_its_sheet_not_the_stream() {
    // as Claude Code 2.1 wrote it, its later tables cut short
    let reply = "## Context Usage\n\n**Model:** claude-opus-5-5  \n**Tokens:** 14.6k / 1m (1%)\n\n### Estimated usage by category\n\n\
            | Category | Tokens | Percentage |\n|----------|--------|------------|\n| System prompt | 2.7k | 0.3% |\n| Custom agents | 85 | 0.0% |\n\
            | Messages | 10 | 0.0% |\n| Free space | 952.4k | 95.2% |\n| Autocompact buffer | 33k | 3.3% |\n\n### Custom Agents\n\n\
            | Agent Type | Source | Tokens |\n|------------|--------|--------|\n| codex:codex-rescue | Plugin | 85 |\n";
    let u = usage(reply).expect("read");
    assert_eq!((u.model.as_str(), u.used, u.window), ("claude-opus-5-5", 14_600, 1_000_000));
    let rows: Vec<_> = u.rows.iter().map(|(c, n, s)| (c.as_str(), *n, *s)).collect();
    assert_eq!(
        rows,
        [("System prompt", 2700, 0.3), ("Custom agents", 85, 0.0), ("Messages", 10, 0.0), ("Free space", 952_400, 95.2), ("Autocompact buffer", 33_000, 3.3)]
    );
    assert!(usage("## Context\nsomething else").is_none());
    // a member's own text that only looks like it stays in the stream
    let mut own = app();
    own.tern = true;
    own.agent_event(0, AgentEvent::Text(reply.into()));
    assert_eq!(own.entries.len(), 1);
    assert!(own.usages.is_empty());
    // asked mid-turn: the picker opens at once on it, asked once
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    app.tern = true;
    app.agents[0].status = Status::Working;
    app.submit("/context @alice");
    assert!(app.panel == Some((Panel::Context, 0)) && app.context_pick == "alice");
    assert!(app.agents[0].context_waits());
    app.panel = None;
    // its turn ends: the /context goes, and its reply fills the
    // picker without opening it, the stream has nothing
    app.agents[0].status = Status::Idle;
    app.agents[0].context_asked = true;
    app.agent_event(0, AgentEvent::Delta("## Context".into()));
    app.agent_event(0, AgentEvent::CommandReply(reply.into()));
    assert!(app.entries.is_empty());
    assert!(app.panel.is_none());
    assert_eq!(app.usages.get("alice"), Some(&u));
    // kept in collab's data: a restart has it at once, bob has none
    let kept = kept_usages(&app.paths, &["alice".into(), "bob".into()]);
    assert!(kept.len() == 1 && kept.get("alice") == Some(&u), "{kept:?}");
    // its turn's end ends the asking
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(!app.agents[0].context_asked);
    // no name, or one not in the group: how to use it
    app.submit("/context @nobody");
    assert!(shown(&app).last().is_some_and(|t| t.starts_with("/context @name")));
    // a Codex member's program says no categories: not "could not reach" it
    app.tern = false;
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.submit("/context @alice");
    assert_eq!(shown(&app).last().map(String::as_str), Some("@alice's program does not say what fills its context, only how much: see its facts"));
}

/// Claude Code 2.1.354, resumed after a restart that cut a background
/// command: it ends that command's notice with an empty result before the
/// member's first turn. Collab asks its own /context after that turn.
#[cfg(unix)]
#[test]
fn a_context_collab_asks_after_a_restart_stays_out_of_the_stream() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    app.tern = true;
    app.agents[0].status = Status::Working;
    let mut ends = 0;
    for e in crate::harness::claude::recorded("claude_resumed_context.jsonl") {
        let end = matches!(e, AgentEvent::TurnEnd { .. });
        app.agent_event(0, e);
        if end {
            ends += 1;
            // no process here takes it: as a sent /context leaves the member
            if ends == 1 {
                let a = &mut app.agents[0];
                (a.status, a.context_asked) = (Status::Working, true);
                a.context_replies.push_back(ContextFor::Collab);
            }
        }
    }
    assert_eq!(ends, 2);
    let said: Vec<_> = app.entries.iter().filter(|e| e.kind == Kind::Text).map(|e| e.text.as_str()).collect();
    assert_eq!(said, ["Done."]);
    assert_eq!(app.usages.get("alice").map(|u| u.used), Some(3200));
    assert!(context_file(&app.paths, "alice").exists());
}

#[test]
fn a_context_reply_collab_cannot_read_shows_only_to_the_person_who_asked() {
    // no process here takes it: as a sent /context leaves the member
    let sent = |app: &mut App, who| {
        let a = &mut app.agents[0];
        (a.status, a.context_asked) = (Status::Working, true);
        a.context_replies.push_back(who);
    };
    let reply = |app: &mut App, text: &str| app.agent_event(0, AgentEvent::CommandReply(text.into()));
    let said = |app: &App| app.entries.iter().filter(|e| e.kind == Kind::Text).map(|e| e.text.clone()).collect::<Vec<_>>();
    // the turn's end can come before the reply
    for late in [false, true] {
        let mut app = app();
        sent(&mut app, ContextFor::Collab);
        if late {
            app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
            assert!(!app.agents[0].context_asked);
        }
        // the person asks before collab's own is answered: each has its reply
        sent(&mut app, ContextFor::Person);
        reply(&mut app, "Context: a form collab does not know");
        assert!(said(&app).is_empty(), "late: {late}");
        // the member's own words are never held back
        app.agent_event(0, AgentEvent::Text("The tests passed.".into()));
        reply(&mut app, "Context: the person's");
        // nor is another command's reply
        reply(&mut app, "Another command's reply");
        assert_eq!(said(&app), ["The tests passed.", "Context: the person's", "Another command's reply"], "late: {late}");
    }
}

#[test]
fn tokens_are_written_as_claude_codes_context_writes_them() {
    let said: Vec<String> = [0, 823, 1_000, 14_600, 129_549, 129_550, 400_000, 999_960, 1_000_000, 1_400_000].into_iter().map(super::k).collect();
    assert_eq!(said, ["0", "823", "1k", "14.6k", "129.5k", "129.6k", "400k", "1000k", "1m", "1.4m"]);
}

/// The list said a turn's end's size (the model's largest),
/// the table its own /context's, and a table of the model before a
/// /model stayed: the list, the card and the table now say one size, of
/// the model it runs, in one form; the terminal's Context panel here,
/// tern's in tsp's tests.
#[test]
fn a_members_context_size_is_its_own_context_tables_for_the_model_it_runs() {
    let init = |model: &str| AgentEvent::Init(member_types::Init { model: model.into(), ..Default::default() });
    let end = |app: &mut App, window| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window, error: String::new(), retry: Never });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let dir = tempfile::tempdir().unwrap();
    // a turn's end says 1m for each; its context 0 (unknown) takes the table's
    for (model, window, said, context) in
        [("claude-fable-5-2", 1_000_000, "1m", 0), ("claude-opus-5-5", 400_000, "400k", 129_500), ("claude-sonnet-5-5", 200_000, "200k", 129_500)]
    {
        let mut app = app();
        app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
        app.agent_event(0, init(model));
        end(&mut app, 1_000_000);
        app.agents[0].context = context;
        app.agents[0].context_asked = true;
        app.agent_event(0, AgentEvent::CommandReply(context_table(model, said)));
        end(&mut app, 1_000_000);
        let size = format!("129.5k of {said}");
        assert_eq!((app.agents[0].window, super::of_window(&app.agents[0])), (window, size.clone()), "{model}");
        assert!(super::context_words(&app.agents[0]).contains(&format!("({size} tokens)")), "{model}");
        app.submit("/context");
        let s = draw(&mut app);
        assert!(s.contains(&format!("@alice  {size}")) && s.contains(&format!("{size}  {model}")), "{model}: {s}");
    }
    let mut app = app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    app.agent_event(0, init("claude-opus-5-5"));
    app.agents[0].context_asked = true;
    app.agent_event(0, AgentEvent::CommandReply(context_table("claude-opus-5-5", "400k")));
    // a restart has it from the kept table once the model is known
    let kept = kept_usages(&app.paths, &["alice".into()]);
    assert_eq!(kept.len(), 1);
    // /model: the table of the model before is not shown, nor kept, and the
    // size is unknown, not the model before's, until a turn's end gives it
    app.agent_event(0, AgentEvent::Model("claude-fable-5-2".into()));
    assert!(app.usages.is_empty() && kept_usages(&app.paths, &["alice".into()]).is_empty());
    assert_eq!(app.agents[0].window, 0);
    app.submit("/context");
    let s = draw(&mut app);
    assert!(!s.contains("400k") && !s.contains("claude-opus-5-5"), "{s}");
    end(&mut app, 1_000_000);
    assert_eq!(app.agents[0].window, 1_000_000);
    // after a restart: the kept table of its model gives the size, one of
    // another model goes ("[1m]" is the same model, an init with no model
    // is no other)
    for (model, window, has) in [("claude-opus-5-5[1m]", 400_000, true), ("", 400_000, true), ("claude-fable-5-2", 0, false)] {
        let mut app = super::tests::app();
        app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
        std::fs::write(context_file(&app.paths, "alice"), context_table("claude-opus-5-5", "400k")).unwrap();
        app.usages = kept.clone();
        app.agent_event(0, init(model));
        assert_eq!((app.agents[0].window, app.usages.contains_key("alice")), (window, has), "{model}");
    }
}

#[test]
fn a_turn_the_member_starts_itself_shows_it_working_until_its_end() {
    let mut app = app();
    app.agents[0].status = Status::Idle;
    // Claude Code's own turn on a background shell's end: no send started it
    app.agent_event(0, AgentEvent::Thinking("The tests ended.".into()));
    assert!(app.agents[0].status == Status::Working && app.agents[0].since.is_some());
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].status == Status::Idle);
}

#[test]
fn context_with_no_one_named_is_a_picker_with_the_picked_ones_table() {
    let mut app = App::offline(&["alice", "bob"]);
    app.submit("/context");
    assert!(app.panel == Some((Panel::Context, 0)) && app.context_pick == "alice");
    let rows = vec![("Messages".to_owned(), 30_000, 15.0), ("Free space".to_owned(), 150_000, 75.0)];
    app.usages.insert("bob".into(), Usage { model: "opus".into(), used: 50_000, window: 200_000, rows, request_cache: None });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    assert!(draw(&mut app).contains("@alice is not running: it has no context"));
    // ↓ the next member: one with a table kept is not asked again
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.context_pick, "bob");
    let s = draw(&mut app);
    assert!(s.contains("50k of 200k  opus") && s.contains("Messages                  30k  15.0%  █") && s.contains("Free space"), "{s}");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn antigravity_context_shows_only_the_total_and_why() {
    let mut app = App::offline(&["alice"]);
    let a = &mut app.agents[0];
    (a.harness, a.status) = (harness::Kind::Antigravity, Status::Working);
    (a.context, a.window) = (326_600, 1_000_000);
    let rows = vec![("Stale category".into(), 30_000, 15.0)];
    app.usages.insert("alice".into(), Usage { model: "opus".into(), used: 50_000, window: 200_000, rows, request_cache: None });
    app.submit("/context");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains("326.6k of 1m tokens. Antigravity does not") && s.contains("report context by category."), "{s}");
    assert!(!s.contains("comes once") && !s.contains("Stale category"), "{s}");
}

#[test]
fn openai_context_heading_fits_at_eighty_columns() {
    let mut app = App::offline(&["alice"]);
    let a = &mut app.agents[0];
    (a.harness, a.model, a.status) = (harness::Kind::OpenAi, Some("openai/gpt-daybreak-blue-latest".into()), Status::Idle);
    (a.context, a.window, a.last) = (54_700, 272_000, [54_681, 52_000, 19, 0]);
    app.submit("/context");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    let mut lines = s.lines();
    assert!(lines.any(|line| line.contains("54.7k of 272k  gpt-daybreak-blue-latest")), "{s}");
    assert!(lines.next().is_some_and(|line| line.contains("last request · cached 52K · new 2K")), "{s}");
}

#[test]
fn a_panel_scrolls_no_further_than_its_last_line() {
    let mut app = app();
    // twelve tasks whose titles wrap: more than the screen holds
    for n in 1..=12 {
        app.hub.add_task(&format!("number {n} {}", "word ".repeat(40)), "robin", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    draw(&mut app);
    for _ in 0..100 {
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    }
    let end = app.panel.unwrap().1;
    assert!(end > 0 && end == app.panel_end.get(), "{end}");
    // the last task (the oldest: newest first) at the bottom, above its
    // blank line and the border, over the composer
    let text = draw(&mut app);
    let lines: Vec<&str> = text.lines().collect();
    let prompt = lines.iter().rposition(|l| l.starts_with('>')).unwrap();
    assert!(text.contains("○ 1 · number 1 ") && lines[prompt - 4].contains("word") && lines[prompt - 2].contains("└"), "{text}");
    app.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    assert_eq!(app.panel.unwrap().1, end);
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.panel.is_none());
}

#[test]
fn antigravity_compacts_at_the_same_thresholds_but_not_for_a_stale_prompt() {
    let mut app = App::offline(&["alice", "bob"]);
    let a = &mut app.agents[0];
    a.harness = harness::Kind::Antigravity;
    a.status = Status::Working;
    // a session begun under another brief: its /compact does not attest
    // the new one, so a small context is not compacted for it
    a.context = 149_999;
    a.prompt_stale = true;
    let start = app.entries.len();
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    assert_eq!(app.entries.len(), start);
    // past 150k at a turn's end with no task under way it is, as any
    // member (no process takes it here: trying is the error)
    app.agents[0].status = Status::Working;
    app.agents[0].context = 150_000;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    assert!(app.entries[start..].iter().any(|e| e.text == "could not reach @alice: not running"));
    let start = app.entries.len();

    // If a request does reach one of these idle members, the missing process
    // causes a real connection error, even for the Antigravity member.
    app.agents[1].status = Status::Idle;
    app.submit("/compact @all");
    for member in ["alice", "bob"] {
        assert!(app.entries[start..].iter().any(|e| e.text == format!("could not reach @{member}: not running")));
    }
}

#[test]
fn an_unadvertised_antigravity_compaction_is_not_a_failed_or_billable_turn() {
    let mut app = App::offline(&["alice"]);
    let a = &mut app.agents[0];
    a.harness = harness::Kind::Antigravity;
    a.status = Status::Working;
    a.compacting = true;
    app.agent_event(0, AgentEvent::CompactUnavailable);
    assert!(app.entries.iter().any(|e| e.text.contains("did not advertise /compact. Try again after its next turn")));
    assert!(!app.entries.iter().any(|e| e.text.contains("could not reach")));
    assert!(app.hub.read(|s| s.turns("alice", 1)).unwrap().is_empty());
    assert!(app.agents[0].status == Status::Idle);
    assert!(!app.agents[0].compacting);

    // collab's own compaction of a session that cannot take it: no word
    let start = app.entries.len();
    let a = &mut app.agents[0];
    // sent: no longer waiting for a turn's end
    a.status = Status::Working;
    (a.compact_auto, a.compacting) = (true, true);
    app.agent_event(0, AgentEvent::CompactUnavailable);
    assert_eq!(app.entries.len(), start, "{:?}", app.entries[start..].iter().map(|e| &e.text).collect::<Vec<_>>());
    assert!(app.agents[0].status == Status::Idle && !app.agents[0].compacting);
    // the person's own /compact after it still says why
    app.agents[0].status = Status::Working;
    app.agents[0].compact().unwrap();
    assert!(!app.agents[0].compact_auto);
}

#[test]
fn antigravity_compaction_keeps_usage_without_marking_the_current_prompt_as_taken() {
    let mut app = App::offline(&["alice"]);
    let a = &mut app.agents[0];
    a.harness = harness::Kind::Antigravity;
    a.status = Status::Working;
    a.compacting = true;
    a.prompt_stale = true;
    app.agent_event(0, AgentEvent::Used([0, 2_409, 1_305, 88]));
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0, summary: None });
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].prompt_stale);
    assert_eq!(app.hub.read(|s| s.turns_between("alice", chrono::DateTime::UNIX_EPOCH, chrono::Utc::now())).unwrap(), [0, 2_409, 1_305, 88]);
}

#[test]
fn compaction_reports_new_tools_in_one_line() {
    let mut app = App::offline(&["alice"]);
    app.agent_event(0, AgentEvent::CompactedTools(vec!["job_status".into(), "compare_shots".into()]));
    assert_eq!(app.entries.last().unwrap().text, "@alice's compaction added tools: job_status, compare_shots");
}

#[test]
fn antigravity_compaction_without_usage_does_not_record_zero_tokens() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Antigravity;
    let end = |app: &mut App, usage| {
        app.agents[0].status = Status::Working;
        app.agents[0].compacting = true;
        if let Some(usage) = usage {
            app.agent_event(0, AgentEvent::Used(usage));
        }
        app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0, summary: None });
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
        assert!(app.agents[0].status == Status::Idle);
    };
    end(&mut app, None);
    assert!(app.hub.read(|s| s.turns("alice", 2)).unwrap().is_empty());
    end(&mut app, Some([0; 4]));
    end(&mut app, None);
    assert_eq!(app.hub.read(|s| s.turns("alice", 2)).unwrap().len(), 1);
}

/// An others member's counted use is kept with each of its turns and shown
/// in Spend, also after a restart; an Antigravity member of the same name
/// keeps its own totals.
#[test]
fn an_others_member_s_use_is_kept_by_its_turns_apart_from_antigravity_s() {
    let mut app = App::offline(&["alice"]);
    let shown = |app: &App| match app.member_usage(&app.agents[0]) {
        Some(super::super::spend::MemberUsage::Tokens(t)) => Some(t),
        _ => None,
    };
    let turn = |app: &mut App, used| {
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::Used(used));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    };
    // alice ran on Antigravity first
    app.agents[0].harness = harness::Kind::Antigravity;
    turn(&mut app, [0, 500, 100, 50]);
    let antigravity = app.hub.read(|s| s.kept_tokens("alice")).unwrap();
    app.agents[0].harness = harness::Kind::Others;
    app.agents[0].tokens = [0; 4];
    app.agent_event(0, AgentEvent::Provider("others/a".into()));
    app.agent_event(0, AgentEvent::Session("others-1".into()));
    assert_eq!(shown(&app), None);
    turn(&mut app, [1, 1_000, 200, 30]);
    // a /model to endpoint b while a turn on a runs: the turn is a's
    app.agents[0].model = Some("others/b/m".into());
    turn(&mut app, [2, 3_000, 900, 70]);
    assert_eq!(shown(&app), Some([4_000, 1_100, 100]));
    // the next turn starts on b: its own sum
    app.agent_event(0, AgentEvent::Provider("others/b".into()));
    assert_eq!(shown(&app), None);
    turn(&mut app, [1, 5_000, 0, 10]);
    assert_eq!(shown(&app), Some([5_000, 0, 10]));
    // a restart reads each endpoint's kept turns again, with no endpoint file
    app.agents[0].tokens = [0; 4];
    app.agents[0].turn_provider = None;
    app.agent_event(0, AgentEvent::Provider("others/a".into()));
    app.agent_event(0, AgentEvent::Session("others-2".into()));
    assert_eq!(shown(&app), Some([4_000, 1_100, 100]));
    app.agent_event(0, AgentEvent::Provider("others/b".into()));
    assert_eq!(shown(&app), Some([5_000, 0, 10]));
    assert_eq!(app.hub.read(|s| s.turns_used("alice", "others/a")).unwrap(), [3, 4_000, 1_100, 100]);
    assert_eq!(app.hub.read(|s| s.turns_used("alice", "others/b")).unwrap(), [1, 5_000, 0, 10]);
    assert_eq!(app.hub.read(|s| s.kept_tokens("alice")).unwrap(), antigravity);
    assert_eq!(antigravity, [0, 500, 100, 50]);
}

/// An API member's known window is for its
/// card alone; its turns compact at 100k as before, the plan's at 150k.
#[test]
fn an_api_member_s_turn_compacts_at_100k_though_its_window_is_known() {
    for api in [false, true] {
        let mut app = App::offline(&["alice"]);
        app.agents[0].harness = harness::Kind::OpenAi;
        app.hub.api_spend.select_api(api);
        let tried = |app: &App| app.entries.iter().any(|e| e.text.contains("could not reach @alice"));
        let end = |app: &mut App, context| {
            app.agents[0].status = Status::Working;
            app.agents[0].context = context;
            app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_050_000, error: String::new(), retry: Never });
        };
        end(&mut app, 99_999);
        assert!(!tried(&app), "api {api}");
        end(&mut app, 100_000);
        assert_eq!(tried(&app), api, "api {api}");
        assert_eq!(app.agents[0].window, 1_050_000, "api {api}");
    }
}

#[test]
fn an_idle_member_is_compacted_before_its_cache_ends_and_a_stale_prompt_at_its_turns_end() {
    let mut app = App::offline(&["alice"]);
    // here no process takes the /compact: trying it is the error
    let tried = |app: &App| app.entries.iter().filter(|e| e.text.contains("could not reach @alice")).count();
    let at = Instant::now();
    app.agents[0].status = Status::Idle;
    app.agents[0].cache = Some((at, Duration::from_secs(3600)));
    // a small context stays: a summary would save little
    app.agents[0].context = IDLE_COMPACT_AT - 1;
    app.handle(Ev::Idle("alice".into(), at));
    assert_eq!(tried(&app), 0);
    // a call since kept the cache warm: that one's timer is the one
    app.agents[0].context = IDLE_COMPACT_AT;
    app.handle(Ev::Idle("alice".into(), at - Duration::from_secs(1)));
    assert_eq!(tried(&app), 0);
    // with a task under way it stays whole, as at a turn's end
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.handle(Ev::Idle("alice".into(), at));
    assert_eq!(tried(&app), 0);
    // at a boundary, idle since, a big one is compacted while warm
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    app.handle(Ev::Idle("alice".into(), at));
    assert_eq!(tried(&app), 1);
    // a session that began with another system prompt is compacted at its
    // turn's end, however small its context
    let end = |app: &mut App| {
        app.agents[0].status = Status::Working;
        app.agents[0].context = 10_000;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    };
    end(&mut app);
    assert_eq!(tried(&app), 1);
    app.agents[0].prompt_stale = true;
    end(&mut app);
    assert_eq!(tried(&app), 2);
    // and once compacted, it has this one's
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 10_000, after: 8_000, summary: None });
    assert!(!app.agents[0].prompt_stale);
}

#[test]
fn collab_compacts_on_its_own_only_a_context_well_above_its_floor() {
    let mut app = App::offline(&["alice"]);
    // here no process takes the /compact: trying it is the error
    let tried = |app: &App| app.entries.iter().filter(|e| e.text.contains("could not reach @alice")).count();
    let at = Instant::now();
    app.agents[0].status = Status::Idle;
    app.agents[0].cache = Some((at, Duration::from_secs(3600)));
    // its first reply after a compaction gives its floor; later ones do not
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 160_000, after: 30_000, summary: None });
    app.agent_event(0, AgentEvent::Context(90_000, Some(Duration::from_secs(3600))));
    app.agent_event(0, AgentEvent::Context(95_000, None));
    assert_eq!(app.agents[0].floor, Some(90_000));
    // idle near its cache's end at 95k: a summary would save 5k, so none
    app.agents[0].status = Status::Idle;
    let at = app.agents[0].cache.unwrap().0;
    app.handle(Ev::Idle("alice".into(), at));
    assert_eq!(tried(&app), 0);
    // at a turn's end with no task: none at 95k, one at 160k
    let end = |app: &mut App, context| {
        app.agents[0].status = Status::Working;
        app.agents[0].context = context;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    };
    end(&mut app, 95_000);
    assert_eq!(tried(&app), 0);
    end(&mut app, 160_000);
    assert_eq!(tried(&app), 1);
    // past 150k but within 20k of a 145k floor: none; 20k above it: one
    app.agents[0].floor = Some(145_000);
    end(&mut app, 160_000);
    assert_eq!(tried(&app), 1);
    end(&mut app, 165_000);
    assert_eq!(tried(&app), 2);
    // with no floor known, as before: idle at 50k compacts
    app.agents[0].floor = None;
    app.agents[0].context = IDLE_COMPACT_AT;
    let at = app.agents[0].cache.unwrap().0;
    app.handle(Ev::Idle("alice".into(), at));
    assert_eq!(tried(&app), 3);
    // the person's /compact compacts whatever the floor
    app.agents[0].floor = Some(90_000);
    app.agents[0].context = 91_000;
    app.agents[0].status = Status::Idle;
    app.submit("/compact @alice");
    assert_eq!(tried(&app), 4);
    assert!(above_floor(110_000, Some(90_000)) && !above_floor(109_999, Some(90_000)) && above_floor(1, None));
}

#[test]
fn a_merge_compacts_a_context_past_100k_or_half_a_small_window() {
    // a 1M window: 100k, not 500k
    assert!(!compacts(99_999, 1_000_000, COMPACT_AT));
    assert!(compacts(100_000, 1_000_000, COMPACT_AT));
    assert!(compacts(220_000, 1_000_000, COMPACT_AT));
    // a window under 200k: its half
    assert!(!compacts(59_999, 120_000, COMPACT_AT) && compacts(60_000, 120_000, COMPACT_AT));
    // no window known yet, as in the first turn after a start: the
    // smallest, 200k
    assert!(!compacts(99_999, 0, COMPACT_AT) && compacts(100_000, 0, COMPACT_AT));
    assert!(compacts(100_000, 0, TURN_COMPACT_AT));
    // a turn with no task: 150k, or half a window under 300k
    assert!(!compacts(149_999, 1_000_000, TURN_COMPACT_AT) && compacts(150_000, 1_000_000, TURN_COMPACT_AT));
    assert!(compacts(100_000, 200_000, TURN_COMPACT_AT));
}

#[test]
fn a_dollar_line_runs_in_the_project_as_the_persons_own_card() {
    let mut app = app();
    let (posts, posted) = std::sync::mpsc::channel();
    app.hub.set_listener(posts);
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.submit("$ echo hi; echo oops >&2; exit 3");
    let ix = app.entries.len() - 1;
    let e = &app.entries[ix];
    assert!(e.kind == Kind::Tool(ToolState::Running));
    assert_eq!((e.who.as_str(), e.agent, e.text.as_str()), (app.opts.human.as_str(), None, "Bash echo hi; echo oops >&2; exit 3"));
    // no member is told
    assert!(posted.try_recv().is_err());
    // it ran in the project: its output in order, its exit code read
    let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        matches!(&ev, Ev::Shell(_, false, t) if t == "Exit code 3\nhi\noops\n"),
        "{}",
        match &ev {
            Ev::Shell(_, _, t) => t.as_str(),
            _ => "",
        }
    );
    app.handle(ev);
    let e = &app.entries[ix];
    assert!(e.kind == Kind::Tool(ToolState::Failed) && e.text.ends_with("→ exit 3: oops"), "{}", e.text);
    // a test run is read as a member's is
    app.submit("$ printf 'test result: ok. 3 passed; 0 failed; 0 ignored'");
    let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    app.handle(ev);
    assert!(app.entries.last().unwrap().tests.is_some());
    // the stream grown past its bound while one runs: its card moved
    // down with the rest, and one dropped is let go, nothing else touched
    while app.entries.len() < MAX_ENTRIES / 2 + 10 {
        app.info("x".into());
    }
    app.submit("$ echo late");
    let late = app.entries.len() - 1;
    let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    while app.entries.len() < MAX_ENTRIES {
        app.info("x".into());
    }
    app.info("x".into());
    let moved = late - MAX_ENTRIES / 2;
    app.handle(ev);
    assert!(app.entries[moved].kind == Kind::Tool(ToolState::Ok) && app.entries[moved].text.starts_with("Bash echo late"));
    let trim_older_command = |app: &mut App| {
        // Only the newest command is protected from trimming.
        let tx = app.tx.take();
        app.submit("$ :");
        app.tx = tx;
        for _ in 0..MAX_ENTRIES {
            app.info("x".into());
        }
        assert!(app.tools.is_empty());
    };
    app.submit("$ echo gone");
    let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    trim_older_command(&mut app);
    app.handle(ev);
    assert!(!app.entries.iter().any(|e| e.text.starts_with("Bash echo gone")));
    // /stop $ ends one that runs on, with what it started
    app.submit("$ sleep 30 & sleep 30");
    let ix = app.entries.len() - 1;
    app.submit("/stop $");
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    app.handle(ev);
    let e = &app.entries[ix];
    assert!(e.kind == Kind::Tool(ToolState::Failed) && e.text.ends_with("→ stopped"), "{}", e.text);
    // and one whose card the stream dropped while it ran
    app.submit("$ sleep 30");
    trim_older_command(&mut app);
    app.submit("/stop $");
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&ev, Ev::Shell(_, false, _)));
    app.handle(ev);
    assert!(app.commands.stopped.is_empty());
    app.submit("/stop $");
    assert!(app.entries.last().unwrap().text.starts_with("no command of yours runs"));
    // A shell prefix with no command does not run or send anything.
    let entries = app.entries.len();
    app.submit("$ ");
    assert_eq!(app.entries.len(), entries);
    assert!(posted.try_recv().is_err());
}

/// A limit's reset names its time on the day it is now, its weekday within
/// a week and its date later; one that has passed names none.
#[test]
fn a_limit_s_reset_names_its_day_unless_it_is_today_and_none_once_passed() {
    use chrono::TimeZone as _;
    let zone = chrono::FixedOffset::east_opt(3 * 3600).unwrap();
    let at = |d: u32, h: u32, m: u32| zone.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap();
    let now = at(11, 19, 44);
    let says = |d, h, m| resets_at(at(d, h, m).timestamp(), now).map(|w| w.to_string());
    // at 19:44, a reset tomorrow at 18:00 is under 24 hours away but not today
    assert_eq!(says(12, 18, 0).as_deref(), Some("Sat 18:00"));
    assert_eq!(says(11, 23, 59).as_deref(), Some("at 23:59"));
    // past midnight is the next day
    assert_eq!(says(12, 0, 0).as_deref(), Some("Sat 00:00"));
    assert_eq!(says(12, 19, 44).as_deref(), Some("Sat 19:44"));
    assert_eq!(says(17, 23, 0).as_deref(), Some("Thu 23:00"));
    assert_eq!(says(18, 19, 44).as_deref(), Some("Dec 18 19:44"));
    // today's 18:00 has passed, and an unknown reset is none
    assert_eq!(says(11, 18, 0), None);
    assert_eq!(says(11, 19, 44), None);
    assert!(resets_at(0, now).is_none());
}

/// A request sent again after a silent stream says so until its first
/// output; a compaction's own resend stays "compacting".
#[test]
fn a_resend_after_a_silent_stream_says_so_until_it_ends() {
    let mut app = App::offline(&["ann"]);
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::Resending(true));
    assert_eq!(activity(&app.agents[0]), wake::RESENDING);
    app.agent_event(0, AgentEvent::Resending(false));
    assert_eq!(activity(&app.agents[0]), "thinking");
    app.agent_event(0, AgentEvent::Compacting(true));
    app.agent_event(0, AgentEvent::Resending(true));
    assert_eq!(activity(&app.agents[0]), "compacting");
    app.agent_event(0, AgentEvent::Resending(false));
    assert_eq!(activity(&app.agents[0]), "compacting");
}

/// An OpenAI member's Context rows are its kept
/// prompt's parts by size, read once a session, and the service's input
/// less them as its messages: images and reasoning in a long conversation
/// go to Messages; a short one's parts shrink, and the sum stays the input.
#[test]
fn an_openai_member_s_context_rows_split_its_kept_prompt() {
    const TOOLS: &str = r#"[{"type":"web_search"}]"#;
    let mut app = App::offline(&["ann"]);
    app.hub.write(|s| s.prompt_set("s1", &"word ".repeat(860), Some(TOOLS))).unwrap();
    let a = &mut app.app.agents[0];
    (a.harness, a.model, a.session, a.window) = (harness::Kind::OpenAi, Some("openai/gpt-6-sol".into()), Some("s1".into()), 272_000);
    kept_prompt(a, &app.app.hub, "s1");
    let kept = harness::openai::member::prompt_tokens(&"word ".repeat(860), Some(TOOLS.into()));
    assert_eq!(a.prompt_tokens, Some(("s1".into(), kept)));
    assert!(kept[0] == 1000 && kept[1..3] == [0, 0] && kept[3] > 0, "{kept:?}");
    // read once a session: a changed prompt is not read again before a compaction
    app.hub.write(|s| s.prompt_set("s1", "other", Some(TOOLS))).unwrap();
    kept_prompt(&mut app.app.agents[0], &app.app.hub, "s1");
    assert_eq!(app.agents[0].prompt_tokens.as_ref().unwrap().1, kept);
    let rows = |app: &App| requested(&app.agents[0], app.route(&app.agents[0])).unwrap().rows.into_iter().map(|r| (r.0, r.1)).collect::<Vec<_>>();
    let sum = |rows: &[(String, u64)], upto: &str| rows.iter().take_while(|r| r.0 != upto).map(|r| r.1).sum::<u64>();
    // a long conversation (images, encrypted reasoning): its parts stay
    (app.agents[0].context, app.agents[0].last) = (200_900, [200_000, 0, 900, 300]);
    let long = rows(&app);
    assert_eq!(long[..2], [("System prompt ~".into(), 1000), ("Tools ~".into(), kept[3])]);
    assert_eq!((long[2].0.as_str(), sum(&long, "Reasoning")), ("Messages", 200_000));
    assert_eq!(long.last().unwrap(), &("Autocompact buffer".into(), 27_200));
    // a short one, under the estimate: the parts shrink with it, no Messages
    (app.agents[0].context, app.agents[0].last) = (700, [600, 0, 100, 0]);
    let short = rows(&app);
    assert_eq!(sum(&short, "Reasoning"), 600, "{short:?}");
    assert!(short[0].1 < 1000 && short.iter().any(|r| r.0 == "Messages" && r.1 < 2), "{short:?}");
    // past the compaction point the buffer holds the rest: the rows fill the
    // window once, not over it
    (app.agents[0].window, app.agents[0].context, app.agents[0].last) = (100_000, 95_000, [94_000, 0, 1000, 0]);
    let full = rows(&app);
    assert_eq!(full.iter().map(|r| r.1).sum::<u64>(), 100_000, "{full:?}");
    assert_eq!(full[full.len() - 2..], [("Free space".into(), 0), ("Autocompact buffer".into(), 5000)]);
    app.agents[0].window = 272_000;
    // compacted: read again
    app.agents[0].last_compact = true;
    kept_prompt(&mut app.app.agents[0], &app.app.hub, "s1");
    assert_ne!(app.agents[0].prompt_tokens.as_ref().unwrap().1, kept);
}

/// A request reads only its session's rows after the ones counted; a new
/// session counts its own from none.
#[test]
fn an_openai_member_s_tokens_add_only_its_session_s_new_requests() {
    use crate::store::{Ended, Request};
    use harness::openai::responses::Usage;
    let mut app = App::offline(&["test"]);
    let a = &mut app.agents[0];
    (a.harness, a.session) = (harness::Kind::OpenAi, Some("s1".into()));
    let sent = |session: &'static str, input: u64| {
        move |s: &crate::store::Session| {
            let usage = Usage { input, cached: 0, output: 1, reasoning: 0, tier: None };
            let r = Request { name: "test", session, turn: 1, seq: 0, kind: "turn", model: "gpt-6-sol", effort: None };
            s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 }).unwrap();
        }
    };
    app.hub.write(sent("s1", 100));
    app.tokens(0);
    app.hub.write(sent("other", 1_000));
    app.hub.write(sent("s1", 200));
    app.tokens(0);
    assert_eq!(app.agents[0].tokens, [2, 300, 0, 2]);
    // nothing new: the same
    app.tokens(0);
    assert_eq!(app.agents[0].tokens, [2, 300, 0, 2]);
    // a member's sum equals the table's
    let (to, all) = app.hub.write(|s| s.requests_in("s1", 0)).unwrap();
    assert_eq!((app.agents[0].tokens_to.clone(), app.agents[0].tokens), (Some(("s1".into(), to)), all));
    // its next session (/clear) starts from none
    app.agents[0].session = Some("s2".into());
    app.hub.write(sent("s2", 50));
    app.tokens(0);
    assert_eq!(app.agents[0].tokens, [1, 50, 0, 1]);
}

#[test]
fn clear_starts_the_members_on_new_conversations() {
    let mut app = App::offline(&["alice", "bob"]);
    for (i, name) in ["alice", "bob"].into_iter().enumerate() {
        app.agents[i].session = Some(format!("s-{name}"));
        app.hub.write(|s| s.save_session(name, &format!("s-{name}"), None)).unwrap();
    }
    let session = |app: &App, name: &str| app.hub.read(|s| s.saved_session(name)).unwrap();
    app.info("before".into());
    // a target named wrong: its usage, no one cleared, the stream kept
    for bad in ["/clear alice", "/clear @", "/clear @carol", "/clear @bob @carol", "/clear @all?", "/clear @bob alice"] {
        app.submit(bad);
        assert!(app.entries.last().unwrap().text.starts_with("/clear: the stream"), "{bad}");
        assert!(session(&app, "alice").is_some() && session(&app, "bob").is_some(), "{bad}");
        assert!(app.entries.iter().any(|e| e.text == "before"), "{bad}");
    }
    // one named: only it; the stream stays, its old conversation's context
    // table goes
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    let table = context_file(&app.paths, "bob");
    std::fs::create_dir_all(table.parent().unwrap()).unwrap();
    std::fs::write(&table, "a table").unwrap();
    app.usages.insert("bob".into(), Usage { model: "m".into(), used: 1, window: 2, rows: Vec::new(), request_cache: None });
    // the board: one open, one claimed, one in review, one scheduled, one done
    app.hub
        .write(|s| {
            for id in 1..=5 {
                let due = (id == 4).then_some((i64::MAX, Some("bob")));
                s.add_task_due(id, &format!("t{id}"), "robin", None, None, due, None)?;
            }
            s.claim(2, "alice", &mut String::new())?;
            s.claim(3, "alice", &mut String::new())?;
            s.done(3, "alice", Some("n"), Some("bob"), &mut String::new())?;
            s.claim(5, "bob", &mut String::new())?;
            s.done(5, "bob", Some("n"), None, &mut String::new())
        })
        .unwrap();
    let statuses = |app: &App| {
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT status, note FROM tasks ORDER BY id", 4096, &mut out)).unwrap();
        out
    };
    let before = statuses(&app);
    app.submit("/clear @bob");
    assert_eq!(statuses(&app), before, "/clear @name keeps the board");
    assert!(!table.exists() && !app.usages.contains_key("bob"));
    assert!(app.entries.iter().any(|e| e.text == "before"));
    assert_eq!((app.agents[1].session.clone(), session(&app, "bob")), (None, None));
    assert!(session(&app, "alice").is_some());
    // the root a repository: alice's branch gets two commits after the
    // last 15 s poll, which saw none; bob's is even
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap();
        assert!(o.status.success(), "{args:?}");
        String::from_utf8(o.stdout).unwrap()
    };
    let commit = |m: &str| git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", m]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    git(&["branch", "collab/alice"]);
    git(&["branch", "collab/bob"]);
    app.branches.insert("alice".into(), (0, 0));
    git(&["checkout", "-q", "collab/alice"]);
    commit("one");
    commit("two");
    git(&["checkout", "-q", "main"]);
    let tip = git(&["rev-parse", "collab/alice"]);
    // task 2, held again, while its earlier commit's check runs; task 3's
    // in review runs too
    app.hub.check_start(2, "c2");
    app.hub.check_start(3, "c3");
    // all, with alice in a turn: hers goes once it ends
    app.agents[0].status = Status::Working;
    app.submit("/clear");
    assert!(!app.hub.check_end(2, "c2"), "a dropped task's check ends stale, waking no one");
    assert!(app.hub.check_end(3, "c3"), "the one in review goes on");
    assert!(!app.entries.iter().any(|e| e.text == "before"));
    assert_eq!(app.entries.len(), 1, "/clear says what it did, alone");
    let said = &app.entries[0].text;
    assert!(said.contains("Dropped 3 unfinished tasks") && said.contains("@alice's branch keeps 2 unmerged commits.") && !said.contains("@bob's"), "{said}");
    assert_eq!(git(&["rev-parse", "collab/alice"]), tip, "the branch and its commits stay");
    // open, claimed and scheduled dropped with why; the one in review and
    // the done one as they were
    let after = statuses(&app);
    assert_eq!(after.matches("dropped | @robin cleared the board with /clear").count(), 3, "{after}");
    assert!(after.contains("review | n") && after.contains("done | n"), "{after}");
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains("task 3 ") && !board.contains("task 1 ") && !board.contains("task 2 ") && !board.contains("task 4 "), "{board}");
    assert!(app.agents[0].clear_due && session(&app, "alice").is_some());
    app.agents[0].status = Status::Idle;
    app.flush_member(0);
    assert_eq!((app.agents[0].session.clone(), session(&app, "alice")), (None, None));
}
