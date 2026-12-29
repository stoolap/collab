//! A delivery's receipt reads the same in the table, in its reviewer's wake
//! and on the done card of each front end.

use super::*;
use crate::platform::paths::Paths;
use crate::runtime::server::{self, Local};
use serde_json::json;
use std::time::Duration;

/// The text of a node, its spans joined.
fn said(node: &Value) -> String {
    let own = node["p"]["spans"].as_array().map(|spans| spans.iter().filter_map(|s| s["text"].as_str().or_else(|| s["t"].as_str())).collect::<String>());
    own.or_else(|| node["p"]["text"].as_str().map(str::to_owned)).unwrap_or_default()
}

/// `text` with each time of a few seconds as "0s": a slow machine takes more.
fn untimed(text: &str) -> String {
    (1..10).fold(text.to_owned(), |text, s| text.replace(&format!(" {s}s:"), " 0s:").replace(&format!(" {s}s\n"), " 0s\n"))
}

#[test]
fn a_pass_of_an_old_commit_does_not_look_like_a_pass() {
    use crate::app::tsp::receipt_tone;
    use crate::store::{Receipt, ReceiptResult};

    let run = |old: Option<&str>| {
        let old = old.map(str::to_owned);
        Receipt { result: ReceiptResult::Pass, ms: Some(2_000), old, ..Receipt::started("make".into(), "ann", None) }.line()
    };
    let (now, old) = (run(None), run(Some("1a2b3c4d5e6f")));
    assert_eq!((now.head.as_str(), receipt_tone(&now)), ("pass 2s", ui::Token::Success));
    assert_eq!((old.head.as_str(), receipt_tone(&old)), ("old pass 2s", ui::Token::Dim));
    assert_eq!(old.what, "$ make (member's worktree; old commit 1a2b3c4)");
}

fn find<'a>(node: &'a Value, key: &str) -> Option<&'a Value> {
    if node["p"]["key"] == key {
        return Some(node);
    }
    node["c"].as_array()?.iter().find_map(|n| find(n, key))
}

#[test]
fn the_card_the_reviewers_wake_and_the_table_say_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(dir.path()).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-qb", "main"]);
    git(&["commit", "--no-gpg-sign", "-qm", "base", "--allow-empty"]);
    git(&["switch", "-qc", "collab/alice"]);
    git(&["commit", "--no-gpg-sign", "-qm", "lexer", "--allow-empty"]);
    let sha = git(&["rev-parse", "--short=7", "HEAD"]);
    git(&["switch", "-q", "main"]);
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths.make_data().unwrap();
    let (hub, server) = server::start(&paths).unwrap();
    let (tx, posts) = std::sync::mpsc::channel();
    hub.set_listener(tx);
    let mut members = ["alice", "bob", "cedar"].map(|n| Local::join(hub.clone(), &paths, n).unwrap());
    let mut call = |i: usize, name: &str, args: Value| {
        let args = serde_json::value::to_raw_value(&args).unwrap();
        let (text, failed) = members[i].call(name, Some(&args), "1", &std::sync::atomic::AtomicBool::new(false));
        members[i].kept(true);
        assert!(!failed, "{name}: {text}");
        text
    };
    for i in 0..3 {
        call(i, "read", json!({}));
    }
    call(0, "task", json!({"title": "lexer", "claim": true, "accept": ["$ true", "$ echo numbers"]}));
    call(0, "done", json!({"id": 1, "note": "lexer.rs"}));
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut seen = Vec::new();
    while !seen.iter().any(|p: &crate::app::Posted| p.about.step.as_deref() == Some("check.pass")) {
        seen.push(posts.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("no check result"));
    }
    let pass = seen.last().unwrap();
    let whom = pass.about.whom.clone().unwrap();
    let (ran, rest) = pass.body.split_once("s; ").unwrap();
    assert!(ran.starts_with(&format!("✓ task 1 at {sha}: 2 commands passed in ")), "{}", pass.body);
    assert!(rest.starts_with(&format!("no project check: @{whom} reviews it")), "{}", pass.body);

    let want = ["not run: no project check (none is set)", "pass 0s: $ true", "pass 0s: $ echo numbers"];
    // the table
    let rows = call(0, "query", json!({"sql": "SELECT kind, what, result, reason, runner, place, criterion FROM receipts ORDER BY id"}));
    assert_eq!(
        rows,
        "kind | what | result | reason | runner | place | criterion\n\
         check | no project check | not run | none is set | collab | NULL | NULL\n\
         command | true | pass | NULL | collab | commit | $ true\n\
         command | echo numbers | pass | NULL | collab | commit | $ echo numbers"
    );
    // the reviewer, once; the member that does not review reads no line of it
    let (reviewer, other) = if whom == "bob" { (1, 2) } else { (2, 1) };
    let wake = untimed(&call(reviewer, "read", json!({})));
    let receipt = format!("\nReceipt of task 1 at {sha}:\n- $ true\n  pass 0s\n- $ echo numbers\n  pass 0s\nOther evidence:\n- {}\n", want[0]);
    assert!(wake.contains(&receipt), "{wake}");
    assert!(!call(reviewer, "read", json!({})).contains("Receipt"));
    let news = call(other, "read", json!({}));
    assert!(news.contains(&format!("@alice finished task 1 at {sha}; @{whom} reviews it once its check passes\n")), "{news}");
    assert!(!news.contains("Receipt") && !news.contains("commands passed"), "{news}");

    // the card of Tern, of the Web and of the terminal
    let mut app = app();
    app.hub = hub.clone();
    for post in seen {
        app.posted(post);
    }
    app.reviews = in_review(&hub, dir.path());
    let ix = app.entries.iter().position(|e| e.topic == "done").unwrap();
    for browser in [false, true] {
        app.surface.browser = browser;
        let card = app.transcript_node(ix, false, false, true).to_json();
        let lines = find(&card, "receipt").unwrap_or_else(|| panic!("no receipt: {card}"));
        let lines: Vec<String> = lines["c"].as_array().unwrap().iter().map(|l| untimed(&said(l).replacen("  ", ": ", 1))).collect();
        assert_eq!(lines, want);
    }
    let app = TerminalApp::new(app);
    let (lines, _) = app.entry_lines(ix, false, 6, 100);
    let text: Vec<String> = lines.iter().map(|l| untimed(&l.to_string().trim().replacen("  ", ": ", 1))).collect();
    assert!(text.windows(3).any(|w| w == want), "{text:#?}");
    drop(app);
    drop(members);
    server.close().unwrap();
}
