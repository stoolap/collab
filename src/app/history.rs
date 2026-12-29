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

//! The stream's entries: adding and trimming them, notices, and the stream kept and replayed.

use super::*;

pub(super) mod inbox;
pub(super) use inbox::InboxHistory;

pub(crate) const USES_TOPIC: &str = "uses";

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct CommandUse {
    pub(crate) used: Vec<(String, i64)>,
    pub(crate) never: Vec<String>,
}

impl CommandUse {
    pub(crate) const RANKED: usize = 10;

    pub(crate) fn from_entry(entry: &Entry) -> Option<Self> {
        (entry.kind == Kind::Info && entry.topic == USES_TOPIC).then(|| serde_json::from_str(&entry.detail).ok()).flatten()
    }

    pub(crate) fn ranked(&self) -> &[(String, i64)] {
        &self.used[..self.used.len().min(Self::RANKED)]
    }

    pub(crate) fn share(&self, count: i64) -> f64 {
        let peak = self.used.first().map_or(1, |(_, n)| (*n).max(1));
        (count as f64 / peak as f64).clamp(0.0, 1.0)
    }

    pub(crate) fn count_width(&self) -> usize {
        self.used.first().map_or(1, |(_, n)| n.to_string().len())
    }
}

impl App {
    fn push(&mut self, mut e: Entry) -> usize {
        // no key on screen; the person's own message keeps its detail, which
        // taking it back puts in the composer again
        e.text = secrets::mask(&e.text);
        if e.kind != Kind::Mine {
            e.detail = secrets::mask(&e.detail);
        }
        // drop the oldest half
        if !e.inbox_only && self.entries.len().saturating_sub(self.inbox_history.restored) >= MAX_ENTRIES {
            self.trim_stream();
        }
        self.inbox_history.restored += usize::from(e.inbox_only);
        e.serial = self.next_entry_serial;
        self.next_entry_serial += 1;
        self.entries.push(e);
        self.entries.len() - 1
    }

    /// Drops the oldest `n` entries, but never a pending ask or what follows
    /// it: its member waits on it; indexes held elsewhere move down with them.
    pub(super) fn drop_oldest(&mut self, n: usize) {
        let cut = self.asks.iter().copied().fold(n, usize::min);
        if cut > 0 {
            self.entries.drain(..cut);
            self.move_entry_indexes(|i| i.checked_sub(cut));
        }
    }

    /// Keep pending asks, unread failures and the latest personal command in stream order.
    fn trim_stream(&mut self) {
        let drop = MAX_ENTRIES / 2;
        let failures = || self.surface.unseen_failures.values().map(|&(i, _)| i);
        let open = self.open_question_ids().next().is_some();
        if !open && self.asks.front().is_none_or(|&i| i >= drop) && self.latest_shell.is_none_or(|i| i >= drop) && failures().all(|i| i >= drop) {
            self.drop_oldest(drop);
            return;
        }
        let mut kept: Vec<_> = self.asks.iter().copied().chain(failures()).chain(self.latest_shell).collect();
        if open {
            kept.extend(self.entries.iter().enumerate().filter_map(|(i, e)| self.open_question(e.post).is_some().then_some(i)));
        }
        kept.sort_unstable();
        kept.dedup();
        let mut cut = drop;
        kept.retain(|&i| {
            if i >= cut {
                return false;
            }
            cut += 1;
            true
        });
        // Move the protected cards to the prefix, then drain the rest of it.
        for (to, &from) in kept.iter().enumerate() {
            if self.open_question(self.entries[from].post).is_some() && !self.entries[from].inbox_only {
                self.entries[from].inbox_only = true;
                self.inbox_history.restored += 1;
            }
            self.entries.swap(to, from);
        }
        cut = cut.min(self.entries.len());
        self.entries.drain(kept.len()..cut);
        self.move_entry_indexes(|i| if i >= cut { Some(i - drop) } else { kept.binary_search(&i).ok() });
    }

