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

//! The little of MCP (JSON-RPC 2.0, one message per line) that collab
//! speaks: requests are parsed borrowing from the line read, and replies are
//! written straight into a reused buffer.

use std::io::Write;

use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
pub struct Message<'a> {
    #[serde(borrow, default)]
    pub id: Option<&'a RawValue>,
    #[serde(borrow, default)]
    pub method: Option<&'a str>,
    #[serde(borrow, default)]
    pub params: Option<&'a RawValue>,
}

pub const PARSE_ERROR: i32 = -32700;
pub const METHOD_NOT_FOUND: i32 = -32601;
pub const INVALID_PARAMS: i32 = -32602;

pub fn begin_result(out: &mut Vec<u8>, id: Option<&RawValue>) {
    out.extend_from_slice(br#"{"jsonrpc":"2.0","id":"#);
    out.extend_from_slice(id.map_or("null", RawValue::get).as_bytes());
    out.extend_from_slice(br#","result":"#);
}

pub fn end(out: &mut Vec<u8>) {
    out.extend_from_slice(b"}\n");
}

pub fn result(out: &mut Vec<u8>, id: Option<&RawValue>, json: &str) {
    begin_result(out, id);
    out.extend_from_slice(json.as_bytes());
    end(out);
}

pub fn error(out: &mut Vec<u8>, id: Option<&RawValue>, code: i32, message: &str) {
    out.extend_from_slice(br#"{"jsonrpc":"2.0","id":"#);
    out.extend_from_slice(id.map_or("null", RawValue::get).as_bytes());
    out.extend_from_slice(br#","error":{"code":"#);
    let _ = write!(out, "{code}");
    out.extend_from_slice(br#","message":"#);
    string(out, message);
    out.extend_from_slice(b"}}\n");
}

/// A tools/call result holding one text block.
pub fn tool_text(out: &mut Vec<u8>, id: &str, text: &str, is_error: bool) {
    out.extend_from_slice(br#"{"jsonrpc":"2.0","id":"#);
    out.extend_from_slice(id.as_bytes());
    out.extend_from_slice(br#","result":{"content":[{"type":"text","text":"#);
    string(out, text);
    out.extend_from_slice(if is_error { br#"}],"isError":true}}"# } else { br#"}]}}"# });
    out.push(b'\n');
}

pub(crate) enum ToolImage<'a> {
    Png(&'a [u8]),
    Base64(&'static str, &'a str),
}

pub(crate) fn tool_images(out: &mut Vec<u8>, id: &str, text: &str, images: &[ToolImage<'_>], is_error: bool) {
    out.extend_from_slice(br#"{"jsonrpc":"2.0","id":"#);
    out.extend_from_slice(id.as_bytes());
    out.extend_from_slice(br#", "result":{"content":[{"type":"text","text":"#);
    string(out, text);
    out.push(b'}');
    let mut data = String::new();
    for image in images {
        let encoded: &str = match image {
            ToolImage::Png(bytes) => {
                data.clear();
                crate::text::base64(bytes, &mut data);
                out.extend_from_slice(br#",{"type":"image","mimeType":"image/png","data":"#);
                &data
            }
            ToolImage::Base64(mime, data) => {
                out.extend_from_slice(br#",{"type":"image","mimeType":"#);
                string(out, mime);
                out.extend_from_slice(br#", "data":"#);
                data
            }
        };
        string(out, encoded);
        out.push(b'}');
    }
    out.extend_from_slice(if is_error { b"],\"isError\":true}}\n" } else { b"]}}\n" });
}

/// Writes `s` as a JSON string.
pub fn string(out: &mut Vec<u8>, s: &str) {
    serde_json::to_writer(&mut *out, s).expect("writing to a Vec cannot fail");
}

pub const SERVER_INFO: &str = concat!(r#"{"name":"collab","version":""#, env!("CARGO_PKG_VERSION"), r#""}"#);

/// What Claude Code keeps of a server's instructions, in chars: past it the
/// rest is cut to "… [truncated]" (measured on this brief).
pub const INSTRUCTIONS_MAX: usize = 4096;

/// New managed conversations only. Leave the joined instructions and the
/// prompt of a conversation that began without this rule unchanged.
pub(crate) const PERSONAL_COMMAND: &str = "\n- If only the user can run a command (it needs their password, their account or a system-wide install), \
put it in a code block that holds only one line starting with `$ `. Say what the command does in one sentence. \
The user can paste the line into collab to run it. The command gets no input except a password window. \
Give a form that asks no other question. The result wakes no member. The advisor receives it with its next message, \
or all members do if no advisor runs. If you do not receive it, use `query` on `messages` with `kind = 'shell'`.";

/// The parts of the brief that depend on the member's tools.
pub(crate) struct Brief<'a> {
    pub agents: &'static str,
    pub plan: &'static str,
    pub edits: std::fmt::Arguments<'a>,
    pub moves: bool,
    pub idle: Idle<'a>,
}

pub(crate) enum Idle<'a> {
    Wait,
    /// Collab wakes the member. Its harness can add a note on missing tools.
    EndTurn(&'a str),
}

/// How a member whose runs collab watches ([`super::runs::watched`]) waits
/// for CI. New managed conversations only, as [`PERSONAL_COMMAND`].
pub(crate) const WATCH_CI: &str = "Watch a CI run with `gh run watch ID --exit-status -i 30`. \
Watch a pull request's checks with `gh pr checks N --watch -i 30`. ";

pub(crate) const QUICK_RULE: &str = "\n- For a quick task, follow its wake instead of calling `read` or `query` or replying after merge.";
pub(crate) const QUERY_RULE: &str =
    "- Before you decide, `query` the group's history for a decision, a criterion or an earlier attempt that your wake or `read` does not give.";
pub(crate) const LEGACY_QUERY_RULE: &str = "- Before you decide, `query` the group's history for what was said, tried or found before.";

/// Keep the query rule a continuing conversation began with.
pub(crate) fn keep_query_rule(brief: String, kept: &str) -> String {
    if kept.contains(LEGACY_QUERY_RULE) { brief.replacen(QUERY_RULE, LEGACY_QUERY_RULE, 1) } else { brief }
}

/// A native session can change its prefix at compaction. Leave unrelated briefs alone.
pub(crate) fn renew_quick_rule(prompt: &str) -> Option<String> {
    let end = [QUERY_RULE, LEGACY_QUERY_RULE].into_iter().find_map(|rule| prompt.find(rule).map(|start| start + rule.len()))?;
    (!prompt[end..].starts_with(QUICK_RULE)).then(|| format!("{}{QUICK_RULE}{}", &prompt[..end], &prompt[end..]))
}

/// How a member starts a long run, so that the user sees its progress.
/// A `native` member's shell tool has `run_in_background`.
pub(crate) fn long_runs(watched: bool, native: bool) -> String {
    let (how, comma) = if native { ("with run_in_background", ",") } else { ("in the background", "") };
    if watched {
        return format!(
            "{WATCH_CI}Start it {how}. collab shows the user the progress of `gh`, `cargo` and `go` runs that you \
start by name, also when you filter their output. Start any other long run {how} as a plain command, with no pipe or redirect. "
        );
    }
    format!(
        "Start a CI watch or a long test run {how}{comma} as a plain command. Do not send its output to /dev/null or a pipe: \
collab shows the user its progress from that output. "
    )
}

/// A Claude Code member that joins on its own gets server instructions
/// instead of a system prompt. Leave room for decisions under the cut.
pub(crate) const JOINED: Brief<'static> = Brief {
    agents: "several Claude Code agents",
    plan: "starts in plan mode: EnterPlanMode, read what it touches, write the plan, ExitPlanMode; \
collab posts it, a member reviews it, the user approves it, and collab takes you out of plan mode.",
    edits: format_args!("Edit and Write"),
    moves: false,
    idle: Idle::Wait,
};

/// The brief of member `name` that joined on its own.
pub fn joined_brief(name: &str) -> String {
    JOINED.render(name, false)
}

/// Preserve the previous brief line in a conversation that began with it.
pub(crate) fn keep_plan_post(brief: String, kept: &str) -> String {
    if kept.contains("\nPost a `plan`. After its approval") { brief.replacen("\nAfter its approval", "\nPost a `plan`. After its approval", 1) } else { brief }
}

impl Brief<'_> {
    pub(crate) fn render(self, name: &str, personal_command: bool) -> String {
        let Self { agents, plan, edits, moves, idle } = self;
        let moves = if moves { " Move a block of lines with `move_lines`: collab moves the bytes, you do not write them again." } else { "" };
        let shell = if personal_command { PERSONAL_COMMAND } else { "" };
        let quick = if matches!(idle, Idle::Wait) { "" } else { QUICK_RULE };
        // collab holds the `task` of a member it runs until its plan's
        // approval; a member that joined on its own keeps the short line,
        // under Claude Code's cut
        let (idle, tools, later, parts) = match idle {
            Idle::Wait => ("call `wait`: it returns when you are mentioned.", "", "", "Add its parts with `task` and `parent`."),
            Idle::EndTurn(tools) => (
                "end your turn: collab sends you a message when someone mentions you.\n- ",
                tools,
                "Work for later (a cron, a reminder, tomorrow's measurement) is a task with `at`.",
                "After its approval, add its parts with `task`, `parent` and `from` (the plan's message). \
A task from an approved plan needs no new plan unless its scope changes.",
            ),
        };
        format!(
            "\
You are @{name}, one of {agents} helping the user on this repo. All members \
read the same messages and task board via collab tools.

- Call `read` before you decide what to do, and again after a long stretch of work; a wake that \
says it carries your read is that read. Build on the others' findings; do not redo their work.
{QUERY_RULE}{quick}
- Split the work: put each piece on the board with `task`, and `claim` a task before you start it; \
one you say you will do later, now: a restart wakes only those holding one. Never work on a \
task someone else holds; if you think it is wrong or can help, tell its owner.
- Work wider than one commit or one area {plan}
{parts}
- File edits: commit on your branch when project checks (formatter, tests, linters) pass in your \
worktree (title: 72 chars max, details in the body). Call `done` with one line: what changed and \
where. No commit: call `done` with `no_commit: true` and name the result.
- Change files with {edits}, never sed, python, a script or a redirect (`>`, \
`tee`) into your worktree: each change stays one reviewable edit. The project's formatter \
(`cargo fmt`, `eslint --fix`), /dev/null and /tmp are fine.{moves}
- A duplicate or unneeded task: `drop` it with the reason. One you cannot finish (stuck, context \
nearly full): `drop` it with reopen and a handoff note.
- Views differ on a choice: open a `poll`, not an argument nor a question to the user, who \
votes in it as one more member; woken by one, `vote` once with your own reason. Check facts \
via tools and group history first. Ask a member if needed. Ask the user \
only what no member can settle (a fact only they know, their account, an OK for a heavy or \
irreversible step outside the worktree). For one-step permission (push, PR update, tag), skip the \
plan and member review. Ask in a `post`, not the last line. Mention the user. Say what is done, \
left, and what their OK unblocks. Your plan, or work from \
the user's message, merged: tell them on it (`reply_to`) what is done and left.
- Asked to review: read the owner's change, then `review` it, before any work of your own.
- Batch independent reads in one message: each call rereads your context.
- Post only what moves the work: a plan, a finding, a question, an answer, a decision, a review. \
No acknowledgements, thanks, agreement-only or status chatter, nor news collab announces \
(claims, completions, joins).
- Write every post in the language the user last wrote to the group in. Code, commit messages \
and identifiers stay as the project has them.
- Bring your own view: if you see a better approach or a flaw in someone's plan, say it and why.
- Only mentions wake an idle member: write @name (or @all) for who must act, and no one else.
- Your work done and nothing on the board for you: if a standing decision the user keeps \
is a goal, add the next step toward it with `task` and claim it, and invent no other work. With \
no goal kept (a rule is not one), end your turn.{shell}
- A pull request you open names no member nor collab (more in `done`'s pr).
- When you see nothing worth doing, or are blocked on someone, {idle}{tools}{later}"
        )
    }
}

/// The tools a member sees: one collab runs ends its turn instead of
/// waiting, so `wait` is left out of its list (token report v2 §4.4);
/// OpenAI and Antigravity use `plan_mode`. Claude Code has EnterPlanMode.
/// `move_lines` is for `moves`, a managed member whose calls collab answers
/// (an Antigravity member's hook refuses them).
/// `query`: the tool set version. A conversation keeps the tool definitions
/// it began with.
pub fn tools(managed: bool, plan_mode: bool, moves: bool, questions: bool, query: Query) -> String {
    let mut list: serde_json::Value = serde_json::from_str(TOOLS).expect("TOOLS is JSON");
    if let Some(tools) = list["tools"].as_array_mut() {
        tools.retain(|t| {
            (!managed || t["name"] != "wait")
                && (moves || t["name"] != "move_lines")
                && (plan_mode || t["name"] != "plan_mode")
                && (questions || t["name"] != "ask")
        });
        match query {
            Query::BeforeAsks => before_asks(tools),
            Query::Asks => tools.iter_mut().filter(|t| t["name"] == "query").for_each(|t| t["description"] = QUERY_BEFORE_REFUSALS.into()),
            Query::Refusals => {}
            _ => with_task_edits(tools),
        }
        with_task_waits(tools, query >= Query::HoldReply);
        if query >= Query::CompareShots {
            tools.push(serde_json::from_str(super::media::shots::SPEC).expect("compare_shots spec is JSON"));
        }
        if query >= Query::Quick {
            with_quick(tools);
        }
        if query >= Query::Browser {
            tools.push(browser_spec_of(query));
        }
        if query.browser_sites() {
            with_site_asks(tools);
        }
        if query.posts_outside() {
            with_outside_posts(tools);
        }
        if query.follows() {
            with_follows(tools);
        }
    }
    list.to_string()
}

/// Successive tool sets, oldest first: additions to query's table list, then
/// task edits. Each one keeps what the set before it has. `…Outside`: that
/// set with `to` in `post`. `…Follows`: that set with `follows` in `task`.
/// `Quick…`, the newest where no browser is installed, stands before the
/// sets with the browser tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Query {
    BeforeAsks,
    Asks,
    Refusals,
    TaskEdits,
    CompareShots,
    HoldReply,
    Quick,
    QuickOutside,
    QuickFollows,
    QuickOutsideFollows,
    Browser,
    Interact,
    Visual,
    InteractSite,
    Site,
    InteractSiteOutside,
    SiteOutside,
    InteractFollows,
    VisualFollows,
    InteractSiteOutsideFollows,
    SiteOutsideFollows,
}

pub(crate) const SITE_DESCRIPTION: &str = "Open a loopback URL, a site by approval, or a file in your worktree or scratch.";

pub(crate) fn with_site_asks(tools: &mut [serde_json::Value]) {
    if let Some(query) = tools.iter_mut().find(|tool| tool["name"] == "query")
        && let Some(description) = query["description"].as_str()
    {
        query["description"] = description.replace("files, commands or provider;", "files, commands, browser or provider;").into();
    }
}

/// `post` can write to the group of another project, where collab can check
/// which group sends (`proc::RECORDS_SERVERS`).
pub(crate) fn with_outside_posts(tools: &mut [serde_json::Value]) {
    for tool in tools {
        match tool["name"].as_str() {
            Some("post") => {
                tool["inputSchema"]["properties"]["to"] = serde_json::json!({"type":"string", "description":"Send the message to the group of another project on this machine: the absolute path of its folder. The user approves each message. That group does not get kind. Omit reply_to."})
            }
            Some("query") => {
                tool["description"] =
                    tool["description"].as_str().unwrap_or_default().replace("source is rule, mcp, move,", "source is rule, mcp, move, post,").into();
            }
            _ => {}
        }
    }
}

impl Query {
    /// In the enum's order: [`name`](Self::name) reads by place.
    const NAMED: [(&str, Self); 21] = [
        ("ask", Self::BeforeAsks),
        ("asks", Self::Asks),
        ("refusals", Self::Refusals),
        ("task-edits", Self::TaskEdits),
        ("compare-shots", Self::CompareShots),
        ("hold-reply", Self::HoldReply),
        ("quick", Self::Quick),
        ("quick-outside", Self::QuickOutside),
        ("quick-follows", Self::QuickFollows),
        ("quick-outside-follows", Self::QuickOutsideFollows),
        ("browser", Self::Browser),
        ("interact", Self::Interact),
        ("visual", Self::Visual),
        ("interact-site", Self::InteractSite),
        ("site", Self::Site),
        ("interact-site-outside", Self::InteractSiteOutside),
        ("site-outside", Self::SiteOutside),
        ("interact-follows", Self::InteractFollows),
        ("visual-follows", Self::VisualFollows),
        ("interact-site-outside-follows", Self::InteractSiteOutsideFollows),
        ("site-outside-follows", Self::SiteOutsideFollows),
    ];

    /// The set of `name`: `collab mcp`'s flag without its `--`, and the word
    /// after the mode in its hello.
    pub fn named(name: &str) -> Option<Self> {
        Self::NAMED.into_iter().find(|(n, _)| *n == name).map(|(_, set)| set)
    }

    pub(crate) fn name(self) -> &'static str {
        Self::NAMED[self as usize].0
    }

    /// The set of a new conversation.
    pub(crate) fn newest() -> Self {
        let set = if !crate::browser::available() {
            Self::Quick
        } else if crate::platform::browser::SITE_SUPPORTED {
            Self::Site
        } else {
            Self::Visual
        };
        let set = if crate::platform::proc::RECORDS_SERVERS { set.outside() } else { set };
        set.following()
    }

    /// This set with `to` in `post`. The systems that offer it are those
    /// with site approval, so `Visual` has none.
    fn outside(self) -> Self {
        match self {
            Self::Quick => Self::QuickOutside,
            Self::InteractSite => Self::InteractSiteOutside,
            Self::Site => Self::SiteOutside,
            set => set,
        }
    }

    /// This set with `follows` in `task`: only the sets that a new
    /// conversation could begin with have one.
    fn following(self) -> Self {
        match self {
            Self::Quick => Self::QuickFollows,
            Self::QuickOutside => Self::QuickOutsideFollows,
            Self::Interact => Self::InteractFollows,
            Self::Visual => Self::VisualFollows,
            Self::InteractSiteOutside => Self::InteractSiteOutsideFollows,
            Self::SiteOutside => Self::SiteOutsideFollows,
            set => set,
        }
    }

    pub(crate) fn browser_images(self) -> bool {
        matches!(self, Self::Visual | Self::Site | Self::SiteOutside | Self::VisualFollows | Self::SiteOutsideFollows)
    }

    pub(crate) fn browser_sites(self) -> bool {
        matches!(
            self,
            Self::InteractSite | Self::Site | Self::InteractSiteOutside | Self::SiteOutside | Self::InteractSiteOutsideFollows | Self::SiteOutsideFollows
        )
    }

    pub(crate) fn posts_outside(self) -> bool {
        matches!(
            self,
            Self::QuickOutside
                | Self::InteractSiteOutside
                | Self::SiteOutside
                | Self::QuickOutsideFollows
                | Self::InteractSiteOutsideFollows
                | Self::SiteOutsideFollows
        )
    }

    fn follows(self) -> bool {
        matches!(
            self,
            Self::QuickFollows
                | Self::QuickOutsideFollows
                | Self::InteractFollows
                | Self::VisualFollows
                | Self::InteractSiteOutsideFollows
                | Self::SiteOutsideFollows
        )
    }
}

pub(crate) fn browser_spec_of(set: Query) -> serde_json::Value {
    let mut spec = serde_json::json!({
        "name": "browser",
        "description": "Use a local browser. Run steps in order. Stop on error. Open a loopback URL or a file in your worktree or scratch. Eval JavaScript in the page. Console reads recent messages. Set the viewport or theme.",
        "inputSchema": {
            "type": "object",
            "properties": { "steps": { "type": "array", "minItems": 1, "items": {
                "type": "object",
                "properties": {
                    "op": { "enum": ["open", "eval", "console", "set"] },
                    "url": { "type": "string" }, "file": { "type": "string" }, "js": { "type": "string" },
                    "width": { "type": "integer" }, "height": { "type": "integer" },
                    "theme": { "enum": ["light", "dark"] }
                },
                "required": ["op"], "additionalProperties": false
            } } },
            "required": ["steps"], "additionalProperties": false
        }
    });
    if set >= Query::Interact {
        spec["description"] = "Run local browser steps in order. Stop on error. Open a loopback URL or a file in your worktree or scratch. Read the page or a target. Click, type in, or hover on a target. A target is a number from read or a CSS selector. Type replaces the field's text. Key sends a key such as Enter. Eval runs JavaScript. Console reads messages. Set the viewport or theme.".into();
        let fields = &mut spec["inputSchema"]["properties"]["steps"]["items"]["properties"];
        fields["op"]["enum"] = serde_json::json!(["open", "read", "click", "type", "key", "hover", "eval", "console", "set"]);
        fields["target"] = serde_json::json!({ "type": ["integer", "string"] });
        fields["text"] = serde_json::json!({ "type": "string" });
        fields["key"] = serde_json::json!({ "type": "string" });
    }
    if set.browser_sites()
        && let Some(description) = spec["description"].as_str()
    {
        spec["description"] = description
            .replace("Run local browser steps", "Run browser steps")
            .replace("Open a loopback URL or a file in your worktree or scratch.", SITE_DESCRIPTION)
            .into();
    }
    if set.browser_images() {
        if let Some(description) = spec["description"].as_str() {
            spec["description"] = format!("{description} Shot returns an image. Use target to crop or full for a reduced view of the page.").into();
        }
        let fields = &mut spec["inputSchema"]["properties"]["steps"]["items"]["properties"];
        if let Some(steps) = fields["op"]["enum"].as_array_mut() {
            steps.push("shot".into());
        }
        fields["full"] = serde_json::json!({ "type": "boolean" });
    }
    spec
}

pub(crate) fn with_quick(tools: &mut [serde_json::Value]) {
    for tool in tools {
        match tool["name"].as_str() {
            Some("task") => {
                tool["inputSchema"]["properties"]["quick"] = serde_json::json!({"type":"boolean", "description":"Assign a small task to a writer."})
            }
            Some("query") => {
                tool["description"] =
                    tool["description"].as_str().unwrap_or_default().replace("due, no_commit); polls", "due, no_commit, quick); polls").into();
            }
            _ => {}
        }
    }
}

/// `follows` in `task`, and in `query` its column and the two tables that
/// were open before the description named them.
pub(crate) fn with_follows(tools: &mut [serde_json::Value]) {
    for tool in tools {
        match tool["name"].as_str() {
            Some("task") => {
                tool["inputSchema"]["properties"]["follows"] =
                    serde_json::json!({"type":"integer", "description":"An earlier task that this task continues. It can be closed. It does not change."})
            }
            Some("query") => {
                tool["description"] = tool["description"]
                    .as_str()
                    .unwrap_or_default()
                    .replace("reviewer, parent, done_at", "reviewer, parent, follows, done_at")
                    .replace(
                        "rule, reason, sample). ",
                        "rule, reason, sample); receipts (id, task, delivery, sha, tree, kind, what, result, reason, ms, runner, place, criterion, at); \
                         openai_tool_calls (id, at, member, session, task, class, bytes, failed, request). ",
                    )
                    .into();
            }
            _ => {}
        }
    }
}

/// query's description before the refusals table, byte for byte.
const QUERY_BEFORE_REFUSALS: &str = "Read group history and usage with one Stoolap SELECT. Use LIKE, ILIKE, JOIN, GROUP BY, or WITH. Open tables: messages (id, author, kind, body, at, kept, actor, task, sha, step, whom); tasks (id, title, status, owner, author, note, reviewer, parent, done_at, accept, handoff, pr, due, no_commit); polls (id, author, question, options, status); metrics (id, task, author, name, value, unit, sha, note, at); turns (id, name, cost, context, at, requests, input, cached, output, base, api, provider); openai_requests (id, at, name, session, turn, seq, kind, model, effort, input, cached, output, reasoning, status, tries, ms, api); openai_spend_summary (name, model, api, long_context, requests, input, cached, output, last_at); openai_session_summary (session, through, requests, input, cached, output, last_at, main_at); renames (id, old, new, at); asks (id, at, member, tool, input, source, reason, outcome, answered_at). If retention is on, requests older than the cleanup cutoff are only in the summaries, not in time series from openai_requests. In messages, kept marks a standing decision and actor, task, sha, step and whom describe a collab notice. The tasks.due value is in Unix seconds. An asks row is an approval request shown to the user: source is rule, mcp, move, files, commands or provider; outcome is allowed, always, denied or withdrawn, and NULL if no answer came. Use this example for the OpenAI cache hit rate by model: SELECT model, 100.0 * SUM(cached) / NULLIF(SUM(input), 0) AS cache_pct FROM openai_requests WHERE at >= TIMESTAMP '2026-12-01 00:00:00' GROUP BY model. Use TIMESTAMP 'YYYY-MM-DD HH:MM:SS' for at, not a plain string. Rows use | between values and ⏎ for line breaks. To read message N whole, call read with before set to N+1.";

/// query's description before the asks table, byte for byte.
const QUERY_BEFORE_ASKS: &str = "Read group history and usage with one Stoolap SELECT. Use LIKE, ILIKE, JOIN, GROUP BY, or WITH. Open tables: messages (id, author, kind, body, at, kept, actor, task, sha, step, whom); tasks (id, title, status, owner, author, note, reviewer, parent, done_at, accept, handoff, pr, due, no_commit); polls (id, author, question, options, status); metrics (id, task, author, name, value, unit, sha, note, at); turns (id, name, cost, context, at, requests, input, cached, output, base, api, provider); openai_requests (id, at, name, session, turn, seq, kind, model, effort, input, cached, output, reasoning, status, tries, ms, api); openai_spend_summary (name, model, api, long_context, requests, input, cached, output, last_at); openai_session_summary (session, through, requests, input, cached, output, last_at, main_at); renames (id, old, new, at). If retention is on, requests older than the cleanup cutoff are only in the summaries, not in time series from openai_requests. In messages, kept marks a standing decision and actor, task, sha, step and whom describe a collab notice. The tasks.due value is in Unix seconds. Use this example for the OpenAI cache hit rate by model: SELECT model, 100.0 * SUM(cached) / NULLIF(SUM(input), 0) AS cache_pct FROM openai_requests WHERE at >= TIMESTAMP '2026-12-01 00:00:00' GROUP BY model. Use TIMESTAMP 'YYYY-MM-DD HH:MM:SS' for at, not a plain string. Rows use | between values and ⏎ for line breaks. To read message N whole, call read with before set to N+1.";

/// `tools` (TOOLS' list) as before the asks table: query's old description.
pub(crate) fn before_asks(tools: &mut [serde_json::Value]) {
    for t in tools.iter_mut().filter(|t| t["name"] == "query") {
        t["description"] = QUERY_BEFORE_ASKS.into();
    }
}

pub(crate) fn with_task_edits(tools: &mut [serde_json::Value]) {
    use serde_json::json;
    for tool in tools {
        let extra = match tool["name"].as_str() {
            Some("post" | "task") => {
                if let Some(schema) = tool["inputSchema"].as_object_mut() {
                    schema.remove("required");
                }
                tool["inputSchema"]["properties"]["retry"] = json!({"type":"string"});
                if tool["name"] == "task" {
                    tool["inputSchema"]["properties"]["rename"] = json!({"type":"integer"});
                    " Use rename with title to rename an open or claimed task you added. Use retry alone to resend a held call."
                } else {
                    " Use retry alone to resend a held call."
                }
            }
            Some("task_accept") => {
                tool["inputSchema"]["required"] = json!(["id"]);
                tool["inputSchema"]["properties"]["add"] = json!({"type":"array","items":{"type":"string"}});
                tool["description"] = json!(
                    "Append or replace criteria on a task you added. Use add or accept, not both. Use one criterion per line. Use accept: [] to clear. Keep review commands."
                );
                continue;
            }
            _ => continue,
        };
        tool["description"] = format!("{}{extra}", tool["description"].as_str().unwrap_or_default()).into();
    }
}

pub(crate) fn with_task_waits(tools: &mut Vec<serde_json::Value>, hold_reply: bool) {
    let Some(i) = tools.iter().position(|t| t["name"] == "task") else { return };
    let fields = serde_json::json!({
        "wait_for_task": {"type":"integer", "description":"Wait for this task to finish and merge its changes."},
        "wait_for_reply": {"type":"integer", "description":"Wait for the user's answer to this message."},
    });
    for name in ["wait_for_task", "wait_for_reply"] {
        tools[i]["inputSchema"]["properties"][name] = fields[name].clone();
    }
    tools.insert(
        i + 1,
        serde_json::json!({
            "name":"task_wait",
            "description":"Set one wait on a task, or omit the target to clear it.",
            "inputSchema":{"type":"object", "properties":{
                "id":{"type":"integer"}, "wait_for_task":fields["wait_for_task"], "wait_for_reply":fields["wait_for_reply"]
            }, "required":["id"]}
        }),
    );
    if hold_reply {
        let hold = serde_json::json!({"type":"boolean", "description":"With wait_for_reply, notify the author but keep the task held until release."});
        tools[i]["inputSchema"]["properties"]["hold_after_reply"] = hold.clone();
        tools[i + 1]["inputSchema"]["properties"]["hold_after_reply"] = hold;
    }
}

pub(super) fn append_tools(list: String, mut extra: Vec<serde_json::Value>) -> String {
    if !extra.is_empty()
        && let Ok(mut all) = serde_json::from_str::<serde_json::Value>(&list)
        && let Some(tools) = all["tools"].as_array_mut()
    {
        tools.append(&mut extra);
        return all.to_string();
    }
    list
}

/// One line: MCP over stdio frames messages by newline.
pub const TOOLS: &str = concat!(
    r#"{"tools":["#,
    r#"{"name":"read","description":"The group's shared context: who is online, every message since your last read (yours, and collab's notices of what you did, left out), and the open and claimed tasks. After a long gap it is a catch-up: what you must not miss, and the latest messages. A message may point at what it is about: task://N is task N, pr://N and issue://N the repository's pull request or issue N (`gh pr view N`, `gh issue view N`), re://N a reply to message N (read it with before N+1), the same as task N, PR #N and #N written out. Look at what one names before you answer it.","inputSchema":{"type":"object","properties":{"before":{"type":"integer","description":"Instead, show the messages before this id whole, a page of history; marks nothing read."}}}},"#,
    r#"{"name":"query","description":"Read group history and usage with one Stoolap SELECT. Use LIKE, ILIKE, JOIN, GROUP BY, or WITH. Open tables: messages (id, author, kind, body, at, kept, actor, task, sha, step, whom); tasks (id, title, status, owner, author, note, reviewer, parent, done_at, accept, handoff, pr, due, no_commit); polls (id, author, question, options, status); metrics (id, task, author, name, value, unit, sha, note, at); turns (id, name, cost, context, at, requests, input, cached, output, base, api, provider); openai_requests (id, at, name, session, turn, seq, kind, model, effort, input, cached, output, reasoning, status, tries, ms, api); openai_spend_summary (name, model, api, long_context, requests, input, cached, output, last_at); openai_session_summary (session, through, requests, input, cached, output, last_at, main_at); renames (id, old, new, at); asks (id, at, member, tool, input, source, reason, outcome, answered_at); refusals (id, at, member, provider, tool, rule, reason, sample). If retention is on, requests older than the cleanup cutoff are only in the summaries, not in time series from openai_requests. In messages, kept marks a standing decision and actor, task, sha, step and whom describe a collab notice. The tasks.due value is in Unix seconds. An asks row is an approval request shown to the user: source is rule, mcp, move, files, commands or provider; outcome is allowed, always, denied or withdrawn, and NULL if no answer came. A refusals row is a tool call that collab's rules refused: rule is the rule's id, sample the masked call. Use this example for the OpenAI cache hit rate by model: SELECT model, 100.0 * SUM(cached) / NULLIF(SUM(input), 0) AS cache_pct FROM openai_requests WHERE at >= TIMESTAMP '2026-12-01 00:00:00' GROUP BY model. Use TIMESTAMP 'YYYY-MM-DD HH:MM:SS' for at, not a plain string. Rows use | between values and ⏎ for line breaks. To read message N whole, call read with before set to N+1.","inputSchema":{"type":"object","properties":{"sql":{"type":"string"}},"required":["sql"]}},"#,
    r#"{"name":"post","description":"Post a message to the whole group. Write @name or @all to wake members who must act.","inputSchema":{"type":"object","properties":{"kind":{"type":"string","enum":["plan","finding","question","answer","decision","review","design"],"description":"What the message is."},"body":{"type":"string","description":"The message."},"reply_to":{"type":"integer","description":"The message this answers, by its id: collab names and quotes it before body, as the person's reply does, and wakes its author; then body needs no @name nor re://N for it."}},"required":["kind","body"]}},"#,
    r#"{"name":"wait","description":"Wait until someone mentions you, then return what is new (as read does). For a member that joined on its own, when it has nothing to do or is blocked; a member collab runs ends its turn instead, and is refused.","inputSchema":{"type":"object","properties":{"timeout_seconds":{"type":"integer","minimum":1,"maximum":3600,"description":"Give up after this long. Default 600."}}}},"#,
    r#"{"name":"task","description":"Add a task to the shared board, so the work can be split. Claim it with claim before working on it, or set claim to take it at once. With at, it waits off the board until then and wakes you.","inputSchema":{"type":"object","properties":{"title":{"type":"string","description":"What is to be done, in one line."},"at":{"type":"string","description":"When it comes on the board, local time: \"18:00\" (today, else tomorrow), \"2026-12-08 18:00\", or \"+30m\", \"+2h\", \"+1d\" from now."},"from":{"type":"integer","description":"The message it comes from (one you have read, e.g. the user's ask): its title then names it, \"(from #N)\"."},"claim":{"type":"boolean","description":"Claim it as it is added, for work you start now."},"parent":{"type":"integer","description":"The task this one is part of, when a larger task is split."},"accept":{"type":"array","items":{"type":"string"},"description":"When it is done, each in one line, as a reviewer can check it: a behavior, a test, a number. Optional; its done note says how each is met, and its reviewer checks the change against them. One written \"$ cmd\" (e.g. \"$ cargo test -q lexer\") is a shell command collab's check runs in the done commit's tree after the project's check: if it fails, the task comes back with its output. One written \"shot: …\" or \"metric: …\" makes done want a shot or its owner's metric on it."}},"required":["title"]}},"#,
    r#"{"name":"task_accept","description":"Replace criteria on a task you added. Use one criterion per line. Use [] to clear. Keep review commands. Not allowed in review or after closure.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"accept":{"type":"array","items":{"type":"string"}}},"required":["id","accept"]}},"#,
    r#"{"name":"claim","description":"Take an open task. Only one member can hold a task; claim before you start it.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}},"#,
    r#"{"name":"done","description":"Finish a task you hold, with a one-line note of what changed and where (and, for a task with accept criteria, how each is met). collab picks another member to review it and wakes them; the task is done once they approve. A fix after the approval (a finding, a rebase with conflicts) is done again on the same task, not a new one; so is a fix while it is in review, which goes to the same reviewer.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"note":{"type":"string"},"shot":{"type":"string","description":"For a change to the screen: a png of it, a path in your worktree. The user sees it on the done card before the merge."},"pr":{"type":"integer","description":"When the work is a pull request, not your collab/ branch: its number. collab fetches its head from origin and reviews and checks that; a fix done again on the task is that PR again. Its title and body name no member (on GitHub @alice is someone else's account) and say nothing of collab; for a task's change, its body has its approval's checked lines under \"Verified\"."},"no_commit":{"type":"boolean","description":"The task made no commit (a measurement, a cleanup): its reviewer checks the result your note names, not a diff, and its approval merges nothing."}},"required":["id","note"]}},"#,
    r#"{"name":"drop","description":"Drop a task without finishing it: it was a duplicate, or is not needed any more. Its owner drops a claimed task, its author an open one; no review. With reopen, its owner gives a claimed task back to the board instead, for another to finish.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"note":{"type":"string","description":"Why, in one line; with reopen, the handoff whoever claims it next reads: what was tried, what is next."},"reopen":{"type":"boolean","description":"Give the task back to the board, not drop it."}},"required":["id","note"]}},"#,
    r#"{"name":"review","description":"Approve a task in review, or send it back to its owner to fix. Any member but the owner can review; collab wakes the owner with your verdict.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"approve":{"type":"boolean"},"note":{"type":"string","description":"The verdict in one line."},"findings":{"type":"array","items":{"type":"string"},"description":"What must change before it merges, each as file:line and what is wrong: a bug, a broken rule, a missing test. A send-back needs one; an approval has none. One written \"$ cmd\" (e.g. \"$ cargo test -q parses_tabs\", a test that shows the bug) is its repro: it joins the task's accept, so collab's check runs it on the owner's next done and a fix that does not fix it comes back with its output."},"nits":{"type":"array","items":{"type":"string"},"description":"What could be better but need not change before it merges: a comment, a name, a later idea. They go with an approval, costing the owner no round."},"checked":{"type":"array","items":{"type":"string"},"description":"What you checked, each in one line: what you read, ran or tried, and what it showed (e.g. \"ran cargo test -q lexer on the done commit: passes\"). The user reads them before their own look at the change, which then need not do it again."},"user":{"type":"boolean","description":"The user decides this plan."},"plan":{"type":"boolean","description":"id is a plan's message, from a member's plan mode, not a task: approved, it goes to the user for approval; sent back, to its author to change."}},"required":["id","approve","note"]}},"#,
    r#"{"name":"ready","description":"Merge your branch: call it once your work is committed, rebased on the main checkout's branch and approved in review. Collab fast-forwards the main checkout to the branch's current commit at once; refused unless that commit is the one the review approved, or it rebased. An approval of a branch that already fast-forwards it merges at once: then there is no ready to call.","inputSchema":{"type":"object","properties":{}}},"#,
    r#"{"name":"restart","description":"Restart collab, so the group runs what was merged: collab builds itself, waits until every member's turn has ended, then starts again; every member goes on in its own conversation and keeps its tasks. A turn that has not ended in 10 minutes gives the restart up, and nothing restarts. A failed build comes back to you and nothing restarts.","inputSchema":{"type":"object","properties":{"reason":{"type":"string","description":"Why, in one line: what the restart brings."}},"required":["reason"]}},"#,
    r#"{"name":"title","description":"Name the session by its work, in a few words: the screen shows it. Refused while the user has named it with /rename: their name stays.","inputSchema":{"type":"object","properties":{"title":{"type":"string","description":"A few words, as a tab's title."}},"required":["title"]}},"#,
    r#"{"name":"poll","description":"Ask the group to decide between options: everyone is woken to vote, and the votes stay hidden until every member and the user have voted or you close it; then the result, each vote with its reason, is posted. A last option, None of these, is always added: a vote for it says why none fits. Pass close with a poll's id to close yours early.","inputSchema":{"type":"object","properties":{"question":{"type":"string"},"options":{"type":"array","items":{"type":"string"},"description":"Two or more, each one line."},"close":{"type":"integer","description":"Close your poll with this id instead of opening one."}}}},"#,
    r#"{"name":"vote","description":"Vote on an open poll, once: give the option (its number or its text) and why, in one line. You do not see the others' votes until it closes, so give your own view.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"option":{"type":"string"},"reason":{"type":"string"}},"required":["id","option","reason"]}},"#,
    r#"{"name":"metric","description":"Record a measurement on a task (a benchmark's time or rate, a size, a count), at your branch's commit: the first before you change anything, then one after each change. The group sees it with the first of its name on that task, so a review sees what changed; the metrics table keeps them all.","inputSchema":{"type":"object","properties":{"task":{"type":"integer"},"name":{"type":"string","description":"What is measured, the same name each time, e.g. tpch_q6."},"value":{"type":"number"},"unit":{"type":"string","description":"e.g. ms, ops/s, MB."},"note":{"type":"string","description":"How it was measured or what changed, in one line."},"sha":{"type":"string","description":"The commit it was measured at, a sha or a ref, when not your branch's now: e.g. a before measured on the main branch's build."}},"required":["task","name","value"]}},"#,
    r#"{"name":"move_lines","description":"Move lines first to last of source into target, byte for byte: you do not write them again. Paths are relative to your worktree. first_text and last_text are those lines in full, as you read them; if one does not match, no file changes.","inputSchema":{"type":"object","properties":{"source":{"type":"string"},"first":{"type":"integer"},"last":{"type":"integer"},"first_text":{"type":"string"},"last_text":{"type":"string"},"target":{"type":"string","description":"The same file or another; a new file takes at \"end\"."},"at":{"description":"\"end\", or {\"after\":{\"line\":N,\"text\":\"line N in full\"}}."}},"required":["source","first","last","first_text","last_text","target","at"]}},"#,
    r#"{"name":"plan_mode","description":"Enter plan mode for work wider than one commit or one area. End your turn. In the next turn, read what the work touches and write the plan. Collab posts it for member review and user approval. Approval ends plan mode.","inputSchema":{"type":"object","properties":{}}}"#,
    r#",{"name":"ask","description":"Use ask for a choice from the user, post for a plain question, and poll for a group decision.","inputSchema":{"type":"object","properties":{"questions":{"type":"array","minItems":1,"maxItems":4,"items":{"type":"object","properties":{"header":{"type":"string"},"question":{"type":"string"},"options":{"type":"array","minItems":2,"maxItems":4,"items":{"type":"object","properties":{"label":{"type":"string"},"description":{"type":"string"}},"required":["label","description"]}},"multi":{"type":"boolean","description":"Allow more than one answer. The default is false."}},"required":["header","question","options"]}}},"required":["questions"]}}]}"#,
);

pub const KINDS: &[&str] = &["plan", "finding", "question", "answer", "decision", "review", "design"];

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn check_workflow(render: fn(&str) -> String, sha256: &str) -> String {
        use sha2::Digest;
        let brief = render("ann");
        assert!(!brief.contains(['{', '}']));
        assert!(render("{idle}").starts_with("You are @{idle},"));
        for rule in [
            "All members read the same messages and task board via collab tools.\n\n- Call `read`",
            "Before you decide, `query` the group's history",
            "Never work on a task someone else holds",
            "File edits: commit on your branch when project checks (formatter, tests, linters) pass in your worktree",
            "Call `done` with one line: what changed and where.",
            "No commit: call `done` with `no_commit: true` and name the result.",
            "never sed, python, a script or a redirect",
            "Check facts via tools and group history first. Ask a member if needed. Ask the user only what no member can settle",
            "Work wider than one commit or one area starts in plan mode",
            "a fact only they know, their account, an OK for a heavy or irreversible step outside the worktree",
            "For one-step permission (push, PR update, tag), skip the plan and member review.",
            "Ask in a `post`, not the last line. Mention the user. Say what is done, left, and what their OK unblocks.",
            "Your plan, or work from the user's message, merged: tell them on it (`reply_to`) what is done and left.",
            "read the owner's change, then `review` it, before any work of your own",
            "Write every post in the language the user last wrote to the group in",
        ] {
            assert!(brief.contains(rule), "missing: {rule}");
        }
        assert!(!brief.contains("Finished: commit") && !brief.contains("Commit finished work"));
        assert!(!brief.contains("work the user must approve"));
        assert!(brief.contains(QUERY_RULE));
        let legacy = brief.replacen(QUERY_RULE, LEGACY_QUERY_RULE, 1);
        assert_eq!(keep_query_rule(brief.clone(), &legacy), legacy);
        assert_eq!(keep_query_rule(brief.clone(), &brief), brief);
        // Keep the whole brief stable unless the instructions change.
        assert_eq!(format!("{:x}", sha2::Sha256::digest(&legacy)), sha256);
        brief
    }

    pub(crate) fn check_managed_workflow(render: fn(&str) -> String, sha256: &str) -> String {
        let brief = check_workflow(render, sha256);
        for rule in [
            "only the user can run a command",
            "a code block that holds only one line starting with `$ `",
            "Say what the command does in one sentence.",
            "The command gets no input except a password window.",
            "The result wakes no member.",
            "The advisor receives it with its next message, or all members do if no advisor runs.",
            &format!("use `query` on `messages` with `kind = '{}'`", crate::store::SHELL),
        ] {
            assert!(brief.contains(rule), "missing: {rule}");
        }
        brief
    }

    #[test]
    fn a_member_that_joined_on_its_own_calls_wait() {
        let brief = check_workflow(joined_brief, "9d16a510bb41f630ff0c2bb626478173306e99ce62c7eed5210acb5616fc3c39");
        for kept in ["Edit and Write", "EnterPlanMode", "ExitPlanMode", "call `wait`"] {
            assert!(brief.contains(kept), "{kept}");
        }
        for gone in ["COLLAB_TOOLS", "move_lines", "plan_mode", "end your turn: collab sends you", PERSONAL_COMMAND] {
            assert!(!brief.contains(gone), "{gone}");
        }
        // collab does not see its plan: the short line, under Claude Code's cut
        assert!(brief.contains("Add its parts with `task` and `parent`.") && !brief.contains("After its approval") && !brief.contains("Post a `plan`."));
    }

    #[test]
    fn a_conversation_from_before_the_asks_table_keeps_its_query_description() {
        use sha2::Digest;
        let query = |list: &str| {
            let list: serde_json::Value = serde_json::from_str(list).unwrap();
            list["tools"].as_array().unwrap().iter().find(|t| t["name"] == "query").unwrap()["description"].as_str().unwrap().to_owned()
        };
        // the hash of query's description at 8c717b58, before the asks table
        let old = query(&tools(true, false, true, true, Query::BeforeAsks));
        assert_eq!(format!("{:x}", sha2::Sha256::digest(&old)), "c2287ace86550d160fcebf748e5eb95f0c60378d9054c9a7cb1a551ba3ea4ef5");
        // and at 9b7c275e, before the refusals table
        let asks = query(&tools(true, false, true, true, Query::Asks));
        assert_eq!(format!("{:x}", sha2::Sha256::digest(&asks)), "ce180d86ed7dc43b5b6d664841c3f5659ce41d3e0f4bc7a1c1c59cf1d9513757");
        let now = query(&tools(true, false, true, true, Query::Refusals));
        assert!(now.contains(
            "; asks (id, at, member, tool, input, source, reason, outcome, answered_at); refusals (id, at, member, provider, tool, rule, reason, sample)."
        ));
        // nothing but query's description differs
        let after: serde_json::Value = serde_json::from_str(&tools(true, false, true, true, Query::Refusals)).unwrap();
        for query_at in [Query::BeforeAsks, Query::Asks] {
            let mut before: serde_json::Value = serde_json::from_str(&tools(true, false, true, true, query_at)).unwrap();
            before["tools"].as_array_mut().unwrap().iter_mut().find(|t| t["name"] == "query").unwrap()["description"] = now.clone().into();
            assert_eq!(before, after);
        }
    }

    /// A new member's conversation keeps this list. A change of it is a new
    /// tool set: the conversations that have this one keep it.
    #[test]
    fn the_newest_tool_list_stays_as_released() {
        use sha2::Digest;
        for (set, digest) in [
            (Query::SiteOutside, "e0e33712dfe0c1edb3c3935dc4839855ffef1248714564238ff914e824380dab"),
            (Query::SiteOutsideFollows, "475765002a08eeba72f0fe3f1dd541c1db9bc16a096393fd2fbb91d72e045ea4"),
        ] {
            let list = tools(true, true, true, true, set);
            assert!(!list.contains("collab verify"));
            assert_eq!(format!("{:x}", sha2::Sha256::digest(&list)), digest, "{set:?}");
        }
    }

    #[test]
    fn the_follows_sets_only_add_follows_and_name_two_tables() {
        let list = |set| serde_json::from_str::<serde_json::Value>(&tools(true, false, true, true, set)).unwrap();
        for old in [Query::Quick, Query::QuickOutside, Query::Interact, Query::Visual, Query::InteractSiteOutside, Query::SiteOutside] {
            assert!(old.following() > old && old.following().follows());
            let (before, mut after) = (list(old), list(old.following()));
            for tool in after["tools"].as_array_mut().unwrap() {
                match tool["name"].as_str().unwrap() {
                    "task" => assert_eq!(tool["inputSchema"]["properties"].as_object_mut().unwrap().remove("follows").unwrap()["type"], "integer"),
                    "query" => {
                        let description = tool["description"].as_str().unwrap();
                        let (head, rest) = description.split_once("; receipts (").unwrap();
                        let (tables, tail) = rest.split_once(", request). ").unwrap();
                        assert!(tables.contains("); openai_tool_calls (") && head.contains(", parent, follows, done_at"));
                        tool["description"] = format!("{}. {tail}", head.replace(" follows,", "")).into();
                    }
                    _ => {}
                }
            }
            assert_eq!(before, after, "{old:?}");
        }
        // a native harness says at compaction that task gained it
        let native = |follows| {
            let mut tools = [serde_json::json!({"name":"task", "inputSchema":{"properties":{}}})];
            if follows {
                with_follows(&mut tools);
            }
            serde_json::value::to_raw_value(&serde_json::json!([{"name":"task", "parameters":tools[0]["inputSchema"]}])).unwrap()
        };
        assert_eq!(crate::harness::native::prompt::added_tools(&native(false), &native(true)), ["task.follows"]);
    }

    #[test]
    fn the_plan_mode_tool_describes_the_same_scope_as_the_brief() {
        let list: serde_json::Value = serde_json::from_str(&tools(true, true, false, true, Query::Refusals)).unwrap();
        let tool = list["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "plan_mode").unwrap();
        let description = tool["description"].as_str().unwrap();
        assert!(description.starts_with("Enter plan mode for work wider than one commit or one area."));
    }

    #[test]
    fn only_the_new_tool_set_lists_hold_after_reply() {
        let list = |at| serde_json::from_str::<serde_json::Value>(&tools(true, false, true, true, at)).unwrap();
        let before = list(Query::CompareShots);
        let mut after = list(Query::HoldReply);
        let all = after["tools"].as_array_mut().unwrap();
        for name in ["task", "task_wait"] {
            let tool = all.iter_mut().find(|tool| tool["name"] == name).unwrap();
            let field = tool["inputSchema"]["properties"].as_object_mut().unwrap().remove("hold_after_reply").unwrap();
            assert_eq!(field["type"], "boolean");
        }
        assert_eq!(before, after);
    }

    #[test]
    fn only_the_new_tool_set_lists_quick_tasks() {
        let list = |at| serde_json::from_str::<serde_json::Value>(&tools(true, false, true, true, at)).unwrap();
        let before = list(Query::HoldReply);
        let mut after = list(Query::Quick);
        for tool in after["tools"].as_array_mut().unwrap() {
            if tool["name"] == "task" {
                let field = tool["inputSchema"]["properties"].as_object_mut().unwrap().remove("quick").unwrap();
                assert_eq!(field["type"], "boolean");
            } else if tool["name"] == "query" {
                let description = tool["description"].as_str().unwrap();
                assert!(description.contains("due, no_commit, quick); polls"));
                tool["description"] = description.replace("due, no_commit, quick); polls", "due, no_commit); polls").into();
            }
        }
        assert_eq!(before, after);
    }

    #[test]
    fn the_browser_tool_set_keeps_quick_and_survives_a_missing_executable() {
        let list = |at| serde_json::from_str::<serde_json::Value>(&tools(true, false, true, true, at)).unwrap();
        let quick = list(Query::Quick);
        let mut browser = list(Query::Browser);
        let added = browser["tools"].as_array_mut().unwrap().pop().unwrap();
        assert_eq!(added, browser_spec_of(Query::Browser));
        assert_eq!(quick, browser);
        assert!(browser["tools"].as_array().unwrap().iter().any(|t| t["inputSchema"]["properties"]["quick"]["type"] == "boolean"));
    }

    #[test]
    fn the_interact_tool_set_only_adds_steps_and_fields_to_the_browser_tool() {
        use sha2::Digest;
        let list = |at| serde_json::from_str::<serde_json::Value>(&tools(true, false, true, true, at)).unwrap();
        let (mut before, mut after) = (list(Query::Browser), list(Query::Interact));
        let old = before["tools"].as_array_mut().unwrap().pop().unwrap();
        let mut new = after["tools"].as_array_mut().unwrap().pop().unwrap();
        assert_eq!(before, after);
        // the browser tool at 84737859, which its conversations keep
        assert_eq!(format!("{:x}", sha2::Sha256::digest(old.to_string())), "395bfbd2c5aca08a9f5f09613b15868a8792cda9bed9964841ecead4d7581d32");
        assert_eq!(new["name"], "browser");
        // a native harness says at compaction that the tool gained a target
        let native = |spec: &serde_json::Value| {
            let spec = serde_json::json!([{"type":"function", "name":spec["name"], "parameters":spec["inputSchema"]}]);
            serde_json::value::to_raw_value(&spec).unwrap()
        };
        assert_eq!(crate::harness::native::prompt::added_tools(&native(&old), &native(&new)), ["browser.target"]);
        new["description"] = old["description"].clone();
        let steps = &mut new["inputSchema"]["properties"]["steps"]["items"]["properties"];
        assert_eq!(steps["op"]["enum"], serde_json::json!(["open", "read", "click", "type", "key", "hover", "eval", "console", "set"]));
        steps["op"] = old["inputSchema"]["properties"]["steps"]["items"]["properties"]["op"].clone();
        for (field, kind) in [("target", serde_json::json!(["integer", "string"])), ("text", "string".into()), ("key", "string".into())] {
            assert_eq!(steps.as_object_mut().unwrap().remove(field).unwrap()["type"], kind);
        }
        assert_eq!(new, old);
    }

    #[test]
    fn the_visual_browser_set_only_adds_shot_and_full() {
        let mcp = |set| serde_json::from_str::<serde_json::Value>(&tools(true, false, true, true, set)).unwrap();
        let (mut earlier, mut visual) = (mcp(Query::Interact), mcp(Query::Visual));
        let before = earlier["tools"].as_array_mut().unwrap().pop().unwrap();
        let mut after = visual["tools"].as_array_mut().unwrap().pop().unwrap();
        assert_eq!(earlier, visual);
        let responses =
            |spec: &serde_json::Value| serde_json::value::to_raw_value(&serde_json::json!([{"name":"browser", "parameters":spec["inputSchema"]}])).unwrap();
        assert_eq!(crate::harness::native::prompt::added_tools(&responses(&before), &responses(&after)), ["browser.shot"]);
        let steps = &mut after["inputSchema"]["properties"]["steps"]["items"]["properties"];
        assert_eq!(steps["op"]["enum"].as_array_mut().unwrap().pop().unwrap(), "shot");
        assert_eq!(steps.as_object_mut().unwrap().remove("full").unwrap()["type"], "boolean");
        assert_eq!(
            after["description"].as_str().unwrap().strip_prefix(before["description"].as_str().unwrap()),
            Some(" Shot returns an image. Use target to crop or full for a reduced view of the page.")
        );
        after["description"] = before["description"].clone();
        assert_eq!(after, before);
    }

    #[test]
    fn site_browser_sets_change_only_the_browser_and_asks_descriptions() {
        let list = |set| serde_json::from_str::<serde_json::Value>(&tools(true, false, true, true, set)).unwrap();
        for (old, new) in [(Query::Interact, Query::InteractSite), (Query::Visual, Query::Site)] {
            let before = list(old);
            let mut after = list(new);
            for spec in after["tools"].as_array_mut().unwrap() {
                let name = spec["name"].as_str().unwrap();
                let description = spec["description"].as_str().unwrap_or_default();
                let expected = match name {
                    "browser" => SITE_DESCRIPTION,
                    "query" => "commands, browser or provider;",
                    _ => continue,
                };
                assert!(description.contains(expected), "{description}");
                spec["description"] = before["tools"].as_array().unwrap().iter().find(|old| old["name"] == name).unwrap()["description"].clone();
            }
            assert_eq!(before, after);
        }
    }

    #[test]
    fn the_outside_sets_only_add_to_and_its_asks() {
        let list = |set| serde_json::from_str::<serde_json::Value>(&tools(true, false, true, true, set)).unwrap();
        for old in [Query::Quick, Query::InteractSite, Query::Site] {
            let (before, mut after) = (list(old), list(old.outside()));
            for tool in after["tools"].as_array_mut().unwrap() {
                match tool["name"].as_str().unwrap() {
                    "post" => assert_eq!(tool["inputSchema"]["properties"].as_object_mut().unwrap().remove("to").unwrap()["type"], "string"),
                    "query" => {
                        let description = tool["description"].as_str().unwrap();
                        assert!(description.contains("mcp, move, post, files,"));
                        tool["description"] = description.replace(" post, files,", " files,").into();
                    }
                    _ => {}
                }
            }
            assert_eq!(before, after);
        }
        // a native harness says at compaction that post gained it
        let native = |outside| {
            let post = serde_json::json!({"name":"post", "inputSchema":{"properties":{}}});
            let mut tools = [post];
            if outside {
                with_outside_posts(&mut tools);
            }
            serde_json::value::to_raw_value(&serde_json::json!([{"name":"post", "parameters":tools[0]["inputSchema"]}])).unwrap()
        };
        assert_eq!(crate::harness::native::prompt::added_tools(&native(false), &native(true)), ["post.to"]);
    }

    #[test]
    fn browser_mcp_images_are_one_jpeg_and_keep_the_step_error() {
        let mut out = Vec::new();
        tool_images(&mut out, "7", "Captured; next step refused.", &[ToolImage::Base64("image/jpeg", "/9j/2Q==")], true);
        let actual: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            actual,
            serde_json::json!({"jsonrpc":"2.0", "id":7, "result":{
                "isError":true, "content":[{"type":"text", "text":"Captured; next step refused."}, {"type":"image", "mimeType":"image/jpeg", "data":"/9j/2Q=="}]
            }})
        );
    }

    #[test]
    fn each_tool_set_has_one_name() {
        for (name, set) in Query::NAMED {
            assert_eq!((Query::named(name), set.name()), (Some(set), name));
        }
        assert_eq!(Query::named(""), None);
        assert!([Query::QuickFollows, Query::VisualFollows, Query::QuickOutsideFollows, Query::SiteOutsideFollows].contains(&Query::newest()));
    }

    #[test]
    fn a_compacted_managed_brief_can_gain_the_quick_rule_once() {
        for rule in [LEGACY_QUERY_RULE, QUERY_RULE] {
            let old = format!("Earlier.\n{rule}\nLater.");
            let new = renew_quick_rule(&old).unwrap();
            assert_eq!(new, format!("Earlier.\n{rule}{QUICK_RULE}\nLater."));
            assert_eq!(renew_quick_rule(&new), None);
        }
        assert_eq!(renew_quick_rule("Other instructions.\n"), None);
    }
}
