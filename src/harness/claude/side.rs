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

//! The requests beside a member's conversation: a side question (/btw)
//! and the person's recap, with their answers and usage.

use std::io;
use std::process::Command;

use serde_json::Value;

use super::launch::command;
use crate::harness::{Kind, Launch, RECAP_PROMPT, SideAnswer, SideCost, SideQuestion, SideRun, own_env, side_prompt};

/// A side question's process (/btw) on `l.session`: a fork of it that is
/// not kept, one turn, no tool (dontAsk with nothing allowed).
pub(super) fn btw(l: &Launch, side: SideQuestion) -> io::Result<SideRun> {
    let prompt = side_prompt(&side);
    let session = side.session;
    // its collab server answers as the member but joins nothing: the
    // member's slot, tasks and reviews stay as they are
    let (mut cmd, ..) = command(l, "--btw")?;
    cmd.args(["-p", "--output-format", "json", "--resume", session, "--fork-session", "--no-session-persistence", "--max-turns", "1"])
        .args(["--permission-mode", "dontAsk"])
        .arg(prompt);
    // by its own address: the member's process can still have an older one
    let parse = if super::address::command_other(&cmd) { side_answer_other } else { side_answer };
    Ok(SideRun::Command(cmd, parse))
}

/// The person's recap as member `l`: one `claude -p` request, its usage
/// kept under `store::RECAP` with its route (`api`, as the member pays).
/// A refused login is PermissionDenied, so no recap goes on its own after
/// it.
pub(super) fn recap(l: &Launch, records: &str, api: Option<bool>) -> io::Result<SideRun> {
    Ok(recap_run(recap_command(l, RECAP_PROMPT, records), l.paths.dsn.clone(), api))
}

/// `cmd`, the recap's request, run: its usage kept in the database `dsn`,
/// an empty answer's too.
pub(super) fn recap_run(mut cmd: Command, dsn: String, api: Option<bool>) -> SideRun {
    let other = super::address::command_other(&cmd);
    let provider = if other { Some(crate::store::CLAUDE_OTHER) } else { Kind::Claude.provider() };
    SideRun::Exchange(Box::new(move |cancelled| {
        let (out, _) = crate::platform::proc::run_command(cmd.stderr(std::process::Stdio::null()), cancelled)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::Interrupted, "the recap was stopped"))?;
        let (answer, spent) = recap_answer(&out);
        if let Some((cost, used)) = spent {
            let kept = stoolap::Database::open(&dsn).and_then(crate::store::Session::new).and_then(|s| s.add_recap(cost, used, api, provider));
            if let Err(e) = kept {
                crate::log!("collab: the recap's usage was not kept: {e}");
            }
        }
        match answer {
            Ok(text) => {
                let cost = spent.map(|s| if other { SideCost::Unknown } else { SideCost::Usd(s.0) });
                Ok(SideAnswer::Text { text, cost, cached: spent.map_or(0, |s| s.1[2]), limits: Vec::new() })
            }
            Err(true) => Err(io::Error::new(io::ErrorKind::PermissionDenied, "Claude Code refused the login")),
            Err(false) => Err(io::Error::other("Claude Code gave no recap")),
        }
    }))
}

/// The recap's one request as member `l` (`claude -p`): `system` its
/// instructions in place of Claude Code's, `records` the message. No tool,
/// MCP server, settings file or kept session, at the member's model and the
/// lowest effort. It runs in the temporary folder, not the member's: the
/// request names its folder, and nothing of the repository goes with it.
/// It is not tried again: Claude Code 2.1.345 tries a 401 again eleven
/// times in 186 s, past the recap's wait; with no retry it answers in 1 s.
pub(super) fn recap_command(l: &Launch, system: &str, records: &str) -> Command {
    let mut cmd = Command::new(crate::platform::paths::claude());
    cmd.args(["-p", "--output-format", "json", "--tools", "", "--no-session-persistence", "--setting-sources", ""]).args([
        "--strict-mcp-config",
        "--max-turns",
        "1",
        "--effort",
        "low",
        "--permission-mode",
        "dontAsk",
    ]);
    if let Some(m) = l.model {
        cmd.args(["--model", m]);
    }
    cmd.arg("--system-prompt").arg(system).arg(records);
    cmd.current_dir(std::env::temp_dir());
    own_env(&mut cmd, l.paths, l.name);
    cmd.env("CLAUDE_CODE_MAX_RETRIES", "0");
    cmd
}

/// A request's cost and usage (requests, input, cached, output).
type Spent = (f64, [u64; 4]);

/// What a recap's request gave: its text, else whether the login was
/// refused: a 401 or 403, or Claude Code 2.1.345's "Not logged in" with no
/// status. And its cost and usage (requests, input, cached, output) when
/// it used any, with or without a text.
pub(super) fn recap_answer(out: &[u8]) -> (Result<String, bool>, Option<Spent>) {
    let Some(r) = btw_result(out) else { return (Err(false), None) };
    let refused = || matches!(r["api_error_status"].as_u64(), Some(401 | 403)) || r["result"].as_str().is_some_and(|t| t.starts_with("Not logged in"));
    let text = r["result"].as_str().filter(|t| r["is_error"] != true && !t.trim().is_empty()).map(str::to_owned).ok_or_else(refused);
    let u = &r["usage"];
    let n = |k: &str| u[k].as_u64().unwrap_or_default();
    let input = n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
    let (cost, used) = (r["total_cost_usd"].as_f64().unwrap_or_default(), [1, input, n("cache_read_input_tokens"), n("output_tokens")]);
    (text, (cost > 0.0 || used[1..].iter().any(|&v| v > 0)).then_some((cost, used)))
}

pub fn btw_result(out: &[u8]) -> Option<Value> {
    match serde_json::from_slice(out).ok()? {
        Value::Array(events) => events.into_iter().rfind(|e| e["type"] == "result"),
        r => Some(r),
    }
}

pub(crate) fn side_answer(out: &[u8]) -> Option<SideAnswer> {
    let mut r = btw_result(out)?;
    Some(match r.get_mut("result").map(Value::take).unwrap_or_default() {
        Value::String(text) if r["is_error"] != true && !text.trim().is_empty() => SideAnswer::Text {
            text,
            cost: Some(SideCost::Usd(r["total_cost_usd"].as_f64().unwrap_or_default())),
            cached: r["usage"]["cache_read_input_tokens"].as_u64().unwrap_or_default(),
            limits: Vec::new(),
        },
        _ => SideAnswer::Empty(r["subtype"].as_str().unwrap_or("no answer").into()),
    })
}

/// The same from another API address, where Claude Code's dollars mean nothing.
fn side_answer_other(out: &[u8]) -> Option<SideAnswer> {
    let mut answer = side_answer(out)?;
    if let SideAnswer::Text { cost, .. } = &mut answer {
        *cost = Some(SideCost::Unknown);
    }
    Some(answer)
}
