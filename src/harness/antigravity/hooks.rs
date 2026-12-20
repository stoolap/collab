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

use std::borrow::Cow;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::tools::{self, Policy};
use crate::harness::acp::{Permission, Probed};
use crate::rules::{self, Verdict};

#[cfg(windows)]
mod windows;

pub(super) struct HookFiles {
    #[cfg(windows)]
    protection: windows::Protection,
    pub root: tempfile::TempDir,
    #[cfg(windows)]
    _lease: windows::Lease,
    pub workspace: PathBuf,
    pub prompt: String,
}

#[cfg(not(windows))]
fn write_access(path: &Path, directory: bool, writable: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = 0o400 | if directory { 0o100 } else { 0 } | if writable { 0o200 } else { 0 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, directory, writable);
        Err(io::Error::new(io::ErrorKind::Unsupported, "collab cannot make the Antigravity hook directory read-only on this platform"))
    }
}

impl HookFiles {
    /// `fixed_plan`: the member started with `--permission-mode plan`; its
    /// hook command then ends with `--plan`.
    pub(super) fn install(data: &Path, name: &str, cwd: &Path, exe: &Path, fixed_plan: bool) -> io::Result<Self> {
        let key = nonce()?;
        #[cfg(windows)]
        let (root, _lease) = windows::Lease::open(data, &nonce()?)?;
        #[cfg(not(windows))]
        let root = tempfile::Builder::new().prefix("agy-").tempdir_in(data)?;
        let workspace = root.path().join("hooks");
        let files = Self {
            #[cfg(windows)]
            protection: windows::Protection::default(),
            root,
            #[cfg(windows)]
            _lease,
            workspace,
            prompt: probe_prompt(&key),
        };
        let dir = files.workspace.join(".agents");
        fs::create_dir_all(&dir)?;
        let config = dir.join("hooks.json");
        let words =
            [exe.as_os_str(), "hook".as_ref(), data.as_os_str(), name.as_ref(), "--agy".as_ref(), cwd.as_os_str(), files.root.path().as_os_str(), key.as_ref()];
        let plan = fixed_plan.then_some("--plan".as_ref());
        let command = words
            .iter()
            .chain(&plan)
            .map(|s| quote(s.to_str().ok_or_else(|| io::Error::other("Antigravity needs UTF-8 paths"))?))
            .collect::<io::Result<Vec<_>>>()?
            .join(" ");
        #[cfg(windows)]
        let command = format!("@{command}");
        let hook = json!({"type":"command", "command":command, "timeout":3});
        fs::write(
            &config,
            serde_json::to_vec(&json!({"collab": {
                "PreToolUse": [{"matcher":"*", "hooks":[hook]}], "PreInvocation":[hook]
            }}))?,
        )?;
        #[cfg(not(windows))]
        {
            write_access(&config, false, false)?;
            write_access(&dir, true, false)?;
            write_access(&files.workspace, true, false)?;
        }
        #[cfg(windows)]
        let files = {
            let mut files = files;
            files
                .protection
                .lock(&files.workspace, &dir, &config)
                .map_err(|error| io::Error::new(error.kind(), format!("Cannot protect the Antigravity hook directory: {error}")))?;
            files
        };
        Ok(files)
    }

    /// Reads and removes the hook's receipt for `session`: the next probe
    /// writes a new one.
    pub(super) fn verify(&self, session: &str, old_dir: Option<&Path>) -> io::Result<Probed> {
        let file = self.root.path().join(RECEIPT);
        let Ok(receipt) = fs::read_to_string(&file) else {
            return Err(io::Error::other("Antigravity did not prove its collab hook for this session"));
        };
        fs::remove_file(&file)?;
        if receipt == session {
            return Ok(Probed::Here);
        }
        if let Some(moved) = receipt.strip_prefix(MOVED) {
            let moved = serde_json::from_str::<(String, PathBuf)>(moved).ok();
            if let (Some((id, cwd)), Some(old_dir)) = (moved, old_dir)
                && id == session
                && cwd.is_absolute()
                && crate::platform::paths::canonical(&cwd).is_ok_and(|cwd| cwd == old_dir)
            {
                return Ok(Probed::Moved);
            }
            return Err(io::Error::other("Antigravity ran the startup check outside the session's verified directory"));
        }
        match receipt.strip_prefix(FAILED) {
            Some(why) => Err(io::Error::other(format!("Antigravity's collab hook refused the startup check: {why}"))),
            None => Err(io::Error::other("Antigravity proved its collab hook for another session")),
        }
    }
}

