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

//! What a member reads: its news, a catch-up, older pages and its waits.

use super::*;
use crate::runtime::hub::{Change, ReadMark};
use std::collections::HashSet;

mod review_evidence;
#[cfg(test)]
mod tests;

/// Appends the messages after `since` that member `name` is told, and
/// returns the last id read. An advisor comes with the members on `auto` now
/// (`on_auto`). When they are too many to read whole, it is a catch-up.
pub(super) fn news(session: &Session, name: &str, on_auto: Option<&[String]>, members: &[String], since: i64, out: &mut String) -> stoolap::Result<i64> {
    news_inner(session, name, on_auto, members, since, false, out)
}

fn news_inner(
    session: &Session,
    name: &str,
    on_auto: Option<&[String]>,
    members: &[String],
    since: i64,
    automatic: bool,
    out: &mut String,
) -> stoolap::Result<i64> {
    let start = out.len();
    let wake = automatic.then_some(name);
    let advisor = on_auto.is_some();
    // the members that went on `auto`: one line for all, for an advisor. One
    // that left it since is not named
    let mut autos: Vec<&str> = Vec::new();
    let mut auto = |author: &str, kind: &str, body: &str| {
        let is = author == SYSTEM && kind == hub::AUTO_EFFORT;
        if is
            && let Some(who) = body.strip_prefix('@').and_then(|b| b.split(' ').next())
            && let Some(who) = on_auto.unwrap_or_default().iter().find(|a| *a == who)
            && !autos.contains(&who.as_str())
        {
            autos.push(who);
        }
        is
    };
    let (mut last, n) = session.news_since(since, READ_LIMIT, wake, advisor, |id, author, kind, body, whom, replacement| {
        if auto(author, kind, body) {
            return;
        }
        if let Some(body) = told(name, author, kind, body, whom, replacement) {
            if aside(name, members, author, kind, &body) {
                aside_line(out, id, author, kind, &body);
            } else {
                let _ = writeln!(out, "#{id} {author} [{}] {body}", kind_label(kind));
            }
        }
    })?;
    if n == READ_LIMIT || out.len() - start > READ_BYTES {
        out.truncate(start);
        let mut msgs = Vec::new();
        (last, _) = session.news_since(since, i64::MAX, wake, advisor, |id, author, kind, body, whom, replacement| {
            if !auto(author, kind, body)
                && let Some(body) = told(name, author, kind, body, whom, replacement)
            {
                msgs.push(Msg { id, author: author.to_owned(), kind: kind.to_owned(), body: body.into_owned() });
            }
        })?;
        catch_up(session, name, members, &msgs, out)?;
    }
    if !autos.is_empty() {
        let _ = writeln!(out, "{}", hub::auto_news(&autos));
    }
    Ok(last)
}

/// A read's whole answer: who is online, the news, the board. The news is
/// read before who is online: a member leaves the roster before its "left"
/// is posted, so a leave read here never stands beside that member online.
/// The board only when it changed since the reader in `slot` last read it.
/// A Codex reader (`codex`) is given a change's git command, not its diff.
/// The changes it took: a read not written gives them back.
pub(super) fn digest(hub: &Hub, name: &str, slot: usize, codex: bool, news: &str, out: &mut String) -> stoolap::Result<Vec<Change>> {
    out.push_str("Online: ");
    let start = out.len();
    hub.online(out);
    if out.len() == start {
        out.push_str("nobody");
    }
    out.push_str("\n\nNew messages:\n");
    if news.is_empty() {
        out.push_str("(none)\n");
    }
    let news_start = out.len();
    out.push_str(news);
    hub.member_open_questions(name, out)?;
    // the change collab asked this member to review, so it need not dig
    // it out of git; a Codex member gets the command that shows it, as
    // its compaction keeps a wake's text whole but drops a tool's output
    let changes = hub.take_changes(slot);
    for (id, _, diff, cmd, _) in &changes {
        let second = review_evidence::write(hub, name, *id, cmd, news_start, out).unwrap_or_else(|e| {
            let _ = writeln!(out, "\nCannot read the receipt of task {id}: {e}");
            false
        });
        if second {
            continue;
        }
        if cmd.is_empty() {
            continue;
        }
        if let Some(request) = hub.read(|s| s.quick_review_request(*id, name))? {
            let _ = write!(out, "\nQuick review of task {id}. {}", crate::runtime::wake::QUICK_REVIEW);
            crate::runtime::wake::quick_request(out, &request.title, request.accept.as_deref(), request.source.as_deref());
            let _ = write!(out, "\n\n{diff}\n");
        } else if codex {
            let _ = writeln!(out, "\nThe change of task {id} to review: run `{cmd}` in your worktree");
        } else {
            let _ = write!(out, "\nThe change of task {id} to review:\n{diff}\n");
        }
    }
    hub.write_auto_effort(name, out);
    out.push_str("\nTasks:\n");
    hub.board_for(slot, out)?;
    Ok(changes)
}

