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

//! Data and labels used by more than one screen.

use super::*;
use crate::platform::paths::MainFlow;

/// What a list with no row says, the same in the terminal, in Tern and on
/// the Web. The Web's own scripts have the texts of Rewind, Tasks and Tape.
pub(crate) mod empty {
    pub(crate) const MEMBERS: &str = "No members yet";
    pub(crate) const SESSIONS: &str = "No sessions yet";
    pub(crate) const REWIND: &str = "No messages yet";
    pub(crate) const TASKS: &str = "No open tasks";
    pub(crate) const MESSAGES: &str = "Nothing for you yet";
    pub(crate) const COPY: &str = "Nothing to copy yet";
    pub(crate) const BRANCHES: &str = "No branch history yet";
    pub(crate) const TAPE: &str = "Nothing ran yet";
    pub(crate) const DIFF: &str = "No change against the main checkout";
}

/// How many changed lines an edit shows in the stream.
pub(crate) const DIFF_LINES: usize = 10;

/// Unchanged lines of the file shown on each side of a change.
const CONTEXT: usize = 2;

/// What a line of an edit's diff is.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum Mark {
    /// Where the change is in the file: "@@ line N".
    At,
    /// An unchanged line around the change.
    Same,
    Del,
    Add,
}

impl Mark {
    /// A patch row's mark ('-', '+', else context).
    pub(crate) fn of(c: char) -> Mark {
        match c {
            '-' => Mark::Del,
            '+' => Mark::Add,
            _ => Mark::Same,
        }
    }
}

/// The lines an Edit, MultiEdit or Write call removes and adds. The lines
/// its old and new text share at the start and the end are left out: they
/// are context, not change. When the file holds the change's text, the
/// change starts with its line number and has a few of the file's lines
/// around it.
pub(super) fn edit_diff(tool: &str, input: &Value) -> Vec<(Mark, String)> {
    // only an edit is placed in its file: any other call reads nothing here
    let file = match tool {
        "Edit" | "MultiEdit" => input["file_path"].as_str().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default(),
        _ => String::new(),
    };
    let lines: Vec<&str> = file.lines().collect();
    let mut out = Vec::new();
    let mut add = |old: &str, new: &str| {
        let (o, n): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
        let head = o.iter().zip(&n).take_while(|(a, b)| a == b).count();
        let tail = o[head..].iter().rev().zip(n[head..].iter().rev()).take_while(|(a, b)| a == b).count();
        let (del, ins) = (&o[head..o.len() - tail], &n[head..n.len() - tail]);
        // the file holds the old text, or the new one if the edit ran before
        // its call reached us: the changed lines start `head` lines into it
        let at = [(old, del.len()), (new, ins.len())]
            .into_iter()
            .filter(|(s, _)| !s.is_empty())
            .find_map(|(s, len)| file.find(s).map(|b| (file[..b].matches('\n').count() + head, len)));
        // a key whose BEGIN line is above what the card shows, in the
        // shared lines or the file: its body lines are hidden here, as the
        // mask of the card's lines never sees that BEGIN
        let opened = |above: &[&str]| {
            let mut m = secrets::LineMask::default();
            above.iter().for_each(|l| _ = m.pass(l));
            m
        };
        let shown = |m: &mut secrets::LineMask, l: &str| if m.pass(l) { secrets::HIDDEN.to_owned() } else { l.to_owned() };
        let ctx = |from: usize, to: usize| {
            let (from, to) = (from.min(lines.len()), to.min(lines.len()));
            let mut m = opened(&lines[..from]);
            lines[from..to].iter().map(move |l| (Mark::Same, shown(&mut m, l)))
        };
        if let Some((start, _)) = at {
            out.push((Mark::At, format!("@@ line {}", start + 1)));
            out.extend(ctx(start.saturating_sub(CONTEXT), start));
        }
        let (mut old_mask, mut new_mask) = match at {
            Some((start, _)) => {
                let above = opened(&lines[..start.min(lines.len())]);
                (above, above)
            }
            None => (opened(&o[..head]), opened(&n[..head])),
        };
        out.extend(del.iter().map(|l| (Mark::Del, shown(&mut old_mask, l))));
        out.extend(ins.iter().map(|l| (Mark::Add, shown(&mut new_mask, l))));
        if let Some((start, len)) = at {
            out.extend(ctx(start + len, start + len + CONTEXT));
        }
    };
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_owned();
    match tool {
        "Edit" => add(&text(input, "old_string"), &text(input, "new_string")),
        "MultiEdit" => {
            for e in input["edits"].as_array().into_iter().flatten() {
                add(&text(e, "old_string"), &text(e, "new_string"));
            }
        }
        // the file is the content: its lines are numbered from 1
        // (Antigravity's write_file names its fields Path and Content)
        "Write" | "write_file" => {
            add("", &text(input, if tool == "Write" { "content" } else { "Content" }));
            out.insert(0, (Mark::At, "@@ line 1".into()));
        }
        _ => {}
    }
    out
}

