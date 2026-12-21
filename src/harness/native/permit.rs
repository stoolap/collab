// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Whether an OpenAI member's command or patch runs, asked before it
//! starts: the group's rules as the hook gives them a Codex member, then
//! its permission mode.

use std::path::Path;

use serde_json::{Value, json};

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// It does not run, and the member reads why.
    Deny(String),
    /// The person is asked on its card first.
    Ask,
}

/// What member `name`'s call runs to, in permission mode `mode`: `shell`
/// with `{"command", "workdir"?}`, `apply_patch` with `{"patch"}`, or
/// `move_lines` with `{"source", "target", ...}`, in `cwd`; `data` holds
/// the group's rules.
/// - a rule refuses it: Deny, with the rule's reason, kept as `provider`'s
///   refusal (`rules::refusals`);
/// - plan (`plan`): a command that only reads runs, anything else is Deny;
/// - ask (`default`): a command that only reads runs, anything else Asks;
///   `acceptEdits` runs a patch and Asks for any other command;
/// - auto (the members' mode) and `bypassPermissions`: it runs, as a Codex
///   member's does;
/// - any other mode: every shell, patch and image read Asks.
///
/// `view_image` with `{"path"}`, a file outside the worktrees and shots
/// (a person's attachment), is a read: it opens in auto, `bypassPermissions`
/// and plan, and Asks in every other mode.
///
/// An MCP tool (`mcp__<server>__<tool>`) is Deny in plan and Asks in
/// every other mode.
pub fn decide(data: &Path, (name, provider): (&str, &str), cwd: &Path, mode: &str, tool: &str, input: &Value) -> Decision {
    decide_with(data, (name, provider), cwd, mode, tool, input, None)
}

pub(super) fn decide_with(
    data: &Path,
    (name, provider): (&str, &str),
    cwd: &Path,
    mode: &str,
    tool: &str,
    input: &Value,
    env: Option<super::shell::Env<'_>>,
) -> Decision {
    let refused = match tool {
        "shell" if env.is_some() => crate::rules::shell_denied(data, name, input, cwd, Some(&|key| env.and_then(|env| env.var(key)))),
        "shell" => crate::rules::denied(data, Some(name), "Bash", input, cwd, true, false),
        "apply_patch" => crate::rules::denied(data, Some(name), "apply_patch", &json!({"command": input["patch"]}), cwd, true, false),
        "move_lines" => crate::rules::denied(data, Some(name), tool, input, cwd, true, false),
        "view_image" => crate::rules::denied(data, Some(name), "Read", &json!({"file_path": input["path"]}), cwd, true, false),
        tool if tool.starts_with("mcp__") => crate::rules::denied(data, Some(name), tool, input, cwd, true, false),
        _ => return Decision::Deny(format!("no tool {tool}")),
    };
    if let Some(denial) = refused {
        denial.keep(data, name, provider, tool, input);
        return Decision::Deny(format!("collab's rule: {}", denial.reason));
    }
    // its effect is outside the worktree, and no mode approves it ahead
    if tool.starts_with("mcp__") {
        return match mode {
            "plan" => Decision::Deny(MCP_PLAN_REFUSAL.into()),
            _ => Decision::Ask,
        };
    }
    if tool == "view_image" {
        return if matches!(mode, "auto" | "bypassPermissions" | "plan") { Decision::Allow } else { Decision::Ask };
    }
    let command = (tool == "shell").then(|| input["command"].as_str()).flatten();
    if mode == "plan" {
        return match command {
            Some(command) => match crate::rules::read_exception(command, mode) {
                None => Decision::Allow,
                Some(why) => Decision::Deny(format!("you are planning: {why}")),
            },
            None => Decision::Deny("you are planning: only a command that reads runs until your plan is approved".into()),
        };
    }
    // only a mode collab knows has a read exception: in any other, even a read asks
    let reads = matches!(mode, "default" | "acceptEdits") && command.is_some_and(|command| crate::rules::read_exception(command, mode).is_none());
    match mode {
        _ if reads => Decision::Allow,
        "auto" | "bypassPermissions" => Decision::Allow,
        "default" => Decision::Ask,
        "acceptEdits" if tool == "shell" => Decision::Ask,
        "acceptEdits" => Decision::Allow,
        _ if tool == "move_lines" => Decision::Deny("the edit permission mode is not known".into()),
        _ => Decision::Ask,
    }
}

