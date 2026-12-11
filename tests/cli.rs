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

//! The command line's help, version and mistakes.

use std::process::Command;

/// collab run with `args`: its exit code, stdout and stderr.
fn collab(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_collab")).args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
}

#[test]
fn help_lists_the_commands_and_shows_each() {
    let (code, out, _) = collab(&["help"]);
    assert_eq!(code, 0);
    assert!(out.lines().next().is_some_and(|line| line.contains("Antigravity, Claude Code and OpenAI")), "{out}");
    for want in [
        "Run the group:",
        "  up ",
        "  serve ",
        "Work with the group:",
        "  status ",
        "  say ",
        "  read ",
        "  tasks ",
        "  screen ",
        "  retention ",
        "  update ",
        "  version ",
        "Run by collab itself:",
        "collab help COMMAND",
    ] {
        assert!(out.contains(want), "{want} missing: {out}");
    }
    assert_eq!(collab(&["--help"]).1, out);
    // a command's own: from help and from --help alike
    let (code, up, _) = collab(&["help", "up"]);
    assert!(code == 0 && up.starts_with("usage: collab [up] [DIR]") && up.contains("examples:"), "{up}");
    for want in ["Antigravity: google/gemini-4-hydrogen", "Claude Code: sonnet", "OpenAI:      openai/gpt-6.2-astra"] {
        assert!(up.contains(want), "{want} missing: {up}");
    }
    assert!(up.contains("Claude Code and OpenAI start in auto") && up.contains("Antigravity starts in default"), "{up}");
    assert_eq!(collab(&["up", "--help"]).1, up);
    assert!(collab(&["screen", "-h"]).1.starts_with("usage: collab screen"));
    assert!(collab(&["help", "doctor"]).1.starts_with("usage: collab doctor [DIR]"));
    assert!(collab(&["help", "mcp-server"]).1.starts_with("usage: collab mcp-server add NAME URL"));
}

#[test]
fn mcp_server_ignores_repository_settings_and_refuses_unattended_mutations() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    collab::mcp_config::save(&repo.path().join("mcp"), "fixture", "https://example.invalid/mcp", None, &[]).unwrap();
    let run = |args: &[&str], member: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_collab"));
        cmd.current_dir(repo.path()).env("COLLAB_HOME", home.path()).env_remove("COLLAB_MEMBER").args(args);
        if member {
            cmd.env("COLLAB_MEMBER", "fixture");
        }
        cmd.output().unwrap()
    };
    let list = run(&["mcp-server", "list"], false);
    assert!(list.status.success() && list.stdout.is_empty() && list.stderr.is_empty());
    for args in [&["mcp-server", "add", "fixture", "https://example.invalid/mcp"][..], &["mcp-server", "remove", "fixture"][..]] {
        for (member, want) in [(false, "interactive terminal"), (true, "Only the person")] {
            let out = run(args, member);
            assert_eq!(out.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&out.stderr).contains(want), "{out:?}");
        }
    }
    assert!(!home.path().join("mcp").exists());
}

#[test]
fn mcp_credentials_are_not_read_through_member_tools() {
    use serde_json::{Value, json};
    use std::{io::Write, process::Stdio};

    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let group = root.path().join("group");
    let cwd = group.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let token = "fake-local-punctuation+/~==";
    let settings = home.join("mcp");
    collab::mcp_config::save(&settings, "calendar", "https://example.invalid/mcp", Some(token), &[]).unwrap();
    let secret = settings.join("calendar.token");
    let plain = cwd.join("ordinary.token");
    std::fs::write(&plain, "normal fixture file").unwrap();
    let hook = |tool: &str, input: Value| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_collab"))
            .arg("hook")
            .arg(&group)
            .arg("bob")
            .env("COLLAB_HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let event = json!({"tool_name":tool,"tool_input":input,"cwd":cwd,"permission_mode":"auto"});
        child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(!text.contains(token));
        text
    };
    assert!(hook("Read", json!({"file_path":secret})).contains("MCP settings are private"));
    assert!(hook("Grep", json!({"path":settings,"pattern":"fixture"})).contains("MCP settings are private"));
    for item in [format!("cat '{}'", secret.display()), format!("cat < '{}'", secret.display()), format!("cp '{}' ordinary.token", secret.display())] {
        assert!(hook("Bash", json!({"command":item})).contains("MCP settings are private"), "{item}");
    }
    assert!(hook("Read", json!({"file_path":plain})).is_empty());
    assert!(hook("Bash", json!({"command":format!("cat '{}'", plain.display())})).is_empty());
}