/// An edit's change as a card's markdown, for the person to decide on: the
/// lines it removes and adds, a Write's whole content, in a diff block;
/// any other call's input as it is. Keys are masked.
pub(super) fn rule_change(tool: &str, input: &Value) -> String {
    let mut diff = edit_diff(tool, input);
    secrets::mask_lines(diff.iter_mut().map(|(_, l)| l));
    let body = match diff.is_empty() {
        true => shown_input(input, |v| serde_json::to_string_pretty(v).unwrap_or_default()),
        false => diff
            .into_iter()
            .map(|(mark, l)| match mark {
                Mark::At => l,
                Mark::Same => format!(" {l}"),
                Mark::Del => format!("-{l}"),
                Mark::Add => format!("+{l}"),
            })
            .collect::<Vec<_>>()
            .join("\n"),
    };
    // a fence longer than any run of backticks in it
    let run = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(run.max(2) + 1);
    format!("{fence}diff\n{body}\n{fence}")
}

/// The running collab's file, when it is this project's own build
/// (`root/target/...`, with a Cargo.toml): /restart builds it first.
pub(super) fn own_build(root: &Path) -> Option<std::path::PathBuf> {
    let exe = crate::platform::paths::exe().ok()?;
    (exe.starts_with(root.join("target")) && root.join("Cargo.toml").is_file()).then_some(exe)
}

/// What member `name` has spent in all.
pub(super) fn spent_by(agents: &[Agent], name: &str) -> Option<f64> {
    agents.iter().find(|a| a.name == name).map(Agent::cost)
}

/// The member a notice of collab's is about: its actor, or the @name it
/// starts with in a notice from before collab kept that.
pub(super) fn actor(p: &Posted) -> Option<&str> {
    p.about.actor.as_deref().or_else(|| p.body.strip_prefix('@')?.split_once(' ').map(|(who, _)| who))
}

pub(super) const TASK_USAGE_METRICS: [&str; 4] = ["requests", "tokens_input", "tokens_cached", "tokens_output"];

/// Keeps what a task's requests used, one metric each, the same for every
/// harness; `requests` is omitted when the count is unknown (0) while tokens
/// are present, and nothing is written when all counts are 0.
pub(super) fn used(hub: &Hub, task: i64, [n, input, cached, output]: [u64; 4]) -> stoolap::Result<()> {
    if n == 0 && input == 0 && cached == 0 && output == 0 {
        return Ok(());
    }
    let [requests, tokens_input, tokens_cached, tokens_output] = TASK_USAGE_METRICS;
    if n > 0 {
        hub.add_metric(task, SYSTEM, requests, n as f64, None, None, None)?;
    }
    let input = (input, Some("cache reads and writes in it"));
    for (name, (v, note)) in [(tokens_input, input), (tokens_cached, (cached, None)), (tokens_output, (output, None))] {
        hub.add_metric(task, SYSTEM, name, v as f64, None, None, note)?;
    }
    Ok(())
}

/// `git diff --shortstat`'s "3 files changed, 184 insertions(+), 41
/// deletions(-)" as "+184 −41"; None for no change.
pub(super) fn shortstat(s: &str) -> Option<String> {
    let count = |what: &str| s.split(", ").find(|p| p.contains(what)).and_then(|p| p.trim().split(' ').next()?.parse::<u64>().ok()).unwrap_or(0);
    let (add, del) = (count("insertion"), count("deletion"));
    (add + del > 0).then(|| format!("+{add} −{del}"))
}

