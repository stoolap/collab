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

//! The recap, as omp's idle recap: when a member's turn ends with news for
//! the person and the group then stays settled for a while, one line at the
//! stream's end helps the person resume the work. `/recap` writes one at
//! once. The line is the person's alone: no
//! member reads it and the group's messages do not keep it.

use std::time::{Duration, Instant};

use super::*;

/// How long the group stays settled before the recap: omp's default.
const IDLE: Duration = Duration::from_secs(240);
/// The longest recap, as omp shows one.
pub(super) const LIMIT: usize = 280;
/// The longest task title in a recap.
const TITLE: usize = 40;
/// The longest question line kept.
const QUESTION: usize = 120;
/// The longest a model's recap may take; then the records line goes.
const WAIT: Duration = Duration::from_secs(60);
/// The longest records block, inside its tags.
const RECORDS: usize = 2000;

pub(super) struct State {
    /// A member's turn ended with news since the last recap or the
    /// person's last message.
    pub(super) armed: bool,
    /// Since when the group has been settled while armed.
    settled: Option<Instant>,
    /// The newest group message the last recap covered.
    seen: i64,
    /// The newest group message the start replayed: none of them is news
    /// that arms the recap.
    replayed: i64,
    /// `COLLAB_RECAP=0`: no recap comes on its own; `/recap` still works.
    off: bool,
    /// `COLLAB_RECAP_IDLE`, in seconds.
    pub(super) idle: Duration,
    /// The model's recap under way: its stop, the newest group message it
    /// covers, and whether the person asked for it.
    running: Option<(Arc<AtomicBool>, i64, bool)>,
    /// A login was refused (401, 403, the plan's codes): no recap goes on
    /// its own until collab starts again.
    refused: bool,
}

impl Default for State {
    fn default() -> Self {
        State { armed: false, settled: None, seen: 0, replayed: 0, off: false, idle: IDLE, running: None, refused: false }
    }
}

impl State {
    /// The settings as the environment gives them.
    pub(super) fn from_env() -> State {
        let off = std::env::var_os("COLLAB_RECAP").is_some_and(|v| v == "0");
        let idle = std::env::var("COLLAB_RECAP_IDLE").ok().and_then(|s| s.trim().parse::<u64>().ok()).map_or(IDLE, |s| Duration::from_secs(s.clamp(1, 3600)));
        State { off, idle, ..State::default() }
    }

    /// The person wrote or ran a command, or a member's turn started: no
    /// recap comes, and one under way stops, as omp's does.
    pub(super) fn disarm(&mut self) {
        self.armed = false;
        self.settled = None;
        if let Some((stop, ..)) = self.running.take() {
            stop.store(true, Ordering::Release);
        }
    }
}

/// What a recap says.
#[derive(Default, Debug, PartialEq)]
pub(super) struct Facts {
    /// Open parent tasks of current work.
    goals: Vec<(i64, String)>,
    /// Tasks merged since, each with its title.
    pub(super) merged: Vec<(i64, String)>,
    /// Claimed tasks: id, owner, title.
    pub(super) running: Vec<(i64, String, String)>,
    /// What waits for the person: "plan #12", "poll 3", "2 questions".
    pub(super) waiting: Vec<String>,
    /// The first line of each question to the person they wrote nothing
    /// after.
    pub(super) questions: Vec<String>,
    /// Information from the last merge, not a request to push.
    unpushed: Option<u64>,
}

impl App {
    /// The newest group message in the stream; 0 with none.
    fn newest_post(&self) -> i64 {
        self.entries.iter().rev().map(|e| e.post).find(|&p| p > 0).unwrap_or(0)
    }

    /// The newest group message the person has seen for sure: their own
    /// last message, or the last recap's.
    fn recap_since(&self) -> i64 {
        let mine = self.entries.iter().rev().find(|e| e.kind == Kind::Mine && e.post > 0).map_or(0, |e| e.post);
        self.recap.seen.max(mine)
    }

