use super::*;
use crate::tui::setup_terminal::start_frame;
use crate::tui::trust_terminal::terminal_lines;
use ratatui::{layout::Rect, text::Line};
use std::fs;

/// A long review, for the screen corpus: both platforms, every kind, a
/// member's worktree and an outside file. `open` shows the full list.
pub(in crate::app) fn record_trust(session: &mut tern_sdk::Session<Msg>, open: bool, unreadable: bool) -> ratatui::buffer::Buffer {
    let row = |provider, what, detail: &str, place: &str| Row { provider, what, detail: detail.to_owned(), places: vec![place.to_owned()] };
    let here = "This repository";
    let review = if unreadable {
        let error = io::Error::other("/work/paper-kite/.mcp.json: a launcher or trust record is not a regular file");
        Review { issue: Some(cannot_inspect(CLAUDE, &error)), ..Review::default() }
    } else {
        Review {
            outside: BTreeSet::from([format!("{OUTSIDE}: /work/customers/northwind/.mcp.json")]),
            rows: vec![
                row(CLAUDE, What::Hook, "PreToolUse hook: ./tools/hooks/check-command.sh --config tools/hooks/allowed-commands.json", here),
                row(CLAUDE, What::Hook, "Stop hook: npm run lint -- --max-warnings 0", here),
                row(CLAUDE, What::Mcp, "MCP inventory-db: node ./tools/mcp/inventory-server.mjs --read-only", here),
                row(CLAUDE, What::Mcp, "MCP tickets: npx -y tickets-mcp-server", OUTSIDE),
                row(CLAUDE, What::Setting, "Sets environment variables.", here),
                row(CLAUDE, What::File, ".claude/skills/release/SKILL.md", "@cedar's worktree"),
                row(ANTIGRAVITY, What::Hook, "PreInvocation hook: ./tools/hooks/check-command.sh", here),
                row(ANTIGRAVITY, What::File, ".agents/rules.md", here),
            ],
            open,
            ..Review::default()
        }
    };
    let paths = Paths::new(PathBuf::from("/work/customers/northwind/warehouse-inventory-service"), PathBuf::from("/work/sock"));
    let buf = crate::tui::setup_terminal::capture_start(|f| {
        f.render_widget(start_frame(terminal_lines(&review, f.area(), &mut 0).0), f.area());
    });
    assert!(!show(&paths, review, StartScreen::tern(session, "collab").with_project(&paths.root)).unwrap());
    buf
}

#[test]
fn a_review_that_could_not_be_read_says_so_in_red_above_the_rest() {
    let review = Review { issue: Some("Cannot inspect files. Check the files and restart.".into()), ..Review::default() };
    let (lines, full) = terminal_lines(&review, Rect::new(0, 0, 100, 30), &mut 0);
    let at = |text: &str| lines.iter().position(|line| line.to_string() == text).unwrap_or_else(|| panic!("{text}: {lines:#?}"));
    let title = at(NOT_REVIEWED);
    assert!(full);
    assert_eq!(lines[title].style.fg, Some(ratatui::style::Color::Red));
    assert_eq!(at("Cannot inspect files. Check the files and restart."), title + 1);
    assert!(at(WHY) > title);
    assert!(at("Collab saves no new trust. Members use project settings only if their own trust check passes.") > title);
    assert_eq!(review.skip_label(), "Start without saving trust");
}

fn paths() -> (tempfile::TempDir, Paths) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("repo");
    fs::create_dir(&dir).unwrap();
    let root = crate::platform::paths::canonical(&dir).unwrap();
    let paths = Paths { data: tmp.path().join("data"), ..Paths::new(root, tmp.path().join("sock")) };
    (tmp, paths)
}

fn put(dir: &Path, name: &str, contents: &str) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