/// What `read` gives member `name` now, marked read: a wake carries it,
/// so the member need not call read. None when it is not connected. The
/// mark stores the read once the member's program wrote the wake.
pub fn read_for(hub: &Arc<Hub>, name: &str, codex: bool) -> Option<(String, ReadMark)> {
    let slot = hub.online_slot(name)?;
    let since = hub.seen_at(slot);
    let mut news = String::new();
    let members = hub.members();
    let on_auto = hub.autos_for(name);
    let last = hub.read(|s| news_inner(s, name, on_auto.as_deref(), &members, since, true, &mut news)).ok()?;
    let mut out = String::new();
    let changes = digest(hub, name, slot, codex, &news, &mut out).ok()?;
    Some((out, hub.mark_seen(slot, since, last).carrying(changes)))
}

const TASK_RESULTS_BYTES: usize = 8 * 1024;

/// Too much to read whole: the latest messages whole, and of the ones
/// before them only what member `name` must not miss and task results.
fn catch_up(session: &Session, name: &str, members: &[String], msgs: &[Msg], out: &mut String) -> stoolap::Result<()> {
    let mut tail = msgs.len();
    let mut size = 0;
    while tail > 0 && msgs.len() - tail < CATCH_UP_LATEST {
        size += msgs[tail - 1].body.len();
        if size > READ_BYTES / 2 && tail < msgs.len() {
            break;
        }
        tail -= 1;
    }
    let (older, latest) = msgs.split_at(tail);
    let (Some(first), Some(newest)) = (older.first(), latest.first()) else {
        // one message alone is too long: read whole up to its cap
        for m in msgs {
            capped(out, m);
        }
        return Ok(());
    };
    let last = older[older.len() - 1].id;
    let tasks = task_results(session, name, first.id, last)?;
    let more = if tasks.iter().all(String::is_empty) {
        String::new()
    } else {
        format!("More results: use `query` on messages with `id BETWEEN {} AND {last} AND task IS NOT NULL`.\n", first.id)
    };
    let _ = write!(
        out,
        "You missed {} messages, #{} to #{}. Of those, below are only the ones that mention you \
             and the user's, whole, and older plans and decisions, shortened if needed; `read` with before=N shows the messages before #N whole.",
        older.len(),
        first.id,
        last,
    );
    if !more.is_empty() {
        out.push_str(" Task results below are from this period. See Tasks for the status now.");
    }
    out.push('\n');
    // newest first, while they fit in the budget with the cut's own line
    const CUT_ROOM: usize = 160;
    let (mut lines, mut used, mut cut) = (Vec::new(), 0, None);
    for (i, m) in older.iter().enumerate().rev() {
        let shell = m.kind == store::SHELL;
        let mut mine = false;
        // a name in a command's output addresses no one
        if !shell {
            hub::for_each_mention(&m.body, |n| mine |= n == name || n == "all");
        }
        let mut l = String::new();
        if shell {
            let _ = writeln!(l, "#{} {} [{}] The person ran a command (`read` before={} shows it and its output)", m.id, m.author, m.kind, m.id + 1);
        } else if m.kind == "plan" && used + m.body.len() + CUT_ROOM + more.len() <= CATCH_UP_BYTES {
            line(&mut l, m, usize::MAX);
        } else if mine || m.kind == "say" {
            capped(&mut l, m);
        } else if matches!(&*m.kind, "plan" | "decision") {
            line(&mut l, m, CATCH_UP_LINE);
        } else {
            continue;
        }
        if used + l.len() + CUT_ROOM + more.len() > CATCH_UP_BYTES {
            cut = Some(older[i].id);
            break;
        }
        used += l.len();
        lines.push(l);
    }
    if let Some(last) = cut {
        let _ = writeln!(out, "Lines of #{} to #{} do not fit here: `read` with before={} or `query` shows them.", first.id, last, last + 1);
    }
    for l in lines.iter().rev() {
        out.push_str(l);
    }
    if !more.is_empty() {
        write_task_results(out, &tasks, &more, TASK_RESULTS_BYTES.min(CATCH_UP_BYTES - CUT_ROOM - used));
    }
    let _ = writeln!(out, "\nThe latest, from #{}:", newest.id);
    for m in latest {
        if aside(name, members, &m.author, &m.kind, &m.body) {
            aside_line(out, m.id, &m.author, &m.kind, &m.body);
        } else {
            capped(out, m);
        }
    }
    Ok(())
}

