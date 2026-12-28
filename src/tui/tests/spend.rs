use super::*;

/// A fake `codex` for /spend's reader: it answers `account/read` with
/// the account in `account` (a file the test changes), then the limits,
/// and logs each start to `starts`.
#[cfg(unix)]
fn fake_codex(dir: &std::path::Path) -> (String, std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let (account, starts, codex) = (dir.join("account"), dir.join("starts"), dir.join("codex"));
    let script = format!(
        r#"#!/bin/sh
echo start >> '{starts}'
while read -r line; do
  case "$line" in
    *'"method":"initialize"'*) echo '{{"id":1,"result":{{}}}}' ;;
    *'"method":"account/read"'*) echo "{{\"id\":2,\"result\":{{\"account\":$(cat '{account}'),\"requiresOpenaiAuth\":true}}}}" ;;
    *'"method":"account/rateLimits/read"'*) echo '{{"id":3,"result":{{"rateLimits":{{"primary":{{"usedPercent":41,"windowDurationMins":10080,"resetsAt":0}},"secondary":null,"rateLimitReachedType":null}}}}}}' ;;
  esac
done
"#,
        starts = starts.display(),
        account = account.display()
    );
    std::fs::write(&codex, script).unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    (codex.display().to_string(), account, starts)
}

/// /spend opened again past the minute: the reader's answer, handled as
/// the event loop does.
#[cfg(unix)]
fn read_codex(app: &mut App, rx: &mpsc::Receiver<Ev>) {
    app.spend.codex_read = None;
    app.submit("/spend");
    let until = Instant::now() + Duration::from_secs(10);
    while let Ok(ev) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        if let Ev::CodexLimits(..) = ev {
            return app.handle(ev);
        }
    }
    panic!("no codex read");
}

/// Spend in the terminal, as drawn.
fn spend_text(app: &App) -> String {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 35)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    buffer_text(term.backend().buffer(), false)
}

/// Spend with no plan limits: the ChatGPT usage page in their place, in
/// the terminal and in Tern.
fn assert_usage_link(app: &App) {
    let text = spend_text(app);
    assert!(text.contains("Manage ChatGPT usage") && !text.contains("-day limit") && !text.contains("-hour limit"), "{text}");
    let members: Vec<&Agent> = app.agents.iter().filter(|a| !a.removed).collect();
    assert_eq!(app.spend_plan_link(&members), Some(("Manage ChatGPT usage", "https://chatgpt.com/settings/usage")));
}

