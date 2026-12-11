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

impl App {
    fn push(&mut self, mut e: Entry) -> usize {
        // no key on screen; the person's own message keeps its detail, which
        // taking it back puts in the composer again
        e.text = secrets::mask(&e.text);
        if e.kind != Kind::Mine {
            e.detail = secrets::mask(&e.detail);
        }
        // drop the oldest half
        if self.entries.len() >= MAX_ENTRIES {
            self.drop_oldest(MAX_ENTRIES / 2);
        }
        self.entries.push(e);
        self.entries.len() - 1
    }

    /// Drops the oldest `n` entries, but never a pending ask or what follows
    /// it: its member waits on it; indexes held elsewhere move down with them.
    pub(super) fn drop_oldest(&mut self, n: usize) {
        let cut = self.asks.iter().copied().fold(n, usize::min);
        if cut > 0 {
            self.entries.drain(..cut);
            self.tools.retain(|_, i| {
                *i = i.wrapping_sub(cut);
                *i < MAX_ENTRIES
            });
            self.unread.retain_mut(|i| {
                *i = i.wrapping_sub(cut);
                *i < MAX_ENTRIES
            });
            self.opened.retain_mut(|i| {
                *i = i.wrapping_sub(cut);
                *i < MAX_ENTRIES
            });
            self.asks.retain_mut(|i| {
                *i = i.wrapping_sub(cut);
                *i < MAX_ENTRIES
            });
            for t in &mut self.turns {
                t.1 = t.1.and_then(|i| i.checked_sub(cut));
            }
            for r in self.runs.iter_mut().chain(&mut self.live) {
                *r = r.and_then(|i| i.checked_sub(cut));
            }
            self.sel = self.sel.and_then(|s| s.checked_sub(cut));
            self.reading = self.reading.and_then(|r| r.checked_sub(cut));
            self.detail = self.detail.and_then(|(d, s)| d.checked_sub(cut).map(|d| (d, s)));
            self.plan = self.plan.take().and_then(|(i, notes)| Some((i.checked_sub(cut)?, notes)));
        }
    }

    pub(super) fn entry(&mut self, who: &str, agent: Option<usize>, kind: Kind, text: String, detail: String) -> usize {
        let attempt =
            if matches!(kind, Kind::Text | Kind::Thinking | Kind::Tool(_)) && agent.and_then(|i| self.agents.get(i)).is_some_and(|a| a.api_attempt.is_some()) {
                AttemptLine::Pending
            } else {
                AttemptLine::Kept
            };
        self.push(Entry {
            at: now(),
            who: who.to_owned(),
            agent,
            kind,
            text,
            detail,
            ask: None,
            fold: false,
            hidden: false,
            attempt,
            run: 0,
            diff: Vec::new(),
            since: Instant::now(),
            topic: String::new(),
            about: About::default(),
            took: None,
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
        })
    }

