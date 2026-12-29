use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;

struct Repo {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    rules: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        let rules = tmp.path().join("rules");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&rules).unwrap();
        let root = root.canonicalize().unwrap();
        git(&root, &["init", "-q"]);
        Self { _tmp: tmp, root, rules }
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn ask(&self, words: &[&str]) -> Option<Answer> {
        ask(&self.root, &self.rules, words)
    }
}

fn git(root: &Path, args: &[&str]) {
    let result = Command::new("git").current_dir(root).args(args).output().unwrap();
    assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.stderr));
}

fn ask(root: &Path, data: &Path, words: &[&str]) -> Option<Answer> {
    let words = words.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    answer(root, data, &Question::of(&words), Duration::from_secs(15), &|| false)
}

#[test]
fn code_map_quick_ahead_connects_definitions_calls_and_the_stop_test() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).canonicalize().unwrap();
    let repo = Repo::new();
    let answer = if root.join(".git").exists() {
        ask(&root, &repo.rules, &["quick_ahead"])
    } else {
        // Keep the call chain through Local::call and Conn::tool in the archive fixture.
        for path in [
            "src/runtime/hub/quick.rs",
            "src/runtime/hub.rs",
            "src/runtime/server.rs",
            "src/runtime/server/tools.rs",
            "src/app/quick.rs",
            "src/app/commands.rs",
            "src/tui/tests/quick.rs",
        ] {
            repo.write(path, &fs::read_to_string(root.join(path)).unwrap());
        }
        repo.ask(&["quick_ahead"])
    }
    .unwrap();
    let text = answer.text;
    println!("{text}");
    assert!(text.starts_with("Definition: src/runtime/hub/quick.rs:"), "{text}");
    assert_eq!(text.lines().filter(|l| l.starts_with("Callers: src/app/quick.rs:") && l.ends_with("::probe_quick")).count(), 2, "{text}");
    assert!(text.lines().any(|l| l.starts_with("Callers: src/runtime/hub/quick.rs:") && l.ends_with("::call_quick")), "{text}");
    assert!(text.lines().any(|l| l.starts_with("Next caller: src/app/quick.rs:") && l.ends_with("::submit_quick")), "{text}");
    assert!(text.lines().any(|l| l.starts_with("Related: src/runtime/hub/quick.rs:") && l.ends_with("  pick")), "{text}");
    assert!(
        text.lines()
            .any(|l| l.starts_with("Test candidate: src/tui/tests/quick.rs:")
                && l.ends_with("stop_cancels_the_quick_branch_probe_and_a_tool_waiting_for_the_app")),
        "{text}"
    );
    assert!(text.lines().last().unwrap().starts_with("Re-export: src/runtime/hub.rs:"), "{text}");
}

#[test]
fn code_map_reads_the_disk_state_and_respects_the_read_rule() {
    let repo = Repo::new();
    repo.write("code.rs", "fn choose() {}\n");
    repo.write(".gitignore", "ignored.rs\n");
    git(&repo.root, &["add", "."]);
    repo.write("code.rs", "fn choose() {}\nfn call_now() { choose(); }\n");
    repo.write("new.rs", "fn new_call() { choose(); }\n");
    let before = repo.ask(&["choose"]).unwrap().text;
    assert!(before.contains("Callers: code.rs:2  call_now"), "{before}");
    assert!(before.contains("Callers: new.rs:1  new_call"), "{before}");

    fs::write(repo.rules.join(crate::rules::FILE), "Read | hidden.rs | Do not read this file.\nRead | choose | Do not read this file.\n").unwrap();
    repo.write("hidden.rs", &"fn choose() {}\n".repeat(2_000));
    repo.write("choose", "a denied file with the same name as the question\n");
    repo.write("ignored.rs", "fn choose() {}\n");
    assert_eq!(before, repo.ask(&["choose"]).unwrap().text);
    assert!(repo.ask(&["hidden.rs"]).is_none());
    assert!(repo.ask(&["ignored.rs:choose"]).is_none());
    let tree = files::Tree::read(&repo.root, &repo.rules, Duration::from_secs(5), &|| false).unwrap();
    let paths = tree.paths();
    search::Index::read(&tree, &paths, &["choose".into()], &|| false).unwrap();
    assert!(paths.contains(&"hidden.rs"));
    assert!(!tree.opens.borrow().iter().any(|p| p == "hidden.rs"));
}