/// Keep the newest result for each task. Collect the reader's results first
/// for display regardless of when the other members finished.
fn task_results(session: &Session, reader: &str, first: i64, last: i64) -> stoolap::Result<[String; 2]> {
    let mut tasks = [String::new(), String::new()];
    let mut seen = HashSet::new();
    session.task_notices(first, last, |n| {
        let result = match n.step {
            "merge.ok" if !n.sha.is_empty() => "merged",
            "review.back" | "check.back" => "sent back",
            "drop.drop" | store::DROP_QUICK => "dropped",
            step if store::finished_without_commit(step, n.sha, n.body) => "done, no commit",
            _ => return,
        };
        let lines = &mut tasks[usize::from(n.owner != reader)];
        // Keep one extra line to let the formatter detect overflow.
        if seen.insert(n.task) && lines.len() <= TASK_RESULTS_BYTES {
            let _ = write!(lines, "- task {} {result}", n.task);
            if result == "merged" {
                let _ = write!(lines, " {}", &n.sha[..n.sha.floor_char_boundary(7)]);
            }
            let title = n.title.lines().next().unwrap_or_default();
            let _ = writeln!(lines, ": {}", &title[..title.floor_char_boundary(120)]);
        }
    })?;
    Ok(tasks)
}

fn write_task_results(out: &mut String, tasks: &[String; 2], more: &str, budget: usize) {
    const HEADING: &str = "Task results:\n";
    let complete = HEADING.len() + tasks.iter().map(String::len).sum::<usize>() <= budget;
    let mut room = if complete { budget } else { budget - more.len() };
    let mut heading = HEADING;
    for line in tasks.iter().flat_map(|lines| lines.split_inclusive('\n')) {
        if heading.len() + line.len() > room {
            break;
        }
        room -= heading.len() + line.len();
        out.push_str(heading);
        heading = "";
        out.push_str(line);
    }
    if !complete {
        out.push_str(more);
    }
}

/// A catch-up's message: whole, or past CATCH_UP_WHOLE bytes its first
/// line and how to read it whole, so one long message keeps the catch-up
/// in its budget.
fn capped(out: &mut String, m: &Msg) {
    let max = if m.kind == "plan" { READ_BYTES } else { CATCH_UP_WHOLE };
    if m.body.len() <= max {
        return line(out, m, usize::MAX);
    }
    line(out, m, CATCH_UP_LINE);
    out.pop();
    let _ = writeln!(out, " (long: `read` before={} shows it whole)", m.id + 1);
}

