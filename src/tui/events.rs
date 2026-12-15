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

//! The screen's events: the main dispatch, the members' events, API waits and asks.

use super::*;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct State {
    pub(super) key_error: Option<io::Error>,
    /// Members whose context was requested automatically. Ask only once.
    pub(super) context_auto: HashSet<String>,
    /// Consecutive turn failures that triggered a retry, by member.
    pub(super) retries: HashMap<String, u32>,
}

fn suggestion_body<'a>(name: &str, text: &'a str) -> Option<&'a str> {
    let delimiter = |c: char| c.is_whitespace() || matches!(c, ',' | ':');
    let mut line = text.lines().next()?.trim();
    while let Some(address) = line.strip_prefix('@')
        && let Some((prefix, tail)) = address.split_at_checked(name.len())
        && prefix.eq_ignore_ascii_case(name)
        && tail.chars().next().is_none_or(delimiter)
    {
        line = tail.trim_start_matches(delimiter);
    }
    (!line.is_empty() && !line.starts_with("[collab]")).then_some(line)
}

/// Why a member's plan waits refuse `ready` and `restart`, after the tool's name.
pub(super) const PLAN_WAITS: &str = "cannot run in plan mode. The plan's approval ends plan mode. Call it after the approval.";

impl App {
    /// Handles `ev`, and says if the screen can show it. A member's request
    /// state changes only its wait label: false when that label stays the
    /// same, as on each piece of a reasoning summary.
    pub(super) fn handle_drawn(&mut self, ev: Ev) -> bool {
        if let Ev::JobOutput(ref r, begun, ref got) = ev
            && (!self.job_output_is_live(r, begun) || self.job_readouts.get(r) == Some(got))
        {
            return false;
        }
        let Ev::Agent(i, AgentEvent::RequestState(_)) = ev else {
            self.handle(ev);
            return true;
        };
        let before = screen_activity(&self.agents[i]);
        self.handle(ev);
        screen_activity(&self.agents[i]) != before
    }

    pub(super) fn handle(&mut self, ev: Ev) {
        if self.close_screen.confirming {
            match ev {
                Ev::Key(k) => {
                    self.close_key(k);
                    return;
                }
                Ev::Paste(_) | Ev::Click(..) | Ev::Scroll(_) => return,
                _ => {}
            }
        }
        match ev {
            Ev::KeyReadFailed(error) => {
                self.events.key_error = Some(io::Error::new(error.kind(), format!("could not read terminal input: {error}")));
                self.quit = true;
            }
            Ev::SignedOut(provider, got) => self.signed_out_ended(provider, got),
            Ev::ExternalModels(job, result) => self.external_models_ready(job, result),
            Ev::SignChanged => {
                // a sign-in outside may bring the plan's list, before what
                // waited starts the members moved off the wrapper
                self.fit_openai();
                self.sign_state();
                self.hub.report_changed();
            }
            Ev::Merge(server::MergeNews::Slow(who)) => self.info(server::slow(&who)),
            Ev::Merge(server::MergeNews::Ended { who, merged, .. }) => self.merged(&who, merged),
            Ev::Built(Ok(())) => {
                if !self.sign_in.as_ref().is_some_and(|group| group.window.using_api_key()) {
                    self.sign_in = None;
                }
                self.building = false;
                if self.asked.is_some() {
                    self.waiting = true;
                    self.hub.set_restarting(true);
                    // restart_if_idle's notice says whose turns it waits for
                } else {
                    self.restart = true;
                    self.quit = true;
                }
            }
            Ev::Built(Err(out)) => {
                self.building = false;
                if let Some(who) = self.asked.take() {
                    let tail: Vec<&str> = out.lines().rev().take(20).collect();
                    let body = format!(
                        "@{who} the build for your restart failed; collab goes on as it is:\n{}",
                        tail.into_iter().rev().collect::<Vec<_>>().join("\n")
                    );
                    let _ = self.hub.notice_to("restart", &body, Some(&who), About::of(&who, None, Some("restart.failed")));
                }
                // the person's /restart over a member's waiting one: neither restarts now
                if self.waiting {
                    self.waiting = false;
                    self.hub.set_restarting(false);
                    self.commands.waited = None;
                    if !self.paused {
                        self.deliver_held();
                    }
                }
                self.entry(SYSTEM, None, Kind::Error, "/restart: the build failed; collab goes on as it is (Enter shows why)".into(), out);
            }
            // as in tern: ↑↓ walk what was sent, Alt+↑ takes back a queued
            // post; Shift+↑↓ and PgUp/PgDn pick an entry
            Ev::Key(k) => {
                if self.other_endpoints.is_some() || self.sign_in.is_some() || self.terminal_question().is_some() || (!self.edit_queued(&k) && !self.recall(&k))
                {
                    self.key(k)
                }
            }
            Ev::Click(column, row) => self.click(Position { x: column, y: row }),
            Ev::Scroll(by) if self.other_endpoints.is_some() => {
                for _ in 0..by.unsigned_abs() {
                    self.key(KeyEvent::from(if by < 0 { KeyCode::Up } else { KeyCode::Down }));
                }
            }
            // the Work Tape over the screen takes the wheel, a lane a step
            Ev::Scroll(by) if self.tape => self.scroll_tape(by),
            Ev::Scroll(by) if self.terminal_question().is_some() => self.scroll_question(by * 3),
            // where a panel has a row picked the wheel moves it as ↑↓ do,
            // to that panel's own end, not another's (the Diff panel's
            // change did not scroll): 3 lines a step
            // in a change or a plan, a row in a list
            Ev::Scroll(by)
                if !self.tern
                    && match self.panel {
                        Some((Panel::Diff | Panel::Plan, _)) => self.noting.is_none(),
                        Some((Panel::Members | Panel::Model(_) | Panel::Effort(_) | Panel::Rewind(_), _)) => true,
                        Some((Panel::Inbox, _)) => self.reading.is_none(),
                        _ => false,
                    } =>
            {
                let lines = if matches!(self.panel, Some((Panel::Diff | Panel::Plan, _))) { 3 } else { 1 };
                for _ in 0..by.unsigned_abs() * lines {
                    self.key(KeyEvent::from(if by < 0 { KeyCode::Up } else { KeyCode::Down }));
                }
            }
            Ev::Scroll(by) => match &mut self.panel {
                // a member's sheet counts up from its newest, as does a
                // conversation in My messages
                Some((open, scroll))
                    if !self.tern && (matches!(open, Panel::Member(_) | Panel::Steps) || (*open == Panel::Inbox && self.reading.is_some())) =>
                {
                    *scroll = scroll.saturating_add_signed(-by as i16 * 3).min(self.panel_end.get())
                }
                Some((_, scroll)) => *scroll = scroll.saturating_add_signed(by as i16 * 3).min(self.panel_end.get()),
                // an entry's box scrolls as its arrows do
                None if self.detail.is_some() => self.scroll_detail(by * 3),
                // the wheel moves the stream three rows a step, as a
                // terminal's scrollback; down at its end it goes on with
                // the selection, to the newest
                None => match self.lift.get() {
                    0 if by > 0 => {
                        self.layout.view.set(None);
                        self.select(by * 3)
                    }
                    lift => self.lift.set(lift.saturating_add_signed(-by * 3)),
                },
            },
            Ev::Paste(s) if self.other_endpoints.is_some() => {
                if let Some(window) = &mut self.other_endpoints {
                    window.paste(&s);
                }
            }
            Ev::Paste(s) if self.sign_in.is_some() => {
                if let Some(group) = &mut self.sign_in {
                    group.window.paste(s);
                }
            }
            Ev::Paste(s) if self.question_editing() => self.paste_question(&s),
            Ev::Paste(s) if harness::sign_in::Provider::is_return_address(&s) => self.error(harness::sign_in::CLOSED_ADDRESS.into()),
            Ev::Paste(s) => {
                // terminals paste line ends as \r, as insert_str mends them
                let s = s.replace("\r\n", "\n").replace('\r', "\n");
                match image_path(&s) {
                    Some(path) => {
                        let name = Path::new(&path).file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
                        let mut mark = format!("[image {name}]");
                        let mut n = 2;
                        while self.input.text().contains(&mark) || self.pasted.iter().any(|(used, _)| *used == mark) {
                            mark = format!("[image {name} #{n}]");
                            n += 1;
                        }
                        self.input.insert_str(&mark);
                        self.pasted.push((mark, format!("[image: {path} (open it with Read)]")));
                    }
                    // a long text fits the composer as a short mark, as in
                    // Claude Code
                    None if s.lines().count() > PASTE_LINES || s.len() > PASTE_BYTES => {
                        let n = self.pasted.iter().filter(|(m, _)| m.starts_with("[Pasted")).count() + 1;
                        let lines = s.lines().count();
                        let mark =
                            if lines > 1 { format!("[Pasted text #{n} +{lines} lines]") } else { format!("[Pasted text #{n} {} chars]", s.chars().count()) };
                        self.input.insert_str(&mark);
                        self.pasted.push((mark, s));
                    }
                    None => self.input.insert_str(&s),
                }
                self.sel = None;
            }
            Ev::Redraw => {}
            Ev::Pr(url, read) => self.pr_read(url, read),
            Ev::BranchRead(log) => self.branch_read_ready(log),
            Ev::BranchPreview(id, got) => self.branch_preview_ready(id, got),
            Ev::Refs(read) => {
                let mut c = self.gh_refs.borrow_mut();
                (c.refs, c.read_at, c.reading) = (read, Some(std::time::Instant::now()), false);
            }
            // read again while the shell waits on it; a shell ended leaves
            Ev::Run(r, args, jobs) => {
                let waits = self.agents.iter().any(|a| a.jobs.iter().any(|j| format!("{}/{}", a.name, j.id) == r));
                if !waits {
                    self.watched.remove(&r);
                    return;
                }
                if jobs.is_some() {
                    self.watched.insert(r.clone(), jobs);
                }
                self.read_run(r, args, RUN_EVERY);
            }
            Ev::JobOutput(r, begun, got) => {
                if self.job_output_is_live(&r, begun) {
                    self.job_readouts.insert(r, got);
                }
            }
            Ev::Btw(name, question, answer) => self.btw_answer(&name, question, answer),
            Ev::Recap(stop, answer, line) => self.recap_answer(&stop, answer, line),
            Ev::CodexLimits(limits) => self.take_limits(limits),
            Ev::CodexMissing => self.codex_missing(),
            Ev::AntigravityQuota(usage) => self.take_antigravity_quota(usage),
            // its card, unless it was dropped as the stream grew
            Ev::Shell(id, ok, mut text) => {
                self.shells.retain(|pid| id != format!("$ {pid}"));
                if self.commands.stopped.remove(&id) && !text.starts_with("stopped") {
                    text = format!("stopped\n{}", text.split_once('\n').map_or("", |(_, out)| out));
                }
                if let Some(ix) = self.tools.remove(&id) {
                    self.tool_ended(ix, !ok, &text);
                }
            }
            Ev::Post(p) => {
                let report = hub::report_notice(&p);
                self.posted(p);
                if report {
                    self.hub.report_changed();
                }
            }
            Ev::Agent(i, e) => self.agent_event(i, e),
            Ev::Forwarded(name, card) => self.forwarded_card(&name, card),
            Ev::Report(wake) => self.send_report(wake),
            // as Retry, unless the person pressed it or a turn ended since
            Ev::Retry(name, n) => {
                if self.events.retries.get(&name) == Some(&n)
                    && let Some(i) = agents::find(&self.agents, &name)
                    && !self.agents[i].limited
                    && let Some(ix) = self.entries.iter().rposition(|e| e.agent == Some(i))
                {
                    self.retry(ix);
                }
            }
            // idle since, its cache about to end: a big context is compacted
            // while it is warm, at a boundary as at a turn's end
            Ev::Idle(name, at) => {
                if let Some(i) = agents::find(&self.agents, &name)
                    && self.agents[i].status == Status::Idle
                    && self.agents[i].cache.is_some_and(|(t, _)| t == at)
                    && self.agents[i].context >= IDLE_COMPACT_AT
                    && !self.waiting
                    && !self.paused
                    && !self.works_on(&name)
                    && let Err(e) = self.agents[i].compact_automatically()
                {
                    self.error(format!("could not reach @{name}: {e}"));
                }
            }
            Ev::Joined(i, started) => self.joined(i, started),
            Ev::Git(stale, branches, reviews) => {
                self.git_read();
                (self.review.stale, self.branches, self.reviews) = (stale, branches, reviews);
                match self.clear_reads {
                    Some(true) => self.cleared_branches(),
                    // it started before the /clear: one more
                    Some(false) => self.refresh_git(),
                    None => {}
                }
            }
        }
    }

