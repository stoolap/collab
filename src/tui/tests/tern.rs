use super::*;

#[test]
fn tern_reports_a_failed_turn_even_while_another_member_works() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.paused = true;
    for a in &mut app.agents {
        a.works();
        a.begin_turn();
    }
    app.agent_event(
        0,
        AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "Raw provider account: fixture-123".into(), retry: member_types::TurnRetry::Never },
    );
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=error:app=collab:msg="), "{out:?}");
    assert_eq!(msg.text, "@alice's turn failed: See the error in the transcript.");
    let first = out.clone();
    app.program_status(&mut out, &mut msg);
    assert_eq!(out, first);
    let ask = app.entry("bob", Some(1), Kind::Info, "May I run the tests?".into(), String::new());
    app.asks.push_back(ask);
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=permission:"));
    app.asks.clear();
    app.program_status(&mut out, &mut msg);
    assert_eq!(out, first);
    let i = app.entries.iter().rposition(|e| e.topic == "failed").unwrap();
    app.retry(i);
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@bob working");
}

#[test]
fn tern_reports_launch_and_active_exit_but_not_stop_or_idle_exit() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    app.agent_event(0, AgentEvent::Exited);
    app.program_status(&mut out, &mut msg);
    assert!(out.contains("state=idle:"));
    app.agent_event(0, AgentEvent::LaunchFailed("Private path fixture".into()));
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@alice's turn failed: The member did not start.");
    app.agents[0].works();
    app.agents[0].begin_turn();
    app.program_status(&mut out, &mut msg);
    assert!(out.contains("state=working:"));
    app.agent_event(0, AgentEvent::Exited);
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@alice's turn failed: The member process exited.");
    app.agents[0].works();
    app.agents[0].begin_turn();
    app.agents[0].stopped = true;
    app.agent_event(0, AgentEvent::Exited);
    app.program_status(&mut out, &mut msg);
    assert!(out.contains("state=idle:"));
}

#[test]
fn tern_only_uses_local_reasons_for_openai_turn_errors() {
    let refusal = "OpenAI blocked this request under its cybersecurity policy.";
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.paused = true;
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    for (member, retry, why, expected) in [
        (0, member_types::TurnRetry::Refused(refusal), refusal, "@alice's turn failed: OpenAI blocked this request under its cybersecurity policy."),
        (
            1,
            member_types::TurnRetry::PlanLimit,
            "usage limit",
            "@bob's turn failed: You reached a ChatGPT usage limit in Collab. Check your ChatGPT usage, then choose Retry.",
        ),
    ] {
        app.agents[member].works();
        app.agents[member].begin_turn();
        let error = format!("{why} raw-account-id=test-123 sk-proj-{}", "a".repeat(64));
        app.agent_event(member, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error, retry });
        app.program_status(&mut out, &mut msg);
        assert_eq!(msg.text, expected);
    }
    let &(i, ..) = app.inbox().first().unwrap();
    app.read(Some(i));
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@alice's turn failed: OpenAI blocked this request under its cybersecurity policy.");
    let previous = app.inbox()[0].0;
    app.agents[0].works();
    app.agents[0].begin_turn();
    assert!(app.inbox().is_empty());
    // Prose from a provider cannot select a reason, even when it quotes the
    // adapter's exact words.
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: refusal.into(), retry: member_types::TurnRetry::Never });
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@alice's turn failed: See the error in the transcript.");
    let rows = app.inbox();
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].0, previous);
}