/// The hook's startup receipt. Only the hook writes it: the session ID
/// when agy runs the session in the member's worktree; `MOVED` and the ID
/// when agy runs it in another directory; `FAILED` and why it refused.
const RECEIPT: &str = "proof";
const MOVED: &str = "moved ";
const FAILED: &str = "failed ";

#[cfg(not(windows))]
impl Drop for HookFiles {
    fn drop(&mut self) {
        // Let TempDir remove its files. The agent is reaped before drop.
        let _ = write_access(&self.workspace, true, true);
        let _ = write_access(&self.workspace.join(".agents"), true, true);
    }
}

#[cfg(not(windows))]
fn quote(s: &str) -> io::Result<String> {
    Ok(format!("'{}'", s.replace('\'', r"'\''")))
}

#[cfg(windows)]
fn quote(s: &str) -> io::Result<String> {
    if s.chars().any(|c| matches!(c, '"' | '%' | '!') || c.is_control()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Antigravity cannot pass quotes, percent signs, exclamation marks or control characters to its Windows hook",
        ));
    }
    // Windows programs parse a backslash before a closing quote as an escape.
    let trailing = s.len() - s.trim_end_matches('\\').len();
    Ok(format!("\"{s}{}\"", "\\".repeat(trailing)))
}

fn nonce() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .map_err(|_| io::Error::other("no randomness for the Antigravity hook check"))?;
    Ok(bytes.into_iter().map(|b| format!("{b:02x}")).collect())
}

fn probe_prompt(key: &str) -> String {
    format!("[collab] Startup hook check {key}. Do not answer or call tools.")
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str().filter(|s| !s.trim().is_empty())
}

enum Decision<'a> {
    Allow { allow_once: bool, change: bool, command: Option<&'a str>, at_root: bool },
    Deny(String),
    Ask(String),
    Unknown { name: &'a str, args: &'a Value },
}

fn decide<'a>(data: &Path, member: &str, cwd: &Path, call: &'a Value, fixed_plan: bool) -> Decision<'a> {
    match checked(data, member, cwd, call, fixed_plan) {
        Ok(d) => d,
        Err(why) => Decision::Deny(why.into()),
    }
}

