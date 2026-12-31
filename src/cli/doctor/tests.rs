//! Tests of `collab doctor`: each check, the sign-ins, the member starts and the summary.

use super::*;

#[test]
fn doctor_counts_the_benchmark_target_once() {
    let root = tempfile::tempdir().unwrap();
    for (path, bytes) in [("check-target/bin", 1), ("ann/target/bin", 2), (".bench/target/bin", 4), (".bench/src/lib.rs", 8)] {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; bytes]).unwrap();
    }
    let until = std::time::Instant::now() + Duration::from_secs(5);
    assert_eq!(build_bytes(root.path(), until), 7);
}

#[test]
fn doctor_says_where_builds_go_and_what_old_ones_hold() {
    let data = Path::new("/d");
    let space = |bytes, quota_limited| Some(FreeSpace { bytes, quota_limited });
    let l = builds(Err("build-dir names tmp, not an absolute path".into()), (0, None), data, Vec::new());
    assert_eq!(l.len(), 1);
    assert!(matches!(l[0].mark, Mark::Warn));
    assert_eq!(l[0].what, "builds: in /d, as build-dir cannot be used (build-dir names tmp, not an absolute path)");
    assert_eq!(l[0].fix, format!("fix or remove {}", data.join("build-dir").display()));
    let l = builds(Ok("/tmp/collab-1/g-1".into()), (4_200_000_000, space(11_000_000_000, true)), data, Vec::new());
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].what, "builds: in /tmp/collab-1/g-1, 4.2 GB there, 11 GB free under your quota; a member uses build-dir from its next start");
    let l = builds(Ok("/tmp/collab-1/g-1".into()), (0, space(11_000_000_000, false)), data, Vec::new());
    assert_eq!(l[0].what, "builds: in /tmp/collab-1/g-1, 0 B there, 11 GB free to you; a member uses build-dir from its next start");
    let l = builds(Ok("/tmp/collab-1/g-1".into()), (0, None), data, Vec::new());
    assert_eq!(l[0].what, "builds: in /tmp/collab-1/g-1, 0 B there; a member uses build-dir from its next start");
    for (free, warn) in [(crate::platform::scratch::WARN_FREE - 1, true), (crate::platform::scratch::WARN_FREE, false)] {
        let l = builds(Ok("/tmp/collab-1/g-1".into()), (0, space(free, true)), data, Vec::new());
        assert_eq!(matches!(l[0].mark, Mark::Warn), warn);
    }
    let old = vec![(2_000_000_000, "/d/check-target".into()), (1_500_000_000, "/d/worktrees/ann/target".into())];
    let l = builds(Ok("/tmp/collab-1/g-1".into()), (0, None), data, old);
    assert_eq!((l[1].what.as_str(), l[1].fix.as_str()), ("old builds in the data: 3.5 GB", "rm -rf /d/check-target /d/worktrees/ann/target"));
    // a path with a space or a quote stays one word
    let old = vec![(1, "/my data/check-target".into()), (1, "/d/it's/target".into())];
    let l = builds(Ok("/tmp/collab-1/g-1".into()), (0, None), data, old);
    assert_eq!(l[1].fix, r"rm -rf '/my data/check-target' '/d/it'\''s/target'");
}

#[test]
fn doctor_sums_the_scratch_or_says_why_members_have_none() {
    use crate::cli::scratch::{Report, Row};
    use crate::platform::scratch::Entry;

    let row = |task, size, deletable| Row { entry: Entry { member: "ann".into(), task, path: "/x".into() }, state: String::new(), size, deletable };
    let report = |rows| Ok(Report { root: "/x".into(), rows, tasks_unavailable: false });
    let s = scratch(report(vec![row(None, Some(2_000), false), row(Some(1), Some(3_000_000), true)]), None);
    assert_eq!((s.what.as_str(), s.fix.as_str()), ("scratch: 3.0 MB, 3.0 MB can be deleted", "collab scratch --clean"));
    let s = scratch(report(vec![row(Some(1), None, false)]), None);
    assert_eq!((s.what.as_str(), s.fix.as_str()), ("scratch: over 0 B, 0 B can be deleted", ""));
    let s = scratch(Err("/tmp/collab-1000 belongs to another user".into()), None);
    assert!(matches!(s.mark, Mark::Warn) && s.what == "scratch: none for members (/tmp/collab-1000 belongs to another user)", "{}", s.what);
    let s = scratch(report(vec![]), Some(crate::platform::scratch::FreeSpace { bytes: 0, quota_limited: true }));
    assert_eq!(shown(&s), "! scratch: 0 B, 0 B can be deleted; 0 B free under your quota → collab scratch");
}