    /// What a member's turn did, once it ends: how long, how many tool
    /// calls, the files it changed; none for a turn without a call. Its
    /// detail holds the numbers, then the files, a line each, for tern;
    /// `verb` how it ended: finished, stopped or failed.
    pub(super) fn turn_receipt(&mut self, i: usize, since: Instant, verb: &str) {
        let mut calls = 0;
        let mut files: Vec<&str> = Vec::new();
        for e in
            self.entries.iter().rev().take_while(|e| e.since >= since).filter(|e| e.agent == Some(i) && e.under.is_empty() && matches!(e.kind, Kind::Tool(_)))
        {
            calls += 1;
            let (tool, rest) = e.text.split_once(' ').unwrap_or((&e.text, ""));
            let file = rest.split("  +").next().unwrap_or_default();
            if matches!(tool, "Edit" | "MultiEdit" | "Write" | "NotebookEdit") && !file.is_empty() && !files.contains(&file) {
                files.push(file);
            }
        }
        if calls == 0 {
            return;
        }
        let numbers = format!("{} · {calls} tool call{}", elapsed(since.elapsed()), if calls == 1 { "" } else { "s" });
        let changed = if files.is_empty() {
            String::new()
        } else {
            format!("changed {}", files.iter().rev().map(|f| f.rsplit('/').next().unwrap_or(f)).collect::<Vec<_>>().join(", "))
        };
        let name = self.agents[i].name.clone();
        let text = [format!("@{name} {verb} · {numbers}"), changed.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let ix = self.entry(&name, Some(i), Kind::Info, text, format!("{numbers}\n{changed}"));
        self.entries[ix].topic = if verb == "finished" { "receipt".into() } else { format!("receipt {verb}") };
    }

    pub(super) fn info(&mut self, text: String) {
        self.entry("collab", None, Kind::Info, text, String::new());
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
    pub(super) fn used(&self, name: &str) {
        if let Err(e) = self.hub.write(|s| s.used(name)) {
            crate::log!("collab: counting {name}: {e}");
        }
    }

    /// /uses: what the person used, the most first, then the commands
    /// never used.
    pub(super) fn uses(&mut self) {
        let uses = match self.hub.write(|s| s.uses()) {
            Ok(u) => u,
            Err(e) => return self.error(format!("database error: {e}")),
        };
        let used = uses.iter().map(|(name, n)| format!("{name} {n}")).collect::<Vec<_>>().join(" · ");
        let never: Vec<&str> = COMMANDS.iter().filter_map(|(c, _)| c.split(' ').next()).filter(|c| !uses.iter().any(|(name, _)| name == c)).collect();
        self.info(format!("Used: {used}\nNever used: {}", never.join(", ")));
    }

    /// A notice of collab's own release, as omp's: "update", a newer one
    /// installed; "news", the first start on one, its notes the detail.
    pub(super) fn update_notice(&mut self, topic: &str, text: String, detail: String) {
        let ix = self.entry("collab", None, Kind::Info, text, detail);
        self.entries[ix].topic = topic.into();
    }

    /// The release the background update installed, said once in the stream.
    pub(super) fn announce_update(&mut self) {
        if let Some(v) = crate::cli::update::announce() {
            self.update_notice("update", format!("Update installed · collab {} is ready: /restart to use it", crate::cli::update::shown(v)), String::new());
        }
    }

    pub(super) fn bell(&self) {
        if self.preview.quiet {
            return;
        }
        let mut out = io::stdout();
        let _ = out.write_all(b"\x07");
        let _ = out.flush();
    }

    pub(super) fn error(&mut self, text: String) {
        self.entry("collab", None, Kind::Error, text, String::new());
    }

    /// The last posts before this start, then a rule where it begins: a
    /// restart keeps what was said in sight. False when there
    /// was nothing before.
    pub(super) fn replay(&mut self) -> bool {
        // ↑ walks what was sent before it too
        if let Some(sent) = std::fs::read_to_string(self.paths.data.join(SENT_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()) {
            self.sent = sent;
        }
        // the stream as the last collab left it, the members' work too;
        // none is posted while no collab runs, so its posts
        // are all there are
        let kept = self.paths.data.join(STREAM_FILE).exists();
        if !self.restore() {
            // kept empty: it was cleared, so it starts at the welcome
            if kept {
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
        // A kept stream restores the plan and notice without replaying the
        // notice. Load the verdict state once, not while drawing a card.
        if let Err(e) = self.hub.write(|s| {
            for entry in self.entries.iter_mut().filter(|e| is_plan(e)) {
                if let Some((_, step, _)) = s.plan(entry.post)?
                    && step != "plan.review"
                {
                    let waiting = step == crate::runtime::server::PLAN_WAITS;
                    self.review.formal_plans.insert(entry.post, waiting);
                    if waiting {
                        entry.kind = Kind::Post { to_me: true };
                    }
                }
            }
            Ok::<_, stoolap::Error>(())
        }) {
            crate::log!("collab: could not restore the plans: {e}");
        }
        let ix = self.entry(SYSTEM, None, Kind::Info, "collab started again".into(), String::new());
        self.entries[ix].topic = "restarted".into();
        true
    }

    /// Keeps the stream's last KEPT entries, and what the person sent, for
    /// the next start.
    pub(super) fn keep(&self) -> io::Result<()> {
        std::fs::write(self.paths.data.join(SENT_FILE), serde_json::to_string(&self.sent)?)?;
        let mut out = String::new();
        // a subagent's steps go with its sheet
        let kept = |e: &Entry| e.under.is_empty() && e.attempt == AttemptLine::Kept;
        let from = self.entries.iter().enumerate().rev().filter(|(_, e)| kept(e)).nth(KEPT - 1).map_or(0, |(i, _)| i);
        for (i, e) in self.entries.iter().enumerate().skip(from).filter(|(_, e)| kept(e)) {
            let kept = Kept {
                at: e.at.clone(),
                who: e.who.clone(),
                agent: e.agent.map(|i| self.agents[i].name.clone()),
                kind: e.kind,
                text: e.text.clone(),
                detail: e.detail.clone(),
                fold: e.fold,
                hidden: e.hidden,
                run: e.run,
                diff: e.diff.clone(),
                topic: e.topic.clone(),
                took: e.took,
                post: e.post,
                about: e.about.clone(),
                unread: self.unread.contains(&i),
            };
            out.push_str(&serde_json::to_string(&kept)?);
            out.push('\n');
        }
        std::fs::write(self.paths.data.join(STREAM_FILE), out)
    }

    /// The stream a last collab kept, if any, as it was but nothing live:
    /// an ask unanswered is withdrawn, a call still running failed.
    pub(super) fn restore(&mut self) -> bool {
        let file = self.paths.data.join(STREAM_FILE);
        let Ok(text) = std::fs::read_to_string(&file) else { return false };
        let _ = std::fs::remove_file(&file);
        let mut any = false;
        for mut k in text.lines().filter_map(|l| serde_json::from_str::<Kept>(l).ok()) {
            // a start's own lines come again with this one, not once per
            // restart; what /clear said was for then
            if k.who == SYSTEM && k.kind == Kind::Info && (matches!(k.topic.as_str(), "restarted" | "cleared") || k.text.starts_with("collab for ")) {
                continue;
            }
            let kind = match k.kind {
                Kind::Ask(AskState::Pending) => Kind::Ask(AskState::Withdrawn),
                Kind::Tool(ToolState::Running) => Kind::Tool(ToolState::Failed),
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
            // a subagent's type, from its call's input
            let sub = (matches!(k.kind, Kind::Tool(_)) && (k.text.starts_with("Agent ") || k.text.starts_with("Task ")))
                .then(|| k.detail.split("\n\n── result ──\n").next().and_then(|i| serde_json::from_str::<Value>(i).ok()))
                .flatten()
                .map(|i| (i["subagent_type"].as_str().unwrap_or_default().to_owned(), String::new()));
            // a member's plan, as its last TodoWrite left it
            if let Some(a) = agent.filter(|_| k.text.starts_with("TodoWrite"))
                && let Some(input) = k.detail.split("\n\n── result ──\n").next().and_then(|i| serde_json::from_str::<Value>(i).ok())
            {
                self.agents[a].plan = agents::plan(&input);
            }
            let ix = self.push(Entry {
                at: k.at,
                who: k.who,
                agent,
                kind,
                text: k.text,
                detail: k.detail,
                ask: None,
                fold: k.fold,
                hidden: k.hidden,
                attempt: AttemptLine::Kept,
                run: k.run,
                diff: k.diff,
                since: Instant::now(),
                topic: k.topic,
                about: k.about,
                took: k.took,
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
            });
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
        any
    }

    /// A post from before this start, as `posted` shows it but with nothing
    /// done again: no bell, not unread, no merge, restart or wake.
    pub(super) fn replayed(&mut self, p: crate::store::Recent) {
        let human = self.opts.human.clone();
        let kind = if p.author == human {
            Kind::Mine
        } else if p.author == SYSTEM {
            Kind::Notice
        } else {
            let mut to_me = false;
            for_each_mention(&p.body, |m| to_me |= m == human || m == "all");
            Kind::Post { to_me: to_me || self.answers_mine(&p.body) }
        };
        let text = match kind {
            Kind::Post { .. } => format!("[{}] {}", p.kind, p.body),
            _ => p.body.clone(),
        };
        let ix = self.entry(&p.author, None, kind, text, p.body);
        let e = &mut self.entries[ix];
        e.post = p.id;
        if let Some(at) = p.at {
            e.at = at.with_timezone(&chrono::Local).format("%H:%M").to_string();
        }
        if p.author == SYSTEM {
            e.topic = p.kind;
            e.about = p.about;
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
}
