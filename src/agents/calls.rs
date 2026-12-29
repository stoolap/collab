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

//! How a member's tool call reads on the screens: its icon and target kind,
//! its one-line summary, and which calls the stream leaves out.

use std::path::Path;

use serde_json::Value;

use crate::harness;

/// A TodoWrite's plan in a line: how many of its items are done of all,
/// and the one in progress as Claude Code words it at work ("2/5 · Running
/// the tests"); None once every item is done, or for no items.
pub fn plan(input: &Value) -> Option<String> {
    let todos = input["todos"].as_array().filter(|t| !t.is_empty())?;
    let done = todos.iter().filter(|t| t["status"] == "completed").count();
    if done == todos.len() {
        return None;
    }
    let count = format!("{done}/{}", todos.len());
    Some(match todos.iter().find(|t| t["status"] == "in_progress") {
        Some(t) => format!("{count} · {}", t["activeForm"].as_str().or(t["content"].as_str()).unwrap_or_default()),
        None => count,
    })
}

/// Tern's tool icon and target presentation. No argument or display text is stored here.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolStyle {
    Unknown,
    Mcp,
    Collab,
    MoveLines,
    Command,
    Read,
    Write,
    Edit,
    Grep,
    Glob,
    WebSearch,
    WebFetch,
    Task,
    Todo,
    List,
    Image,
    Skill,
    Search,
    Find,
    Eval,
    Python,
    Lsp,
    Proc,
    Memory,
}

impl ToolStyle {
    pub(crate) fn for_call(name: &str, input: &Value) -> Self {
        if name == "call_mcp_tool" && input["ServerName"] == "collab" {
            return if input["ToolName"] == "move_lines" { Self::MoveLines } else { Self::Collab };
        }
        Self::from_name(name)
    }

    pub(crate) fn from_name(name: &str) -> Self {
        use ToolStyle::*;
        match name {
            "Bash" | "bash" | "shell" | "run_command" | "Run a command" => Command,
            "Read" | "read" | "read_file" | "view_file" | "Read a file" => Read,
            "Write" | "write" | "write_file" | "Write a file" => Write,
            "Edit"
            | "edit"
            | "MultiEdit"
            | "NotebookEdit"
            | "edit_file"
            | "apply_patch"
            | "Change files"
            | "Edit a file"
            | "Edit a file in several places"
            | "Edit a notebook" => Edit,
            "Grep" | "grep" | "grep_search" | "Search file contents" => Grep,
            "Glob" | "glob" | "find_by_name" | "glob_search" | "Find files" => Glob,
            "WebSearch" | "search_web" | "Search the web" => WebSearch,
            "WebFetch" | "read_url_content" | "Fetch a web page" | "web" | "fetch" | "browser" => WebFetch,
            "Task" | "task" | "Agent" | "Start a subagent" | "define_subagent" | "invoke_subagent" | "manage_subagents" => Task,
            "TodoWrite" | "todo" | "update_steps" | "Update the task list" => Todo,
            "list_directory" | "ls" | "List a directory" => List,
            "view_image" | "image" => Image,
            "Skill" | "skill" => Skill,
            "ToolSearch" | "search" => Search,
            "find" => Find,
            "eval" => Eval,
            "python" => Python,
            "lsp" | "LSP" => Lsp,
            "proc" => Proc,
            "memory" => Memory,
            "mcp__collab__move_lines" | "collab · move_lines" => MoveLines,
            "collab" => Collab,
            "call_mcp_tool" | "list_resources" | "read_resource" | "Call an MCP tool" | "List MCP resources" | "Read an MCP resource" => Mcp,
            // Direct Collab tools have one component after the prefix. A forwarded tool has a server and a tool.
            name if name.strip_prefix("mcp__collab__").is_some_and(|tail| !tail.contains("__")) => Collab,
            name if name.starts_with("collab · ") => Collab,
            name if name.starts_with("mcp__") || name.contains(" · ") => Mcp,
            _ => Unknown,
        }
    }