/// The codex program's limits show only for collab's own ChatGPT
/// account: by its email, whatever its case. Another account's, an API
/// key's, or a sign-in with no email to compare shows none, and the
/// ones read before go.
#[cfg(unix)]
#[test]
fn spend_shows_the_codex_program_s_limits_only_for_the_same_account() {
    use harness::openai::oauth::sign_in_fake_with;
    let home = tempfile::tempdir().unwrap();
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    sign_in_fake_with(home.path(), "acct-a", Some("ann@example.test"));
    let (codex, account, starts) = fake_codex(home.path());
    let mut app = app();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.spend.codex = codex;
    app.agents[0].harness = harness::Kind::OpenAi;
    app.sign_read();
    let codex_limits = |app: &App| app.limits.iter().filter(|l| l.name.starts_with("codex_")).count();
    std::fs::write(&account, r#"{"type":"chatgpt","email":"Ann@Example.test","planType":"pro"}"#).unwrap();
    read_codex(&mut app, &rx);
    assert_eq!(codex_limits(&app), 1);
    assert_eq!(app.close_summary().usage, ["OpenAI: 7-day 59% left"]);
    assert!(spend_text(&app).contains("7-day limit"));
    for other in [r#"{"type":"chatgpt","email":"bob@example.test","planType":"pro"}"#, r#"{"type":"apiKey"}"#] {
        std::fs::write(&account, r#"{"type":"chatgpt","email":"ann@example.test","planType":"pro"}"#).unwrap();
        read_codex(&mut app, &rx);
        assert_eq!(codex_limits(&app), 1);
        // codex signed in to another account since: the next read takes them away
        std::fs::write(&account, other).unwrap();
        read_codex(&mut app, &rx);
        assert_eq!(codex_limits(&app), 0, "{other}");
        assert_eq!(app.close_summary().usage, ["OpenAI: limits not reported"]);
        assert_usage_link(&app);
    }
    // a codex that does not answer: none, as they can be stale
    std::fs::write(&account, r#"{"type":"chatgpt","email":"ann@example.test","planType":"pro"}"#).unwrap();
    read_codex(&mut app, &rx);
    assert_eq!(codex_limits(&app), 1);
    let mute = home.path().join("mute");
    std::fs::write(&mute, "#!/bin/sh\nexec sleep 60\n").unwrap();
    std::fs::set_permissions(&mute, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let codex = std::mem::replace(&mut app.spend.codex, mute.display().to_string());
    let wait = std::mem::replace(&mut app.spend.codex_wait, Duration::from_millis(300));
    app.spend.codex_read = None;
    app.submit("/spend");
    let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(&ev, Ev::CodexLimits(_, _, None)));
    app.handle(ev);
    assert_eq!(codex_limits(&app), 0);
    assert_usage_link(&app);
    (app.spend.codex, app.spend.codex_wait) = (codex, wait);
    // a sign-in with no email, or a blank one: nothing to compare, codex
    // is not started, and the limits read before go
    for email in [None, Some("  ")] {
        sign_in_fake_with(home.path(), "acct-a", Some("ann@example.test"));
        app.sign_stamp.0 = None;
        std::fs::write(&account, r#"{"type":"chatgpt","email":"ann@example.test","planType":"pro"}"#).unwrap();
        read_codex(&mut app, &rx);
        assert_eq!(codex_limits(&app), 1);
        sign_in_fake_with(home.path(), "acct-a", email);
        let started = std::fs::read_to_string(&starts).unwrap().lines().count();
        app.spend.codex_read = None;
        app.submit("/spend");
        thread::sleep(Duration::from_millis(200));
        assert_eq!(codex_limits(&app), 0, "{email:?}");
        assert_usage_link(&app);
        assert_eq!(std::fs::read_to_string(&starts).unwrap().lines().count(), started, "{email:?}");
    }
    // no email is written where the person or a log could see it
    let shown = format!("{:?}", app.entries.iter().map(|e| &e.text).collect::<Vec<_>>());
    assert!(!shown.contains("example.test"), "{shown}");
    harness::openai::models::HOME.set(None);
}

/// collab's sign-in moved to another account while codex was read: the
/// late answer is dropped, and the first account's limits went with it.
#[cfg(unix)]
#[test]
fn a_codex_read_for_an_account_signed_out_of_meanwhile_is_dropped() {
    use harness::openai::oauth::sign_in_fake_with;
    let home = tempfile::tempdir().unwrap();
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    sign_in_fake_with(home.path(), "acct-a", Some("ann@example.test"));
    let (codex, account, _) = fake_codex(home.path());
    std::fs::write(&account, r#"{"type":"chatgpt","email":"ann@example.test","planType":"pro"}"#).unwrap();
    let mut app = app();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.spend.codex = codex;
    app.agents[0].harness = harness::Kind::OpenAi;
    app.sign_read();
    read_codex(&mut app, &rx);
    assert_eq!(app.limits.len(), 1);
    // the answer comes after bob signed in in ann's place
    app.spend.codex_read = None;
    app.submit("/spend");
    let late = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(&late, Ev::CodexLimits(_, Some(a), Some(l)) if a == "acct-a" && l.len() == 1));
    sign_in_fake_with(home.path(), "acct-b", Some("bob@example.test"));
    app.sign_stamp.0 = None;
    app.handle(late);
    assert!(app.limits.is_empty(), "{:?}", app.limits);
    harness::openai::models::HOME.set(None);
}

/// A fake codex that never answers and writes each start's pid to
/// `dir/pids`.
#[cfg(unix)]
fn mute_codex(dir: &std::path::Path) -> (String, std::path::PathBuf) {
    let (mute, pids) = (dir.join("mute"), dir.join("pids"));
    std::fs::write(&mute, format!("#!/bin/sh\necho $$ >> '{}'\nexec sleep 30\n", pids.display())).unwrap();
    std::fs::set_permissions(&mute, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    (mute.display().to_string(), pids)
}

/// The pids `mute_codex` wrote, once the first is there whole: the shell
/// makes the file before it writes the line.
#[cfg(unix)]
fn started(pids: &std::path::Path) -> Vec<String> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(pids).unwrap_or_default();
        if text.ends_with('\n') {
            return text.lines().map(str::to_owned).collect();
        }
        assert!(Instant::now() < until, "the fake codex did not start");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Whether `pid` is gone and reaped: `kill -0` still finds a zombie.
#[cfg(unix)]
fn reaped(pid: &str) -> bool {
    !std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().unwrap().success()
}

/// `/stop @all` while codex is read: the read ends, its late answer is
/// dropped, and a /spend within the minute starts no second one.
#[cfg(unix)]
#[test]
fn stop_all_ends_a_codex_read_and_drops_its_answer() {
    let home = tempfile::tempdir().unwrap();
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    harness::openai::oauth::sign_in_fake_with(home.path(), "acct-a", Some("ann@example.test"));
    let (mute, pids) = mute_codex(home.path());
    let mut app = app();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.spend.codex = mute;
    app.agents[0].harness = harness::Kind::OpenAi;
    app.sign_read();
    let week = member_types::Limit { name: "codex_seven_day".into(), used: 0.85, resets: 0, status: "allowed".into() };
    app.limits.push(week);
    app.submit("/spend");
    let read = app.spend.codex_read;
    assert!(read.is_some());
    let first = started(&pids);
    app.submit("/stop @all");
    assert_eq!(app.spend.codex_read, read);
    // the read ends long before its 20 s, and what it sends changes nothing
    let until = Instant::now() + Duration::from_secs(5);
    let ev = loop {
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(ev @ Ev::CodexLimits(..)) => break ev,
            Ok(_) => {}
            Err(e) => panic!("the stopped read did not end: {e}"),
        }
    };
    app.handle(ev);
    assert_eq!(app.limits.len(), 1);
    assert!(reaped(&first[0]));
    app.submit("/spend");
    thread::sleep(Duration::from_millis(200));
    assert_eq!(started(&pids), first);
    harness::openai::models::HOME.set(None);
}

/// Quitting while codex is read, also right after `/stop @all` and before
/// the stopped read's answer is handled: the close waits for the reader,
/// so its codex is reaped by the time the close is done.
#[cfg(unix)]
#[test]
fn quitting_during_a_codex_read_reaps_codex_before_the_close_ends() {
    for stop_first in [false, true] {
        let home = tempfile::tempdir().unwrap();
        harness::openai::models::HOME.set(Some(home.path().to_owned()));
        harness::openai::oauth::sign_in_fake_with(home.path(), "acct-a", Some("ann@example.test"));
        let (mute, pids) = mute_codex(home.path());
        let mut app = app();
        let (hub, server) = server::start(&app.paths).unwrap();
        app.hub = hub;
        let (tx, _rx) = mpsc::channel();
        app.tx = Some(tx);
        app.spend.codex = mute;
        app.agents[0].harness = harness::Kind::OpenAi;
        app.sign_read();
        app.submit("/spend");
        let pid = started(&pids).remove(0);
        if stop_first {
            app.submit("/stop @all");
        }
        let closing = app.begin_close(server).unwrap();
        closing.result.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        assert!(reaped(&pid), "stop first: {stop_first}");
        harness::openai::models::HOME.set(None);
    }
}

/// The limits request goes out only with a plan sign-in: a fake codex
/// program counts its starts, 0 signed out or not yet read, 1 signed in.
#[cfg(unix)]
#[test]
fn spend_starts_no_codex_without_a_plan_sign_in() {
    let home = tempfile::tempdir().unwrap();
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    harness::openai::oauth::sign_in_fake_with(home.path(), "acct-a", Some("ann@example.test"));
    let (codex, account, starts) = fake_codex(home.path());
    std::fs::write(&account, "null").unwrap();
    let count = || std::fs::read_to_string(&starts).map_or(0, |s| s.lines().count());
    let mut app = app();
    let (tx, _rx) = mpsc::channel();
    app.tx = Some(tx);
    app.spend.codex = codex;
    app.agents[0].harness = harness::Kind::OpenAi;
    // not yet read, then signed out; the once-a-minute stamp is cleared
    // each time so it hides no start
    app.submit("/spend");
    app.spend.codex_read = None;
    app.sign_stamp.2 = true;
    app.signed_out = true;
    app.submit("/spend");
    app.spend.codex_read = None;
    app.signed_out = false;
    app.submit("/spend");
    let until = Instant::now() + Duration::from_secs(10);
    while count() == 0 && Instant::now() < until {
        thread::sleep(Duration::from_millis(20));
    }
    // a start from the signed-out calls would show here as a second one
    thread::sleep(Duration::from_millis(200));
    assert_eq!(count(), 1);
    harness::openai::models::HOME.set(None);
}

/// The codex program's limits reader: /spend asks it only
/// with a plan member in the group, not for one removed; with no codex
/// there is no row and no error; an OpenAI answer's window is shown in
/// place of codex's same one, never twice.
#[test]
fn spend_asks_the_codex_program_only_for_a_plan_member() {
    let home = tempfile::tempdir().unwrap();
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    let mut app = app();
    let (tx, _rx) = mpsc::channel();
    app.tx = Some(tx);
    app.spend.codex = home.path().join("missing").display().to_string();
    app.submit("/spend");
    assert_eq!(app.spend.codex_read, None);
    app.agents[0].harness = harness::Kind::OpenAi;
    // a plan member with no plan sign-in: codex is not started
    app.submit("/spend");
    assert_eq!(app.spend.codex_read, None);
    harness::openai::oauth::sign_in_fake_with(home.path(), "acct-a", Some("ann@example.test"));
    app.sign_read();
    app.spend.codex_missing = true;
    app.submit("/spend");
    assert_eq!(app.spend.codex_read, None);
    assert!(app.limits.is_empty() && !app.entries.iter().any(|e| e.kind == Kind::Error));
    assert_usage_link(&app);
    app.spend.codex_missing = false;
    app.agents[0].removed = true;
    app.submit("/spend");
    assert_eq!(app.spend.codex_read, None);
    let week = member_types::Limit { name: "codex_seven_day".into(), used: 0.85, resets: 0, status: "allowed".into() };
    app.app.take_codex_limits(app.app.picker.sign_who.clone(), Some(vec![week]));
    assert_eq!(limit_name(&app.limits[0].name), "OpenAI 7-day");
    // Spend shows it alone; with a OpenAI answer's, that one only
    assert_eq!(shown_limits(&app.limits).count(), 1);
    let openai = member_types::Limit { name: "openai_seven_day".into(), used: 0.5, resets: 0, status: "allowed".into() };
    app.limits.push(openai);
    assert_eq!(shown_limits(&app.limits).map(|l| l.name.as_str()).collect::<Vec<_>>(), ["openai_seven_day"]);
    // an OpenAI 5-hour hides only the codex 5-hour: the 7-day stays
    let limit = |name: &str| member_types::Limit { name: name.into(), used: 0.1, resets: 0, status: "allowed".into() };
    app.limits = vec![limit("openai_five_hour"), limit("codex_five_hour"), limit("codex_seven_day")];
    let shown: Vec<_> = shown_limits(&app.limits).map(|l| limit_name(&l.name)).collect();
    assert_eq!(shown, ["OpenAI 5-hour", "OpenAI 7-day"]);
    harness::openai::models::HOME.set(None);
}

#[test]
fn spend_skips_a_missing_codex_after_the_retry_interval() {
    let mut app = app();
    let (tx, _rx) = mpsc::channel();
    app.tx = Some(tx);
    app.agents[0].harness = harness::Kind::OpenAi;
    app.sign_stamp.2 = true;
    let last = Instant::now() - Duration::from_secs(61);
    app.spend.codex_read = Some(last);
    app.handle(Ev::CodexMissing);
    app.submit("/spend");
    assert_eq!(app.spend.codex_read, Some(last));
}

#[test]
fn spend_does_not_show_plan_limits_until_openai_reports_them() {
    let mut app = app();
    app.agents[0].harness = harness::Kind::OpenAi;
    app.sign_stamp.2 = true;
    app.submit("/spend");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 35)).unwrap();
    let mut draw = |app: &App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let before = draw(&app);
    assert!(before.contains(PLAN_USAGE) && before.contains("Manage ChatGPT usage") && !before.contains("limit "), "{before}");
    assert_eq!(app.close_summary().usage, ["OpenAI: limits not reported"]);
    let week = member_types::Limit { name: "openai_seven_day".into(), used: 0.61, resets: 0, status: "allowed".into() };
    app.agent_event(0, AgentEvent::Limits(vec![week]));
    let after = draw(&app);
    assert!(after.contains("7-day limit") && after.contains("61%"), "{after}");
    assert!(app.openai_limits(&app.agents[0]).is_some_and(|line| line.contains("7-day 61%")));
    assert_eq!(app.close_summary().usage, ["OpenAI: 7-day 39% left"]);
}

#[test]
fn an_openai_member_s_limits_model_and_spend_are_its_own() {
    // OpenAI's windows are another account's, named apart from Claude's
    assert_eq!((limit_name("seven_day"), limit_name("openai_seven_day")), ("Claude 7-day".into(), "OpenAI 7-day".into()));
    // openai/X is collab's: none with no plan's list
    assert!(!known_model("openai/gpt-6.2-astra") && known_model("opus") && !known_model("openai/") && !known_model("gpt-6"));
    assert!(known_model("anthropic/opus") && !known_model("anthropic/unknown") && !known_model("anthropic/openai/custom"));
    let app = app();
    let mut a = Agent::new("carol", std::env::temp_dir(), None, None);
    assert_eq!(app.usage_detail(&a), "Usage not recorded");
    a.harness = harness::Kind::OpenAi;
    // Task accounting still carries older dollars, but the screen does not.
    a.carry(&[(1.5, 0)], Some(1.5));
    assert_eq!(app.usage_detail(&a), "Usage not recorded");
    use crate::harness::openai::pricing::Total;
    app.hub.api_spend.record("carol", Total::count("fixture", false, 225, [3_412_000, 2_900_000, 41_500], 20_000));
    assert_eq!(app.usage_detail(&a), "3.4M in (84% cached) · 41k out");
    // with no dollars, OpenAI usage still identifies whose plan it consumes
    let mut b = Agent::new("dan", std::env::temp_dir(), None, None);
    (b.harness, b.tokens) = (harness::Kind::OpenAi, [1, 41_200, 38_900, 812]);
    assert_eq!(requests(&b).as_deref(), Some("41K in, 38K cached, 812 out in 1 request"));
    let details = app.member_facts(&b, "", 90).iter().map(|line| line.to_string()).collect::<Vec<_>>().join("\n");
    assert!(details.contains("Using ChatGPT plan") && details.contains(harness::openai::MANAGE_USAGE), "{details}");
}

#[test]
fn a_compacted_member_is_told_what_it_holds_and_owes() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    // one collab asked for: a turn of its own
    let compacted = |app: &mut App, i: usize| {
        app.agents[i].compacting = true;
        app.agent_event(i, AgentEvent::Compacted { auto: false, before: 0, after: 0, summary: None })
    };
    let mine = app.hub.add_task("lexer", "alice", None, &["a test for tabs"], i64::MAX, &mut String::new()).unwrap().unwrap();
    let theirs = app.hub.add_task("parser", "bob", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    let done = app.hub.add_task("planner", "alice", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    app.hub
        .write(|s| {
            s.claim(mine, "alice", &mut String::new())?;
            s.claim(theirs, "bob", &mut String::new())?;
            s.done(theirs, "bob", Some("n"), Some("alice"), &mut String::new())?;
            s.claim(done, "alice", &mut String::new())?;
            s.done(done, "alice", Some("n"), Some("bob"), &mut String::new()).map(|_| ())
        })
        .unwrap();
    app.agents[0].status = Status::Working;
    // one in the middle of its work: it goes on in that turn, and a note
    // at its end would start another for nothing
    app.agents[0].context = 173_000;
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 0, after: 0, summary: None });
    assert!(app.agents[0].queue.is_empty());
    // with no count of what is left (codex), its context is unknown until
    // its next reply: the old size would have a merge compact it again
    assert_eq!(app.agents[0].context, 0);
    assert!(app.entries.last().unwrap().text.contains("it was full"));
    // codex calls every one its own: asked, when collab asked for it
    app.agents[0].compacting = true;
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 0, after: 0, summary: None });
    assert!(app.entries.last().unwrap().text.contains("(asked)"));
    app.agents[0].compacting = false;
    app.agents[0].queue.clear();
    // a review whose check still runs is not owed yet
    app.hub.check_start(theirs, "c1");
    compacted(&mut app, 0);
    assert!(!app.agents[0].queue.last().expect("no note").1.contains("waits on your review"));
    app.agents[0].queue.clear();
    app.hub.check_end(theirs, "c1");
    app.tern = true;
    app.agents[0].compacting = true;
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0, summary: Some("A local note that must not be sent.".into()) });
    assert!(app.entries.last().unwrap().compaction.is_some());
    let note = &app.agents[0].queue.last().expect("no note").1;
    assert_eq!(
        note,
        &format!(
            "[collab] Your context was compacted, and its summary may have dropped some of this; the board says:\
                 \n- task {mine} is yours: lexer\n  - accept: a test for tabs\
                 \n- task {theirs} by @bob waits on your review: parser\
                 \n- task {done} is yours, in review by @bob: planner\
                 \n\nCall `read` for the group's news, then go on."
        )
    );
    // With a read, omit only collab's final instruction, not a quote in a task or message.
    let board = note.strip_suffix(wake::COMPACTED_READ).unwrap();
    let message = "User text: Call `read` for the group's news, then go on.";
    let read = format!("New messages:\n#7 robin [say] {message}");
    let wake = (7, format!("[collab] #7 @robin wrote to {}:\n{message}{}{}", wake::FOR_ADVISOR, wake::ADVISOR_ACTION, wake::READ_FIRST));
    let prefix = format!("[collab] #7 @robin wrote to {}.{}\n\n", wake::FOR_ADVISOR, wake::ADVISOR_ACTION);
    let supplied = format!("\n\nYour read, done for you (no need to call read now):\n{read}");
    assert_eq!(wake::woken(&[wake.clone(), (0, note.clone())], &read), format!("{prefix}{board}{supplied}"));
    let board_with_quote = board.replacen("a test for tabs", message, 1);
    let note_with_quote = format!("{board_with_quote}{}", wake::COMPACTED_READ);
    assert_eq!(wake::woken(&[wake, (0, note_with_quote)], &read), format!("{prefix}{board_with_quote}{supplied}"));
    // a member that holds and owes nothing is told nothing, nor one with
    // only its own in review: it has nothing to do; nor one not running,
    // which this would start
    app.agents[2].status = Status::Working;
    compacted(&mut app, 2);
    assert!(app.agents[2].queue.is_empty());
    let docs = app.hub.add_task("docs", "carol", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    app.hub
        .write(|s| {
            s.claim(docs, "carol", &mut String::new())?;
            s.done(docs, "carol", Some("n"), Some("bob"), &mut String::new()).map(|_| ())
        })
        .unwrap();
    compacted(&mut app, 2);
    assert!(app.agents[2].queue.is_empty());
    app.agents[0].status = Status::Exited;
    app.agents[0].queue.clear();
    compacted(&mut app, 0);
    assert!(app.agents[0].queue.is_empty());
}

#[test]
fn a_turns_spend_is_added_to_today_without_reading_the_days_again() {
    let mut app = app();
    app.read_days();
    let end = |app: &mut App, cost: f64| {
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    };
    let today = |app: &App| app.days.last().map(|d| d.1);
    // the first turn counts none, the next its spend over the first
    end(&mut app, 1.0);
    end(&mut app, 2.5);
    assert_eq!(today(&app), Some(1.5));
    // a turn three days on moves the window in memory: the days skipped
    // are $0, the $1.50 stays on its own day, the turn's $0.50 is today's
    let now = chrono::Local::now().date_naive();
    let back = |n: u64| now - chrono::Days::new(n);
    app.days = (3..DAYS as u64 + 3).rev().map(|n| (back(n), 0.0)).collect();
    app.days.last_mut().unwrap().1 = 1.5;
    end(&mut app, 3.0);
    assert_eq!(app.days.len(), DAYS);
    assert_eq!(app.days[DAYS - 4..], [(back(3), 1.5), (back(2), 0.0), (back(1), 0.0), (now, 0.5)]);
}

#[test]
fn a_members_context_is_asked_on_its_own_once() {
    let mut app = app();
    app.tern = true;
    for _ in 0..2 {
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    }
    // asked after the first turn (here it cannot be reached), not again
    assert!(app.events.context_auto.contains("alice"));
    assert_eq!(shown(&app).iter().filter(|t| t.starts_with("could not reach @alice")).count(), 1);
}

