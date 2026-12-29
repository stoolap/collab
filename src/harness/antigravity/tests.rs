#[cfg(unix)]
use std::{
    io::{BufRead, Write},
    path::PathBuf,
    sync::mpsc,
    time::Duration,
};

use super::*;
use crate::harness::Kind;
#[cfg(unix)]
use crate::harness::{Answer, Turn};
#[cfg(unix)]
use crate::platform::paths::Paths;
use crate::runtime::member::permissions;

#[cfg(unix)]
const WAIT: Duration = Duration::from_secs(10);
#[cfg(unix)]
const TURN: Turn = Turn { model: None, effort: None, planning: false, suggest: None };
#[cfg(unix)]
const SESSION: &str = "session-fixture";
/// The session a moved member goes on in.
#[cfg(unix)]
const REOPENED: &str = "session-reopened";

#[cfg(unix)]
const READ_PERMISSION: &str = include_str!("../../../tests/fixtures/agy-read-permission.json");

fn rule_call(cwd: &Path, tool: &str, args: Value) -> Value {
    json!({"hookEventName":"PreToolUse", "cwd":cwd, "toolCall":{"name":tool,"args":args}})
}

#[test]
fn an_antigravity_member_s_brief_names_only_what_it_can_call() {
    use crate::runtime::mcp::tests::{check_managed_workflow, check_workflow};
    check_workflow(|name| brief(name, false), "8ee44c01d13b76586682ca57ff7eecab4af9fca1a503f1d1ab2201fbe9ca7f5e");
    let b = check_managed_workflow(|name| brief(name, true), "80cb0252b5701db825586edf265ef22a2e4423004f0ce3bd44133d7f0b4ddc3c");
    for gone in ["EnterPlanMode", "ExitPlanMode", "Edit and Write", "Claude Code agents", "move_lines", "COLLAB_TOOLS", "call `wait`"] {
        assert!(!b.contains(gone), "{gone}");
    }
    for kept in [
        "You are @ann,",
        "Change files with edit_file and write_file,",
        "Call `plan_mode`",
        "`post` kind `plan`",
        "end your turn: collab sends you",
        "- Work for later",
    ] {
        assert!(b.contains(kept), "{kept}");
    }
    for tool in [tools::EDIT, tools::WRITE] {
        assert!(tools::policy(tool).is_some_and(|p| matches!(p, tools::Policy::Change(_))), "{tool}");
    }
}

#[test]
fn antigravity_policy_checks_the_same_write_and_command_on_both_paths() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    let hook = |call: &Value| super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &call.to_string());
    for (tool, args, action) in [
        ("write_file", json!({"Path":"mine.txt","Content":"a"}), "allow"),
        ("edit_file", json!({"Path":"../bob/a.txt"}), "deny"),
        ("write_file", json!({"Path":"../../check","Content":"x"}), "force_ask"),
        ("write_file", json!({"Content":"no path"}), "deny"),
        ("run_command", json!({"CommandLine":"echo x > a.txt"}), "deny"),
        ("run_command", json!({"CommandLine":"git status", "Cwd":22}), "deny"),
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"board","Arguments":{}}), "allow"),
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"ask","Arguments":{}}), "allow"),
        ("call_mcp_tool", json!({"ServerName":"outside","ToolName":"board","Arguments":{}}), "force_ask"),
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"move_lines","Arguments":{}}), "deny"),
        ("invoke_subagent", json!({"Prompt":"work", "Role":"writer"}), "deny"),
        ("run_workflow", json!({}), "deny"),
        ("swarm", json!({}), "deny"),
    ] {
        let call = rule_call(&cwd, tool, args);
        assert_eq!(hook(&call)["decision"], action, "{tool}");
        let decision = hooks::permission(data, "alice", &cwd, false, false, &call["toolCall"]);
        assert!(
            matches!(
                (action, decision),
                ("allow", acp::Permission::AllowOnce | acp::Permission::Ask) | ("deny", acp::Permission::Deny) | ("force_ask", acp::Permission::AskRule(_))
            ),
            "{tool}"
        );
    }
    let mut call = rule_call(&cwd, "write_file", json!({"Path":"mine.txt"}));
    call["toolCall"]["rawInput"] = json!({"Path":"../bob/a.txt"});
    assert_eq!(hook(&call)["decision"], "deny");
    assert!(matches!(hooks::permission(data, "alice", &cwd, false, false, &call["toolCall"]), acp::Permission::Deny));
    assert_eq!(Kind::of(Some("google/gemini")), Kind::Antigravity);
}

#[test]
fn an_acp_personal_tool_uses_only_the_server_card() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    let member = "alice";
    let call = |tool: &str| json!({"name":"call_mcp_tool","args":{"ServerName":"collab","ToolName":tool,"Arguments":{}}});
    let allowed = |tool: &str, edits| matches!(hooks::permission(data, member, &cwd, edits, false, &call(tool)), acp::Permission::AllowOnce);
    let denied = |tool: &str| matches!(hooks::permission(data, member, &cwd, false, false, &call(tool)), acp::Permission::Deny);
    assert!(matches!(hooks::permission(data, member, &cwd, false, true, &call("docs__echo")), acp::Permission::Deny));
    for edits in [false, true] {
        assert!(allowed("docs__echo", edits));
        assert!(allowed("board", edits));
    }
    assert!(denied("move_lines"));
    let plan = crate::platform::paths::planning_file(data, member);
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(plan, "").unwrap();
    assert!(denied("docs__echo"));
    assert!(denied("move_lines"));
    assert!(allowed("board", false));
}

#[test]
fn antigravity_read_file_checks_the_group_rule_in_both_layers() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.join(crate::rules::FILE), r#"Read | "file_path":"blocked.txt" | Do not read this file"#).unwrap();
    // agy keeps the collab tools' schemas in its profile: the member reads
    // one before its first call, and that read opens no card
    let schema = data.join("home/.gemini/antigravity-cli/mcp/collab/post.json");
    for (path, allowed) in [("src/lib.rs", true), ("blocked.txt", false), (schema.to_str().unwrap(), true)] {
        let args = json!({"Path": path});
        let event = rule_call(&cwd, "read_file", args.clone());
        let output = super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &event.to_string());
        assert_eq!(output["decision"], if allowed { "allow" } else { "deny" }, "{path}");
        let call = json!({"name":"read_file", "rawInput":args});
        let permission = hooks::permission(data, "alice", &cwd, false, false, &call);
        assert!(matches!((allowed, permission), (true, acp::Permission::AllowOnce) | (false, acp::Permission::Deny)), "{path}");
    }
    let permit = |call| hooks::permission(data, "alice", &cwd, false, false, &call);
    assert!(matches!(permit(json!({"name":"read_file", "title":"File ok.txt", "rawInput":{}})), acp::Permission::Deny));
    assert!(matches!(permit(json!({"name":"read_file", "args":{"Path":"blocked.txt"}, "rawInput":{"Path":"ok.txt"}})), acp::Permission::Deny));
    assert!(matches!(permit(json!({"name":"list_directory", "rawInput":{"DirectoryPath":"."}})), acp::Permission::Ask));
    let unknown = rule_call(&cwd, "unrecorded_tool", json!({"Path":"ok.txt"}));
    assert!(matches!(permit(unknown["toolCall"].clone()), acp::Permission::Ask));
    assert_eq!(super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &unknown.to_string())["decision"], "deny");
}

