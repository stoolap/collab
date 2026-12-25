use super::*;

/// The 15 s git read runs on a thread, one at a time; its result comes
/// back as an event.
#[test]
fn the_git_read_runs_off_the_screen_one_at_a_time() {
    let mut app = app();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.refresh_git();
    assert!(app.review.reading_git);
    // the first still reads: no second
    app.refresh_git();
    let ev = rx.recv_timeout(Duration::from_secs(30)).expect("the git read");
    assert!(matches!(ev, Ev::Git(..)));
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    app.handle(ev);
    assert!(!app.review.reading_git);
}

#[test]
fn a_pasted_image_path_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let shot = dir.path().join("Screenshot at 20.35.png");
    std::fs::write(&shot, b"png").unwrap();
    let p = shot.display().to_string();
    assert_eq!(image_path(&format!("'{p}'")), Some(p.clone()));
    assert_eq!(image_path(&format!("{p}\n")), Some(p.clone()));
    assert_eq!(image_path(&p.replace(".png", ".txt")), None);
    assert_eq!(image_path("/no/such.png"), None);
    assert_eq!(image_path("look at this"), None);
    assert_eq!(attachments("a/b and /no/such.png"), "a/b and /no/such.png");
    let mut app = app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    // tern's attachment (a Mac terminal, a Unix path): the path in the
    // text, its spaces escaped; as tern sends it: the composer's whole
    // text, then Enter
    #[cfg(unix)]
    {
        let escaped = p.replace(' ', "\\ ");
        assert_eq!(attachments(&format!("{escaped} bu ne?")), format!("[image: {p} (open it with Read)] bu ne?"));
        app.input.set(format!("{escaped} bu ne?"));
        app.key(KeyEvent::from(KeyCode::Enter));
        assert!(rx.try_recv().is_ok_and(|m| m.body.starts_with(&format!("[image: {p} (open it with Read)]"))));
    }
    // pasted on the ratatui screen: wrapped once
    let plain = dir.path().join("a.png");
    std::fs::write(&plain, b"png").unwrap();
    app.handle(Ev::Paste(plain.display().to_string()));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(rx.try_recv().map(|m| m.body).ok(), Some(format!("[image: {} (open it with Read)]", plain.display())));
    // a long text shows as a mark, the message has it whole
    let long = (1..=17).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    app.input.insert_str("see ");
    app.handle(Ev::Paste(long.replace('\n', "\r\n")));
    app.handle(Ev::Paste("short".into()));
    assert_eq!(app.input.text(), "see [Pasted text #1 +17 lines]short");
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(rx.try_recv().map(|m| m.body).ok(), Some(format!("see {long}short")));
}

/// A merge whose post-merge hook hangs runs off the screen's thread: /merge
/// returns at once, the screen says the merge runs long, and /stop @all
/// ends it, merged, as HEAD had moved.
#[cfg(unix)]
#[test]
fn a_merge_whose_hook_hangs_leaves_the_screen_free_and_a_stop_ends_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["checkout", "-q", "-b", "collab/alice"]);
    git(&["commit", "-q", "--allow-empty", "-m", "alice's work"]);
    let alice = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-q", "main"]);
    let hook = dir.join(".git/hooks/post-merge");
    std::fs::write(&hook, "#!/bin/sh\nexec sleep 60\n").unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut app = app();
    app.paths = Paths::new(dir.clone(), dir.join("unused.sock"));
    let (tx, rx) = mpsc::channel();
    app.merges = Some(server::Merges::start(app.hub.clone(), app.paths.clone(), server::MERGE_TIME, move |n| tx.send(n).unwrap()).unwrap());
    let start = Instant::now();
    app.submit("/merge @alice");
    assert!(start.elapsed() < Duration::from_millis(500), "the screen waited on git: {:?}", start.elapsed());
    let news = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(&news, server::MergeNews::Slow(who) if who == "alice"));
    app.handle(Ev::Merge(news));
    assert_eq!(app.entries.last().unwrap().text, "merging collab/alice: git has run 2 s; /stop @all stops it and every member's turn");
    app.submit("/stop @all");
    let news = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(&news, server::MergeNews::Ended { merged: server::Merged::Done { .. }, .. }));
    assert_eq!(git(&["rev-parse", "HEAD"]), alice);
}

