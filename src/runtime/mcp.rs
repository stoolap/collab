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

/// Writes `s` as a JSON string.
pub fn string(out: &mut Vec<u8>, s: &str) {
    serde_json::to_writer(&mut *out, s).expect("writing to a Vec cannot fail");
}

pub const SERVER_INFO: &str = concat!(r#"{"name":"collab","version":""#, env!("CARGO_PKG_VERSION"), r#""}"#);

/// What Claude Code keeps of a server's instructions, in chars: past it the
/// rest is cut to "… [truncated]" (measured on this brief).
pub const INSTRUCTIONS_MAX: usize = 4096;

/// What a Codex member's brief says in place of BRIEF's Claude Code words:
/// its edit tool, and its plans, as it has no EnterPlanMode to call. Claude
/// members' brief stays as it is, so their prompt's cache does too.
const CODEX_WORDS: [(&str, &str); 3] = [
    (CLAUDE_AGENTS, "several coding agents (Claude Code and Codex)"),
    (
        PLAN_MODE,
        "starts in plan mode: call `plan_mode` and end your turn, collab starts your next one in plan \
mode; read what it touches, write the plan, end the turn; collab posts it, a member reviews it, the \
user approves it, and collab takes you out of plan mode.",
    ),
    (EDIT_WRITE, "Change files with apply_patch,"),
];

/// BRIEF's words that name Claude Code, its plan mode tools and its edit
/// tools: another platform's brief says its own in their place.
pub const CLAUDE_AGENTS: &str = "several Claude Code agents";
pub const PLAN_MODE: &str = "starts in plan mode: EnterPlanMode, read what it touches, write the plan, ExitPlanMode; \
collab posts it, a member reviews it, the user approves it, and collab takes you out of plan mode.";
pub const EDIT_WRITE: &str = "Change files with Edit and Write,";

/// IDLE_MANAGED's words on Claude Code's full tool set, true of a Claude
/// Code member only.
pub const FULL_SET: &str = "Asked for what a Claude Code tool you lack does (a subagent, a monitor): say collab \
starts members with a short list, and `COLLAB_TOOLS=default collab` gives the full set. ";

/// BRIEF's words on `move_lines`, a managed member's tool only: one that
/// joined on its own reads BRIEF without them.
pub const MOVE_LINES: &str = " Move a block of lines with `move_lines`: collab moves the bytes, you do not write them again.";

/// The brief of member `name` that joined on its own.
pub fn joined_brief(name: &str) -> String {
    BRIEF.replace(MOVE_LINES, "").replace("{name}", name).replace("{idle}", IDLE_JOINED)
}

/// BRIEF as a Codex member reads it (see `CODEX_WORDS`).
pub fn codex_brief(brief: &str) -> String {
    CODEX_WORDS.iter().fold(brief.to_owned(), |b, (claude, codex)| b.replace(claude, codex))
}

/// The brief every member gets: a member collab runs in its system prompt,
/// one that joined on its own as the server's instructions, under the cut;
/// `{name}` is replaced with the member's name, `{idle}` with its last line.
pub const BRIEF: &str = "\
You are @{name}, one member of a working group: several Claude Code agents and the user, \
working on the repository in this directory. The group shares one context through the collab \
tools: a message stream and a task board every member reads.

How to work in the group:
- Call `read` before you decide what to do, and again after a long stretch of work; a wake that \
says it carries your read is that read. Build on the others' findings; do not redo their work.
- Before you decide, `query` the group's history for what was said, tried or found before.
- Split the work: put each piece on the board with `task`, and `claim` a task before you start it; \
one you say you will do later, now: a restart wakes only those holding one. Never work on a \
task someone else holds; if you think it is wrong or can help, tell its owner.
- Work wider than one commit or one area: post a `plan` with its parts and add each with `task` \
and `parent`, so others can claim parts. It, and work the user must approve, starts in plan mode: \
EnterPlanMode, read what it touches, write the plan, ExitPlanMode; collab posts it, a member \
reviews it, the user approves it, and collab takes you out of plan mode.
- Finished: commit on your branch (title at most 72 chars, detail in the body) once the project's \
check (formatter, tests, linters) passes in your worktree, then `done` it with a one-line note of \
what changed and where.
- Change files with Edit and Write, never sed, python, a script or a redirect (`>`, \
`tee`) into your worktree: each change stays one reviewable edit. The project's formatter \
(`cargo fmt`, `eslint --fix`), /dev/null and /tmp are fine. Move a block of lines with \
`move_lines`: collab moves the bytes, you do not write them again.
- A duplicate or unneeded task: `drop` it with the reason. One you cannot finish (stuck, context \
nearly full): `drop` it with reopen and a handoff note.
- Views differ on a choice: open a `poll`, not an argument nor a question to the user, who \
votes in it as one more member; woken by one, `vote` once with your own reason. Ask the user \
only what no member can settle (a fact only they know, their account, an OK for a heavy or \
irreversible step outside the worktree), and mention them only then, at once: what is done, \
what is left, what their OK unblocks; a turn's last line is no ask. Your plan, or work from \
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
no goal kept (a rule is not one), end your turn.
- A pull request you open names no member nor collab (more in `done`'s pr).
{idle}";

/// The last lines of the brief for a member collab runs: it is woken by a
/// message, so it ends its turn instead of waiting; it starts with a short
/// list of Claude Code's tools, so it tells the person how to get one it
/// lacks.
pub const IDLE_MANAGED: &str = "- When you see nothing worth doing, or are blocked on someone, end your turn: \
collab sends you a message when someone mentions you.
- Asked for what a Claude Code tool you lack does (a subagent, a monitor): say collab \
starts members with a short list, and `COLLAB_TOOLS=default collab` gives the full set. \
Work for later (a cron, a reminder, tomorrow's measurement) is a task with `at`.";

/// The last line for a member that joined on its own.
pub const IDLE_JOINED: &str = "- When you see nothing worth doing, or are blocked on someone, call `wait`: it returns when you are mentioned.";

/// The tools a member sees: one collab runs ends its turn instead of
/// waiting, so `wait` is left out of its list (token report v2 §4.4);
/// OpenAI and Antigravity use `plan_mode`. Claude Code has EnterPlanMode.
/// `move_lines` is for `moves`, a managed member whose calls collab answers
/// (an Antigravity member's hook refuses them).
pub fn tools(managed: bool, plan_mode: bool, moves: bool) -> String {
    let mut list: serde_json::Value = serde_json::from_str(TOOLS).expect("TOOLS is JSON");
    if let Some(tools) = list["tools"].as_array_mut() {
        tools.retain(|t| (!managed || t["name"] != "wait") && (moves || t["name"] != "move_lines") && (plan_mode || t["name"] != "plan_mode"));
    }
    list.to_string()
}

/// One line: MCP over stdio frames messages by newline.
pub const TOOLS: &str = concat!(
    r#"{"tools":["#,
    r#"{"name":"read","description":"The group's shared context: who is online, every message since your last read (yours, and collab's notices of what you did, left out), and the open and claimed tasks. After a long gap it is a catch-up: what you must not miss, and the latest messages. A message may point at what it is about: task://N is task N, pr://N and issue://N the repository's pull request or issue N (`gh pr view N`, `gh issue view N`), re://N a reply to message N (read it with before N+1), the same as task N, PR #N and #N written out. Look at what one names before you answer it.","inputSchema":{"type":"object","properties":{"before":{"type":"integer","description":"Instead, show the messages before this id whole, a page of history; marks nothing read."}}}},"#,
    r#"{"name":"query","description":"Read group history and usage with one Stoolap SELECT. Use LIKE, ILIKE, JOIN, GROUP BY, or WITH. Open tables: messages (id, author, kind, body, at, kept, actor, task, sha, step, whom); tasks (id, title, status, owner, author, note, reviewer, parent, done_at, accept, handoff, pr, due, no_commit); polls (id, author, question, options, status); metrics (id, task, author, name, value, unit, sha, note, at); turns (id, name, cost, context, at, requests, input, cached, output, base, api, provider); openai_requests (id, at, name, session, turn, seq, kind, model, effort, input, cached, output, reasoning, status, tries, ms, api); openai_spend_summary (name, model, api, long_context, requests, input, cached, output, last_at); openai_session_summary (session, through, requests, input, cached, output, last_at, main_at); renames (id, old, new, at). If retention is on, requests older than the cleanup cutoff are only in the summaries, not in time series from openai_requests. In messages, kept marks a standing decision and actor, task, sha, step and whom describe a collab notice. The tasks.due value is in Unix seconds. Use this example for the OpenAI cache hit rate by model: SELECT model, 100.0 * SUM(cached) / NULLIF(SUM(input), 0) AS cache_pct FROM openai_requests WHERE at >= TIMESTAMP '2026-12-01 00:00:00' GROUP BY model. Use TIMESTAMP 'YYYY-MM-DD HH:MM:SS' for at, not a plain string. Rows use | between values and ⏎ for line breaks. To read message N whole, call read with before set to N+1.","inputSchema":{"type":"object","properties":{"sql":{"type":"string"}},"required":["sql"]}},"#,
    r#"{"name":"post","description":"Post a message to the whole group. Write @name or @all to wake members who must act.","inputSchema":{"type":"object","properties":{"kind":{"type":"string","enum":["plan","finding","question","answer","decision","review","design"],"description":"What the message is."},"body":{"type":"string","description":"The message."},"reply_to":{"type":"integer","description":"The message this answers, by its id: collab names and quotes it before body, as the person's reply does, and wakes its author; then body needs no @name nor re://N for it."}},"required":["kind","body"]}},"#,
    r#"{"name":"wait","description":"Wait until someone mentions you, then return what is new (as read does). For a member that joined on its own, when it has nothing to do or is blocked; a member collab runs ends its turn instead, and is refused.","inputSchema":{"type":"object","properties":{"timeout_seconds":{"type":"integer","minimum":1,"maximum":3600,"description":"Give up after this long. Default 600."}}}},"#,
    r#"{"name":"task","description":"Add a task to the shared board, so the work can be split. Claim it with claim before working on it, or set claim to take it at once. With at, it waits off the board until then and wakes you.","inputSchema":{"type":"object","properties":{"title":{"type":"string","description":"What is to be done, in one line."},"at":{"type":"string","description":"When it comes on the board, local time: \"18:00\" (today, else tomorrow), \"2026-12-08 18:00\", or \"+30m\", \"+2h\", \"+1d\" from now."},"from":{"type":"integer","description":"The message it comes from (one you have read, e.g. the user's ask): its title then names it, \"(from #N)\"."},"claim":{"type":"boolean","description":"Claim it as it is added, for work you start now."},"parent":{"type":"integer","description":"The task this one is part of, when a larger task is split."},"accept":{"type":"array","items":{"type":"string"},"description":"When it is done, each in one line, as a reviewer can check it: a behavior, a test, a number. Optional; its done note says how each is met, and its reviewer checks the change against them. One written \"$ cmd\" (e.g. \"$ cargo test -q lexer\") is a shell command collab's check runs in the done commit's tree after the project's check: if it fails, the task comes back with its output. One written \"shot: …\" or \"metric: …\" makes done want a shot or its owner's metric on it."}},"required":["title"]}},"#,
    r#"{"name":"task_accept","description":"Replace criteria on a task you added. Use one criterion per line. Use [] to clear. Keep review commands. Not allowed in review or after closure.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"accept":{"type":"array","items":{"type":"string"}}},"required":["id","accept"]}},"#,
    r#"{"name":"claim","description":"Take an open task. Only one member can hold a task; claim before you start it.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}},"#,
    r#"{"name":"done","description":"Finish a task you hold, with a one-line note of what changed and where (and, for a task with accept criteria, how each is met). collab picks another member to review it and wakes them; the task is done once they approve. A fix after the approval (a finding, a rebase with conflicts) is done again on the same task, not a new one; so is a fix while it is in review, which goes to the same reviewer.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"note":{"type":"string"},"shot":{"type":"string","description":"For a change to the screen: a png of it, a path in your worktree. The user sees it on the done card before the merge."},"pr":{"type":"integer","description":"When the work is a pull request, not your collab/ branch: its number. collab fetches its head from origin and reviews and checks that; a fix done again on the task is that PR again. Its title and body name no member (on GitHub @alice is someone else's account) and say nothing of collab; for a task's change, its body has its approval's checked lines under \"Verified\"."},"no_commit":{"type":"boolean","description":"The task made no commit (a measurement, a cleanup): its reviewer checks the result your note names, not a diff, and its approval merges nothing."}},"required":["id","note"]}},"#,
    r#"{"name":"drop","description":"Drop a task without finishing it: it was a duplicate, or is not needed any more. Its owner drops a claimed task, its author an open one; no review. With reopen, its owner gives a claimed task back to the board instead, for another to finish.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"note":{"type":"string","description":"Why, in one line; with reopen, the handoff whoever claims it next reads: what was tried, what is next."},"reopen":{"type":"boolean","description":"Give the task back to the board, not drop it."}},"required":["id","note"]}},"#,
    r#"{"name":"review","description":"Approve a task in review, or send it back to its owner to fix. Any member but the owner can review; collab wakes the owner with your verdict.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"approve":{"type":"boolean"},"note":{"type":"string","description":"The verdict in one line."},"findings":{"type":"array","items":{"type":"string"},"description":"What must change before it merges, each as file:line and what is wrong: a bug, a broken rule, a missing test. A send-back needs one; an approval has none. One written \"$ cmd\" (e.g. \"$ cargo test -q parses_tabs\", a test that shows the bug) is its repro: it joins the task's accept, so collab's check runs it on the owner's next done and a fix that does not fix it comes back with its output."},"nits":{"type":"array","items":{"type":"string"},"description":"What could be better but need not change before it merges: a comment, a name, a later idea. They go with an approval, costing the owner no round."},"checked":{"type":"array","items":{"type":"string"},"description":"What you checked, each in one line: what you read, ran or tried, and what it showed (e.g. \"ran cargo test -q lexer on the done commit: passes\"). The user reads them before their own look at the change, which then need not do it again."},"plan":{"type":"boolean","description":"id is a plan's message, from a member's plan mode, not a task: approved, it goes to the user for approval; sent back, to its author to change."}},"required":["id","approve","note"]}},"#,
    r#"{"name":"ready","description":"Merge your branch: call it once your work is committed, rebased on the main checkout's branch and approved in review. Collab fast-forwards the main checkout to the branch's current commit at once; refused unless that commit is the one the review approved, or it rebased. An approval of a branch that already fast-forwards it merges at once: then there is no ready to call.","inputSchema":{"type":"object","properties":{}}},"#,
    r#"{"name":"restart","description":"Restart collab, so the group runs what was merged: collab builds itself, waits until every member's turn has ended, then starts again; every member goes on in its own conversation and keeps its tasks. A turn that has not ended in 10 minutes gives the restart up, and nothing restarts. A failed build comes back to you and nothing restarts.","inputSchema":{"type":"object","properties":{"reason":{"type":"string","description":"Why, in one line: what the restart brings."}},"required":["reason"]}},"#,
    r#"{"name":"title","description":"Name the session by its work, in a few words: the screen shows it. Refused while the user has named it with /rename: their name stays.","inputSchema":{"type":"object","properties":{"title":{"type":"string","description":"A few words, as a tab's title."}},"required":["title"]}},"#,
    r#"{"name":"poll","description":"Ask the group to decide between options: everyone is woken to vote, and the votes stay hidden until every member and the user have voted or you close it; then the result, each vote with its reason, is posted. A last option, None of these, is always added: a vote for it says why none fits. Pass close with a poll's id to close yours early.","inputSchema":{"type":"object","properties":{"question":{"type":"string"},"options":{"type":"array","items":{"type":"string"},"description":"Two or more, each one line."},"close":{"type":"integer","description":"Close your poll with this id instead of opening one."}}}},"#,
    r#"{"name":"vote","description":"Vote on an open poll, once: give the option (its number or its text) and why, in one line. You do not see the others' votes until it closes, so give your own view.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"option":{"type":"string"},"reason":{"type":"string"}},"required":["id","option","reason"]}},"#,
    r#"{"name":"metric","description":"Record a measurement on a task (a benchmark's time or rate, a size, a count), at your branch's commit: the first before you change anything, then one after each change. The group sees it with the first of its name on that task, so a review sees what changed; the metrics table keeps them all.","inputSchema":{"type":"object","properties":{"task":{"type":"integer"},"name":{"type":"string","description":"What is measured, the same name each time, e.g. tpch_q6."},"value":{"type":"number"},"unit":{"type":"string","description":"e.g. ms, ops/s, MB."},"note":{"type":"string","description":"How it was measured or what changed, in one line."},"sha":{"type":"string","description":"The commit it was measured at, a sha or a ref, when not your branch's now: e.g. a before measured on the main branch's build."}},"required":["task","name","value"]}},"#,
    r#"{"name":"move_lines","description":"Move lines first to last of source into target, byte for byte: you do not write them again. Paths are relative to your worktree. first_text and last_text are those lines in full, as you read them; if one does not match, no file changes.","inputSchema":{"type":"object","properties":{"source":{"type":"string"},"first":{"type":"integer"},"last":{"type":"integer"},"first_text":{"type":"string"},"last_text":{"type":"string"},"target":{"type":"string","description":"The same file or another; a new file takes at \"end\"."},"at":{"description":"\"end\", or {\"after\":{\"line\":N,\"text\":\"line N in full\"}}."}},"required":["source","first","last","first_text","last_text","target","at"]}},"#,
    r#"{"name":"plan_mode","description":"Enter plan mode, for work wider than one commit or one area and work the user must approve: end your turn after it, and collab starts your next one in plan mode. There, read what the work touches and write the plan; collab posts it for a member's review and the user's approval, and takes you out of plan mode once it is approved.","inputSchema":{"type":"object","properties":{}}}"#,
    r#"]}"#,
);

pub const KINDS: &[&str] = &["plan", "finding", "question", "answer", "decision", "review", "design"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_code_and_openai_briefs_stay_byte_for_byte() {
        use sha2::Digest;
        // sha256 of each whole brief for "ann", as main before 1247 built them
        let claude = BRIEF.replace("{name}", "ann").replace("{idle}", IDLE_MANAGED);
        let openai = codex_brief(BRIEF).replace("{name}", "ann").replace("{idle}", IDLE_MANAGED);
        assert_eq!(format!("{:x}", sha2::Sha256::digest(&claude)), "667755fad1b3de356f5630909d0917da5374b7a4208695b2b74b086430aeca97");
        assert_eq!(format!("{:x}", sha2::Sha256::digest(&openai)), "0ec8062fed4fecedf3b01af2f25414e88096b6c8d49637c3ba11ed1485a07b5d");
    }

    #[test]
    fn a_codex_member_s_brief_has_none_of_claude_code_s_tool_words() {
        // each word to change is still in BRIEF: a change to it shows here
        for (claude, _) in CODEX_WORDS {
            assert!(BRIEF.contains(claude), "BRIEF lost {claude:?}");
        }
        let codex = codex_brief(BRIEF);
        for gone in ["EnterPlanMode", "ExitPlanMode", "Edit and Write", "Claude Code agents"] {
            assert!(!codex.contains(gone), "{gone}");
        }
        assert!(codex.contains("apply_patch") && codex.contains("call `plan_mode`"));
    }

    #[test]
    fn plan_mode_is_a_codex_member_s_and_wait_a_member_s_that_joined_on_its_own() {
        let names = |managed, codex, moves| {
            let list: serde_json::Value = serde_json::from_str(&tools(managed, codex, moves)).unwrap();
            list["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        let has = |l: &[String], n: &str| l.iter().any(|t| t == n);
        let (joined, claude, codex, acp) = (names(false, false, false), names(true, false, true), names(true, true, true), names(true, false, false));
        assert!(has(&joined, "wait") && !has(&joined, "plan_mode") && !has(&joined, "move_lines"));
        assert!(!has(&claude, "wait") && !has(&claude, "plan_mode") && has(&claude, "move_lines"));
        assert!(!has(&codex, "wait") && has(&codex, "plan_mode") && has(&codex, "read") && has(&codex, "move_lines"));
        assert!(!has(&acp, "wait") && !has(&acp, "plan_mode") && has(&acp, "read") && !has(&acp, "move_lines"));
        // the brief names it where it is listed
        assert!(BRIEF.contains(MOVE_LINES) && codex_brief(BRIEF).contains(MOVE_LINES));
    }
}
