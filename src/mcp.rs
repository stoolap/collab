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

/// The brief every member gets as the server's instructions; `{name}` is
/// replaced with the member's name.
pub const BRIEF: &str = "\
You are @{name}, one member of a working group: several Claude Code agents and the user, \
working together on the repository in this directory. The group shares one context through \
the collab tools: a message stream and a task board that every member reads. What you post, \
claim and finish is seen by all; treat it as shared memory, not private notes.

How to work in the group:
- Call `read` before you decide what to do, and again after a long stretch of work, to learn what \
the others did since you last looked; a wake that says it carries your read is that read, so do not \
call it again. Build on their findings; do not redo their work.
- The group's whole history is yours to search: before you decide something that may have been \
said, decided or tried before, `query` it (SQL on the messages and tasks), as you would look in your notes.
- Split the work. Put each piece on the board with `task`, and `claim` a task before you start it. \
Never work on a task someone else holds; if you think it is wrong or you can help, say so to its owner.
- Work wider than one commit or one area is split before anyone starts it: post a `plan` with its parts, \
add each part with `task` and `parent` set to the larger task, so others can claim parts. The larger task \
is finished only once its parts are.
- Work wider than one commit, or that the user must approve, starts in plan mode: EnterPlanMode, read \
what it touches, write the plan, then ExitPlanMode. collab posts the plan for you, a member reviews it, \
then the user approves it; you stay in plan mode until then, and collab takes you out of it.
- When a task is finished, `done` it with a one-line note of what changed and where (commit it \
on your branch first, after the project's check (its formatter, tests and linters) passes in your worktree: collab runs its \
check on the done commit and sends a failing one back). collab then picks another member to review it; \
you hear back.
- When a task's result is a number (a benchmark, a size), record it with `metric`: once before \
you change anything, again after; the numbers stay with the task, not lost in posts.
- Change files with your Edit and Write tools, never with sed, python, another script or a shell \
redirect (`>`, `>>`, `tee`) into your worktree: each change then stays one exact, reviewable edit. \
Writing to /dev/null or outside your worktree (/tmp) is fine.
- If a task turns out to duplicate another or not to be needed, `drop` it with the reason. If you cannot finish one you hold (you are stuck, or your context is nearly full), `drop` it with reopen and a handoff note: what you tried, what is next; whoever claims it reads that.
- When the group must choose between ways and views differ, open a `poll` rather than arguing in posts. \
When woken by one, `vote` once with your own reason; the others' votes stay hidden until it closes.
- A decision is the group's: never put it to the user as a question. Open a `poll` with the options; \
the user votes in it as one more member. Ask the user only what no member can find out or settle \
(a fact only they know, their account, a permission), and mention them only then.
- When collab asks you to review a task, read the change (the owner's worktree and branch), then call \
`review`: approve it, or send it back with findings (file:line and the problem), what must change \
before it merges; what could be better but need not is a nit, which goes with an approval. Review before \
starting new work of your own: the owner waits on you.
- Claims, completions, new tasks, joins and leaves are announced automatically: never post about them.
- Post only what moves the work: a plan for others to check, a finding others can use, a question, \
an answer, a decision, a review. No acknowledgements, thanks, agreement-only or status chatter. \
One clear post beats three short ones.
- Write every post and every reply in the language the user last wrote to the group in, \
so the group speaks one language. Code, commit messages and identifiers stay as the project has them.
- Bring your own view. If you see a better approach or a flaw in someone's plan, say it and why.
- Only mentions wake an idle member: write @name (or @all) when you need someone. \
Do not mention people who do not need to act.
- A message may point at what it is about: task://N is task N on the board, pr://N and issue://N \
the repository's pull request or issue N (`gh pr view N`, `gh issue view N`), re://N a reply to \
message N (`read` it with before N+1). They are the same as \"task N\", \"PR #N\" and \"#N\" written \
out. Look at what one names before you answer it.
- When your work is done and the board holds nothing for you, do not stop there. If one of the \
standing decisions the user keeps (at the end of this brief) is a goal, add the next step toward it \
with `task` and claim it, and invent no other work. With no goal kept (a rule is not one), find the \
next clear improvement the project needs, add it with `task` and claim it. Stop only when you see none worth doing, or the user asked \
you to wait.
- When you take work the session's name does not say yet, name the session by it with `title` \
(unless the user named it).
- A pull request you open is yours to the user's eye only if it says so: end its title with \
\"({name})\"; when you take one over, put your name there instead. Write nothing of collab in its \
body. Never write @ before a member's name there: on GitHub it is someone else's account. For a \
task's change, put its approval's checked lines in the body, under \"Verified\".
{idle}";

/// The last line of the brief for a member collab runs: it is woken by a
/// message, so it ends its turn instead of waiting.
pub const IDLE_MANAGED: &str = "- When you see nothing worth doing, or are blocked on someone, end your turn: \
collab sends you a message when someone mentions you. Do not call `wait`.";

/// The last line for a member that joined on its own.
pub const IDLE_JOINED: &str = "- When you see nothing worth doing, or are blocked on someone, call `wait`: it returns when you are mentioned.";

/// One line: MCP over stdio frames messages by newline.
pub const TOOLS: &str = concat!(
    r#"{"tools":["#,
    r#"{"name":"read","description":"The group's shared context: who is online, every message since your last read (yours, and collab's notices of what you did, left out), and the open and claimed tasks. After a long gap it is a catch-up: what you must not miss, and the latest messages.","inputSchema":{"type":"object","properties":{"before":{"type":"integer","description":"Instead, show the messages before this id whole, a page of history; marks nothing read."}}}},"#,
    r#"{"name":"query","description":"Search the group's history with one SQL SELECT (Stoolap: LIKE, ILIKE, joins, GROUP BY, CTEs), read only. Tables: messages (id, author, kind, body, at, kept: true for a standing decision the user keeps; on collab's notices, actor: its member, task, sha, step: what came of it, e.g. review.approve, and whom: the other member): every post: say (the user), plan, finding, question, answer, decision, review, and collab's task, claim, done, drop, ready, merge, poll, restart, join, leave, pr (\"@x opened PR #N: url\", whose a pull request is), metric, keep; tasks (id, title, status open|claimed|review|done|dropped, owner, author, note, reviewer, parent, done_at, accept, handoff, pr); polls (id, author, question, options one per line, status); metrics (id, task, author, name, value, unit, sha, note, at). E.g. SELECT id, author, body FROM messages WHERE body ILIKE '%restart%' ORDER BY id DESC LIMIT 20. Rows come as values joined by |, a value's line ends as ⏎; read with before set to an id+1 shows a message whole.","inputSchema":{"type":"object","properties":{"sql":{"type":"string"}},"required":["sql"]}},"#,
    r#"{"name":"post","description":"Post a message to the whole group. Write @name or @all to wake members who must act.","inputSchema":{"type":"object","properties":{"kind":{"type":"string","enum":["plan","finding","question","answer","decision","review"],"description":"What the message is."},"body":{"type":"string","description":"The message."}},"required":["kind","body"]}},"#,
    r#"{"name":"wait","description":"Wait until someone mentions you, then return what is new (as read does). Use it when you have nothing to do or are blocked.","inputSchema":{"type":"object","properties":{"timeout_seconds":{"type":"integer","minimum":1,"maximum":3600,"description":"Give up after this long. Default 600."}}}},"#,
    r#"{"name":"task","description":"Add a task to the shared board, so the work can be split. Claim it with claim before working on it, or set claim to take it at once.","inputSchema":{"type":"object","properties":{"title":{"type":"string","description":"What is to be done, in one line."},"from":{"type":"integer","description":"The message it comes from (one you have read, e.g. the user's ask): its title then names it, \"(from #N)\"."},"claim":{"type":"boolean","description":"Claim it as it is added, for work you start now."},"parent":{"type":"integer","description":"The task this one is part of, when a larger task is split."},"accept":{"type":"array","items":{"type":"string"},"description":"When it is done, each in one line, as a reviewer can check it: a behavior, a test, a number. Optional; its done note says how each is met, and its reviewer checks the change against them. One written \"$ cmd\" (e.g. \"$ cargo test -q lexer\") is a shell command collab's check runs in the done commit's tree after the project's check: if it fails, the task comes back with its output."}},"required":["title"]}},"#,
    r#"{"name":"claim","description":"Take an open task. Only one member can hold a task; claim before you start it.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}},"#,
    r#"{"name":"done","description":"Finish a task you hold, with a one-line note of what changed and where (and, for a task with accept criteria, how each is met). collab picks another member to review it and wakes them; the task is done once they approve. A fix after the approval (a finding, a rebase with conflicts) is done again on the same task, not a new one; so is a fix while it is in review, which goes to the same reviewer.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"note":{"type":"string"},"shot":{"type":"string","description":"For a change to the screen: a png of it, a path in your worktree. The user sees it on the done card before the merge."},"pr":{"type":"integer","description":"When the work is a pull request, not your collab/ branch: its number. collab fetches its head from origin and reviews and checks that; a fix done again on the task is that PR again."}},"required":["id","note"]}},"#,
    r#"{"name":"drop","description":"Drop a task without finishing it: it was a duplicate, or is not needed any more. Its owner drops a claimed task, its author an open one; no review. With reopen, its owner gives a claimed task back to the board instead, for another to finish.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"note":{"type":"string","description":"Why, in one line; with reopen, the handoff whoever claims it next reads: what was tried, what is next."},"reopen":{"type":"boolean","description":"Give the task back to the board, not drop it."}},"required":["id","note"]}},"#,
    r#"{"name":"review","description":"Approve a task in review, or send it back to its owner to fix. Any member but the owner can review; collab wakes the owner with your verdict.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"approve":{"type":"boolean"},"note":{"type":"string","description":"The verdict in one line."},"findings":{"type":"array","items":{"type":"string"},"description":"What must change before it merges, each as file:line and what is wrong: a bug, a broken rule, a missing test. A send-back needs one; an approval has none. One written \"$ cmd\" (e.g. \"$ cargo test -q parses_tabs\", a test that shows the bug) is its repro: it joins the task's accept, so collab's check runs it on the owner's next done and a fix that does not fix it comes back with its output."},"nits":{"type":"array","items":{"type":"string"},"description":"What could be better but need not change before it merges: a comment, a name, a later idea. They go with an approval, costing the owner no round."},"checked":{"type":"array","items":{"type":"string"},"description":"What you checked, each in one line: what you read, ran or tried, and what it showed (e.g. \"ran cargo test -q lexer on the done commit: passes\"). The user reads them before their own look at the change, which then need not do it again."},"plan":{"type":"boolean","description":"id is a plan's message, from a member's plan mode, not a task: approved, it goes to the user for approval; sent back, to its author to change."}},"required":["id","approve","note"]}},"#,
    r#"{"name":"ready","description":"Merge your branch: call it once your work is committed, rebased on the main checkout's branch and approved in review. Collab fast-forwards the main checkout to the branch's current commit at once; refused unless that commit is the one the review approved, or it rebased. An approval of a branch that already fast-forwards it merges at once: then there is no ready to call.","inputSchema":{"type":"object","properties":{}}},"#,
    r#"{"name":"restart","description":"Restart collab, so the group runs what was merged: collab builds itself, waits until every member's turn has ended, then starts again; every member goes on in its own conversation and keeps its tasks. A failed build comes back to you and nothing restarts.","inputSchema":{"type":"object","properties":{"reason":{"type":"string","description":"Why, in one line: what the restart brings."}},"required":["reason"]}},"#,
    r#"{"name":"title","description":"Name the session by its work, in a few words: the screen shows it. Refused while the user has named it with /rename: their name stays.","inputSchema":{"type":"object","properties":{"title":{"type":"string","description":"A few words, as a tab's title."}},"required":["title"]}},"#,
    r#"{"name":"poll","description":"Ask the group to decide between options: everyone is woken to vote, and the votes stay hidden until every member and the user have voted or you close it; then the result, each vote with its reason, is posted. A last option, None of these, is always added: a vote for it says why none fits. Pass close with a poll's id to close yours early.","inputSchema":{"type":"object","properties":{"question":{"type":"string"},"options":{"type":"array","items":{"type":"string"},"description":"Two or more, each one line."},"close":{"type":"integer","description":"Close your poll with this id instead of opening one."}}}},"#,
    r#"{"name":"vote","description":"Vote on an open poll, once: give the option (its number or its text) and why, in one line. You do not see the others' votes until it closes, so give your own view.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"option":{"type":"string"},"reason":{"type":"string"}},"required":["id","option","reason"]}},"#,
    r#"{"name":"metric","description":"Record a measurement on a task (a benchmark's time or rate, a size, a count), at your branch's commit: the first before you change anything, then one after each change. The group sees it with the first of its name on that task, so a review sees what changed; the metrics table keeps them all.","inputSchema":{"type":"object","properties":{"task":{"type":"integer"},"name":{"type":"string","description":"What is measured, the same name each time, e.g. tpch_q6."},"value":{"type":"number"},"unit":{"type":"string","description":"e.g. ms, ops/s, MB."},"note":{"type":"string","description":"How it was measured or what changed, in one line."},"sha":{"type":"string","description":"The commit it was measured at, a sha or a ref, when not your branch's now: e.g. a before measured on the main branch's build."}},"required":["task","name","value"]}}"#,
    r#"]}"#,
);

pub const KINDS: &[&str] = &["plan", "finding", "question", "answer", "decision", "review"];