fn checked<'a>(data: &Path, member: &str, cwd: &Path, call: &'a Value, fixed_plan: bool) -> Result<Decision<'a>, &'static str> {
    const MISSING: &str = "Antigravity did not send the tool name and arguments collab needs";
    // started with --permission-mode plan, or in plan_mode until approval
    let planning = || fixed_plan || crate::platform::paths::planning_file(data, member).is_file();
    let name = text(call, "name").ok_or(MISSING)?;
    let raw = call.get("rawInput");
    let args = call.get("args");
    let args = match (raw, args) {
        (Some(raw), Some(args)) if raw != args => return Err("Antigravity sent conflicting tool arguments"),
        (Some(args), _) | (_, Some(args)) if args.is_object() => args,
        _ => return Err(MISSING),
    };
    let mut path = None;
    let mut collab = false;
    let mut command = None;
    let mut workdir = None;
    let Some(policy) = tools::policy(name) else { return Ok(Decision::Unknown { name, args }) };
    let mut normalized;
    let (tool, input): (Cow<'_, str>, &Value) = match policy {
        Policy::Read => {
            normalized = json!({"file_path":text(args, "Path").ok_or(MISSING)?});
            ("Read".into(), &normalized)
        }
        Policy::Change(tool) => {
            path = Some(text(args, "Path").ok_or(MISSING)?);
            normalized = args.clone();
            normalized["file_path"] = json!(path);
            (tool.into(), &normalized)
        }
        Policy::Command => {
            if args.get("IsDaemon").is_some_and(|value| value.as_bool() != Some(false)) {
                return Err("collab cannot stop Antigravity daemon commands. Run the command without IsDaemon.");
            }
            let cmd = text(args, "CommandLine").ok_or(MISSING)?;
            command = Some(cmd);
            normalized = match args.get("Cwd") {
                None => json!({"command":cmd}),
                Some(_) => {
                    let at = text(args, "Cwd").ok_or(MISSING)?;
                    workdir = Some(cwd.join(at).canonicalize().map_err(|_| "collab cannot verify the Antigravity command directory")?);
                    json!({"command":cmd, "workdir":at})
                }
            };
            ("Bash".into(), &normalized)
        }
        Policy::McpTool => {
            let server = text(args, "ServerName").ok_or(MISSING)?;
            let tool = text(args, "ToolName").ok_or(MISSING)?;
            let input = args.get("Arguments").filter(|a| a.is_object()).ok_or(MISSING)?;
            collab = server == "collab";
            if collab && tool.contains("__") && planning() {
                return Err("A personal MCP tool cannot run in plan mode.");
            }
            if collab && tool == "move_lines" {
                return Err("Antigravity cannot grant a single Move Lines call");
            }
            let (tool, input) = crate::harness::mcp(server, tool, input.clone());
            normalized = input;
            (tool.into(), &normalized)
        }
        Policy::McpResource { read } => {
            collab = text(args, "ServerName").ok_or(MISSING)? == "collab";
            if read {
                text(args, "Uri").ok_or(MISSING)?;
            }
            (name.into(), args)
        }
        Policy::Steps => {
            args["steps"].as_array().ok_or(MISSING)?;
            (name.into(), args)
        }
        Policy::Search => {
            text(args, "query").ok_or(MISSING)?;
            ("WebSearch".into(), args)
        }
        Policy::Legacy => (name.into(), args),
        Policy::Deny(reason) => return Err(reason),
    };
    if matches!(policy, Policy::Change(_) | Policy::Command) && planning() {
        if matches!(policy, Policy::Change(_)) {
            return Err("Wait for the user to approve the plan before you change files");
        }
        if let Some(why) = command.and_then(|c| rules::read_exception(c, "plan")) {
            return Ok(Decision::Deny(format!("You are in plan mode: {why}")));
        }
    }
    let at = workdir.as_deref().unwrap_or(cwd);
    let rule = rules::verdict_at(data, Some(member), &tool, input, at, false, false);
    // Search used its native name before it joined the common WebSearch rule.
    // Keep explicit rules under that name when the common rule does not deny.
    let rule = if matches!(policy, Policy::Search) && !matches!(rule, Some(Verdict::Deny(..))) {
        rules::verdict_at(data, Some(member), name, args, at, false, false).or(rule)
    } else {
        rule
    };
    if let Some(rule) = rule {
        return Ok(match rule {
            Verdict::Deny(why, id) => {
                rules::refusals::record(data, member, "antigravity", &tool, input, id, &why);
                Decision::Deny(why)
            }
            Verdict::Ask(why) => Decision::Ask(why),
        });
    }
    if let Some(path) = path
        && !rules::in_tree(&data.join("worktrees").join(member), &cwd.join(path))
    {
        return Err("Antigravity can edit only its own worktree");
    }
    if matches!(policy, Policy::McpTool | Policy::McpResource { .. }) && !collab {
        return Ok(Decision::Ask("Approve this external MCP call in collab".into()));
    }
    Ok(Decision::Allow {
        allow_once: collab || matches!(policy, Policy::Read | Policy::Steps | Policy::Search),
        change: path.is_some(),
        command,
        at_root: at == cwd,
    })
}