    /// Match the headings in old transcript entries, which have no tool identity.
    pub(crate) fn from_heading(name: &str, line: &str) -> Self {
        if line.strip_prefix("Move ").and_then(|s| s.split_once(" lines:")).is_some_and(|(n, _)| n.bytes().all(|b| b.is_ascii_digit())) {
            return Self::MoveLines;
        }
        const COLLAB: &[&str] = &[
            "Return task ",
            "Drop task ",
            "Claim task ",
            "Finish task ",
            "Approve task ",
            "Approve plan ",
            "Send back task ",
            "Send back plan ",
            "Add task:",
            "Change acceptance criteria for task ",
            "Post ",
            "Search group history:",
            "Read group history",
            "Enter plan mode",
            "Merge approved branch",
            "Restart collab:",
            "Record task ",
            "Name session:",
            "Poll group:",
            "Vote in poll ",
            "Use collab tool",
        ];
        if COLLAB.iter().any(|prefix| line.starts_with(prefix)) {
            Self::Collab
        } else if line.strip_prefix(name).is_some_and(|rest| rest.starts_with(" · ")) {
            Self::Mcp
        } else {
            Self::from_name(name)
        }
    }

    pub(crate) fn name(self, label: &str) -> std::borrow::Cow<'_, str> {
        use ToolStyle::*;
        match self {
            Unknown | Mcp => {
                let label = if label.bytes().any(|b| b.is_ascii_uppercase()) || !label.is_ascii() {
                    std::borrow::Cow::Owned(label.to_lowercase())
                } else {
                    std::borrow::Cow::Borrowed(label)
                };
                // The label is not an icon name, even when an MCP server is called "web".
                if !matches!(Self::from_name(&label), Unknown | Mcp) {
                    return "mcp".into();
                }
                return label;
            }
            Collab | MoveLines => "collab",
            Command => "bash",
            Read => "read",
            Write => "write",
            Edit => "edit",
            Grep => "grep",
            Glob => "glob",
            WebSearch | WebFetch => "web",
            Task => "task",
            Todo => "todo",
            List => "ls",
            Image => "image",
            Skill => "skill",
            Search => "search",
            Find => "find",
            Eval => "eval",
            Python => "python",
            Lsp => "lsp",
            Proc => "proc",
            Memory => "memory",
        }
        .into()
    }

    pub(crate) fn target_kind(self) -> &'static str {
        use ToolStyle::*;
        match self {
            Command => "command",
            Read | Write | Edit | Image => "path",
            Grep | Glob => "pattern",
            WebSearch => "query",
            _ => "text",
        }
    }

    pub(crate) fn writes(self) -> bool {
        matches!(self, Self::Write | Self::Edit | Self::MoveLines)
    }
}

/// One line for a tool call: what it touches, without the worktree prefix.
pub fn summary(name: &str, input: &Value, dir: &Path) -> String {
    let field = |k: &str| input[k].as_str().unwrap_or_default();
    let path = |k: &str| {
        let p = field(k);
        Path::new(p).strip_prefix(dir).map_or(p.to_owned(), |r| r.display().to_string())
    };
    let what = match name {
        name if name.starts_with("mcp__collab__") => return collab_summary(&name[13..], input),
        "Bash" => heredoc_arg(field("command")).unwrap_or_else(|| field("command").to_owned()),
        "Read" | "view_image" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => path("file_path"),
        "Grep" | "Glob" => field("pattern").to_owned(),
        "WebFetch" => field("url").to_owned(),
        "WebSearch" => field("query").to_owned(),
        "Task" | "Agent" => field("description").to_owned(),
        // the plan's item in hand: "Running the tests"
        "TodoWrite" => input["todos"]
            .as_array()
            .and_then(|t| t.iter().find(|t| t["status"] == "in_progress"))
            .and_then(|t| t["activeForm"].as_str().or(t["content"].as_str()))
            .unwrap_or_default()
            .to_owned(),
        _ => {
            if let Some(heading) = harness::external_tool_summary(name, input, dir) {
                return heading;
            }
            let mut s = input.to_string();
            if s == "{}" {
                s.clear();
            }
            s
        }
    };
    let what = what.lines().next().unwrap_or_default();
    let label = if name == "view_image" { "Read" } else { name };
    if what.is_empty() { label.to_owned() } else { format!("{label} {what}") }
}

