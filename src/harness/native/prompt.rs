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

//! What a native member's model is told before its conversation, and
//! collab's own tools it calls: the same text for each harness whose turns
//! collab runs, so a change here changes each of them.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde_json::Value;

use super::{Call, Output, Tools};

/// What the user tells every Claude Code session, ~/.claude/CLAUDE.md:
/// the model reads only AGENTS.md, so an OpenAI member has it from collab.
fn users() -> Option<String> {
    // a test's conversations do not open with the file of who runs it
    if cfg!(test) {
        return None;
    }
    user_doc(&crate::platform::paths::account_home()?)
}

/// The text of `home`'s .claude/CLAUDE.md; None for no file (a FIFO with
/// no writer would block the open) or no text.
fn user_doc(home: &Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    crate::platform::files::open_file(&home.join(".claude/CLAUDE.md")).ok()?.read_to_string(&mut text).ok()?;
    Some(text)
}

/// The member's brief, its place, and what the user tells every session,
/// when they wrote any.
pub fn with_users(brief: &str, place: &str, users: Option<&str>) -> String {
    match users.map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => format!("{brief}\n\n{place}\n\nThe user's own instructions for every project (their ~/.claude/CLAUDE.md):\n\n{u}"),
        None => format!("{brief}\n\n{place}"),
    }
}

/// The brief of native member `name`; `watched`: collab watches its long runs.
pub fn brief(name: &str, watched: bool) -> String {
    use crate::runtime::mcp::{Brief, Idle, long_runs};
    let jobs = format!("{}Then end your turn: collab wakes you when it ends. ", long_runs(watched, true));
    Brief {
        agents: "several coding agents",
        plan: "starts in plan mode: call `plan_mode` and end your turn, collab starts your next one in plan \
mode; read what it touches, write the plan, end the turn; collab posts it, a member reviews it, the \
user approves it, and collab takes you out of plan mode.",
        edits: format_args!("apply_patch"),
        moves: true,
        idle: Idle::EndTurn(&jobs),
    }
    .render(name, true)
}

/// What a member's model is told before its conversation: `base`, how the
/// harness works; its `brief`; its place in the group, its worktree `dir`'s
/// AGENTS.md (else `root`'s) and the skills of the user (under `home`) and
/// of the project.
pub fn instructions_at(base: &str, brief: &str, place: &str, dir: &Path, root: &Path, home: Option<&Path>) -> String {
    instructions_with_skills(base, brief, place, dir, root, super::skills::list(home, dir, root))
}

pub(in crate::harness) fn instructions_with_skills(base: &str, brief: &str, place: &str, dir: &Path, root: &Path, skills: Option<String>) -> String {
    let mut instructions = format!("{base}\n\n{}", with_users(brief, place, users().as_deref()));
    if let Some(doc) = project_doc(dir, root) {
        instructions.push_str(AGENTS_HEAD);
        instructions.push_str(&doc);
    }
    if let Some(skills) = skills {
        instructions.push_str("\n\n");
        instructions.push_str(&skills);
    }
    instructions
}

/// What comes before the project's AGENTS.md in the instructions.
pub const AGENTS_HEAD: &str = "\n\nThe project's own instructions (its AGENTS.md):\n\n";

/// Bytes per token, as o200k_base counts collab's own instructions (4.1
/// to 4.9) and tools' JSON (4.13): an estimate's only ratios.
const TEXT_BYTES_PER_TOKEN: f64 = 4.3;
pub const JSON_BYTES_PER_TOKEN: f64 = 4.1;

/// The tokens `bytes` of text, or of JSON, take, estimated from their size:
/// collab's one estimate. Not for images or encrypted
/// reasoning, whose tokens are not in proportion to their bytes: those
/// [`estimated_context`] counts as codex does.
pub fn estimated_tokens(bytes: usize, json: bool) -> u64 {
    (bytes as f64 / if json { JSON_BYTES_PER_TOKEN } else { TEXT_BYTES_PER_TOKEN }).round() as u64
}

/// The most of a project's AGENTS.md a member is told, in bytes: codex's
/// limit. Each request sends it.
pub const PROJECT_DOC_MAX: usize = 32 * 1024;

/// The project's AGENTS.md, which the codex CLI gives its model and a
/// OpenAI member has from here: its worktree `dir`'s, else the main
/// checkout `root`'s (a file kept out of git is only there). It is read
/// for a new session and at a compaction: between them, the session's
/// instructions stay the same bytes.
pub fn project_doc(dir: &Path, root: &Path) -> Option<String> {
    [dir, root].iter().find_map(|d| doc_start(&d.join("AGENTS.md")))
}

