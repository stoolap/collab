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

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::harness::acp::Permission;
use crate::rules::{self, Verdict};

pub(super) struct HookFiles {
    pub root: tempfile::TempDir,
    pub workspace: PathBuf,
    pub prompt: String,
}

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
    pub(super) fn install(data: &Path, name: &str, cwd: &Path, exe: &Path) -> io::Result<Self> {
        let root = tempfile::Builder::new().prefix("agy-").tempdir_in(data)?;
        let workspace = root.path().join("hooks");
        let mut nonce = [0u8; 16];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut nonce)
            .map_err(|_| io::Error::other("no randomness for the Antigravity hook check"))?;
        let key: String = nonce.into_iter().map(|b| format!("{b:02x}")).collect();
        let files = Self { root, workspace, prompt: probe_prompt(&key) };
        let dir = files.workspace.join(".agents");
        fs::create_dir_all(&dir)?;
        let config = dir.join("hooks.json");
        let words =
            [exe.as_os_str(), "hook".as_ref(), data.as_os_str(), name.as_ref(), "--agy".as_ref(), cwd.as_os_str(), files.root.path().as_os_str(), key.as_ref()];
        let command = words
            .iter()
            .map(|s| s.to_str().map(quote).ok_or_else(|| io::Error::other("Antigravity needs UTF-8 paths")))
            .collect::<io::Result<Vec<_>>>()?
            .join(" ");
        let hook = json!({"type":"command", "command":command, "timeout":3});
        fs::write(
            &config,
            serde_json::to_vec(&json!({"collab": {
                "PreToolUse": [{"matcher":"*", "hooks":[hook]}], "PreInvocation":[hook]
            }}))?,
        )?;
        write_access(&config, false, false)?;
        write_access(&dir, true, false)?;
        write_access(&files.workspace, true, false)?;
        Ok(files)
    }

    pub(super) fn verify(&self, session: &str) -> io::Result<()> {
        if fs::read_to_string(self.root.path().join("proof")).is_ok_and(|id| id == session) {
            Ok(())
        } else {
            Err(io::Error::other("Antigravity did not prove its collab hook for this session"))
        }
    }
}

impl Drop for HookFiles {
    fn drop(&mut self) {
        // Let TempDir remove its files. The agent is reaped before drop.
        let _ = write_access(&self.workspace, true, true);
        let _ = write_access(&self.workspace.join(".agents"), true, true);
    }
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn probe_prompt(key: &str) -> String {
    format!("[collab] Startup hook check {key}. Do not answer or call tools.")
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str().filter(|s| !s.trim().is_empty())
}

enum Decision<'a> {
    Allow { collab: bool, root_command: Option<&'a str> },
    Deny(String),
    Ask(String),
}

fn decide<'a>(data: &Path, member: &str, cwd: &Path, call: &'a Value) -> Decision<'a> {
    match checked(data, member, cwd, call) {
        Ok(d) => d,
        Err(why) => Decision::Deny(why.into()),
    }
}