/// A login answer queued before its process ended (stopped, killed,
/// replaced) does not change the member's route; its live process's does.
#[test]
fn an_ended_process_s_login_answer_changes_nothing() {
    use std::sync::{Arc, atomic::AtomicBool};
    let mut app = app();
    app.agent_event(0, AgentEvent::Login(Paid::Plan, Arc::new(AtomicBool::new(true))));
    assert_eq!(app.agents[0].login, Paid::Unknown);
    app.agent_event(0, AgentEvent::Login(Paid::Api, Arc::new(AtomicBool::new(false))));
    assert_eq!(app.agents[0].login, Paid::Api);
    app.agent_event(0, AgentEvent::Login(Paid::Plan, Arc::new(AtomicBool::new(true))));
    assert_eq!(app.agents[0].login, Paid::Api);
}

#[test]
fn a_held_task_past_three_times_the_median_cost_tells_its_owner_once() {
    let mut app = app();
    for n in 1..=6 {
        app.hub.add_task(&format!("t{n}"), "bob", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    app.hub.write(|s| s.claim(6, "alice", &mut String::new())).unwrap();
    // on a plan, as the tasks weighed
    app.agents[0].init = Some(member_types::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = Paid::Plan;
    app.delivery.claims.insert(6, Claim { owner: Some(working("alice", 0.5, (Paid::Plan, 0))), ..Claim::default() });
    let end =
        |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    let told = |app: &App| {
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT body FROM messages WHERE kind = 'budget'", 10_000, &mut out)).unwrap();
        out.lines().skip(1).map(str::to_owned).collect::<Vec<_>>()
    };
    // four finished tasks are too few to know a median
    for id in 1..=4 {
        app.hub.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, Some("plan")).unwrap();
    }
    end(&mut app, 9.0);
    assert!(told(&app).is_empty());
    app.hub.add_metric(5, SYSTEM, "cost", 2.0, Some("$"), None, Some("plan")).unwrap();
    // $2.50 since the claim is under 3 × $1
    end(&mut app, 3.0);
    assert!(told(&app).is_empty() && app.agents[0].over.is_empty());
    end(&mut app, 4.0);
    end(&mut app, 5.0);
    let told = told(&app);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("@alice: task 6 has cost $3.50, more than 3 times a finished task's median ($1.00)"), "{told:?}");
    // what the tray card says: its last cost
    assert_eq!(app.agents[0].over, [(6, 4.5)]);
}

/// A task's cost row and card say how its owner paid, as at its claim
/// and at each turn end after: a change on the way is mixed.
#[test]
fn a_task_s_cost_says_how_it_was_paid() {
    let (plan, key) = (Some("none"), Some("ANTHROPIC_API_KEY"));
    // a retention cut after the claim: none, one that folded no request of
    // alice's, one that folded hers from before the claim, one that folded
    // a request of hers in the span; only the last takes the tokens, never
    // the dollars, which are the turns' spend
    let (none, others, hers, openai) = (0, 1, 2, 3);
    for (ways, note, words, cut) in [
        (&[plan, plan][..], "plan", false, none),
        (&[key, key], "api", false, none),
        (&[plan, key], "mixed", true, none),
        (&[plan, key, plan], "mixed", true, none),
        // a Claude member before its init: not known, no note
        (&[None, plan], "NULL", false, none),
        (&[plan, plan], "plan", false, others),
        (&[plan, plan], "plan", false, hers),
        (&[key, key], "api", false, hers),
        (&[plan, key], "mixed", true, hers),
        (&[plan, plan], "plan", false, openai),
        (&[plan, key], "mixed", true, openai),
    ] {
        let mut app = App::offline(&["alice"]);
        app.hub.add_task("t", "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
        // "none" with a subscription's login
        let pays = |app: &mut App, way: Option<&str>| {
            app.agents[0].init = way.map(|s| member_types::Init { key_source: s.into(), ..Default::default() });
            app.agents[0].login = Paid::Plan;
        };
        let end =
            |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
        let notice = |app: &mut App, kind: &str| {
            let body = format!("@alice {kind} task 1");
            let id = app.hub.notice_to(kind, &body, None, About::of("alice", Some(1), None)).unwrap();
            app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: Vec::new(), about: About::of("alice", Some(1), None) });
        };
        pays(&mut app, ways[0]);
        end(&mut app, 1.0);
        notice(&mut app, "claim");
        for (n, &way) in ways[1..].iter().enumerate() {
            pays(&mut app, way);
            end(&mut app, 2.0 + n as f64);
        }
        if cut != none {
            app.hub.write(|s| s.exec("INSERT INTO openai_retention_state VALUES (1, 1, NOW())")).unwrap();
            let name = if cut == others { "bob" } else { "alice" };
            let last = if cut == openai { "NOW()" } else { "NOW() - INTERVAL '1 day'" };
            let row = format!("INSERT INTO openai_spend_summary VALUES ('b', '{name}', 'm', false, false, 1, 1, 1, 1, {last}, NULL)");
            app.hub.write(|s| s.exec(&row)).unwrap();
            app.hub.load_api_spend().unwrap();
        }
        notice(&mut app, "done");
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT note FROM metrics WHERE name = 'cost'", 10_000, &mut out)).unwrap();
        assert_eq!(out.lines().nth(1).unwrap_or_default().trim(), note, "{ways:?} {cut}: {out}");
        let card = &app.entries.last().unwrap().text;
        assert!(card.contains(" · $"), "{ways:?} {cut}: {card}");
        assert_eq!(card.contains(" · plan + API"), words, "{ways:?}: {card}");
        assert!(!card.contains("mixed"), "{card}");
        assert_eq!(card.ends_with(" · tokens unknown"), cut == openai, "{ways:?} {cut}: {card}");
        if cut == openai {
            let mut out = String::new();
            app.hub.read(|s| s.query("SELECT name FROM metrics WHERE name LIKE 'tokens_%' OR name = 'requests'", 10_000, &mut out)).unwrap();
            assert_eq!(out.lines().count(), 1, "{ways:?}: {out}");
        }
    }
}

/// A member's spend is weighed by the median of the tasks paid as it
/// pays now: not the rows from before collab kept that, not a member's
/// own `cost` metric, and nothing while how it pays is not known.
#[test]
fn a_budget_weighs_a_member_by_the_tasks_paid_as_it_pays() {
    let mut app = App::offline(&["alice"]);
    for n in 1..=21 {
        app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    for id in 1..=5 {
        app.hub.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, None).unwrap();
        app.hub.add_metric(id + 5, SYSTEM, "cost", 1.0, Some("$"), None, Some("plan")).unwrap();
        app.hub.add_metric(id + 10, "bob", "cost", 1.0, Some("$"), None, Some("api")).unwrap();
    }
    for id in 16..=19 {
        app.hub.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, Some("api")).unwrap();
    }
    app.hub.write(|s| s.claim(21, "alice", &mut String::new())).unwrap();
    let end =
        |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    let told = |app: &App| {
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT body FROM messages WHERE kind = 'budget'", 10_000, &mut out)).unwrap();
        out.lines().count() - 1
    };
    // not known how it pays: no median
    end(&mut app, 10.0);
    assert_eq!(told(&app), 0);
    // on a key, as at its claim: four of collab's rows paid so are too few
    app.agents[0].init = Some(member_types::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
    let paid = app.paid_now("alice");
    app.delivery.claims.insert(21, Claim { owner: Some(working("alice", 0.0, paid)), ..Claim::default() });
    end(&mut app, 10.5);
    assert_eq!(told(&app), 0);
    app.hub.add_metric(20, SYSTEM, "cost", 1.0, Some("$"), None, Some("api")).unwrap();
    end(&mut app, 11.0);
    assert_eq!(told(&app), 1);
}

/// A held task with a part paid another way than its owner pays now is
/// weighed by no median: a plan's $10 estimate and a key's $0.10 are no
/// one sum. Its owner moved in it, or took it from one on a
/// plan.
#[test]
fn a_held_task_paid_two_ways_is_over_no_budget() {
    for (moved, earlier, told) in [(true, None, 0), (false, Some(Paid::Plan), 0), (false, Some(Paid::Api), 1)] {
        let mut app = App::offline(&["alice"]);
        for n in 1..=6 {
            app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
        }
        for id in 1..=5 {
            app.hub.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, Some("api")).unwrap();
        }
        app.hub.write(|s| s.claim(6, "alice", &mut String::new())).unwrap();
        let pays = |app: &mut App, s: &str| app.agents[0].init = Some(member_types::Init { key_source: s.into(), ..Default::default() });
        let end =
            |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
        // how it pays at its claim
        pays(&mut app, if moved { "none" } else { "ANTHROPIC_API_KEY" });
        end(&mut app, 0.0);
        let at = app.delivery.paying["alice"];
        let earlier_cost = if earlier.is_some() { 10.0 } else { 0.0 };
        app.delivery.claims.insert(6, Claim { owner: Some(working("alice", 0.0, at)), earlier: earlier_cost, paid: earlier, ..Claim::default() });
        // on a key now, $10.10 in all past 3 × $1
        pays(&mut app, "ANTHROPIC_API_KEY");
        end(&mut app, if moved { 10.1 } else { 0.1 });
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT body FROM messages WHERE kind = 'budget'", 10_000, &mut out)).unwrap();
        assert_eq!(out.lines().count() - 1, told, "moved {moved}, earlier {earlier:?}: {out}");
    }
}

/// A finished task's route is collab's last cost row's, warm and read
/// again: one with no route known after one on a key is in no median; a
/// member's own row changes nothing.
#[test]
fn a_task_s_route_is_collab_s_last_cost_row_s() {
    let app = App::offline(&["alice"]);
    app.hub.add_task("t", "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    let paid = |app: &App| {
        let warm = app.hub.measured(|all| all.iter().find(|m| m.name == "cost").and_then(|m| m.paid)).unwrap();
        let mut all = Vec::new();
        app.hub.read(|s| s.metrics(&mut all)).unwrap();
        let read = all.iter().find(|m| m.name == "cost").and_then(|m| m.paid);
        assert_eq!(warm, read);
        warm
    };
    app.hub.add_metric(1, SYSTEM, "cost", 1.0, Some("$"), None, Some("api")).unwrap();
    assert_eq!(paid(&app), Some((Paid::Api, 1.0)));
    app.hub.add_metric(1, "bob", "cost", 9.0, Some("$"), None, Some("plan")).unwrap();
    assert_eq!(paid(&app), Some((Paid::Api, 1.0)));
    app.hub.add_metric(1, SYSTEM, "cost", 2.0, Some("$"), None, None).unwrap();
    assert_eq!(paid(&app), None);
    app.hub.add_metric(1, "bob", "cost", 9.0, Some("$"), None, Some("api")).unwrap();
    assert_eq!(paid(&app), None);
}