/// A line of the task board ("task 4 (@bob, in review by @carol) title"):
/// its id, who has it ("open", "@bob", "@bob, in review by @carol") and its title.
pub(crate) fn board_item(line: &str) -> Option<(&str, &str, &str)> {
    let (id, rest) = line.strip_prefix("task ")?.split_once(" (")?;
    let (state, title) = rest.split_once(") ")?;
    Some((id, state, title))
}

pub(crate) fn task_title_wait(title: &str) -> (&str, Option<&str>) {
    title
        .rsplit_once(" · ")
        .filter(|(_, reason)| {
            reason.starts_with("Waiting for ")
                || (reason.starts_with("Reply #") && reason.contains(" received; waits for "))
                || (reason.starts_with("waits for PR #") && reason.ends_with(" to merge"))
                || (reason.starts_with("PR #") && (reason.ends_with(" closed without a merge") || reason.ends_with(" merged a different commit")))
        })
        .map_or((title, None), |(title, reason)| (title, Some(reason)))
}

pub(crate) fn task_wait_question(title: &str) -> Option<i64> {
    task_title_wait(title).1?.rsplit_once("’s answer to #")?.1.parse().ok()
}

/// A board title's "[part of 44] " taken off: the task it is part of, and the title.
pub(crate) fn part_of(title: &str) -> (Option<&str>, &str) {
    title.strip_prefix("[part of ").and_then(|t| t.split_once("] ")).map_or((None, title), |(p, t)| (Some(p), t))
}

/// A line of the board for an open poll ("poll 3 (open, 1 of 3 voted)
/// question"): its id, "1/3" and its question.
pub(crate) fn poll_item(line: &str) -> Option<(&str, String, &str)> {
    let (id, rest) = line.strip_prefix("poll ")?.split_once(" (open, ")?;
    let (voted, question) = rest.split_once(" voted) ")?;
    let (n, of) = voted.split_once(" of ")?;
    Some((id, format!("{n}/{of}"), question))
}

/// A task's state in a few characters: "open", "@bob", "@bob→@carol" for a review.
pub(super) fn short_state(state: &str) -> String {
    match state.split_once(", in review") {
        Some((owner, by)) => format!("{owner}→{}", by.strip_prefix(" by ").unwrap_or("review")),
        None => state.to_owned(),
    }
}

/// How many of the logo's dots show `ms` after the welcome came: one more
/// every 34ms from the centre out, all of them by about a second.
pub(super) fn logo_shown(ms: u128) -> usize {
    (ms / 34) as usize + 1
}

/// Each member's branch against the main checkout's HEAD: commits ahead
/// and behind. In the stack flow, "ahead" leaves out what main had before a
/// move. A member without a branch is left out.
pub(super) fn branches(root: &Path, names: &[String], flow: MainFlow, stopped: &dyn Fn() -> bool) -> HashMap<String, (u32, u32)> {
    let mut out = HashMap::new();
    if names.is_empty() {
        return out;
    }
    // a stop ends the git that runs and starts no other
    let git = |args: &[&str]| tsp::branch_preview::git(root, args, false, stopped).ok();
    // before the first move, one count per branch gives both numbers
    let Some(moved) = server::stack::old_tips(&git, flow).map(|tips| !tips.is_empty()) else { return out };
    for name in names {
        let branch = worktree::branch(name).to_string();
        let counts = || {
            let text = git(&["rev-list", "--left-right", "--count", &format!("HEAD...{branch}")])?;
            let (behind, ahead) = text.trim().split_once('\t')?;
            let (behind, mut ahead) = (behind.parse().ok()?, ahead.parse().ok()?);
            if moved && ahead > 0 {
                ahead = server::stack::own_commits(&git, &branch, flow)?.lines().count() as u32;
            }
            Some((ahead, behind))
        };
        if let Some(counts) = counts() {
            out.insert(name.clone(), counts);
        }
    }
    out
}

/// "2 ahead, 1 behind"; "even" when neither.
pub(crate) fn ahead_behind(ahead: u32, behind: u32) -> String {
    match (ahead, behind) {
        (0, 0) => "even with the main checkout".into(),
        (a, 0) => format!("{a} ahead"),
        (0, b) => format!("{b} behind"),
        (a, b) => format!("{a} ahead, {b} behind"),
    }
}

