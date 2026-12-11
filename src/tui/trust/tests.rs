use super::*;
use std::fs;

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
    assert!(review.rows.iter().any(|r| r.contains("This repository: MCP first: first")));
    put(&paths.root, ".mcp.json", r#"{"mcpServers":{"second":{"command":"second"}}}"#);
    assert_eq!(review.choose(&paths, Action::Trust), Some(true));
    let mut next = Review::needed(&paths).unwrap();
    assert!(next.rows.iter().any(|r| r.contains("MCP second: second")));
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
    assert!(review.rows.iter().any(|r| r == "Antigravity · @ann's worktree: PreInvocation hook: local-tool   print"), "{:?}", review.rows);
    assert!(review.rows.iter().any(|r| r.ends_with('…') && !r.contains(&"x".repeat(121))));
    assert!(review.details(1).any(|s| s == format!("+{} more", review.rows.len() - 1)));
    assert!(review.rows.iter().all(|r| !r.chars().any(char::is_control) && !r.contains('\u{202e}')));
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
        rows: vec![format!("Claude Code · Outside this repository: MCP fixture: {}", "command-".repeat(15))],
        ..Review::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut rendered = Vec::new();
    for mut page in 0..6 {
        terminal
            .draw(|f| {
                let (lines, full) = terminal_lines(&review, f.area(), &mut page);
                assert!(full);
                f.render_widget(super::super::setup::branded(lines), f.area());
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let text = (0..24).map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>().join("\n");
        for visible in ["(T) Trust repository", "(S) Start without project settings", "Esc or /stop  Exit", "launch files do not start."] {
            assert!(text.contains(visible), "{visible}:\n{text}");
        }
        rendered.push(text);
    }
    assert!(rendered[0].contains("PgUp/PgDn") && rendered[0].contains("more"));
    let all = rendered.join("\n");
    for line in super::super::render::wrap(&outside, 48) {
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
