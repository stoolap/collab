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

mod member;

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

#[derive(Default)]
pub(super) struct LiveThought {
    pub(super) row: Option<usize>,
    mask: secrets::Stream,
}

impl App {
    /// Handles `ev`, and says if the screen can show it. A member's request
    /// state changes only its wait label: false when that label stays the same.
    pub(super) fn handle_drawn(&mut self, ev: Ev) -> bool {
        if let Ev::Mouse(m) = ev {
            return !self.close_screen.confirming && self.terminal_pointer(m);
        }
        if let Ev::ProjectCheck(reply) = ev {
            return self.project_check_reply(reply);
        }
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
        if matches!(ev, Ev::Key(_) | Ev::Paste(_) | Ev::TerminalResize) || self.close_screen.confirming {
            self.layout.mouse.clear();
            let handled_selection = match ev {
                Ev::Key(k) if !self.tern && !self.close_screen.confirming => self.selection_key(k),
                _ => false,
            };
            self.layout.input_selection.get_mut().clear();
            self.layout.stream_selection.get_mut().clear();
            self.layout.overlay_selection.get_mut().clear();
            if handled_selection {
                self.terminal_hint = None;
                return;
            }
        }
        if self.close_screen.confirming {
            match ev {
                Ev::Key(k) => {
                    self.terminal_hint = None;
                    self.close_key(k);
                    return;
                }
                Ev::Paste(_) | Ev::Mouse(_) | Ev::Scroll(_) => return,
                #[cfg(test)]
                Ev::Click(..) => return,
                _ => {}
            }
        }
        match ev {
            Ev::ProjectCheck(reply) => {
                self.project_check_reply(reply);
            }
            Ev::KeyReadFailed(error) => {
                self.events.key_error = Some(io::Error::new(error.kind(), format!("could not read terminal input: {error}")));
                self.quit = true;
            }
            #[cfg(test)]
            Ev::RuntimePanic => panic!("fixture runtime panic"),
            Ev::Stop => self.quit = true,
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
            Ev::Merge(server::MergeNews::Ended { who, merged, requested }) => self.merged(&who, merged, requested),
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
                    self.key(k);
                } else {
                    self.terminal_hint = None;
                }
            }
            #[cfg(test)]
            Ev::Click(column, row) => self.click(Position { x: column, y: row }),
            Ev::Mouse(pointer) => {
                self.terminal_pointer(pointer);
            }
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
                        Some((Panel::Members | Panel::Model(_) | Panel::Effort(_) | Panel::Rewind(_) | Panel::MemberCommand, _)) => true,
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
            Ev::Paste(s) if self.check_terminal_open() => self.check_paste(&s),
            Ev::Paste(s) if Provider::is_return_address(&s) => self.error(harness::sign_in::CLOSED_ADDRESS.into()),
            Ev::Paste(s) => {
                // terminals paste line ends as \r, as insert_str mends them
                let s = s.replace("\r\n", "\n").replace('\r', "\n");
                match image_path(&s) {
                    Some(path) => {
                        let mark = self.mark_image(&path);
                        self.input.insert_str(&mark);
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
                self.refresh_review_draft();
            }
            Ev::Redraw | Ev::TerminalResize => {}
            Ev::Pr(url, read) => self.pr_read(url, read),
            Ev::BranchRead(log) => self.branch_read_ready(log),
            Ev::BranchPreview(id, got) => self.branch_preview_ready(id, got),
            Ev::InboxSearch(id, got) => self.inbox_search_ready(id, got),
            Ev::TaskWaitChanged(id, result) => self.task_wait_changed(id, result),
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
                if let Some((member, job)) = self.job_output_indices(&r, begun) {
                    self.agents[member].jobs[job].web_log = got.as_ref().map_or_else(String::new, job_output::Readout::web_log);
                    self.job_readouts.insert(r, got);
                }
            }
            Ev::Btw(name, question, answer) => self.btw_answer(&name, question, answer),
            Ev::Recap(stop, answer, line) => self.recap_answer(&stop, answer, line),
            Ev::CodexLimits(stop, account, limits) => self.end_codex_read(&stop, account, limits),
            Ev::CodexMissing => self.codex_missing(),
            Ev::AntigravityQuota(usage) => self.take_antigravity_quota(usage),
            // its card, unless it was dropped as the stream grew
            Ev::Shell(id, ok, mut text) => {
                self.shells.retain(|pid| id != format!("$ {pid}"));
                if let Some(pid) = id.strip_prefix("$ ").and_then(|pid| pid.parse().ok())
                    && let Some(worker) = self.shell_workers.remove(&pid)
                {
                    let _ = worker.join();
                }
                if self.commands.stopped.remove(&id) && !text.starts_with("stopped") {
                    text = format!("stopped\n{}", text.split_once('\n').map_or("", |(_, out)| out));
                }
                if let Some(ix) = self.tools.remove(&id) {
                    self.tool_ended(ix, !ok, &text);
                }
            }
            Ev::Post(p) => {
                if p.about.step.as_deref().is_some_and(|step| step.starts_with("done.")) && p.about.sha.is_some() {
                    self.load_project_check(false);
                }
                let report = hub::report_notice(&p);
                if self.project_control.as_ref().is_some_and(Control::watched) {
                    if let Some(task) = p.about.task.filter(|_| report) {
                        self.status_feed.task_notice(task);
                    }
                    if p.kind == "poll" {
                        self.status_feed.stale();
                    }
                }
                let task_post = (p.author == SYSTEM && p.kind == "task" && !p.mentions.is_empty()).then_some(p.id);
                self.posted(p);
                if let Some(id) = task_post {
                    self.hub.task_post_delivered(id);
                }
                if report {
                    self.hub.report_changed();
                }
            }
            Ev::Agent(i, e) => self.agent_event(i, e),
            Ev::Forwarded(name, card) => self.forwarded_card(&name, card),
            Ev::Report(wake) => self.send_report(wake),
            Ev::IdleTasks(ticket) => self.send_idle_tasks(ticket),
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
                    && above_floor(self.agents[i].context, self.agents[i].floor)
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

    fn selection_key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Esc {
            return self.layout.overlay_selection.get_mut().marked()
                || self.layout.input_selection.get_mut().marked()
                || self.layout.stream_selection.get_mut().marked();
        }
        if selection::recopy(key)
            && let Some(text) = self
                .layout
                .overlay_selection
                .get_mut()
                .text()
                .or_else(|| self.layout.input_selection.get_mut().text())
                .or_else(|| self.layout.stream_selection.get_mut().text())
        {
            self.layout.selection_clipboard.push(text);
            return true;
        }
        false
    }

