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

use super::*;

#[test]
fn harness_record_claude_ignores_invalid_preamble() {
    let (tx, rx) = std::sync::mpsc::channel();
    read(
        &b"preamble \xff\n{\"valid\":true}\n"[..],
        0,
        tx,
        |value| {
            // the output's end
            if value.is_null() {
                return vec![];
            }
            assert_eq!(value["valid"], true);
            vec![AgentEvent::Session("after-preamble".into())]
        },
        || {},
    )
    .unwrap();
    assert!(matches!(rx.try_recv(), Ok((0, AgentEvent::Session(id))) if id == "after-preamble"));
}

#[test]
fn harness_record_releases_large_buffer_after_a_valid_record() {
    use std::io::Read as _;
    let input = io::repeat(b' ').take(2 << 20).chain(&b"{\"valid\":1}\n{\"valid\":2}"[..]);
    let mut records = OutputRecords::new(input, 8 << 10, "ACP");
    assert_eq!(records.next().unwrap().unwrap()["valid"], 1);
    assert!(records.line.capacity() <= OUTPUT_RECORD_RETAIN);
    assert_eq!(records.next().unwrap().unwrap()["valid"], 2);
    assert!(records.next().unwrap().is_none());
}

#[test]
fn account_selection_accepts_native_and_legacy_models_without_changing_their_kind() {
    use crate::runtime::member::sign_in::Provider;
    let account = Some(Provider::group_account());
    assert_eq!(Provider::for_model("openai/gpt-test"), account);
    assert_eq!(Provider::for_model("codex/gpt-test"), account);
    assert_eq!(Provider::for_model(&format!("{}gpt-test", crate::model_names::OLD_MODEL)), account);
    assert_eq!(Provider::for_kind(Kind::Wrapper), None);
    assert_eq!(Provider::for_model("opus"), None);
    assert_eq!(Provider::for_model("google/gemini-test"), None);
}

#[cfg(unix)]
#[test]
fn run_command_uses_the_callers_stderr_and_checks_stop_before_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let err = dir.path().join("stderr");
    let (stdout, status) =
        run_command(Command::new("/bin/sh").args(["-c", "printf answer; printf reason >&2"]).stderr(std::fs::File::create(&err).unwrap()), &|| false)
            .unwrap()
            .unwrap();
    assert!(status.success());
    assert_eq!(stdout, b"answer");
    assert_eq!(std::fs::read(err).unwrap(), b"reason");
    assert!(run_command(&mut Command::new("/no-run-command-test-binary"), &|| true).unwrap().is_none());
}

