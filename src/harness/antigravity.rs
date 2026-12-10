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
    plan_price: None,
    plan_mode_tool: false,
    context: false,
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
    let brief = crate::runtime::mcp::BRIEF.replace("{name}", l.name).replace("{idle}", crate::runtime::mcp::IDLE_MANAGED);
    let system = format!("{brief}\n\n{}", l.place);
    let mut session = json!({
        "cwd": cwd,
        "mcpServers": [{"name":"collab", "command":exe, "args":["mcp", "--as", l.name, "--managed", l.paths.root], "env":[]}],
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
    let usage = events.clone();
    cmd.current_dir(&cwd).env("COLLAB_MEMBER", l.name).stderr(Stdio::null());
    own_env(&mut cmd, l.paths, l.name);
    git_read_env(&mut cmd);
    let opts = acp::Options {
        session,
        model_config: Some("model".into()),
        effort_config: Some("thought_level".into()),
        permission: Box::new(move |call| {
            let _keep_hooks = &files;
            hooks::permission(&data, &name, &cwd, call)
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

// The ACP read list admits Git commands without explicit pager, fsmonitor,
// or signing options. Disable those helpers in this member's environment.
fn git_read_env(cmd: &mut Command) {
    let key = "GIT_CONFIG_PARAMETERS";
    let mut git = cmd.get_envs().find(|(k, _)| *k == key).map_or_else(|| std::env::var_os(key), |(_, v)| v.map(ToOwned::to_owned)).unwrap_or_default();
    git.push(" 'core.fsmonitor'='false' 'log.showSignature'='false'");
    cmd.env(key, git).env("GIT_PAGER", "cat").env("GIT_OPTIONAL_LOCKS", "0");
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