pub(in crate::harness) const MCP_PLAN_REFUSAL: &str = "you are planning: an MCP tool runs only after your plan is approved";

#[cfg(test)]
mod tests {
    use super::*;

    const ANN: (&str, &str) = ("ann", "openai");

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
            let env = super::super::shell::Env { member: Some(ANN.0), vars, ..Default::default() };
            decide_with(&data, ANN, &cwd, "auto", "shell", input, Some(env))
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
            let env = super::super::shell::Env { member: Some(ANN.0), vars: &vars, ..Default::default() };
            let verdict = decide_with(project, ANN, project, "auto", "shell", &input, Some(env));
            if allowed {
                assert_eq!(verdict, Decision::Allow);
                let ran = super::super::shell::run_moving(command, project, env, Duration::from_secs(5), &AtomicBool::new(false), None, |_| Ok(())).unwrap();
                assert!(matches!(ran.end, super::super::shell::End::Exited(Some(0))));
            } else {
                assert!(matches!(verdict, Decision::Deny(why) if why.contains("shell redirect or tee")));
            }
        }
        assert!(!inside.exists());
        assert_eq!(std::fs::read_to_string(output).unwrap(), ANN.0);
    }

    #[test]
    fn a_rule_s_refusal_is_kept_once_and_an_allowed_call_keeps_none() {
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().join("worktrees/ann");
        let kept = || crate::rules::refusals::tests::kept(data.path());
        assert_eq!(decide(data.path(), ANN, &cwd, "auto", "shell", &json!({"command": "cargo build"})), Decision::Allow);
        assert!(matches!(decide(data.path(), ANN, &cwd, "plan", "shell", &json!({"command": "touch x"})), Decision::Deny(_)));
        assert!(kept().is_empty(), "a mode's refusal is no rule's");
        let command = "GITHUB_TOKEN=ghp_abcdefghijklmnop0123456789 sed -i s/a/b/ f";
        assert!(matches!(decide(data.path(), ANN, &cwd, "auto", "shell", &json!({"command": command})), Decision::Deny(_)));
        let [r] = &kept()[..] else { panic!("{:?}", kept()) };
        assert_eq!((&*r.member, &*r.provider, &*r.tool, &*r.rule), ("ann", "openai", "shell", "in-place"));
        assert!(!r.sample.as_deref().unwrap().contains("ghp_abc") && r.sample.as_deref().unwrap().contains("sed -i"));
    }

    #[test]
    fn plan_refusal_names_the_non_reading_command_in_a_chain() {
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().join("worktrees/ann");
        let shell = |command| decide(data.path(), ANN, &cwd, "plan", "shell", &json!({"command": command}));
        for (command, want) in [
            ("git status --short && node -v", "this `node` command is not a read"),
            ("node --version; git status --short", "this `node` command is not a read"),
            ("ls && git commit -m private", "this `git` command is not a read"),
            ("ls && cargo publish", "this `cargo` command is not a read"),
            ("ls && cat $(echo f)", "only a command that reads can run. Run the inner command separately and write its result as plain text"),
            ("ls && cat f > /tmp/out", "only a command that reads can run"),
        ] {
            assert_eq!(shell(command), Decision::Deny(format!("you are planning: {want}")), "{command}");
        }
        assert_eq!(shell("ls && git status --short"), Decision::Allow);
    }

    #[test]
    fn plan_refuses_cargo_builds_without_adding_default_prompts() {
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().join("worktrees/ann");
        let shell = |mode, command| decide(data.path(), ANN, &cwd, mode, "shell", &json!({"command": command}));
        for command in ["cargo build", "cargo check", "cargo test", "cargo clippy", "cargo run", "cargo bench", "cargo nextest run", "cargo nextest list"] {
            assert!(matches!(shell("plan", command), Decision::Deny(why) if why.contains("target/") && why.contains("after the plan is approved")));
            assert_eq!(shell("default", command), Decision::Allow);
            assert_eq!(shell("acceptEdits", command), Decision::Allow, "{command}");
        }
        for command in ["cargo metadata --no-deps", "cargo metadata --offline", "cargo tree", "cargo tree -- --frozen"] {
            assert!(
                matches!(shell("plan", command), Decision::Deny(why) if why.contains("Cargo.lock") && why.contains("--locked") && why.contains("--frozen"))
            );
            assert_eq!(shell("default", command), Decision::Allow);
        }
        for command in ["cargo metadata --no-deps --frozen", "cargo tree --frozen", "cargo tree --locked", "cargo metadata --locked", "git --no-pager log -1"] {
            assert_eq!(shell("plan", command), Decision::Allow);
        }
        assert!(matches!(shell("plan", "git grep -O example"), Decision::Deny(why) if why.contains("-O")));
        assert_eq!(shell("default", "git grep -O example"), Decision::Ask);
        // code that only looks like a read: refused in plan, a card in default
        for command in
            ["python3 - /tmp/x <<'PY'\nprint(1)\nPY", "python3 -c'print(1)' /tmp/x", "python3 /tmp/../repo/x.py", "GIT_SSH_COMMAND=x git ls-remote origin"]
        {
            assert!(matches!(shell("plan", command), Decision::Deny(_)), "{command}");
            assert_eq!(shell("default", command), Decision::Ask, "{command}");
        }
        assert_eq!(shell("default", "python3 /tmp/x.py arg"), Decision::Allow);
        let routine = ["git status --short", "rg -n example", "cargo check", "cargo nextest run", "cargo clippy", "git commit -m example"];
        assert_eq!(routine.into_iter().filter(|command| shell("default", command) == Decision::Ask).count(), 1);
    }

    /// The background option changes no decision: the rules and each mode
    /// decide a command alike, run in the background or not.
    #[test]
    fn a_background_command_is_decided_as_in_the_foreground() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join(crate::rules::FILE), "Bash | npm publish | not from here\n").unwrap();
        let cwd = data.path().join("worktrees/ann");
        let d = |mode, input: &Value| decide(data.path(), ANN, &cwd, mode, "shell", input);
        for mode in ["plan", "default", "acceptEdits", "auto"] {
            for command in ["ls", "cargo nextest run", "touch a", "npm publish", "gh run watch 1", "rm -rf /tmp/x"] {
                let background = json!({"command": command, "run_in_background": true, "timeout_ms": 7_200_000});
                assert_eq!(d(mode, &background), d(mode, &json!({"command": command})), "{mode}: {command}");
            }
        }
        assert!(matches!(d("auto", &json!({"command": "npm publish", "run_in_background": true})), Decision::Deny(why) if why.contains("not from here")));
        assert_eq!(d("default", &json!({"command": "touch a", "run_in_background": true})), Decision::Ask);
        assert!(matches!(d("plan", &json!({"command": "touch a", "run_in_background": true})), Decision::Deny(_)));
    }

    #[test]
    fn move_lines_and_patch_have_the_same_edit_permissions() {
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().join("worktrees/ann");
        let patch = json!({"patch": "*** Begin Patch\n*** Update File: a.txt\n@@\n-old\n+new\n*** End Patch\n"});
        let moved = json!({"source": "a.txt", "target": "b.txt"});
        let d = |mode, tool, input| decide(data.path(), ANN, &cwd, mode, tool, input);
        for mode in ["plan", "default", "acceptEdits", "auto"] {
            assert_eq!(d(mode, "apply_patch", &patch), d(mode, "move_lines", &moved));
        }
        assert!(matches!(d("", "move_lines", &moved), Decision::Deny(_)));
        std::fs::write(data.path().join(crate::rules::FILE), "Edit | a.txt | protected source\n").unwrap();
        assert_eq!(d("auto", "apply_patch", &patch), d("auto", "move_lines", &moved));
        assert!(matches!(d("auto", "move_lines", &moved), Decision::Deny(why) if why.contains("protected source")));
    }

    #[test]
    fn a_call_runs_as_its_rules_and_its_mode_say() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join(crate::rules::FILE), "Bash | npm publish | not from here\n").unwrap();
        let cwd = data.path().join("worktrees/ann");
        let d = |mode, tool, input| decide(data.path(), ANN, &cwd, mode, tool, &input);
        let sh = |c: &str| json!({"command": c});
        let patch = json!({"patch": "*** Begin Patch\n*** Add File: a.txt\n+hi\n*** End Patch\n"});

        // the group's rule, and collab's own (sed -i), in any mode
        assert_eq!(d("auto", "shell", sh("npm publish")), Decision::Deny("collab's rule: not from here".into()));
        assert!(matches!(d("auto", "shell", sh("sed -i s/a/b/ f")), Decision::Deny(why) if why.contains("sed")));

        assert_eq!(d("auto", "shell", sh("cargo build")), Decision::Allow);
        assert_eq!(d("auto", "apply_patch", patch.clone()), Decision::Allow);

        assert_eq!(d("plan", "shell", sh("grep -rn x src")), Decision::Allow);
        assert!(matches!(d("plan", "shell", sh("touch x")), Decision::Deny(why) if why.contains("planning")));
        assert!(matches!(d("plan", "apply_patch", patch.clone()), Decision::Deny(_)));

        assert_eq!(d("default", "shell", sh("cat a")), Decision::Allow);
        assert_eq!(d("default", "shell", sh("touch x")), Decision::Ask);
        assert_eq!(d("default", "apply_patch", patch.clone()), Decision::Ask);

        assert_eq!(d("acceptEdits", "apply_patch", patch), Decision::Allow);
        assert_eq!(d("acceptEdits", "shell", sh("touch x")), Decision::Ask);

        assert!(matches!(d("auto", "nope", json!({})), Decision::Deny(_)));

        // an image outside: a read in auto and plan, asked where a mode asks
        let image = json!({"path": "/home/u/.cache/tern/attachments/a/s.png"});
        for (mode, want) in [("auto", Decision::Allow), ("plan", Decision::Allow), ("default", Decision::Ask), ("acceptEdits", Decision::Ask)] {
            assert_eq!(d(mode, "view_image", image.clone()), want, "{mode}");
        }
    }

    #[test]
    fn only_auto_and_bypass_run_unasked_and_an_unknown_mode_asks() {
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().join("worktrees/ann");
        let d = |mode: &str, tool: &str, input: Value| decide(data.path(), ANN, &cwd, mode, tool, &input);
        let touch = json!({"command": "touch x"});
        let patch = json!({"patch": "*** Begin Patch\n*** Add File: a.txt\n+a\n*** End Patch\n"});
        let image = json!({"path": "/home/u/.cache/tern/attachments/a/s.png"});
        for mode in ["auto", "bypassPermissions"] {
            assert_eq!(d(mode, "shell", touch.clone()), Decision::Allow, "{mode}");
            assert_eq!(d(mode, "apply_patch", patch.clone()), Decision::Allow, "{mode}");
            assert_eq!(d(mode, "view_image", image.clone()), Decision::Allow, "{mode}");
        }
        for mode in ["accept-edits", "dontAsk", "defualt", ""] {
            assert_eq!(d(mode, "shell", touch.clone()), Decision::Ask, "{mode}");
            assert_eq!(d(mode, "apply_patch", patch.clone()), Decision::Ask, "{mode}");
            assert_eq!(d(mode, "view_image", image.clone()), Decision::Ask, "{mode}");
            for command in ["cat a", "cargo run", "cargo build"] {
                assert_eq!(d(mode, "shell", json!({ "command": command })), Decision::Ask, "{mode} {command}");
            }
        }
        // the project's test run asks in neither default nor acceptEdits
        for mode in ["default", "acceptEdits"] {
            assert_eq!(d(mode, "shell", json!({"command": "cargo nextest run"})), Decision::Allow, "{mode}");
        }
    }
}