/// Each `Features` field the screen, the runtime and the store read in
/// place of a program's name decides for each program what the check of
/// that name decided before.
#[test]
fn each_capability_decides_as_the_program_check_did() {
    for k in Kind::ALL {
        let f = k.features();
        let (claude, openai, agy, others) = (k == Kind::Claude, k == Kind::OpenAi, k == Kind::Antigravity, k == Kind::Others);
        // tui.rs requested, context.rs, events.rs Context and Compacted,
        // delivery/cost.rs kept_prompt, tsp/cards.rs and panels.rs cache state,
        // spend.rs openai_card
        assert_eq!(f.records_requests, openai, "{k:?} records_requests");
        // events.rs: the idle compaction before a long cache ends; an
        // endpoint's cache is not known
        assert_eq!(f.idle_compaction, !openai && !others, "{k:?} idle_compaction");
        // events.rs ToolUse: the plan_mode call's reply sets plan mode
        assert_eq!(f.plan_mode_tool && f.plan_marker.is_none(), f.plan_mode_tool && !agy, "{k:?} plan_mode call");
        // agents.rs: the planning file kept, restored and told on resume
        assert_eq!(f.plan_marker.is_some(), agy, "{k:?} plan_marker");
        if agy {
            assert_eq!(f.plan_marker, Some(antigravity::PLAN_NOTE));
        }
        // agents.rs mode, model_picker.rs hint
        assert_eq!(f.mode.is_some(), agy, "{k:?} mode");
        for mode in ["default", "plan", "acceptEdits", "auto", "bypassPermissions"] {
            let mapped = f.mode.map_or(mode, |m| m(mode));
            assert_eq!(mapped, if agy { antigravity::mode(mode) } else { mode }, "{k:?} mode {mode}");
        }
        // agents.rs set_model
        assert_eq!(f.bare_model, agy, "{k:?} bare_model");
        // events.rs TurnEnd and Compacted
        assert_eq!(f.prompt_attested, !agy, "{k:?} prompt_attested");
        // agents.rs interrupt, events.rs Exited
        assert_eq!(f.stop_ends_start, agy, "{k:?} stop_ends_start");
        // agents.rs start, delivery/tell.rs project_settings
        assert_eq!(f.trust_blocks_start, agy, "{k:?} trust_blocks_start");
        // events.rs Exited while resuming
        assert_eq!(f.lost_session.is_some(), claude, "{k:?} lost_session");
        if claude {
            assert_eq!(f.lost_session, Some("No conversation found"));
        }
        // events.rs Session and Init
        assert_eq!(f.mcp_news == McpNews::OnSession, agy, "{k:?} mcp_news on session");
        assert_eq!(f.mcp_news == McpNews::OnInit, claude, "{k:?} mcp_news on init");
        // events.rs Move Lines ask
        assert_eq!(f.move_lines_asks, claude, "{k:?} move_lines_asks");
        // panels.rs answers
        assert_eq!(f.always_allow, !agy, "{k:?} always_allow");
        // spend.rs, delivery/cost.rs paid_now and turn_paid_api,
        // close_screen.rs, panels.rs and tsp/members.rs routes, events.rs and commands.rs
        // quota reads
        let billing = match k {
            Kind::Claude => Billing::Login,
            Kind::OpenAi => Billing::Collab,
            Kind::Antigravity => Billing::Quota,
            Kind::Wrapper | Kind::Others => Billing::Unknown,
        };
        assert_eq!(f.billing, billing, "{k:?} billing");
        // store.rs add_turn's kept tokens, spend.rs token rows, events.rs
        // a compaction's turn
        assert_eq!(f.turn_tokens, agy, "{k:?} turn_tokens");
        // events.rs Session's read, delivery/cost.rs keep_turn, spend.rs rows
        assert_eq!(f.turns_usage, others, "{k:?} turns_usage");
        // tui.rs efforts_for and members_effort_label
        let efforts: Option<&[&str]> = match k {
            Kind::Antigravity => Some(&["low", "medium", "high", "xhigh", "default"]),
            Kind::Others => Some(&["default"]),
            _ => None,
        };
        assert_eq!(f.efforts, efforts, "{k:?} efforts");
        let default_effort = match k {
            Kind::OpenAi => Some("default · OpenAI model default"),
            Kind::Antigravity => Some("default · Antigravity session default"),
            Kind::Others => Some("default"),
            Kind::Claude | Kind::Wrapper => None,
        };
        assert_eq!(f.default_effort, default_effort, "{k:?} default_effort");
        // model_picker.rs knows_model, tui.rs models_shown
        assert_eq!(f.catalog_ids, agy, "{k:?} catalog_ids");
        // knows_model finds the program by the typed model's prefix
        assert_eq!(Kind::of(Some(&format!("{}x", f.prefix))), k, "{k:?} of its prefix");
    }
}

#[test]
fn a_member_builds_under_build_dir_unless_its_own_or_collab_s_environment_names_a_target() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let base = tempfile::tempdir().unwrap();
    // no setting: nothing is given, the worktree's target as before
    assert_eq!(member_target(data, "ann", &[], false), None);
    std::fs::write(data.join(crate::platform::scratch::BUILD_FILE), base.path().to_str().unwrap()).unwrap();
    let root = crate::platform::scratch::build_root(data).unwrap().unwrap();
    let ann = root.join("ann").join("target");
    assert_eq!(member_target(data, "ann", &[], false), Some(ann.clone()));
    assert!(root.join("ann").is_dir());
    // collab's own CARGO_TARGET_DIR is left to the member
    assert_eq!(member_target(data, "ann", &[], true), None);
    // the member's env file wins, for a process and a native shell alike
    std::fs::create_dir(data.join("env")).unwrap();
    std::fs::write(data.join("env").join("ann"), "CARGO_TARGET_DIR=/elsewhere\n").unwrap();
    let vars = vars_in(data, "ann");
    assert_eq!(member_target(data, "ann", &vars, false), None);
    assert_eq!(vars, [(TARGET_VAR.to_owned(), "/elsewhere".to_owned())]);
    // another member keeps its own directory
    assert_eq!(member_target(data, "bob", &[], false), Some(root.join("bob").join("target")));
    assert_ne!(ann, root.join("bob").join("target"));
}

/// The hook runs the CLI given at start, with no `collab` on PATH and with
/// an old one on it.
#[cfg(unix)]
#[test]
fn a_hook_runs_the_given_cli_whatever_path_holds() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let script = |dir: &str, said: &str| {
        let dir = root.path().join(dir);
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("collab");
        std::fs::write(&file, format!("#!/bin/sh\necho {said}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    };
    let given = script("bundle", "given").join("collab");
    let old = script("old", "old");
    let hook = hook_command(&given, root.path(), "ann");
    for path in [root.path().join("empty"), old] {
        let out = Command::new("/bin/sh").arg("-c").arg(&hook).env("PATH", &path).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "given\n", "PATH={}", path.display());
    }
}