/// Whether there is a newer collab to restart into: the running file was
/// replaced by a new build or release (Linux says it is deleted; macOS
/// does not, the file is newer than when collab first looked), or this
/// project's code changed after it was built.
pub(super) fn stale(root: &Path) -> Option<&'static str> {
    stale_with(root, |args| server::git(root, args)).flatten()
}

/// Outer None means the build on disk cannot be compared with this checkout.
pub(super) fn stale_with(root: &Path, git: impl FnOnce(&[&str]) -> Option<String>) -> Option<Option<&'static str>> {
    static FIRST: std::sync::OnceLock<Option<std::time::SystemTime>> = std::sync::OnceLock::new();
    let running = std::env::current_exe().ok()?;
    let modified = std::fs::metadata(crate::platform::paths::exe().ok()?).and_then(|m| m.modified()).ok();
    let replaced = matches!((*FIRST.get_or_init(|| modified), modified), (Some(first), Some(now)) if first < now);
    if running.to_string_lossy().ends_with(" (deleted)") || replaced {
        // a release the update installed says which
        static RELEASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return Some(Some(match crate::update::INSTALLED.get() {
            Some(&v) => RELEASE.get_or_init(|| format!("collab {} installed: /restart", crate::update::shown(v))),
            None => "New build: /restart",
        }));
    }
    let built = std::fs::metadata(own_build(root)?).ok()?.modified().ok()?;
    let changed: u64 = git(&["log", "-1", "--format=%ct", "--", "src", "Cargo.toml", "Cargo.lock"])?.parse().ok()?;
    let built = built.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some((changed > built).then_some("Code is newer: /restart builds it"))
}

/// The first `n` lines of `text`.
pub(crate) fn head_lines(text: &str, n: usize) -> &str {
    match text.match_indices('\n').nth(n.saturating_sub(1)) {
        Some((i, _)) => &text[..i],
        None => text,
    }
}

/// What a member is doing, in a few words.
pub(crate) fn activity(a: &Agent) -> String {
    match a.status {
        Status::NotStarted | Status::Idle | Status::Exited if a.signed_out => "signed out".to_owned(),
        Status::NotStarted => "not started".to_owned(),
        // a compaction before its turn's first request too
        Status::Idle | Status::Working if a.doing_since.is_some() => a.doing.clone().unwrap_or_default(),
        Status::Idle => "idle".to_owned(),
        Status::Working => a.doing.clone().unwrap_or_else(|| "thinking".into()),
        Status::Asking => "asks you".to_owned(),
        Status::Exited if a.crashed => "crashed".to_owned(),
        Status::Exited => "stopped".to_owned(),
    }
}

const STALL: Duration = Duration::from_secs(20);

fn screen_wait(a: &Agent) -> Option<(Instant, member_types::RequestState)> {
    if a.status != Status::Working || a.stopped || a.removed || a.signed_out || !a.calls.is_empty() || a.doing.is_some() {
        return None;
    }
    a.request_state.or_else(|| Some((a.since?, member_types::RequestState::Progress)))
}

/// A local label. Do not publish it as the member's activity.
pub(crate) fn screen_activity(a: &Agent) -> String {
    use member_types::RequestState;
    if let Some((since, state)) = screen_wait(a) {
        let now = Instant::now();
        if let RequestState::Retry { status, next, limit, until } = state
            && until > now
        {
            let seconds = (until - now).as_millis().div_ceil(1000).max(1);
            return match status {
                Some(code) => format!("{code} · retry {next}/{limit} in {seconds}s"),
                None => format!("Retry {next}/{limit} in {seconds}s"),
            };
        }
        let since = match state {
            RequestState::Retry { until, .. } => until,
            _ => since,
        };
        if now.saturating_duration_since(since) >= STALL {
            return match state {
                RequestState::Response => "Waiting for response".into(),
                RequestState::FirstEvent => "Waiting for first event".into(),
                _ => format!("No progress for {}s", (now - since).as_secs()),
            };
        }
    }
    if let Some((_, _, text)) = &a.api_wait
        && !a.stopped
    {
        return text.clone();
    }
    activity(a)
}