/// `edits`: the member's mode lets it change its own tree without asking
/// (auto or acceptEdits), as a Claude Code member in that mode does.
pub(super) fn permission(data: &Path, member: &str, cwd: &Path, edits: bool, fixed_plan: bool, call: &Value) -> Permission {
    match decide(data, member, cwd, call, fixed_plan) {
        Decision::Allow { allow_once: true, .. } => Permission::AllowOnce,
        Decision::Allow { change: true, .. } if edits => Permission::AllowOnce,
        Decision::Allow { command: Some(command), at_root, .. } => {
            if (at_root && routine_read(command)) || crate::runtime::agents::antigravity_commands_allowed(data) {
                Permission::AllowOnce
            } else {
                Permission::AskGroupCommands
            }
        }
        Decision::Allow { .. } => Permission::Ask,
        Decision::Deny(_) => Permission::Deny,
        Decision::Ask(why) => Permission::AskRule(why),
        Decision::Unknown { name, args } => match rules::verdict(data, Some(member), name, args, cwd, false, false) {
            Some(Verdict::Deny(why, id)) => {
                rules::refusals::record(data, member, "antigravity", name, args, id, &why);
                Permission::Deny
            }
            Some(Verdict::Ask(why)) => Permission::AskRule(why),
            None => Permission::Ask,
        },
    }
}

// Match plain words only. Git can run helpers even for read commands.
fn routine_read(command: &str) -> bool {
    command.split("&&").all(|part| {
        let mut words = part.split([' ', '\t']).filter(|word| !word.is_empty());
        matches!((words.next(), words.next(), words.next()), (Some("pwd"), None, None) | (Some("ls"), None | Some("-l" | "-a" | "-la" | "-al"), None))
    })
}

fn same_cwd(event: &Value, expected: &Path) -> bool {
    let Some(path) = event["cwd"].as_str().map(Path::new) else { return false };
    #[cfg(windows)]
    if path != expected {
        // ACP gives Collab a normal DOS path even when the supplied path has
        // a Win32 verbatim prefix. Compare the underlying directory.
        return path.is_absolute() && path.canonicalize().is_ok_and(|path| path == expected);
    }
    path == expected
}

fn record_proof(event: &Value, data: &Path, cwd: &Path, probe: &Path) -> io::Result<()> {
    if !probe.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("agy-")) || probe.canonicalize()?.parent() != Some(&data.canonicalize()?) {
        return Err(io::Error::other("Antigravity hook check has no private receipt directory for this worktree"));
    }
    let receipt = match text(event, "conversationId") {
        None => format!("{FAILED}agy sent no conversation ID. Update agy, then send the member a message."),
        Some(id) if same_cwd(event, cwd) => id.to_owned(),
        Some(id) => format!("{MOVED}{}", json!([id, text(event, "cwd")])),
    };
    fs::OpenOptions::new().write(true).create_new(true).open(probe.join(RECEIPT))?.write_all(receipt.as_bytes())
}