#[test]
fn stray_worktree_file_does_not_change_the_trust_review() {
    let (_tmp, paths) = paths();
    put(&paths.data, "worktrees/cedar/.mcp.json", "{}");
    let before = Review::needed(&paths).unwrap();
    put(&paths.data, "worktrees/stray", "");
    let after = Review::needed(&paths).unwrap();
    assert!(after.can_trust());
    assert_eq!(before.keys, after.keys);
    assert_eq!(format!("{:?}", before.rows), format!("{:?}", after.rows));
}

#[test]
fn unreadable_launch_file_names_its_path_with_a_bounded_reason() {
    let (_tmp, paths) = paths();
    let launcher = paths.root.join(".mcp.json");
    fs::create_dir(&launcher).unwrap();
    let issue = Review::needed(&paths).unwrap().issue.unwrap();
    assert!(issue.contains(&*launcher.to_string_lossy()), "{issue}");
    let issue = cannot_inspect(CLAUDE, &io::Error::other("é".repeat(200)));
    let reason = issue.split_once(": ").unwrap().1.split_once(". Check").unwrap().0;
    assert!(reason.len() <= 120 && reason.ends_with('…'), "{issue}");
}

#[test]
fn a_clean_repository_has_no_screen_and_skipping_does_not_store_trust() {
    let (_tmp, paths) = paths();
    assert!(Review::needed(&paths).is_none());
    put(&paths.root, ".mcp.json", r#"{"mcpServers":{"review":{"command":"review-fixture"}}}"#);
    let mut review = Review::needed(&paths).unwrap();
    assert_eq!(review.choose(&paths, Action::Skip), Some(true));
    assert!(!paths.data.join(crate::trust::FILE).exists());
    assert!(Review::needed(&paths).is_some());
}

#[test]
fn claude_checkout_instructions_have_their_own_trust_key_and_row() {
    let (_tmp, paths) = paths();
    assert!(std::process::Command::new("git").arg("-C").arg(&paths.root).args(["init", "-q"]).status().unwrap().success());
    put(&paths.root, ".mcp.json", r#"{"mcpServers":{"existing":{"command":"fixture"}}}"#);
    assert_eq!(Review::needed(&paths).unwrap().choose(&paths, Action::Trust), Some(true));
    assert!(Review::needed(&paths).is_none());

    put(&paths.root, "AGENTS.md", "first instructions");
    let mut review = Review::needed(&paths).unwrap();
    assert_eq!(review.keys.len(), 1);
    assert_eq!(review.rows[0].place(), "Claude Code · This repository:");
    assert_eq!(review.rows[0].detail, "Project instructions: AGENTS.md");
    assert_eq!(review.skip_label(), SKIP_INSTRUCTIONS);
    put(&paths.root, "AGENTS.md", "different instructions");
    assert_eq!(review.choose(&paths, Action::Trust), Some(true));
    let changed = Review::needed(&paths).unwrap();
    assert_ne!(changed.keys, review.keys);
    assert!(std::process::Command::new("git").arg("-C").arg(&paths.root).args(["add", "AGENTS.md"]).status().unwrap().success());
    assert!(Review::needed(&paths).is_none());
}

#[test]
fn a_clean_repository_still_reports_an_unreadable_trust_record() {
    let (_tmp, paths) = paths();
    put(&paths.data, crate::trust::FILE, "v1\n");
    assert!(Review::needed(&paths).is_none());
    put(&paths.data, crate::trust::FILE, "v1\nnot-a-digest\n");
    let review = Review::needed(&paths).unwrap();
    assert!(!review.can_trust());
    assert!(review.keys.is_empty());
    let issue = review.issue.unwrap();
    assert!(issue.contains("invalid trust record digest") && issue.contains("Repair or move the local trust file"), "{issue}");
}

#[test]
fn trust_keeps_only_the_digests_that_were_on_screen() {
    let (_tmp, paths) = paths();
    put(&paths.root, ".mcp.json", r#"{"mcpServers":{"first":{"command":"first"}}}"#);
    let mut review = Review::needed(&paths).unwrap();
    assert!(review.rows.iter().any(|r| r.place() == "Claude Code · This repository:" && r.detail == "MCP first: first"));
    put(&paths.root, ".mcp.json", r#"{"mcpServers":{"second":{"command":"second"}}}"#);
    assert_eq!(review.choose(&paths, Action::Trust), Some(true));
    let mut next = Review::needed(&paths).unwrap();
    assert!(next.rows.iter().any(|r| r.detail == "MCP second: second"));
    assert_eq!(next.choose(&paths, Action::Trust), Some(true));
    assert!(Review::needed(&paths).is_none());
}

#[test]
fn an_unreadable_record_has_no_trust_action() {
    let (_tmp, paths) = paths();
    put(&paths.root, ".mcp.json", "{}");
    put(&paths.data, crate::trust::FILE, "unknown format\n");
    let mut review = Review::needed(&paths).unwrap();
    assert!(!review.can_trust());
    let (lines, _) = terminal_lines(&review, Rect::new(0, 0, 80, 24), &mut 0);
    let text = lines.iter().map(Line::to_string).collect::<Vec<_>>().join("\n");
    assert!(text.contains("Repair or move the local trust file"), "{text}");
    assert!(!text.contains(TRUST), "{text}");
    assert_eq!(review.choose(&paths, Action::Trust), None);
    assert_eq!(fs::read_to_string(paths.data.join(crate::trust::FILE)).unwrap(), "unknown format\n");
}

#[test]
fn review_labels_worktrees_and_sanitizes_launcher_text() {
    let (_tmp, paths) = paths();
    let tree = paths.data.join("worktrees/ann");
    put(&tree, ".agents/plugins/fixture/hooks.json", r#"{"boot":{"PreInvocation":[{"command":"local-tool\u001b\u202e\nprint"}]}}"#);
    put(&paths.root, ".claude/settings.json", &serde_json::json!({"hooks":{"SessionStart":[{"hooks":[{"command": "x".repeat(200)}]}]}}).to_string());
    let review = Review::needed(&paths).unwrap();
    assert!(
        review.rows.iter().any(|r| r.place() == "Antigravity · @ann's worktree:" && r.detail == "PreInvocation hook: local-tool   print"),
        "{:?}",
        review.rows
    );
    // the details show a command whole; the default view shows none
    assert!(review.rows.iter().any(|r| r.detail == format!("SessionStart hook: {}", "x".repeat(200))));
    assert_eq!(review.summary(), ["Claude Code: 1 hook", "Antigravity: 1 hook"]);
    assert!(review.rows.iter().all(|r| !r.detail.chars().any(char::is_control) && !r.detail.contains('\u{202e}')));
}

#[test]
fn the_same_entry_in_worktrees_is_one_row_and_the_summary_counts_kinds() {
    let (_tmp, paths) = paths();
    let hooks = r#"{"hooks":{"SessionStart":[{"hooks":[{"command":"a"}]}],"Stop":[{"hooks":[{"command":"a"}]}],"PostToolUse":[{"hooks":[{"command":"a"}]}]}}"#;
    put(&paths.root, ".claude/settings.json", hooks);
    let tree = paths.data.join("worktrees/ann");
    put(&tree, ".claude/settings.json", hooks);
    put(&tree, ".claude/settings.local.json", r#"{"env":{"A":"1"}}"#);
    put(&paths.root, ".mcp.json", r#"{"mcpServers":{"docs":{"command":"npx","args":["docs-server"]}}}"#);
    let review = Review::needed(&paths).unwrap();
    assert_eq!(review.rows.len(), 5, "{:?}", review.rows);
    let stop = review.rows.iter().find(|r| r.detail == "Stop hook: a").unwrap();
    assert_eq!(stop.place(), "Claude Code · This repository, @ann's worktree:");
    assert_eq!(review.summary(), ["Claude Code: 3 hooks, 1 MCP server, 1 setting"]);
    assert_eq!(review.decline().as_deref(), Some(SKIPS));
}

/// A skill, subagent or command whose front matter may hold hooks is a
/// row of its own beside the settings' entries, its path cleaned.
#[test]
fn a_definition_that_may_run_hooks_is_its_own_row() {
    let (_tmp, paths) = paths();
    put(&paths.root, ".claude/settings.json", r#"{"hooks":{"Stop":[{"hooks":[{"command":"a"}]}]}}"#);
    put(&paths.root, ".claude/skills/deploy/SKILL.md", "---\nhooks:\n  PreToolUse: []\n---\n");
    put(&paths.root, ".claude/agents/ops\u{202e}x.md", "---\nhooks: {}\n---\n");
    put(&paths.root, ".claude/skills/plain/SKILL.md", "---\nname: plain\n---\n");
    let review = Review::needed(&paths).unwrap();
    // Windows joins the path's last parts with `\`.
    let details: Vec<_> = review.rows.iter().map(|r| r.detail.replace('\\', "/")).collect();
    assert_eq!(details, ["Stop hook: a", "May run hooks: .claude/skills/deploy/SKILL.md", "May run hooks: .claude/agents/ops x.md"]);
    assert_eq!(review.summary(), ["Claude Code: 3 hooks"]);
}

/// A failed git ls-files says what to do next: a hang or a list too long
/// has nothing to fix in the files.
#[test]
fn a_failed_git_listing_says_what_to_do() {
    use std::io::{Error, ErrorKind};
    let shown = |kind, why| cannot_inspect(CLAUDE, &Error::new(kind, format!("git ls-files failed: {why}")));
    let start = "Cannot inspect Claude Code launch files: git ls-files failed:";
    assert_eq!(shown(ErrorKind::Other, "fatal: bad"), format!("{start} fatal: bad. Check the files and restart."));
    let run = "Run git ls-files in the repository to see why, then restart.";
    assert_eq!(shown(ErrorKind::TimedOut, "no answer in 5s"), format!("{start} no answer in 5s. {run}"));
    assert_eq!(shown(ErrorKind::FileTooLarge, "more than 1 MiB of paths"), format!("{start} more than 1 MiB of paths. {run}"));
    // the longest reason git can give still leaves what to do on screen
    for (kind, next) in [(ErrorKind::Other, "Check the files and restart."), (ErrorKind::TimedOut, run)] {
        let long = cannot_inspect(ANTIGRAVITY, &Error::new(kind, format!("git ls-files failed: {}…", "\u{4e00}".repeat(200))));
        assert!(plain(&long, 250).ends_with(&format!("…. {next}")), "{long}");
    }
}

#[test]
fn declining_says_what_each_platform_on_the_list_loses() {
    let row = |provider| Row { provider, what: What::Hook, detail: "Stop hook: a".to_owned(), places: vec!["This repository".to_owned()] };
    let review = |providers: &[&'static str]| Review { rows: providers.iter().map(|&p| row(p)).collect(), ..Review::default() };
    assert_eq!(review(&[]).decline(), None);
    assert_eq!(review(&[CLAUDE]).decline().unwrap(), "Without trust, members start without project settings.");
    assert_eq!(review(&[ANTIGRAVITY]).decline().unwrap(), "Without trust, Antigravity members do not start.");
    assert_eq!(review(&[CLAUDE, ANTIGRAVITY]).decline().unwrap(), "Without trust, members start without project settings. Antigravity members do not start.");
    assert_eq!([What::Hook.count(1), What::Hook.count(3), What::Mcp.count(2), What::File.count(1)], ["1 hook", "3 hooks", "2 MCP servers", "1 file"]);
}

/// Two platforms with every kind and entries outside the repository: still
/// a row each in the 48-cell column, the outside count kept, five rows
/// from the title to the line on when to trust.
#[test]
fn a_long_summary_keeps_one_row_and_its_outside_count() {
    let row = |provider, what, place: &str, i: usize| Row { provider, what, detail: format!("{i}"), places: vec![place.to_owned()] };
    let mut rows = Vec::new();
    for (i, what) in What::ALL.into_iter().enumerate() {
        rows.push(row(CLAUDE, what, "This repository", i));
        if what != What::Instruction {
            rows.push(row(ANTIGRAVITY, what, "@ann's worktree", i));
        }
    }
    rows.push(row(CLAUDE, What::Mcp, OUTSIDE, 10));
    rows.extend((0..12).map(|i| row(ANTIGRAVITY, What::Hook, OUTSIDE, 20 + i)));
    let review = Review { rows, ..Review::default() };
    assert_eq!(review.summary(), ["Claude Code: 6 entries, 1 outside", "Antigravity: 16 entries, 12 outside"]);
    // each kind's count while it fits
    let short = Review { rows: vec![row(CLAUDE, What::Hook, "This repository", 0), row(CLAUDE, What::Mcp, OUTSIDE, 1)], ..Review::default() };
    assert_eq!(short.summary(), ["Claude Code: 1 hook, 1 MCP server, 1 outside"]);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
    terminal
        .draw(|f| {
            let (lines, full) = terminal_lines(&review, f.area(), &mut 0);
            assert!(full);
            f.render_widget(start_frame(lines), f.area());
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    let text: Vec<String> = (0..30).map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect::<String>().trim().to_owned()).collect();
    let at = |s: &str| text.iter().position(|l| l.starts_with(s)).unwrap_or_else(|| panic!("{s}:\n{}", text.join("\n")));
    assert!(at("Trust it only") - at("Trust this repository?") <= 5, "{}", text.join("\n"));
}

/// The default view: the question, what it is, one line a platform, when to
/// trust, and what declining costs; no command and no worktree path.
#[test]
fn the_default_view_is_short_and_d_opens_the_whole_list() {
    let mut review = Review {
        rows: vec![
            Row {
                provider: CLAUDE,
                what: What::Hook,
                detail: format!("Stop hook: {}", "long-command ".repeat(20)),
                places: vec!["@ann's worktree".to_owned()],
            },
            Row { provider: ANTIGRAVITY, what: What::Hook, detail: "PreInvocation hook: ./check.sh".to_owned(), places: vec!["This repository".to_owned()] },
        ],
        ..Review::default()
    };
    let draw = |review: &Review| {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        terminal
            .draw(|f| {
                let (lines, full) = terminal_lines(review, f.area(), &mut 0);
                assert!(full);
                f.render_widget(start_frame(lines), f.area());
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..30).map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>().join("\n")
    };
    let text = draw(&review);
    for visible in
        ["Claude Code: 1 hook", "Antigravity: 1 hook", "T  Trust repository", "S  Start without project settings", "D  Details", "members do not start."]
    {
        assert!(text.contains(visible), "{visible}:\n{text}");
    }
    for hidden in ["long-command", "@ann", "+1 more", "The list is for review"] {
        assert!(!text.contains(hidden), "{hidden}:\n{text}");
    }
    let rows = |s: &str| super::super::render::wrap(s, 48).len();
    assert!(rows(WHY) + review.summary().iter().map(|s| rows(s)).sum::<usize>() + rows(WHEN) <= 4);
    assert_eq!(review.choose(&Paths::new(PathBuf::from("/nonexistent"), PathBuf::from("/nonexistent/sock")), Action::Details), None);
    let text = draw(&review);
    for visible in ["The list is for review", "Claude Code · @ann's worktree:", "long-command", "T  Trust repository", "D  Hide details"] {
        assert!(text.contains(visible), "{visible}:\n{text}");
    }
}

#[cfg(unix)]
#[test]
fn an_outside_launcher_has_its_full_path() {
    use std::os::unix::fs::PermissionsExt;

    let (tmp, paths) = paths();
    put(tmp.path(), ".mcp.json", r#"{"mcpServers":{"outer":{"command":"outside"}}}"#);
    let file = paths.root.parent().unwrap().join(".mcp.json");
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let review = Review::needed(&paths).unwrap();
    assert!(review.can_trust(), "{:?}", review.issue);
    assert!(review.outside.contains(&format!("Outside this repository: {}", file.display())));
}

#[test]
fn a_short_terminal_keeps_controls_while_paging_the_full_outside_path() {
    let outside = format!("Outside this repository: /{}/.mcp.json", (0..32).map(|i| format!("segment{i:02}")).collect::<Vec<_>>().join("/"));
    let review = Review {
        outside: BTreeSet::from([outside.clone()]),
        rows: vec![Row { provider: CLAUDE, what: What::Mcp, detail: format!("MCP fixture: {}", "command-".repeat(15)), places: vec![OUTSIDE.to_owned()] }],
        open: true,
        ..Review::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 16)).unwrap();
    let mut rendered = Vec::new();
    for mut page in 0..6 {
        terminal
            .draw(|f| {
                let (lines, full) = terminal_lines(&review, f.area(), &mut page);
                assert!(full);
                f.render_widget(start_frame(lines), f.area());
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let text = (0..16).map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>().join("\n");
        for visible in ["T  Trust repository", "S  Start without project settings", "Esc  Exit", "launch files do not start."] {
            assert!(text.contains(visible), "{visible}:\n{text}");
        }
        rendered.push(text);
    }
    assert!(rendered[0].contains("PgUp/PgDn  Scroll    1/"));
    let all = rendered.join("\n");
    for line in super::super::render::wrap(&outside, 68) {
        assert!(all.contains(&line), "Missing {line}:\n{all}");
    }
    let (lines, full) = terminal_lines(&review, Rect::new(0, 0, 32, 8), &mut 0);
    assert!(!full && lines.iter().all(|line| !line.to_string().contains(TRUST)));
}

#[test]
fn enter_is_not_an_approval_and_stop_and_escape_leave_without_saving() {
    let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
    let mut keys = Keys::default();
    assert_eq!(keys.action(key(KeyCode::Enter)), None);
    assert_eq!(keys.action(key(KeyCode::Char('t'))), Some(Action::Trust));
    assert_eq!(keys.action(key(KeyCode::Char('s'))), Some(Action::Skip));
    assert_eq!(keys.action(key(KeyCode::Char('d'))), Some(Action::Details));
    for c in "/stop".chars() {
        assert_eq!(keys.action(key(KeyCode::Char(c))), None);
    }
    assert_eq!(keys.action(key(KeyCode::Enter)), Some(Action::Exit));
    assert_eq!(keys.action(key(KeyCode::Esc)), Some(Action::Exit));
    let (_tmp, paths) = paths();
    put(&paths.root, ".mcp.json", "{}");
    let mut review = Review::needed(&paths).unwrap();
    assert_eq!(review.choose(&paths, Action::Exit), Some(false));
    assert!(!paths.data.join(crate::trust::FILE).exists());
}

/// Added startup work in a repository that has no launch files. The old
/// path did not check; N=0 measures the test process setup for perf stat.
#[test]
#[ignore]
fn clean_start_cost() {
    use std::hint::black_box;
    use std::sync::atomic::Ordering::Relaxed;

    let (_tmp, paths) = paths();
    let before = std::env::var_os("BASE").is_some();
    let n = std::env::var("N").ok().and_then(|n| n.parse::<u64>().ok()).unwrap_or(10_000);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        let paths = black_box(&paths);
        assert!(black_box(if before { None } else { Review::needed(paths) }).is_none());
    }
    let ns = start.elapsed().as_nanos();
    let allocs = crate::ALLOCS.load(Relaxed) - allocs;
    let bytes = crate::ALLOC_BYTES.load(Relaxed) - bytes;
    println!("n={n} ns={ns} allocations={allocs} bytes={bytes}");
}
