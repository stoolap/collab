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

//! Native tool names shared by the hook, ACP permissions and tool headings.

use std::borrow::Cow;
use std::path::Path;

use serde_json::Value;

#[derive(Clone, Copy)]
pub(super) enum Policy {
    Read,
    Change(&'static str),
    Command,
    McpTool,
    McpResource { read: bool },
    Steps,
    Search,
    Deny(&'static str),
    Legacy,
}

enum Heading {
    Name,
    Path { lines: bool },
    Field(&'static str),
    McpTool,
    Resource,
    Steps,
}

/// The tools that change files, as the member's brief names them.
pub(super) const EDIT: &str = "edit_file";
pub(super) const WRITE: &str = "write_file";

// A name is recorded once, with its rule and the fields used in its heading.
// Only fields needed for decisions or headings belong here.
fn tool(name: &str) -> Option<(Policy, Heading)> {
    const GROUP: &str = "Antigravity cannot run subagents or workflows in collab. Use collab task to split work and collab post to contact a member.";
    Some(match name {
        "read_file" => (Policy::Read, Heading::Path { lines: true }),
        WRITE => (Policy::Change("Write"), Heading::Path { lines: false }),
        EDIT => (Policy::Change("Edit"), Heading::Path { lines: false }),
        "run_command" => (Policy::Command, Heading::Field("CommandLine")),
        "manage_task" => (Policy::Deny("collab cannot stop Antigravity background tasks. Run a foreground command instead."), Heading::Field("Action")),
        "call_mcp_tool" => (Policy::McpTool, Heading::McpTool),
        "list_resources" => (Policy::McpResource { read: false }, Heading::Field("ServerName")),
        "read_resource" => (Policy::McpResource { read: true }, Heading::Resource),
        "update_steps" => (Policy::Steps, Heading::Steps),
        "search_web" => (Policy::Search, Heading::Field("query")),
        "ask_question" => (Policy::Deny("To ask the person a question, use collab post with kind question."), Heading::Name),
        "schedule" => (Policy::Deny("Antigravity schedules are disabled in collab. Use collab task with at."), Heading::Name),
        "define_subagent" => (Policy::Deny(GROUP), Heading::Field("Name")),
        "invoke_subagent" => (Policy::Deny(GROUP), Heading::Field("TypeName")),
        "manage_subagents" => (Policy::Deny(GROUP), Heading::Field("Action")),
        "send_message" => (Policy::Deny(GROUP), Heading::Field("Recipient")),
        "run_workflow" => (Policy::Deny(GROUP), Heading::Field("Description")),
        "swarm" => (Policy::Deny(GROUP), Heading::Field("action")),
        // Existing compatibility names. The current captures do not prove
        // that other agy versions cannot send them.
        "view_file" | "list_directory" | "grep_search" | "find_by_name" | "glob_search" | "read_url_content" => (Policy::Legacy, Heading::Name),
        _ => return None,
    })
}

pub(super) fn policy(name: &str) -> Option<Policy> {
    tool(name).map(|(policy, _)| policy)
}

pub(crate) fn tool_summary(name: &str, args: &Value, cwd: &Path) -> Option<String> {
    let (_, heading) = tool(name)?;
    let field = |key| args[key].as_str().unwrap_or_default();
    let detail = match heading {
        Heading::Name => Cow::Borrowed(""),
        Heading::Field(key) => Cow::Borrowed(field(key)),
        Heading::Path { lines } => {
            let path = field("Path");
            let relative = Path::new(path).strip_prefix(cwd).ok();
            let path = relative.map_or(Cow::Borrowed(path), Path::to_string_lossy);
            if let (true, Some(first), Some(last)) = (lines && !path.is_empty(), args["StartLine"].as_u64(), args["EndLine"].as_u64()) {
                Cow::Owned(format!("{path}:{first}-{last}"))
            } else {
                path
            }
        }
        Heading::McpTool if field("ServerName") == "collab" => {
            return Some(field("ToolName").lines().find(|line| !line.is_empty()).unwrap_or(name).to_owned());
        }
        Heading::McpTool => Cow::Owned(format_args_pair(field("ServerName"), field("ToolName"))),
        Heading::Resource => Cow::Owned(format_args_pair(field("ServerName"), field("Uri"))),
        Heading::Steps => match args["steps"].as_array() {
            Some(steps) => match steps.iter().find(|step| step["status"] == "in_progress").and_then(|step| step["title"].as_str()) {
                Some(title) => Cow::Borrowed(title),
                None => Cow::Owned(format!("{} steps", steps.len())),
            },
            None => Cow::Borrowed(""),
        },
    };
    let detail = first_line(&detail);
    Some(if detail.is_empty() { name.to_owned() } else { format!("{name} {detail}") })
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

fn format_args_pair(first: &str, second: &str) -> String {
    match (first_line(first), first_line(second)) {
        ("", value) | (value, "") => value.to_owned(),
        (first, second) => format!("{first} {second}"),
    }
}
