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

use std::io;
use std::path::Path;

use serde_json::{Value, json};

use crate::platform::paths::Paths;

/// Permission choices the person saved for the group, one per line.
pub const ALLOWED: &str = "allowed";
const AGY_COMMANDS: &str = "collab:antigravity:run_command";

/// The allow rules Claude Code suggests with a permission request, as
/// `--allowedTools` takes them.
pub fn allow_rules(suggestions: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for s in suggestions.as_array().into_iter().flatten().filter(|s| s["type"] == "addRules" && s["behavior"] == "allow") {
        for r in s["rules"].as_array().into_iter().flatten() {
            let Some(tool) = r["toolName"].as_str() else { continue };
            out.push(match r["ruleContent"].as_str() {
                Some(c) => format!("{tool}({c})"),
                None => tool.to_owned(),
            });
        }
    }
    out.retain(|rule| !rule.trim_start().starts_with("collab:"));
    out
}

/// Claude Code's suggestions for a request, with an allow rule added when
/// they have none (an edit's only switches the session to acceptEdits, some
/// commands' are empty), so that always is always a rule the group keeps:
/// the exact command for Bash, the tool otherwise. A command of several
/// lines gets none: `allowed` keeps a rule a line, so its lines would come
/// back as rules of their own.
pub(crate) fn with_rule(suggestions: Value, tool: &str, input: &Value) -> Value {
    if !allow_rules(&suggestions).is_empty() {
        return suggestions;
    }
    let rule = match input["command"].as_str() {
        Some(c) if tool == "Bash" && c.contains(['\n', '\r']) => return suggestions,
        Some(c) if tool == "Bash" => json!({"toolName": tool, "ruleContent": c}),
        _ => json!({"toolName": tool}),
    };
    let mut all = suggestions.as_array().cloned().unwrap_or_default();
    all.push(json!({"type": "addRules", "rules": [rule], "behavior": "allow", "destination": "session"}));
    Value::Array(all)
}

/// The group's kept rules. Each goes to claude's argv after --allowedTools:
/// a line starting with - would be a flag there, so it is not one.
pub fn allowed(paths: &Paths) -> Vec<String> {
    let mut rules = kept_permissions(paths);
    rules.retain(|rule| !rule.starts_with("collab:"));
    rules
}

fn kept_permissions(paths: &Paths) -> Vec<String> {
    std::fs::read_to_string(paths.data.join(ALLOWED))
        .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('-')).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Keeps `rules` among the group's, each once; one with a line break is
/// not kept, as its lines would read as rules of their own.
pub fn keep_allowed(paths: &Paths, rules: &[String]) -> io::Result<()> {
    keep_permissions(paths, rules.iter().map(String::as_str).filter(|rule| !rule.trim_start().starts_with("collab:")))
}

fn keep_permissions<'a>(paths: &Paths, rules: impl IntoIterator<Item = &'a str>) -> io::Result<()> {
    let mut all = kept_permissions(paths);
    let before = all.len();
    for r in rules {
        if !r.contains(['\n', '\r']) && !all.iter().any(|line| line == r) {
            all.push(r.to_owned());
        }
    }
    if all.len() == before {
        return Ok(());
    }
    std::fs::write(paths.data.join(ALLOWED), all.join("\n") + "\n")
}

pub(crate) fn antigravity_commands_allowed(data: &Path) -> bool {
    std::fs::read_to_string(data.join(ALLOWED)).is_ok_and(|text| text.lines().any(|line| line.trim() == AGY_COMMANDS))
}

pub(crate) fn allow_antigravity_commands(paths: &Paths) -> io::Result<()> {
    keep_permissions(paths, [AGY_COMMANDS])
}

#[cfg(test)]
mod tests;