    fn job_output_is_live(&self, key: &str, begun: Instant) -> bool {
        self.job_readouts.contains_key(key)
            && key
                .split_once('/')
                .is_some_and(|(name, id)| self.agents.iter().any(|a| !a.removed && a.name == name && a.jobs.iter().any(|j| j.id == id && j.since == begun)))
    }

    pub(super) fn tick_api_waits(&mut self) {
        let now = Instant::now();
        for a in &mut self.agents {
            if let Some((until, seconds, text)) = &mut a.api_wait {
                let next = until.saturating_duration_since(now).as_millis().div_ceil(1000) as u64;
                if *seconds != next {
                    *seconds = next;
                    *text = format!("API limit · retry in {next}s");
                }
            }
        }
    }

    fn api_attempt(&mut self, i: usize, attempt: agents::ApiAttempt) {
        use agents::ApiAttempt;
        if matches!(attempt, ApiAttempt::Begin) {
            self.agents[i].api_attempt = Some(Instant::now());
            self.agents[i].api_wait = None;
            self.runs[i] = None;
            return;
        }
        if matches!(attempt, ApiAttempt::Discard(_)) {
            self.live_masks[i] = secrets::Stream::default();
        }
        let a = &mut self.agents[i];
        a.api_wait = match attempt {
            ApiAttempt::Discard(Some(until)) => Some((until, u64::MAX, String::new())),
            _ => None,
        };
        if let Some(start) = a.api_attempt.take() {
            let mut last_text = None;
            for (ix, entry) in self.entries.iter_mut().enumerate().rev().take_while(|(_, e)| e.since >= start) {
                if entry.agent != Some(i) || entry.attempt != AttemptLine::Pending {
                    continue;
                }
                if matches!(attempt, ApiAttempt::Commit) {
                    entry.attempt = AttemptLine::Kept;
                    if last_text.is_none() && entry.kind == Kind::Text && self.live[i] != Some(ix) {
                        last_text = Some(ix);
                    }
                } else {
                    entry.attempt = AttemptLine::Discarded;
                    entry.text.clear();
                    entry.detail.clear();
                    if self.detail.is_some_and(|(at, _)| at == ix) {
                        self.detail = None;
                    }
                    if self.sel == Some(ix) {
                        self.sel = None;
                    }
                }
            }
            if matches!(attempt, ApiAttempt::Discard(_)) {
                self.live[i] = None;
            } else if last_text.is_some() {
                self.turns[i].1 = last_text;
            }
        }
        self.tick_api_waits();
    }

    fn append_delta(&mut self, i: usize, name: &str, safe: String) {
        match self.live[i] {
            Some(ix) => {
                self.entries[ix].text.push_str(&safe);
                self.entries[ix].detail.push_str(&safe);
            }
            None if safe.trim().is_empty() => {}
            None => {
                let ix = self.entry(name, Some(i), Kind::Text, safe.clone(), safe);
                // Keep the balloon until the provider sends the complete text.
                self.entries[ix].wide_table = false.into();
                self.live[i] = Some(ix);
                self.runs[i] = None;
            }
        }
    }

    /// Keep a member's notice separate from its work in the Tern stream.
    fn member_notice(&mut self, i: usize, text: String, topic: &str) {
        let ix = self.entry("collab", Some(i), Kind::Info, text, String::new());
        self.entries[ix].topic = topic.into();
    }

    pub(super) fn agent_event(&mut self, i: usize, e: AgentEvent) {
        self.agent_event_with_reply(i, e, None);
    }

