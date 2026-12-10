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

//! The Antigravity adapter supplies launch parameters and policy to ACP.

mod hooks;
mod tools;

pub(crate) use tools::tool_summary;

use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc::Sender};

use serde_json::{Value, json};

use super::{Features, Harness, Launch, Started, acp, own_env};
use crate::runtime::agents::AgentEvent;

pub(super) const FEATURES: Features = Features {
    prefix: "google/",
    icon: "provider:google",
    models: &[],
    listed: None,
    versions: &[],
    bare_aliases: false,
    diff_by_command: true,
    auto_compact: false,
    plan_price: None,
    plan_mode_tool: true,
    context: false,
    context_total_only: Some("Antigravity does not report context by category."),
    rewind: false,
    jobs: false,
    suggestions: false,
    side_chat: None,
};

pub(crate) const PROGRAM: &str = "agy";
pub const INSTALL_URL: &str = "https://antigravity.google/docs/getting-started/?tab=cli#download-and-install";
pub(super) const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];

pub(crate) fn mode(mode: &str) -> &str {
    match mode {
        "acceptEdits" => "accept-edits",
        "plan" | "accept-edits" => mode,
        _ => "default",
    }
}

pub(super) fn start(l: &Launch, ix: usize, events: &Sender<(usize, AgentEvent)>) -> io::Result<Started> {
    let mut cmd = Command::new(PROGRAM);
    cmd.arg("acp");
    start_with(cmd, l, &crate::platform::paths::exe()?, ix, events)
}

fn start_with(mut cmd: Command, l: &Launch, exe: &Path, ix: usize, events: &Sender<(usize, AgentEvent)>) -> io::Result<Started> {
    if l.origin.is_some() || l.rewind_at.is_some() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "Antigravity cannot copy or rewind an outside session"));
    }
    let cwd = l.dir.canonicalize()?;
    let data = l.paths.data.canonicalize()?;
    let files = Arc::new(hooks::HookFiles::install(&data, l.name, &cwd, exe)?);
    let system = format!("{}\n\n{}", brief(l.name), l.place);
    let mut session = json!({
        "cwd": cwd,
        "mcpServers": [{"name":"collab", "command":exe, "args":["mcp", "--as", l.name, "--acp", l.paths.root], "env":[]}],
        "additionalDirectories": [files.workspace],
        "_meta": {"antigravity": {"systemPrompt": {"append": system}}}
    });
    if let Some(id) = l.session {
        session["sessionId"] = json!(id);
    }
    let checked = files.clone();
    let probe = acp::StartupProbe {
        prompt: files.prompt.clone(),
        capabilities: |caps| {
            if caps["sessionCapabilities"]["additionalDirectories"].is_object() && caps["_meta"]["antigravity"]["systemPrompt"]["append"] == true {
                Ok(())
            } else {
                Err(io::Error::other("Antigravity ACP does not support adding the collab hook directory and member instructions"))
            }
        },
        verify: Box::new(move |id| checked.verify(id)),
    };
    let name = l.name.to_owned();
    // Plan mode is checked by its file, so this holds after a plan too.
    let edits = l.edits;
    let usage = events.clone();
    cmd.current_dir(&cwd).env("COLLAB_MEMBER", l.name).stderr(Stdio::null());
    own_env(&mut cmd, l.paths, l.name);
    let opts = acp::Options {
        session,
        model_config: Some("model".into()),
        effort_config: Some("thought_level".into()),
        permission: Box::new(move |call| {
            let _keep_hooks = &files;
            hooks::permission(&data, &name, &cwd, edits, call)
        }),
        usage: Some(Box::new(move |v| {
            let _ = usage.send((ix, AgentEvent::Used(tokens(v))));
        })),
    };
    let mut client = acp::start_with_probe(cmd, opts, Some(probe), ix, events.clone())?;
    client.set_mode(mode(l.mode))?;
    if let Some(model) = l.model.and_then(|m| m.strip_prefix(FEATURES.prefix)).filter(|m| !m.is_empty()) {
        client.set_model(Some(model))?;
    }
    if let Some(effort) = l.effort.filter(|e| EFFORTS.contains(e)) {
        client.set_effort(Some(effort))?;
    }
    Ok(Started { proc: Box::new(client), prompt: Some(system), resuming: l.session.is_some() })
}

pub(crate) const PLAN_NOTE: &str =
    "[collab] To plan, call `plan_mode` and end the turn. In plan mode, submit the plan with `post` kind `plan`. End the turn and wait for approval.";

pub(crate) const PLAN_TURN: &str =
    "You are in plan mode. Read what the work touches. Submit the plan with `post` kind `plan`. End the turn and wait for approval.";

/// The brief as member `name` reads it: Antigravity's own edit tools and
/// plan submission. Its hook refuses `move_lines`.
fn brief(name: &str) -> String {
    use crate::runtime::mcp::{BRIEF, CLAUDE_AGENTS, EDIT_WRITE, FULL_SET, IDLE_MANAGED, MOVE_LINES, PLAN_MODE};
    const PLAN_POST: &str = "starts in plan mode. Call `plan_mode` and end your turn. In the next turn, read what the work touches. \
Submit the plan with `post` kind `plan`. End your turn and wait for the user's approval.";
    let edit = format!("Change files with {} and {},", tools::EDIT, tools::WRITE);
    let words = [(CLAUDE_AGENTS, "several coding agents"), (PLAN_MODE, PLAN_POST), (EDIT_WRITE, &edit), (MOVE_LINES, "")];
    let brief = words.iter().fold(BRIEF.to_owned(), |b, (claude, own)| b.replace(claude, own));
    brief.replace("{name}", name).replace("{idle}", &IDLE_MANAGED.replace(FULL_SET, ""))
}

fn tokens(usage: &Value) -> [u64; 4] {
    let n = |key| usage[key].as_u64().unwrap_or_default();
    let cache = n("cachedReadTokens");
    // The recorded `inputTokens` exclude cache reads and writes. ACP does not
    // supply the number of underlying requests in this turn.
    [0, n("inputTokens").saturating_add(cache).saturating_add(n("cachedWriteTokens")), cache, n("outputTokens")]
}

/// Entry point for the collab binary called by the provider's hooks.
pub fn hook(data: &Path, member: &str, cwd: &Path, probe: &Path, key: &str, input: &str) -> Value {
    hooks::event(data, member, cwd, probe, key, input)
}

#[cfg(test)]
mod tests;