#[test]
fn recorded_antigravity_tools_have_a_policy_and_a_heading() {
    use crate::agents::summary;
    use acp::Permission;

    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    // Field names and shapes from agy's PreToolUse and ACP frames, with fixture values.
    let cases = [
        ("read_file", json!({"Path":"src/lib.rs","StartLine":3,"EndLine":18}), "read_file src/lib.rs:3-18", "allow", "once"),
        ("write_file", json!({"Path":"fixture.txt","Content":"body"}), "write_file fixture.txt", "allow", "ask"),
        ("edit_file", json!({"Path":"fixture.txt","Target":"one","Replacement":"two"}), "edit_file fixture.txt", "allow", "ask"),
        ("run_command", json!({"CommandLine":"git status","WaitMsBeforeAsync":1,"toolSummary":"fixture"}), "run_command git status", "allow", "group"),
        ("manage_task", json!({"Action":"list"}), "manage_task list", "deny", "deny"),
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"read","Arguments":{}}), "read", "allow", "once"),
        ("call_mcp_tool", json!({"ServerName":"fixture","ToolName":"board","Arguments":{}}), "call_mcp_tool fixture board", "force_ask", "rule"),
        ("list_resources", json!({"ServerName":"collab"}), "list_resources collab", "allow", "once"),
        ("list_resources", json!({"ServerName":"fixture"}), "list_resources fixture", "force_ask", "rule"),
        ("read_resource", json!({"ServerName":"collab","Uri":"fixture://example"}), "read_resource collab fixture://example", "allow", "once"),
        ("read_resource", json!({"ServerName":"fixture","Uri":"fixture://example"}), "read_resource fixture fixture://example", "force_ask", "rule"),
        ("update_steps", json!({"steps":[{"title":"Fixture","status":"in_progress"}]}), "update_steps Fixture", "allow", "once"),
        ("search_web", json!({"query":"fixture example"}), "search_web fixture example", "allow", "once"),
        ("ask_question", json!({"questions":[{"question":"Fixture","options":["A","B"],"is_multi_select":false}]}), "ask_question", "deny", "deny"),
        ("schedule", json!({"Prompt":"fixture","DurationSeconds":600}), "schedule", "deny", "deny"),
        ("define_subagent", json!({"Name":"fixture","Description":"fixture","SystemPrompt":"fixture"}), "define_subagent fixture", "deny", "deny"),
        ("invoke_subagent", json!({"TypeName":"fixture","Role":"writer","Prompt":"fixture"}), "invoke_subagent fixture", "deny", "deny"),
        ("manage_subagents", json!({"Action":"list"}), "manage_subagents list", "deny", "deny"),
        ("send_message", json!({"Recipient":"fixture","Message":"body"}), "send_message fixture", "deny", "deny"),
        ("run_workflow", json!({"Description":"fixture","Script":"true"}), "run_workflow fixture", "deny", "deny"),
        ("swarm", json!({"action":"status"}), "swarm status", "deny", "deny"),
    ];
    for (name, args, heading, hook, acp) in cases {
        assert_eq!(summary(name, &args, &cwd), heading);
        let call = rule_call(&cwd, name, args);
        let actual = super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &call.to_string());
        assert_eq!(actual["decision"], hook, "{name}");
        if hook == "deny" {
            assert!(!actual["reason"].as_str().unwrap_or_default().is_empty(), "{name}");
        }
        let actual = match hooks::permission(data, "alice", &cwd, false, false, &call["toolCall"]) {
            Permission::AllowOnce => "once",
            Permission::Ask => "ask",
            Permission::AskGroupCommands => "group",
            Permission::AskRule(_) => "rule",
            Permission::Deny => "deny",
        };
        assert_eq!(actual, acp, "{name}");
    }
}

#[test]
fn own_tree_writes_pass_without_a_card_when_the_mode_allows_edits() {
    use acp::Permission;

    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(data.join("worktrees/bob")).unwrap();
    std::fs::write(data.join(crate::rules::FILE), "Write | blocked.txt | Do not write this file\nEdit | blocked.txt | Do not edit this file\n").unwrap();
    let kind = |edits, tool: &str, path: &str| match hooks::permission(
        data,
        "alice",
        &cwd,
        edits,
        false,
        &json!({"name":tool, "rawInput":{"Path":path, "Content":"x"}}),
    ) {
        Permission::AllowOnce => "once",
        Permission::Ask => "card",
        Permission::AskRule(_) => "rule",
        Permission::AskGroupCommands => "group",
        Permission::Deny => "deny",
    };
    for tool in ["write_file", "edit_file"] {
        assert_eq!(kind(true, tool, "src/fixture.rs"), "once", "{tool}");
        assert_eq!(kind(false, tool, "src/fixture.rs"), "card", "{tool}");
        for (path, want) in [
            ("blocked.txt", "deny"),
            ("../bob/fixture.txt", "deny"),
            ("../../main/fixture.txt", "deny"),
            ("/tmp/fixture.txt", "deny"),
            ("../../check", "rule"),
            ("../../allowed", "rule"),
        ] {
            assert_eq!((kind(true, tool, path), kind(false, tool, path)), (want, want), "{tool} {path}");
        }
    }
    let plan = crate::platform::paths::planning_file(data, "alice");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(&plan, "").unwrap();
    assert_eq!(kind(true, "write_file", "src/fixture.rs"), "deny");
}

/// One ACP permission decision for an own-tree `edit_file`, per call:
/// `N=200000 cargo test --release --lib permission_cost -- --ignored --nocapture`.
#[test]
#[ignore]
fn permission_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(10_000);
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    let call = json!({"name":"edit_file", "rawInput":{"Path":"src/fixture.rs", "Target":"one", "Replacement":"two"}});
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(hooks::permission(data, "alice", &cwd, true, false, std::hint::black_box(&call)));
    }
    let ns = start.elapsed().as_nanos() / u128::from(n.max(1));
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("permission_cost: {ns} ns, {allocs} allocations, {bytes} B per call");
}

#[test]
fn newly_automatic_tools_respect_explicit_denials_and_require_recorded_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(
        data.join(crate::rules::FILE),
        "WebSearch | common query | Do not send this query\nsearch_web | native query | Do not send this query\nupdate_steps | private title | Do not show this step\nread_resource | fixture://private | Do not open this resource\n",
    )
    .unwrap();
    for (name, args) in [
        ("search_web", json!({"query":"common query"})),
        ("search_web", json!({"query":"native query"})),
        ("search_web", json!({"query":42})),
        ("update_steps", json!({"steps":[{"title":"private title","status":"pending"}]})),
        ("update_steps", json!({"steps":"not a list"})),
        ("list_resources", json!({})),
        ("read_resource", json!({"ServerName":"collab","Uri":"fixture://private"})),
        ("read_resource", json!({"ServerName":"collab"})),
    ] {
        let call = rule_call(&cwd, name, args);
        let actual = super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &call.to_string());
        assert_eq!(actual["decision"], "deny", "{call}");
        assert!(matches!(hooks::permission(data, "alice", &cwd, false, false, &call["toolCall"]), acp::Permission::Deny), "{call}");
    }
}