/// First change that would not already be drawn by input. Do not start a
/// periodic clock for a static label or before the stall threshold.
pub(crate) fn wait_redraw(agents: &[Agent], now: Instant, last_draw: Instant) -> Option<Duration> {
    use member_types::RequestState;
    let second = Duration::from_secs(1);
    agents
        .iter()
        .filter_map(screen_wait)
        .filter_map(|(since, state)| match state {
            RequestState::Retry { until, .. } if until > last_draw => Some(last_draw + second),
            RequestState::Retry { until, .. } => Some((until + STALL).max(last_draw + second)),
            _ if since + STALL > last_draw => Some(since + STALL),
            RequestState::Progress => Some(last_draw + second),
            _ => None,
        })
        .min()
        .map(|at| at.max(last_draw + second).saturating_duration_since(now))
}

/// Tokens as Claude Code's /context writes them, "823", "14.6k", "1m": the
/// Context list, a card and a /context table say a size alike.
pub(crate) fn k(n: u64) -> String {
    // in tenths of its unit, rounded: one string, no float
    let (tenths, unit) = match n {
        0..1000 => return n.to_string(),
        1000..1_000_000 => ((n + 50) / 100, 'k'),
        _ => ((n + 50_000) / 100_000, 'm'),
    };
    match tenths % 10 {
        0 => format!("{}{unit}", tenths / 10),
        d => format!("{}.{d}{unit}", tenths / 10),
    }
}

/// How long a call took, for its line: none under a second.
pub(crate) fn took(d: std::time::Duration) -> Option<String> {
    let s = d.as_secs_f64();
    match s {
        s if s < 1.0 => None,
        s if s < 60.0 => Some(format!("{s:.1}s")),
        s => Some(format!("{}m{:02}s", s as u64 / 60, s as u64 % 60)),
    }
}

/// A shell call's output, in its entry's detail, for the screen to read
/// as a test run or a diff.
pub(super) fn shell_output<'a>(text: &str, detail: &'a str) -> Option<&'a str> {
    let (_, out) = detail.split_once("\n\n── result ──\n")?;
    text.starts_with("Bash ").then_some(out)
}

/// The address of the pull request `gh pr create` printed, as
/// https://github.com/owner/repo/pull/12.
pub(super) fn pr_url(text: &str) -> Option<&str> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://") && w.rsplit_once("/pull/").is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// What a failed call's line says after its summary: a Bash call's exit
/// code and the line of its output that most looks like the error, any
/// other call's first line.
pub(super) fn failure(text: &str) -> String {
    let first = |t: &str| t.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_owned();
    let Some((code, rest)) = text.strip_prefix("Exit code ").and_then(|t| t.split_once('\n').or(Some((t, "")))) else {
        return first(text);
    };
    let mut lines = rest.lines().map(str::trim).filter(|l| !l.is_empty());
    let errorish = |l: &&str| {
        let l = l.to_lowercase();
        ["error", "failed", "panicked", "not found", "no such"].iter().any(|w| l.contains(w))
    };
    let line = lines.clone().find(errorish).or_else(|| lines.next_back()).unwrap_or_default();
    if line.is_empty() { format!("exit {code}") } else { format!("exit {code}: {line}") }
}

/// A permission ask's answers over the composer, in order: each its
/// label, and whether it allows and allows always.
pub(crate) const ANSWERS: [(&str, bool, bool); 3] = [("Allow once", true, false), ("Always allow, every member", true, true), ("Deny", false, false)];
const COMMAND_TITLE: &str = "Run a command";
pub(super) static AGY_COMMAND_ANSWERS: std::sync::LazyLock<[(&str, bool, bool); 3]> = std::sync::LazyLock::new(|| {
    static ALWAYS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!("Always allow “{COMMAND_TITLE}” (rule-approved Antigravity, this group)"));
    [("Allow once", true, false), (ALWAYS.as_str(), true, true), ("Deny", false, false)]
});
pub(crate) const AGY_COMMAND_WARNING: &str = "Scripts can write to paths that collab cannot check.";
/// What the recipient line says before a name that no member has. Each
/// screen draws a line with it as a warning.
pub(crate) const NO_MEMBER: &str = ": no member is named @";
pub(super) const MCP_ANSWERS: [(&str, bool, bool); 3] = [("Allow once", true, false), ("Always Allow", true, true), ("Deny", false, false)];

