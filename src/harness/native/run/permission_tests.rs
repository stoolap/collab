use super::*;
use crate::rules::permit::decide_with;
use serde_json::json;

const ANN: (&str, &str) = ("ann", "openai");

#[test]
fn openai_code_map_passes_the_shell_permission() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/ann");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = shell::Env { member: Some(ANN.0), ..Default::default() };
    let decide = |command| decide_with(data, ANN, &cwd, "default", "shell", &json!({"command":command}), Some(&|key| env.var(key)));
    assert_eq!(decide("collab code pick"), Decision::Allow);
    assert_ne!(decide("collab code pick && touch out"), Decision::Allow);
}

#[test]
#[ignore = "measure alone on a pinned core"]
fn native_shell_verdict_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let cwd = dir.path().join("tree");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&cwd).unwrap();
    let vars = [("COLLAB_BENCH_DEST".to_owned(), dir.path().join("output").to_str().unwrap().to_owned())];
    let fixtures = ["git diff --stat", "cargo build", r#"printf x > "$COLLAB_BENCH_DEST""#].map(|command| json!({"command":command}));
    let decide_fixture = |input: &Value, vars: &[(String, String)]| {
        let env = shell::Env { member: Some(ANN.0), vars, ..Default::default() };
        decide_with(&data, ANN, &cwd, "auto", "shell", input, Some(&|key| env.var(key)))
    };
    for input in &fixtures {
        assert_eq!(decide_fixture(input, &vars), Decision::Allow);
    }
    let n = std::env::var("COLLAB_BENCH_LOOPS").map_or(10_000, |v| v.parse().unwrap());
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for i in 0..n {
        std::hint::black_box(decide_fixture(&fixtures[i % fixtures.len()], &vars));
    }
    let ns = start.elapsed().as_nanos();
    let a = crate::ALLOCS.load(Relaxed) - allocs;
    let b = crate::ALLOC_BYTES.load(Relaxed) - bytes;
    println!("COLLAB_BENCH {a} {b} {ns}");
}

#[cfg(unix)]
#[test]
fn same_named_members_use_their_own_shell_environment_for_rules_and_spawn() {
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let inside = a.path().join("inside");
    let output = outside.path().join("outside");
    let command = r#"printf '%s' "$COLLAB_MEMBER" > "$COLLAB_TEST_DEST""#;
    let input = json!({"command": command});
    for (project, destination, allowed) in [(a.path(), &inside, false), (b.path(), &output, true)] {
        let vars = [("COLLAB_TEST_DEST".into(), destination.to_str().unwrap().into())];
        let env = shell::Env { member: Some(ANN.0), vars: &vars, ..Default::default() };
        let verdict = decide_with(project, ANN, project, "auto", "shell", &input, Some(&|key| env.var(key)));
        if allowed {
            assert_eq!(verdict, Decision::Allow);
            let ran = shell::run_moving(command, project, env, Duration::from_secs(5), &AtomicBool::new(false), None, |_| Ok(())).unwrap();
            assert!(matches!(ran.end, shell::End::Exited(Some(0))));
        } else {
            assert!(matches!(verdict, Decision::Deny(why) if why.contains("shell redirect or tee")));
        }
    }
    assert!(!inside.exists());
    assert_eq!(std::fs::read_to_string(output).unwrap(), ANN.0);
}