#[test]
fn retention_apply_refuses_a_pipe_before_opening_the_database() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for args in [&["retention", "--apply"][..], &["retention", "--sessions", "--apply"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_collab")).env("COLLAB_HOME", home.path()).current_dir(repo.path()).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("requires an interactive terminal"), "{out:?}");
    }
    assert!(std::fs::read_dir(home.path()).unwrap().next().is_none());
}

#[test]
fn version_prints_it() {
    let want = format!("collab {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V", "version"] {
        assert_eq!(collab(&[flag]), (0, want.clone(), String::new()));
    }
}

#[test]
fn a_mistake_says_so_briefly() {
    // an unknown command: one line, not the whole help
    let (code, out, err) = collab(&["frobnicate"]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("\"frobnicate\"") && err.contains("collab help"), "{err}");
    let (code, _, err) = collab(&["help", "frobnicate"]);
    assert!(code == 2 && err.lines().count() == 1, "{err}");
    // wrong arguments to a command: that command's help only
    let (code, _, err) = collab(&["screen", "--width", "3"]);
    assert!(code == 2 && err.starts_with("usage: collab screen") && !err.contains("collab serve"), "{err}");
}

#[test]
fn antigravity_hook_cli_terminates_the_probe_and_refuses_another_members_edit() {
    use serde_json::{Value, json};
    use std::{io::Write, process::Stdio};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().canonicalize().unwrap();
    let cwd = data.join("worktrees/alice");
    let probe = data.join("agy-fixture");
    for path in [&cwd, &probe] {
        std::fs::create_dir_all(path).unwrap();
    }
    let run = |event: Value| -> Value {
        let mut child = Command::new(env!("CARGO_BIN_EXE_collab"))
            .arg("hook")
            .arg(&data)
            .args(["alice", "--agy"])
            .arg(&cwd)
            .arg(&probe)
            .arg("nonce-fixture")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let pre = |text| json!({"hookEventName":"PreInvocation", "cwd":cwd, "conversationId":"fixture-session", "lastUserInput":text});
    assert_eq!(run(pre("An ordinary private user message.")), json!({}));
    assert!(!probe.join("proof").exists());
    assert_eq!(run(pre("[collab] Startup hook check nonce-fixture. Do not answer or call tools."))["terminationBehavior"], "terminate");
    assert_eq!(std::fs::read_to_string(probe.join("proof")).unwrap(), "fixture-session");
    let edit = json!({"hookEventName":"PreToolUse", "cwd":cwd, "toolCall":{"name":"edit_file", "args":{"Path":"../bob/fixture.txt"}}});
    assert_eq!(run(edit)["decision"], "deny");
}

#[test]
fn a_renamed_openai_environment_variable_warns_once_without_its_value() {
    let renamed = ["COLLAB_NATIVE_URL", "COLLAB_NATIVE_TOKEN"];
    for mask in 0..4 {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_collab"));
        cmd.args(["up", "--not-an-option"]);
        for (i, (name, value)) in renamed.iter().zip(["http://secret-test-url.invalid", "secret-test-token"]).enumerate() {
            cmd.env_remove(name);
            if mask & (1 << i) != 0 {
                cmd.env(name, value);
            }
        }
        let out = cmd.output().unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        let warning = "collab: Use COLLAB_OPENAI_URL and COLLAB_OPENAI_TOKEN. Collab ignores the old names.";
        assert_eq!(err.lines().filter(|line| *line == warning).count(), usize::from(mask != 0), "{err}");
        assert!(!err.contains("secret-test"));
    }
}

#[test]
fn a_second_collab_for_a_project_says_one_already_runs() {
    use std::io::BufRead;
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let root = collab::platform::paths::canonical(repo.path()).unwrap();
    let run = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_collab"));
        c.env("COLLAB_HOME", home.path()).arg("serve").arg(&root);
        c
    };
    let mut first = run().stderr(std::process::Stdio::piped()).spawn().unwrap();
    let mut said = String::new();
    std::io::BufReader::new(first.stderr.take().unwrap()).read_line(&mut said).unwrap();
    assert!(said.starts_with("collab: serving"), "{said}");
    // the database the first holds: not stoolap's "locked by another process"
    let out = run().output().unwrap();
    first.kill().unwrap();
    first.wait().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        format!("collab: already running for {}: use that one, or leave it (/quit) and start again\n", root.display())
    );
}
