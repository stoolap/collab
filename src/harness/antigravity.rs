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
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc::Sender};

use serde_json::{Value, json};

use super::{Features, Harness, Launch, Started, acp, own_env};
use crate::runtime::mcp::Query;
use crate::runtime::member::AgentEvent;
use crate::runtime::worktree::prompt_file;
use crate::trust::{self, Snapshot};

pub(super) const FEATURES: Features = Features {
    prefix: "google/",
    icon: "provider:google",
    models: &[],
    listed: None,
    versions: &[],
    bare_aliases: false,
    diff_by_command: true,
    auto_compact: true,
    plan_price: None,
    plan_mode_tool: true,
    context: false,
    context_total_only: Some("Antigravity does not report context by category."),
    rewind: false,
    jobs: false,
    steer_jobs: false,
    suggestions: false,
    side_chat: None,
    recap: None,
    records_requests: false,
    idle_compaction: true,
    plan_marker: Some(PLAN_NOTE),
    mode: Some(mode),
    bare_model: true,
    prompt_attested: false,
    stop_ends_start: true,
    trust_blocks_start: true,
    lost_session: None,
    mcp_news: super::McpNews::OnSession,
    move_lines_asks: false,
    always_allow: false,
    billing: super::Billing::Quota,
    turn_tokens: true,
    turns_usage: false,
    efforts: Some(&["low", "medium", "high", "xhigh", "default"]),
    default_effort: Some("default · Antigravity session default"),
    speed: None,
    effort_change: None,
    catalog_ids: true,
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
    let old_dir = match (l.hub, l.session) {
        (Some(hub), Some(id)) => hub
            .try_read(|store| store.session_cwd(l.name, id))
            .ok_or_else(|| io::Error::other("The session record is busy. Send the member another message to try again."))?
            .map_err(io::Error::other)?
            .map(PathBuf::from),
        _ => None,
    };
    start_with(cmd, l, crate::platform::run::get().cli()?, old_dir, ix, events)
}

/// Each tool set and the suffix that keeps it in the conversation's stored
/// prompt. The suffix is not sent to the model. Oldest first.
const TOOL_SETS: [(&str, Query); 12] = [
    ("\ncollab tool set: task edits", Query::TaskEdits),
    ("\ncollab tool set: task edits compare shots", Query::CompareShots),
    ("\ncollab tool set: task edits compare shots quick", Query::Quick),
    ("\ncollab tool set: task edits compare shots quick browser", Query::Browser),
    ("\ncollab tool set: task edits compare shots quick browser interact", Query::Interact),
    ("\ncollab tool set: task edits compare shots quick browser interact-site", Query::InteractSite),
    ("\ncollab tool set: task edits compare shots quick outside", Query::QuickOutside),
    ("\ncollab tool set: task edits compare shots quick browser interact-site outside", Query::InteractSiteOutside),
    ("\ncollab tool set: task edits compare shots quick follows", Query::QuickFollows),
    ("\ncollab tool set: task edits compare shots quick outside follows", Query::QuickOutsideFollows),
    ("\ncollab tool set: task edits compare shots quick browser interact follows", Query::InteractFollows),
    ("\ncollab tool set: task edits compare shots quick browser interact-site outside follows", Query::InteractSiteOutsideFollows),
];

/// The tool set of the conversation whose stored prompt is `kept`: none if
/// it began before the first. A new conversation takes the newest.
fn tool_set(kept: Option<&str>) -> Option<(&'static str, Query)> {
    // No verified path from an ACP MCP image block to its model.
    let newest = match Query::newest() {
        Query::VisualFollows => Query::InteractFollows,
        Query::SiteOutsideFollows => Query::InteractSiteOutsideFollows,
        set => set,
    };
    TOOL_SETS.into_iter().find(|(suffix, set)| kept.map_or(*set == newest, |kept| kept.ends_with(suffix)))
}