    fn move_entry_indexes(&mut self, moved: impl Fn(usize) -> Option<usize>) {
        if self.inbox_history.restored != 0 {
            self.inbox_history.restored = self.entries.iter().filter(|e| e.inbox_only).count();
            if !self.inbox_history.unread.is_empty() {
                let present: HashSet<_> = self.entries.iter().filter(|e| e.inbox_only).map(|e| e.post).collect();
                self.inbox_history.unread.retain(|post| present.contains(post));
            }
        }
        self.entry_revision = self.entry_revision.wrapping_add(1);
        let keep = |i: &mut usize| {
            moved(*i).is_some_and(|to| {
                *i = to;
                true
            })
        };
        self.tools.retain(|_, i| keep(i));
        self.unread.retain_mut(keep);
        self.surface.unseen_failures.retain(|_, (i, _)| keep(i));
        self.opened.retain_mut(keep);
        self.asks.retain_mut(keep);
        self.latest_shell = self.latest_shell.and_then(&moved);
        for t in &mut self.turns {
            t.1 = t.1.and_then(&moved);
        }
        for r in self.runs.iter_mut().chain(&mut self.live) {
            *r = r.and_then(&moved);
        }
        for thought in &mut self.thoughts {
            thought.row = thought.row.and_then(&moved);
        }
        self.sel = self.sel.and_then(&moved);
        self.reading = self.reading.and_then(&moved);
        self.detail = self.detail.and_then(|(i, scroll)| Some((moved(i)?, scroll)));
        self.plan = self.plan.take().and_then(|(i, notes)| Some((moved(i)?, notes)));
        if matches!(self.panel, Some((Panel::Plan, _))) && self.plan.is_none() {
            self.close_review_panel();
        }
    }

    pub(super) fn entry(&mut self, who: &str, agent: Option<usize>, kind: Kind, text: String, detail: String) -> usize {
        self.entry_in(who, agent, kind, text, detail, false)
    }

    fn entry_in(&mut self, who: &str, agent: Option<usize>, kind: Kind, text: String, detail: String, inbox_only: bool) -> usize {
        let attempt =
            if matches!(kind, Kind::Text | Kind::Thinking | Kind::Tool(_)) && agent.and_then(|i| self.agents.get(i)).is_some_and(|a| a.api_attempt.is_some()) {
                AttemptLine::Pending
            } else {
                AttemptLine::Kept
            };
        self.push(Entry {
            serial: 0,
            at: now(),
            who: who.to_owned(),
            agent,
            kind,
            text,
            wide_table: Default::default(),
            detail,
            tool_style: None,
            compaction: None,
            ask: None,
            fold: false,
            hidden: false,
            inbox_only,
            attempt,
            run: 0,
            diff: Vec::new(),
            patch: None,
            since: Instant::now(),
            topic: String::new(),
            about: About::default(),
            took: None,
            remote_start: None,
            post: 0,
            tests: None,
            diffs: Vec::new(),
            ci: None,
            diags: None,
            matches: None,
            sub: None,
            bg: None,
            call: String::new(),
            under: String::new(),
            to: Vec::new(),
            code: None,
            preparing: None,
            live_code: None,
        })
    }

