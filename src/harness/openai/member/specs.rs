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

//! The tool specs a session sends: how they are made, and what kept ones
//! offer.

use serde_json::Value;
use serde_json::value::RawValue;

use crate::harness::native::prompt;

/// The tools a session keeps sending: `kept`, or those of before view_image
/// (no view_image) if it kept none or they are not JSON.
pub(super) fn kept_tools(kept: Option<String>) -> Box<RawValue> {
    kept.and_then(|t| RawValue::from_string(t).ok()).unwrap_or_else(|| tools(false, false))
}

/// `tools_with` no MCP tool: a session's tools before its first turn
/// offers them.
pub(super) fn tools(images: bool, web: bool) -> Box<RawValue> {
    tools_with(images, web, &[], false, false, false, false)
}

/// The tools the model is given: its own (view_image if `images`), then
/// collab's in `mcp::TOOLS`'s order, but `wait` (collab runs the member),
/// then `mcp`, the MCP tools' specs; then the service's web search if
/// `web`. Made the same for a turn, a turn in plan mode and a side
/// question, so the prompt cache serves all.
pub(super) fn tools_with(images: bool, web: bool, mcp: &[Value], questions: bool, job_status: bool, task_edits: bool, compare_shots: bool) -> Box<RawValue> {
    let mut collab: Vec<Value> = prompt::collab_tools(images, questions, task_edits, compare_shots)
        .iter()
        .map(|t| serde_json::json!({"type": "function", "name": t["name"], "description": t["description"], "strict": false, "parameters": t["inputSchema"]}))
        .collect();
    if job_status && let Ok(spec) = serde_json::from_str(prompt::JOB_STATUS) {
        collab.push(spec);
    }
    if mcp.iter().any(is_site_browser) {
        crate::runtime::mcp::with_site_asks(&mut collab);
    }
    collab.extend_from_slice(mcp);
    super::super::turn::specs(&collab, images, web)
}

pub(super) fn browser_spec() -> Value {
    use crate::runtime::mcp::Query;
    browser_spec_of(if crate::platform::browser::SITE_SUPPORTED { Query::Site } else { Query::Visual })
}

pub(super) fn browser_spec_of(set: crate::runtime::mcp::Query) -> Value {
    let mut spec = crate::runtime::mcp::browser_spec_of(set);
    let parameters = spec["inputSchema"].take();
    serde_json::json!({"type":"function", "name":spec["name"], "description":spec["description"], "strict":false, "parameters":parameters})
}

pub(in crate::harness::openai) fn has_questions(specs: &RawValue) -> bool {
    has_function(specs, "ask")
}

pub(in crate::harness::openai) fn kept_browser(specs: &RawValue) -> Option<Value> {
    let mut all: Vec<Value> = serde_json::from_str(specs.get()).ok()?;
    let Value::Array(tools) = all.first_mut()?.get_mut("tools")?.take() else { return None };
    tools.into_iter().find(|t| t["name"] == "browser" && t["type"] == "function")
}

pub(in crate::harness::openai) fn is_site_browser(spec: &Value) -> bool {
    spec["name"] == "browser" && spec["description"].as_str().is_some_and(|description| description.contains(crate::runtime::mcp::SITE_DESCRIPTION))
}

pub(super) fn has_function(specs: &RawValue, name: &str) -> bool {
    serde_json::from_str::<Vec<Value>>(specs.get())
        .is_ok_and(|list| list.iter().any(|t| t["type"] == "namespace" && t["tools"].as_array().is_some_and(|tools| tools.iter().any(|t| t["name"] == name))))
}

pub(in crate::harness::openai) fn has_task_edits(specs: &RawValue) -> bool {
    serde_json::from_str::<Vec<Value>>(specs.get()).is_ok_and(|list| {
        list.iter().filter_map(|t| t["tools"].as_array()).flatten().any(|t| t["name"] == "post" && t["parameters"]["properties"]["retry"].is_object())
    })
}