impl Conn {
    /// Writes the messages before `before` to `out`, as many as fit in one
    /// read; it changes nothing.
    pub(super) fn older(&self, before: i64, out: &mut String) -> stoolap::Result<()> {
        let mut msgs = Vec::new();
        self.session.messages_before(before, PAGE, &mut msgs)?;
        let mut from = msgs.len();
        let mut size = 0;
        while from > 0 {
            size += msgs[from - 1].body.len();
            if size > READ_BYTES && from < msgs.len() {
                break;
            }
            from -= 1;
        }
        let Some(first) = msgs.get(from) else {
            let _ = write!(out, "No messages before #{before}.");
            return Ok(());
        };
        let _ = writeln!(out, "Messages #{} to #{}:", first.id, msgs[msgs.len() - 1].id);
        for m in &msgs[from..] {
            line(out, m, usize::MAX);
        }
        if first.id > 1 {
            let _ = write!(out, "(older: read before={})", first.id);
        }
        Ok(())
    }

    pub(super) fn run_wait(&self, job: WaitJob, b: &mut Bufs) {
        let seen = self.seen();
        let woke = self.hub.wait(self.slot, job.nr, seen, job.timeout);
        {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if pending.as_ref().is_some_and(|(nr, _)| *nr == job.nr) {
                *pending = None;
            }
        }
        if let Woke::Cancelled = woke {
            return; // a cancelled request gets no answer
        }
        b.text.clear();
        match woke {
            Woke::TimedOut => {
                let _ = writeln!(b.text, "No one mentioned you in {}s.\n", job.timeout.as_secs());
            }
            // No digest: it would move seen past what the restart's held
            // wakes carry, and they would come empty after it.
            Woke::Restarting => {
                b.out.clear();
                mcp::tool_text(&mut b.out, &job.id, RESTARTING.trim_end(), false);
                self.write(&b.out);
                return;
            }
            _ => {}
        }
        let ok = {
            let Some(_work) = self.hub.admit() else { return };
            match self.digest(&mut b.text, &mut b.read) {
                Ok(()) => true,
                Err(e) => {
                    b.read = None;
                    b.text.clear();
                    let _ = write!(b.text, "database error: {e}");
                    false
                }
            }
        };
        b.out.clear();
        mcp::tool_text(&mut b.out, &job.id, &b.text, !ok);
        b.send(self);
    }
}

/// A message as `reader` reads it new, or `None` when it is left out: its
/// own posts, and collab's notices of what it did itself (its task, claim,
/// done, ready, its own review…). Another's review notice comes without the task's title, which its
/// task and claim notices gave, and without its last line.
pub(super) fn told<'a>(reader: &str, author: &str, kind: &str, body: &'a str, idle_recipient: Option<&str>, replacement: Option<i64>) -> Option<Cow<'a, str>> {
    if author == reader || idle_recipient.is_some_and(|whom| whom != reader) {
        return None;
    }
    if let Some(id) = replacement {
        return Some(Cow::Owned(format!("Replaced by plan #{id}.")));
    }
    if author != SYSTEM {
        return Some(Cow::Borrowed(body));
    }
    let by_reader = body.strip_prefix('@').and_then(|b| b.strip_prefix(reader)).is_some_and(|b| b.starts_with(' '));
    if by_reader && matches!(kind, "task" | "claim" | "done" | "ready" | "drop" | "join" | "leave" | "restart" | "title" | "review" | "metric") {
        // a dropped connection reopened what it held: it did not do that itself
        if kind == "leave" && body.contains("; reopened task") {
            return Some(Cow::Borrowed(body));
        }
        // its restart's failed build or give-up comes back to it: only its ask is its own
        if kind == "restart" && !body[1 + reader.len()..].starts_with(" asks collab to restart") {
            return Some(Cow::Borrowed(body));
        }
        return None;
    }
    // another's work the reader neither reviews nor owns: what happened, not
    // the note or the findings, which its reviewer or owner reads whole; a
    // ready and a passed check not at all, as the merge or the review says it
    let others = !mentions(body, reader);
    match kind {
        "ready" if others => return None,
        "check" if others && body.starts_with('✓') => return None,
        // read's online line says who is there: a flapping connection's
        // joins and leaves are noise, but a leave that reopened tasks
        "join" if others => return None,
        "leave" if others && !body.contains("; reopened task") => return None,
        "done" if others => {
            // the note goes, though it runs over lines, or never closes
            let first = |s: &'a str| s.lines().next().unwrap_or_default();
            return Some(match first(body).find(" (") {
                Some(open) => match closing(&body[open + 1..]) {
                    Some(close) => Cow::Owned(format!("{}{}", &body[..open], first(&body[open + 2 + close..]))),
                    None => Cow::Borrowed(&body[..open]),
                },
                None => Cow::Borrowed(first(body)),
            });
        }
        "review" => {}
        _ => return Some(Cow::Borrowed(body)),
    }
    let body = if others { body.lines().next().unwrap_or_default() } else { body };
    // one that merges says so: its owner calls no ready
    let body = body.strip_suffix(APPROVED_END).or_else(|| body.strip_suffix(SENT_BACK_END)).unwrap_or(body);
    // "@bob approved task 7 by @alice (its title): note": the title goes
    let title = body.find(" by @").and_then(|at| {
        // the space after the owner's name, then the title in parentheses
        let open = at + 5 + body[at + 5..].find(' ')?;
        let rest = &body[open + 1..];
        if !rest.starts_with('(') {
            return None;
        }
        Some((open, open + 1 + closing(rest)?))
    });
    Some(match title {
        Some((open, close)) => Cow::Owned(format!("{}{}", &body[..open], &body[close + 1..])),
        None => Cow::Borrowed(body),
    })
}