/// One readable line for a collab call on the permission card and status.
fn collab_summary(name: &str, input: &Value) -> String {
    let id = input["id"].as_i64().map(|n| n.to_string()).unwrap_or_default();
    let one = |key: &str| input[key].as_str().unwrap_or_default().lines().next().unwrap_or_default().to_owned();
    match name {
        "drop" => format!("{} task {id}: {}", if input["reopen"] == true { "Return" } else { "Drop" }, one("note")),
        "claim" => format!("Claim task {id}"),
        "done" => format!("Finish task {id}: {}", one("note")),
        "review" => format!(
            "{} {} {id}: {}",
            if input["approve"] == true { "Approve" } else { "Send back" },
            if input["plan"] == true { "plan" } else { "task" },
            one("note")
        ),
        "task" => format!("Add task: {}", one("title")),
        "task_accept" => format!("Change acceptance criteria for task {id}"),
        "post" if input["to"].as_str().is_some_and(|to| !to.is_empty()) => format!("Post to {}: {}", one("to"), one("body")),
        "post" => format!("Post {}: {}", one("kind"), one("body")),
        "query" => format!("Search group history: {}", one("sql")),
        "read" => "Read group history".into(),
        "plan_mode" => "Enter plan mode".into(),
        "ready" => "Merge approved branch".into(),
        "restart" => format!("Restart collab: {}", one("reason")),
        "metric" => format!("Record task {} metric {}: {} {}", input["task"], one("name"), input["value"], one("unit")),
        "title" => format!("Name session: {}", one("title")),
        // the paths and the range, not the guard lines
        "move_lines" => {
            let (first, last) = (input["first"].as_u64().unwrap_or_default(), input["last"].as_u64().unwrap_or_default());
            // a range the model got wrong still draws; the engine refuses it
            let count = last.saturating_add(1).saturating_sub(first);
            // " → " starts a refusal's reason on a tool line (tool_line)
            format!("Move {count} lines: {}:{first}–{last} to {}", one("source"), one("target"))
        }
        "poll" => format!("Poll group: {}", one("question")),
        "vote" => {
            format!("Vote in poll {id} for {}: {}", input["option"].as_str().map(str::to_owned).unwrap_or_else(|| input["option"].to_string()), one("reason"))
        }
        _ => "Use collab tool".into(),
    }
}

/// A command that passes a heredoc as an argument as one line, the
/// heredoc's first line in its place: `git commit -m "$(cat <<'EOF'⏎Fix
/// it⏎⏎Why.⏎EOF⏎)" && git log` reads `git commit -m "Fix it" && git log`.
fn heredoc_arg(cmd: &str) -> Option<String> {
    let mut lines = cmd.lines();
    let (pre, tag) = lines.next()?.split_once("\"$(cat <<")?;
    let tag = tag.trim().trim_start_matches('-').trim_matches(['\'', '"']);
    let text = lines.next()?;
    if text.trim() == tag {
        return None;
    }
    let after = lines.skip_while(|l| l.trim() != tag).nth(1)?;
    let after = after.trim_start().strip_prefix(")\"")?;
    Some(format!("{pre}\"{text}\"{after}"))
}

/// Calls the stream leaves out: collab's own tools, whose effect shows in
/// the group stream already, and Claude Code loading tool definitions.
pub fn is_quiet_tool(name: &str) -> bool {
    // a Move Lines call changes files: it shows as an edit does
    (name.starts_with("mcp__collab__") && name != "mcp__collab__move_lines") || matches!(name, "ToolSearch" | "AskUserQuestion")
}