#[test]
fn doctor_reports_repository_trust_without_showing_paths_or_commands() {
    use std::fs;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("private-repo");
    fs::create_dir(&root).unwrap();
    let mut paths = Paths::new(crate::platform::paths::canonical(&root).unwrap(), tmp.path().join("sock"));
    paths.data = tmp.path().join("data");
    assert_eq!(shown(&repository_trust(&paths)), "✓ Repository trust: no launch files");
    assert_eq!(submodule_skills(&root), None);
    fs::write(root.join(".gitmodules"), "").unwrap();
    let submodules = submodule_skills(&root).unwrap();
    assert_eq!(
        shown(&submodules),
        "! Repository trust: skills inside Git submodules are not checked → review their .claude/skills before you trust the repository"
    );
    fs::remove_file(root.join(".gitmodules")).unwrap();

    let tree = paths.data.join("worktrees/member");
    fs::create_dir_all(tree.join(".agents")).unwrap();
    let launcher = tree.join(".agents/hooks.json");
    fs::write(&launcher, r#"{"hooks":{"SessionStart":[{"command":"private-command"}]}}"#).unwrap();
    let not_trusted = "! Repository trust: not trusted → review at startup";
    assert_eq!(shown(&repository_trust(&paths)), not_trusted);
    fs::write(paths.data.join("worktrees/stray"), "").unwrap();
    assert_eq!(shown(&repository_trust(&paths)), not_trusted);
    let seen = antigravity::trust_sources(&tree, &[]).unwrap();
    trust::Records::approve(&paths, seen.into_iter().map(|snapshot| snapshot.key)).unwrap();
    assert_eq!(shown(&repository_trust(&paths)), "✓ Repository trust: trusted");
    fs::write(&launcher, "{}").unwrap();
    assert_eq!(shown(&repository_trust(&paths)), not_trusted);

    let unreadable = "! Repository trust: unreadable → check the trust record and launch files";
    fs::remove_file(&launcher).unwrap();
    fs::create_dir(&launcher).unwrap();
    assert_eq!(shown(&repository_trust(&paths)), unreadable);
    fs::remove_dir(&launcher).unwrap();
    fs::write(paths.data.join(trust::FILE), "invalid").unwrap();
    assert_eq!(shown(&repository_trust(&paths)), unreadable);
}

#[test]
fn doctor_checks_mcp_definitions_without_calling_tools_or_printing_secrets() {
    use crate::mcp::fake::{echo, recorded, serve};

    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("mcp");
    let token = "fake-secret-token-7Qx";
    let (address, requests) = serve(recorded("call_json"));
    mcp_config::save(&dir, "current", &address, Some(token), &[echo()]).unwrap();
    let mut old = echo();
    old.description.push_str(" (old)");
    mcp_config::save(&dir, "outdated", &address, Some(token), &[old]).unwrap();
    mcp_config::save(&dir, "added", &address, None, &[]).unwrap();
    std::fs::write(dir.join("broken.json"), token).unwrap();
    let (redirect, redirected_requests) =
        serve(move |_| Some(format!("HTTP/1.1 307 X\r\nLocation: https://example.invalid/private/{token}\r\nContent-Length: 0\r\n\r\n").into_bytes()));
    mcp_config::save(&dir, "redirect", &redirect, Some(token), &[echo()]).unwrap();

    let lines = mcp_checks(Ok(&dir), &AtomicBool::new(false), Duration::from_secs(5));
    assert!(summary(&lines).is_ok());
    assert_eq!(
        lines.iter().map(shown).collect::<Vec<_>>(),
        [
            "! MCP added: tools changed; reapproval required",
            "! MCP broken: cannot read settings",
            "✓ MCP current: tools unchanged",
            "! MCP outdated: tools changed; reapproval required",
            "! MCP redirect: could not check tools",
        ]
    );
    let seen = requests.lock().unwrap();
    let methods: Vec<_> = seen.iter().map(|request| request.json()["method"].clone()).collect();
    assert_eq!(methods, ["initialize", "notifications/initialized", "tools/list"].repeat(3));
    let auth = format!("Bearer {token}");
    assert!(seen[..3].iter().all(|request| request.header("Authorization").is_none()));
    assert!(seen[3..].iter().all(|request| request.header("Authorization") == Some(auth.as_str())));
    assert_eq!(redirected_requests.lock().unwrap().len(), 1);
}

/// A tool whose definition the server changed loses its Always Allow
/// approval, and doctor names it; a tool the server offers as approved
/// keeps its approval.
#[test]
fn doctor_removes_the_always_allow_approval_of_a_changed_tool() {
    use crate::mcp::COLLAB;
    use crate::mcp::fake::{echo, recorded, serve};
    use crate::mcp_tools::{full_name, pin};

    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("mcp");
    let (address, _) = serve(recorded("call_json"));
    let mut old = echo();
    old.description.push_str(" (old)");
    let gone = crate::mcp::Tool { name: "gone".into(), description: "Gone.".into(), input_schema: serde_json::json!({"type": "object"}) };
    mcp_config::save(&dir, "changed", &address, None, std::slice::from_ref(&old)).unwrap();
    mcp_config::save(&dir, "kept", &address, None, &[echo(), gone]).unwrap();
    for (server, tool) in [("changed", &old), ("kept", &echo())] {
        let full = full_name(COLLAB, server, &tool.name);
        pin(&dir, "ann", COLLAB, &full, &tool.description, &tool.input_schema, &serde_json::json!({})).unwrap().save_approval(&dir).unwrap();
    }

    let lines = mcp_checks(Ok(&dir), &AtomicBool::new(false), Duration::from_secs(5));
    assert_eq!(
        lines.iter().map(shown).collect::<Vec<_>>(),
        [
            "! MCP changed: tools changed; reapproval required",
            "! MCP changed: removed the Always Allow approval for tool fixture_echo",
            "! MCP kept: tools changed; reapproval required",
        ]
    );
    let read = |server| mcp_config::read(&dir, server).unwrap().unwrap();
    assert!(read("changed").always_allowed_fingerprint(&old.name).is_none());
    assert!(read("kept").always_allows(&echo().name, &mcp_config::fingerprint(&echo())));
}

/// A local server's saved program is looked at, not started, and not
/// looked for in PATH again.
#[test]
#[cfg(unix)]
fn doctor_checks_a_local_servers_saved_program_without_starting_it() {
    use crate::mcp::fake::{ANSWER, local, peek, script};

    let f = local("", ANSWER);
    let gone = f.seen.path().join("gone");
    let args = script(f.seen.path(), "", ANSWER);
    std::fs::copy("/bin/sh", &gone).unwrap();
    mcp_config::save_stdio(&f.dir, "removed", gone.to_str().unwrap(), &args, &[], &[peek()]).unwrap();
    std::fs::remove_file(&gone).unwrap();
    // fits mcp__long__<tool> (57) for OpenAI members, not
    // mcp__collab__long__<tool> (65)
    let long = mcp::Tool { name: "p".repeat(46), ..peek() };
    mcp_config::save_stdio(&f.dir, "long", "/bin/sh", &args, &[], &[peek(), long]).unwrap();

    let lines = mcp_checks(Ok(&f.dir), &AtomicBool::new(false), Duration::from_secs(5));
    let too_long =
        format!("! MCP long: tool {} is not offered to Claude Code or Antigravity members → its full name is longer than 64 characters", "p".repeat(46));
    assert_eq!(
        lines.iter().map(shown).collect::<Vec<_>>(),
        [
            "✓ MCP local: program present",
            "✓ MCP long: program present",
            too_long.as_str(),
            "! MCP removed: program gone or cannot run; remove the server and add it again",
        ]
    );
    assert!(f.pids().is_empty());
}

#[cfg(unix)]
fn fake_cli(dir: &Path, name: &str, body: &str) -> PathBuf {
    let exe = dir.join(name);
    // written by a shell of its own: had this process the file open, a
    // child another test forks meanwhile would hold it too, and running
    // it would fail with "text file busy"
    let script = format!("#!/bin/sh\n{body}\n");
    let new = exe.with_extension("new");
    let ok = Command::new("/bin/sh").args(["-c", "printf '%s' \"$1\" > \"$2\" && chmod 700 \"$2\"", "sh", &script]).arg(&new).status().unwrap();
    assert!(ok.success());
    // renamed: a run never sees it half written
    std::fs::rename(&new, &exe).unwrap();
    exe
}

#[cfg(unix)]
fn fake_claude(dir: &Path, body: &str) -> PathBuf {
    fake_cli(dir, "claude", &format!("[ \"$*\" = 'auth status' ] || exit 2\n{body}"))
}

#[test]
#[cfg(unix)]
fn doctor_uses_only_the_antigravity_login_exit_code() {
    let missing = tempfile::tempdir().unwrap();
    std::fs::write(missing.path().join("agy"), "not executable").unwrap();
    assert!(agy_on_path(missing.path().as_os_str()).is_none());
    let (without_agy, start) = agy_checks(None, Duration::ZERO);
    assert_eq!(
        (&without_agy[..], start),
        (&[line(Mark::Warn, "agy: not found on PATH", antigravity::INSTALL_URL)][..], Start::Cannot(antigravity::INSTALL_URL))
    );
    assert!(
        summary(&provider_checks(claude(None, None, false), [chatgpt(Ok(true)), openai_key(Ok(false))], (without_agy, false), (Vec::new(), false))).is_ok()
    );
    let without_others = |agy| provider_checks(claude(None, None, false), [chatgpt(Ok(false)), openai_key(Ok(false))], agy, (Vec::new(), false));

    let dir = tempfile::tempdir().unwrap();
    let path = std::env::join_paths([missing.path(), dir.path()]).unwrap();
    let limit = Duration::from_secs(2);
    for (status, login) in [(0, "Antigravity: signed in"), (1, "Antigravity: not signed in")] {
        let exe = fake_cli(
            dir.path(),
            "agy",
            &format!(
                "case \"$*\" in\n--version) printf '1.2.3\\n' ;;\n'login --status') printf 'PRIVATE_ACCOUNT\\n'; printf 'PRIVATE_ACCOUNT_ERR\\n' >&2; exit {status} ;;\n*) exit 2 ;;\nesac"
            ),
        );
        assert_eq!(agy_on_path(&path).as_deref(), Some(exe.as_path()));
        let (checks, start) = agy_checks(Some(&exe), limit);
        assert_eq!(checks[0], line(Mark::Ok, format!("agy: 1.2.3 at {}", exe.display()), ""));
        assert_eq!(checks[1], if status == 0 { line(Mark::Ok, login, "") } else { line(Mark::Warn, login, "agy login") });
        assert_eq!(start, if status == 0 { Start::Ready } else { Start::Cannot("agy login") });
        assert!(!format!("{checks:?}").contains("PRIVATE_ACCOUNT"));
        let unix = without_others((checks, start == Start::Ready));
        assert_eq!(unix[0].mark, if status == 0 { Mark::Warn } else { Mark::Bad });
        assert_eq!(summary(&unix).is_ok(), status == 0);
    }
    let exe = fake_cli(dir.path(), "agy", "[ \"$*\" = '--version' ] && { printf '1.2.3\\n'; exit; }; exec /bin/sleep 30");
    let (checks, start) = agy_checks(Some(&exe), Duration::from_millis(250));
    assert_eq!(checks[1], line(Mark::Warn, "Antigravity: could not check sign-in", "agy login --status"));
    assert_eq!(start, Start::Unknown("agy login --status"));
}

#[test]
#[cfg(unix)]
fn local_claude_probe_distinguishes_missing_signed_out_and_ready() {
    let dir = tempfile::tempdir().unwrap();
    let stop = AtomicBool::new(false);
    let check = |exe: &Path, key| probe(exe, key, Duration::from_secs(2), &stop);
    assert_eq!(check(&dir.path().join("claude"), true), ClaudeStatus::Missing);
    let exe = fake_claude(dir.path(), "printf '%s' '{\"loggedIn\":false}'; exit 1");
    assert_eq!(check(&exe, false), ClaudeStatus::SignInRequired);
    assert_eq!(check(&exe, true), ClaudeStatus::Ready);
    let exe = fake_claude(dir.path(), "printf '%s' '{\"loggedIn\":true}'");
    assert_eq!(check(&exe, false), ClaudeStatus::Ready);
    let exe = fake_claude(dir.path(), "printf '%s' '{}'");
    assert_eq!(check(&exe, false), ClaudeStatus::Unknown);
}

#[test]
#[cfg(unix)]
fn local_claude_probe_reaps_on_timeout_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    // the shell writes its pid itself: an `mv` that is killed as it ends
    // is in the group until the system reaps it, after the probe's return
    let exe = fake_claude(dir.path(), "printf '%s\\n' \"$$\" > \"${0%/*}/pid\"; exec /bin/sleep 30");
    let pid = || std::fs::read_to_string(&pid_file).ok()?.strip_suffix('\n')?.parse::<u32>().ok();
    let stop = AtomicBool::new(true);
    assert_eq!(probe(&exe, false, Duration::from_secs(2), &stop), ClaudeStatus::Unknown);
    assert!(!pid_file.exists());
    stop.store(false, Ordering::Relaxed);
    let start = Instant::now();
    assert_eq!(probe(&exe, false, Duration::from_millis(500), &stop), ClaudeStatus::Unknown);
    assert!(start.elapsed() < Duration::from_secs(2));
    // under load the timeout may kill the script before it writes its
    // pid: then no process of it was left to reap
    if let Some(pid) = pid() {
        assert!(!crate::platform::proc::group_left(pid));
    }
    let _ = std::fs::remove_file(&pid_file);
    std::thread::scope(|scope| {
        // only the stop ends it; a loaded machine may start the script late
        let run = scope.spawn(|| probe(&exe, false, Duration::from_secs(30), &stop));
        let start = Instant::now();
        while pid().is_none() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        let start = Instant::now();
        stop.store(true, Ordering::Relaxed);
        assert_eq!(run.join().unwrap(), ClaudeStatus::Unknown);
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(!crate::platform::proc::group_left(pid().unwrap()));
    });
}