    /// What was merged after group message `since`, what runs and what
    /// waits for the person, from the stream and the board: no new query.
    pub(super) fn recap_facts(&self, since: i64) -> Facts {
        let mut f = Facts::default();
        let mut ahead = None;
        for e in self.entries.iter().rev() {
            if e.kind != Kind::Notice || e.about.step.as_deref() != Some("merge.ok") {
                continue;
            }
            // the push count as the newest merge said it
            if ahead.is_none() {
                ahead = Some(commits_ahead(&e.text));
            }
            if e.post <= since {
                break;
            }
            if let Some(t) = e.about.task
                && !f.merged.iter().any(|m| m.0 == t)
            {
                f.merged.push((t, self.titles.get(&t).map_or_else(String::new, |t| cut(&secrets::mask(t), TITLE))));
            }
        }
        f.merged.reverse();
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut parents = HashSet::new();
        for (id, state, parent, title) in refs::board_task_rows(&board) {
            if let Some(owner) = state.strip_prefix('@').and_then(|s| s.split([',', ' ']).next()) {
                f.running.push((id, owner.to_owned(), record_text(title, QUESTION)));
                parents.extend(parent.and_then(|p| p.parse::<i64>().ok()));
            }
        }
        if !parents.is_empty() {
            f.goals = refs::board_task_rows(&board)
                .filter(|(id, state, _, _)| parents.contains(id) && !state.starts_with("scheduled"))
                .map(|(id, _, _, title)| (id, record_text(title, QUESTION)))
                .collect();
        }
        let mut plans: Vec<i64> = self.review.formal_plans.iter().filter(|(_, waits)| **waits).map(|(id, _)| *id).collect();
        plans.sort_unstable();
        f.waiting.extend(plans.iter().map(|id| format!("plan #{id}")));
        let mut options = Vec::new();
        for (id, ..) in board.lines().filter_map(poll_item) {
            if let Ok(id) = id.parse::<i64>()
                && self.hub.ballot(id, &self.opts.human, &mut options).unwrap_or(false)
            {
                f.waiting.push(format!("poll {id}"));
            }
            options.clear();
        }
        // questions to the person that they wrote nothing after, oldest first
        for e in self.entries.iter().rev().take_while(|e| e.kind != Kind::Mine) {
            if e.kind == (Kind::Post { to_me: true })
                && let Some(body) = e.text.strip_prefix("[question] ")
            {
                f.questions.push(cut(&secrets::mask(body.lines().next().unwrap_or_default()), QUESTION));
            }
        }
        f.questions.reverse();
        match f.questions.len() {
            0 => {}
            1 => f.waiting.push("1 question".into()),
            n => f.waiting.push(format!("{n} questions")),
        }
        f.unpushed = ahead.flatten().filter(|&n| n > 0);
        f
    }