#[test]
fn program_status_tells_the_newest_unread_message_plain() {
    let mut app = app();
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    let mut post = |app: &mut App, who: &str, id: i64, body: &str| {
        let i = app.entry(who, None, Kind::Post { to_me: true }, format!("[answer] {body}"), body.into());
        app.entries[i].post = id;
        app.unread.push(i);
        app.program_status(&mut out, &mut msg);
        msg.text.clone()
    };
    // the names, the answer's head and the marks go; the first line stays
    assert_eq!(post(&mut app, "lark", 7, "@robin re #5 (\"the lexer\"): the **lexer** and `parse` pass\nmore"), "@lark: the lexer and parse pass");
    // the newest, and how many more
    assert_eq!(post(&mut app, "fir", 8, "\n@robin @lark re://7 ## Done"), "@fir: Done (+1 more)");
    // a long line is cut on a character, not a byte
    let long = "ğ".repeat(130);
    assert_eq!(post(&mut app, "alex", 9, &long), format!("@alex: {}… (+2 more)", "ğ".repeat(120)));
    // read, the next newest is told again
    let newest = app.unread.pop().unwrap();
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@fir: Done (+1 more)");
    // another state writes its own message, and the unread one comes back
    app.asks.push_back(newest);
    app.program_status(&mut out, &mut msg);
    assert!(msg.text.starts_with("@alex asks: "), "{}", msg.text);
    app.asks.clear();
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@fir: Done (+1 more)");
}

#[test]
fn program_status_skips_a_replys_table_and_code() {
    let mut app = app();
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    let mut post = |app: &mut App, body: &str| {
        let i = app.entry("bob", None, Kind::Post { to_me: true }, format!("[answer] {body}"), body.into());
        app.unread.clear();
        app.unread.push(i);
        app.program_status(&mut out, &mut msg);
        msg.text.clone()
    };
    let table = "@robin re #1 (\"Keep the queue\"): | Batch | Result |\n|---|---|\n| morning | same |\n\nThe comparison is ready.";
    assert_eq!(post(&mut app, table), "@bob: The comparison is ready.");
    let code = "@robin re #1:\n~~~md\n```\n$ cargo test\n~~~\nIt passes.";
    assert_eq!(post(&mut app, code), "@bob: It passes.");
    // a table or fence on the head's own line
    assert_eq!(post(&mut app, "@robin re #1: | Batch | Result |\nDone."), "@bob: Done.");
    assert_eq!(post(&mut app, "@robin re #1 (\"Keep\"): ```sh\ncommand\n```\nDone."), "@bob: Done.");
}

#[test]
fn program_status_tells_the_first_line_that_says_something() {
    let told = |body: &str| {
        let mut app = app();
        let i = app.entry("fir", None, Kind::Post { to_me: true }, format!("[answer] {body}"), body.into());
        app.unread.push(i);
        let (mut out, mut msg) = (String::new(), StatusMsg::default());
        app.program_status(&mut out, &mut msg);
        msg.text
    };
    // a line of names or of a reply's head alone: the answer is the next
    assert_eq!(told("@robin\n\nLexer'ı bitirdim."), "@fir: Lexer'ı bitirdim.");
    assert_eq!(told("@robin re #5 (\"testler geçiyor mu\"):\nEvet, hepsi geçiyor."), "@fir: Evet, hepsi geçiyor.");
    // a heading's marks go, a task's number stays
    assert_eq!(told("## Sonuç\nmore"), "@fir: Sonuç");
    assert_eq!(told("#1216 tamamlandı"), "@fir: #1216 tamamlandı");
}

#[test]
fn an_unread_toast_keeps_the_task_number_without_markdown() {
    let mut app = app();
    let body = "## #2162 — **Başlık** ve `kod`\nThe next line";
    let i = app.entry("fir", None, Kind::Post { to_me: true }, format!("[answer] {body}"), body.into());
    app.unread.push(i);
    let view = app.view();
    let dock = view.regions()[1].expect("the dock");
    let toast = dock.child_nodes().iter().find(|node| node.kind() == "toast").expect("the unread toast");
    assert_eq!(toast.props()["sub"], "#2162 — Başlık ve kod");
    assert_eq!(toast.props()["action"], "open");
    assert_eq!(app.entries[i].detail, body);

    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@fir: #2162 — Başlık ve kod");
}