#[test]
fn the_summary_names_the_blocker_and_counts_only_warnings() {
    let ok = |s: &str| Some((true, s.to_owned()));
    let signed = || ok(r#"{"loggedIn": true, "authMethod": "claude.ai"}"#);
    let openai = || [chatgpt(Ok(false)), openai_key(Ok(false))];
    let agy = || (vec![line(Mark::Warn, "agy: not found on PATH", "")], false);
    let dir = Path::new("/repo");
    // the lines a run gives: providers, then git and gh
    let run = |claude: Vec<Line>, committed: bool, gh_signed: Option<bool>| {
        let mut lines = provider_checks(claude, openai(), agy(), (Vec::new(), false));
        lines.extend(git(ok("git version 2.53.0"), committed, dir));
        lines.extend(gh(gh_signed.map(|_| (true, "gh version 2.80.0".to_owned())), gh_signed == Some(true)));
        summary(&lines)
    };
    let blocked = Err("no provider is ready, so no member can start. Fix one provider above.".to_owned());
    // no provider: the blocker, with or without a commit and gh
    assert_eq!(run(claude(None, None, false), false, None), blocked);
    assert_eq!(run(claude(ok("2.1.0"), Some((false, r#"{"loggedIn": false}"#.into())), false), true, Some(true)), blocked);
    // a provider: no commit and no gh only count, as do ChatGPT, the key and agy
    assert_eq!(run(claude(ok("2.1.0"), signed(), false), false, None), Ok("No startup blocker found. 5 warnings above.".into()));
    assert_eq!(run(claude(ok("2.1.0"), signed(), false), true, Some(false)), Ok("No startup blocker found. 4 warnings above.".into()));
    assert_eq!(summary(&[line(Mark::Ok, "git", ""), line(Mark::Warn, "gh: not found", "")]), Ok("No startup blocker found. 1 warning above.".into()));
    assert_eq!(summary(&[line(Mark::Ok, "git", "")]), Ok("No startup blocker found.".into()));
}

#[test]
fn a_readable_others_endpoint_is_a_ready_provider_and_shows_no_secret() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("others");
    let none = || {
        let (lines, saved) = others_checks(Ok(home.path()));
        provider_checks(claude(None, None, false), [chatgpt(Ok(false)), openai_key(Ok(false))], (Vec::new(), false), (lines, !saved.is_empty()))
    };
    // nothing saved: no line, and today's blocker
    assert!(others_checks(Ok(home.path())).0.is_empty());
    assert_eq!(summary(&none()), Err("no provider is ready, so no member can start. Fix one provider above.".into()));
    // a file collab cannot read starts no member
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("broken.json"), r#"{"v":1,"url":"https://fake-host.example/v1","key":"fake-key-broken","models":[{"id":"m"#).unwrap();
    let (lines, saved) = others_checks(Ok(home.path()));
    assert!(saved.is_empty());
    assert_eq!(lines, [line(Mark::Warn, "Others broken: the endpoint's file is not valid (line 1, column 86).", "/login others")]);
    assert!(summary(&none()).is_err());
    // a readable one starts a member: Claude Code's ✗ becomes a warning
    let file = r#"{"v":1,"url":"https://fake-host.example/v1","key":"fake-key-local","models":[{"id":"m1","name":"M1"},{"id":"m2","name":"M2"}]}"#;
    std::fs::write(dir.join("local.json"), file).unwrap();
    let (lines, saved) = others_checks(Ok(home.path()));
    assert_eq!(saved, ["local"]);
    assert_eq!(lines[1], line(Mark::Ok, "Others local: saved, 2 models (not checked)", ""));
    let all = none();
    assert!(all.iter().all(|l| l.mark != Mark::Bad), "{all:?}");
    assert!(summary(&all).is_ok());
    let shown: String = all.iter().map(shown).collect();
    for secret in ["fake-key", "fake-host", "m1", "M1"] {
        assert!(!shown.contains(secret), "{secret} in {shown}");
    }
    // no home: no line, no provider
    assert_eq!(others_checks(Err(&io::Error::other("no HOME"))), (Vec::new(), Vec::new()));
}

/// A group saved at a new temporary root, with these members and picks.
fn group(members: Option<&[&str]>, picks: &[(&str, &str)]) -> (tempfile::TempDir, Paths) {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::new(root.path().to_owned(), root.path().join("sock"));
    std::fs::create_dir_all(&paths.data).unwrap();
    if let Some(m) = members {
        paths.keep_members(&m.iter().map(|n| n.to_string()).collect::<Vec<_>>()).unwrap();
    }
    paths.keep_picks(picks.iter().map(|&(n, m)| (n, Some(m), None))).unwrap();
    (root, paths)
}

fn starts(claude: Start, openai: Start, agy: Start, others: &[&str]) -> Starts {
    Starts { claude, openai, agy, others: others.iter().map(|s| s.to_string()).collect() }
}

#[test]
fn a_group_of_signed_out_claude_members_cannot_start_though_openai_is_ready() {
    let (_root, paths) = group(Some(&["ann", "ben"]), &[]);
    let signed_out = || claude(Some((true, "2.1.0".into())), Some((false, r#"{"loggedIn": false}"#.into())), false);
    let providers = || provider_checks(signed_out(), [chatgpt(Ok(true)), openai_key(Ok(false))], (Vec::new(), false), (Vec::new(), false));
    // the providers alone: the unused OpenAI sign-in hid the blocker
    assert_eq!(summary(&providers()), Ok("No startup blocker found. 2 warnings above.".into()));
    let s = starts(claude_start(signed(Some(r#"{"loggedIn": false}"#), false)), Start::Ready, Start::Cannot("agy login"), &[]);
    let lines = with_members(providers(), members(&paths, &s));
    let shown: Vec<String> = lines.iter().map(shown).collect();
    assert_eq!(
        shown,
        [
            "✓ claude 2.1.0",
            "! claude: not signed in → claude auth login",
            "✓ ChatGPT: signed in",
            "! OpenAI API key: not configured → collab login openai --api-key or set OPENAI_API_KEY",
            "✗ @ann (Claude Code): cannot start → claude auth login",
            "✗ @ben (Claude Code): cannot start → claude auth login",
        ]
    );
    assert_eq!(summary(&lines), Err("No member can start. Fix a line marked ✗ above.".into()));
}

#[test]
fn each_member_runs_on_the_provider_its_pick_names() {
    let (_root, paths) = group(
        Some(&["ann", "ben", "cem", "dan", "eve", "fay", "gus"]),
        &[
            ("ben", "openai/gpt-5.5"),
            ("cem", "google/gemini-3-pro"),
            ("dan", "others/local/m"),
            ("eve", "others/gone/m"),
            ("fay", "codex/gpt-5"),
            ("gus", "others/local/unlisted"),
        ],
    );
    let names = |s: &Starts| members(&paths, s).iter().map(shown).collect::<Vec<_>>();
    // every provider ready; a model the endpoint does not list goes on
    let ready = starts(Start::Ready, Start::Ready, Start::Ready, &["local"]);
    assert_eq!(
        names(&ready),
        [
            "✓ @ann (Claude Code): ready",
            "✓ @ben (OpenAI): ready",
            "✓ @cem (Antigravity): ready",
            "✓ @dan (Others, local): ready",
            "✗ @eve (Others, gone): cannot start → /login others",
            "! @fay (Codex wrapper): cannot tell → restart collab",
            "✓ @gus (Others, local): ready",
        ]
    );
    // each provider's other states, with the provider line's fix
    let cannot = starts(Start::Cannot(INSTALL_CLAUDE), Start::Cannot(LOGIN_OPENAI), Start::Cannot(antigravity::INSTALL_URL), &[]);
    let n = names(&cannot);
    assert_eq!(n[0], format!("✗ @ann (Claude Code): cannot start → {INSTALL_CLAUDE}"));
    assert_eq!(n[1], "✗ @ben (OpenAI): cannot start → collab login openai");
    assert_eq!(n[2], format!("✗ @cem (Antigravity): cannot start → {}", antigravity::INSTALL_URL));
    assert_eq!(n[3], "✗ @dan (Others, local): cannot start → /login others");
    assert_eq!(n[5], "! @fay (Codex wrapper): cannot tell → collab login openai");
    let unknown = starts(Start::Unknown("claude auth status"), Start::Unknown(LOGIN_OPENAI), Start::Unknown("agy login --status"), &["local"]);
    let n = names(&unknown);
    assert_eq!(
        &n[..3],
        [
            "! @ann (Claude Code): cannot tell → claude auth status",
            "! @ben (OpenAI): cannot tell → collab login openai",
            "! @cem (Antigravity): cannot tell → agy login --status"
        ]
    );
    assert!(n.iter().all(|l| !l.contains("doctor")), "{n:?}");
}

#[test]
fn each_provider_state_maps_to_a_start() {
    assert_eq!(claude_start(ClaudeStatus::Missing), Start::Cannot(INSTALL_CLAUDE));
    assert_eq!(claude_start(signed(Some(r#"{"loggedIn": false}"#), false)), Start::Cannot("claude auth login"));
    assert_eq!(claude_start(signed(Some(r#"{"loggedIn": false}"#), true)), Start::Ready);
    assert_eq!(claude_start(signed(Some(r#"{"loggedIn": true}"#), false)), Start::Ready);
    assert_eq!(claude_start(signed(None, false)), Start::Unknown("claude auth status"));
    use provider::Access;
    assert_eq!(openai_start(false, || Access::Plan), Start::Ready);
    assert_eq!(openai_start(false, || Access::Api(None)), Start::Ready);
    assert_eq!(openai_start(false, || Access::Missing), Start::Cannot(LOGIN_OPENAI));
    assert_eq!(openai_start(false, || Access::Unavailable), Start::Unknown(LOGIN_OPENAI));
    assert_eq!(openai_start(true, || unreachable!("a fake service's token needs no sign-in")), Start::Ready);
}

#[test]
fn the_last_line_follows_from_the_members() {
    let ready = starts(Start::Ready, Start::Cannot(LOGIN_OPENAI), Start::Unknown("agy login --status"), &[]);
    // no members file: the members a start runs, on Claude Code
    let (_root, paths) = group(None, &[("bob", "openai/gpt-5.5"), ("carol", "google/gemini-3-pro")]);
    let lines = with_members(vec![line(Mark::Warn, "gh: not found", "")], members(&paths, &ready));
    assert_eq!(lines.iter().filter_map(|l| l.who.as_deref()).collect::<Vec<_>>(), ["alice", "bob", "carol"]);
    assert_eq!(summary(&lines), Ok("1 of 3 members cannot start: @bob. 2 warnings above.".into()));
    // no state read: warnings, and no blocker
    let unknown = starts(Start::Unknown("claude auth status"), Start::Unknown(LOGIN_OPENAI), Start::Unknown("agy login --status"), &[]);
    let lines = with_members(Vec::new(), members(&paths, &unknown));
    assert_eq!(summary(&lines), Ok("No startup blocker found. 3 warnings above.".into()));
    // a lone member left on the codex wrapper: OpenAI ready or not, no
    // start is sure, and none is ruled out
    let (_root, fay) = group(Some(&["fay"]), &[("fay", "codex/gpt-5")]);
    for openai in [Start::Ready, Start::Cannot(LOGIN_OPENAI)] {
        let s = starts(Start::Ready, openai, Start::Ready, &[]);
        assert_eq!(summary(&with_members(Vec::new(), members(&fay, &s))), Ok("No startup blocker found. 1 warning above.".into()));
    }
    // no group: no member line, and the providers decide
    let (_root, none) = group(None, &[]);
    std::fs::remove_dir_all(&none.data).unwrap();
    assert!(members(&none, &ready).is_empty());
}

#[test]
fn each_check_says_what_it_found_and_the_fix() {
    let ok = |s: &str| Some((true, s.to_owned()));
    // Claude Code: there and signed in; not signed in; not there
    let signed = r#"{"loggedIn": true, "authMethod": "claude.ai"}"#;
    let lines: Vec<String> = claude(ok("2.1.0 (Claude Code)\n"), ok(signed), false).iter().map(shown).collect();
    assert_eq!(lines, ["✓ claude 2.1.0 (Claude Code)", "✓ claude: signed in (claude.ai)"]);
    let out = claude(ok("2.1.0"), Some((false, r#"{"loggedIn": false}"#.into())), false);
    assert_eq!(shown(&out[1]), "✗ claude: not signed in → claude auth login");
    // signed out on an API key still runs
    assert_eq!(claude(ok("2.1.0"), Some((false, r#"{"loggedIn": false}"#.into())), true)[1].mark, Mark::Warn);
    assert_eq!(claude(ok("2.1.0"), Some((false, "error".into())), false)[1].mark, Mark::Warn);
    let none = claude(None, None, false);
    assert!(none.len() == 1 && none[0].mark == Mark::Bad && none[0].fix.contains("npm install"));
    // ChatGPT: signed in; not signed in; not readable
    assert_eq!(shown(&chatgpt(Ok(true))), "✓ ChatGPT: signed in");
    assert_eq!(shown(&chatgpt(Ok(false))), "! ChatGPT: not signed in → collab login openai");
    assert_eq!(chatgpt(Err("denied".into())).mark, Mark::Warn);
    // git: a repository, or not; gh: signed in or not, or not there
    assert_eq!(git(ok("git version 2.53.0"), true, Path::new("/r"))[1].mark, Mark::Ok);
    let bare = git(ok("git version 2.53.0"), false, Path::new("/r"));
    assert!(bare[1].mark == Mark::Warn && bare[1].fix.starts_with("git init"));
    assert_eq!(gh(ok("gh version 2.106.0 (2026-11-25)\nhttps://…"), false)[1].fix, "gh auth login");
    assert_eq!(gh(None, false)[0].mark, Mark::Warn);
    // the release: newest, older, or offline; never one that stops collab
    let now = update::current();
    assert_eq!(version(Ok(Some(now)), true).mark, Mark::Ok);
    let newer = version(Ok(Some((now.0, now.1, now.2 + 1))), true);
    assert!(newer.mark == Mark::Warn && newer.fix == "collab update");
    assert!(version(Ok(None), false).what.contains("does not update itself"));
    assert_eq!(version(Err("offline".into()), true).mark, Mark::Warn);
}

#[test]
fn a_large_session_env_collab_cannot_shorten_is_said() {
    let config = tempfile::tempdir().unwrap();
    let session = |id: &str, text: &str| {
        let d = config.path().join("session-env").join(id);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("sessionstart-hook-0.sh"), text).unwrap();
    };
    let configs = [config.path().to_owned()];
    assert_eq!(session_env(&[]).what, "Claude Code session env: no large files");
    session("small", "export A='1'\n");
    assert_eq!(session_env(&configs).mark, Mark::Ok);
    session("plain", &"export A='1'\n".repeat(6000));
    let l = session_env(&configs);
    if cfg!(windows) {
        // there collab shortens nothing
        assert_eq!(l.mark, Mark::Warn);
    } else {
        assert_eq!((l.mark, l.what.as_str()), (Mark::Ok, "Claude Code session env: 1 over 64 KiB; collab shortens a member's at its next start"));
    }
    // one plain value of 80 KiB: nothing to shorten, it stays large
    // (80 KiB is over plain's 76 KiB, which Windows does not shorten)
    session("one", &format!("export A='{}'\n", "x".repeat(80 << 10)));
    let l = session_env(&configs);
    assert!(l.mark == Mark::Warn && l.what.contains("one (80 KiB) stays large") && l.fix.contains("/clear"), "{l:?}");
    session("stuck", &"export PATH=\"$PATH:/x\"\n".repeat(4000));
    let l = session_env(&configs);
    assert!(l.mark == Mark::Warn && l.what.contains("stuck (89 KiB) stays large"), "{l:?}");
    // a member's own config directory is looked at too
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into(), dir.path().join("sock"));
    std::fs::create_dir_all(paths.data.join("env")).unwrap();
    std::fs::write(paths.data.join("env").join("ann"), format!("CLAUDE_CONFIG_DIR={}\n", config.path().display())).unwrap();
    assert!(claude::session_env::configs(&paths).contains(&config.path().to_owned()));
}

#[test]
#[cfg(unix)]
fn data_open_to_others_is_said() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("d");
    assert!(data(&d).what.ends_with("(made on the first run)"));
    std::fs::create_dir(&d).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(data(&d).mark, Mark::Warn);
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(data(&d).mark, Mark::Ok);
}

#[test]
fn the_database_says_its_size_and_each_tables_rows() {
    // collab does not run: doctor counts on the database itself
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into(), dir.path().join("sock"));
    {
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        db.execute("INSERT INTO messages (id, author, kind, body) VALUES (1, 'robin', 'say', 'hi')", ()).unwrap();
    }
    let r = rows(table_rows(&paths, false));
    assert_eq!(r.mark, Mark::Ok);
    assert!(r.what.starts_with("rows: ") && r.what.contains("messages 1") && r.what.contains("tasks 0"), "{}", r.what);
    // a backup of the rename is named apart; no word says a size frees
    std::fs::create_dir(paths.data.join("openai-rename-backup-1")).unwrap();
    std::fs::write(paths.data.join("openai-rename-backup-1/f"), [0; 2048]).unwrap();
    let s = size(&paths.data).what;
    assert!(s.starts_with("database: ") && s.contains(" on disk: tables ") && s.contains(", WAL ") && s.contains(", snapshots "), "{s}");
    assert!(s.ends_with("; backup openai-rename-backup-1: 2 KB") && !s.contains("free"), "{s}");
    // a collab from before the command, and one that fails
    assert_eq!(rows(Err("no command \"tables\"".into())).what, "rows: the collab that runs here is older and does not count them");
    assert_eq!(rows(Err("locked".into())).mark, Mark::Warn);
    assert_eq!((sized(512), sized(64 << 10), sized(11 << 20)), ("512 B".into(), "64 KB".into(), "11.0 MB".into()));
}

#[cfg(unix)]
#[test]
fn a_part_it_cannot_read_is_a_warning_not_zero_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("db/volumes")).unwrap();
    let backup = dir.path().join("openai-rename-backup-1");
    std::fs::create_dir(&backup).unwrap();
    std::fs::write(backup.join("f"), [0; 2048]).unwrap();
    std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = std::fs::read_dir(&backup).is_err(); // root reads it anyway
    let s = size(dir.path());
    std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o700)).unwrap();
    if unreadable {
        assert_eq!(s.mark, Mark::Warn, "{}", s.what);
        assert!(s.what.starts_with("database: size not measured: ") && s.what.contains("openai-rename-backup-1"), "{}", s.what);
    }
    // a WAL or snapshots directory that is not there has no bytes
    let s = size(dir.path());
    assert_eq!(s.mark, Mark::Ok, "{}", s.what);
    assert!(s.what.contains("WAL 0 B, snapshots 0 B"), "{}", s.what);
}