#[test]
fn the_rules_judge_the_command_of_a_collab_verify() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.join(crate::rules::FILE), "Bash | npm publish | blocked by the group\n").unwrap();
    for (command, denied) in [("collab verify -- npm publish", true), ("collab verify -- npm test", false)] {
        let call = rule_call(&cwd, "run_command", json!({"CommandLine":command}));
        let hook = super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &call.to_string());
        assert_eq!(hook["decision"] == "deny", denied, "{hook}");
        assert_eq!(hook.to_string().contains("blocked by the group"), denied, "{hook}");
        let asked = hooks::permission(data, "alice", &cwd, false, false, &call["toolCall"]);
        assert_eq!(matches!(asked, acp::Permission::Deny), denied, "{command}");
    }
}

#[test]
fn antigravity_auto_reads_only_plain_commands_in_the_member_root() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(data.join("worktrees/bob")).unwrap();
    let permit = |command| hooks::permission(data, "alice", &cwd, false, false, &json!({"name":"run_command", "rawInput":{"CommandLine":command}}));
    for command in ["ls -la && pwd", "ls", "pwd"] {
        assert!(matches!(permit(command), acp::Permission::AllowOnce), "{command}");
    }
    for command in [
        "git diff --ext-diff",
        "git show --textconv",
        "git --paginate log",
        "git -c core.fsmonitor=helper status",
        "git -C ../bob status",
        "ls -la && git status && git log -n 5 --oneline",
        "git diff",
        "git diff --cached --no-ext-diff --no-textconv",
        "git diff --no-ext-diff --no-textconv",
        "git show --no-ext-diff --no-textconv",
        "git log -n 5 --oneline",
        "git add file",
        "ls\npwd",
        "ls; pwd",
        "ls && ",
        "ls $WORDS",
        "./ls",
    ] {
        assert!(matches!(permit(command), acp::Permission::AskGroupCommands), "{command}");
    }
    let other_dir =
        |command| hooks::permission(data, "alice", &cwd, false, false, &json!({"name":"run_command", "rawInput":{"CommandLine":command, "Cwd":"../bob"}}));
    assert!(matches!(other_dir("ls"), acp::Permission::AskGroupCommands));
    assert!(matches!(other_dir("echo x > a.txt"), acp::Permission::Deny));
    std::fs::write(data.join(crate::rules::FILE), "Bash | pwd | Do not use pwd\n").unwrap();
    assert!(matches!(permit("ls && pwd"), acp::Permission::Deny));
}

#[test]
fn acp_code_map_passes_the_shell_permission() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    let permit = |command| hooks::permission(data, "alice", &cwd, false, false, &json!({"name":"run_command", "rawInput":{"CommandLine":command}}));
    assert!(matches!(permit("collab code 'src/file with spaces.rs:pick'"), acp::Permission::AllowOnce));
    assert!(!matches!(permit("collab code pick && cargo build"), acp::Permission::AllowOnce));
}

/// A member started with `--permission-mode plan` has no plan file: the
/// mode alone holds it in plan, in both layers, with the group's commands
/// approved too.
#[test]
fn a_member_started_in_plan_mode_is_planning_without_a_plan_file() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = crate::platform::paths::Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let data = &paths.data;
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    permissions::allow_antigravity_commands(&paths).unwrap();
    let build = rule_call(&cwd, "run_command", json!({"CommandLine":"cargo build"}));
    let write = rule_call(&cwd, "write_file", json!({"Path":"src/fixture.rs", "Content":"x"}));
    let read = rule_call(&cwd, "run_command", json!({"CommandLine":"git status"}));
    for (event, planned) in [(&build, "deny"), (&write, "deny"), (&read, "allow")] {
        let permission = hooks::permission(data, "alice", &cwd, true, true, &event["toolCall"]);
        let want = if planned == "deny" { acp::Permission::Deny } else { acp::Permission::AllowOnce };
        assert_eq!(std::mem::discriminant(&permission), std::mem::discriminant(&want), "{event}");
        assert_eq!(super::plan_hook(data, "alice", &cwd, Path::new("unused"), "unused", &event.to_string())["decision"], planned, "{event}");
    }
    // out of plan mode the same calls run
    assert!(matches!(hooks::permission(data, "alice", &cwd, true, false, &build["toolCall"]), acp::Permission::AllowOnce));
    assert_eq!(super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &build.to_string())["decision"], "allow");
    // each start writes its hook file new: --plan only in plan mode
    let exe = std::env::current_exe().unwrap();
    let command = |plan| {
        let files = hooks::HookFiles::install(data, "alice", &cwd, &exe, plan).unwrap();
        let config: Value = serde_json::from_slice(&std::fs::read(files.workspace.join(".agents/hooks.json")).unwrap()).unwrap();
        config["collab"]["PreToolUse"][0]["hooks"][0]["command"].as_str().unwrap().to_owned()
    };
    assert!(command(true).trim_end_matches(['\'', '"']).ends_with("--plan"));
    assert!(!command(false).contains("--plan"));
}

#[test]
fn group_command_approval_leaves_both_rules_layers_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = crate::platform::paths::Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let data = &paths.data;
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    std::fs::create_dir_all(data.join("worktrees/bob")).unwrap();
    permissions::allow_antigravity_commands(&paths).unwrap();
    let saved = data.join(permissions::ALLOWED);
    let keep = std::fs::read_to_string(&saved).unwrap();
    let call = |tool, args| rule_call(&cwd, tool, args);
    let hook = |event: &Value| super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &event.to_string());
    let permission = |event: &Value| hooks::permission(data, "alice", &cwd, false, false, &event["toolCall"]);
    for name in ["write_file", "edit_file"] {
        let event = call(name, json!({"Path":"../../allowed", "Content":"collab:antigravity:run_command"}));
        assert_eq!(hook(&event)["decision"], "force_ask");
        assert!(matches!(permission(&event), acp::Permission::AskRule(_)));
    }
    for command in ["echo x > ../bob/a.txt", "echo collab:antigravity:run_command >> ../../allowed"] {
        let event = call("run_command", json!({"CommandLine":command}));
        assert_eq!(hook(&event)["decision"], "deny");
        assert!(matches!(permission(&event), acp::Permission::Deny));
    }
    // ../.. reaches the data directory from the member's tree. Resolving
    // it again would check an unrelated path outside collab's data.
    let relative = call("run_command", json!({"Cwd":"../..", "CommandLine":"cp fixture.txt allowed"}));
    assert_eq!(hook(&relative)["decision"], "deny");
    assert!(matches!(permission(&relative), acp::Permission::Deny));
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), keep);
    assert!(matches!(
        crate::rules::verdict(data, Some("alice"), "Edit", &json!({"file_path":"../../allowed"}), &cwd, false, false),
        Some(crate::rules::Verdict::Ask(_))
    ));
    let command = call("run_command", json!({"CommandLine":"git status"}));
    assert!(matches!(permission(&command), acp::Permission::AllowOnce));
    for value in [json!(true), json!("false")] {
        let daemon = call("run_command", json!({"CommandLine":"pwd", "IsDaemon":value}));
        assert_eq!(hook(&daemon)["decision"], "deny");
        assert!(matches!(permission(&daemon), acp::Permission::Deny));
    }
    let in_src = call("run_command", json!({"Cwd":"src", "CommandLine":"git status"}));
    assert!(matches!(permission(&in_src), acp::Permission::AllowOnce));
    std::fs::write(data.join(crate::rules::FILE), "Bash | git status | Do not use git status\n").unwrap();
    assert_eq!(hook(&in_src)["decision"], "deny");
    assert!(matches!(permission(&in_src), acp::Permission::Deny));
    assert!(matches!(permission(&command), acp::Permission::Deny));
    std::fs::remove_file(data.join(crate::rules::FILE)).unwrap();
    let plan = crate::platform::paths::planning_file(data, "alice");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(&plan, "").unwrap();
    let write = call("run_command", json!({"CommandLine":"touch planned.txt"}));
    assert!(matches!(permission(&write), acp::Permission::Deny));
    assert_eq!(hook(&write)["decision"], "deny");
    for line in ["python3 -c'print(1)' /tmp/x", "python3 /tmp/../repo/x.py", "GIT_SSH_COMMAND=x git ls-remote origin"] {
        let code = call("run_command", json!({ "CommandLine": line }));
        assert!(matches!(permission(&code), acp::Permission::Deny), "{line}");
    }
    std::fs::remove_file(&plan).unwrap();
    std::fs::write(&saved, "Read\n").unwrap();
    assert!(matches!(permission(&command), acp::Permission::AskGroupCommands));
}