/// The title and the previous target summary, separated when the ask arrives.
/// Keep the wire key out of the title of known actions, but show unknown keys.
pub(super) fn approval_text(tool: &str, input: &Value, dir: &std::path::Path) -> String {
    use std::borrow::Cow;

    // The person allows the whole command, so its ask has every line of it.
    let command = match tool {
        "Bash" => input["command"].as_str(),
        "run_command" => input["CommandLine"].as_str(),
        _ => None,
    };
    if let Some(command) = command {
        return ask_text(COMMAND_TITLE, command.trim_end_matches('\n'), "\n");
    }
    let summary = super::agents::summary(tool, input, dir);
    // Built-in Collab tools already describe the specific action and arguments.
    if tool.starts_with("mcp__collab__") && summary != "Use collab tool" {
        return super::secrets::mask(&summary);
    }
    let title = match tool {
        "Bash" | "run_command" => COMMAND_TITLE,
        "Read" | "read_file" | "view_file" | "view_image" => "Read a file",
        "Write" | "write_file" => "Write a file",
        "Edit" | "edit_file" => "Edit a file",
        "MultiEdit" => "Edit a file in several places",
        "NotebookEdit" => "Edit a notebook",
        "Grep" | "grep_search" => "Search file contents",
        "Glob" | "find_by_name" | "glob_search" => "Find files",
        "list_directory" => "List a directory",
        "WebFetch" | "read_url_content" => "Fetch a web page",
        "WebSearch" | "search_web" => "Search the web",
        "Task" | "Agent" => "Start a subagent",
        "TodoWrite" | "update_steps" => "Update the task list",
        "call_mcp_tool" => "Call an MCP tool",
        "list_resources" => "List MCP resources",
        "read_resource" => "Read an MCP resource",
        _ => "",
    };
    let title = if title.is_empty() { Cow::Owned(format!("{tool:?}")) } else { Cow::Borrowed(title) };
    let target = match summary.strip_prefix(if tool == "view_image" { "Read" } else { tool }) {
        Some(rest) => rest.strip_prefix(' ').unwrap_or(rest),
        None if summary == "Use collab tool" => "",
        None => &summary,
    };
    approval_line(&title, target)
}

pub(super) fn approval_line(title: &str, target: &str) -> String {
    ask_text(title, target, "\\n")
}

/// An ask's title over its target, each line break of the target as `line_end`.
fn ask_text(title: &str, target: &str, line_end: &str) -> String {
    let mut text = super::secrets::mask(title);
    text.push('\n');
    push_shown(&mut text, target, line_end);
    text
}

/// Adds what a member asks to do as the person can read it. Credentials are
/// hidden before anything is escaped. Then a character that draws nothing,
/// or turns the text around it, shows as its escape, and a tab as four
/// spaces: the terminal gives a tab no width.
fn push_shown(out: &mut String, text: &str, line_end: &str) {
    let text = super::secrets::mask(text);
    out.reserve(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str(line_end),
            '\t' => out.push_str("    "),
            c if crate::text::hidden(c) => out.extend(c.escape_default()),
            c => out.push(c),
        }
    }
}

/// A call's input as `json` writes it, for the person to read
/// (`push_shown`). Each string is masked first: JSON's `\u0000` before a
/// credential would hide where it starts.
pub(super) fn shown_input(input: &Value, json: impl Fn(&Value) -> String) -> String {
    fn mask(v: &mut Value) {
        match v {
            Value::String(s) => *s = secrets::mask(s),
            Value::Array(items) => items.iter_mut().for_each(mask),
            Value::Object(fields) => fields.values_mut().for_each(mask),
            _ => {}
        }
    }
    let mut input = input.clone();
    mask(&mut input);
    let mut out = String::new();
    push_shown(&mut out, &json(&input), "\n");
    out
}

/// An ask's text (`approval_text`) in one row: its title, its target's
/// first line and how many more lines there are.
pub(super) fn ask_row(text: &str) -> String {
    let head = head_lines(text, 2);
    let row = cut(head, 74).replacen('\n', ": ", 1);
    match text[head.len()..].matches('\n').count() {
        0 => row,
        1 => format!("{row} … 1 more line"),
        n => format!("{row} … {n} more lines"),
    }
}