/// A Claude member's API dollars are its turns' that paid the API as they
/// started and as they ended, apart from the rest, and outlive a restart
/// and a turn on another provider: a turn whose route is not known as it
/// starts, or changes in it, adds none; a new session's spend after a
/// restart adds only what it spent.
#[test]
fn a_claude_member_s_api_dollars_are_kept_apart_across_a_restart() {
    use std::sync::{Arc, atomic::AtomicBool};
    let init = |app: &mut App, s: &str| app.agent_event(0, AgentEvent::Init(member_types::Init { key_source: s.into(), ..Default::default() }));
    let login = |app: &mut App, paid| app.agent_event(0, AgentEvent::Login(paid, Arc::new(AtomicBool::new(false))));
    let start = |app: &mut App| {
        app.agents[0].status = Status::Idle;
        app.tell(0, 0, "[collab] go on".into());
    };
    let end =
        |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    let shown = |app: &App| {
        let members: Vec<&Agent> = app.agents.iter().collect();
        (app.spend_member_value(&app.agents[0]), claude_api_line(&members))
    };
    let mut app = App::offline(&["alice"]);
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    // its first turn starts before its init: no route known
    start(&mut app);
    init(&mut app, "none");
    end(&mut app, 1.0);
    // its login check says the API late, in its next turn: that turn
    // started Unknown and adds none
    start(&mut app);
    login(&mut app, Paid::Api);
    end(&mut app, 2.0);
    // newly on the API: its $2.00 from before are not the API's
    assert_eq!(shown(&app), ("$0.00 API".into(), "Claude API · $0.00".into()));
    // the API as it starts and ends: its $1.50
    start(&mut app);
    end(&mut app, 3.5);
    let before = shown(&app);
    assert_eq!(before, ("$1.50 API".into(), "Claude API · $1.50".into()));
    // the plan and the API again in one turn: none
    start(&mut app);
    login(&mut app, Paid::Plan);
    login(&mut app, Paid::Api);
    end(&mut app, 4.0);
    assert_eq!(shown(&app), ("$1.50 API".into(), "Claude API · $1.50".into()));
    // a turn on another provider writes NULL, and the Claude total holds
    app.agents[0].harness = harness::Kind::OpenAi;
    start(&mut app);
    end(&mut app, 4.0);
    app.agents[0].harness = harness::Kind::Claude;
    assert_eq!(app.hub.write(|s| s.turn_api("alice")).unwrap(), 1.5);
    // a turn from before the column has NULL, which counts 0
    app.hub.write(|s| s.add_turn("bob", 9.0, 0.0, 0, [0; 4], None, None, None, false)).unwrap();
    assert_eq!(app.hub.write(|s| s.turn_api("bob")).unwrap(), 0.0);
    // all of it on the API: the API's alone
    let mut all = Agent::new("carol", app.paths.root.clone(), None, None);
    all.carry(&[(4.0, 0)], Some(0.0));
    all.api_spent = 4.0;
    all.reported_usd = Some(4.0);
    all.init = Some(member_types::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
    assert_eq!(app.spend_member_value(&all), "$4.00 API");
    // collab starts again, as its start reads a member back; its resumed
    // session reports from the session's start, the $4.00 included
    let hub = app.hub.clone();
    let mut app = App::offline(&["alice"]);
    app.hub = hub;
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    let (turns, base, api) =
        app.hub.write(|s| stoolap::Result::Ok((s.turns("alice", agents::CONTEXTS)?, s.turn_cost("alice", None)?.0, s.turn_api("alice")?))).unwrap();
    app.agents[0].carry(&turns, base);
    app.agents[0].api_spent = api;
    // its route not known yet: no API dollars on its row
    assert_eq!(shown(&app), ("login not known".into(), "Claude API · usage not reported".into()));
    // its new process's first turn starts before its init: none, though
    // its end starts the compaction asked in it, on the key; the next turn
    // on its key adds its $1.00
    start(&mut app);
    init(&mut app, "ANTHROPIC_API_KEY");
    app.agents[0].compact().unwrap();
    end(&mut app, 5.0);
    assert!(app.agents[0].compacting);
    assert_eq!(shown(&app), ("$1.50 API".into(), "Claude API · $1.50".into()));
    end(&mut app, 5.0);
    start(&mut app);
    end(&mut app, 6.0);
    assert_eq!(shown(&app), ("$2.50 API".into(), "Claude API · $2.50".into()));
    // back on the plan between turns: the plan's turn adds none
    init(&mut app, "none");
    login(&mut app, Paid::Plan);
    start(&mut app);
    end(&mut app, 7.0);
    // on the plan its row names the plan and no dollars
    assert_eq!(shown(&app), ("Claude plan".into(), "Claude API · $2.50".into()));
    // on the API again: the kept dollars come back
    init(&mut app, "ANTHROPIC_API_KEY");
    assert_eq!(shown(&app), ("$2.50 API".into(), "Claude API · $2.50".into()));
    // a wrapper pick is not a Claude member: no route, no dollars
    app.agents[0].harness = harness::Kind::Wrapper;
    assert_eq!(app.spend_member_value(&app.agents[0]), "login not known");
}

/// The Claude recaps' cost is a line of its own in Spend's Claude section
/// on the API, as Spend opens; on a plan, the plan's, as a member's is.
#[test]
fn spend_shows_the_claude_recaps_on_the_api_alone() {
    use std::sync::{Arc, atomic::AtomicBool};
    let lines = |app: &App| {
        let members: Vec<&Agent> = app.agents.iter().collect();
        let [_, (_, claude), _] = app.spend_sections(&members);
        claude.into_iter().map(|l| if let SpendLine::Text { key, text, .. } = l { format!("{key}: {text}") } else { String::new() }).collect::<Vec<_>>()
    };
    let mut app = App::offline(&["alice"]);
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    app.agent_event(0, AgentEvent::Init(member_types::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() }));
    app.open_spend();
    assert!(!lines(&app).iter().any(|l| l.starts_with("claude-recaps")), "{:?}", lines(&app));
    // a recap on the plan first: none of its cost is the API's
    app.hub.write(|s| s.add_recap(0.5, [1, 1_100, 0, 40], Some(false), harness::Kind::Claude.provider())).unwrap();
    app.panel = None;
    app.open_spend();
    assert!(!lines(&app).iter().any(|l| l.starts_with("claude-recaps")), "{:?}", lines(&app));
    app.hub.write(|s| s.add_recap(0.001, [1, 1_100, 0, 40], Some(true), harness::Kind::Claude.provider())).unwrap();
    app.panel = None;
    app.open_spend();
    assert!(lines(&app).contains(&"claude-recaps: Recaps · <$0.01".to_owned()), "{:?}", lines(&app));
    app.hub.write(|s| s.add_recap(0.03, [1, 1_100, 0, 40], Some(true), harness::Kind::Claude.provider())).unwrap();
    app.hub.write(|s| s.add_recap(0.02, [1, 1_100, 0, 40], Some(true), harness::Kind::Claude.provider())).unwrap();
    // read as Spend opens
    app.panel = None;
    app.open_spend();
    assert!(lines(&app).contains(&"claude-recaps: Recaps · $0.05".to_owned()), "{:?}", lines(&app));
    // on the plan: no dollars
    app.agent_event(0, AgentEvent::Init(member_types::Init { key_source: "none".into(), ..Default::default() }));
    app.agent_event(0, AgentEvent::Login(Paid::Plan, Arc::new(AtomicBool::new(false))));
    assert!(!lines(&app).iter().any(|l| l.starts_with("claude-recaps")), "{:?}", lines(&app));
}

/// When a task's earlier owner's part ends, in a_task_given_back_* .
#[derive(Clone, Copy, Debug, PartialEq)]
enum Handoff {
    /// It gives the task back between turns.
    Idle,
    /// It gives it back in a turn that ends before the new owner's claim.
    InTurn,
    /// Its turn ends after the new owner's done turn.
    Late,
    /// collab restarts before its turn ends.
    Restart,
    /// It is removed before its turn ends.
    Removed,
    /// Its process ends after the new owner's done turn, with no turn end.
    Exited,
    /// It is on a plan with no dollars for its part.
    Plan,
}

/// alice holds task 6 for $1 and gives it back; bob, who spent $300 on
/// other work, claims it and finishes it for $1.50; alice then spends
/// $48 on other work. `restart` restarts collab after the give-back
/// (1) or after bob's claim (2). Returns the done card's last line, the
/// task's cost rows and the budget notices.
fn handoff(how: Handoff, restart: u8) -> (String, Vec<f64>, usize) {
    let mut app = App::offline(&["alice", "bob"]);
    for n in 1..=6 {
        app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    for id in 1..=5 {
        app.hub.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, None).unwrap();
    }
    // a member's own measurement of the name collab keeps parts by: no
    // part of the task's cost, at a start either
    app.hub.add_metric(6, "alice", "cost_part", 50.0, Some("$"), None, None).unwrap();
    if how == Handoff::Plan {
        app.agents[0].harness = harness::Kind::OpenAi;
    }
    let end = |app: &mut App, i: usize, cost| {
        app.agents[i].status = Status::Idle;
        app.agent_event(i, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    };
    // kept, as the server does, and shown; apart in time from the turns
    let notice = |app: &mut App, kind: &str, who: &str| {
        let body = format!("@{who} {kind} task 6");
        thread::sleep(Duration::from_millis(5));
        let id = app.hub.notice_to(kind, &body, None, About::of(who, Some(6), None)).unwrap();
        app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: Vec::new(), about: About::of(who, Some(6), None) });
        thread::sleep(Duration::from_millis(5));
    };
    let restarted = |app: &mut App| {
        (app.delivery.claims, app.delivery.given, app.delivery.due) = Default::default();
        app.reclaim();
    };
    let alice = if how == Handoff::Plan { 1.0 } else { 2.0 };
    end(&mut app, 0, 1.0);
    end(&mut app, 1, 300.0);
    app.hub.write(|s| s.claim(6, "alice", &mut String::new())).unwrap();
    notice(&mut app, "claim", "alice");
    if how == Handoff::Idle {
        end(&mut app, 0, alice);
    } else {
        app.agents[0].status = Status::Working;
    }
    app.hub.write(|s| s.hand_off(6, "alice", "handoff", &mut String::new())).unwrap();
    notice(&mut app, "drop", "alice");
    match how {
        Handoff::InTurn | Handoff::Plan => end(&mut app, 0, alice),
        Handoff::Restart => restarted(&mut app),
        Handoff::Removed => app.remove("alice"),
        Handoff::Idle | Handoff::Late | Handoff::Exited => {}
    }
    if restart == 1 {
        restarted(&mut app);
    }
    app.hub.write(|s| s.claim(6, "bob", &mut String::new())).unwrap();
    notice(&mut app, "claim", "bob");
    if restart == 2 {
        restarted(&mut app);
    }
    app.agents[1].status = Status::Working;
    notice(&mut app, "done", "bob");
    end(&mut app, 1, 301.5);
    if matches!(how, Handoff::Late | Handoff::Exited) {
        // the done waits for alice's part
        assert!(!app.entries.last().unwrap().text.contains('$'), "{}", app.entries.last().unwrap().text);
        if how == Handoff::Late {
            end(&mut app, 0, alice);
        } else {
            app.agent_event(0, AgentEvent::Exited);
        }
    }
    // alice's spend after it is not the task's
    end(&mut app, 0, 50.0);
    // nothing waits for ever
    assert!(app.delivery.given.is_empty() && app.delivery.due.is_empty(), "{how:?} {restart}");
    let mut out = String::new();
    app.hub.read(|s| s.query("SELECT body FROM messages WHERE kind = 'budget'", 10_000, &mut out)).unwrap();
    let card = app.entries.last().unwrap().text.lines().last().unwrap_or_default().to_owned();
    let cost = app.hub.measured(|all| all.iter().filter(|m| m.name == "cost" && m.task == 6).flat_map(|m| m.values.clone()).collect()).unwrap();
    (card, cost, out.lines().count() - 1)
}

#[test]
fn a_task_given_back_and_taken_by_another_costs_each_owners_part() {
    for how in [Handoff::Idle, Handoff::InTurn, Handoff::Late] {
        // no restart, one before bob's claim, one while bob holds it
        for restart in [0, 1, 2] {
            if how == Handoff::Late && restart > 0 {
                // a restart before alice's turn end is Handoff::Restart
                continue;
            }
            let (card, cost, budget) = handoff(how, restart);
            // $1 of alice's and $1.50 of bob's: not the $301.50 less $1 of
            // their totals, and under 3 × $1
            assert!(card.ends_with(" · $2.50"), "{how:?} {restart}: {card}");
            assert_eq!((cost, budget), (vec![2.5], 0), "{how:?} {restart}");
        }
    }
}

#[test]
fn a_task_given_back_with_no_price_for_its_part_has_no_cost() {
    for how in [Handoff::Restart, Handoff::Removed, Handoff::Plan, Handoff::Exited] {
        for restart in [0, 2] {
            let (card, cost, budget) = handoff(how, restart);
            assert!(!card.contains('$'), "{how:?} {restart}: {card}");
            assert_eq!((cost, budget), (vec![], 0), "{how:?} {restart}");
        }
    }
}

#[test]
fn antigravity_sign_in_help_does_not_open_an_oauth_window() {
    let mut app = app();
    app.submit("/login");
    let entry = app.entries.last().unwrap();
    for platform in ["antigravity", "claude", "openai"] {
        assert!(entry.text.contains(&format!("/login {platform}")));
    }
    app.submit("/login antigravity");
    assert!(app.sign_in.is_none());
    let hint = &app.entries.last().unwrap().text;
    assert!(hint.contains("`agy login`"));
}

/// Two members, alice and bob, and their tasks, for the tests of a task's
/// cost: the notices of the one acting (`me`, alice at first) kept as the
/// server keeps them and shown, apart in time from its turns.
struct Works {
    app: App,
    /// The member acting: 0 alice, 1 bob.
    me: usize,
    /// alice's spend in all.
    spent: f64,
    /// bob's.
    bob: f64,
    /// alice's spend at its first claim.
    first: Option<f64>,
}

impl Works {
    fn new(tasks: i64) -> Self {
        let app = App::offline(&["alice", "bob"]);
        for n in 1..=tasks {
            app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
        }
        Works { app, me: 0, spent: 0.0, bob: 0.0, first: None }
    }

    /// A notice of `kind` about task `id` of the one acting, kept and
    /// shown; "back" is carol's send-back, "fail" a rebase's failed check,
    /// "noop" a failed check that gave nothing back.
    fn notice(&mut self, kind: &str, id: i64) {
        let p = self.keep(kind, id);
        self.show(p);
    }

