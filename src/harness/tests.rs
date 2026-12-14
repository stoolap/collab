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
fn account_selection_accepts_native_and_legacy_models_without_changing_their_kind() {
    use sign_in::Provider;
    let account = Some(Provider::group_account());
    assert_eq!(Provider::for_model("openai/gpt-test"), account);
    assert_eq!(Provider::for_model("codex/gpt-test"), account);
    assert_eq!(Provider::for_model(&format!("{}gpt-test", crate::store::openai_migration::OLD_MODEL)), account);
    assert_eq!(Provider::for_kind(Kind::Wrapper), None);
    assert_eq!(Provider::for_model("compatible/qwen/qwen3-coder:free"), None);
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
        let (claude, openai, compatible, agy) = (k == Kind::Claude, k == Kind::OpenAi, k == Kind::Compatible, k == Kind::Antigravity);
        // tui.rs requested, context.rs, events.rs Context and Compacted,
        // delivery.rs kept_prompt, tsp/cards.rs and panels.rs cache state,
        // spend.rs openai_card
        assert_eq!(f.records_requests, openai, "{k:?} records_requests");
        // events.rs: the idle compaction before a long cache ends
        assert_eq!(f.idle_compaction, !openai && !compatible, "{k:?} idle_compaction");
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
        // agents.rs start, delivery.rs project_settings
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
        // spend.rs, delivery.rs paid_now and turn_paid_api, close_screen.rs,
        // panels.rs and tsp/members.rs routes, events.rs and commands.rs
        // quota reads
        let billing = match k {
            Kind::Claude => Billing::Login,
            Kind::OpenAi => Billing::Collab,
            Kind::Compatible => Billing::Compatible,
            Kind::Antigravity => Billing::Quota,
            Kind::Wrapper => Billing::Unknown,
        };
        assert_eq!(f.billing, billing, "{k:?} billing");
        // store.rs add_turn's kept tokens, spend.rs token rows, events.rs
        // a compaction's turn
        assert_eq!(f.turn_tokens, agy, "{k:?} turn_tokens");
        // tui.rs efforts_for and members_effort_label
        let efforts: Option<&[&str]> = match k {
            Kind::Antigravity => Some(&["low", "medium", "high", "xhigh", "default"]),
            Kind::Compatible => Some(&["default"]),
            Kind::Claude | Kind::OpenAi | Kind::Wrapper => None,
        };
        assert_eq!(f.efforts, efforts, "{k:?} efforts");
        let default_effort = match k {
            Kind::OpenAi => Some("default · OpenAI model default"),
            Kind::Compatible => Some("default · endpoint model default"),
            Kind::Antigravity => Some("default · Antigravity session default"),
            Kind::Claude | Kind::Wrapper => None,
        };
        assert_eq!(f.default_effort, default_effort, "{k:?} default_effort");
        // model_picker.rs knows_model, tui.rs models_shown
        assert_eq!(f.catalog_ids, agy, "{k:?} catalog_ids");
        // knows_model finds the program by the typed model's prefix
        assert_eq!(Kind::of(Some(&format!("{}x", f.prefix))), k, "{k:?} of its prefix");
    }
}