#[test]
fn a_branch_marked_ready_is_merged_at_once() {
    let dir = std::env::temp_dir().join(format!("collab-automerge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let commit = |msg: &str| git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", msg]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    git(&["checkout", "-q", "-b", "collab/alice"]);
    commit("alice's work");
    let marked = git(&["rev-parse", "HEAD"]);
    commit("after the mark");
    git(&["checkout", "-q", "main"]);
    // main as pushed: its origin is at base
    git(&["remote", "add", "origin", "."]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&["branch", "-q", "--set-upstream-to=origin/main"]);
    let mut app = app();
    app.paths = Paths::new(dir.clone(), dir.join("unused.sock"));
    // alice's finished task, and what the group spent on the way
    // two: the later one is the last done, though its commit sorts first
    app.hub.add_task("parser", "alice", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.hub.add_task("lexer", "alice", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.hub
        .write(|s| {
            for (id, commit) in [(1, "fffffff"), (2, "aaaaaaa")] {
                s.claim(id, "alice", &mut String::new())?;
                s.done(id, "alice", None, None, &mut String::new())?;
                s.set_done_at(id, commit)?;
            }
            stoolap::Result::Ok(())
        })
        .unwrap();
    // 9000 spent before a restart, which collab starts from, as run() does
    app.agents[0].carry(&[(9000.0, 0)], Some(9000.0));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(0.75), window: 0, error: String::new(), retry: Never });
    app.hub.set_ready("alice", &marked);
    let body = "@alice marked collab/alice ready to merge into main: 1 commit(s), at x".to_owned();
    let notice = |id| Posted {
        id,
        author: SYSTEM.into(),
        kind: "ready".into(),
        body: body.clone(),
        mentions: Vec::new(),
        about: About { sha: Some(marked.clone()), ..About::default() },
    };
    app.posted(notice(1));
    // the commit marked, not the one after it
    assert_eq!(git(&["rev-parse", "HEAD"]), marked);
    assert!(app.hub.ready().is_empty());
    // the same notice again, its mark gone with the merge: the commit
    // after it is not approved and stays on the branch
    app.posted(notice(2));
    assert_eq!(git(&["rev-parse", "HEAD"]), marked);
    // the merged task keeps the group's spend since the last merge
    let kept = app.hub.measured(<[_]>::to_vec).unwrap();
    assert!(kept.iter().any(|m| m.task == 2 && m.name == "group cost" && m.last == 0.75), "{}", kept.len());
    // the merge notice says whose branch, which task and at what commit
    let mut rows = Vec::new();
    app.hub.read(|s| s.recent(1, &mut rows)).unwrap();
    assert_eq!(rows[0].about, About { sha: Some(marked.clone()), ..About::of("alice", Some(2), Some("merge.ok")) });
    // and how far main is ahead of its origin, for the push
    assert!(rows[0].body.ends_with("; main is 1 commit ahead of origin/main"), "{}", rows[0].body);
    // a merge git refuses (a file of the main checkout's in the way):
    // the mark is cleared and alice hears why
    git(&["checkout", "-q", "collab/alice"]);
    std::fs::write(dir.join("f"), "alice's").unwrap();
    git(&["add", "f"]);
    commit("alice's file");
    let marked = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-q", "main"]);
    std::fs::write(dir.join("f"), "the person's").unwrap();
    app.hub.set_ready("alice", &marked);
    // its member from the notice's actor, not its text
    let (body, about) = ("a branch marked ready".to_owned(), About { sha: Some(marked.clone()), ..About::of("alice", None, None) });
    app.posted(Posted { id: 3, author: SYSTEM.into(), kind: "ready".into(), body, mentions: Vec::new(), about });
    assert_ne!(git(&["rev-parse", "HEAD"]), marked);
    assert!(app.hub.ready().is_empty());
    let mut last = Vec::new();
    app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut last)).unwrap();
    let m = last.pop().unwrap();
    assert!(m.kind == "merge" && m.body.starts_with("@alice collab/alice was not merged") && m.body.contains("git merge"), "{}", m.body);
    std::fs::remove_dir_all(&dir).unwrap();
}