    /// The notice kept, not shown yet: it is shown after its turn ends.
    fn keep(&mut self, kind: &str, id: i64) -> Posted {
        thread::sleep(Duration::from_millis(3));
        let me = self.app.agents[self.me].name.clone();
        let (kind, about) = match kind {
            "back" => ("review", About { whom: Some(me.clone()), ..About::of("carol", Some(id), Some("review.back")) }),
            "fail" => ("check", About::of(&me, Some(id), Some("check.back"))),
            "noop" => ("check", About::of(&me, Some(id), Some("check.fail"))),
            _ => (kind, About::of(&me, Some(id), None)),
        };
        if kind == "claim" && self.me == 0 {
            self.first.get_or_insert(self.spent);
        }
        let body = format!("{kind} task {id}");
        let id = self.app.hub.notice_to(kind, &body, None, about.clone()).unwrap();
        thread::sleep(Duration::from_millis(3));
        Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: Vec::new(), about }
    }

    fn show(&mut self, p: Posted) {
        self.app.posted(p);
    }

    /// The user's /assign of task `id` to the one acting, kept and shown;
    /// `false` when it was refused and nothing was posted.
    fn assign(&mut self, id: i64) -> bool {
        self.keep_assign(id).map(|p| self.show(p)).is_some()
    }

    /// The user's /assign, kept and not shown yet; none when refused.
    fn keep_assign(&mut self, id: i64) -> Option<Posted> {
        thread::sleep(Duration::from_millis(3));
        let me = self.app.agents[self.me].name.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.app.hub.set_listener(tx);
        self.app.assign(&format!("{id} @{me}"));
        let p = rx.try_recv().ok()?;
        if self.me == 0 {
            self.first.get_or_insert(self.spent);
        }
        thread::sleep(Duration::from_millis(3));
        Some(p)
    }

    /// The `cost` kept with task `id` at its done.
    fn cost(&self, id: i64) -> Option<f64> {
        self.app.hub.measured(|all| all.iter().find(|m| m.task == id && m.name == "cost").map(|m| m.last)).unwrap()
    }

    /// Its turn starts: notices come in it.
    fn turn(&mut self) {
        self.app.agents[self.me].status = Status::Working;
    }

    /// Its turn ends with `cost` more spent and one request.
    fn end(&mut self, cost: f64) {
        let spent = if self.me == 0 { &mut self.spent } else { &mut self.bob };
        *spent += cost;
        let spent = *spent;
        self.app.agents[self.me].status = Status::Idle;
        self.app.agent_event(self.me, AgentEvent::Used([1, 10, 0, 1]));
        self.app.agent_event(self.me, AgentEvent::TurnEnd { is_error: false, cost: Some(spent), window: 0, error: String::new(), retry: Never });
    }

    /// collab starts again: it reads the parts back.
    fn restart(&mut self) {
        (
            self.app.delivery.claims,
            self.app.delivery.given,
            self.app.delivery.due,
            self.app.delivery.leaving,
            self.app.delivery.assigned,
            self.app.delivery.ended,
        ) = Default::default();
        self.app.reclaim();
    }

    /// What each task alice or bob holds or held has cost so far.
    fn costs(&self) -> Vec<(i64, f64)> {
        let spent = |p: &Part| p.spent(if p.who == "alice" { self.spent } else { self.bob });
        let given = |id| self.app.delivery.given.iter().filter(|g| g.0 == id).map(|g| spent(&g.1)).sum::<f64>();
        let mut out: Vec<_> = self.app.delivery.claims.iter().map(|(&id, c)| (id, c.earlier + c.owner.as_ref().map_or(0.0, spent) + given(id))).collect();
        out.sort_by_key(|c| c.0);
        out
    }

    /// The sum of its tasks' costs is not more than it spent since its
    /// first claim.
    fn check(&self, at: &str) {
        let sum: f64 = self.costs().iter().map(|c| c.1).sum();
        assert!(sum <= self.spent - self.first.unwrap_or(self.spent) + 1e-9, "{at}: {sum} of {} since {:?}: {:?}", self.spent, self.first, self.costs());
    }

    /// The requests in the turns each task was worked on so far.
    fn spans(&self) -> Vec<(i64, u64)> {
        let now = chrono::Utc::now();
        let mut out: Vec<_> = self
            .app
            .delivery
            .claims
            .iter()
            .map(|(&id, c)| {
                let given = self.app.delivery.given.iter().filter(|g| g.0 == id).flat_map(|g| g.1.spans_to(now));
                let all = c.spans.iter().cloned().chain(c.owner.iter().flat_map(|o| o.spans_to(now))).chain(given);
                let n = all.map(|(who, from, to)| self.app.hub.read(|s| s.turns_between(&who, from, to)).unwrap()[0]).sum::<u64>();
                (id, n)
            })
            .collect();
        out.sort_by_key(|c| c.0);
        out
    }

    /// The tasks' costs, then the same read back by a start, and the
    /// same turns of each.
    fn read_back(&mut self) -> Vec<(i64, f64)> {
        let (live, turns) = (self.costs(), self.spans());
        self.restart();
        assert_eq!(self.costs(), live.iter().copied().filter(|c| c.1 > 0.0 || self.app.delivery.claims.contains_key(&c.0)).collect::<Vec<_>>());
        assert_eq!(self.spans(), turns.iter().copied().filter(|c| c.1 > 0 || self.app.delivery.claims.contains_key(&c.0)).collect::<Vec<_>>());
        live
    }

    /// A finished task's requests, as kept with its done.
    fn requests(&self, id: i64) -> Option<f64> {
        self.app.hub.measured(|all| all.iter().find(|m| m.task == id && m.name == "requests").map(|m| m.last)).unwrap()
    }
}

/// A member holding a parent and its parts: each turn goes to the one it
/// works on, the one it claimed last not in review, and its tokens with
/// it.
#[test]
fn a_turn_goes_to_the_one_task_its_member_works_on() {
    let mut w = Works::new(3);
    for (id, cost) in [(1, 1.0), (2, 2.0), (3, 4.0)] {
        w.turn();
        w.notice("claim", id);
        w.end(cost);
        w.check("claim");
    }
    // the turn of a done is its task's; the part claimed before is next
    w.turn();
    w.notice("done", 3);
    w.end(1.0);
    w.end(3.0);
    w.turn();
    w.notice("done", 2);
    w.end(1.0);
    // then the parent
    w.end(2.0);
    w.check("parent");
    assert_eq!(w.read_back(), [(1, 3.0), (2, 6.0), (3, 5.0)]);
    // its tokens are the turns its dollars are: the claim's and the done's
    assert_eq!((w.requests(3), w.requests(2)), (Some(2.0), Some(3.0)));
}

/// A task in review takes no turn: not one with no task, not one on
/// another task; sent back, it is the one worked on again, the turn it
/// comes in too.
#[test]
fn a_task_in_review_takes_no_turn_until_it_is_sent_back() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    w.notice("done", 1);
    w.end(2.0);
    // an answer, with no task worked on
    w.end(5.0);
    assert_eq!(w.costs(), [(1, 3.0)]);
    w.turn();
    w.notice("claim", 2);
    w.end(1.0);
    // sent back in a turn on task 2: that turn is task 1's
    w.turn();
    w.notice("back", 1);
    w.end(2.0);
    assert_eq!(w.costs(), [(1, 5.0), (2, 1.0)]);
    w.turn();
    w.notice("done", 1);
    w.end(1.0);
    w.end(4.0);
    w.check("review");
    assert_eq!(w.read_back(), [(1, 6.0), (2, 5.0)]);
}

/// A done and a claim in one turn: the turn is the done's, the claim's
/// task starts at its end.
#[test]
fn a_claim_in_a_done_s_turn_starts_at_its_end() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    w.notice("done", 1);
    w.notice("claim", 2);
    w.end(3.0);
    assert_eq!(w.costs(), [(1, 4.0), (2, 0.0)]);
    w.end(2.0);
    assert_eq!(w.read_back(), [(1, 4.0), (2, 2.0)]);
}

/// A task given back and taken by another: its tokens are both owners'
/// turns on it, as its dollars are; read back by a start, and with the
/// new owner done before the give-back's turn ends.
#[test]
fn a_task_handed_over_keeps_each_owner_s_tokens() {
    for (restart, early) in [(false, false), (true, false), (false, true)] {
        let mut w = Works::new(1);
        w.turn();
        w.notice("claim", 1);
        w.end(1.0);
        w.turn();
        w.notice("drop", 1);
        if !early {
            w.end(2.0);
        }
        w.me = 1;
        w.turn();
        w.notice("claim", 1);
        w.end(4.0);
        if restart {
            assert_eq!(w.read_back(), [(1, 7.0)]);
        }
        w.turn();
        w.notice("done", 1);
        w.end(1.0);
        if early {
            // alice's part is not ended: no cost and no tokens yet
            assert_eq!(w.requests(1), None);
            w.me = 0;
            w.end(2.0);
        }
        // alice's claim and give-back turns, bob's claim and done turns
        assert_eq!(w.requests(1), Some(4.0), "restart {restart}, early {early}");
        let cost = w.app.hub.measured(|all| all.iter().find(|m| m.task == 1 && m.name == "cost").map(|m| m.last)).unwrap();
        assert_eq!(cost, Some(8.0));
    }
}

/// A give-back shown after its turn ended, as when the turn end comes
/// first: the task it worked on before goes on from that turn's end,
/// live and read back by a start alike.
#[test]
fn a_give_back_shown_after_its_turn_is_that_turn_s() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    w.notice("claim", 2);
    w.end(2.0);
    w.turn();
    let drop = w.keep("drop", 2);
    w.end(4.0);
    w.show(drop);
    w.turn();
    w.end(8.0);
    assert_eq!(w.costs(), [(1, 9.0), (2, 6.0)]);
    assert_eq!(w.read_back(), [(1, 9.0), (2, 6.0)]);
}

/// A rebase's failed check gives a finished task back to its owner as a
/// send-back does: the one worked on, read back by a start alike.
#[test]
fn a_failed_check_makes_its_task_the_one_worked_on() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    w.notice("done", 1);
    w.notice("claim", 2);
    w.end(2.0);
    w.end(4.0);
    w.notice("fail", 1);
    w.end(8.0);
    assert_eq!(w.costs(), [(1, 11.0), (2, 4.0)]);
    assert_eq!(w.read_back(), [(1, 11.0), (2, 4.0)]);
}

/// A failed check that gave its task nothing back, as its review could
/// not send it back, leaves the task worked on as it was.
#[test]
fn a_failed_check_that_gave_nothing_back_changes_no_task() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    w.notice("done", 1);
    w.notice("claim", 2);
    w.end(2.0);
    w.end(4.0);
    w.notice("noop", 1);
    w.end(8.0);
    assert_eq!(w.costs(), [(1, 3.0), (2, 12.0)]);
    assert_eq!(w.read_back(), [(1, 3.0), (2, 12.0)]);
}

/// A task the user gives a member with /assign costs as one it claimed:
/// its done card has its dollars and its `cost` is kept, also when
/// collab started again in between.
#[test]
fn an_assigned_task_costs_as_a_claimed_one() {
    for restart in [false, true] {
        let mut w = Works::new(1);
        w.end(1.0);
        // between turns: its next turn is the task's
        assert!(w.assign(1));
        w.turn();
        w.end(2.0);
        if restart {
            w.restart();
        }
        w.turn();
        w.notice("done", 1);
        w.end(3.0);
        assert_eq!(w.cost(1), Some(5.0), "restart: {restart}");
        let card = w.app.entries.iter().rev().find(|e| e.topic == "done").unwrap();
        assert!(card.text.contains("$5.00"), "restart: {restart}: {}", card.text);
        assert_eq!(w.read_back(), [(1, 5.0)]);
    }
}

/// An /assign that comes in a member's turn: that turn stays with the
/// task it had, and the one assigned is the one it works on from its
/// next turn, the same after a start.
#[test]
fn an_assign_in_a_turn_leaves_that_turn_to_the_task_it_had() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    assert!(w.assign(2));
    w.end(4.0);
    assert_eq!(w.costs(), [(1, 5.0), (2, 0.0)]);
    w.turn();
    w.end(2.0);
    assert_eq!(w.read_back(), [(1, 5.0), (2, 2.0)]);
}

/// The same when the /assign's notice is shown only after the turn it
/// came in ended: the next turn is the assigned task's.
#[test]
fn an_assign_shown_after_its_turn_ended_gives_the_next_turn_to_its_task() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    let p = w.keep_assign(2).unwrap();
    w.end(4.0);
    w.show(p);
    w.turn();
    w.end(2.0);
    assert_eq!(w.costs(), [(1, 5.0), (2, 2.0)]);
    assert_eq!(w.read_back(), [(1, 5.0), (2, 2.0)]);
}