/// A rule's ask's answers (`rules::asked`): a yes allows that one call
/// only, so it offers no always.
pub(super) const RULE_ANSWERS: [(&str, bool, bool); 2] = [("Allow once", true, false), ("Deny", false, false)];

/// The image file a paste names, if it is one: a terminal pastes a dropped or
/// saved screenshot as its path, often quoted.
pub(super) fn image_path(paste: &str) -> Option<String> {
    let p = paste.trim();
    let p = p.strip_prefix('\'').and_then(|p| p.strip_suffix('\'')).or_else(|| p.strip_prefix('"').and_then(|p| p.strip_suffix('"'))).unwrap_or(p);
    let ext = Path::new(p).extension()?.to_str()?.to_ascii_lowercase();
    let image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp");
    (image && !p.contains('\n') && Path::new(p).is_file()).then(|| p.to_owned())
}

/// Whether `body` names task `id`: "task 12" or task://12, not "task 123".
pub(super) fn names_task(body: &str, id: i64) -> bool {
    let lower = body.to_lowercase();
    ["task ", "task://"].iter().any(|p| {
        let at = format!("{p}{id}");
        lower
            .match_indices(&at)
            .any(|(i, m)| !lower[i + m.len()..].starts_with(|c: char| c.is_ascii_digit()) && !lower[..i].ends_with(|c: char| c.is_alphanumeric()))
    })
}

/// The markdown /export writes: a head, then each message (of task
/// `task`'s thread only, when given) with its number, author, kind and
/// time; and how many messages it holds.
pub(super) fn export_md(all: &[crate::store::Recent], task: Option<(i64, &str)>, root: &str, now: &str) -> (String, usize) {
    let mut md = match task {
        Some((id, title)) => format!("# Task {id}: {title}\n\ncollab for {root}, exported {now}\n"),
        None => format!("# collab for {root}\n\nexported {now}\n"),
    };
    let mut n = 0;
    let names = |m: &crate::store::Recent, id| !crate::store::outside_numbers(&m.kind) && names_task(&m.body, id);
    for m in all.iter().filter(|m| task.is_none_or(|(id, _)| m.about.task == Some(id) || names(m, id))) {
        let at = m.at.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
        md.push_str(&format!("\n## #{} · {} · {} · {at}\n\n{}\n", m.id, m.author, m.kind, m.body.trim_end()));
        n += 1;
    }
    // an export is for sharing: no key in it
    (secrets::mask(&md), n)
}

/// `text` with each image path in it (tern's attachment, its spaces
/// escaped as `\ `) as an image a member opens with Read.
pub(super) fn attachments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('/') {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        // a path starts a word and runs to a space that is not escaped
        let mut end = from.len();
        let mut it = from.char_indices().peekable();
        while let Some((i, c)) = it.next() {
            if c == '\\' && it.peek().is_some_and(|&(_, n)| n == ' ') {
                it.next();
            } else if c.is_whitespace() {
                end = i;
                break;
            }
        }
        let word = &from[..end];
        match image_path(&word.replace("\\ ", " ")) {
            Some(path) if before.is_empty() || before.ends_with(char::is_whitespace) => out.push_str(&format!("[image: {path} (open it with Read)]")),
            _ => out.push_str(word),
        }
        rest = &from[end..];
    }
    out.push_str(rest);
    out
}
impl App {
    /// Nothing said yet: the stream holds only collab's intro, so both
    /// screens show the welcome in its place; any other line, as /help's
    /// answer, ends it. A release's notes or an installed update do not:
    /// they show under it.
    pub(crate) fn first_screen(&self) -> bool {
        self.entries.iter().filter(|e| !e.inbox_only).all(|e| e.who == SYSTEM && e.kind == Kind::Info && (e.text.starts_with("collab for ") || is_update(e)))
    }

    /// While the welcome's logo blooms, how many of its dots show.
    pub(crate) fn blooming(&self) -> Option<usize> {
        // past the first screen, its first entry that is no intro ends this at once
        if !self.first_screen() {
            return None;
        }
        let intro = self.entries.iter().find(|e| e.who == SYSTEM && e.text.starts_with("collab for "))?;
        let shown = logo_shown(intro.since.elapsed().as_millis());
        (shown <= include_str!("logo.svg").matches("<circle").count()).then_some(shown)
    }