    fn agent_event_with_reply(&mut self, i: usize, e: AgentEvent, server_answer: Option<mpsc::Sender<crate::mcp_tools::Approval>>) {
        if let AgentEvent::RequestState(state) = e {
            let a = &mut self.agents[i];
            if a.status == Status::Working && !a.stopped {
                a.request_state = Some((Instant::now(), state));
            }
            return;
        }
        if matches!(e, AgentEvent::Exited | AgentEvent::TurnEnd { .. }) && (self.agents[i].api_attempt.is_some() || self.agents[i].api_wait.is_some()) {
            self.api_attempt(i, agents::ApiAttempt::Discard(None));
        }
        if matches!(e, AgentEvent::Exited | AgentEvent::LaunchFailed(_)) {
            self.finish_member_job_outputs(i);
        }
        let name = self.agents[i].name.clone();
        // a turn collab did not start, as Claude Code's own on a background
        // shell's end: it works, and what comes for it waits for the turn's end
        let a = &mut self.agents[i];
        if a.status == Status::Idle && matches!(e, AgentEvent::Delta(_) | AgentEvent::Text(_) | AgentEvent::Thinking(_) | AgentEvent::ToolUse { .. }) {
            a.works();
            a.begin_turn();
            forget_suggestion(&mut self.ghosts, &name);
        }
        if matches!(a.status, Status::Working | Status::Asking)
            && matches!(e, AgentEvent::Delta(_) | AgentEvent::Text(_) | AgentEvent::Thinking(_) | AgentEvent::ToolUse { .. } | AgentEvent::ToolResult { .. })
        {
            a.request_state = Some((Instant::now(), agents::RequestState::Progress));
        }
        if a.status == Status::Working {
            if !self.surface.member_failures.is_empty() {
                self.surface.member_failures.remove(&i);
            }
            if !self.surface.unseen_failures.is_empty() {
                self.surface.unseen_failures.remove(&i);
            }
        }
        match e {
            AgentEvent::McpNotice(text) => {
                let mut text = secrets::mask(&text);
                // Keep a bounded notice in the stream without showing the
                // unmasked prefix of a secret that crosses the cut.
                const NOTICE_MAX: usize = 4096;
                if text.len() > NOTICE_MAX {
                    text.truncate(text.floor_char_boundary(NOTICE_MAX));
                    text.push_str("… (arguments truncated)");
                }
                self.member_notice(i, format!("@{name}: {text}"), "member notice");
            }
            AgentEvent::RequestRetry(text) => self.member_notice(i, format!("@{name}: {text}"), "member notice"),
            AgentEvent::Notice(text) => self.member_notice(i, format!("@{name}: {text}"), "warned"),
            AgentEvent::ApiAttempt(attempt) => self.api_attempt(i, attempt),
            AgentEvent::RequestState(_) => (),
            AgentEvent::LoginNeeded(provider, need, reply) => {
                // signed out on purpose: no wake opens the window; the
                // turn ends, and what comes next waits
                self.sign_state();
                if !self.signed_out && !self.waiting && !self.quit && !self.agents[i].removed && !self.agents[i].stopped {
                    self.open_sign_in(provider);
                    if let Some(group) = self.sign_in.as_mut().filter(|g| g.window.provider == provider) {
                        // the member's reason, not the /login's that opened it
                        group.window.need = need;
                        group.waiters.push((i, reply));
                    }
                }
            }
            // the /context the person asked for: its table goes to the
            // sheet, not the stream
            AgentEvent::Delta(_) if self.agents[i].context_asked => {}
            AgentEvent::Text(t) if self.agents[i].context_asked && t.starts_with("## Context Usage") => {
                // one collab cannot read: as it came
                let Some(u) = usage(&t) else {
                    self.entry(&name, Some(i), Kind::Text, t.clone(), t);
                    return;
                };
                // into the Context picker, open since it was asked: a reply
                // after its turn does not open it minutes later; the
                // terminal's /context @name says it in the stream too
                if !self.tern && !matches!(self.panel, Some((Panel::Context, _))) {
                    let rows = u.rows.iter().map(|(c, n, share)| format!("{c} {} ({share}%)", k(*n))).collect::<Vec<_>>().join(" · ");
                    self.info(format!("@{name}'s context: {} of {} · {rows}", k(u.used), k(u.window)));
                }
                let file = context_file(&self.paths, &name);
                if let Err(e) = std::fs::create_dir_all(file.parent().unwrap_or(&self.paths.data)).and_then(|()| std::fs::write(&file, &t)) {
                    crate::log!("collab: @{name}'s context table: {e}");
                }
                self.usages.insert(name, u);
                self.its_model(i);
            }
            AgentEvent::Delta(d) => {
                let safe = self.live_masks[i].push_owned(d);
                self.append_delta(i, &name, safe);
            }
            AgentEvent::Text(t) => {
                let stream = &mut self.live_masks[i];
                let t = if self.live[i].is_some() || stream.pending() {
                    stream.replace(t)
                } else {
                    *stream = secrets::Stream::default();
                    t
                };
                // the whole text takes the place of the one written so far
                let ix = match self.live[i].take() {
                    Some(ix) => {
                        self.entries[ix].text.clone_from(&t);
                        self.entries[ix].detail = t;
                        self.entries[ix].wide_table.take();
                        ix
                    }
                    None => self.entry(&name, Some(i), Kind::Text, t.clone(), t),
                };
                if self.agents[i].api_attempt.is_none() {
                    self.turns[i].1 = Some(ix);
                }
                self.runs[i] = None;
            }
            // a thought between tool calls leaves their run whole
            AgentEvent::Thinking(t) => {
                self.entry(&name, Some(i), Kind::Thinking, t, String::new());
            }
            // Show service-run searches without changing the local tool
            // run or tool counters.
            AgentEvent::RemoteTool { name: tool, input, timing } => {
                let ix = self.call_entry(i, &tool, &input);
                let e = &mut self.entries[ix];
                e.kind = Kind::Tool(ToolState::Ok);
                if let Some((start, end)) = timing {
                    e.remote_start = Some(start);
                    e.took = Some(end.saturating_duration_since(start));
                }
            }
            AgentEvent::ToolUse { id, name: tool, input } => {
                // a Codex member's way into plan mode: its next turn is one
                // once the call succeeds (an OpenAI member's too: its calls
                // come named as Claude Code's)
                if tool == "mcp__collab__plan_mode"
                    && self.agents[i].harness.features().plan_mode_tool
                    && self.agents[i].harness.features().plan_marker.is_none()
                    && !self.agents[i].planning
                {
                    self.agents[i].plan_call = Some(id.clone());
                }
                if agents::is_quiet_tool(&tool) {
                    // a call still running stays what it is doing
                    // nor does it take a compaction's place
                    if self.agents[i].calls.is_empty() && self.agents[i].doing_since.is_none() {
                        self.agents[i].doing = Some(secrets::mask(&agents::summary(&tool, &input, &self.agents[i].dir)));
                    }
                    return;
                }
                self.agents[i].calls.insert(id.clone(), crate::rules::call_key(&tool, &input));
                // no key in what it is doing
                if self.agents[i].doing_since.is_none() {
                    self.agents[i].doing = Some(secrets::mask(&agents::summary(&tool, &input, &self.agents[i].dir)));
                }
                if tool == "TodoWrite" {
                    self.agents[i].plan = agents::plan(&input);
                }
                let ix = self.call_entry(i, &tool, &input);
                self.tools.insert(id.clone(), ix);
                // a subagent works on after later calls: it stays out of runs
                if matches!(tool.as_str(), "Agent" | "Task") {
                    self.entries[ix].call = id;
                    self.entries[ix].sub = Some((input["subagent_type"].as_str().unwrap_or_default().to_owned(), String::new()));
                    self.runs[i] = None;
                    return;
                }
                if !self.entries[ix].diff.is_empty() || tool == "mcp__collab__move_lines" {
                    // a change to the code is what the person wants to see: it stays out of runs
                    self.runs[i] = None;
                    return;
                }
                // so is the member's plan: its latest only, the earlier ones hide
                if tool == "TodoWrite" {
                    let earlier = (0..ix).rev().find(|&k| {
                        let e = &self.entries[k];
                        e.agent == Some(i) && !e.hidden && e.text.starts_with("TodoWrite") && matches!(e.kind, Kind::Tool(_))
                    });
                    if let Some(k) = earlier {
                        self.entries[k].hidden = true;
                    }
                    self.runs[i] = None;
                    return;
                }
                // the run shows as its latest call; a failed call stays out of it
                if let Some(prev) = self.runs[i].filter(|&p| self.entries[p].kind != Kind::Tool(ToolState::Failed)) {
                    self.entries[prev].hidden = true;
                    self.entries[ix].run = self.entries[prev].run + 1;
                }
                self.runs[i] = Some(ix);
            }
            AgentEvent::ToolResult { id, is_error, text } => {
                // its plan_mode call kept the marker: its next turn is in
                // plan mode; a refused call leaves its mode as it was
                if self.agents[i].plan_call.as_ref() == Some(&id) {
                    self.agents[i].plan_call = None;
                    if !is_error && !self.agents[i].planning {
                        self.agents[i].planning = true;
                        self.agents[i].queue.push((0, agents::PLAN_TURN.into()));
                    }
                }
                if let Some(key) = self.agents[i].calls.remove(&id) {
                    self.repeated(i, key, &text);
                }
                // every call answered: it thinks again, not runs its last tool
                if self.agents[i].calls.is_empty() && self.agents[i].doing_since.is_none() {
                    self.agents[i].doing = None;
                }
                // a shell sent to the background says where its output goes
                if let Some((job, out)) =
                    text.strip_prefix("Command running in background with ID: ").and_then(|t| t.split_once(". Output is being written to: "))
                    && let Some(j) = self.agents[i].jobs.iter().find(|j| j.id == job)
                {
                    let r = format!("{name}/{job}");
                    let path = std::path::Path::new(out.split(". ").next().unwrap_or(out).trim_end_matches('.'));
                    let begun = j.since;
                    let entry = self.tools.get(&id).map(|&ix| &self.entries[ix]);
                    let input = entry.and_then(|e| serde_json::from_str::<Value>(&e.detail).ok());
                    let command =
                        entry.and_then(|e| e.text.strip_prefix("Bash ")).map(|heading| input.as_ref().and_then(|v| v["command"].as_str()).unwrap_or(heading));
                    let source = command.and_then(|command| job_output::source(command, path));
                    let gh = command.and_then(ci::watched);
                    let now = std::time::SystemTime::now();
                    let since = now.checked_sub(entry.map_or(begun, |e| e.since).elapsed()).unwrap_or(now);
                    if let Some(source) = source.or_else(|| path.is_absolute().then(|| job_output::Source::plain(path.to_owned()))) {
                        self.watch_job_output(r.clone(), begun, since, source);
                    }
                    // Preserve the established read-only poll for a literal CI run.
                    if let Some(args) = gh.filter(|_| !self.watched.contains_key(&r)) {
                        self.watched.insert(r.clone(), None);
                        self.read_run(r, args, Duration::ZERO);
                    }
                }
                // a subagent sent to the background: its call runs on until
                // its report comes
                if text.starts_with("Async agent launched")
                    && let Some(&ix) = self.tools.get(&id)
                    && self.entries[ix].sub.is_some()
                {
                    // agentId: a1 (internal ID - …)
                    let task = text.split("agentId: ").nth(1).and_then(|t| t.split_whitespace().next()).unwrap_or_default();
                    self.entries[ix].bg = Some(task.to_owned());
                    return;
                }
                let Some(ix) = self.tools.remove(&id) else { return };
                // Close unanswered steps without guessing their results.
                if !self.entries[ix].call.is_empty() {
                    let now = Instant::now();
                    for &s in self.tools.values() {
                        if self.entries[s].agent == Some(i) && self.entries[s].under == id {
                            self.entries[s].interrupt_tool(now);
                        }
                    }
                }
                // on GitHub every pull request is the person's: collab says
                // which member opened it
                if !is_error
                    && self.entries[ix].detail.contains("gh pr create")
                    && let Some(url) = pr_url(&text)
                {
                    let n = url.rsplit('/').next().unwrap_or_default();
                    let about = About::of(&name, None, None);
                    let _ = self.hub.notice_to("pr", &format!("@{name} opened PR #{n}: {url}"), None, about);
                }
                self.tool_ended(ix, is_error, &text);
            }
            // a plan goes to the group, not to a card: a member reviews it,
            // then the person approves it, and the member waits in plan mode
            AgentEvent::Ask { request_id, tool, input, .. } if tool == "ExitPlanMode" => {
                // the plan itself, or the plan file Claude Code keeps it in
                let file = || input["planFilePath"].as_str().and_then(|p| std::fs::read_to_string(p).ok());
                let plan = input["plan"].as_str().map(str::to_owned).or_else(file).unwrap_or_default();
                let answer = match Some(plan.trim()).filter(|p| !p.is_empty()).map(|p| crate::runtime::server::plan(&self.hub, &name, p)) {
                    None => "collab found no plan in your ExitPlanMode: call it again with the plan".into(),
                    // only a plan posted waits for an approval
                    Some(Ok(a)) => {
                        self.agents[i].planning = true;
                        // in plan mode no move or MCP call allowed before runs
                        crate::runtime::grant::revoke(&name);
                        a
                    }
                    Some(Err(e)) => {
                        self.error(format!("could not post @{name}'s plan: {e}"));
                        "collab could not post your plan; post it yourself as a plan".into()
                    }
                };
                if let Err(e) = self.agents[i].refuse(&request_id, &answer) {
                    self.error(format!("could not answer @{name}: {e}"));
                }
            }
            // Claude Code asks of each Move Lines call (rules::hook): the
            // member's mode answers it as it answers an Edit, a card only in
            // default; collab keeps the answer for that call
            AgentEvent::Ask { request_id, tool, input, suggestions, .. }
                if tool == "mcp__collab__move_lines" && self.agents[i].harness.features().move_lines_asks && self.move_mode(i, &request_id) != "default" =>
            {
                let mode = self.move_mode(i, &request_id);
                let a = &mut self.agents[i];
                let answered = match mode {
                    "plan" => a.refuse(&request_id, "Move Lines cannot edit files in plan mode."),
                    "acceptEdits" | "auto" => a.answer(&request_id, &input, &suggestions, true, false),
                    _ => a.refuse(&request_id, "Move Lines cannot verify the edit permission mode."),
                };
                if let Err(e) = answered {
                    self.error(format!("could not answer @{name}: {e}"));
                }
            }
            // Claude Code's plan mode asks of collab's own tools: collab
            // answers with no card, and keeps no ask, while it has the
            // member in plan mode and not stopped; else the card as before
            AgentEvent::ModeAsk(ask) => match *ask {
                AgentEvent::Ask { request_id, tool, input, .. } if !self.agents[i].stopped && self.agents[i].mode(&self.opts) == "plan" => {
                    let a = &mut self.agents[i];
                    let answered = match tool.strip_prefix("mcp__collab__") {
                        Some(own @ ("ready" | "restart")) => a.refuse(&request_id, &format!("`{own}` {PLAN_WAITS}")),
                        _ => a.answer(&request_id, &input, &Value::Null, true, false),
                    };
                    if let Err(e) = answered {
                        self.error(format!("could not answer @{name}: {e}"));
                    }
                }
                ask => self.agent_event(i, ask),
            },
            // a request the member's provider adapter refused before a card
            AgentEvent::Refused { request_id, why } => {
                if let Err(e) = self.agents[i].refuse(&request_id, &why) {
                    self.error(format!("could not answer @{name}: {e}"));
                }
            }
            event @ (AgentEvent::Ask { .. } | AgentEvent::FileChangeAsk { .. } | AgentEvent::GroupCommandAsk { .. } | AgentEvent::McpAsk { .. }) => {
                let mut mcp_warning = None;
                let mut warning_shown = false;
                // where the ask comes from, and its reason, for the asks table
                let (mut source, mut why) = ("provider", String::new());
                let (request_id, tool, input, suggestions, group_commands, target, title) = match event {
                    AgentEvent::Ask { request_id, tool, input, suggestions, why: reason } => {
                        if tool == "mcp__collab__move_lines" {
                            source = "move";
                        }
                        why = reason;
                        (request_id, tool, input, suggestions, false, None, None)
                    }
                    AgentEvent::FileChangeAsk { request_id, tool, input, target } => {
                        source = "files";
                        let text = approval_line("Change files", target.lines().next().unwrap_or_default());
                        (request_id, tool, input, Value::Null, false, None, Some(text))
                    }
                    AgentEvent::GroupCommandAsk { request_id, tool, input } => {
                        source = "commands";
                        // only the ACP harness asks so (harness::acp::updates)
                        (request_id, tool, input, Value::Null, true, None, None)
                    }
                    // where the call goes, as pinned for it: not read again from the settings
                    AgentEvent::McpAsk { request_id, tool, input, server, target, name: mcp_name, warning } => {
                        source = "mcp";
                        warning_shown = warning;
                        // the provider adapter's choice before a card
                        let a = &self.agents[i];
                        let blocked = || a.stopped || a.mode(&self.opts) == "plan";
                        use harness::McpAsk;
                        let answered = match a.harness.mcp_ask(&self.hub, &name, &request_id, &tool, &input, blocked) {
                            McpAsk::Card(None) => None,
                            McpAsk::Card(Some(call)) => {
                                warning_shown = true;
                                mcp_warning = Some((tool.clone(), call));
                                None
                            }
                            McpAsk::Saved => Some(self.agents[i].answer(&request_id, &input, &Value::Null, true, false)),
                            McpAsk::Refuse(why) => Some(self.agents[i].refuse(&request_id, &why)),
                        };
                        if let Some(answered) = answered {
                            if let Err(e) = answered {
                                self.error(format!("could not answer @{name}: {e}"));
                            }
                            return;
                        }
                        let title = crate::mcp_tools::title(&server, &mcp_name);
                        (request_id, tool, input, Value::Null, false, Some(secrets::mask(&target)), Some(title))
                    }
                    _ => unreachable!(),
                };
                let s = title.unwrap_or_else(|| approval_text(&tool, &input, &self.agents[i].dir));
                // Keep the destination before the arguments so it stays
                // visible even when the terminal cuts a long card short.
                let detail = if let Some(target) = &target {
                    let warning = if warning_shown { format!("\n{}", crate::mcp_tools::UNKNOWN_WARNING) } else { String::new() };
                    format!("{s}\n\n{target}\n{}{warning}\nArguments: {}", crate::mcp_tools::APPROVAL_SCOPE, secrets::mask(&input.to_string()))
                } else if tool == "mcp__collab__post" && input["body"].as_str().is_some() {
                    format!("{}\n\n{}", s, secrets::mask(input["body"].as_str().unwrap_or_default()))
                } else if tool.starts_with("mcp__collab__") {
                    s.clone()
                } else {
                    serde_json::to_string_pretty(&input).unwrap_or_default()
                };
                // what the person allowed always for another member, or before
                // this member's session, is allowed again unasked
                let rules = agents::allow_rules(&suggestions);
                if !rules.is_empty() && rules.iter().all(|r| agents::allowed(&self.paths).contains(r)) {
                    if let Err(e) = self.agents[i].answer(&request_id, &input, &suggestions, true, true) {
                        self.error(format!("could not answer @{name}: {e}"));
                    }
                    return;
                }
                let row = self.ask_log.shown(&self.hub, &name, &tool, &s, source, &why);
                let ix = self.entry(&name, Some(i), Kind::Ask(AskState::Pending), s, detail);
                self.entries[ix].ask = Some(AskReq {
                    request_id,
                    input,
                    suggestions,
                    group_commands,
                    rule: None,
                    mcp: target.is_some(),
                    mcp_warning,
                    server_answer,
                    row,
                    always: false,
                });
                self.asks.push_back(ix);
                self.agents[i].status = Status::Asking;
                self.bell();
            }
            // an edit of a file of the person's: the card shows the rule and
            // the change itself, as the person decides on what it writes
            AgentEvent::RuleAsk { request_id, tool, input, rule } => {
                let s = approval_text(&tool, &input, &self.agents[i].dir);
                let detail = format!("{s}\n\n{}\n\n{}", secrets::mask(&rule), rule_change(&tool, &input));
                let row = self.ask_log.shown(&self.hub, &name, &tool, &s, "rule", &rule);
                let ix = self.entry(&name, Some(i), Kind::Ask(AskState::Pending), s, detail);
                self.entries[ix].ask = Some(AskReq {
                    request_id,
                    input,
                    suggestions: Value::Null,
                    group_commands: false,
                    rule: Some(rule),
                    mcp: false,
                    mcp_warning: None,
                    server_answer: None,
                    row,
                    always: false,
                });
                self.asks.push_back(ix);
                self.agents[i].status = Status::Asking;
                self.bell();
            }
            AgentEvent::AskWithdrawn { request_id } => {
                if let Some(pos) = self.asks.iter().position(|&ix| {
                    let entry = &self.entries[ix];
                    entry.agent == Some(i) && entry.ask.as_ref().is_some_and(|a| a.request_id == request_id)
                }) {
                    let ix = self.asks.remove(pos).expect("found");
                    if let Some(req) = &mut self.entries[ix].ask {
                        req.server_answer.take();
                    }
                    self.settle(ix, AskState::Withdrawn);
                }
            }
            // a resume that failed ends its turn before it starts: the
            // process's exit starts a new session
            AgentEvent::TurnEnd { .. } if self.agents[i].resuming => {}
            AgentEvent::Used(used) => {
                let a = &mut self.agents[i];
                if a.compacting {
                    a.compaction_usage_reported = true;
                }
                for (sum, n) in a.used.iter_mut().zip(used) {
                    *sum += n;
                }
            }
            AgentEvent::Context(tokens, ttl) => {
                let a = &mut self.agents[i];
                a.context = tokens;
                // a reply that only read the cache keeps it as long again
                let ttl = if a.harness.features().records_requests { ttl } else { ttl.or(a.cache.map(|c| c.1)) };
                a.cache = ttl.map(|ttl| (Instant::now(), ttl));
                // an OpenAI member's request is kept before its context
                // comes: its session's count goes on in the turn too
                self.tokens(i);
            }
            AgentEvent::Window(window) => self.agents[i].window = window,
            AgentEvent::TurnEnd { is_error, cost, window, error, retry } => {
                let safe = self.live_masks[i].finish();
                self.append_delta(i, &name, safe);
                self.surface.member_failures.remove(&i);
                let a = &mut self.agents[i];
                let read_quota = a.harness.features().billing == harness::Billing::Quota && !a.stopped && !self.waiting && !self.paused;
                let reported = std::mem::take(&mut a.compaction_usage_reported);
                let record = !a.harness.features().turn_tokens || !a.compacting || reported;
                if a.remember_antigravity_plan(&self.paths)
                    && !is_error
                    && !a.stopped
                    && let Some(text) = a.harness.plan_turn()
                {
                    a.queue.push((0, text.into()));
                }
                // a turn stopped or failed keeps its designs for the next
                if !is_error && !self.agents[i].stopped {
                    self.unanswered_designs(i);
                }
                let report = self.report_turn_ended(&name, !is_error && !self.agents[i].stopped);
                self.recap_turn_ended(report);
                self.remove_sign_in_waiter(i);
                // how it paid, before its end sends what waits and so
                // starts its next turn
                let api = self.turn_paid_api(i);
                // a Move Lines or MCP call allowance is its turn's only
                crate::runtime::grant::revoke(&name);
                // what it was told meanwhile goes now: after this turn's
                // last reply, and what it read in it
                let a = &mut self.agents[i];
                let seen = self.hub.seen(&a.name);
                for t in a.turns.iter_mut().filter(|t| t.uuid.is_empty()) {
                    t.uuid.clone_from(&a.last_reply);
                    t.seen = seen;
                }
                // a failure nobody asked for, not a /stop
                let failed = is_error && !self.agents[i].stopped && !error.is_empty();
                self.interrupt_tools(i, false);
                self.withdraw_asks(i);
                self.runs[i] = None;
                self.live[i] = None;
                if let (true, Some(ix)) = std::mem::take(&mut self.turns[i]) {
                    self.entries[ix].fold = true;
                }
                // its receipt comes once its spend and requests are in
                let receipt = self.agents[i].since.map(|since| {
                    let verb = match (failed, is_error) {
                        (true, _) => "failed",
                        (_, true) => "stopped",
                        _ => "finished",
                    };
                    (since, verb)
                });
                let was_context = self.agents[i].context_asked;
                // a work boundary: its turn ended with no task of its own
                // under way, so a big context is compacted, as after a merge,
                // and each later call reads less
                // on the API route the window is for the card alone: a turn
                // compacts as with no window known, at 100k
                let w = if self.uses_api(&self.agents[i]) {
                    0
                } else if window > 0 {
                    window
                } else {
                    self.agents[i].window
                };
                // so is one whose session began with another system prompt
                // or tool list, which only a compaction brings it; not an
                // Antigravity one: its /compact does not attest the prompt
                // it took, and each turn would compact again
                let stale = self.agents[i].prompt_stale && self.agents[i].harness.features().prompt_attested;
                if !is_error
                    && !self.waiting
                    && !self.paused
                    && (compacts(self.agents[i].context, w, TURN_COMPACT_AT) || stale)
                    && !self.works_on(&name)
                    && let Err(e) = self.agents[i].compact_automatically()
                {
                    self.error(format!("could not reach @{name}: {e}"));
                }
                let reported = self.agents[i].on_turn_end(cost, window);
                self.tokens(i);
                if let Some((since, verb)) = receipt {
                    self.turn_receipt(i, since, verb);
                }
                // a long cache ends with an hour idle, and the next call
                // writes the whole context again at twice the input's price:
                // shortly before, a big one is compacted while it is warm;
                // a 5m cache has no time for it
                if let (false, Some((at, ttl)), Some(tx)) = (is_error, self.agents[i].cache, self.tx.clone())
                    && self.agents[i].harness.features().idle_compaction
                    && ttl > IDLE_MARGIN * 2
                    && self.agents[i].context >= IDLE_COMPACT_AT
                {
                    let who = name.clone();
                    let _ = thread::Builder::new().name("idle".into()).spawn(move || {
                        thread::sleep(ttl - IDLE_MARGIN);
                        let _ = tx.send(Ev::Idle(who, at));
                    });
                }
                // tern: a member's /context table once, after its first
                // turn, so the Context picker has it at once from then on
                if self.tern
                    && self.agents[i].harness.features().context
                    && !was_context
                    && !is_error
                    && !self.waiting
                    && !self.paused
                    && !self.usages.contains_key(&name)
                    && !self.agents[i].context_waits()
                    && self.events.context_auto.insert(name.clone())
                    && let Err(e) = self.agents[i].ask_context()
                {
                    self.error(format!("could not reach @{name}: {e}"));
                }
                if record {
                    self.keep_turn(i, api, reported);
                } else {
                    self.delivery.ended.insert(name.clone(), chrono::Utc::now());
                }
                if read_quota {
                    self.refresh_antigravity_quota();
                }
                self.costed(&name);
                self.over_budget(i);
                // a turn ended since its last failure: that card's Retry and
                // its timer are past
                if let Some(ix) = self.entries.iter().rposition(|e| e.agent == Some(i) && matches!(e.topic.as_str(), "failed" | "report failed")) {
                    self.entries[ix].topic = "retried".into();
                }
                if failed {
                    // a failure nobody asked for: the member waits until told
                    // to go on, as Retry does; collab tells it on its own
                    // later when the error is one that passes
                    let error = if self.agents[i].harness == harness::Kind::OpenAi { harness::openai::oauth::ended_in_app(error) } else { error };
                    let tries = self.events.retries.get(&name).copied().unwrap_or(0);
                    let mut text = format!("@{name}'s turn failed: {error}");
                    let mut retrying = false;
                    // the ChatGPT plan's usage limit: no request until the
                    // person chooses Retry, as OpenAI's errors page asks
                    self.agents[i].limited = retry == agents::TurnRetry::PlanLimit;
                    if self.agents[i].limited {
                        // a timer from a failure before is spent: only the
                        // person's Retry ends the hold
                        self.events.retries.remove(&name);
                        text = format!("{text}; collab sends @{name} nothing until you choose Retry");
                    } else if report {
                        self.events.retries.remove(&name);
                        text.push_str("; the report waits for new work or /resume");
                    } else if retry == agents::TurnRetry::ProviderText
                        && let Some(after) = retry_after(&error, tries)
                        && let Some(tx) = self.tx.clone()
                    {
                        retrying = true;
                        self.events.retries.insert(name.clone(), tries + 1);
                        let at = chrono::Local::now() + chrono::TimeDelta::from_std(after).unwrap_or_default();
                        text = format!("{text}; collab retries at {}", at.format("%H:%M"));
                        let who = name.clone();
                        let _ = thread::Builder::new().name("retry".into()).spawn(move || {
                            thread::sleep(after);
                            let _ = tx.send(Ev::Retry(who, tries + 1));
                        });
                    } else if matches!(retry, agents::TurnRetry::Never | agents::TurnRetry::Refused(_)) {
                        self.events.retries.remove(&name);
                    }
                    if self.tern && !retrying && !self.agents[i].limited {
                        self.surface.member_failures.insert(i, tsp::MemberFailure::Turn);
                    }
                    let ix = self.entry(&name, Some(i), Kind::Info, text, error);
                    if report && self.agents[i].limited {
                        self.entries[ix].topic = "report failed".into();
                    } else if !report {
                        self.entries[ix].topic = "failed".into();
                    }
                    if self.tern && !retrying {
                        let why = if self.agents[i].limited {
                            "the ChatGPT plan's usage is used up. Choose Retry when it resets."
                        } else if let agents::TurnRetry::Refused(why) = retry {
                            why
                        } else {
                            "See the error in the transcript."
                        };
                        self.surface.unseen_failures.insert(i, (ix, why));
                    }
                } else {
                    self.events.retries.remove(&name);
                }
                if is_error && !failed {
                    self.info(format!("@{name}'s turn ended early (interrupted or failed)"));
                }
                if self.waiting || self.paused {
                    // what came during the turn waits for the restart or /resume too
                    let queue = std::mem::take(&mut self.agents[i].queue);
                    self.held.extend(queue.into_iter().map(|(about, t)| (name.clone(), about, t)));
                }
                self.flush_member(i);
            }
            // silent in Claude Code's output otherwise: the person sees why
            // a member may have forgotten something
            // what it does, from the compaction's start, until it ends: also
            // before its turn's first request
            AgentEvent::Compacting(on) => {
                let a = &mut self.agents[i];
                (a.doing, a.doing_since) = if on { (Some(agents::COMPACTING.into()), Some(Instant::now())) } else { (None, None) };
            }
            // collab's own compaction waits for a turn that can take it
            AgentEvent::CompactUnavailable => {
                self.agents[i].skip_compaction();
                if !self.agents[i].compact_auto {
                    self.info(format!("@{name}'s Antigravity session did not advertise /compact. Try again after its next turn."));
                }
                self.flush_member(i);
            }
            // a compaction's resend stays "compacting"
            AgentEvent::Resending(on) => {
                let a = &mut self.agents[i];
                if a.doing_since.is_none() || a.doing.as_deref() == Some(agents::RESENDING) {
                    (a.doing, a.doing_since) = if on { (Some(agents::RESENDING.into()), Some(Instant::now())) } else { (None, None) };
                }
            }
            AgentEvent::Compacted { auto, before, after } => {
                // codex says no more of one than that it happened: asked,
                // when collab asked this member for one
                let how = if auto && !self.agents[i].compacting { "it was full" } else { "asked" };
                // no "0K" when Claude Code gave no count
                let text = match (before / 1000, after / 1000) {
                    (0, _) => format!("@{name}'s context was compacted ({how})"),
                    (k, 0) => format!("@{name}'s context was compacted ({how}; {k}K tokens before)"),
                    (k, a) => format!("@{name}'s context was compacted ({how}; {k}K → {a}K tokens)"),
                };
                let ix = self.entry(&name, Some(i), Kind::Info, text, String::new());
                self.entries[ix].topic = "compacted".into();
                // its context is the summary now, not what the last reply
                // said: a merge before its next reply sees no big context.
                // With no count of it (Claude Code's own), unknown until
                // that reply: the old size would compact it again
                self.agents[i].context = after;
                if self.agents[i].harness.features().records_requests {
                    // The compacted conversation does not reuse the old prefix.
                    self.agents[i].cache = None;
                }
                // Antigravity's slash command does not attest that it took
                // the current collab prompt or tool list.
                if self.agents[i].harness.features().prompt_attested {
                    self.agents[i].prompt_taken(&self.paths);
                }
                // the board it read may be gone from its context: whole again
                self.hub.forget_board(&name);
                // a summary may drop what it holds and owes: the board's word
                // on it, after the turn under way (alive only: no start);
                // only after one collab asked for, a turn of its own: one
                // in the middle of its work goes on in that turn, and the
                // note at its end would start another for nothing
                if self.agents[i].compacting
                    && let Some(note) = self.compacted_note(&name)
                    && matches!(self.agents[i].status, Status::Idle | Status::Working | Status::Asking)
                {
                    self.tell(i, 0, note);
                }
                // one collab asked for, after a merge or /compact: its numbers
                // stay with the member's last finished task, to weigh it later
                if !auto
                    && before > 0
                    && after > 0
                    && let Ok(Some(task)) = self.hub.read(|s| s.last_done(&name))
                {
                    let _ = self.hub.add_metric(task, SYSTEM, "context before", before as f64, Some("tokens"), None, Some("compacted"));
                    let _ = self.hub.add_metric(task, SYSTEM, "context after", after as f64, Some("tokens"), None, Some("compacted"));
                }
            }
            // The shells it runs in the background now. A known shell keeps its start.
            AgentEvent::Jobs(now) => {
                if !self.agents[i].harness.features().jobs {
                    return;
                }
                let mut before = std::mem::take(&mut self.agents[i].jobs);
                self.agents[i].jobs = now
                    .into_iter()
                    .map(|(id, what)| match before.iter().position(|j| j.id == id) {
                        Some(k) => agents::Job { what, ..before.swap_remove(k) },
                        None => agents::Job { id, what, since: std::time::Instant::now() },
                    })
                    .collect();
                for j in before {
                    self.finish_job_output(format!("{name}/{}", j.id));
                }
            }
            // a subagent's step: under its Agent call, for that call's sheet;
            // none of it is the member's own (its doing, runs or turn)
            AgentEvent::Step { parent, event } => {
                let ix = match *event {
                    AgentEvent::ToolUse { id, name: tool, input } => {
                        let ix = self.call_entry(i, &tool, &input);
                        self.tools.insert(id, ix);
                        ix
                    }
                    AgentEvent::ToolResult { id, is_error, text } => {
                        if let Some(&ix) = self.tools.get(&id).filter(|&&ix| self.entries[ix].under == parent) {
                            self.tools.remove(&id);
                            self.tool_ended(ix, is_error, &text);
                        }
                        return;
                    }
                    AgentEvent::Text(t) if !t.trim().is_empty() => self.entry(&name, Some(i), Kind::Text, t.clone(), t),
                    _ => return,
                };
                self.entries[ix].under = parent;
            }
            // a background subagent's progress, on its Agent call's card
            AgentEvent::SubAgent { id, doing, last, calls } => {
                if let Some(&ix) = self.tools.get(&id)
                    && let Some(sub) = &mut self.entries[ix].sub
                {
                    let calls = match calls {
                        0 => String::new(),
                        1 => " · 1 tool call".into(),
                        n => format!(" · {n} tool calls"),
                    };
                    sub.1 = [doing.as_str(), last.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ") + &calls;
                }
            }
            // its report ends the call, as a result would have
            AgentEvent::SubAgentDone { id, is_error, report } => {
                if self.tools.get(&id).is_some_and(|&ix| self.entries[ix].sub.is_some()) {
                    self.agent_event(i, AgentEvent::ToolResult { id, is_error, text: report });
                }
            }
            event @ (AgentEvent::Session(_) | AgentEvent::SessionAt(_, _)) => {
                let (id, cwd) = match event {
                    AgentEvent::Session(id) => (id, None),
                    AgentEvent::SessionAt(id, cwd) => (id, Some(cwd)),
                    _ => unreachable!(),
                };
                let a = &mut self.agents[i];
                a.resuming = false;
                a.first = None;
                // its turns' kept use, all sessions': each turn's end adds
                // on; a Provider before this one read its endpoint's already
                if let (true, None, Some(provider)) = (a.harness.features().turns_usage, &a.turn_provider, a.harness.provider())
                    && let Ok(used) = self.hub.read(|s| s.turns_used(&name, provider))
                {
                    self.agents[i].tokens = used;
                }
                let a = &mut self.agents[i];
                if a.session.as_deref() != Some(&id) {
                    let origin = a.origin.clone();
                    if let Err(e) = self.hub.write(|s| s.save_session_at(&name, &id, origin.as_deref(), cwd.as_deref().and_then(std::path::Path::to_str))) {
                        self.error(format!("could not save @{name}'s session: {e}"));
                    }
                    self.agents[i].session = Some(id);
                }
                if self.agents[i].harness.features().mcp_news == harness::McpNews::OnSession {
                    self.forwarded_notes(i);
                }
                // a OpenAI start reads the plan's list first
                self.fit_openai();
                // a session begun (/clear) or gone on with (a restart)
                self.tokens(i);
            }
            // without its collab server a member has none of the group's
            // tools: said once, as it fails, not again each turn it stays so
            AgentEvent::Init(init) => {
                let collab = |n: &crate::runtime::agents::Init| n.servers.iter().find(|(s, _)| s == "collab").map(|(_, st)| st.clone());
                let now = collab(&init);
                if now.as_deref() == Some("failed") && self.agents[i].init.as_ref().and_then(collab) != now {
                    self.error(format!("@{name}'s collab MCP server failed to connect: it cannot read, post or claim; /restart starts it again"));
                }
                self.agents[i].init = Some(init);
                self.agents[i].paid_changed();
                self.tell_pays();
                self.its_model(i);
                if self.agents[i].harness.features().mcp_news == harness::McpNews::OnInit {
                    self.forwarded_news(i);
                }
            }
            AgentEvent::Login(paid, ended) => {
                // queued before its process was stopped or replaced: the
                // process now running asked for its own
                if !ended.load(std::sync::atomic::Ordering::Relaxed) {
                    self.agents[i].login = paid;
                    self.agents[i].paid_changed();
                    self.tell_pays();
                }
            }
            // its new conversation knows nothing: it starts as a newcomer
            // does, the group unread, as when Claude Code's session is gone
            AgentEvent::SessionGone(why) => {
                self.hub.rewind(&name, REREAD);
                let a = &mut self.agents[i];
                if a.rewind_at.take().is_some() {
                    a.queue.push((0, format!("The rewind could not restore your history.\n{}", agents::NEWCOMER)));
                } else {
                    a.queue.push((0, agents::NEWCOMER.into()));
                }
                a.read_due = true;
                // the old conversation's points to rewind to and to ask
                // beside (/btw) went with it
                a.turns.clear();
                a.last_reply.clear();
                let why = if why.is_empty() { why } else { format!(" ({why})") };
                self.info(format!("@{name}'s session could not be continued{why}; it starts a new one"));
            }
            AgentEvent::CredentialTransition(note) => self.info(format!("@{name}: {note}")),
            AgentEvent::ProjectSettings(blocked) => self.project_settings(i, blocked),
            AgentEvent::Reply(u) => self.agents[i].last_reply = u,
            // one account's limits, so one word for the group: a window
            // that leaves "allowed" is said as it does, not again each call
            // that finds it so, though every member's calls report it; an
            // event may carry only some windows, so each is kept by its name
            // the Member sheet's head says it from now
            AgentEvent::Model(model) => {
                let a = &mut self.agents[i];
                // another model's size is not this one's: unknown until a
                // table or a turn's end says it
                if a.init.as_ref().is_some_and(|i| i.model != model) {
                    (a.window, a.told_window) = (0, 0);
                }
                if let Some(init) = &mut a.init {
                    init.model = model;
                }
                self.its_model(i);
            }
            AgentEvent::Provider(provider) => {
                let a = &mut self.agents[i];
                // another endpoint's turns are another sum
                if a.turn_provider.as_ref() != Some(&provider)
                    && a.harness.features().turns_usage
                    && let Ok(used) = self.hub.read(|s| s.turns_used(&name, &provider))
                {
                    a.tokens = used;
                }
                a.turn_provider = Some(provider);
            }
            AgentEvent::StopRefused(why) => self.error(format!("@{name} could not stop a background task: {why}")),
            AgentEvent::Unrecorded(n, why) => {
                let (s, them) = if n == 1 { ("", "it") } else { ("s", "them") };
                self.error(format!("collab could not record {n} OpenAI request{s} of @{name}: {why}. Spend and task cost do not include {them}."));
            }
            AgentEvent::Limits(limits) => self.take_limits(limits),
            // what the person might write next, to the member that thought
            // of it: the empty composer offers it, Tab takes it;
            // not one that guesses collab's own word to it
            AgentEvent::Suggestion(text) => {
                let a = &self.agents[i];
                // Tern's automatic context read can already be running when
                // the reply's suggestion arrives. It is not a new message.
                if a.removed
                    || matches!(a.status, Status::Working | Status::Asking) && !a.context_asked
                    || !a.asked.is_empty()
                    || !a.harness.features().suggestions
                {
                    return;
                }
                if let Some(text) = suggestion_body(&name, &text) {
                    self.remember_suggestion(&name, text, Instant::now());
                }
            }
            // its session is gone only when Claude Code says so: an exit for
            // another reason (a typo in env/<name>) keeps it
            AgentEvent::Exited
                if self.agents[i].resuming
                    && let Some(lost) = self.agents[i].harness.features().lost_session
                    && std::fs::read_to_string(self.paths.data.join(format!("{name}.stderr"))).is_ok_and(|e| e.contains(lost)) =>
            {
                self.interrupt_tools(i, true);
                let a = &mut self.agents[i];
                a.on_exit();
                a.resuming = false;
                a.session = None;
                let first = a.first.take();
                if let Err(e) = self.hub.write(|s| s.forget_session(&name)) {
                    self.error(format!("could not forget @{name}'s session: {e}"));
                }
                self.info(format!("@{name}'s session could not be continued; it starts a new one"));
                if let Some(text) = first {
                    self.tell(i, 0, text);
                }
                // a wake that waited for the old one's server goes to the new one
                let a = &mut self.agents[i];
                for (about, text) in std::mem::take(&mut a.queue) {
                    self.tell(i, about, text);
                }
            }
            e @ (AgentEvent::Exited | AgentEvent::LaunchFailed(_)) => {
                let safe = self.live_masks[i].finish();
                self.append_delta(i, &name, safe);
                let stopped = self.agents[i].stopped;
                let active = self.agents[i].since.is_some() || self.agents[i].joining.is_some();
                let report = self.report_turn_ended(&name, false);
                self.remove_sign_in_waiter(i);
                let launch_failed = if let AgentEvent::LaunchFailed(why) = e {
                    let ix = self.entry("collab", self.tern.then_some(i), Kind::Error, format!("@{name} did not start: {why}"), String::new());
                    if self.tern && !stopped && !self.agents[i].removed {
                        self.surface.unseen_failures.insert(i, (ix, "The member did not start."));
                    }
                    true
                } else {
                    false
                };
                if self.tern && self.agents[i].stopped {
                    self.surface.member_failures.insert(i, tsp::MemberFailure::Stopped);
                } else if self.tern && launch_failed {
                    self.surface.member_failures.insert(i, tsp::MemberFailure::Launch);
                } else {
                    self.surface.member_failures.remove(&i);
                }
                // one that ran, not one that failed to start, is started again
                // for what waits for it; the message a start was for waits
                // with the rest
                let a = &mut self.agents[i];
                let ran = !launch_failed && !(a.stopped && a.harness.features().stop_ends_start) && !a.resuming && a.joining.is_none();
                a.resuming = false;
                if let Some(text) = a.first.take().filter(|_| !report) {
                    a.queue.insert(0, (0, text));
                }
                self.interrupt_tools(i, true);
                self.withdraw_asks(i);
                self.turns[i] = (false, None);
                self.runs[i] = None;
                self.live[i] = None;
                // a turn its process ended in keeps what its requests used,
                // not the next turn, and a done in it is measured now: no
                // TurnEnd comes for it, and the next turn is not its task's
                if self.agents[i].used != [0; 4] {
                    let api = self.turn_paid_api(i);
                    self.keep_turn(i, api, 0.0);
                }
                // a part it gave back in that turn has no price: none came
                self.end_parts(&name, None, false);
                self.costed(&name);
                self.agents[i].on_exit();
                // told mid-turn and that turn never ended: no point to go back to
                self.agents[i].turns.retain(|t| !t.uuid.is_empty());
                // a rewind waited for it to end: the fork starts on its note
                if let Some(note) = self.agents[i].rewound.take() {
                    self.tell(i, 0, note);
                } else if ran && !self.agents[i].removed && !self.agents[i].queue.is_empty() {
                    self.info(format!("@{name}'s process ended with messages waiting for it; it starts again"));
                    for (about, text) in std::mem::take(&mut self.agents[i].queue) {
                        self.tell(i, about, text);
                    }
                } else if !self.agents[i].removed {
                    let unexpected = self.tern && active && !launch_failed && !stopped;
                    let ix = self.entry(
                        "collab",
                        unexpected.then_some(i),
                        Kind::Info,
                        format!("@{name}'s process ended; a message to @{name} starts it again"),
                        String::new(),
                    );
                    if unexpected {
                        self.entries[ix].topic = "member notice".into();
                        self.surface.unseen_failures.insert(i, (ix, "The member process exited."));
                    }
                }
            }
        }
    }

    pub(super) fn withdraw_asks(&mut self, agent: usize) {
        let mine: Vec<usize> = self.asks.iter().copied().filter(|&ix| self.entries[ix].agent == Some(agent)).collect();
        self.asks.retain(|ix| !mine.contains(ix));
        for ix in mine {
            if let Some(req) = &mut self.entries[ix].ask {
                req.server_answer.take();
            }
            self.settle(ix, AskState::Withdrawn);
        }
    }

    fn forwarded_card(&mut self, name: &str, card: crate::runtime::forward::Card) {
        use crate::runtime::forward::Card;
        let Some(i) = agents::find(&self.agents, name) else { return };
        // a dropped answer refuses the call: the turn that made it is not
        // the member's working one
        let closed = |stop: &std::sync::atomic::AtomicBool| {
            stop.load(std::sync::atomic::Ordering::SeqCst)
                || self.agents[i].stopped
                || self.agents[i].mode(&self.opts) == "plan"
                || !matches!(self.agents[i].status, Status::Working | Status::Asking)
        };
        match card {
            Card::Saved { answer, stop } => {
                if !closed(&stop) {
                    let _ = answer.send(crate::mcp_tools::Approval::Once);
                }
            }
            Card::Ask { mut event, answer, warning, stop } => {
                if closed(&stop) {
                    return;
                }
                if let AgentEvent::McpAsk { warning: shown, .. } = &mut *event {
                    *shown = warning;
                    self.agent_event_with_reply(i, *event, Some(answer));
                }
            }
            Card::Notice(note) => self.agent_event(i, AgentEvent::McpNotice(note)),
            Card::Closed { request_id, expired } => {
                self.agent_event(i, AgentEvent::AskWithdrawn { request_id });
                if expired {
                    self.info(format!("@{name}: {}", crate::runtime::forward::EXPIRED));
                }
            }
        }
    }

    /// Marks a request answered and puts its member back to work.
    pub(super) fn settle(&mut self, ix: usize, state: AskState) {
        if let Some(req) = &self.entries[ix].ask {
            let outcome = match state {
                AskState::Allowed if req.always => "always",
                AskState::Allowed => "allowed",
                AskState::Denied => "denied",
                AskState::Withdrawn | AskState::Pending => "withdrawn",
            };
            self.ask_log.settled(&self.hub, req.row, outcome);
        }
        self.entries[ix].kind = Kind::Ask(state);
        // how long the member waited on it, for the Tape
        let e = &mut self.entries[ix];
        e.took = e.took.or(Some(e.since.elapsed()));
        if let Some(a) = self.entries[ix].agent {
            let still = self.asks.iter().any(|&j| self.entries[j].agent == Some(a));
            if !still && self.agents[a].status == Status::Asking {
                self.agents[a].status = Status::Working;
            }
        }
    }

    pub(super) fn ask_serial(&self) -> Option<u64> {
        self.asks.front().map(|&i| self.entries[i].serial)
    }

    pub(super) fn answer(&mut self, allow: bool, always: bool) {
        // On a one-call card, Ctrl+A leaves it open.
        if always && self.answers().len() < ANSWERS.len() {
            return;
        }
        let Some(ix) = self.asks.pop_front() else { return };
        let (Some(a), Some(req)) = (self.entries[ix].agent, self.entries[ix].ask.as_mut()) else { return };
        req.always = allow && always;
        if let Some(answer) = req.server_answer.take() {
            let state = match (answer.send(crate::mcp_tools::Approval::chosen(allow, always)), allow) {
                (Ok(()), true) => AskState::Allowed,
                (Ok(()), false) => AskState::Denied,
                (Err(_), _) => AskState::Withdrawn,
            };
            return self.settle(ix, state);
        }
        // a rule's ask: a yes allows this one call, a no sends the rule's refusal
        if let Some(rule) = &req.rule {
            let answered = match allow {
                true => self.agents[a].answer(&req.request_id, &req.input, &Value::Null, true, false),
                false => self.agents[a].refuse(&req.request_id, rule),
            };
            if let Err(e) = answered {
                let name = self.agents[a].name.clone();
                self.error(format!("could not answer @{name}: {e}"));
            }
            return self.settle(ix, if allow { AskState::Allowed } else { AskState::Denied });
        }
        // always is the group's, past this session: every member starts
        // with it, and one running is not asked it again
        let keep_commands = if allow && always && req.group_commands { agents::allow_antigravity_commands(&self.paths) } else { Ok(()) };
        let always = always && !req.group_commands;
        let rules = if allow && always { agents::allow_rules(&req.suggestions) } else { Vec::new() };
        if let Err(e) = self.agents[a].answer(&req.request_id, &req.input, &req.suggestions, allow, always) {
            let name = self.agents[a].name.clone();
            self.error(format!("could not answer @{name}: {e}"));
        } else if let Some((tool, call)) = req.mcp_warning.take() {
            let name = self.agents[a].name.clone();
            if let Err(e) = self.hub.read(|s| s.mcp_reviewed(&crate::store::mcp_calls(&name), &tool, &call)) {
                self.error(format!("could not keep @{name}'s MCP warning review: {e}"));
            }
        }
        if !rules.is_empty()
            && let Err(e) = agents::keep_allowed(&self.paths, &rules)
        {
            self.error(format!("could not keep the rule: {e}"));
        }
        if let Err(e) = keep_commands {
            self.error(format!("could not keep Antigravity command approval: {e}"));
        }
        self.settle(ix, if allow { AskState::Allowed } else { AskState::Denied });
    }
}