/// /assign of a task held already, by another or by the member itself,
/// is refused: no part opens, and the owner's part stays.
#[test]
fn an_assign_of_a_held_task_opens_no_part() {
    let mut w = Works::new(2);
    let claim = |w: &mut Works, id: i64, who: &str| {
        w.app.hub.write(|s| s.claim(id, who, &mut String::new())).unwrap();
        w.notice("claim", id);
    };
    w.turn();
    claim(&mut w, 1, "alice");
    w.end(1.0);
    w.me = 1;
    w.turn();
    claim(&mut w, 2, "bob");
    w.end(2.0);
    // alice is given bob's task, and bob its own
    w.me = 0;
    assert!(!w.assign(2));
    w.me = 1;
    assert!(!w.assign(2));
    w.turn();
    w.end(4.0);
    assert_eq!(w.read_back(), [(1, 1.0), (2, 6.0)]);
}

/// Any order of claims, dones, send-backs, give-backs and turn ends:
/// alice's tasks never cost more than it spent, and a start reads back
/// what each cost.
#[test]
fn a_member_s_tasks_never_cost_more_than_it_spent() {
    for seed in 1..=16u64 {
        let mut w = Works::new(8);
        let mut r = seed;
        let mut next = |n: u64| {
            r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (r >> 33) % n
        };
        let (mut claimed, mut review, mut free): (Vec<i64>, Vec<i64>, Vec<i64>) = (Vec::new(), Vec::new(), (1..=8).collect());
        for step in 0..40 {
            let pick = |v: &mut Vec<i64>, k: u64| v.remove(k as usize % v.len());
            // its own claim, done and give-back are tool calls in its
            // turn, a give-back's notice shown in it or after its end; a
            // send-back or a failed check comes in a turn or between
            match next(9) {
                0 if !free.is_empty() => {
                    let id = pick(&mut free, next(8));
                    w.turn();
                    w.notice("claim", id);
                    claimed.push(id);
                }
                1 if !claimed.is_empty() => {
                    let id = pick(&mut claimed, next(8));
                    w.turn();
                    w.notice("done", id);
                    review.push(id);
                }
                k @ (2 | 4) if !review.is_empty() => {
                    let id = pick(&mut review, next(8));
                    if next(2) == 0 {
                        w.turn();
                    }
                    w.notice(if k == 2 { "back" } else { "fail" }, id);
                    claimed.push(id);
                }
                3 if !claimed.is_empty() => {
                    let id = pick(&mut claimed, next(8));
                    w.turn();
                    w.notice("drop", id);
                }
                5 if !claimed.is_empty() => {
                    let id = pick(&mut claimed, next(8));
                    w.turn();
                    let drop = w.keep("drop", id);
                    w.end(1.0 + next(4) as f64);
                    w.show(drop);
                }
                // a failed check that gave nothing back: still in review
                6 if !review.is_empty() => {
                    let id = review[next(8) as usize % review.len()];
                    w.notice("noop", id);
                }
                _ => w.end(1.0 + next(4) as f64),
            }
            w.check(&format!("seed {seed} step {step}"));
            if step % 10 == 9 {
                w.end(1.0);
                w.read_back();
                w.check(&format!("seed {seed} step {step}, read back"));
            }
        }
    }
}

#[test]
fn a_part_given_back_is_kept_but_is_no_measurement() {
    let app = App::offline(&["alice"]);
    app.hub.add_task("t", "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.hub.add_metric(1, SYSTEM, "cost", 1.0, Some("$"), None, None).unwrap();
    let names = |all: &[crate::store::Measured]| all.iter().map(|m| (m.name.clone(), m.first, m.n, m.values.clone())).collect::<Vec<_>>();
    // the measurements read, kept warm through the writes
    app.hub.measured(names).unwrap();
    app.hub.add_cost_part(1, 50.0, Paid::Api).unwrap();
    // a member's own measurement of the name, as one from before collab
    // kept parts: a measurement as any, its first and count its own, and
    // no part of the task's cost
    assert_eq!(app.hub.add_metric(1, "alice", "cost_part", 7.0, Some("$"), None, None).unwrap(), (7.0, 1));
    assert_eq!(app.hub.add_metric(1, "alice", "cost_part", 9.0, Some("$"), None, None).unwrap(), (7.0, 2));
    // neither the measurements read nor a fresh read of the table has
    // collab's part
    let said = [("cost".to_owned(), 1.0, 1, vec![1.0]), ("cost_part".to_owned(), 7.0, 2, vec![7.0, 9.0])];
    assert_eq!(app.hub.measured(names).unwrap(), said);
    let fresh = app
        .hub
        .read(|s| {
            let mut all = Vec::new();
            s.metrics(&mut all).map(|()| all)
        })
        .unwrap();
    assert_eq!(names(&fresh), said);
    // a start adds up collab's part alone
    let (_, parts) = app.hub.read(|s| s.held_claims()).unwrap();
    assert_eq!(parts, [(1, 50.0, Paid::Api)]);
}

#[test]
fn a_run_of_tool_calls_shows_as_its_latest() {
    let mut app = app();
    tool(&mut app, "1", "ls");
    tool(&mut app, "2", "cargo build");
    app.agent_event(0, AgentEvent::ToolResult { id: "2".into(), is_error: true, text: "boom".into() });
    tool(&mut app, "3", "cargo test");
    // the failure stays, the call before it folds into the run
    assert_eq!(shown(&app), ["Bash cargo build → boom", "Bash cargo test"]);
    // a failure starts a new run
    assert_eq!(app.entries[2].run, 0);
    assert_eq!(app.entries[1].run, 1);
    // text ends the run
    app.agent_event(0, AgentEvent::Text("done".into()));
    tool(&mut app, "4", "git status");
    assert_eq!(shown(&app).len(), 4);
    // one member's stream shows every call
    app.filter = Filter::Agent(0);
    assert_eq!(shown(&app).len(), 5);
}

#[test]
fn spend_places_the_chatgpt_link_after_members_without_moving_their_click_targets() {
    let mut app = App::offline(&["alice", "bob", "carol", "dave"]);
    app.agents[2].tokens = [1, 100, 50, 20];
    app.submit("/spend");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 35)).unwrap();
    let mut draw = |app: &App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let label = "Manage ChatGPT usage";
    assert!(!draw(&app).contains(label));
    app.sign_stamp.2 = true;
    for a in &mut app.agents[2..] {
        a.harness = harness::Kind::OpenAi;
    }
    let text = draw(&app);
    let row = |needle: &str| text.lines().position(|l| l.contains(needle)).unwrap() as u16;
    assert!(row("@carol ·") < row("@dave ·") && row("@dave ·") < row(label), "{text}");
    app.handle(Ev::Click(20, row(label)));
    assert_eq!(app.spend_detail, None);
    app.handle(Ev::Click(20, row("@carol ·")));
    assert_eq!(app.spend_detail, Some(2), "{text}");
}

/// On the API route the terminal's member card has a known
/// model's share even when low; an unknown model's tokens alone.
#[test]
fn an_api_member_s_terminal_card_has_its_known_model_s_share() {
    use crate::harness::openai::{auth::Route, member};
    let mut app = App::offline(&["ann", "bob"]);
    app.hub.api_spend.select_api(true);
    for (a, model) in app.agents.iter_mut().zip(["openai/gpt-6.2-astra", "openai/another-model"]) {
        a.harness = harness::Kind::OpenAi;
        a.window = member::window(model, Route::Api);
        a.model = Some(model.into());
        a.context = 23_000;
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
    let mut card = |app: &mut App, who: &str| {
        (app.crew, app.panel) = (Some(who.into()), Some((Panel::Members, 0)));
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let ann = card(&mut app, "ann");
    assert!(ann.contains("context 2% (23k of 1.1m tokens)"), "{ann}");
    let bob = card(&mut app, "bob");
    assert!(bob.contains("context 23K") && !bob.contains('%'), "{bob}");
}

#[test]
fn spend_and_members_keep_api_estimates_and_limits_away_from_plan_usage() {
    use crate::harness::openai::{
        pricing::{Estimate, Total},
        responses::{ApiLimit, ApiLimits},
    };
    let mut app = App::offline(&["ann", "bob"]);
    for a in &mut app.agents {
        a.harness = harness::Kind::OpenAi;
        a.model = Some("openai/gpt-5.4".into());
    }
    app.sign_stamp.2 = true;
    app.crew = Some("ann".into());
    app.agents[0].carry(&[(90.29, 10_000)], None);
    let ledger = &app.app.hub.api_spend;
    ledger.record("ann", Total { api: Estimate::count("gpt-5.4", 1, [300_000, 290_000, 1000], 300_000), plan_requests: 1, tokens: [300_000, 290_000, 1000] });
    ledger.record("bob", Total { api: Estimate::count("unknown", 1, [100, 0, 10], 100), plan_requests: 0, tokens: [100, 0, 10] });
    let epoch = ledger.select_api(true);
    let mut report = ApiLimits::default();
    report.requests.remaining = Some(17);
    ledger.report(ledger.capture(epoch, "ann").unwrap(), "ann", "gpt-5.4", report);
    app.app.limits.push(member_types::Limit { name: format!("{OPENAI_LIMIT}five_hour"), used: 0.91, resets: 0, status: "allowed".into() });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 40)).unwrap();
    let mut draw = |app: &App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    app.app.panel = Some((Panel::Members, 0));
    let members = draw(&app);
    assert!(members.contains("· API") && !members.contains("ChatGPT usage"), "{members}");
    app.app.panel = Some((Panel::Spend, 0));
    let text = draw(&app);
    for want in ["│OpenAI   ", "OpenAI API · at least $0.11", " $0.11 API", "API · price unknown", "17 left", "long-context surcharge"] {
        assert!(text.contains(want), "{want}: {text}");
    }
    // earlier plan requests do not keep the plan row: every member is on
    // the key now
    // and on the key a row has the key's dollars only, not ann's $90.29
    assert!(!text.contains("ChatGPT plan") && !text.contains("Manage ChatGPT usage") && !text.contains("91%"), "{text}");
    let ann = text.lines().find(|r| r.contains("@ann ·")).unwrap();
    assert!(ann.contains("300k in") && !text.contains("$90.29"), "{text}");
    // the key's limits once, read as words, from whichever member sent the newest
    let newer = ApiLimits {
        tokens: ApiLimit { limit: Some(1_000_000), remaining: Some(962_537), reset: Some(Duration::from_millis(2247)) },
        requests: ApiLimit { limit: Some(5000), remaining: Some(4999), reset: Some(Duration::from_millis(12)) },
        ..ApiLimits::default()
    };
    ledger.report(ledger.capture(epoch, "bob").unwrap(), "bob", "gpt-6.2-sol", newer);
    let text = draw(&app);
    let line = "tokens 962k of 1M left · resets in 2s · requests 4,999 of 5,000 left";
    assert_eq!(text.matches(line).count(), 1, "{text}");
    for raw in ["17 left", "12ms", "962537", "reset window", "API limits"] {
        assert!(!text.contains(raw), "{raw}: {text}");
    }
    assert_eq!(
        api_limit_words(&ApiLimits {
            tokens: ApiLimit { limit: Some(1_500_000), remaining: Some(90_000), reset: Some(Duration::from_secs(75)) },
            ..ApiLimits::default()
        }),
        "tokens 90k of 1.5M left · resets in 1m 15s"
    );
    assert!(api_tokens_low(&ApiLimits { tokens: ApiLimit { limit: Some(1_000_000), remaining: Some(99_999), reset: None }, ..ApiLimits::default() }));
    assert!(!api_tokens_low(&newer));
    // an unpriced request never lets a member's value read as its whole cost
    ledger.record("bob", Total { plan_requests: 1, ..Total::default() });
    assert_eq!(app.spend_member_value(&app.agents[1]), "API · price unknown");
    ledger.record("ann", Total { api: Estimate::count("unknown", 1, [100, 0, 10], 100), plan_requests: 0, tokens: [100, 0, 10] });
    assert_eq!(app.spend_member_value(&app.agents[0]), "at least $0.11 API · 1 unpriced");

    // back on the plan: the plan's row and limits, no API dollars though
    // some are kept, nor the member's other dollars
    app.hub.api_spend.select_api(false);
    let plan = draw(&app);
    for want in ["ChatGPT plan · subscription", "91%", "Manage ChatGPT usage"] {
        assert!(plan.contains(want), "{want}: {plan}");
    }
    assert_eq!(app.spend_member_value(&app.agents[0]), "ChatGPT plan");
    let ann = plan.lines().find(|r| r.contains("@ann ·")).unwrap();
    assert!(ann.contains("ChatGPT plan") && !ann.contains('$'), "{plan}");
    for not in ["OpenAI API", "API ·", "List-price", "long-context", "$0.11"] {
        assert!(!plan.contains(not), "{not}: {plan}");
    }
    // signed out, or a sign-in not read yet: no plan, no limits, one line
    // that says so
    for (read, out) in [(false, false), (true, true)] {
        (app.sign_stamp.2, app.signed_out) = (read, out);
        let none = draw(&app);
        for not in ["ChatGPT plan", "91%", "Manage ChatGPT usage"] {
            assert!(!none.contains(not), "{not}: {none}");
        }
        assert!(none.contains(OPENAI_SIGNED_OUT), "{none}");
        assert_eq!(app.spend_member_value(&app.agents[0]), SPEND_SIGNED_OUT);
        assert_eq!(app.openai_limits(&app.agents[0]), None);
    }
    (app.sign_stamp.2, app.signed_out) = (true, false);
    // on the key again: the kept dollars come back
    app.hub.api_spend.select_api(true);
    assert!(draw(&app).contains("OpenAI API · at least $0.11 · 2 unpriced"));
    assert_eq!(app.spend_member_value(&app.agents[0]), "at least $0.11 API · 1 unpriced");
    // a member on the key with no request yet: $0.00, not an unpriced one
    let mut cat = Agent::new("cat", app.paths.root.clone(), None, None);
    cat.harness = harness::Kind::OpenAi;
    assert_eq!(app.spend_member_value(&cat), "$0.00 API");

    // no OpenAI member and no key: no OpenAI section
    app.hub.api_spend.select_api(false);
    app.limits.clear();
    app.agents[0].harness = harness::Kind::Claude;
    app.agents[1].removed = true;
    for removed in [false, true] {
        app.agents[0].removed = removed;
        let history = draw(&app);
        assert!(!history.contains("OpenAI") && !history.contains("@bob") && !history.contains("Manage ChatGPT usage"), "{history}");
    }
}

