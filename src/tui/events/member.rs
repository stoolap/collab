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

//! Member events that update a tool, approval, turn, or process.

use super::*;

impl App {
    pub(super) fn member_tool_used(&mut self, i: usize, id: String, tool: String, input: Value) {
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

    pub(super) fn member_tool_result(&mut self, i: usize, name: String, id: String, is_error: bool, text: String) {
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
        if let Some((job, out)) = text.strip_prefix("Command running in background with ID: ").and_then(|t| t.split_once(". Output is being written to: "))
            && let Some(j) = self.agents[i].jobs.iter_mut().find(|j| j.id == job)
        {
            let r = format!("{name}/{job}");
            let path = std::path::Path::new(out.split(". ").next().unwrap_or(out).trim_end_matches('.'));
            let begun = j.since;
            let entry = self.tools.get(&id).map(|&ix| &self.entries[ix]);
            let input = entry.and_then(|e| serde_json::from_str::<Value>(&e.detail).ok());
            let command = entry.and_then(|e| e.text.strip_prefix("Bash ")).map(|heading| input.as_ref().and_then(|v| v["command"].as_str()).unwrap_or(heading));
            let (runner, source) = command.map_or((false, None), |command| job_output::classify(command, path));
            j.show_progress = runner;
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

    pub(super) fn member_approval_request(
        &mut self,
        i: usize,
        name: String,
        event: AgentEvent,
        server_answer: Option<mpsc::Sender<crate::mcp_tools::Approval>>,
    ) {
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
        self.entries[ix].ask =
            Some(AskReq { request_id, input, suggestions, group_commands, rule: None, mcp: target.is_some(), mcp_warning, server_answer, row, always: false });
        self.asks.push_back(ix);
        self.agents[i].status = Status::Asking;
        self.bell();
    }

    pub(super) fn member_turn_end(
        &mut self,
        i: usize,
        name: String,
        is_error: bool,
        cost: Option<f64>,
        window: u64,
        (error, retry): (String, agents::TurnRetry),
    ) {
        let safe = self.live_masks[i].finish();
        self.append_delta(i, &name, safe);
        self.surface.member_failures.remove(&i);
        // the status the provider gave the turn's last request, if any
        let code = self.agents[i].fail_status.take();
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
            self.entries[ix].code = code;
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

    pub(super) fn member_compacted(&mut self, i: usize, name: String, auto: bool, before: u64, after: u64, summary: Option<String>) {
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
        if let Some(summary) = summary {
            self.set_compaction_summary(ix, &summary);
        }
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

    pub(in crate::tui) fn set_compaction_summary(&mut self, ix: usize, summary: &str) {
        let summary = summary.trim();
        if !self.tern || summary.is_empty() {
            return;
        }
        const LIMIT: usize = 8 * 1024;
        let mut text = secrets::mask(summary);
        let truncated = text.len() > LIMIT;
        if truncated {
            text.truncate(text.floor_char_boundary(LIMIT));
        }
        // Tern Markdown may load local or remote images. Do not resolve
        // resources in a provider's summary just because the person opens it.
        let plain = text.contains("![")
            || text.match_indices('<').any(|(at, _)| {
                let tail = &text[at + 1..];
                ["img", "picture", "source"].iter().any(|tag| tail.get(..tag.len()).is_some_and(|s| s.eq_ignore_ascii_case(tag)))
            });
        self.entries[ix].compaction = Some(Box::new(CompactionSummary { text: text.into_boxed_str(), open: false, truncated, plain }));
    }

    pub(super) fn member_process_exited(&mut self, i: usize, name: String, e: AgentEvent) {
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