    /// Whether `a` takes the user's message to no one: an
    /// advisor in the group whose process has not ended.
    pub(super) fn plans(&self, a: &Agent) -> bool {
        !a.removed && a.status != Status::Exited && self.hub.role(&a.name) == Some(Role::Advisor)
    }

    /// Whether what the person sends to no one goes to the advisors alone:
    /// the group has one that runs. Else it goes to everyone.
    pub(super) fn advised(&self) -> bool {
        self.agents.iter().any(|a| self.plans(a))
    }

    /// What a message to no one wakes, as on_post wakes it.
    pub(crate) fn wakes(&self) -> &'static str {
        if self.advised() {
            "a message wakes the advisor, who answers or plans it; @name only that member"
        } else {
            "a message wakes everyone, @name only that member"
        }
    }
}

impl App {
    /// The open poll the person has not voted on that shows over the
    /// composer, as tern's ballot: its id, how many voted, its question, its
    /// options, and every open one's id, for the card's tabs. It is the one
    /// ←→ went to, else the first not put off by Esc.
    #[allow(clippy::type_complexity)]
    pub(crate) fn ballot(&self) -> Option<(i64, String, String, Vec<String>, Vec<i64>)> {
        if self.tern {
            return None;
        }
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut open = Vec::new();
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            let Ok(id) = id.parse::<i64>() else { continue };
            let mut options = Vec::new();
            if self.hub.ballot(id, &self.opts.human, &mut options).unwrap_or(false) {
                open.push((id, voted, question.to_owned(), options));
            }
        }
        let tabs = open.iter().map(|b| b.0).collect();
        // every one put off (Esc): none, till its seg is clicked
        let at = open
            .iter()
            .position(|b| b.0 == self.poll_at.0 && !self.put_off.contains(&b.0))
            .or_else(|| open.iter().position(|b| !self.put_off.contains(&b.0)))?;
        let (id, voted, q, o) = open.swap_remove(at);
        Some((id, voted, q, o, tabs))
    }

    /// Whether a card stands in the composer's place, as Claude Code's
    /// question does: a permission ask or a poll is open and
    /// nothing is written, no panel or search over it.
    pub(crate) fn card(&self) -> bool {
        self.panel.is_none() && self.searching.is_none() && self.input.is_empty() && (!self.asks.is_empty() || self.ballot().is_some())
    }

    /// An option of poll `id` picked on its card (from 1): it votes at
    /// once, as Claude Code's question answers; None of these first takes
    /// its why in its row, as the group needs one.
    pub(super) fn poll_pick(&mut self, id: i64, n: usize) {
        let mut options = Vec::new();
        if !self.hub.ballot(id, &self.opts.human, &mut options).unwrap_or(false) || n == 0 || n > options.len() {
            return;
        }
        self.poll_at = (id, n - 1);
        if options[n - 1] == crate::runtime::hub::NONE {
            return self.navigation.poll_why = Some((id, String::new()));
        }
        self.vote_now(id, n, "");
    }

    /// The person's vote on poll `id`, from every way in: true when taken.
    /// The hub tells only a poll's last vote, so a vote taken here reads
    /// the polls that wait on the person again.
    pub(super) fn vote(&mut self, id: i64, pick: &str, why: &str, out: &mut String) -> stoolap::Result<bool> {
        let voted = self.hub.vote(id, &self.opts.human, pick, why, out)?;
        if voted {
            self.status_feed.stale();
        }
        Ok(voted)
    }

    /// The person's vote on poll `id`: its option (from 1) and why.
    pub(super) fn vote_now(&mut self, id: i64, n: usize, why: &str) {
        let mut out = String::new();
        match self.vote(id, &n.to_string(), why, &mut out) {
            Ok(voted) => {
                // voted, the cards put off come back
                if voted {
                    self.navigation.poll_why = None;
                    self.put_off.clear();
                }
                self.info(out);
            }
            Err(e) => self.error(format!("database error: {e}")),
        }
    }
}