#[test]
fn spend_sorts_all_members_and_the_arrow_keys_open_their_counts() {
    let mut app = App::offline(&["aspen", "pine", "moss", "claude", "lark", "maple"]);
    for (i, a) in app.agents.iter_mut().enumerate() {
        a.harness = if matches!(i, 0 | 1 | 4) { harness::Kind::OpenAi } else { harness::Kind::Claude };
    }
    app.sign_stamp.2 = true;
    app.agents[0].carry(&[(90.29, 122_300)], None);
    app.agents[3].carry(&[(70.35, 32_000)], None);
    app.agents[5].carry(&[(42.00, 32_000)], None);
    app.agents[4].last_compact = true;
    app.agents[4].window = 500_000;
    app.agents[0].tokens = [284, 23_700_000, 22_200_000, 26_000];
    app.agents[3].tokens = [2, 100, 50, 20];
    let names: Vec<_> = app.spend_members().iter().map(|(_, a)| a.name.as_str()).collect();
    assert_eq!(names, ["claude", "maple", "moss", "aspen", "lark", "pine"]);
    assert_eq!(spend_context(&app.agents[2]), "context unknown");
    assert_eq!(spend_context(&app.agents[4]), "compacted · 500k tokens");
    assert_eq!(app.spend_member_value(&app.agents[0]), "ChatGPT plan");
    assert_eq!(app.spend_member_value(&app.agents[4]), "ChatGPT plan");
    app.panel = Some((Panel::Spend, 0));
    app.key(KeyEvent::from(KeyCode::Right));
    assert_eq!(app.spend_detail, Some(3));
    app.key(KeyEvent::from(KeyCode::Right));
    assert_eq!(app.spend_detail, Some(0));
    app.key(KeyEvent::from(KeyCode::Left));
    assert_eq!(app.spend_detail, Some(3));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.spend_detail, None);
    assert!(matches!(app.panel, Some((Panel::Spend, _))));
}

#[test]
fn the_tape_draws_each_lane_in_time_and_a_member_s_name_opens_its_stream() {
    let text = screen("tape", 100, 30, false).unwrap();
    let lane = |name: &str| text.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("no {name}:\n{text}")).to_owned();
    assert!(text.contains("Work Tape") && text.contains("5m ago"), "{text}");
    // alice's cargo test failed, her next still runs; bob's edit went well
    assert!(lane("@alice").contains("█·") && lane("@alice").ends_with("██│") && text.contains("running · Bash cargo test --release"), "{text}");
    assert!(lane("@bob").starts_with("│@bob     ███") && text.contains("done · Edit src/tui.rs"), "{text}");
    assert!(lane("task 1").ends_with("█│") && text.contains("running · @bob · @bob works on it"), "{text}");
    let mut app = App::offline(&["alice", "bob"]);
    app.submit("/tape");
    assert!(app.tape);
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(!app.tape);
    app.submit("/tape");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(term.backend().buffer(), false);
    let y = text.lines().position(|l| l.contains("│@bob")).unwrap() as u16;
    app.handle(Ev::Click(2, y));
    assert!(!app.tape && app.filter == Filter::Agent(1), "{text}");
    // more lanes than rows: ↑↓, PgUp/PgDn and the wheel scroll them,
    // a name's click staying on its lane
    let text = screen("tape", 100, 8, false).unwrap();
    assert!(
        text.contains("lanes 1–2 of 4 ─")
            && text.contains("└ ↑↓  Lanes    Click  Open a member's stream    Esc  Close ─")
            && text.contains("│@claude")
            && !text.contains("│@bob"),
        "{text}"
    );
    let mut app = App::offline(&["alice", "bob", "carol"]);
    app.submit("/tape");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 8)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let text = draw(&mut app);
    assert!(text.contains("lanes 1–2 of 3") && text.contains("│@alice") && !text.contains("│@carol"), "{text}");
    app.key(KeyEvent::from(KeyCode::PageDown));
    let text = draw(&mut app);
    assert!(text.contains("lanes 2–3 of 3") && !text.contains("│@alice") && app.tape, "{text}");
    app.handle(Ev::Scroll(-1));
    assert!(draw(&mut app).contains("│@alice"));
    app.key(KeyEvent::from(KeyCode::Down));
    let text = draw(&mut app);
    let y = text.lines().position(|l| l.contains("│@carol")).unwrap() as u16;
    app.handle(Ev::Click(2, y));
    assert!(!app.tape && app.filter == Filter::Agent(2), "{text}");
}

#[test]
fn api_attempt_lines_do_not_survive_a_restart_until_committed() {
    use member_types::ApiAttempt;
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice", "bob"]);
    app.paths.data = dir.path().to_path_buf();
    app.agent_event(0, AgentEvent::Text("previous reply".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Thinking("partial thought".into()));
    app.agent_event(0, AgentEvent::ToolUse { id: "ws1".into(), name: "web_search".into(), input: serde_json::json!({"query":"partial query"}) });
    app.agent_event(0, AgentEvent::Delta("partial answer".into()));
    app.agent_event(1, AgentEvent::Text("other member".into()));
    app.filter = Filter::Agent(0);
    assert_eq!(app.entries.iter().filter(|e| app.visible(e) && e.attempt == AttemptLine::Pending).count(), 3);
    for waiting in [false, true] {
        if waiting {
            app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(Some(Instant::now() + Duration::from_secs(59)))));
            assert!(screen_activity(&app.agents[0]).contains("retry in 59s"));
            assert_eq!(app.entries.iter().filter(|e| app.visible(e)).count(), 1);
        }
        app.keep().unwrap();
        let mut next = App::offline(&["alice", "bob"]);
        next.paths.data = dir.path().to_path_buf();
        assert!(next.restore());
        assert!(next.entries.iter().all(|e| !e.text.contains("partial") && !e.detail.contains("partial")));
        assert!(next.entries.iter().any(|e| e.text == "other member"));
        assert!(next.entries.iter().any(|e| e.text == "previous reply"));
    }
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Delta("retry succeeded".into()));
    app.agent_event(0, AgentEvent::Text("retry succeeded".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Commit));
    app.keep().unwrap();
    let saved = std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap();
    assert!(saved.contains("retry succeeded") && !saved.contains("partial"));
}

#[test]
fn api_failed_attempt_does_not_shorten_the_full_saved_stream() {
    use member_types::ApiAttempt;
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    for i in 0..KEPT {
        app.agent_event(0, AgentEvent::Text(format!("saved {i}")));
    }
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Delta("partial".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
    app.keep().unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    assert!(next.restore());
    assert_eq!(next.entries.iter().filter(|e| e.text.starts_with("saved ")).count(), KEPT);
    assert!(next.entries.iter().any(|e| e.text == "saved 0"));
}

/// A whole answer the store then refuses: the turn takes it back, so the
/// screen and the saved stream keep why the turn ended, not the answer.
#[test]
fn an_answer_the_store_refuses_leaves_the_screen_and_the_saved_stream() {
    use member_types::ApiAttempt;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    app.agents[0].works();
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Delta("Unkept answer".into()));
    app.agent_event(0, AgentEvent::Text("Unkept answer".into()));
    let text = |app: &App| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    assert!(text(&app).contains("Unkept answer"));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
    let error = "collab cannot keep the conversation: fixture write refused".to_owned();
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error, retry: Never });
    let s = text(&app);
    assert!(!s.contains("Unkept answer") && s.contains("collab cannot keep the conversation: fixture write refused"), "{s}");
    app.keep().unwrap();
    let saved = std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap();
    assert!(!saved.contains("Unkept answer") && saved.contains("collab cannot keep the conversation"), "{saved}");
}

#[test]
fn a_kept_post_loses_the_old_line_of_whom_it_reached() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let ix = app.entry("robin", None, Kind::Mine, "look\n→ next: this\n→ after their turn: @alice".into(), String::new());
    app.entries[ix].post = 1;
    app.keep().unwrap();
    // the next start shows it as written: the post's own "→" line stays
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    assert!(next.restore());
    assert_eq!(next.entries.last().unwrap().text, "look\n→ next: this");
}

#[test]
fn a_done_task_keeps_the_openai_requests_since_its_claim_as_tokens() {
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    let mut app = App::offline(&["alice"]);
    let about = About::of("alice", Some(7), None);
    let usage = Usage { input: 50, cached: 40, output: 7, reasoning: 3, tier: None };
    let usage = &usage;
    let row = |session: &'static str| {
        move |s: &crate::store::Session| {
            let r = Request { name: "alice", session, turn: 1, seq: 0, kind: "turn", model: "m", effort: None };
            s.request_add(&r, &Ended { usage, status: Some(200), error: None, tries: 1, ms: 9 }).unwrap();
        }
    };
    let pause = || std::thread::sleep(Duration::from_millis(5));
    for n in 1..=7 {
        app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    // one before the claim, not the task's; two after it
    app.hub.write(row("s"));
    pause();
    app.hub.write(|s| s.post(101, SYSTEM, "claim", "@alice claimed task 7: parser", &about)).unwrap();
    // collab restarted after the claim: this run saw no claim notice
    app.reclaim();
    app.hub.write(row("s"));
    app.hub.write(row("s2"));
    pause();
    let done = "@alice finished task 7 (x)";
    app.hub.write(|s| s.post(102, SYSTEM, "done", done, &about)).unwrap();
    app.posted(Posted { id: 102, author: SYSTEM.into(), kind: "done".into(), body: done.into(), mentions: Vec::new(), about: about.clone() });
    pause();
    // one after the done, not the task's
    app.hub.write(row("s2"));
    let kept = app.hub.measured(<[_]>::to_vec).unwrap();
    let of = |name: &str| kept.iter().find(|m| m.task == 7 && m.name == name).map(|m| m.last);
    assert_eq!([of("requests"), of("tokens_input"), of("tokens_cached"), of("tokens_output")], [Some(2.0), Some(100.0), Some(80.0), Some(14.0)]);
    // a member's query gives the same per task, from the rows themselves
    let sql = "SELECT c.task, COUNT(*), SUM(r.input), SUM(r.cached), SUM(r.output) FROM openai_requests r \
               JOIN (SELECT task, actor, MIN(at) AS a FROM messages WHERE kind = 'claim' GROUP BY task, actor) c ON r.name = c.actor AND r.at >= c.a \
               JOIN (SELECT task, actor, MAX(at) AS b FROM messages WHERE kind = 'done' GROUP BY task, actor) d ON d.task = c.task AND d.actor = c.actor AND r.at <= d.b \
               GROUP BY c.task";
    let mut out = String::new();
    app.hub.write(|s| s.query(sql, 4096, &mut out)).unwrap();
    assert_eq!(out.lines().nth(1), Some("7 | 2 | 100 | 80 | 14"), "{out}");
    // its card counts its session's, from its start (a restart) and after
    // each turn; a new session (/clear) counts from nothing
    app.agents[0].harness = harness::Kind::OpenAi;
    app.agent_event(0, AgentEvent::Session("s".into()));
    assert_eq!(app.agents[0].tokens, [2, 100, 80, 14]);
    app.agent_event(0, AgentEvent::Session("s2".into()));
    assert_eq!(app.agents[0].tokens, [2, 100, 80, 14]);
    app.hub.write(row("s2"));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert_eq!(app.agents[0].tokens, [3, 150, 120, 21]);
    // each request's context brings its count, in the turn too
    app.hub.write(row("s2"));
    app.agent_event(0, AgentEvent::Context(57, None));
    assert_eq!(app.agents[0].tokens, [4, 200, 160, 28]);
    // /clear: none before the new session's first request
    assert!(app.agents[0].clear());
    assert_eq!(app.agents[0].tokens, [0; 4]);
    // a move to Claude leaves the OpenAI session's behind
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    app.agent_event(0, AgentEvent::Session("s2".into()));
    assert_eq!(app.agents[0].tokens, [4, 200, 160, 28]);
    app.set_model(0, "opus");
    assert_eq!((app.agents[0].harness, app.agents[0].tokens), (harness::Kind::Claude, [0; 4]));
    assert_eq!(requests(&app.agents[0]), None);
}