#[cfg(unix)]
fn read(input: &mut impl BufRead) -> Value {
    let mut line = String::new();
    assert_ne!(input.read_line(&mut line).unwrap(), 0, "missing ACP request");
    serde_json::from_str(&line).unwrap()
}

#[cfg(unix)]
fn put(out: &mut impl Write, value: Value) {
    writeln!(out, "{value}").unwrap();
    out.flush().unwrap();
}

#[test]
fn a_conversation_keeps_the_tool_set_it_began_with() {
    for (suffix, set) in TOOL_SETS {
        assert_eq!(tool_set(Some(&format!("Fixture prompt.{suffix}"))), Some((suffix, set)));
    }
    assert_eq!(tool_set(Some("Fixture prompt.")), None);
    assert_eq!(tool_set(None).unwrap().1, expected_new_tool_set());
}

fn expected_new_tool_set() -> Query {
    // site approval and messages to another project have the same systems
    match (crate::browser::available(), crate::platform::browser::SITE_SUPPORTED) {
        (false, true) => Query::QuickOutside,
        (true, true) => Query::InteractSiteOutside,
        (false, false) => Query::Quick,
        (true, false) => Query::Interact,
    }
}

#[cfg(unix)]
#[test]
fn antigravity_fake_agent() {
    use std::os::unix::fs::PermissionsExt;

    let Ok(case) = std::env::var("COLLAB_TEST_AGY_CASE") else { return };
    assert_eq!(std::env::var("COLLAB_MEMBER").unwrap(), "alice");
    let marker = PathBuf::from(std::env::var_os("COLLAB_TEST_AGY_MARKER").unwrap());
    let mut r = io::stdin().lock();
    let mut w = io::stdout().lock();
    let reply = |w: &mut _, request: &Value, result| put(w, json!({"jsonrpc":"2.0", "id":request["id"], "result":result}));
    let init = read(&mut r);
    assert_eq!(init["method"], "initialize");
    if matches!(case.as_str(), "missing" | "wrong" | "refuse-load" | "no-extension" | "no-id" | "moved-twice" | "moved-mismatch") {
        wait_for_sent(&marker);
    }
    let mut caps =
        json!({"loadSession":true, "sessionCapabilities":{"additionalDirectories":{}, "fork":{}}, "_meta":{"antigravity":{"systemPrompt":{"append":true}}}});
    if case == "moved-no-fork" {
        caps["sessionCapabilities"]["fork"] = Value::Null;
    }
    if case == "no-extension" {
        caps["_meta"] = Value::Null;
        std::fs::write(&marker, b"extension missing").unwrap();
    }
    reply(&mut w, &init, json!({"protocolVersion":1, "agentCapabilities":caps}));
    if case == "no-extension" {
        wait_for_close(&mut r);
        return;
    }
    let open = read(&mut r);
    let load = matches!(case.as_str(), "load" | "refuse-load" | "kept-commands" | "plan-resumed") || case.starts_with("moved");
    assert_eq!(open["method"], if load { "session/load" } else { "session/new" });
    let p = &open["params"];
    if load {
        assert_eq!(p["sessionId"], SESSION);
    }
    assert_eq!(p["mcpServers"][0]["name"], "collab");
    assert_eq!(p["mcpServers"][0]["args"][0], "mcp");
    assert_eq!(p["mcpServers"][0]["args"][3], "--acp");
    let new_flag = format!("--{}", expected_new_tool_set().name());
    assert_eq!(p["mcpServers"][0]["args"][4] == new_flag, !load);
    let system = p["_meta"]["antigravity"]["systemPrompt"]["append"].as_str().unwrap();
    assert!(system.ends_with("Fixture member place.") && system.contains("Change files with edit_file and write_file,"));
    assert_eq!(system.contains(crate::runtime::mcp::PERSONAL_COMMAND), !load);
    let cwd = Path::new(p["cwd"].as_str().unwrap());
    let workspace = Path::new(p["additionalDirectories"][0].as_str().unwrap());
    let receipt = workspace.parent().unwrap();
    let data = receipt.parent().unwrap();
    let config = workspace.join(".agents/hooks.json");
    let hook: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    assert_eq!(hook["collab"]["PreInvocation"][0]["type"], "command");
    assert_eq!(hook["collab"]["PreToolUse"][0]["matcher"], "*");
    assert_eq!(std::fs::metadata(config).unwrap().permissions().mode() & 0o777, 0o400);
    assert_eq!(std::fs::metadata(workspace).unwrap().permissions().mode() & 0o777, 0o500);
    if case == "new" {
        assert_eq!(std::fs::read(cwd.join(".agents/hooks.json")).unwrap(), b"{}");
    }
    if case == "refuse-load" {
        std::fs::write(&marker, b"load rejected").unwrap();
        put(&mut w, json!({"jsonrpc":"2.0", "id":open["id"], "error":{"code":-32602,"message":"load refused"}}));
        wait_for_close(&mut r);
        return;
    }
    // a moved session's effort default is the old session's only
    let old_default = json!({"configOptions":[{"id":"thought_level", "currentValue":"medium"}]});
    reply(
        &mut w,
        &open,
        if case.starts_with("moved") {
            old_default
        } else if load {
            json!({})
        } else {
            json!({"sessionId":SESSION, "configOptions":[{"id":"thought_level", "currentValue":"medium"}]})
        },
    );
    let probe = read(&mut r);
    let prompt = probe["params"]["prompt"][0]["text"].as_str().unwrap();
    let key = prompt.strip_prefix("[collab] Startup hook check ").unwrap().split('.').next().unwrap();
    assert_eq!(key.len(), 32);
    let verified = |id| {
        let event = json!({"hookEventName":"PreInvocation", "cwd":cwd, "conversationId":id, "lastUserInput":prompt});
        let out = super::hook(data, "alice", cwd, receipt, key, &event.to_string());
        assert_eq!(out["terminationBehavior"], "terminate");
    };
    if case.starts_with("moved") {
        return moved_agent(&case, &marker, &mut r, &mut w, (&open, &probe), (data, cwd, receipt, key));
    }
    let refused = matches!(case.as_str(), "missing" | "wrong" | "no-id");
    match case.as_str() {
        "stop" => {
            std::fs::write(&marker, b"pending").unwrap();
            wait_for_close(&mut r);
            return;
        }
        "missing" => (),
        "wrong" => verified("wrong-session"),
        "no-id" => {
            let event = json!({"hookEventName":"PreInvocation", "cwd":cwd, "lastUserInput":prompt});
            assert_eq!(super::hook(data, "alice", cwd, receipt, key, &event.to_string())["terminationBehavior"], "terminate");
        }
        _ => verified(SESSION),
    }
    put(
        &mut w,
        json!({"jsonrpc":"2.0","method":"session/update", "params":{"sessionId":SESSION,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"private probe"}}}}),
    );
    std::fs::write(&marker, if refused { b"probe refused".as_slice() } else { b"probe checked".as_slice() }).unwrap();
    reply(&mut w, &probe, json!({"stopReason":"end_turn"}));
    if refused {
        wait_for_close(&mut r);
        return;
    }
    let mode = read(&mut r);
    assert_eq!(mode["method"], "session/set_mode");
    let initial = match case.as_str() {
        "accept-edits" | "plan-live" => "accept-edits",
        "plan-resumed" => "plan",
        _ => "default",
    };
    assert_eq!(mode["params"]["modeId"], initial);
    reply(&mut w, &mode, json!({}));
    if case.starts_with("plan-") {
        if case != "plan-resumed" {
            let turn = read(&mut r);
            assert_eq!(turn["params"]["prompt"][0]["text"], "start without a plan");
            reply(&mut w, &turn, json!({"stopReason":"end_turn"}));
            let mode = read(&mut r);
            assert_eq!(mode["method"], "session/set_mode");
            assert_eq!(mode["params"]["modeId"], "plan");
            if case == "plan-refused" {
                std::fs::write(&marker, "plan refused").unwrap();
                wait_for_sent(&marker);
                put(&mut w, json!({"jsonrpc":"2.0", "id":mode["id"], "error":{"code":-32602,"message":"plan mode refused"}}));
                wait_for_close(&mut r);
                return;
            }
            if case == "plan-stopped" {
                std::fs::write(&marker, "waiting for mode").unwrap();
                wait_for_close(&mut r);
                return;
            }
            reply(&mut w, &mode, json!({}));
        }
        let turn = read(&mut r);
        assert_eq!(turn["params"]["prompt"][0]["text"], "write the plan");
        for (name, args, expected) in [
            ("write_file", json!({"Path":"own.txt", "Content":"not yet"}), "deny"),
            ("run_command", json!({"CommandLine":"touch own.txt"}), "deny"),
            ("run_command", json!({"CommandLine":"pwd"}), "allow"),
        ] {
            let event = rule_call(cwd, name, args);
            assert_eq!(super::hook(data, "alice", cwd, receipt, key, &event.to_string())["decision"], expected);
            let mut request: Value = serde_json::from_str(READ_PERMISSION).unwrap();
            request["params"]["toolCall"]["name"] = json!(name);
            request["params"]["toolCall"]["rawInput"] = event["toolCall"]["args"].clone();
            request["params"]["toolCall"]["args"] = event["toolCall"]["args"].clone();
            put(&mut w, request);
            let answer = read(&mut r);
            assert_eq!(answer["result"]["outcome"]["optionId"], expected);
        }
        std::fs::write(&marker, "plan on the wire").unwrap();
        let stop = read(&mut r);
        assert_eq!(stop, json!({"jsonrpc":"2.0", "method":"session/cancel", "params":{"sessionId":SESSION}}));
        reply(&mut w, &turn, json!({"stopReason":"cancelled"}));
        if case == "plan-live" {
            let mode = read(&mut r);
            assert_eq!(mode["method"], "session/set_mode");
            assert_eq!(mode["params"]["modeId"], "accept-edits");
            reply(&mut w, &mode, json!({}));
            let turn = read(&mut r);
            assert_eq!(turn["params"]["prompt"][0]["text"], "plan approved");
            reply(&mut w, &turn, json!({"stopReason":"end_turn"}));
        }
        std::fs::write(&marker, "plan wire verified").unwrap();
        return;
    }
    if case == "accept-edits" {
        for (key, value) in [("model", "fixture-pro"), ("thought_level", "low"), ("model", "gemini-4-hydrogen"), ("thought_level", "medium")] {
            let config = read(&mut r);
            assert_eq!(config["method"], "session/set_config_option");
            assert_eq!(config["params"], json!({"sessionId":SESSION,"configId":key,"value":value}));
            reply(&mut w, &config, json!({}));
        }
        for value in ["plan", "accept-edits"] {
            let mode = read(&mut r);
            assert_eq!(mode["method"], "session/set_mode");
            assert_eq!(mode["params"]["modeId"], value);
            reply(&mut w, &mode, json!({}));
        }
        let event = rule_call(cwd, "write_file", json!({"Path":"../bob/a.txt","Content":"x"}));
        assert_eq!(super::hook(data, "alice", cwd, receipt, key, &event.to_string())["decision"], "deny");
    }
    let turn = read(&mut r);
    assert_eq!(turn["params"]["prompt"][0]["text"], "first user turn");
    let write = |id| {
        json!({"jsonrpc":"2.0", "id":id, "method":"session/request_permission", "params":{
            "sessionId":SESSION, "toolCall":{"toolCallId":format!("write-{id}"), "name":"write_file", "rawInput":{"Path":"fixture.txt", "Content":"x"}},
            "options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"deny"}]
        }})
    };
    if case == "default" {
        // The default mode shows a card; the person refuses it.
        put(&mut w, write(50));
        let answer = read(&mut r);
        assert_eq!((&answer["id"], &answer["result"]["outcome"]["optionId"]), (&json!(50), &json!("deny")));
        std::fs::write(&marker, b"wire verified").unwrap();
        reply(&mut w, &turn, json!({"stopReason":"end_turn"}));
        wait_for_close(&mut r);
        return;
    }
    // auto and acceptEdits change the member's own tree without a card.
    put(&mut w, write(40));
    let answer = read(&mut r);
    assert_eq!((&answer["id"], &answer["result"]["outcome"]["optionId"]), (&json!(40), &json!("allow")));
    let read_permission: Value = serde_json::from_str(READ_PERMISSION).unwrap();
    for (path, decision) in [("../bob/fixture.txt", "allow"), ("../../main/fixture.txt", "allow"), ("fixture.txt", "allow"), ("blocked.txt", "deny")] {
        let mut frame = read_permission.clone();
        if path != "../bob/fixture.txt" {
            frame["params"]["toolCall"]["rawInput"]["Path"] = json!(path);
            frame["params"]["toolCall"]["args"]["Path"] = json!(path);
        }
        put(&mut w, frame);
        let answer = read(&mut r);
        assert_eq!(answer["id"], 41);
        assert_eq!(answer["result"]["outcome"]["optionId"], decision, "{path}");
    }
    let unknown = json!({"jsonrpc":"2.0", "id":42, "method":"session/request_permission", "params":{
        "sessionId":SESSION, "toolCall":{"toolCallId":"unknown", "name":"unrecorded_tool", "title":"read_file", "rawInput":{"Path":"fixture.txt"}},
        "options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"deny"}]
    }});
    put(&mut w, unknown.clone());
    let answer = read(&mut r);
    assert_eq!(answer["id"], 42);
    assert_eq!(answer["result"]["outcome"]["optionId"], "deny");
    let mut banned = unknown;
    banned["id"] = json!(43);
    put(&mut w, banned);
    let answer = read(&mut r);
    assert_eq!(answer["id"], 43);
    assert_eq!(answer["result"]["outcome"]["optionId"], "deny");
    // The provider still asks ACP about protected writes if the PreToolUse
    // hook no longer works. This agent deliberately does not call it.
    for (id, tool, args, decision) in [
        (1, "write_file", json!({"Path":"../bob/a.txt", "Content":"x"}), "deny"),
        (2, "call_mcp_tool", json!({"ServerName":"collab", "ToolName":"board", "Arguments":{}}), "allow"),
        (3, "run_command", json!({"CommandLine":"ls -la && pwd"}), "allow"),
        (
            4,
            "run_command",
            json!({"CommandLine":"ls -la && git status && git log -n 5 --oneline"}),
            if matches!(case.as_str(), "opt-in" | "kept-commands") { "allow" } else { "deny" },
        ),
        (5, "run_command", json!({"Cwd":"../..", "CommandLine":"cp fixture.txt worktrees/bob/a.txt"}), "deny"),
        (6, "run_command", json!({"CommandLine":"git diff"}), if matches!(case.as_str(), "opt-in" | "kept-commands") { "allow" } else { "deny" }),
        (7, "update_steps", json!({"steps":[{"title":"Fixture","status":"pending"}]}), "allow"),
        (8, "run_command", json!({"CommandLine":"pwd", "IsDaemon":true}), "deny"),
        (9, "read_resource", json!({"ServerName":"collab","Uri":"fixture://example"}), "allow"),
        (10, "manage_subagents", json!({"Action":"list"}), "deny"),
        (11, "search_web", json!({"query":"fixture example"}), "allow"),
        (12, "search_web", json!({"query":"blocked query"}), "deny"),
        (13, "read_resource", json!({"ServerName":"docs","Uri":"fixture://example"}), "deny"),
    ] {
        put(
            &mut w,
            json!({"jsonrpc":"2.0", "id":id, "method":"session/request_permission", "params":{
                "sessionId":SESSION, "toolCall":{"toolCallId":format!("call-{id}"),"name":tool,"args":args,"rawInput":args},
                "options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"deny"}]
            }}),
        );
        let answer = read(&mut r);
        assert_eq!(answer["id"], id);
        assert_eq!(answer["result"]["outcome"]["optionId"], decision);
    }
    reply(
        &mut w,
        &turn,
        json!({"stopReason":"end_turn", "usage":{"inputTokens":14148,"cachedReadTokens":15702,"cachedWriteTokens":0,"outputTokens":217,"thoughtTokens":94,"totalTokens":30067}}),
    );
    let next = read(&mut r);
    let text = next["params"]["prompt"][0]["text"].as_str().unwrap();
    assert_eq!(text.contains("test denial reason"), !matches!(case.as_str(), "opt-in" | "kept-commands"));
    assert!(text.ends_with("second user turn"));
    std::fs::write(marker, b"wire verified").unwrap();
    reply(&mut w, &next, json!({"stopReason":"end_turn"}));
}