pub(super) fn event(data: &Path, member: &str, cwd: &Path, probe: &Path, key: &str, fixed_plan: bool, input: &str) -> Value {
    let event: Value = serde_json::from_str(input).unwrap_or_default();
    if event["hookEventName"] == "PreInvocation" {
        if event["lastUserInput"].as_str() != Some(&probe_prompt(key)) {
            return json!({});
        }
        // Terminate even if the receipt cannot be written. Returning a hook
        // error would let agy send this probe to the model.
        let message = if record_proof(&event, data, cwd, probe).is_ok() { "collab startup hook check complete" } else { "collab startup hook check failed" };
        return json!({"injectSteps":[{"errorMessage":{"userMessage":message}}],"terminationBehavior":"terminate"});
    }
    let decision = if event["hookEventName"] == "PreToolUse" && same_cwd(&event, cwd) {
        decide(data, member, cwd, &event["toolCall"], fixed_plan)
    } else {
        Decision::Deny("collab cannot verify the Antigravity hook input".into())
    };
    match decision {
        Decision::Allow { .. } => json!({"decision":"allow"}),
        Decision::Deny(reason) => json!({"decision":"deny", "reason":reason}),
        Decision::Ask(reason) => json!({"decision":"force_ask", "reason":reason}),
        Decision::Unknown { .. } => json!({"decision":"deny", "reason":"collab does not know this Antigravity tool"}),
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    const CHILD: &str = "COLLAB_TEST_AGY_CRASH_DIR";

    #[test]
    fn windows_hook_quotes_literal_arguments_and_refuses_shell_expansion() {
        assert_eq!(quote(r"C:\İğdır & ^ (hook)\").unwrap(), "\"C:\\İğdır & ^ (hook)\\\\\"");
        for argument in ["%PATH%", "!PATH!", "x\"y", "x\ny", "x\u{1a}y"] {
            assert_eq!(quote(argument).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn leave_hooks_after_exit() {
        let Some(dir) = std::env::var_os(CHILD) else { return };
        let dir = PathBuf::from(dir);
        let files = HookFiles::install(&dir, "alice", &dir, &std::env::current_exe().unwrap(), false).unwrap();
        fs::write(dir.join("child-root"), files.root.path().file_name().unwrap().to_str().unwrap()).unwrap();
        std::process::exit(0);
    }

    #[test]
    fn reaps_only_abandoned_windows_hook_trees() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path();
        let exe = std::env::current_exe().unwrap();
        let alive = HookFiles::install(dir, "alice", dir, &exe, false).unwrap();
        let unrelated = dir.join(format!("agy-{}", "0".repeat(32)));
        fs::create_dir(&unrelated).unwrap();
        assert!(std::process::Command::new(&exe).arg("leave_hooks_after_exit").env(CHILD, dir).status().unwrap().success());
        let leaf = fs::read_to_string(dir.join("child-root")).unwrap();
        let abandoned = dir.join(&leaf);
        let lease = dir.join(format!("{leaf}.lease"));
        assert!(abandoned.exists() && lease.exists());
        let _next = HookFiles::install(dir, "bob", dir, &exe, false).unwrap();
        assert!(!abandoned.exists() && !lease.exists());
        assert!(alive.workspace.join(".agents/hooks.json").is_file());
        assert!(unrelated.is_dir());
    }

    #[test]
    fn protected_hooks_remain_readable_and_can_be_removed_on_close() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path();
        let exe = std::env::current_exe().unwrap();
        let files = HookFiles::install(dir, "alice", dir, &exe, false).unwrap();
        let root = files.root.path().to_owned();
        let agents = files.workspace.join(".agents");
        let config = agents.join("hooks.json");
        assert!(fs::read_to_string(&config).unwrap().contains("PreInvocation"));
        for result in [
            fs::write(&config, "replacement"),
            fs::remove_file(&config),
            fs::write(agents.join("new"), "replacement"),
            fs::write(files.workspace.join("new"), "replacement"),
            fs::rename(&agents, files.workspace.join("moved")),
            fs::rename(&files.workspace, root.join("moved")),
        ] {
            let error = result.unwrap_err();
            assert!(
                error.kind() == io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32),
                "{error}"
            );
        }
        fs::write(root.join(RECEIPT), "session").unwrap();
        assert!(matches!(files.verify("session", None), Ok(Probed::Here)));
        // A second startup uses a separate tree, even if an old tree remains.
        let next = HookFiles::install(dir, "alice", dir, &exe, false).unwrap();
        assert_ne!(next.root.path(), root);
        drop(files);
        assert!(!root.exists());
    }
}