#[test]
fn a_claude_search_turn_stores_its_own_model_usage() {
    let mut app = App::offline(&["kite"]);
    let mut parse = harness::claude::process_search_events("kite".into());
    // Claude Code 2.1.358, against the fake local Messages server. IDs and
    // fields not used by the test were removed. The child made two requests.
    let fixture: Vec<serde_json::Value> =
        include_str!("../../../tests/fixtures/claude_search_usage.jsonl").lines().map(|s| serde_json::from_str(s).unwrap()).collect();
    let mut send = |m: serde_json::Value| {
        for event in parse(m) {
            app.agent_event(0, event);
        }
    };
    for m in &fixture {
        send(m.clone());
    }
    let mut result = fixture.last().unwrap().clone();
    send(result.clone()); // A repeated result must not write another turn.

    result["result_index"] = 1.into();
    let mut control = result.clone();
    control["model_usage_since_last_result"].as_object_mut().unwrap().remove("claude-haiku-5-5");
    send(control); // The cumulative modelUsage still lists Haiku.

    send(fixture[1].clone());
    send(serde_json::json!({"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"search-1","run_id":"run-1"}]}));
    send(serde_json::json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
    result["result_index"] = 2.into();
    send(result.clone()); // The search was lost, even though there is a model total.

    result["result_index"] = 3.into();
    result["model_usage_since_last_result"] = serde_json::Value::Null;
    send(result); // With no per-turn ledger, do not report a measured zero.

    let mut out = String::new();
    app.hub.read(|s| s.query("SELECT input, cached, output, subagent_input, subagent_cached, subagent_output FROM turns ORDER BY id", 4096, &mut out)).unwrap();
    let rows = out.lines().skip(1).collect::<Vec<_>>();
    assert_eq!(
        rows,
        ["1218 | 406 | 26 | 1230 | 410 | 30", "1218 | 406 | 26 | 0 | 0 | 0", "1218 | 406 | 26 | NULL | NULL | NULL", "1218 | 406 | 26 | NULL | NULL | NULL"]
    );
    assert_eq!(app.agents[0].window, 200_000);
}

#[test]
fn a_stopped_claude_search_stores_no_partial_usage() {
    // Claude Code 2.1.358, stopped while the fake server handled the child.
    // The next result still carries the cumulative killed count.
    let (start, stop, result, control) = {
        let mut lines =
            include_str!("../../../tests/fixtures/claude_search_stopped.jsonl").lines().map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap());
        (lines.next().unwrap(), lines.next().unwrap(), lines.next().unwrap(), lines.next().unwrap())
    };
    for (notify, stats, partial) in [(true, true, false), (true, false, true), (false, true, true)] {
        let mut app = App::offline(&["kite"]);
        let mut parse = harness::claude::process_search_events("kite".into());
        let mut result = result.clone();
        if partial {
            result["model_usage_since_last_result"]["claude-haiku-5-5"] =
                serde_json::json!({"inputTokens":105,"outputTokens":15,"cacheReadInputTokens":205,"cacheCreationInputTokens":305});
        }
        if !stats {
            result.as_object_mut().unwrap().remove("subagent_stats");
        }
        let main = serde_json::json!({"type":"assistant","message":{"id":"msg_fixture","model":"claude-opus-4-6","content":[]}});
        for m in [Some(main), Some(start.clone()), notify.then(|| stop.clone()), Some(result), Some(control.clone())].into_iter().flatten() {
            for event in parse(m) {
                app.agent_event(0, event);
            }
        }
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT subagent_input, subagent_cached, subagent_output FROM turns ORDER BY id", 4096, &mut out)).unwrap();
        assert_eq!(out.lines().skip(1).collect::<Vec<_>>(), ["NULL | NULL | NULL", "0 | 0 | 0"]);
    }
}

#[test]
fn a_done_task_keeps_a_claude_or_codex_member_s_turns_since_its_claim_as_tokens() {
    let mut app = App::offline(&["alice"]);
    let about = About::of("alice", Some(7), None);
    let pause = || std::thread::sleep(Duration::from_millis(5));
    let end = |app: &mut App| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    for n in 1..=7 {
        app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    // a turn before the claim is not the task's
    app.agent_event(0, AgentEvent::Used([1, 1000, 900, 10]));
    end(&mut app);
    pause();
    // collab restarted after the claim: this run saw no claim notice
    app.hub.write(|s| s.post(101, SYSTEM, "claim", "@alice claimed task 7: parser", &about)).unwrap();
    app.reclaim();
    app.agent_event(0, AgentEvent::Used([2, 300, 200, 30]));
    end(&mut app);
    // done in a turn: its last requests come with that turn's end
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::Used([1, 100, 80, 5]));
    let done = "@alice finished task 7 (x)";
    app.hub.write(|s| s.post(102, SYSTEM, "done", done, &about)).unwrap();
    app.posted(Posted { id: 102, author: SYSTEM.into(), kind: "done".into(), body: done.into(), mentions: Vec::new(), about });
    let kept = |app: &App| app.hub.measured(<[_]>::to_vec).unwrap();
    assert!(kept(&app).is_empty());
    app.agent_event(0, AgentEvent::Used([1, 50, 40, 2]));
    end(&mut app);
    let kept = kept(&app);
    let of = |name: &str| kept.iter().find(|m| m.task == 7 && m.name == name).map(|m| m.last);
    assert_eq!([of("requests"), of("tokens_input"), of("tokens_cached"), of("tokens_output")], [Some(4.0), Some(450.0), Some(320.0), Some(37.0)]);
    // its cost: the start read its claim back
    assert_eq!(of("cost"), Some(0.0));
}

#[test]
fn a_task_counts_each_harness_s_requests_once_and_an_ended_process_its_own() {
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    let mut app = App::offline(&["alice"]);
    let pause = || std::thread::sleep(Duration::from_millis(5));
    let end = |app: &mut App| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    let notice = |app: &mut App, id: i64, kind: &str, task: i64| {
        let about = About::of("alice", Some(task), None);
        let body = format!("@alice {kind} task {task}");
        app.hub.write(|s| s.post(id, SYSTEM, kind, &body, &about)).unwrap();
        app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: Vec::new(), about });
    };
    let of = |app: &App, task: i64| {
        let kept = app.hub.measured(<[_]>::to_vec).unwrap();
        ["requests", "tokens_input", "tokens_cached", "tokens_output"].map(|n| kept.iter().find(|m| m.task == task && m.name == n).map(|m| m.last))
    };
    notice(&mut app, 1, "claim", 7);
    pause();
    // OpenAI first: two requests
    let usage = Usage { input: 50, cached: 40, output: 7, reasoning: 0, tier: None };
    for _ in 0..2 {
        let r = Request { name: "alice", session: "s", turn: 1, seq: 0, kind: "turn", model: "m", effort: None };
        app.hub.write(|s| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 })).unwrap();
    }
    // then Codex: three requests in one turn
    app.agent_event(0, AgentEvent::Used([3, 300, 200, 30]));
    end(&mut app);
    pause();
    notice(&mut app, 2, "done", 7);
    // one measurement of each: 5 requests, not a 2 and a 3
    assert_eq!(of(&app, 7), [Some(5.0), Some(400.0), Some(280.0), Some(44.0)]);
    let kept = app.hub.measured(<[_]>::to_vec).unwrap();
    assert_eq!(kept.iter().filter(|m| m.task == 7 && m.name == "requests").count(), 1);
    // its process ends in a turn: what that turn used stays with it
    app.agent_event(0, AgentEvent::Used([1, 900, 800, 9]));
    app.agent_event(0, AgentEvent::Exited);
    assert_eq!(app.agents[0].used, [0; 4]);
    pause();
    // a done in a turn its process ends in, with no TurnEnd: measured at
    // the exit, an OpenAI member's requests with nothing used as well
    for (task, used) in [(5, [2, 20, 10, 2]), (6, [0; 4])] {
        notice(&mut app, 10 + task, "claim", task);
        pause();
        app.agents[0].status = Status::Working;
        if used == [0; 4] {
            let r = Request { name: "alice", session: "s", turn: 2, seq: 0, kind: "turn", model: "m", effort: None };
            app.hub.write(|s| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 })).unwrap();
        } else {
            app.agent_event(0, AgentEvent::Used(used));
        }
        notice(&mut app, 20 + task, "done", task);
        assert_eq!(of(&app, task), [None; 4]);
        app.agent_event(0, AgentEvent::Exited);
        pause();
    }
    let ended = [(5, [Some(2.0), Some(20.0), Some(10.0), Some(2.0)]), (6, [Some(1.0), Some(50.0), Some(40.0), Some(7.0)])];
    assert_eq!(ended.map(|(t, _)| of(&app, t)), ended.map(|(_, m)| m));
    // the next turn changes neither
    app.agent_event(0, AgentEvent::Used([4, 4, 4, 4]));
    end(&mut app);
    assert_eq!(ended.map(|(t, _)| of(&app, t)), ended.map(|(_, m)| m));
    pause();
    notice(&mut app, 3, "claim", 8);
    pause();
    app.agent_event(0, AgentEvent::Used([1, 10, 5, 1]));
    end(&mut app);
    pause();
    notice(&mut app, 4, "done", 8);
    assert_eq!(of(&app, 8), [Some(1.0), Some(10.0), Some(5.0), Some(1.0)]);
}

#[test]
fn a_member_s_design_wakes_only_the_advisor() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    let design = |app: &mut App, author: &str, body: &str, mentions: &[&str]| {
        let id = app.hub.post(author, "design", body).unwrap();
        app.posted(Posted {
            id,
            author: author.into(),
            kind: "design".into(),
            body: body.into(),
            mentions: mentions.iter().map(|m| m.to_string()).collect(),
            about: Default::default(),
        });
        let mut out = Vec::new();
        for a in &mut app.agents {
            out.extend(a.queue.drain(..).map(|(_, t)| format!("{}: {t}", a.name)));
        }
        out
    };
    // no advisor: no one
    assert_eq!(design(&mut app, "alice", "the wire format", &[]), Vec::<String>::new());
    // an advisor: only it, with no plan to make
    app.hub.set_role("bob", Some(Role::Advisor));
    let w = design(&mut app, "alice", "the wire format", &[]);
    assert!(w.len() == 1 && w[0].starts_with("bob: ") && w[0].contains("wrote to you") && !w[0].contains("Plan it"), "{w:?}");
    // the advisor's own: no one
    assert_eq!(design(&mut app, "bob", "the store", &[]), Vec::<String>::new());
    // a mention: as any post
    let w = design(&mut app, "alice", "@carol the prompt", &["carol"]);
    assert!(w.len() == 1 && w[0].starts_with("carol: "), "{w:?}");
    // two advisors: one's own design wakes not the other,
    // and its @name still does
    app.hub.set_role("alice", Some(Role::Advisor));
    assert_eq!(design(&mut app, "alice", "the store", &[]), Vec::<String>::new());
    let w = design(&mut app, "alice", "@bob the store", &["bob"]);
    assert!(w.len() == 1 && w[0].starts_with("bob: "), "{w:?}");
    // no plan mode for its author
    assert!(!app.agents[0].planning && !app.hub.write(|s| s.planning("alice")).unwrap());
}