/// The file that says the test has queued its message.
#[cfg(unix)]
fn sent(marker: &Path) -> PathBuf {
    marker.with_extension("sent")
}

/// Before a refusal that ends the client: a message queued after it fails.
#[cfg(unix)]
fn wait_for_sent(marker: &Path) {
    let until = std::time::Instant::now() + WAIT;
    while !sent(marker).is_file() {
        assert!(std::time::Instant::now() < until, "the test sent no message");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(unix)]
fn wait_for_close(r: &mut impl BufRead) {
    let mut line = String::new();
    assert_eq!(r.read_line(&mut line).unwrap(), 0, "unexpected request after failed startup: {line}");
}

/// agy runs a loaded session in the directory it began in, not the `cwd`
/// that `session/load` gives: the
/// member renamed, its worktree moved. collab opens it again in the new
/// worktree and probes that session before any other prompt.
#[cfg(unix)]
fn moved_agent(case: &str, marker: &Path, r: &mut impl BufRead, w: &mut impl Write, (open, probe): (&Value, &Value), at: (&Path, &Path, &Path, &str)) {
    let (data, cwd, receipt, key) = at;
    let reply = |w: &mut _, request: &Value, result| put(w, json!({"jsonrpc":"2.0", "id":request["id"], "result":result}));
    let prompt = probe["params"]["prompt"][0]["text"].as_str().unwrap();
    let run = |at: &Path, id: &str| {
        let event = json!({"hookEventName":"PreInvocation", "cwd":at, "conversationId":id, "lastUserInput":prompt});
        assert_eq!(super::hook(data, "alice", cwd, receipt, key, &event.to_string())["terminationBehavior"], "terminate");
    };
    let old_dir = cwd.parent().unwrap().join(if case == "moved-mismatch" { "unexpected" } else { "old-name" });
    let old = old_dir.as_path();
    // only the old session announces /compact
    put(
        w,
        json!({"jsonrpc":"2.0", "method":"session/update", "params":{"sessionId":SESSION, "update":{"sessionUpdate":"available_commands_update", "availableCommands":[{"name":"compact"}]}}}),
    );
    run(old, SESSION);
    if case == "moved-mismatch" {
        std::fs::write(marker, "different directory").unwrap();
    }
    reply(w, probe, json!({"stopReason":"end_turn"}));
    if case == "moved-mismatch" {
        wait_for_close(r);
        return;
    }
    let again = read(r);
    let fork = case != "moved-no-fork";
    assert_eq!(again["method"], if fork { "session/fork" } else { "session/new" });
    let mut params = open["params"].clone();
    if !fork {
        params.as_object_mut().unwrap().remove("sessionId");
    }
    assert_eq!(again["params"], params);
    if case == "moved-stop" {
        std::fs::write(marker, "reopening").unwrap();
        wait_for_close(r);
        return;
    }
    reply(w, &again, json!({"sessionId":REOPENED}));
    let probe = read(r);
    assert_eq!(probe["params"], json!({"sessionId":REOPENED, "prompt":[{"type":"text", "text":prompt}]}));
    match case {
        "moved-stop-probe" => {
            std::fs::write(marker, "probing").unwrap();
            wait_for_close(r);
            return;
        }
        "moved-twice" => run(old, REOPENED),
        _ => run(cwd, REOPENED),
    }
    if case == "moved-twice" {
        // before the reply: collab refuses the session at it and kills this agent
        std::fs::write(marker, "moved twice").unwrap();
    }
    reply(w, &probe, json!({"stopReason":"end_turn"}));
    if case == "moved-twice" {
        wait_for_close(r);
        return;
    }
    // the mode, model and effort go to the session it goes on in
    for (method, params) in [
        ("session/set_mode", json!({"sessionId":REOPENED, "modeId":"plan"})),
        ("session/set_config_option", json!({"sessionId":REOPENED, "configId":"model", "value":"fixture-pro"})),
        ("session/set_config_option", json!({"sessionId":REOPENED, "configId":"thought_level", "value":"low"})),
    ] {
        let setting = read(r);
        assert_eq!((setting["method"].as_str(), &setting["params"]), (Some(method), &params));
        reply(w, &setting, json!({}));
    }
    let turn = read(r);
    assert_eq!(turn["params"], json!({"sessionId":REOPENED, "prompt":[{"type":"text", "text":"first user turn"}]}));
    std::fs::write(marker, "wire verified").unwrap();
    reply(w, &turn, json!({"stopReason":"end_turn"}));
    wait_for_close(r);
}

#[cfg(unix)]
#[test]
fn antigravity_starts_and_loads_only_after_a_verified_hook() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let mut paths = Paths::new(root, fixture.path().join("sock"));
    paths.data = fixture.path().join("data");
    let dir = paths.data.join("worktrees/alice");
    std::fs::create_dir_all(&dir).unwrap();
    for case in [
        "new",
        "legacy",
        "load",
        "accept-edits",
        "default",
        "missing",
        "wrong",
        "refuse-load",
        "no-extension",
        "stop",
        "opt-in",
        "kept-commands",
        "revoked",
        "plan-live",
        "plan-resumed",
        "plan-refused",
        "plan-stopped",
        "no-id",
        "moved",
        "moved-no-fork",
        "moved-twice",
        "moved-mismatch",
        "moved-stop",
        "moved-stop-probe",
    ] {
        let moved = case.starts_with("moved");
        std::fs::write(
            paths.data.join(crate::rules::FILE),
            "Read | \"file_path\":\"blocked.txt\" | Do not read this file\nWebSearch | blocked query | Do not send this query\n",
        )
        .unwrap();
        if case == "revoked" {
            std::fs::remove_file(paths.data.join(permissions::ALLOWED)).unwrap();
        }
        let plan = crate::platform::paths::planning_file(&paths.data, "alice");
        let keep_plan = || {
            std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
            std::fs::write(&plan, "").unwrap();
        };
        if case.starts_with("plan-") {
            permissions::allow_antigravity_commands(&paths).unwrap();
            if case == "plan-resumed" {
                keep_plan();
            }
        }
        let marker = fixture.path().join(case);
        let exe = std::env::current_exe().unwrap();
        let mut cmd = Command::new(&exe);
        cmd.args(["--exact", "harness::antigravity::tests::antigravity_fake_agent", "--nocapture"])
            .env("COLLAB_TEST_AGY_CASE", case)
            .env("COLLAB_TEST_AGY_MARKER", &marker);
        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            name: "alice",
            dir: &dir,
            paths: &paths,
            model: (case == "accept-edits" || moved).then_some("google/fixture-pro"),
            effort: (case == "accept-edits" || moved).then_some("low"),
            speed: None,
            session: (matches!(case, "load" | "legacy" | "refuse-load" | "kept-commands" | "plan-resumed") || moved).then_some(SESSION),
            origin: None,
            rewind_at: None,
            place: "Fixture member place.",
            mode: match case {
                "accept-edits" | "plan-live" => "acceptEdits",
                "default" => "default",
                "plan-resumed" => "plan",
                _ if moved => "plan",
                _ => "auto",
            },
            edits: case != "default",
            group: None,
            hub: None,
        };
        if case == "new" {
            let config = dir.join(".agents/hooks.json");
            std::fs::create_dir(config.parent().unwrap()).unwrap();
            std::fs::write(&config, "{}").unwrap();
            let mut never_started = Command::new("not-an-executable");
            never_started.arg("first call");
            let error = start_with(never_started, &launch, &exe, None, 0, &tx).err().unwrap();
            assert_eq!(error.get_ref().unwrap().downcast_ref::<trust::Blocked>(), Some(&trust::Blocked::NotReviewed));
            assert!(std::fs::read_dir(&paths.data).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with("agy-")));
            trust::Records::approve(&paths, trust_sources(&dir, &[]).unwrap().into_iter().map(|source| source.key)).unwrap();
        }
        let old_dir = if moved {
            let old_dir = dir.parent().unwrap().join("old-name");
            std::fs::create_dir_all(&old_dir).unwrap();
            Some(old_dir)
        } else if case == "legacy" {
            None
        } else {
            launch.session.map(|_| dir.clone())
        };
        let mut client = start_with(cmd, &launch, &exe, old_dir, 0, &tx).unwrap().proc;
        let next = || match rx.recv_timeout(WAIT).unwrap().1 {
            AgentEvent::SessionAt(id, cwd) => {
                assert_eq!(cwd, crate::platform::paths::canonical(&dir).unwrap());
                AgentEvent::Session(id)
            }
            event => event,
        };
        if case == "legacy" {
            assert!(matches!(next(), AgentEvent::SessionGone(why) if why.contains("no verified directory")));
        }
        if case.starts_with("plan-") {
            use crate::agents::{Agent, Options};
            let mut agent = Agent::new("alice", dir.clone(), None, None);
            agent.harness = Kind::Antigravity;
            if case != "plan-resumed" {
                client.send("start without a plan", &TURN).unwrap();
                assert!(matches!(next(), AgentEvent::Session(id) if id == SESSION));
                assert!(matches!(next(), AgentEvent::TurnEnd { is_error: false, .. }));
                keep_plan();
            } else {
                assert!(matches!(next(), AgentEvent::Session(id) if id == SESSION));
            }
            assert!(agent.remember_antigravity_plan(&paths));
            client.send("write the plan", &Turn { planning: agent.planning, ..TURN }).unwrap();
            std::fs::write(sent(&marker), "").unwrap();
            let until = std::time::Instant::now() + WAIT;
            let phase = match case {
                "plan-refused" => "plan refused",
                "plan-stopped" => "waiting for mode",
                _ => "plan on the wire",
            };
            while std::fs::read_to_string(&marker).as_deref().ok() != Some(phase) {
                assert!(std::time::Instant::now() < until, "fake agent did not reach {phase}: {case}");
                std::thread::sleep(Duration::from_millis(10));
            }
            if case == "plan-refused" {
                assert!(matches!(next(), AgentEvent::TurnEnd { is_error: true, error, .. } if error.contains("plan mode refused")));
            } else {
                client.interrupt().unwrap();
                if case != "plan-stopped" {
                    assert!(matches!(next(), AgentEvent::TurnEnd { is_error: true, error, .. } if error.is_empty()));
                }
            }
            assert!(plan.is_file());
            if case == "plan-live" {
                std::fs::remove_file(&plan).unwrap();
                let opts =
                    Options { model: None, permission_mode: Some("acceptEdits".into()), human: "user".into(), resume: Vec::new(), name: None, hub: None };
                agent.run_on(client);
                agent.leave_plan(&opts).unwrap();
                client = agent.take_process().unwrap();
                client.send("plan approved", &Turn { planning: agent.planning, ..TURN }).unwrap();
                assert!(matches!(next(), AgentEvent::TurnEnd { is_error: false, .. }));
            }
            assert!(matches!(next(), AgentEvent::Exited));
            if matches!(case, "plan-live" | "plan-resumed") {
                assert_eq!(std::fs::read_to_string(&marker).unwrap(), "plan wire verified");
            }
            assert!(client.wait());
            std::fs::remove_file(&plan).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) }).unwrap();
            continue;
        }
        if case == "accept-edits" {
            client.set_model(Some("gemini-4-hydrogen")).unwrap();
            client.set_effort(None).unwrap();
            use crate::agents::{Agent, Options};
            let opts = Options { model: None, permission_mode: Some(launch.mode.into()), human: "user".into(), resume: Vec::new(), name: None, hub: None };
            let mut agent = Agent::new("alice", dir.clone(), None, None);
            agent.harness = Kind::Antigravity;
            agent.planning = true;
            client.set_mode(agent.mode(&opts)).unwrap();
            agent.run_on(client);
            agent.leave_plan(&opts).unwrap();
            client = agent.take_process().unwrap();
        }
        // sent before the start check: held until the session it goes to is checked
        client.send("first user turn", &TURN).unwrap();
        std::fs::write(sent(&marker), "").unwrap();
        match case {
            "moved" | "moved-no-fork" => {
                if case == "moved-no-fork" {
                    assert!(matches!(next(), AgentEvent::SessionGone(why) if why.contains("cannot fork")));
                }
                assert!(matches!(next(), AgentEvent::Session(id) if id == REOPENED));
                assert!(matches!(next(), AgentEvent::TurnEnd { is_error: false, .. }));
                // neither the old session's /compact nor its effort default:
                // nothing goes on the wire (the agent closes on any request)
                client.compact().unwrap();
                assert!(matches!(next(), AgentEvent::CompactUnavailable));
                client.set_effort(None).unwrap();
                client.kill();
                assert!(matches!(next(), AgentEvent::Exited));
                assert_eq!(std::fs::read(&marker).unwrap(), b"wire verified");
            }
            "moved-stop" | "moved-stop-probe" => {
                let phase = if case == "moved-stop" { "reopening" } else { "probing" };
                let until = std::time::Instant::now() + WAIT;
                while std::fs::read_to_string(&marker).as_deref().ok() != Some(phase) {
                    assert!(std::time::Instant::now() < until, "fake agent did not reach {phase}");
                    std::thread::sleep(Duration::from_millis(10));
                }
                client.interrupt().unwrap();
                assert!(matches!(next(), AgentEvent::Exited));
            }
            "default" => {
                assert!(matches!(next(), AgentEvent::Session(id) if id == SESSION));
                let AgentEvent::Ask { request_id, tool, .. } = next() else { panic!("expected a card for the write in default mode") };
                assert_eq!(tool, "write_file");
                client.answer(&request_id, Answer::Deny("")).unwrap();
                assert!(matches!(next(), AgentEvent::TurnEnd { is_error: false, .. }));
                client.kill();
                assert!(matches!(next(), AgentEvent::Exited));
                assert_eq!(std::fs::read(&marker).unwrap(), b"wire verified");
            }
            "new" | "legacy" | "load" | "accept-edits" | "opt-in" | "kept-commands" | "revoked" => {
                assert!(matches!(next(), AgentEvent::Session(id) if id == SESSION));
                let AgentEvent::Ask { request_id, tool, .. } = next() else { panic!("missing permission request for unknown tool") };
                assert_eq!(tool, "unrecorded_tool");
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(paths.data.join(crate::rules::FILE))
                    .unwrap()
                    .write_all(b"\nunrecorded_tool | fixture.txt | Do not call this tool on this file\n")
                    .unwrap();
                client.answer(&request_id, Answer::Deny("")).unwrap();
                if case != "kept-commands" {
                    let AgentEvent::GroupCommandAsk { request_id, tool, input } = next() else { panic!("expected command card after the unknown-tool denial") };
                    assert_eq!(tool, "run_command");
                    assert_eq!(input["CommandLine"], "ls -la && git status && git log -n 5 --oneline");
                    if case == "opt-in" {
                        permissions::allow_antigravity_commands(&paths).unwrap();
                        client.answer(&request_id, Answer::Allow { input: &input, suggestions: &Value::Null, always: false }).unwrap();
                    } else {
                        client.answer(&request_id, Answer::Deny("test denial reason")).unwrap();
                        let AgentEvent::GroupCommandAsk { request_id, input, .. } = next() else { panic!("missing second permission request") };
                        assert_eq!(input["CommandLine"], "git diff");
                        client.answer(&request_id, Answer::Deny("test denial reason")).unwrap();
                    }
                }
                let AgentEvent::RuleAsk { request_id, tool, input, .. } = next() else { panic!("expected a card for the external resource") };
                assert_eq!(tool, "read_resource");
                assert_eq!(input["ServerName"], "docs");
                client.answer(&request_id, Answer::Deny("Use the collab resource server")).unwrap();
                assert!(matches!(next(), AgentEvent::Used([0, 29850, 15702, 217])));
                assert!(matches!(next(), AgentEvent::TurnEnd { is_error: false, .. }));
                client.send("second user turn", &TURN).unwrap();
                assert!(matches!(next(), AgentEvent::TurnEnd { is_error: false, .. }));
                assert!(matches!(next(), AgentEvent::Exited));
                assert_eq!(std::fs::read(&marker).unwrap(), b"wire verified");
            }
            "stop" => {
                let until = std::time::Instant::now() + WAIT;
                while !marker.is_file() {
                    assert!(std::time::Instant::now() < until, "fake agent did not see its probe");
                    std::thread::sleep(Duration::from_millis(10));
                }
                client.interrupt().unwrap();
                assert!(matches!(next(), AgentEvent::Exited));
            }
            _ => {
                let reason = match case {
                    "refuse-load" => "load refused",
                    "no-extension" => "does not support adding",
                    "wrong" => "for another session",
                    "no-id" => "refused the startup check: agy sent no conversation ID",
                    "moved-twice" => "outside the requested directory",
                    "moved-mismatch" => "outside the session's verified directory",
                    _ => "did not prove",
                };
                assert!(matches!(next(), AgentEvent::LaunchFailed(why) if why.contains(reason)));
                assert!(marker.is_file(), "{case}");
            }
        }
        assert!(client.wait());
        assert!(rx.try_recv().is_err());
        assert!(std::fs::read_dir(&paths.data).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().starts_with("agy-")));
    }
}