    fn job_output_is_live(&self, key: &str, begun: Instant) -> bool {
        self.job_output_indices(key, begun).is_some()
    }

    fn job_output_indices(&self, key: &str, begun: Instant) -> Option<(usize, usize)> {
        self.job_readouts.get(key)?;
        let (name, id) = key.split_once('/')?;
        let member = self.agents.iter().position(|a| !a.removed && a.name == name)?;
        let job = self.agents[member].jobs.iter().position(|j| j.id == id && j.since == begun)?;
        Some((member, job))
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

    fn api_attempt(&mut self, i: usize, attempt: member_types::ApiAttempt) {
        use member_types::ApiAttempt;
        if matches!(attempt, ApiAttempt::Begin) {
            self.agents[i].api_attempt = Some(Instant::now());
            self.agents[i].api_wait = None;
            self.runs[i] = None;
            return;
        }
        if matches!(attempt, ApiAttempt::Discard(_)) {
            self.live_masks[i] = secrets::Stream::default();
            self.discard_thought(i);
            self.drop_prepared(i);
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
                    self.surface.discard_reply(entry.serial);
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

    pub(super) fn discard_thought(&mut self, i: usize) {
        let Some(row) = std::mem::take(&mut self.thoughts[i]).row else { return };
        self.discard_row(row);
    }

    fn discard_row(&mut self, row: usize) {
        let entry = &mut self.entries[row];
        entry.attempt = AttemptLine::Discarded;
        entry.text.clear();
        if self.sel == Some(row) {
            self.sel = None;
        }
        if self.detail.is_some_and(|(at, _)| at == row) {
            self.detail = None;
        }
    }

    fn thought_delta(&mut self, i: usize, name: &str, delta: String) {
        let safe = self.thoughts[i].mask.push_owned(delta);
        match self.thoughts[i].row {
            Some(row) => {
                self.entries[row].text.push_str(&safe);
                if self.tern && self.closes_tern_work_after(row) {
                    self.thought_to_end(i, name, row);
                }
            }
            None if !safe.trim().is_empty() => self.thoughts[i].row = Some(self.entry(name, Some(i), Kind::Thinking, safe, String::new())),
            None => {}
        }
    }

    /// A thought that streams on after Tern's work fold closed above would
    /// grow inside a "Worked" group whose time no longer runs: it goes on
    /// at the end, in the fold that is working now.
    fn thought_to_end(&mut self, i: usize, name: &str, row: usize) {
        let (text, since, attempt) = (std::mem::take(&mut self.entries[row].text), self.entries[row].since, self.entries[row].attempt);
        self.discard_row(row);
        let end = self.entry(name, Some(i), Kind::Thinking, text, String::new());
        self.entries[end].since = since;
        self.entries[end].attempt = attempt;
        self.thoughts[i].row = Some(end);
    }

    fn finish_thought(&mut self, i: usize, name: &str, text: String) {
        if self.agents[i].stopped || text.trim().is_empty() {
            self.discard_thought(i);
            return;
        }
        let thought = &mut self.thoughts[i];
        let text = thought.mask.replace(text);
        let row = match thought.row.take() {
            Some(row) => {
                self.entries[row].text = text;
                row
            }
            None => self.entry(name, Some(i), Kind::Thinking, text, String::new()),
        };
        self.finish_paced_reply(row);
    }

    pub(super) fn agent_event(&mut self, i: usize, e: AgentEvent) {
        self.agent_event_with_reply(i, e, None);
    }

    fn agent_event_with_reply(&mut self, i: usize, e: AgentEvent, server_answer: Option<mpsc::Sender<crate::mcp_tools::Approval>>) {
        if matches!(e, AgentEvent::Preview(member_types::Preview::Reset)) {
            self.discard_thought(i);
            self.drop_prepared(i);
            return;
        }
        if matches!(e, AgentEvent::Preview(_)) && self.agents[i].stopped {
            return;
        }
        if let AgentEvent::RequestState(state) = e {
            let a = &mut self.agents[i];
            if a.status == Status::Working && !a.stopped {
                a.request_state = Some((Instant::now(), state));
            }
            return;
        }
        if matches!(e, AgentEvent::Exited | AgentEvent::TurnEnd { .. }) && (self.agents[i].api_attempt.is_some() || self.agents[i].api_wait.is_some()) {
            self.api_attempt(i, member_types::ApiAttempt::Discard(None));
        }
        if matches!(e, AgentEvent::Exited | AgentEvent::LaunchFailed(_)) {
            self.member_jobs_exited(i);
        }
        // a status is its turn's alone: an end that shows none drops it
        if matches!(e, AgentEvent::Exited | AgentEvent::LaunchFailed(_)) || (matches!(e, AgentEvent::TurnEnd { .. }) && self.agents[i].resuming) {
            self.agents[i].fail_status = None;
        }
        let name = self.agents[i].name.clone();
        // a turn collab did not start, as Claude Code's own on a background
        // shell's end: it works, and what comes for it waits for the turn's end
        let a = &mut self.agents[i];
        let starts_turn =
            matches!(e, AgentEvent::Delta(_) | AgentEvent::Text(_) | AgentEvent::Thinking(_) | AgentEvent::Preview(_) | AgentEvent::ToolUse { .. });
        if a.status == Status::Idle && starts_turn {
            a.works();
            a.begin_turn();
            forget_suggestion(&mut self.ghosts, &name);
        }
        if matches!(a.status, Status::Working | Status::Asking) && (starts_turn || matches!(e, AgentEvent::ToolResult { .. })) {
            a.request_state = Some((Instant::now(), member_types::RequestState::Progress));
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
            AgentEvent::RequestRetry(text) => {
                self.discard_thought(i);
                self.drop_prepared(i);
                self.member_notice(i, format!("@{name}: {text}"), "member notice");
            }
            AgentEvent::Notice(text) => self.member_notice(i, format!("@{name}: {text}"), "warned"),
            AgentEvent::ApiAttempt(attempt) => self.api_attempt(i, attempt),
            AgentEvent::RequestState(_) => (),
            AgentEvent::Skills(skills) => self.agents[i].skills = Some(skills.into()),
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
                    self.command_reply(format!("@{name}'s context: {} of {} · {rows}", k(u.used), k(u.window)));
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
                if !self.agents[i].stopped {
                    self.finish_paced_reply(ix);
                }
                self.runs[i] = None;
            }
            // a thought between tool calls leaves their run whole
            AgentEvent::Thinking(t) => self.finish_thought(i, &name, t),
            AgentEvent::Preview(member_types::Preview::ThoughtDelta(d)) => self.thought_delta(i, &name, d),
            AgentEvent::Preview(member_types::Preview::Reset) => (),
            AgentEvent::Preview(member_types::Preview::Call { id, tool, path, lines, text }) => self.call_preview(i, id, tool, path, lines, text),
            AgentEvent::AskCall { request_id, call } => {
                self.ask_calls.insert(request_id, call);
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
            AgentEvent::ToolUse { id, name: tool, input } => self.member_tool_used(i, id, tool, input),
            AgentEvent::PatchRecorded { id, patch } => {
                if let Some(&ix) = self.tools.get(&id)
                    && self.entries[ix].agent == Some(i)
                {
                    self.entries[ix].patch = Some(patch);
                }
            }
            AgentEvent::ToolResult { id, is_error, text } => self.member_tool_result(i, name, id, is_error, text),
            // a plan goes to the group, not to a card: a member reviews it,
            // then the person approves it, and the member waits in plan mode
            AgentEvent::Ask { request_id, tool, input, .. } if tool == "ExitPlanMode" => {
                if self.hub.plan_turn_cancelled(&name) {
                    if let Err(e) = self.agents[i].refuse(&request_id, crate::runtime::hub::PLAN_TURN_CANCELLED) {
                        self.error(format!("could not answer @{name}: {e}"));
                    }
                    return;
                }
                // the plan itself, or the plan file Claude Code keeps it in
                let file = || input["planFilePath"].as_str().and_then(|p| std::fs::read_to_string(p).ok());
                let plan = input["plan"].as_str().map(str::to_owned).or_else(file).unwrap_or_default();
                let answer = match Some(plan.trim()).filter(|p| !p.is_empty()).map(|p| crate::runtime::server::plan(&self.hub, &name, p)) {
                    None => "collab found no plan in your ExitPlanMode: call it again with the plan".into(),
                    // only a plan posted waits for an approval
                    Some(Ok(a)) => {
                        self.agents[i].planning = true;
                        // in plan mode no move or MCP call allowed before runs
                        crate::runtime::grant::revoke(&self.hub.moves, &self.hub.personal_mcp, &name);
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
                // `task` waits for the plan's approval. Collab does not see
                // EnterPlanMode: a session not started in plan mode asks
                // only from it. One started in it stays there after the
                // approval: there a plan that waits refuses (#24032).
                AgentEvent::Ask { request_id, tool, .. }
                    if tool == "mcp__collab__task"
                        && !self.agents[i].stopped
                        && (self.agents[i].mode(&self.opts) != "plan" || self.agents[i].planning || self.hub.read(|s| s.planning(&name)).unwrap_or(true)) =>
                {
                    if let Err(e) = self.agents[i].refuse(&request_id, &format!("`task` {}", crate::runtime::server::IN_PLAN_MODE)) {
                        self.error(format!("could not answer @{name}: {e}"));
                    }
                }
                AgentEvent::Ask { request_id, tool, input, .. } if !self.agents[i].stopped && self.agents[i].mode(&self.opts) == "plan" => {
                    let a = &mut self.agents[i];
                    let answered = match tool.strip_prefix("mcp__collab__") {
                        Some(own @ ("ready" | "restart")) => a.refuse(&request_id, &format!("`{own}` {}", crate::runtime::server::IN_PLAN_MODE)),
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
                self.member_approval_request(i, name, event, server_answer);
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
                if a.floor_due {
                    (a.floor, a.floor_due) = (Some(tokens), false);
                }
                // a reply that only read the cache keeps it as long again
                let ttl = if a.harness.features().records_requests { ttl } else { ttl.or(a.cache.map(|c| c.1)) };
                a.cache = ttl.map(|ttl| (Instant::now(), ttl));
                // an OpenAI member's request is kept before its context
                // comes: its session's count goes on in the turn too
                self.tokens(i);
            }
            AgentEvent::Window(window) => self.agents[i].window = window,
            AgentEvent::FailStatus(status) => self.agents[i].fail_status = Some(status),
            AgentEvent::SteerTaken(post) | AgentEvent::SteerCancelled(post) => {
                self.agents[i].steering.retain(|id| *id != post);
                self.agents[i].queue.retain(|(id, _)| *id != post);
                self.agents[i].asked.retain(|(id, _)| *id != post);
            }
            AgentEvent::SteerReturned(post) => self.agents[i].steering.retain(|id| *id != post),
            AgentEvent::SteerContinues => self.agents[i].steer_continues = true,
            AgentEvent::SteerDrained => {
                let a = &mut self.agents[i];
                if a.status == Status::Working {
                    a.status = Status::Idle;
                    a.since = None;
                    a.stopped = false;
                    self.flush_member(i);
                }
            }
            AgentEvent::SteerRefused(generation) => {
                if let Err(e) = self.agents[i].interrupt_steer(generation) {
                    self.error(format!("Could not interrupt @{name}: {e}"));
                }
            }
            AgentEvent::SteerStopAgain => {
                if let Err(e) = self.agents[i].interrupt() {
                    self.error(format!("Could not interrupt @{name}: {e}"));
                }
            }
            AgentEvent::TurnEnd { is_error, cost, window, error, retry } => self.member_turn_end(i, name, is_error, cost, window, (error, retry)),
            // silent in Claude Code's output otherwise: the person sees why
            // a member may have forgotten something
            // what it does, from the compaction's start, until it ends: also
            // before its turn's first request
            AgentEvent::Compacting(on) => {
                let a = &mut self.agents[i];
                (a.doing, a.doing_since) = if on { (Some(wake::COMPACTING.into()), Some(Instant::now())) } else { (None, None) };
            }
            // collab's own compaction waits for a turn that can take it
            AgentEvent::CompactUnavailable => {
                self.agents[i].skip_compaction();
                if !self.agents[i].compact_auto {
                    self.command_reply(format!("@{name}'s Antigravity session did not advertise /compact. Try again after its next turn."));
                }
                self.flush_member(i);
            }
            // a compaction's resend stays "compacting"
            AgentEvent::Resending(on) => {
                let a = &mut self.agents[i];
                if a.doing_since.is_none() || a.doing.as_deref() == Some(wake::RESENDING) {
                    (a.doing, a.doing_since) = if on { (Some(wake::RESENDING.into()), Some(Instant::now())) } else { (None, None) };
                }
            }
            AgentEvent::Compacted { auto, before, after, summary } => self.member_compacted(i, name, auto, before, after, summary),
            AgentEvent::CompactedTools(tools) => self.info(format!("@{name}'s compaction added tools: {}", tools.join(", "))),
            AgentEvent::Jobs(now) => self.update_live_jobs(i, now.into_iter().map(|(id, label)| (id, label, None)), None),
            AgentEvent::NativeJobs(now) => self.update_native_jobs(i, now, None),
            AgentEvent::JobFinished { id, result, jobs } => self.update_native_jobs(i, jobs, Some((id, result))),
            // a native member's job ended: idle, collab starts its turn for
            // it; working, its next request or its turn's end takes it
            AgentEvent::JobEnded => {
                self.agents[i].jobs_due = true;
                if !self.waiting
                    && !self.paused
                    && let Err(e) = self.agents[i].wake_jobs()
                {
                    self.error(format!("could not reach @{name}: {e}"));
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
                let collab = |n: &member_types::Init| n.servers.iter().find(|(s, _)| s == "collab").map(|(_, st)| st.clone());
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
                    a.queue.push((0, format!("The rewind could not restore your history.\n{}", wake::NEWCOMER)));
                } else {
                    a.queue.push((0, wake::NEWCOMER.into()));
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
                self.error(format!("collab could not record {n} OpenAI request{s} of @{name}: {why}. Usage and task cost do not include {them}."));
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
            e @ (AgentEvent::Exited | AgentEvent::LaunchFailed(_)) => self.member_process_exited(i, name, e),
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
            if let Some(call) = self.ask_calls.remove(&req.request_id)
                && state == AskState::Denied
            {
                self.denied.insert(call);
            }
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
        let keep_commands = if allow && always && req.group_commands { permissions::allow_antigravity_commands(&self.paths) } else { Ok(()) };
        let always = always && !req.group_commands;
        let rules = if allow && always { permissions::allow_rules(&req.suggestions) } else { Vec::new() };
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
            && let Err(e) = permissions::keep_allowed(&self.paths, &rules)
        {
            self.error(format!("could not keep the rule: {e}"));
        }
        if let Err(e) = keep_commands {
            self.error(format!("could not keep Antigravity command approval: {e}"));
        }
        self.settle(ix, if allow { AskState::Allowed } else { AskState::Denied });
    }
}