/// The first PROJECT_DOC_MAX bytes of the file at `path`, as text: no
/// more of it is read. A character the limit cuts, or bytes that are not
/// UTF-8, end the text before them. None for no file or no text.
fn doc_start(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    // a FIFO with no writer would block the open
    crate::platform::files::open_file(path).ok()?.take(PROJECT_DOC_MAX as u64).read_to_end(&mut bytes).ok()?;
    let valid = match std::str::from_utf8(&bytes) {
        Ok(_) => bytes.len(),
        Err(e) => e.valid_up_to(),
    };
    let text = std::str::from_utf8(&bytes[..valid]).ok()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// collab's own tools, called in its process; none with no hub (a test).
pub struct Collab(pub Option<crate::runtime::server::Local>);

impl Tools for Collab {
    fn call(&mut self, call: &Call, stop: &AtomicBool) -> Output {
        let Some(local) = &mut self.0 else {
            return Output { text: format!("{} refused: collab's tools are not here.", call.name), is_error: true };
        };
        let args = serde_json::value::to_raw_value(call.args).ok();
        let (text, is_error) = local.call(call.name, args.as_deref(), call.id, stop);
        Output { text, is_error }
    }

    fn browser(&self, call: &Call, stop: &AtomicBool, sites: bool) -> (Output, Option<super::run::Images>) {
        match &self.0 {
            Some(local) => super::run::browser_result(local.browser(call.args.clone(), call.session, call.id, stop, sites)),
            None => (super::run::error("Browser refused: collab's browser is not here. No step ran.".into()), None),
        }
    }

    fn compare_shots(
        &self,
        args: &Value,
        dir: &Path,
        mode: &str,
        provider: &str,
        stop: &AtomicBool,
    ) -> Result<crate::runtime::media::shots::Comparison, String> {
        self.0.as_ref().ok_or("Collab's screenshot tool is not here.")?.compare_shots(args, dir, mode, provider, stop)
    }

    fn keep_capabilities(&mut self, questions: bool, task_edits: bool) {
        if let Some(local) = &mut self.0 {
            local.keep_capabilities(questions, task_edits);
        }
    }

    fn report_mcp_changes(&mut self, offer: &mut crate::mcp_tools::Offer) {
        if let Some(local) = &self.0 {
            for change in offer.changes.drain(..) {
                local.mcp_change(change);
            }
        }
    }

    fn kept(&mut self, kept: bool) {
        if let Some(local) = &mut self.0 {
            local.kept(kept);
        }
    }
}

/// How a native member works, before its brief: the model has no other
/// instructions. Simplified Technical English.
pub const BASE: &str = "You are a coding agent in a terminal. You work in a git worktree.\n\
- Use the shell tool to read files, search, build and test.\n\
- Use the apply_patch tool for each file edit. Do not edit files with the shell.\n\
- Make only the changes that the task needs.\n\
- Before you say that a change is done, run the tests that check the change.\n\
- In plan mode, end the turn with the plan between a <proposed_plan> line and a </proposed_plan> line.";

/// collab's tools a native member is given, as `mcp::TOOLS` lists them
/// (`name`, `description`, `inputSchema`) and in its order, but `wait`
/// (collab runs the member) and, without `questions`, `ask`. Without
/// `images`, a session from before view_image, the list of before the
/// asks table, as it is from then too.
pub fn collab_tools(images: bool, questions: bool, task_edits: bool, compare_shots: bool) -> Vec<Value> {
    let mut list: Value = serde_json::from_str(crate::runtime::mcp::TOOLS).unwrap_or_default();
    let Some(list) = list["tools"].as_array_mut() else { return Vec::new() };
    if !images {
        crate::runtime::mcp::before_asks(list);
    }
    list.retain(|t| t["name"] != "wait" && (questions || t["name"] != "ask"));
    if images && questions {
        crate::runtime::mcp::with_task_waits(list, true);
    }
    if task_edits {
        crate::runtime::mcp::with_task_edits(list);
    }
    if compare_shots && let Ok(spec) = serde_json::from_str(crate::runtime::media::shots::SPEC) {
        list.push(spec);
        crate::runtime::mcp::with_quick(list);
        if crate::platform::proc::RECORDS_SERVERS {
            crate::runtime::mcp::with_outside_posts(list);
        }
        crate::runtime::mcp::with_follows(list);
    }
    std::mem::take(list)
}

/// Whether the current tool list offers quick tasks. Responses puts its
/// functions in a namespace. Chat Completions puts each in a function field.
pub(crate) fn has_quick_tasks(specs: &serde_json::value::RawValue) -> bool {
    fn quick(tool: &Value) -> bool {
        tool["name"] == "task" && tool["parameters"]["properties"]["quick"].is_object()
    }
    serde_json::from_str::<Vec<Value>>(specs.get()).is_ok_and(|tools| {
        tools.iter().any(|t| {
            if t["type"] == "namespace" && t["name"] == "functions" {
                t["tools"].as_array().is_some_and(|functions| functions.iter().any(quick))
            } else {
                quick(&t["function"])
            }
        })
    })
}

/// Names added at compaction, including new arguments on existing tools.
pub(crate) fn added_tools(before: &serde_json::value::RawValue, after: &serde_json::value::RawValue) -> Vec<String> {
    fn names(specs: &serde_json::value::RawValue) -> Vec<String> {
        let mut list: Vec<Value> = serde_json::from_str(specs.get()).unwrap_or_default();
        let namespace = list.first_mut().and_then(|entry| entry.get_mut("tools")).and_then(|tools| tools.as_array_mut()).map(std::mem::take);
        if let Some(namespace) = namespace {
            list = namespace;
        }
        let mut names = Vec::new();
        for entry in &list {
            let tool = entry.get("function").unwrap_or(entry);
            if let Some(name) = tool["name"].as_str() {
                names.push(name.to_owned());
                for key in ["retry", "rename", "add", "hold_after_reply", "quick", "follows", "to"] {
                    if matches!(
                        (name, key),
                        ("post" | "task", "retry")
                            | ("post", "to")
                            | ("task", "rename" | "quick" | "follows")
                            | ("task_accept", "add")
                            | ("task" | "task_wait", "hold_after_reply")
                    ) && tool["parameters"]["properties"][key].is_object()
                    {
                        names.push(format!("{name}.{key}"));
                    }
                }
                if name == "browser" {
                    let steps = &tool["parameters"]["properties"]["steps"]["items"]["properties"];
                    if steps["target"].is_object() {
                        names.push("browser.target".to_owned());
                    }
                    if steps["full"].is_object() {
                        names.push("browser.shot".to_owned());
                    }
                }
            }
        }
        names
    }
    let before = names(before);
    names(after).into_iter().filter(|name| !before.contains(name)).collect()
}

/// The tools the model calls that are not collab's: a command, a patch and
/// a background job's stop, function specs as the Responses API takes
/// them, a comma between. Another wire wraps each as its own. A session
/// keeps the list it began with (`prompt_of`).
pub const OWN_TOOLS: &str = r#"{"type":"function","name":"shell","description":"Run a command in your worktree. Use the command to read files, search, build and test. You get the output and the exit code.","strict":false,"parameters":{"type":"object","properties":{"command":{"type":"string","description":"The command line for the shell."},"timeout_ms":{"type":"integer","description":"The maximum time for the command in milliseconds. The default is 120000. The limit is 600000."},"run_in_background":{"type":"boolean","description":"Run the command in the background. The call returns a job id and an output file at once, and collab wakes you when the job ends. Here timeout_ms has a default of 1800000 and a limit of 7200000."}},"required":["command"],"additionalProperties":false}},{"type":"function","name":"apply_patch","description":"Change files in your worktree with a patch. Use apply_patch for each file edit. Write the patch in this format:\n*** Begin Patch\n*** Add File: <path>\n+<line>\n*** Delete File: <path>\n*** Update File: <path>\n*** Move to: <new path>\n@@ <a line before the change>\n <context line>\n-<removed line>\n+<added line>\n*** End Patch\nWrite each path relative to the worktree. Give 3 context lines before and after each change.","strict":false,"parameters":{"type":"object","properties":{"patch":{"type":"string","description":"The patch, from *** Begin Patch to *** End Patch."}},"required":["patch"],"additionalProperties":false}},{"type":"function","name":"stop_job","description":"Stop a background job that you started.","strict":false,"parameters":{"type":"object","properties":{"id":{"type":"string","description":"The job id."}},"required":["id"],"additionalProperties":false}}"#;

/// A read-only job inspection for sessions begun after it was added.
pub const JOB_STATUS: &str = r#"{"type":"function","name":"job_status","description":"Read the state and last lines of your background job. Output and errors appear in the order in the combined log.","strict":false,"parameters":{"type":"object","properties":{"id":{"type":"string","description":"The job id."},"lines":{"type":"integer","description":"The number of last lines to show. Default 40, maximum 100.","minimum":1,"maximum":100}},"required":["id"],"additionalProperties":false}}"#;

/// The tool that shows the model an image file, as codex's view_image
/// (core/src/tools/handlers/view_image.rs): sessions begun since it was added.
pub const VIEW_IMAGE: &str = r#"{"type":"function","name":"view_image","description":"Show a PNG or JPEG file to you as an image. Use view_image to look at a screenshot.","strict":false,"parameters":{"type":"object","properties":{"path":{"type":"string","description":"The path of the file, relative to your worktree or absolute."}},"required":["path"],"additionalProperties":false}}"#;

/// How much of the user's latest messages a compaction keeps before its
/// summary, in bytes: codex's 20K tokens (COMPACT_USER_MESSAGE_MAX_TOKENS),
/// at 4 bytes a token.
pub const RETAINED: usize = 20_000 * 4;

/// What a compaction asks the model for, after the conversation: a short
/// handoff, with a length limit, as codex's summary ran to 14K tokens and
/// five minutes on one model.
pub const SUMMARIZE: &str = "Write a handoff note for the model that continues the work. Write at most 1500 words. \
Give each open task, its state, its branch or files, and the next step. \
List the scratch directories and result or measurement files you created and still need. \
Give each absolute path with one line on what it holds. List the questions that you asked and that have no answer, by message ID. \
List any other replies you wait for. List the replies that others expect from you. \
Give the decisions, the review findings that are not fixed, and the commands that the next model needs. \
Keep each limit and approval from the user in the user's words. Name finished work in one line each, so that it is not done again. \
Refer to tasks and messages by number and to code by file:line. Do not copy tool output. Do not call tools.";

/// What starts the user message that holds a compaction's summary: codex's
/// SUMMARY_PREFIX, in STE.
pub const SUMMARY: &str = "This is a summary of the earlier conversation. Another model wrote it. The earlier messages were removed.";

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// An AGENTS.md or a CLAUDE.md that is a FIFO with no writer is no
    /// file: the start reads past it at once, and the main checkout's
    /// AGENTS.md holds.
    #[test]
    fn native_start_safety_a_fifo_instruction_file_does_not_block_the_start() {
        let (dir, root, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir(home.path().join(".claude")).unwrap();
        let fifo = |p: &Path| {
            let c = std::ffi::CString::new(p.to_str().unwrap()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        };
        fifo(&dir.path().join("AGENTS.md"));
        fifo(&home.path().join(".claude/CLAUDE.md"));
        std::fs::write(root.path().join("AGENTS.md"), "main rules").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (d, r, h) = (dir.path().to_owned(), root.path().to_owned(), home.path().to_owned());
        std::thread::spawn(move || {
            let _ = tx.send((project_doc(&d, &r), user_doc(&h)));
        });
        let said = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the start blocked on a FIFO");
        assert_eq!(said, (Some("main rules".into()), None));
        // a file there is read as before
        std::fs::remove_file(home.path().join(".claude/CLAUDE.md")).unwrap();
        std::fs::write(home.path().join(".claude/CLAUDE.md"), "my rules").unwrap();
        assert_eq!(user_doc(home.path()).as_deref(), Some("my rules"));
    }

    /// Only a file opens: a folder, a socket, a device and a link to a
    /// FIFO are refused at once as no file; a file's bytes are read whole.
    #[test]
    fn native_start_safety_only_a_file_opens() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        std::os::unix::fs::symlink(&fifo, dir.path().join("link")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(dir.path().join("socket")).unwrap();
        for p in [dir.path().to_owned(), dir.path().join("socket"), Path::new("/dev/null").to_owned(), dir.path().join("link"), fifo] {
            let e = crate::platform::files::open_file(&p).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{p:?}");
        }
        let bytes = "\u{feff}rules\r\n\0é".as_bytes();
        std::fs::write(dir.path().join("AGENTS.md"), bytes).unwrap();
        let mut read = Vec::new();
        crate::platform::files::open_file(&dir.path().join("AGENTS.md")).unwrap().read_to_end(&mut read).unwrap();
        assert_eq!(read, bytes);
    }
}