#[test]
fn code_map_drops_partial_results_at_stop_and_at_the_deadline() {
    let repo = Repo::new();
    let source = format!("fn find_me() {{}}\n/* {} */", "fake text ".repeat(40_000));
    for i in 0..60 {
        repo.write(&format!("code_{i:02}.rs"), &source);
    }
    let words = ["find_me".to_owned()];
    let question = Question::of(&words);
    let answer = |time, stop: &dyn Fn() -> bool| answer(&repo.root, &repo.rules, &question, time, stop);
    assert!(answer(Duration::from_secs(5), &|| true).is_none());
    let checks = std::cell::Cell::new(0);
    assert!(
        answer(Duration::from_secs(5), &|| {
            checks.set(checks.get() + 1);
            checks.get() >= 150
        })
        .is_none()
    );
    assert!(checks.get() >= 150, "the scan did not reach the stop");
    let start = Instant::now();
    assert!(answer(Duration::from_millis(25), &|| false).is_none());
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn code_map_lists_ambiguous_names_in_budget_and_can_open_a_definition() {
    let repo = Repo::new();
    repo.write("one.rs", "struct Table { rows: usize }\nimpl Table {\n fn run() { pick(); }\n}\nfn pick() {}\n");
    repo.write("two.rs", "fn run() {}\nfn start() { run(); }\n");
    repo.write("tests/run.rs", "#[test] fn run() {}\n");
    let first = repo.ask(&["run"]).unwrap().text;
    let a = first.find("one.rs:3-3  Table::run").unwrap();
    let b = first.find("two.rs:1-1  run").unwrap();
    let c = first.find("tests/run.rs:1-1  run").unwrap();
    assert!(a < b && b < c, "{first}");
    assert!(first.contains("Callers: two.rs:2  start"), "{first}");
    repo.write("many.rs", &(0..250).map(|i| format!("mod table{i} {{ fn run() {{}} }}\n")).collect::<String>());
    let text = repo.ask(&["run"]).unwrap().text;
    assert!(text.contains(" more: add a word or a path."), "{text}");
    assert!(!text.contains("Callers:"), "{text}");
    assert!(text.len() <= super::reply::BUDGET, "{} bytes", text.len());
    let outline = repo.ask(&["one.rs"]).unwrap().text;
    assert!(outline.contains("3-3  fn Table::run"), "{outline}");
    let body = repo.ask(&["one.rs:Table"]).unwrap().text;
    assert_eq!(body, "Definition: one.rs:1-1  Table\n  struct Table\n{ rows: usize }");
    let body = repo.ask(&["one.rs:Table::run"]).unwrap().text;
    assert_eq!(body, "Definition: one.rs:3-3  Table::run\n  fn run()\n{ pick(); }");
}

#[test]
fn code_map_follows_related_calls_from_the_nearest_function() {
    let repo = Repo::new();
    repo.write(
        "tree.rs",
        "fn target() {}\nfn parent() {\n    target();\n    fn nested() { elsewhere(); }\n    peer();\n}\n\
         const VALUE: u8 = outside();\nfn peer() { leaf(); }\nfn leaf() {}\nfn elsewhere() {}\nfn outside() -> u8 { 0 }\n",
    );
    let text = repo.ask(&["target"]).unwrap().text;
    let related: Vec<_> = text.lines().filter(|line| line.starts_with("Related:")).collect();
    assert_eq!(related, ["Related: tree.rs:8-8  peer", "Related: tree.rs:9-9  leaf"], "{text}");
}

#[test]
fn code_map_matches_words_in_typescript_and_python_without_an_outline() {
    let repo = Repo::new();
    repo.write("colors.ts", "const azureGate = 42;\n");
    repo.write("colors.py", "azure_gate = 7\n");
    let reply = repo.ask(&["azure", "gate"]).unwrap();
    assert!(reply.words_only);
    assert!(reply.text.contains("No outline for this language."), "{}", reply.text);
    assert!(reply.text.contains("colors.py\n  1  azure_gate = 7"), "{}", reply.text);
    assert!(reply.text.contains("colors.ts\n  1  const azureGate = 42;"), "{}", reply.text);
    assert!(repo.ask(&["notInTheWorktree"]).is_none());
}

#[test]
fn code_map_orders_path_name_doc_and_body_matches_and_uses_rare_words() {
    let repo = Repo::new();
    repo.write("a.rs", "fn lower() { locator(); }\n/// A locator.\nfn documented() {}\nfn LocatorState() {}\n");
    repo.write("locator.rs", "fn endpoint() {}\n");
    let text = repo.ask(&["locator"]).unwrap().text;
    assert!(text.starts_with("Definition: locator.rs:1-1  endpoint"), "{text}");
    let names: Vec<_> = text.lines().filter(|l| l.starts_with("Other match:")).map(|l| l.split_whitespace().last().unwrap()).collect();
    assert_eq!(names, ["LocatorState", "documented", "lower"], "{text}");

    repo.write("common.rs", "fn source() { rare(); }\n");
    repo.write("rare.rs", "fn reader() { common(); }\n");
    repo.write("ref.rs", "fn helper() { common(); }\n");
    let text = repo.ask(&["common", "rare"]).unwrap().text;
    assert!(text.starts_with("Definition: rare.rs:1-1  reader"), "{text}");
}

#[test]
fn code_map_shows_only_bounded_partial_candidates_and_lists_missing_words() {
    let repo = Repo::new();
    let source = (0..12).map(|i| format!("fn moss_{i}() {{ caller(); }}\n")).collect::<String>();
    repo.write("a.rs", &source);
    repo.write("peer.txt", "fern and moss\n");
    repo.write("other.txt", "moss\n");
    repo.write("fern.txt", "plain text\n");
    let reply = repo.ask(&["moss", "fern", "atlas"]).unwrap();
    assert_eq!(reply.result, "partial");
    assert!(reply.text.starts_with("Partial matches:\nNo match for: atlas.\n"), "{}", reply.text);
    assert_eq!(reply.text.lines().filter(|l| l.starts_with("a.rs:")).count(), 9);
    assert!(reply.text.contains("Path match: fern.txt"));
    assert!(reply.text.ends_with("3 more: add a word or a path."));
    assert!(!reply.text.contains("caller"));
    assert!(reply.text.len() <= super::reply::BUDGET);
    assert!(repo.ask(&["beacon", "atlas"]).is_none());
}

#[test]
fn code_map_ranks_partial_matches_by_coverage_then_rarity_then_tier() {
    let repo = Repo::new();
    repo.write("a.rs", "fn moss() {}\n");
    repo.write("b.rs", "fn quartz() {}\n");
    repo.write("c.rs", "fn moss_fern() {}\n");
    repo.write("moss.txt", "plain text\n");
    let reply = repo.ask(&["moss", "fern", "quartz", "atlas"]).unwrap();
    assert_eq!(reply.result, "partial");
    assert_eq!(
        reply.text.lines().skip(2).collect::<Vec<_>>(),
        ["c.rs:1-1  moss_fern", "b.rs:1-1  quartz", "Path match: moss.txt", "a.rs:1-1  moss"],
        "{}",
        reply.text
    );
}

#[test]
fn code_map_keeps_rare_words_past_the_input_word_limit() {
    let repo = Repo::new();
    let mut question = (0..24).map(|i| format!("common{i}")).collect::<Vec<_>>();
    let common = question.join(" ");
    repo.write("a.rs", &format!("// {common}\nfn other() {{}}\n"));
    repo.write("b.rs", &format!("// {common}\nfn other() {{}}\n"));
    repo.write("c.rs", "fn moss() {}\n");
    question.extend(["moss".to_owned(), "absent".to_owned()]);
    let question: Vec<_> = question.iter().map(String::as_str).collect();
    let reply = repo.ask(&question).unwrap();
    assert_eq!(reply.result, "partial");
    assert!(reply.text.contains("Words left out: 2."), "{}", reply.text);
    assert!(reply.text.contains("c.rs:1-1  moss"), "{}", reply.text);
    assert!(!reply.text.contains("absent") && !reply.text.contains("common23"));
}

#[test]
fn code_map_does_not_follow_a_link_outside_the_tree() {
    let repo = Repo::new();
    let outside = repo.rules.join("outside.rs");
    fs::write(&outside, "fn only_outside() {}\n").unwrap();
    let link = repo.root.join("link.rs");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    #[cfg(windows)]
    if std::os::windows::fs::symlink_file(&outside, &link).is_err() {
        // Some Windows accounts cannot create links. The read rule test
        // still runs there; link containment has its own platform tests.
        return;
    }
    assert!(repo.ask(&["only_outside"]).is_none());
    assert!(repo.ask(&["link.rs"]).is_none());
}