fn start_with(mut cmd: Command, l: &Launch, exe: &Path, old_dir: Option<PathBuf>, ix: usize, events: &Sender<(usize, AgentEvent)>) -> io::Result<Started> {
    if l.origin.is_some() || l.rewind_at.is_some() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "Antigravity cannot copy or rewind an outside session"));
    }
    let keys = trust::decide(l.paths, trust_sources(l.dir, &[])).map_err(|reason| io::Error::new(io::ErrorKind::PermissionDenied, reason))?;
    let proved_cwd = crate::platform::paths::canonical(l.dir)?;
    let old_dir = old_dir.filter(|dir| dir.is_absolute()).and_then(|dir| crate::platform::paths::canonical(&dir).ok());
    let why_new = l.session.and_then(|_| match &old_dir {
        None => Some("the previous Antigravity session has no verified directory".to_owned()),
        Some(dir) if *dir != proved_cwd => {
            trust::decide(l.paths, trust_sources(dir, &[])).err().map(|reason| format!("the previous Antigravity session directory was {reason}"))
        }
        Some(_) => None,
    });
    let previous = l.session.filter(|_| why_new.is_none());
    let cwd = l.dir.canonicalize()?;
    let data = l.paths.data.canonicalize()?;
    let fixed_plan = l.hub.is_some_and(|hub| hub.fixed_acp_plan());
    let files = Arc::new(hooks::HookFiles::install(&data, l.name, &cwd, exe, fixed_plan)?);
    let kept = previous.and_then(|_| std::fs::read_to_string(prompt_file(l.paths, l.name)).ok()).unwrap_or_default();
    let personal_command = previous.is_none() || kept.contains(crate::runtime::mcp::PERSONAL_COMMAND);
    let brief = crate::runtime::mcp::keep_plan_post(brief(l.name, personal_command), &kept);
    let brief = crate::runtime::mcp::keep_query_rule(brief, &kept);
    let system = format!("{brief}\n\n{}", l.place);
    let set = tool_set(previous.map(|_| kept.as_str()));
    let mut args = vec![json!("mcp"), json!("--as"), json!(l.name), json!("--acp")];
    if let Some((_, set)) = set {
        args.push(json!(format!("--{}", set.name())));
    }
    args.push(json!(l.paths.root));
    let mut session = json!({
        "cwd": cwd,
        "mcpServers": [{"name":"collab", "command":exe, "args":args, "env":[]}],
        "additionalDirectories": [files.workspace],
        "_meta": {"antigravity": {"systemPrompt": {"append": system}}}
    });
    if let Some(id) = previous {
        session["sessionId"] = json!(id);
    }
    let checked = files.clone();
    let probe = acp::StartupProbe {
        prompt: files.prompt.clone(),
        cwd: proved_cwd,
        why_new,
        capabilities: |caps| {
            if caps["sessionCapabilities"]["additionalDirectories"].is_object() && caps["_meta"]["antigravity"]["systemPrompt"]["append"] == true {
                Ok(())
            } else {
                Err(io::Error::other("Antigravity ACP does not support adding the collab hook directory and member instructions"))
            }
        },
        verify: Box::new(move |id| checked.verify(id, old_dir.as_deref())),
    };
    let name = l.name.to_owned();
    // Plan mode is checked by its file, so this holds after a plan too.
    let edits = l.edits;
    let usage = events.clone();
    let member = l.name.to_owned();
    let forward = l.hub.map(|hub| hub.personal_mcp.clone()).unwrap_or_default();
    cmd.current_dir(&cwd).env("COLLAB_MEMBER", l.name).stderr(Stdio::null());
    own_env(&mut cmd, l.paths, l.name);
    let opts = acp::Options {
        session,
        model_config: Some("model".into()),
        effort_config: Some("thought_level".into()),
        permission: Box::new(move |call| {
            let _keep_hooks = &files;
            hooks::permission(&data, &name, &cwd, edits, fixed_plan, call)
        }),
        usage: Some(Box::new(move |v| {
            let _ = usage.send((ix, AgentEvent::Used(tokens(v))));
        })),
        // a call of a person's MCP tool names its server and tool as the
        // card does
        shown: Some(Box::new(move |tool, input| crate::runtime::forward::acp_line(&forward, &member, tool, input))),
    };
    let notices = l
        .hub
        .map(|hub| {
            hub.try_read(crate::store::Session::database)
                .ok_or_else(|| io::Error::other("The session record is busy. Send the member another message to try again."))
                .map(|db| (hub.personal_mcp.clone(), db, l.name.to_owned()))
        })
        .transpose()?;
    let mut client = acp::start_with_probe(cmd, opts, Some(probe), notices, ix, events.clone())?;
    client.set_mode(mode(l.mode))?;
    if let Some(model) = l.model.and_then(|m| m.strip_prefix(FEATURES.prefix)).filter(|m| !m.is_empty()) {
        client.set_model(Some(model))?;
    }
    if let Some(effort) = l.effort.filter(|e| EFFORTS.contains(e)) {
        client.set_effort(Some(effort))?;
    }
    use std::fmt::Write as _;
    let mut prompt = system;
    for key in keys {
        let _ = write!(prompt, "\nproject settings: {key}");
    }
    if let Some((suffix, set)) = set {
        client.quick_tasks = set >= Query::Quick;
        prompt.push_str(suffix);
    }
    Ok(Started { proc: Box::new(client), prompt: Some(prompt), first_note_brief: None, resuming: previous.is_some(), other_address: false })
}

/// Antigravity loaded launchers from its current and additional directories.
/// It did not load a parent directory in the one measured layout. Additional
/// user directories belong here, not the temp directory of Collab's own hook.
pub fn trust_sources(cwd: &Path, extra: &[&Path]) -> io::Result<Vec<Snapshot>> {
    let mut snapshots = Vec::new();
    for dir in std::iter::once(cwd).chain(extra.iter().copied()) {
        snapshots.extend(trust::scan(dir, &[".agents/mcp_config.json", ".agents/hooks.json"], false)?);
        snapshots.extend(trust::scan_tree(dir, Path::new(".agents/plugins"))?);
    }
    Ok(snapshots)
}

pub(crate) const PLAN_NOTE: &str =
    "[collab] To plan, call `plan_mode` and end the turn. In plan mode, submit the plan with `post` kind `plan`. End the turn and wait for approval.";

pub(crate) const PLAN_TURN: &str =
    "You are in plan mode. Read what the work touches. Submit the plan with `post` kind `plan`. End the turn and wait for approval.";

/// The brief as member `name` reads it: Antigravity's own edit tools and
/// plan submission. Its hook refuses `move_lines`.
fn brief(name: &str, personal_command: bool) -> String {
    use crate::runtime::mcp::{Brief, Idle};
    Brief {
        agents: "several coding agents",
        plan: "starts in plan mode. Call `plan_mode` and end your turn. In the next turn, read what the work touches. \
Submit the plan with `post` kind `plan`. End your turn and wait for the user's approval.",
        edits: format_args!("{} and {}", tools::EDIT, tools::WRITE),
        moves: false,
        idle: Idle::EndTurn(""),
    }
    .render(name, personal_command)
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
    hooks::event(data, member, cwd, probe, key, false, input)
}

/// `hook` for a member started with `--permission-mode plan`.
pub fn plan_hook(data: &Path, member: &str, cwd: &Path, probe: &Path, key: &str, input: &str) -> Value {
    hooks::event(data, member, cwd, probe, key, true, input)
}

#[cfg(test)]
mod tests;