fn checked<'a>(data: &Path, member: &str, cwd: &Path, call: &'a Value) -> Result<Decision<'a>, &'static str> {
    const MISSING: &str = "Antigravity did not send the tool name and arguments collab needs";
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
    let (tool, input) = match name {
        "read_file" => ("Read".into(), json!({"file_path":text(args, "Path").ok_or(MISSING)?})),
        "write_file" | "edit_file" => {
            path = Some(text(args, "Path").ok_or(MISSING)?);
            let mut input = args.clone();
            input["file_path"] = json!(path);
            ((if name == "write_file" { "Write" } else { "Edit" }).into(), input)
        }
        "run_command" => {
            let cmd = text(args, "CommandLine").ok_or(MISSING)?;
            command = Some(cmd);
            let input = match args.get("Cwd") {
                None => json!({"command":cmd}),
                Some(_) => {
                    let at = text(args, "Cwd").ok_or(MISSING)?;
                    workdir = Some(cwd.join(at).canonicalize().map_err(|_| "collab cannot verify the Antigravity command directory")?);
                    json!({"command":cmd, "workdir":at})
                }
            };
            ("Bash".into(), input)
        }
        "call_mcp_tool" => {
            let server = text(args, "ServerName").ok_or(MISSING)?;
            let tool = text(args, "ToolName").ok_or(MISSING)?;
            let input = args.get("Arguments").filter(|a| a.is_object()).ok_or(MISSING)?;
            collab = server == "collab";
            if collab && tool == "move_lines" {
                return Err("Antigravity cannot grant a single Move Lines call");
            }
            crate::harness::mcp(server, tool, input.clone())
        }
        "view_file" | "list_directory" | "grep_search" | "find_by_name" | "glob_search" | "read_url_content" => (name.into(), args.clone()),
        "invoke_subagent" | "run_workflow" | "swarm" => return Err("Antigravity subagents and workflows are disabled in collab"),
        _ => return Err("collab does not know this Antigravity tool"),
    };
    if matches!(name, "write_file" | "edit_file" | "run_command") && crate::platform::paths::planning_file(data, member).is_file() {
        return Err("Antigravity cannot write files or run commands in collab plan mode");
    }
    let at = workdir.as_deref().unwrap_or(cwd);
    if let Some(rule) = rules::verdict(data, Some(member), &tool, &input, at, false, false) {
        return Ok(match rule {
            Verdict::Deny(why) => Decision::Deny(why),
            Verdict::Ask(why) => Decision::Ask(why),
        });
    }
    if let Some(path) = path
        && !rules::in_tree(&data.join("worktrees").join(member), &cwd.join(path))
    {
        return Err("Antigravity can edit only its own worktree");
    }
    if name == "call_mcp_tool" && !collab {
        return Ok(Decision::Ask("Approve this external MCP call in collab".into()));
    }
    Ok(Decision::Allow { collab, root_command: command.filter(|_| at == cwd) })
}

pub(super) fn permission(data: &Path, member: &str, cwd: &Path, call: &Value) -> Permission {
    match decide(data, member, cwd, call) {
        Decision::Allow { collab, root_command } if collab || root_command.is_some_and(routine_read) => Permission::AllowOnce,
        Decision::Allow { .. } => Permission::Ask,
        Decision::Deny(_) => Permission::Deny,
        Decision::Ask(why) => Permission::AskRule(why),
    }
}

// Match plain words only. No shell expansion, paths, environment changes,
// options that run other programs, or separators other than &&.
pub(super) fn routine_read(command: &str) -> bool {
    command.split("&&").all(|part| {
        let mut words = part.split([' ', '\t']).filter(|word| !word.is_empty());
        let ok = match (words.next(), words.next()) {
            (Some("pwd"), None) | (Some("ls"), None | Some("-l" | "-a" | "-la" | "-al")) => true,
            (Some("git"), Some("log")) => match words.next() {
                None | Some("--oneline") => true,
                Some("-n") => words.next().is_some_and(|n| n.parse::<u16>().is_ok()) && words.next().is_none_or(|w| w == "--oneline"),
                _ => false,
            },
            // Reading worktree changes (including status) can run clean filters.
            (Some("git"), Some("diff")) => words.next() == Some("--cached") && words.next() == Some("--no-ext-diff") && words.next() == Some("--no-textconv"),
            (Some("git"), Some("show")) => words.next() == Some("--no-ext-diff") && words.next() == Some("--no-textconv"),
            _ => false,
        };
        ok && words.next().is_none()
    })
}

fn record_proof(event: &Value, data: &Path, cwd: &Path, probe: &Path) -> io::Result<()> {
    if event["cwd"].as_str().map(Path::new) != Some(cwd)
        || !probe.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("agy-"))
        || probe.canonicalize()?.parent() != Some(&data.canonicalize()?)
    {
        return Err(io::Error::other("Antigravity hook check has no private receipt directory for this worktree"));
    }
    let id = text(event, "conversationId").ok_or_else(|| io::Error::other("Antigravity hook check has no conversation ID"))?;
    fs::OpenOptions::new().write(true).create_new(true).open(probe.join("proof"))?.write_all(id.as_bytes())
}

pub(super) fn event(data: &Path, member: &str, cwd: &Path, probe: &Path, key: &str, input: &str) -> Value {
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
    let decision = if event["hookEventName"] == "PreToolUse" && event["cwd"].as_str().map(Path::new) == Some(cwd) {
        decide(data, member, cwd, &event["toolCall"])
    } else {
        Decision::Deny("collab cannot verify the Antigravity hook input".into())
    };
    match decision {
        Decision::Allow { .. } => json!({"decision":"allow"}),
        Decision::Deny(reason) => json!({"decision":"deny", "reason":reason}),
        Decision::Ask(reason) => json!({"decision":"force_ask", "reason":reason}),
    }
}
