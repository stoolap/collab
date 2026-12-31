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

//! One entry of the stream: its kind, its state, the permission request it
//! carries, and the form a restart keeps.

use super::*;

/// A member's plan post, which the Plan panel reviews row by row.
pub(super) fn is_plan(e: &Entry) -> bool {
    matches!(e.kind, Kind::Post { .. }) && e.post > 0 && e.text.starts_with("[plan] ")
}

/// collab's notice of a release's notes or an installed update.
pub(crate) fn is_update(e: &Entry) -> bool {
    e.who == SYSTEM && e.kind == Kind::Info && matches!(e.topic.as_str(), "news" | "update" | "cleared")
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Kind {
    /// The user's own message.
    Mine,
    /// A member's post to the group.
    Post {
        to_me: bool,
    },
    /// collab's notice: tasks, joins, leaves.
    Notice,
    /// What a member says in its own conversation.
    Text,
    /// What a member thought before it acted.
    Thinking,
    Tool(ToolState),
    Ask(AskState),
    Info,
    Error,
}

// Keep the same closing note inline when the pane is resized.
pub(crate) const CLOSING_NOTE_WIDTH: usize = 64;

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum ToolState {
    Running,
    Ok,
    Failed,
    #[serde(skip)]
    Interrupted,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum AskState {
    Pending,
    Allowed,
    Denied,
    Withdrawn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttemptLine {
    Kept,
    Pending,
    Discarded,
}

pub(crate) struct Entry {
    /// Session-local stream identity. Trimming keeps entries in this order.
    pub(crate) serial: u64,
    pub(crate) at: String,
    pub(crate) who: String,
    /// The member whose conversation this is from, if any.
    pub(crate) agent: Option<usize>,
    pub(crate) kind: Kind,
    pub(crate) text: String,
    /// Whether Tern should give the completed message its full line width.
    pub(super) wide_table: std::cell::OnceCell<bool>,
    /// The full content, for the detail view.
    pub(crate) detail: String,
    /// Tool presentation from the live event. Older entries derive it from their heading.
    pub(super) tool_style: Option<agents::ToolStyle>,
    /// Tern-only compaction detail. Do not keep it in the saved stream.
    pub(super) compaction: Option<Box<CompactionSummary>>,
    pub(crate) ask: Option<AskReq>,
    /// Shown on one line: a member's closing words in a turn it posted in,
    /// which mostly repeat the post.
    pub(crate) fold: bool,
    /// A tool call a later one of the same member's run stands for: shown
    /// only when one member's stream is.
    pub(super) hidden: bool,
    /// A stored post restored for My messages, not for the stream.
    pub(crate) inbox_only: bool,
    pub(super) attempt: AttemptLine,
    /// How many tool calls before this one its run hides.
    pub(crate) run: usize,
    /// An edit's diff: where, the lines it removes and adds, and the
    /// unchanged lines around them.
    pub(crate) diff: Vec<(Mark, String)>,
    pub(super) patch: Option<RecordedPatch>,
    /// When the entry came, to tell how long a tool call took.
    pub(crate) since: Instant,
    /// What a notice of collab's is about: "review", "merge", "join"…
    pub(crate) topic: String,
    /// Whom, which task and which commit a notice of collab's is about;
    /// empty for the rest, and for a notice from before collab kept it.
    pub(super) about: About,
    /// How long a tool call took, once it ended.
    pub(crate) took: Option<std::time::Duration>,
    /// Start observed on the provider stream, separate from entry order.
    pub(crate) remote_start: Option<Instant>,
    /// A message's id in the group, 0 for the rest: a reply names it.
    pub(crate) post: i64,
    /// A shell call's test run, read from its output once it ended.
    pub(crate) tests: Option<testrun::TestRun>,
    /// The files a shell call's diff (git diff, git show) changes.
    pub(crate) diffs: Vec<gitdiff::FileDiff>,
    /// A gh call's CI jobs, read from its output once it ended.
    pub(crate) ci: Option<Vec<ci::Job>>,
    /// A cargo call's errors and warnings, read from its output once it ended.
    pub(crate) diags: Option<Vec<diags::Diag>>,
    /// A grep's or rg's matches, read from its output once it ended.
    pub(crate) matches: Option<matches::Matches>,
    /// An Agent call's subagent: its type, and what it does now while it
    /// runs in the background.
    pub(crate) sub: Option<(String, String)>,
    /// An Agent call sent to the background, by its task id (the agentId
    /// its launch names, what stop_task takes): a card in the tray until
    /// its report comes.
    pub(super) bg: Option<String>,
    /// An Agent call's id: its subagent's steps are `under` it.
    pub(crate) call: String,
    /// A subagent's step: the id of the Agent call that runs it. Its sheet
    /// shows it, never the stream.
    pub(crate) under: String,
    /// The members a message of the person's went to, read once from its
    /// mentions: one member's stream shows it.
    pub(super) to: Vec<usize>,
    /// The HTTP status a failed turn's provider gave, for its badge.
    pub(super) code: Option<u16>,
    /// A tool call the model still writes: the lines its text has so far.
    /// The call's input comes with its `ToolUse`.
    pub(crate) preparing: Option<usize>,
    /// Display only. The pending mask and its masked text leave together.
    pub(crate) live_code: Option<Box<LiveCode>>,
}

#[derive(Default)]
pub(crate) struct LiveCode {
    pub(crate) text: String,
    pub(super) mask: secrets::Stream,
    pub(crate) newlines: usize,
    /// An edit's: its text is whole lines, each after its sign (`-`, `+`).
    pub(crate) diff: Option<Box<DiffMask>>,
}

/// An edit's lines as they come, masked a whole line at a time without
/// its sign. One mask sees every line in order, those around the change
/// too, as `secrets::mask_lines` reads the finished diff: once a PEM key's
/// BEGIN line is seen, on either side, its lines stay hidden on both.
#[derive(Default)]
pub(crate) struct DiffMask {
    pub(super) line: String,
    pub(super) mask: secrets::LineMask,
}

pub(crate) const CODE_TAIL: usize = 8;

pub(crate) const TURN_ENDED: &str = "· turn ended";

pub(super) struct CompactionSummary {
    pub(super) text: Box<str>,
    pub(super) open: bool,
    pub(super) truncated: bool,
    pub(super) plain: bool,
}

impl Entry {
    /// A member post's kind and body: "[finding] …" gives ("finding", "…").
    /// Only a post carries a kind; any other entry, the person's
    /// "[image: …] …" too, is body whole.
    pub(super) fn post_kind(&self) -> (&str, &str) {
        match self.kind {
            Kind::Post { .. } => self.text.strip_prefix('[').and_then(|t| t.split_once("] ")).unwrap_or(("", &self.text)),
            _ => ("", &self.text),
        }
    }

    /// A message's first non-blank line, after its kind: what the `#` list
    /// and a `re://` card show of it.
    pub(super) fn first_line(&self) -> &str {
        self.post_kind().1.lines().find(|l| !l.trim().is_empty()).unwrap_or_default()
    }

    /// Tern expands summarized tool runs, but not superseded member plans.
    pub(super) fn is_tool_step(&self) -> bool {
        matches!(self.kind, Kind::Tool(_)) && (!self.hidden || !self.text.starts_with("TodoWrite"))
    }

    pub(super) fn can_retry(&self) -> bool {
        self.kind == Kind::Info && matches!(self.topic.as_str(), "failed" | "btw failed" | "report failed")
    }

    pub(super) fn is_retry_notice(&self) -> bool {
        self.can_retry() || (self.kind == Kind::Info && matches!(self.topic.as_str(), "retried" | "btw retried"))
    }

    /// A failure row's head: whose turn, or side answer, failed.
    pub(crate) fn failure_head(&self) -> String {
        // a side question's Retry asks it again aside
        let said = if self.topic.starts_with("btw") { "side answer" } else { "turn" };
        format!("@{}'s {said} failed", self.who)
    }

    /// What a failure row's Copy error copies: its head, its status and
    /// why, as the row shows them.
    pub(super) fn failure_text(&self) -> String {
        match self.code {
            Some(code) => format!("{} [{code}]: {}", self.failure_head(), self.detail),
            None => format!("{}: {}", self.failure_head(), self.detail),
        }
    }
}

pub(crate) struct AskReq {
    pub(super) request_id: String,
    pub(super) input: Value,
    pub(super) suggestions: Value,
    pub(crate) group_commands: bool,
    /// A rule's ask (`AgentEvent::RuleAsk`): its refusal, sent on a no; a
    /// yes allows this one call, never always.
    pub(crate) rule: Option<String>,
    /// An MCP call's ask (`AgentEvent::McpAsk`): its own approval scope.
    pub(super) mcp: bool,
    /// A browser origin approval, with its own scope and literal target.
    pub(super) browser: bool,
    /// A message to another project: the card has its whole text, literal,
    /// and allows this one send.
    pub(crate) outside: bool,
    /// The Claude warning this card showed, if any: tool and prior call.
    pub(super) mcp_warning: Option<(String, String)>,
    /// An Antigravity card belongs to the pending server request.
    pub(super) server_answer: Option<mpsc::Sender<crate::mcp_tools::Approval>>,
    pub(super) outside_answer: Option<Box<crate::runtime::server::outside::Answer>>,
    /// Its key in the asks table's writer.
    pub(super) row: u64,
    /// The person allowed it always: the row's outcome is "always".
    pub(super) always: bool,
}

/// An entry as collab keeps it over a restart: its member by
/// name, no live ask, no clock.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Kept {
    pub(super) at: String,
    pub(super) who: String,
    pub(super) agent: Option<String>,
    pub(super) kind: Kind,
    pub(super) text: String,
    pub(super) detail: String,
    pub(super) fold: bool,
    pub(super) hidden: bool,
    pub(super) run: usize,
    pub(super) diff: Vec<(Mark, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) patch: Option<RecordedPatch>,
    pub(super) topic: String,
    pub(super) took: Option<Duration>,
    pub(super) post: i64,
    #[serde(default)]
    pub(super) about: About,
    /// Unread in My messages: a restart keeps it so.
    #[serde(default)]
    pub(super) unread: bool,
    /// A failed turn's HTTP status. The rest keep their bytes without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) code: Option<u16>,
}