    /// What a member's turn did, once it ends: how long, the tokens and
    /// spend it used when known, how many tool calls, the files it changed;
    /// no success receipt without a kept tool step. Its detail holds
    /// the numbers, then the files, a line each, for tern; `verb` how it
    /// ended: finished, stopped or failed.
    pub(super) fn turn_receipt(&mut self, i: usize, since: Instant, verb: &str) {
        let finished = verb == "finished";
        let (mut calls, mut said) = (0, false);
        let mut files: Vec<&str> = Vec::new();
        for e in
            self.entries.iter().rev().take_while(|e| e.since >= since).filter(|e| e.agent == Some(i) && e.under.is_empty() && e.attempt == AttemptLine::Kept)
        {
            if !finished && e.kind == Kind::Text {
                said = true;
            }
            let tool = if finished { e.is_tool_step() } else { matches!(e.kind, Kind::Tool(_)) };
            // a call stopped while it was written never ran
            if !tool || e.preparing.is_some() {
                continue;
            }
            calls += 1;
            let (tool, rest) = e.text.split_once(' ').unwrap_or((&e.text, ""));
            let file = rest.split("  +").next().unwrap_or_default();
            if matches!(tool, "Edit" | "MultiEdit" | "Write" | "NotebookEdit") && !file.is_empty() && !files.contains(&file) {
                files.push(file);
            }
        }
        if calls == 0 && !said {
            return;
        }
        let a = &self.agents[i];
        let features = a.harness.features();
        // a member that records its requests: its turn's own, after the
        // last counted as it began; unknown when they cannot be read
        let requests = features.records_requests.then(|| {
            let after = a.turn_from.1;
            a.session.as_deref().and_then(|session| self.hub.read(|s| s.turn_requests(session, after)).ok()).unwrap_or_default()
        });
        let price_unknown = a.price_unknown();
        let (tokens, spent) = a.turn_used(features.plan_price.is_none() && features.billing != harness::Billing::Quota && !price_unknown, requests);
        use std::fmt::Write as _;
        let mut numbers = elapsed(since.elapsed());
        if let Some(n) = tokens {
            let _ = write!(numbers, " · {} tok", spend::short_count(n));
        }
        if let Some(s) = spent {
            let _ = write!(numbers, " · ${s:.2}");
        } else if price_unknown {
            let _ = write!(numbers, " · {}", spend::PRICE_UNKNOWN);
        }
        if calls > 0 {
            let _ = write!(numbers, " · {calls} tool call{}", if calls == 1 { "" } else { "s" });
        }
        let changed = if files.is_empty() {
            String::new()
        } else {
            format!("changed {}", files.iter().rev().map(|f| f.rsplit('/').next().unwrap_or(f)).collect::<Vec<_>>().join(", "))
        };
        let name = self.agents[i].name.clone();
        let label = if finished { TURN_ENDED } else { verb };
        let text = [format!("@{name} {label} · {numbers}"), changed.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let ix = self.entry(&name, Some(i), Kind::Info, text, format!("{numbers}\n{changed}"));
        self.entries[ix].topic = if finished { "receipt".into() } else { format!("receipt {verb}") };
    }

    pub(super) fn info(&mut self, text: String) {
        self.entry("collab", None, Kind::Info, text, String::new());
    }

    pub(super) fn command_reply(&mut self, text: String) {
        let ix = self.entry("collab", None, Kind::Info, text, String::new());
        self.entries[ix].topic = "command-reply".into();
    }

    /// The Spend sheet's days, read as collab starts.
    pub(super) fn read_days(&mut self) {
        match self.hub.write(|s| s.days(DAYS)) {
            Ok(days) => {
                let today = chrono::Local::now().date_naive();
                self.days = days.into_iter().enumerate().map(|(i, d)| (today - chrono::Days::new((DAYS - 1 - i) as u64), d)).collect();
            }
            Err(e) => crate::log!("collab: the days' spend: {e}"),
        }
    }

    /// Counts one use of a command or button of the person's.
    pub(crate) fn used(&self, name: &str) {
        if let Err(e) = self.hub.write(|s| s.used(name)) {
            crate::log!("collab: counting {name}: {e}");
        }
    }

    /// /uses: what the person used, the most first, then the commands
    /// never used.
    pub(super) fn uses(&mut self) {
        let mut used = match self.hub.write(|s| s.uses()) {
            Ok(u) => u,
            Err(e) => return self.error(format!("database error: {e}")),
        };
        let commands = || COMMANDS.iter().filter_map(|(c, _)| c.split(' ').next());
        let rank = |name: &str| commands().position(|c| c == name).unwrap_or(usize::MAX);
        used.sort_by(|(a, na), (b, nb)| nb.cmp(na).then_with(|| rank(a).cmp(&rank(b))).then_with(|| a.cmp(b)));
        let never = commands().filter(|c| !used.iter().any(|(name, _)| name == c)).map(str::to_owned).collect();
        let report = CommandUse { used, never };
        let plain = report.used.iter().map(|(name, n)| format!("{name} {n}")).collect::<Vec<_>>().join(" · ");
        let text = format!("Used: {plain}\nNever used: {}", report.never.join(", "));
        let detail = match serde_json::to_string(&report) {
            Ok(detail) => detail,
            Err(e) => {
                crate::log!("collab: encoding command use: {e}");
                return self.info(text);
            }
        };
        let ix = self.entry(SYSTEM, None, Kind::Info, text, detail);
        self.entries[ix].topic = USES_TOPIC.into();
    }

    /// A notice of collab's own release, as omp's: "update", a newer one
    /// installed; "news", the first start on one, its notes the detail.
    pub(super) fn update_notice(&mut self, topic: &str, text: String, detail: String) {
        let ix = self.entry("collab", None, Kind::Info, text, detail);
        self.entries[ix].topic = topic.into();
    }

    /// The release the background update installed, said once in the stream.
    pub(crate) fn announce_update(&mut self) {
        if let Some(v) = crate::update::announce() {
            self.update_notice("update", format!("Update installed · collab {} is ready: /restart to use it", crate::update::shown(v)), String::new());
        }
    }

    pub(super) fn bell(&self) {
        // a desktop project has no terminal to ring
        if self.preview.quiet || self.terminal_title.is_none() {
            return;
        }
        let mut out = io::stdout();
        let _ = out.write_all(b"\x07");
        let _ = out.flush();
    }

    pub(super) fn error(&mut self, text: String) {
        self.entry("collab", None, Kind::Error, text, String::new());
    }

    /// The group check's look at the rules file: an error line when it
    /// cannot be read, as every member's call is refused then, and one for
    /// each line it ignores; an info line when it can be read again. Each
    /// is said once, while what is wrong stays the same.
    pub(crate) fn check_rules(&mut self) {
        let path = self.paths.data.join(crate::rules::FILE);
        let now = crate::rules::read(&self.paths.data)
            .map(|rules| {
                let ignored = crate::rules::ignored(&rules).into_iter();
                ignored.map(|n| format!("collab ignores line {n} of its rules file {}: it needs two | marks.", path.display())).collect()
            })
            .map_err(|why| {
                format!(
                    "collab could not read its rules file {}: {why}. collab refuses every tool call of every member until it can read this file.",
                    path.display()
                )
            });
        if now == self.rules_said {
            return;
        }
        let new: Vec<String> = match (&now, &self.rules_said) {
            (Err(why), _) => vec![why.clone()],
            (Ok(lines), Ok(said)) => lines.iter().filter(|l| !said.contains(l)).cloned().collect(),
            (Ok(lines), Err(_)) => {
                self.info("collab reads its rules file again.".into());
                lines.clone()
            }
        };
        for line in new {
            self.error(line);
        }
        self.rules_said = now;
    }

    /// The last posts before this start, then a rule where it begins: a
    /// restart keeps what was said in sight. False when there
    /// was nothing before.
    pub(super) fn replay(&mut self) -> bool {
        self.inbox_history.restored = self.entries.iter().filter(|e| e.inbox_only).count();
        // ↑ walks what was sent before it too
        if let Some(sent) = std::fs::read_to_string(self.paths.data.join(SENT_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()) {
            self.sent = sent;
        }
        // the stream as the last collab left it, the members' work too;
        // none is posted while no collab runs, so its posts
        // are all there are
        let kept = self.paths.data.join(STREAM_FILE).exists();
        let restored = self.restore();
        self.refresh_open_questions();
        if !restored {
            // kept empty: it was cleared, so it starts at the welcome
            if kept {
                if self.inbox_history.after > 0 {
                    self.restore_inbox(&[]);
                    self.restore_plan_states();
                }
                self.restore_open_questions();
                self.prune_inbox_unread();
                return false;
            }
            let mut recent = Vec::new();
            if let Err(e) = self.hub.write(|s| s.recent(REPLAY, &mut recent)) {
                crate::log!("collab: the posts before: {e}");
            }
            if recent.is_empty() {
                return false;
            }
            for p in recent {
                self.replayed(p);
            }
        }
        // what waits for the person's decision stays in My messages, though
        // the kept stream or the replay no longer holds its post
        let mut waiting = Vec::new();
        if let Err(e) = self.hub.write(|s| s.waiting_for(&self.opts.human, &mut waiting)) {
            crate::log!("collab: the posts that wait for a decision: {e}");
        }
        waiting.retain(|p| p.id > self.inbox_history.after);
        let waiting_ids: Vec<_> = waiting.iter().map(|p| p.id).chain(self.open_question_ids()).collect();
        for p in waiting {
            if !self.entries.iter().any(|e| e.post == p.id) {
                self.replayed(p);
            }
        }
        self.restore_inbox(&waiting_ids);
        self.restore_open_questions();
        self.restore_plan_states();
        self.prune_inbox_unread();
        self.recap_replayed();
        let ix = self.entry(SYSTEM, None, Kind::Info, "collab started again".into(), String::new());
        self.entries[ix].topic = "restarted".into();
        true
    }

    fn restore_plan_states(&mut self) {
        // A kept stream restores the plan and notice without replaying the
        // notice. Load the verdict state once, not while drawing a card.
        let mut approved = Vec::new();
        let mut replaced = Vec::new();
        if let Err(e) = self.hub.write(|s| {
            for entry in self.entries.iter_mut().filter(|e| is_plan(e)) {
                use crate::store::PlanStep;
                if let Some(step) = s.plan_step(entry.post)? {
                    if matches!(step, PlanStep::Replaced(_) | PlanStep::Cancelled) {
                        replaced.push((entry.post, step));
                        continue;
                    }
                    if step.can_cancel() {
                        self.review.cancellable_plans.insert(entry.post);
                    }
                    if step == PlanStep::Review {
                        continue;
                    }
                    let waiting = step == PlanStep::User;
                    self.review.formal_plans.insert(entry.post, waiting);
                    if matches!(step, PlanStep::Approved | PlanStep::Back) {
                        self.review.plan_verdicts.insert(entry.post, step == PlanStep::Approved);
                    }
                    if waiting {
                        entry.kind = Kind::Post { to_me: true };
                    } else if step == PlanStep::Approved {
                        approved.push(entry.post);
                    }
                }
            }
            Ok::<_, stoolap::Error>(())
        }) {
            crate::log!("collab: could not restore the plans: {e}");
        }
        for post in approved {
            self.read_plan_verdict(post);
        }
        for (post, step) in replaced {
            self.show_closed_plan(post, step);
        }
    }

    /// Keeps the stream's last KEPT entries, and what the person sent, for
    /// the next start.
    pub(crate) fn keep(&self) -> io::Result<()> {
        std::fs::write(self.paths.data.join(SENT_FILE), serde_json::to_string(&self.sent)?)?;
        let mut out = String::new();
        // a subagent's steps go with its sheet
        // nor a thought or a call the member still writes
        let kept = |(i, e): &(usize, &Entry)| {
            !e.inbox_only
                && e.under.is_empty()
                && e.attempt == AttemptLine::Kept
                && e.preparing.is_none()
                && !e.agent.is_some_and(|a| self.thoughts[a].row == Some(*i))
        };
        // a call hidden only by a card that is not kept shows again
        let shown = self.shown_without_prepared();
        let from = self.entries.iter().enumerate().rev().filter(kept).nth(KEPT - 1).map_or(0, |(i, _)| i);
        let inbox = self.kept_inbox(from);
        if inbox.after > 0 || !inbox.unread.is_empty() {
            out.push_str(&serde_json::to_string(&inbox)?);
            out.push('\n');
        }
        for (i, e) in self.entries.iter().enumerate().skip(from).filter(kept) {
            let kept = Kept {
                at: e.at.clone(),
                who: e.who.clone(),
                agent: e.agent.map(|i| self.agents[i].name.clone()),
                kind: if e.kind == Kind::Tool(ToolState::Interrupted) { Kind::Tool(ToolState::Running) } else { e.kind },
                text: e.text.clone(),
                detail: e.detail.clone(),
                fold: e.fold,
                hidden: e.hidden && !shown.contains(&i),
                run: e.run,
                diff: e.diff.clone(),
                patch: e.patch.clone(),
                topic: e.topic.clone(),
                // A provider's wait is observed only on the live stream.
                took: if e.remote_start.is_none() { e.took } else { None },
                post: e.post,
                about: e.about.clone(),
                unread: self.unread.contains(&i),
                code: e.code,
            };
            out.push_str(&serde_json::to_string(&kept)?);
            out.push('\n');
        }
        std::fs::write(self.paths.data.join(STREAM_FILE), out)
    }

    /// The stream a last collab kept, if any, as it was but nothing live:
    /// an ask unanswered is withdrawn, a call still running was interrupted.
    pub(super) fn restore(&mut self) -> bool {
        let file = self.paths.data.join(STREAM_FILE);
        let Ok(text) = std::fs::read_to_string(&file) else { return false };
        let _ = std::fs::remove_file(&file);
        let mut any = false;
        let mut lines = text.lines().peekable();
        if let Some(inbox) = lines.peek().and_then(|l| serde_json::from_str::<InboxHistory>(l).ok()) {
            self.inbox_history = inbox;
            lines.next();
        }
        for mut k in lines.filter_map(|l| serde_json::from_str::<Kept>(l).ok()) {
            // a start's own lines come again with this one, not once per
            // restart; what /clear said was for then
            if k.who == SYSTEM && k.kind == Kind::Info && (matches!(k.topic.as_str(), "restarted" | "cleared") || k.text.starts_with("collab for ")) {
                continue;
            }
            let kind = match k.kind {
                Kind::Ask(AskState::Pending) => Kind::Ask(AskState::Withdrawn),
                Kind::Tool(ToolState::Running) => Kind::Tool(ToolState::Interrupted),
                kind => kind,
            };
            let agent = k.agent.and_then(|n| agents::find(&self.agents, &n));
            // whom a post reached ("→ after their turn: @bob"), a line collab
            // no longer adds: a stream kept with it shows the post without
            if k.post > 0
                && let Some(n) = k.text.rfind("\n→ ")
                && !k.text[n + 1..].contains('\n')
                && (k.text[n + 5..].starts_with('@') || k.text[n + 5..].starts_with("after "))
            {
                k.text.truncate(n);
            }
            let out = shell_output(&k.text, &k.detail);
            let tests = out.and_then(testrun::TestRun::read);
            let diffs = out.map(gitdiff::read).unwrap_or_default();
            let ci = out.filter(|_| k.text.contains("gh ")).and_then(ci::read);
            let diags = out.filter(|_| k.text.contains("cargo ")).and_then(diags::read);
            let matches = out.filter(|_| k.text.strip_prefix("Bash ").is_some_and(matches::search)).and_then(matches::Matches::read);
            let call_input = || k.detail.split("\n\n── result ──\n").next().and_then(|i| serde_json::from_str::<Value>(i).ok());
            let is_tool = matches!(kind, Kind::Tool(_));
            // Antigravity shows only ToolName for a Collab call. Recover its server from the saved input.
            let tool_style = (is_tool && !k.text.contains(char::is_whitespace))
                .then(call_input)
                .flatten()
                .filter(|input| input["ServerName"] == "collab" && input["ToolName"].as_str() == Some(k.text.as_str()))
                .map(|input| agents::ToolStyle::for_call("call_mcp_tool", &input));
            // a subagent's type, from its call's input
            let sub = (is_tool && (k.text.starts_with("Agent ") || k.text.starts_with("Task ")))
                .then(call_input)
                .flatten()
                .map(|i| (i["subagent_type"].as_str().unwrap_or_default().to_owned(), String::new()));
            // a member's plan, as its last TodoWrite left it
            if let Some(a) = agent.filter(|_| k.text.starts_with("TodoWrite"))
                && let Some(input) = call_input()
            {
                self.agents[a].plan = agents::plan(&input);
            }
            if matches!(kind, Kind::Post { .. } | Kind::Text | Kind::Notice | Kind::Thinking) {
                k.text = crate::text::citations::strip_owned(k.text);
                k.detail = crate::text::citations::strip_owned(k.detail);
            }
            let ix = self.push(Entry {
                serial: 0,
                at: k.at,
                who: k.who,
                agent,
                kind,
                text: k.text,
                wide_table: Default::default(),
                detail: k.detail,
                tool_style,
                compaction: None,
                ask: None,
                fold: k.fold,
                hidden: k.hidden,
                inbox_only: false,
                attempt: AttemptLine::Kept,
                run: k.run,
                diff: k.diff,
                patch: k.patch,
                since: Instant::now(),
                topic: k.topic,
                about: k.about,
                took: k.took,
                remote_start: None,
                post: k.post,
                tests,
                diffs,
                ci,
                diags,
                matches,
                sub,
                bg: None,
                call: String::new(),
                under: String::new(),
                to: Vec::new(),
                code: k.code,
                preparing: None,
                live_code: None,
            });
            if self.entries[ix].kind == Kind::Mine {
                self.entries[ix].to = self.addressed(&self.entries[ix].text);
            }
            if k.unread {
                self.unread.push(ix);
            }
            if self.entries[ix].who == SYSTEM && kind == Kind::Notice {
                if let Some((id, title)) = tsp::task_named(&self.entries[ix].text).filter(|_| matches!(self.entries[ix].topic.as_str(), "task" | "claim")) {
                    self.titles.insert(id, title.to_owned());
                }
                self.answered(ix);
            }
            any = true;
        }
        if let Some(entry) = self.entries.last() {
            self.surface.tape_restored_through(entry.serial);
        }
        any
    }

    /// A post from before this start, as `posted` shows it but with nothing
    /// done again: no bell, not unread, no merge, restart or wake.
    pub(super) fn replayed(&mut self, p: crate::store::Recent) {
        self.restore_post(p, None);
    }

    fn restore_post(&mut self, p: crate::store::Recent, inbox: Option<bool>) {
        let ix = self.restore_post_entry(p, inbox);
        if self.entries[ix].kind == Kind::Notice {
            let e = &self.entries[ix];
            if (e.topic == "task" || e.topic == "claim")
                && let Some((id, title)) = tsp::task_named(&e.text)
            {
                self.titles.insert(id, title.to_owned());
            }
            self.answered(ix);
            let (body, about) = (self.entries[ix].text.clone(), self.entries[ix].about.clone());
            self.plan_waits(&body, &about);
        }
    }

    fn restore_post_entry(&mut self, p: crate::store::Recent, inbox: Option<bool>) -> usize {
        let human = self.opts.human.clone();
        let kind = if p.author == human {
            Kind::Mine
        } else if p.author == SYSTEM {
            Kind::Notice
        } else if let Some(to_me) = inbox {
            Kind::Post { to_me }
        } else {
            let mut to_me = false;
            hub::for_each_addressed(&p.body, |m| to_me |= m == human || m == "all");
            Kind::Post { to_me: to_me || self.answers_mine(&p.author, &p.body) }
        };
        let body = if kind == Kind::Mine { p.body } else { crate::text::citations::strip_owned(p.body) };
        let text = match kind {
            Kind::Post { .. } => format!("[{}] {body}", p.kind),
            _ => body.clone(),
        };
        let ix = self.entry_in(&p.author, None, kind, text, body, inbox.is_some());
        if kind == Kind::Mine {
            self.entries[ix].to = self.addressed(&self.entries[ix].detail);
        }
        let e = &mut self.entries[ix];
        e.post = p.id;
        if let Some(at) = p.at {
            e.at = at.with_timezone(&chrono::Local).format("%H:%M").to_string();
        }
        if p.author == SYSTEM {
            e.topic = p.kind;
        }
        e.about = p.about;
        ix
    }
}