    /// `/recap`, and the recap that comes on its own. With news and the
    /// group settled, a member's model writes it from the records block;
    /// else the records line goes at once, as a member's turn would stop
    /// the model's.
    pub(super) fn recap(&mut self, requested: bool) {
        let newest = self.newest_post();
        let since = self.recap_since();
        let f = self.recap_facts(since);
        self.recap.disarm();
        let line = recap_line(&f);
        if newest <= since || self.group_busy() {
            return self.write_recap(line, newest, requested);
        }
        let records = self.recap_records(&f, since);
        let Some((tx, (name, run))) = self.tx.clone().and_then(|tx| Some((tx, self.recap_author(&records)?))) else {
            return self.write_recap(line, newest, requested);
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (hub, worker_stop, fallback) = (self.hub.clone(), stop.clone(), line.clone());
        // /stop @name and the close stop it with the side questions
        self.commands.side_runs.retain(|run| !run.thread.is_finished());
        match crate::platform::log::spawn(thread::Builder::new().name("recap".into()), move || {
            let answer = run.run_until(hub.stop_flag(), &worker_stop, Some(Instant::now() + WAIT));
            let _ = tx.send(Ev::Recap(worker_stop, answer, fallback));
        }) {
            Ok(thread) => {
                self.recap.running = Some((stop.clone(), newest, requested));
                self.commands.side_runs.push(SideWork { name, stop, thread });
            }
            Err(_) => self.write_recap(line, newest, requested),
        }
    }

    /// A member works, asks or has a message queued.
    fn group_busy(&self) -> bool {
        hub::busy(&self.agents) || self.agents.iter().any(|a| !a.removed && !a.queue.is_empty())
    }

    /// Writes a recap that covers group messages up to `newest`.
    fn write_recap(&mut self, text: String, newest: i64, requested: bool) {
        let ix = self.entry("collab", None, Kind::Info, text, String::new());
        self.entries[ix].topic = if requested { "command-recap" } else { "recap" }.into();
        self.recap.seen = self.recap.seen.max(newest);
    }

    /// The model's recap came: its text, else `line`. One stopped meanwhile
    /// (/stop, the person's input, a turn) writes nothing and covers
    /// nothing. A refused login stops the recap that comes on its own.
    pub(super) fn recap_answer(&mut self, stop: &Arc<AtomicBool>, answer: io::Result<harness::SideAnswer>, line: String) {
        let Some((_, newest, requested)) = self.recap.running.take_if(|(r, ..)| Arc::ptr_eq(r, stop)) else { return };
        if stop.load(Ordering::Acquire) {
            return;
        }
        let text = match answer {
            Ok(harness::SideAnswer::Text { text, limits, .. }) => {
                self.take_limits(limits);
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                // an empty answer is a failed one
                if text.is_empty() { line } else { cut(&secrets::mask(&text), LIMIT) }
            }
            Ok(harness::SideAnswer::Empty(_)) => line,
            Ok(harness::SideAnswer::PlanLimit(_)) => {
                self.recap.refused = true;
                line
            }
            Err(e) => {
                self.recap.refused |= e.kind() == io::ErrorKind::PermissionDenied;
                crate::log!("collab: the recap request failed: {e}");
                line
            }
        };
        self.write_recap(text, newest, requested);
    }

    /// The member whose model writes the recap, with its request: the
    /// advisor when it can, else the first that can in the group's order.
    fn recap_author(&self, records: &str) -> Option<(String, harness::SideRun)> {
        let mut order: Vec<usize> = (0..self.agents.len()).collect();
        order.sort_by_key(|&i| self.hub.role(&self.agents[i].name) != Some(Role::Advisor));
        order.into_iter().filter(|&i| !self.agents[i].removed && !self.agents[i].limited && self.agents[i].status != Status::Exited).find_map(|i| {
            let a = &self.agents[i];
            match a.recap_request(&self.paths, &self.opts, records) {
                Ok(run) => run.map(|run| (a.name.clone(), run)),
                Err(e) => {
                    crate::log!("collab: @{} cannot write the recap: {e}", a.name);
                    None
                }
            }
        })
    }

    /// The records the model's recap is written from, masked, in
    /// `<records>`, at most `RECORDS` characters inside.
    fn recap_records(&self, f: &Facts, since: i64) -> String {
        use std::fmt::Write as _;
        let mut r = String::new();
        let mine = self.entries.iter().rev().filter(|e| e.kind == Kind::Mine && e.post > 0 && !bare_plan_approval(&e.text));
        record_section(&mut r, "Person's recent messages", 600, true, mine.map(|e| record_text(&e.text, 220)));
        record_section(&mut r, "Open work goals", 240, false, f.goals.iter().map(|(id, t)| format!("#{id} {t}")));
        record_section(&mut r, "Current tasks", 240, false, f.running.iter().map(|(id, who, t)| format!("#{id} @{who} {t}")));
        record_section(&mut r, "Progress", 240, true, f.merged.iter().rev().map(|(id, t)| format!("Merged #{id} {}", record_text(t, TITLE))));
        let waiting = f.waiting.iter().cloned().chain(f.questions.iter().map(|q| format!("Question: {}", record_text(q, QUESTION))));
        record_section(&mut r, "Waiting for the person", 440, false, waiting);
        if let Some(n) = f.unpushed {
            let _ = writeln!(r, "Info: {n} unpushed commits");
        }
        let left = RECORDS.saturating_sub(r.chars().count());
        let posts = self.entries.iter().rev().filter(|e| matches!(e.kind, Kind::Post { .. }) && e.post > since).take(10);
        record_section(&mut r, "Recent posts", left, true, posts.map(|e| format!("@{}: {}", e.who, record_text(&e.text, 220))));
        if r.is_empty() { "<records>\n</records>".into() } else { format!("<records>\n{r}</records>") }
    }

    /// A member's turn ended: news arms the recap. The advisor's closing
    /// report is a summary already: it counts as a recap.
    pub(super) fn recap_turn_ended(&mut self, report: bool) {
        let newest = self.newest_post();
        if report {
            self.recap.seen = newest;
            self.recap.disarm();
        } else if newest > self.recap_since().max(self.recap.replayed) {
            self.recap.armed = true;
        }
    }

    /// The start replayed the group's messages: only those after them arm
    /// the recap.
    pub(super) fn recap_replayed(&mut self) {
        self.recap.replayed = self.newest_post();
    }

    /// Writes the recap once the group has stayed settled long enough;
    /// how long until then, while one is armed and the group settled.
    pub(crate) fn recap_tick(&mut self, now: Instant) -> Option<Duration> {
        if self.recap.running.is_none() && (!self.recap.armed || self.recap.off || self.recap.refused) {
            return None;
        }
        // a member's turn: the wait starts again, and a recap under way stops
        if self.group_busy() {
            self.recap.settled = None;
            if let Some((stop, ..)) = self.recap.running.take() {
                stop.store(true, Ordering::Release);
            }
            return None;
        }
        if !self.recap.armed || self.recap.off || self.recap.refused {
            return None;
        }
        let settled = *self.recap.settled.get_or_insert(now);
        let left = self.recap.idle.saturating_sub(now.saturating_duration_since(settled));
        if left.is_zero() {
            self.recap(false);
            return None;
        }
        Some(left)
    }
}

#[cfg(test)]
mod tests;

/// "main is 74 commits ahead of origin/main" in a merge notice: 74.
fn commits_ahead(text: &str) -> Option<u64> {
    let (_, rest) = text.rsplit_once(" is ")?;
    let (n, rest) = rest.split_once(' ')?;
    rest.starts_with("commit").then(|| n.parse().ok()).flatten()
}

/// Do not infer the person's language from the text of an Approve button.
/// Keep verdicts with notes because the notes are the person's words.
fn bare_plan_approval(text: &str) -> bool {
    let mut words = text.split_whitespace();
    matches!((words.next(), words.next(), words.next(), words.next()),
        (Some(who), Some(reply), Some("approved" | "approved."), None)
            if who.starts_with('@') && reply.strip_prefix("re://").is_some_and(|id| id.parse::<i64>().is_ok()))
}

/// Mask before cutting. No record can add a heading or close the data tag.
fn record_text(text: &str, limit: usize) -> String {
    let safe = secrets::mask(text).replace("<records>", "(records)").replace("</records>", "(/records)");
    let mut line = safe.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.char_indices().skip(limit - 1);
    if let Some((end, _)) = chars.next()
        && chars.next().is_some()
    {
        line.truncate(end);
        line.push('…');
    }
    line
}

/// Admit whole lines within this section's character budget. When the
/// input is newest first, put the retained lines back in time order.
fn record_section(out: &mut String, title: &str, budget: usize, reverse: bool, lines: impl Iterator<Item = String>) {
    use std::fmt::Write as _;
    let mut left = budget.saturating_sub(title.len() + 2);
    let mut kept = Vec::new();
    for line in lines.filter(|line| !line.is_empty()) {
        let cost = 3 + line.chars().count();
        if cost > left {
            break;
        }
        left -= cost;
        kept.push(line);
    }
    if kept.is_empty() {
        return;
    }
    if reverse {
        kept.reverse();
    }
    let _ = writeln!(out, "{title}:");
    for line in kept {
        let _ = writeln!(out, "- {line}");
    }
}

/// The recap's text, at most `LIMIT` characters: what does not fit is
/// counted as "+N". Include only current work, progress and real waits.
pub(super) fn recap_line(f: &Facts) -> String {
    let titled = |id: i64, title: &str| if title.is_empty() { format!("#{id}") } else { format!("#{id} {title}") };
    let mut parts: Vec<(String, Vec<String>)> = Vec::new();
    if !f.running.is_empty() {
        parts.push(("in progress: ".into(), f.running.iter().map(|(id, who, t)| format!("{} @{who}", titled(*id, &cut(t, TITLE)))).collect()));
    }
    if !f.merged.is_empty() {
        parts.push(("Merged ".into(), f.merged.iter().map(|(id, t)| titled(*id, t)).collect()));
    }
    let render = |parts: &[(String, Vec<String>)], waiting: &[String], more: usize| {
        let mut text = parts.iter().map(|(h, items)| format!("{h}{}", items.join(", "))).collect::<Vec<_>>();
        if !waiting.is_empty() {
            text.push(format!("waiting for you: {}", waiting.join(", ")));
        } else if text.is_empty() {
            text.push("nothing waits for you".into());
        }
        let mut s = text.join(" · ");
        // the first part is a sentence's start
        if let Some(c) = s.chars().next() {
            s.replace_range(..c.len_utf8(), &c.to_uppercase().to_string());
        }
        if more > 0 {
            s.push_str(&format!(" +{more}"));
        }
        s
    };
    let mut waiting = f.waiting.clone();
    let mut more = 0;
    loop {
        let s = render(&parts, &waiting, more);
        if s.chars().count() <= LIMIT {
            return s;
        }
        // the longest list gives up its last item; what waits for the
        // person goes last
        let longest = parts.iter_mut().map(|(_, items)| items).filter(|items| !items.is_empty()).max_by_key(|items| items.len());
        match longest {
            Some(items) => {
                items.pop();
            }
            None if !waiting.is_empty() => {
                waiting.pop();
            }
            None => return cut(&s, LIMIT),
        }
        more += 1;
        parts.retain(|(_, items)| !items.is_empty());
    }
}