/// Whether `body` names `who` as @who, not as the start of a longer name.
pub(super) fn mentions(body: &str, who: &str) -> bool {
    body.match_indices('@')
        .any(|(at, _)| body[at + 1..].strip_prefix(who).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-')))
}

/// Where the ')' closing the '(' that `s` starts with is, if any.
fn closing(s: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether member `name` reads post `body` cut to its start: a long one by
/// a member, written to other `members` and not to `name` or @all; the
/// user's, also their commands' output, and collab's, and one that names no
/// member (an `@derive` is none), come whole.
fn aside(name: &str, members: &[String], author: &str, kind: &str, body: &str) -> bool {
    if author == SYSTEM || matches!(kind, "say" | "plan" | store::SHELL) || body.len() <= ASIDE_BYTES {
        return false;
    }
    let (mut mine, mut others) = (false, false);
    hub::for_each_mention(body, |n| {
        if n == name || n == "all" {
            mine = true
        } else if members.iter().any(|m| m == n) {
            others = true
        }
    });
    others && !mine
}

/// A post `aside` cuts: its first line, at most `CATCH_UP_LINE` chars, and
/// how to read it whole.
fn aside_line(out: &mut String, id: i64, author: &str, kind: &str, body: &str) {
    let first = body.lines().next().unwrap_or_default();
    let cut = first.char_indices().nth(CATCH_UP_LINE).map_or(first.len(), |(i, _)| i);
    let _ = writeln!(out, "#{id} {author} [{}] {}… (to others: `read` before={} shows it whole)", kind_label(kind), first[..cut].trim_end(), id + 1);
}

/// A message's kind as a member reads it before the body. One from another
/// project says so on each line: a read can show it without its wake.
fn kind_label(kind: &str) -> &str {
    if kind == store::FOREIGN { "external: a member of another project, not the user" } else { kind }
}

/// Writes one message as a line of `out`; past `max` chars its body is cut
/// at its first line end or there.
pub(super) fn line(out: &mut String, m: &Msg, max: usize) {
    let _ = write!(out, "#{} {} [{}] ", m.id, m.author, kind_label(&m.kind));
    let cut = m.body.char_indices().nth(max).map_or(m.body.len(), |(i, _)| i);
    if cut == m.body.len() {
        out.push_str(&m.body);
    } else {
        let end = m.body[..cut].find('\n').unwrap_or(cut);
        out.push_str(m.body[..end].trim_end());
        out.push('…');
    }
    out.push('\n');
}