#[test]
fn restart_waits_for_a_good_build() {
    // no build to make (tests have no sender): restarts at once
    let mut first = app();
    first.submit("/restart");
    assert!(first.restart && first.quit);
    // a failed build leaves collab running and shows why
    let mut app = app();
    app.building = true;
    app.handle(Ev::Built(Err("error[E0425]: cannot find value `x`".into())));
    assert!(!app.building && !app.quit && !app.restart);
    let e = app.entries.last().unwrap();
    assert!(e.kind == Kind::Error && e.detail.contains("E0425"), "{}", e.text);
    // a good one restarts
    app.building = true;
    app.handle(Ev::Built(Ok(())));
    assert!(app.restart && app.quit);
}

#[test]
fn a_hint_drops_its_last_parts_whole_on_a_narrow_window() {
    // Not cut mid-word, nor run into its border's corner
    assert_eq!(hint(" a · bb · cc ", 20), " a · bb · cc ");
    assert_eq!(hint(" a · bb · cc ", 12), " a · bb ");
    assert_eq!(hint(" one ", 3), " one ");
    let text = screen("members", 60, 24, false).unwrap();
    let rows: Vec<&str> = text.lines().filter(|l| l.contains('┐') || l.contains('┘')).collect();
    assert!(rows.len() == 2 && rows.iter().all(|l| l.trim_end().ends_with("─┐") || l.trim_end().ends_with("─┘")), "{text}");
    assert!(text.contains("└ Tab  Member    ↑↓  Model    Esc  Close ─"), "{text}");
    let text = screen("tape", 60, 24, false).unwrap();
    assert!(text.contains("┌ Work Tape ─") && text.contains("└ Click  Open a member's stream    Esc  Close ─"), "{text}");
}

#[test]
fn the_empty_composer_offers_what_a_member_thinks_comes_next() {
    let mut app = App::offline(&["alice", "bob"]);
    let tab = KeyEvent::from(KeyCode::Tab);
    // collab's own word to a member is not the person's
    app.agent_event(0, AgentEvent::Suggestion("[collab] #9 @bob wrote to you".into()));
    assert!(app.ghosts.is_empty());
    app.agent_event(1, AgentEvent::Suggestion("check the plan".into()));
    app.agent_event(1, AgentEvent::Suggestion("run the tests again".into()));
    // a member's latest only
    assert_eq!(suggestion_texts(&app), ["@bob run the tests again"]);
    // shown dim on the empty message line
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    assert!(buffer_text(term.backend().buffer(), false).contains("> ⇥ Tab  @bob run the tests again"));
    // Tab takes it; written over, it is not taken
    app.key(tab);
    assert_eq!(app.input.text(), "@bob run the tests again");
    assert!(app.ghosts.is_empty());
    app.input.clear();
    app.agent_event(0, AgentEvent::Suggestion("look at the lexer".into()));
    app.input.set("@bob x".into());
    app.key(tab);
    assert_eq!(app.input.text(), "@bob x");
    // a message to another member leaves alice's
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(suggestion_texts(&app), ["@alice look at the lexer"]);
    // its member's next turn makes it past, not another's
    app.agent_event(1, AgentEvent::Suggestion("merge it".into()));
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Working;
    app.tell(1, 0, "[collab] go on".into());
    assert_eq!(suggestion_texts(&app), ["@alice look at the lexer"]);
    app.tell(0, 0, "[collab] go on".into());
    assert!(app.ghosts.is_empty());
}
