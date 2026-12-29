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

//! A member's life: its process and shells, its role, rewind and rename.

use std::borrow::Cow;

use super::*;
use crate::runtime::forward;

pub(crate) struct PersonalShellResult<'a> {
    pub(crate) serial: u64,
    pub(crate) command: Cow<'a, str>,
    pub(crate) status: Cow<'static, str>,
    pub(crate) output: &'a str,
    pub(crate) running: bool,
    pub(crate) failed: bool,
    /// Who sees it. None when a result that ended reached no one.
    pub(crate) seen: Option<&'static str>,
    pub(super) elapsed: Duration,
}

/// What to do when sudo found no terminal: in a script the person's `$`
/// command started, collab cannot add -A.
fn sudo_help(output: &str) -> &'static str {
    let output = output.to_ascii_lowercase();
    if output.contains("a terminal is required to read the password") || output.contains("a terminal is required to authenticate") {
        "\nCollab can ask you for the password only when sudo runs with -A. In the script, use `sudo -A`."
    } else {
        ""
    }
}

impl Entry {
    /// A piece of the text a call the model writes shows: a Write's, or
    /// an edit's (`diff`) signed lines.
    pub(super) fn code_piece(&mut self, mut piece: member_types::CallText, diff: bool) {
        if piece.text.is_empty() && !(piece.end && self.live_code.is_some()) {
            return;
        }
        let code = self.live_code.get_or_insert_with(|| Box::new(LiveCode { diff: diff.then(Default::default), ..Default::default() }));
        // Strip controls before masking so they cannot separate a prefix.
        piece.text.retain(|c| !c.is_control() || c == '\n' || c == '\t');
        let before = code.text.len();
        if let Some(lines) = &mut code.diff {
            lines.push(&piece.text, piece.end, &mut code.text);
        } else {
            code.text.push_str(&code.mask.push_owned(piece.text));
            if piece.end {
                code.text.push_str(&code.mask.finish());
            }
        }
        code.newlines += code.text.as_bytes()[before..].iter().filter(|&&b| b == b'\n').count();
    }
}

impl DiffMask {
    /// Adds a piece to `out`: each line once whole, or at the end. A line
    /// around the change only moves the masks on; it is not shown.
    fn push(&mut self, piece: &str, end: bool, out: &mut String) {
        let mut rest = piece;
        while let Some(n) = rest.find('\n') {
            self.line.push_str(&rest[..n]);
            self.whole(out);
            rest = &rest[n + 1..];
        }
        self.line.push_str(rest);
        if end && !self.line.is_empty() {
            self.whole(out);
        }
    }

    fn whole(&mut self, out: &mut String) {
        let line = std::mem::take(&mut self.line);
        // the reader writes the sign, one ASCII byte
        let (sign, text) = line.split_at_checked(1).unwrap_or((&line, ""));
        let masked = self.mask.line(text);
        // the break goes before a line, not after: Tern draws no empty
        // last row, and the text still only grows
        if matches!(sign, "-" | "+") {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(sign);
            out.push_str(&masked);
        }
        self.line = line;
        self.line.clear();
    }
}

impl Entry {
    pub(super) fn interrupt_tool(&mut self, now: Instant) -> bool {
        if self.kind != Kind::Tool(ToolState::Running) {
            return false;
        }
        self.kind = Kind::Tool(ToolState::Interrupted);
        self.live_code = None;
        self.took = Some(now.saturating_duration_since(self.since));
        self.bg = None;
        true
    }
}

impl App {
    /// Member `i`'s kept /context table against the model it runs now: of
    /// it, its context size is the member's, and its tokens while none is
    /// known (a compaction since); of another (a model changed since), it
    /// is gone, and the size unknown until a turn's end gives it.
    pub(super) fn its_model(&mut self, i: usize) {
        let a = &mut self.agents[i];
        match self.usages.get(&a.name) {
            Some(u) if of_its_model(a, u) => {
                (a.told_window, a.window) = (u.window, u.window);
                if a.context == 0 {
                    a.context = u.used;
                }
            }
            Some(_) => {
                self.usages.remove(&a.name);
                let _ = std::fs::remove_file(context_file(&self.paths, &a.name));
                (a.window, a.told_window) = (0, 0);
            }
            None => a.told_window = 0,
        }
    }

    pub(super) fn remove(&mut self, rest: &str) {
        let name = rest.trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.command_reply(format!("/kill @name: @{name} is not a member"));
        };
        self.hub.stop_question_calls(std::slice::from_ref(&self.agents[i].name));
        self.cancel_model_choice(Some(i));
        self.stop_tool_move(i);
        self.withdraw_asks(i);
        self.member_jobs_exited(i);
        self.agents[i].remove();
        // the session it was to go on with, never started
        if self.agents[i].session.is_none()
            && self.agents[i].origin.is_some()
            && let Err(e) = self.hub.write(|s| s.forget_session(name))
        {
            self.error(format!("could not forget @{name}'s session: {e}"));
        }
        crate::runtime::forward::end_member(&self.hub.personal_mcp, name);
        self.held.retain(|(member, id, text)| member != name || !wake::is_question_reply(*id, text));
        if let Err(e) = self.hub.close_member_question(name, &self.opts.human) {
            self.error(format!("could not close @{name}'s question: {e}"));
        }
        self.forget_context_selection(i);
        self.sync_roster();
        // its dropped connection keeps what it held: this takes it
        let gone = self.agents[i].name.clone();
        // a part it gave back in its last turn has no end now
        self.end_parts(&gone, None, false);
        crate::runtime::server::give_back(&self.hub, &gone, &format!("@{gone} is not a member"));
        if let Filter::Agent(f) = self.filter
            && f == i
        {
            self.filter = Filter::All;
        }
        self.command_reply(format!("@{name} stopped and left the group; its worktree stays; /spawn {name} brings it back"));
    }

    /// Starts member `i` on a new conversation, or once its turn ends.
    pub(super) fn clear_member(&mut self, i: usize) {
        self.stop_task_context(i);
        self.stop_tool_move(i);
        let name = self.agents[i].name.clone();
        self.hub.stop_question_calls(std::slice::from_ref(&name));
        self.agents[i].queue.retain(|(id, text)| !wake::is_question_reply(*id, text));
        self.held.retain(|(member, id, text)| member != &name || !wake::is_question_reply(*id, text));
        if let Err(e) = self.hub.close_member_question(&name, &self.opts.human) {
            self.error(format!("could not close @{name}'s question: {e}"));
        }
        if !self.agents[i].clear() {
            return self.command_reply(format!("@{name} starts a new conversation once its turn ends"));
        }
        forward::end_member(&self.hub.personal_mcp, &name);
        if let Err(e) = self.hub.write(|s| s.forget_session(&name)) {
            self.error(format!("could not forget @{name}'s session: {e}"));
        }
        // the old conversation's table is not the new one's
        self.usages.remove(&name);
        self.mcp_cut.remove(&name);
        let _ = std::fs::remove_file(context_file(&self.paths, &name));
        self.command_reply(format!("@{name} starts a new conversation; its tasks, branch and worktree stay"));
    }

    /// Claude member `i` started, its server's tools listed: the person
    /// reads why a tool of theirs is not offered, once; the member reads
    /// with its next message which MCP calls were running when collab
    /// stopped, until it is sent.
    pub(super) fn forwarded_news(&mut self, i: usize) {
        self.forwarded_notes(i);
        let name = self.agents[i].name.clone();
        match self.hub.write(|s| forward::cut(&self.hub.personal_mcp, s, &name)) {
            Ok(open) if open.is_empty() => {}
            Ok(open) => drop(self.mcp_cut.insert(name, open)),
            Err(e) => self.error(format!("could not read @{name}'s MCP calls: {e}")),
        }
    }

    pub(super) fn forwarded_notes(&mut self, i: usize) {
        let name = self.agents[i].name.clone();
        match self.hub.write(|s| s.mcp_notes_take(&name)) {
            Ok(notes) => {
                for note in notes.lines() {
                    self.info(format!("@{name}: {note}"));
                }
            }
            Err(e) => self.error(format!("could not read @{name}'s MCP notes: {e}")),
        }
    }

    /// Sends member `i` what was queued for it. The word about its MCP calls
    /// a restart cut goes with it, and is kept as told only once it was
    /// written to the member.
    pub(super) fn flush_member(&mut self, i: usize) {
        if self.agents[i].clear_due && self.agents[i].status == Status::Idle {
            return self.clear_member(i);
        }
        if self.tool_move_boundary(i) || self.task_context_boundary(i) {
            return;
        }
        let first_move_wake = self.tool_move_session_pending(i);
        let a = &mut self.agents[i];
        let name = a.name.clone();
        let original_wakes = (first_move_wake && a.status == Status::Idle && a.joining.is_none()).then(|| a.queue.clone());
        let by_command = a.harness.features().diff_by_command;
        let cut = self.mcp_cut.get(&name);
        let words: Vec<String> = cut.iter().flat_map(|c| c.iter()).map(|(_, full)| format!("[collab] {}", forward::unknown(full))).collect();
        a.queue.extend(words.iter().map(|w| (0, w.clone())));
        let seen = self.hub.seen(&name);
        let hub = &self.hub;
        let idle = a.status == Status::Idle;
        let sent = self.agents[i].flush_wakes(seen, || server::read_for(hub, &name, by_command), Some(hub));
        if self.agents[i].since.is_some() && !self.surface.unseen_failures.is_empty() {
            self.surface.unseen_failures.remove(&i);
        }
        if idle && self.agents[i].status == Status::Working && !self.agents[i].context_asked {
            forget_suggestion(&mut self.ghosts, &name);
        }
        // not sent now: the word goes with a later message
        let queue = &mut self.agents[i].queue;
        let waits = queue.len();
        queue.retain(|(id, t)| !(*id == 0 && words.contains(t)));
        let unsent = queue.len() < waits;
        match sent {
            // kept as told once written; a failed write leaves the calls
            // open in the store, and its next process is told
            Ok(()) if !words.is_empty() && !unsent => {
                let cut = self.mcp_cut.remove(&name).unwrap_or_default();
                let hub = self.hub.clone();
                self.agents[i].written(Box::new(move |wrote| {
                    if wrote && let Err(e) = hub.write(|s| forward::told(s, &name, &cut)) {
                        crate::log!("collab: could not keep that @{name} was told of its cut MCP calls: {e}");
                    }
                }));
            }
            Ok(()) => {}
            Err(e) => {
                if let Some(wakes) = original_wakes {
                    self.tool_move_wake_failed(i, wakes);
                }
                self.task_context_send_failed(i);
                self.error(format!("could not reach @{name}: {e}"));
            }
        }
    }

    /// A tool call's card `ix` ended with `text`: its state, how long it
    /// took, why it failed, and what its output shows (tests, a diff, CI
    /// jobs, cargo's errors, matches).
    pub(super) fn tool_ended(&mut self, ix: usize, is_error: bool, text: &str) {
        let text = &secrets::mask(text);
        let e = &mut self.entries[ix];
        e.live_code = None;
        e.kind = Kind::Tool(if is_error { ToolState::Failed } else { ToolState::Ok });
        // a failure is worth seeing even after later calls
        e.hidden &= !is_error;
        let waited = *e.took.get_or_insert_with(|| e.since.elapsed());
        if let Some(t) = took(waited) {
            e.text.push_str(" · ");
            e.text.push_str(&t);
        }
        if is_error {
            let why = failure(text);
            if !why.is_empty() {
                e.text.push_str(" → ");
                e.text.push_str(&why);
            }
        }
        e.detail.push_str("\n\n── result ──\n");
        let room = MAX_DETAIL.saturating_sub(e.detail.len());
        let cut = text.floor_char_boundary(room.min(text.len()));
        e.detail.push_str(&text[..cut]);
        let out = shell_output(&e.text, &e.detail);
        e.tests = out.and_then(testrun::TestRun::read);
        e.diffs = out.map(gitdiff::read).unwrap_or_default();
        e.ci = out.filter(|_| e.text.contains("gh ")).and_then(ci::read);
        e.diags = out.filter(|_| e.text.contains("cargo ")).and_then(diags::read);
        e.matches = out.filter(|_| e.text.strip_prefix("Bash ").is_some_and(matches::search)).and_then(matches::Matches::read);
    }

    /// Close calls that can no longer report in this turn. Keep their ids
    /// so results already in flight can fill the cards without moving the end.
    pub(super) fn interrupt_tools(&mut self, agent: usize, exited: bool) {
        self.discard_thought(agent);
        let now = Instant::now();
        for &ix in self.tools.values() {
            let e = &self.entries[ix];
            if e.agent != Some(agent) || e.kind != Kind::Tool(ToolState::Running) {
                continue;
            }
            if !exited && (e.bg.is_some() || self.tools.get(&e.under).is_some_and(|&parent| self.entries[parent].bg.is_some())) {
                continue;
            }
            if self.entries[ix].interrupt_tool(now) {
                self.runs[agent] = None;
            }
        }
    }

    /// Close a background subagent that ended without a report, and its
    /// steps. Keep their ids, as `interrupt_tools` does.
    pub(super) fn interrupt_subagent(&mut self, agent: usize, call: &str) {
        let now = Instant::now();
        if self.tools.get(call).is_none_or(|&ix| self.entries[ix].bg.is_none()) {
            return;
        }
        for (id, &ix) in &self.tools {
            let e = &mut self.entries[ix];
            if e.agent == Some(agent) && (id == call || e.under == call) {
                e.interrupt_tool(now);
            }
        }
    }

    pub(crate) fn is_personal_shell(&self, entry: &Entry) -> bool {
        matches!(entry.kind, Kind::Tool(_)) && entry.agent.is_none() && entry.who == self.opts.human
    }

    pub(crate) fn personal_shell_result(&self, now: Instant) -> Option<PersonalShellResult<'_>> {
        #[derive(serde::Deserialize)]
        struct Args<'a> {
            #[serde(borrow)]
            command: Cow<'a, str>,
        }
        let entry = self.entries.get(self.latest_shell?)?;
        let (args, output) = entry.detail.split_once("\n\n── result ──\n").unwrap_or((&entry.detail, ""));
        let command = serde_json::from_str::<Args<'_>>(args).map_or(Cow::Borrowed(entry.text.as_str()), |args| args.command);
        let elapsed = now.saturating_duration_since(entry.since);
        let (status, output) = match entry.kind {
            Kind::Tool(ToolState::Running) => (format!("Running · {}s", elapsed.as_secs()).into(), output),
            Kind::Tool(ToolState::Ok) => ("Exit 0".into(), output),
            Kind::Tool(ToolState::Failed) => match output.split_once('\n').unwrap_or((output, "")) {
                ("stopped", rest) => ("Stopped".into(), rest),
                (line, rest) if line.starts_with("Exit code ") => (line.replacen("Exit code ", "Exit ", 1).into(), rest),
                _ => ("Failed".into(), output),
            },
            _ => return None,
        };
        let running = entry.kind == Kind::Tool(ToolState::Running);
        let failed = entry.kind == Kind::Tool(ToolState::Failed);
        // whoever reads it is chosen as it ends
        let seen = if running { Some(shell_result::seen_by(self.advised())) } else { self.shell_seen };
        Some(PersonalShellResult { serial: entry.serial, command, status, output, running, failed, seen, elapsed })
    }

    pub(super) fn dismiss_personal_shell(&mut self, expected: Option<u64>) -> bool {
        let Some(serial) = self.latest_shell.map(|ix| self.entries[ix].serial) else { return false };
        if self.surface.shell_dismissed == Some(serial) || expected.is_some_and(|expected| expected != serial) {
            return false;
        }
        self.surface.shell_dismissed = Some(serial);
        true
    }

    /// `$ command`: the person's own shell command, run in the project.
    /// Keep its stream card and the index of the newest command. Its result
    /// wakes no member (`share_shell`).
    pub(super) fn shell(&mut self, cmd: &str) {
        let human = self.opts.human.clone();
        let detail = serde_json::to_string_pretty(&serde_json::json!({ "command": cmd })).unwrap_or_default();
        let ix = self.entry(&human, None, Kind::Tool(ToolState::Running), format!("Bash {cmd}"), detail);
        self.latest_shell = Some(ix);
        self.shell_seen = None;
        let Some(tx) = self.tx.clone() else { return };
        // its errors in order with its output, as a member's shell gives
        // them; in a process group of its own, so /stop $ ends what it started
        let (started, child) = mpsc::channel::<std::process::Child>();
        let (asks, askpass) = (tx.clone(), self.hub.askpass.clone());
        let worker = crate::platform::log::spawn(thread::Builder::new().name("shell".into()), move || {
            let Ok(child) = child.recv() else { return true };
            let pid = child.id();
            let out = child.wait_with_output();
            askpass.end(pid);
            crate::platform::proc::ended(pid);
            let waited = out.is_ok();
            let (ok, text) = match out {
                Ok(o) if o.status.success() => (true, String::from_utf8_lossy(&o.stdout).into_owned()),
                Ok(o) => match o.status.code() {
                    Some(code) => {
                        let out = String::from_utf8_lossy(&o.stdout);
                        (false, format!("Exit code {code}\n{out}{}", sudo_help(&out)))
                    }
                    None => (false, format!("stopped\n{}", String::from_utf8_lossy(&o.stdout))),
                },
                Err(e) => (false, format!("could not run sh: {e}")),
            };
            let _ = tx.send(Ev::Shell(format!("$ {pid}"), ok, text));
            waited
        });
        let worker = match worker {
            Ok(worker) => worker,
            Err(e) => return self.shell_not_started(ix, cmd, &format!("could not start a shell worker: {e}")),
        };
        let mut command = crate::platform::command_shell::personal(cmd);
        command.current_dir(&self.paths.root).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped());
        // Without the helper the command runs all the same, and its sudo says what it lacks.
        if let Err(e) =
            crate::platform::run::get().cli().and_then(|collab| crate::runtime::askpass::offer(&mut command, &self.paths.data, &self.paths.sock, collab))
        {
            crate::log!("a `$` command cannot ask for a password: {e}");
        }
        let line = cmd.to_owned();
        let child = self.hub.askpass.start(&mut command, move |question| _ = asks.send(Ev::Askpass(question, line.clone())));
        let child = match child {
            Ok(c) => c,
            Err(e) => {
                drop(started);
                let _ = worker.join();
                return self.shell_not_started(ix, cmd, &format!("could not run sh: {e}"));
            }
        };
        // held as a member's call is, so the card moves when old entries go;
        // its id names its process group, for /stop $
        let pid = child.id();
        if let Err(mpsc::SendError(mut child)) = started.send(child) {
            self.hub.askpass.end(pid);
            let _ = crate::platform::proc::kill_group(pid);
            let _ = child.wait();
            crate::platform::proc::ended(pid);
            let _ = worker.join();
            return self.shell_not_started(ix, cmd, "the shell worker ended before taking its command");
        }
        self.tools.insert(format!("$ {pid}"), ix);
        self.shells.push(pid);
        self.shell_workers.insert(pid, (worker, cmd.to_owned()));
    }

    fn shell_not_started(&mut self, ix: usize, cmd: &str, why: &str) {
        self.tool_ended(ix, true, why);
        self.shell_seen = self.share_shell(cmd, false, why);
    }

    /// Stop only the live command that the result dock showed.
    pub(crate) fn stop_personal_shell(&mut self, serial: u64) {
        let Some(ix) = self.latest_shell.filter(|&i| self.entries[i].serial == serial && self.entries[i].kind == Kind::Tool(ToolState::Running)) else {
            return;
        };
        if let Some(pid) = self.tools.iter().find(|&(_, &i)| i == ix).and_then(|(call, _)| call.strip_prefix("$ ")?.parse::<u32>().ok())
            && self.shells.contains(&pid)
        {
            self.stop_shell_group(&[pid]);
        }
    }

    /// `/stop $`: the person's running `$` commands end, with what they
    /// started.
    pub(super) fn stop_shells(&mut self) {
        if self.shells.is_empty() {
            return self.command_reply("no command of yours runs".into());
        }
        self.stop_shell_group(&self.shells.clone());
    }

    /// Ends these `$` commands and their questions. A question goes first:
    /// sudo asks again when its helper dies.
    pub(super) fn stop_shell_group(&mut self, shells: &[u32]) {
        for &shell in shells {
            self.askpass_ended(shell);
        }
        self.commands.stopped.extend(shells.iter().map(|pid| format!("$ {pid}")));
        if let Err(e) = crate::platform::proc::kill_groups(shells, true) {
            self.error(format!("could not stop: {e}"));
        }
    }

    /// The loop guard: member `i` finished call `key` with `result`. The
    /// same call with the same result LOOP times in a row is kept for its
    /// hook to refuse once more; another call forgets it, also one kept by
    /// an earlier run of collab. Results are compared without their digits:
    /// a test's run says how long it took.
    pub(super) fn repeated(&mut self, i: usize, key: String, result: &str) {
        let a = &mut self.agents[i];
        let same: String = result.chars().filter(|c| !c.is_ascii_digit()).collect();
        let n = match &a.repeat {
            Some((k, r, n)) if *k == key && *r == same => n + 1,
            _ => 1,
        };
        let name = a.name.clone();
        let kept = match n {
            1 => None,
            n if n == crate::rules::LOOP => Some((key.as_str(), result)),
            _ => {
                a.repeat = Some((key, same, n));
                return;
            }
        };
        if let Err(e) = crate::rules::keep_loop(&self.paths.data, &name, kept) {
            self.error(format!("could not keep @{name}'s loop: {e}"));
        }
        if kept.is_some() {
            let tool = key.split(' ').next().unwrap_or_default();
            self.info(format!("@{name} made the same {tool} call {} times with the same result: its hook refuses it if it comes again", crate::rules::LOOP));
        }
        self.agents[i].repeat = Some((key, same, n));
    }

    /// The mode a Claude member's Move Lines request `request_id` is
    /// answered in: the stricter of the one its hook saw and collab's own
    /// for it; "unknown" when either is not one collab knows.
    pub(super) fn move_mode(&self, i: usize, request_id: &str) -> &'static str {
        let hook = self.hub.moves.hook_mode(&self.agents[i].name, request_id);
        let rank = |m: Option<&str>| match m {
            Some("acceptEdits") => (2, "acceptEdits"),
            Some("auto") => (2, "auto"),
            Some("default") => (1, "default"),
            Some("plan") => (0, "plan"),
            _ => (-1, "unknown"),
        };
        rank(hook.as_deref()).min(rank(Some(self.agents[i].mode(&self.opts)))).1
    }

    /// A member's tool call as a running card.
    pub(super) fn call_entry(&mut self, i: usize, tool: &str, input: &Value) -> usize {
        let name = self.agents[i].name.clone();
        let ix = self.entry(&name, Some(i), Kind::Tool(ToolState::Running), String::new(), String::new());
        self.fill_call(ix, i, tool, input);
        ix
    }

    /// Card `ix` of member `i` shows its call: what it does, and the change
    /// it writes with its "+3 −1", no key in either.
    pub(super) fn fill_call(&mut self, ix: usize, i: usize, tool: &str, input: &Value) {
        let mut s = secrets::mask(&agents::summary(tool, input, &self.agents[i].dir));
        let mut diff = edit_diff(tool, input);
        secrets::mask_lines(diff.iter_mut().map(|(_, l)| l));
        if !diff.is_empty() {
            let count = |m: Mark| diff.iter().filter(|(k, _)| *k == m).count();
            // a Write's "+29", not "+29 −0"; a removal's "−3", not "+0 −3"
            let counts: Vec<String> =
                [("+", count(Mark::Add)), ("−", count(Mark::Del))].into_iter().filter(|(_, n)| *n > 0).map(|(c, n)| format!("{c}{n}")).collect();
            if !counts.is_empty() {
                s = format!("{s}  {}", counts.join(" "));
            }
        }
        // a Move Lines call's summary says all of it but the guard lines
        let detail = if diff.is_empty() && tool != "mcp__collab__move_lines" { serde_json::to_string_pretty(input).unwrap_or_default() } else { String::new() };
        let e = &mut self.entries[ix];
        (e.text, e.detail, e.diff, e.preparing) = (s, secrets::mask(&detail), diff, None);
        e.tool_style = Some(agents::ToolStyle::for_call(tool, input));
        e.live_code = None;
    }

    /// /role @name ROLE: a member's role, set as the Members window's r
    /// sets it; none takes it away. No role or a wrong one: the choices.
    pub(super) fn role(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let choices = "writer, reviewer, advisor, none";
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            if rest.is_empty() {
                return self.command_reply(format!(
                    "/role @name ROLE: one of {choices}. Writers get open tasks first. Reviewers get code reviews first. \
                     Advisors get unaddressed messages, designs and plans first and write no code. Use none to remove a role."
                ));
            }
            return self.command_reply(format!("/role @name ROLE: one of {choices}"));
        };
        match words.next() {
            Some("none") => self.set_role(i, None),
            Some(r) if Role::parse(r).is_some() => self.set_role(i, Role::parse(r)),
            Some(r) => self.command_reply(format!("/role @{name} {r}: not one of {choices}")),
            None => {
                let on = hub::role_of(&self.hub.roles(), &self.agents[i].name).map_or("none", Role::name);
                self.command_reply(format!("@{name} is {on}: /role @{name} ROLE, one of {choices}"))
            }
        }
    }

    /// Sets member `i`'s role (none: takes it away), kept for collab's
    /// next start: collab picks whom it asks by it.
    pub(crate) fn set_role(&mut self, i: usize, role: Option<Role>) {
        let name = self.agents[i].name.clone();
        // kept first: a role not kept is not set, so a restart does not
        // change it back
        let mut roles = self.hub.roles();
        roles.retain(|(n, _)| *n != name);
        roles.extend(role.map(|r| (name.clone(), r)));
        if let Err(e) = self.paths.keep_roles(roles.iter().map(|(n, r)| (n.as_str(), r.name()))) {
            return self.error(format!("could not keep @{name}'s role: {e}"));
        }
        self.hub.set_roles(roles);
        self.hub.report_changed();
        if let Some(role) = role {
            let article = if role == Role::Advisor { "an" } else { "a" };
            self.command_reply(format!("@{name} is {article} {} now", role.name()));
        } else {
            self.command_reply(format!("@{name} has no role now"));
        }
    }

    pub(super) fn rewind(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.command_reply("/rewind @name: that member's messages, to go back to before one".into());
        };
        if !self.agents[i].harness.features().rewind {
            return self.command_reply(format!("@{name}'s program does not support /rewind"));
        }
        if self.agents[i].turns.is_empty() {
            return self.command_reply(format!("@{name} has no message to go back to before yet in this run of collab"));
        }
        match words.next().map(str::parse::<usize>) {
            None => {
                self.rewind_pick.clear();
                self.rewind_ask = None;
                self.panel = Some((Panel::Rewind(i), 0));
            }
            Some(Ok(n)) if (1..=self.agents[i].turns.len()).contains(&n) => {
                let k = self.agents[i].turns.len() - n;
                self.rewind_to(i, k);
            }
            Some(_) => self.command_reply(format!("/rewind @{name} N: N from 1 to {}", self.agents[i].turns.len())),
        }
    }

    /// What member `name` is told after its context is compacted: the
    /// tasks it holds, with what they are accepted on, its own in review,
    /// and the reviews it owes; none when it holds no task and owes no
    /// review: with only its own in review it has nothing to do, and the
    /// note would start a turn for nothing. A review whose check still
    /// runs is not owed yet: collab wakes its reviewer once it passes.
    pub(super) fn compacted_note(&self, name: &str) -> Option<String> {
        let mut held = Vec::new();
        let waits = self.hub.read(|s| s.held(&mut held).and_then(|()| s.waiting_holders())).ok()?;
        held.retain(|h| !waits.contains(&h.id) && !(h.review && h.reviewer.as_deref() == Some(name) && self.hub.checking(h.id)));
        if !held.iter().any(|h| (h.owner == name && !h.review) || (h.review && h.reviewer.as_deref() == Some(name))) {
            return None;
        }
        let mut lines = String::new();
        for h in &held {
            if h.owner == name && !h.review {
                lines.push_str(&format!("\n- task {} is yours: {}", h.id, h.title));
                for c in crate::store::task_criteria(&self.hub.write(|s| s.accept(h.id)).unwrap_or_default()) {
                    lines.push_str(&format!("\n  - accept: {c}"));
                }
            } else if h.owner == name {
                lines.push_str(&format!("\n- task {} is yours, in review by @{}: {}", h.id, h.reviewer.as_deref().unwrap_or("?"), h.title));
            } else if h.review && h.reviewer.as_deref() == Some(name) {
                lines.push_str(&format!("\n- task {} by @{} waits on your review: {}", h.id, h.owner, h.title));
            }
        }
        Some(format!("{}{lines}{}", wake::COMPACTED, wake::COMPACTED_READ))
    }

    /// Goes back to before member `i`'s turn `k`: its process ends, the
    /// next forks its session at the reply before it, with its read back
    /// there too, and is first told what stays done since.
    /// What a rewind to before member i's kth message asks first: the
    /// messages it takes back, that one with them (both front ends).
    pub(crate) fn rewind_question(&self, i: usize, k: usize) -> String {
        let a = &self.agents[i];
        let what = match a.turns.len().saturating_sub(k) {
            0 | 1 => "this one message".to_owned(),
            n => format!("{n} messages: this one and the {} after it", n - 1),
        };
        format!("Take @{} back to before this message? It forgets {what}.", a.name)
    }

    pub(super) fn rewind_to(&mut self, i: usize, k: usize) {
        let name = self.agents[i].name.clone();
        if !self.agents[i].harness.features().rewind {
            return self.command_reply(format!("@{name}'s program does not support /rewind"));
        }
        if self.agents[i].turns.get(k).is_some_and(|t| t.uuid.is_empty()) {
            self.error(format!("@{name} has that message queued for after its turn; rewind once the turn ends"));
            return;
        }
        let Some(turn) = self.agents[i].turns.drain(k..).next() else { return };
        self.stop_tool_move(i);
        let mut held = Vec::new();
        let _ = self.hub.write(|s| s.held(&mut held));
        let tasks: Vec<String> = held.iter().filter(|h| !h.review && h.owner == name).map(|h| format!("\n- task {} is yours: {}", h.id, h.title)).collect();
        let tasks = if tasks.is_empty() { "\nYou hold no task.".to_owned() } else { tasks.concat() };
        let head = server::git(&self.agents[i].dir, &["log", "-1", "--format=%h %s"]).unwrap_or_default();
        let note = format!(
            "[collab] @{} rewound your conversation to just before this message of {}: \"{}\". What you did after it is gone from your memory, not from the group or your worktree:{tasks}\nYour worktree's HEAD is {head}.\n\nThe group's messages since are unread again: call `read`, then go on.",
            self.opts.human,
            turn.at,
            first_line(&turn.text)
        );
        self.hub.rewind_to(&name, turn.seen);
        self.command_reply(format!("@{name} goes back to before its message of {}; its files stay as they are", turn.at));
        let a = &mut self.agents[i];
        a.rewind_at = Some(turn.uuid);
        a.last_reply.clear();
        a.queue.clear();
        if matches!(a.status, Status::NotStarted | Status::Exited) {
            self.tell(i, 0, note);
        } else {
            a.rewound = Some(note);
            a.kill();
        }
    }

    /// /rename @old new: member `old` is `new` from now on, its branch,
    /// worktree, env, tasks, read and session with it. Only
    /// between its turns: its process stops, and its next start goes on
    /// with its conversation under the new name, told so once.
    pub(super) fn rename_member(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        let old = words.next().unwrap_or_default().trim_start_matches('@');
        let new = words.next().unwrap_or_default().trim_start_matches('@');
        if !crate::runtime::hub::valid_name(new) || new == self.opts.human || words.next().is_some() {
            return self.command_reply("/rename @name new: a new name of 1 to 32 of a-z 0-9 _ -, not yours".into());
        }
        let Some(i) = agents::find(&self.agents, old).filter(|&i| !self.agents[i].removed) else {
            return self.command_reply(format!("/rename @{old} {new}: @{old} is not a member"));
        };
        if agents::find(&self.agents, new).is_some() {
            return self.command_reply(format!("@{new} is a member here, or was: /spawn {new} brings it back"));
        }
        if matches!(self.agents[i].status, Status::Working | Status::Asking) || self.tool_move_session_pending(i) {
            return self.command_reply(format!("@{old} is in a turn: /stop @{old} or wait for it to end, then /rename again"));
        }
        // what would still go to the old name
        match self.hub.rename_held(old) {
            Ok(None) => {}
            Ok(Some(why)) => return self.command_reply(format!("/rename @{old}: {why}; rename it once that is done")),
            Err(e) => return self.error(format!("database error: {e}")),
        }
        // one left unfinished is the next start's to finish
        match self.paths.pending_rename() {
            Ok(None) => {}
            Ok(Some((o, n))) => return self.command_reply(format!("the rename of @{o} to @{n} is not finished: /restart finishes it, then /rename again")),
            Err(e) => return self.error(format!("could not rename @{old}: {e}")),
        }
        // a collab stopped from here on finishes it at its next start: onto
        // nothing of another's
        if let Err(e) = worktree::rename_free(&self.paths, new)
            // Register members that never ran. On restart the old row
            // tells finish_rename that the database move has not run yet.
            .and_then(|()| self.hub.write(|s| s.join(old)).map(drop).map_err(|e| e.to_string()))
            .and_then(|()| {
                self.stop_tool_move(i);
                self.paths.begin_rename(old, new).map_err(|e| e.to_string())
            })
        {
            return self.error(format!("could not rename @{old}: {e}"));
        }
        // undone whole, the record goes; else the next start finishes it
        let undone = |paths: &Paths, back: Result<(), String>, e: String| match back {
            Ok(()) => {
                paths.end_rename();
                format!("could not rename @{old}: {e}")
            }
            Err(b) => format!("could not rename @{old}: {e}; nor undo it: {b}; /restart finishes it"),
        };
        // its process runs as the old name, in the old worktree: ended
        // before that moves, as Windows moves no directory a process is
        // in; a rename that fails leaves it to start on its next message
        self.member_jobs_exited(i);
        let a = &mut self.agents[i];
        a.kill();
        a.forget_process();
        a.status = Status::NotStarted;
        let dir = match worktree::rename_tree(&self.paths, old, new) {
            Ok(dir) => dir,
            // what it moved before it failed, moved back: none of it is
            // another's (rename_free), so whatever is under `new` is its
            Err(e) => {
                let back = worktree::finish_tree(&self.paths, new, old);
                return self.error(undone(&self.paths, back, e));
            }
        };
        if let Err(e) = self.hub.rename_member(old, new) {
            let back = worktree::finish_tree(&self.paths, new, old);
            return self.error(undone(&self.paths, back, e.to_string()));
        }
        // the next start's members, picks and roles under the new name, or
        // none of it: a restart then finds one name everywhere
        let named = |n: &str| if n == old { new.to_owned() } else { n.to_owned() };
        let members: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| named(&a.name)).collect();
        let picks = self.agents.iter().map(|a| a.pick(if a.name == old { new } else { &a.name }));
        // the hub's roles already carry the new name
        let roles = self.hub.roles();
        let keep_roles = |paths: &Paths, roles: &[(String, Role)]| paths.keep_roles(roles.iter().map(|(n, r)| (n.as_str(), r.name())));
        // its plan mode marker first: a stop after it finds the rename's
        // record, and the next start moves the rest
        let kept = self
            .paths
            .move_planning(old, new)
            .and_then(|()| self.paths.keep_members(&members))
            .and_then(|()| self.paths.keep_picks(picks))
            .and_then(|()| keep_roles(&self.paths, &roles));
        if let Err(e) = kept {
            // the marker, members and picks as they are, under the old
            // name, kept again: one of them may have been written;
            // the roles, written last and whole, were not
            let members: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| a.name.clone()).collect();
            let back = self
                .hub
                .undo_rename_member(old, new)
                .map_err(|e| e.to_string())
                .and_then(|()| worktree::finish_tree(&self.paths, new, old))
                .and_then(|()| self.paths.move_planning(new, old).map_err(|e| e.to_string()))
                .and_then(|()| self.paths.keep_members(&members).map_err(|e| e.to_string()))
                .and_then(|()| self.paths.keep_picks(self.agents.iter().map(|a| a.pick(&a.name))).map_err(|e| e.to_string()));
            return self.error(undone(&self.paths, back, format!("keeping the members: {e}")));
        }
        self.paths.end_rename();
        let a = &mut self.agents[i];
        new.clone_into(&mut a.name);
        a.dir = dir;
        a.renamed_from = Some(old.to_owned());
        for card in self.questions.iter_mut().filter(|card| card.member == old) {
            new.clone_into(&mut card.member);
        }
        agents::keep_renamed(&self.paths, old, new);
        rename_context(&self.paths, old, new);
        self.rename_stopped_jobs(old, new);
        if let Some(u) = self.usages.remove(old) {
            self.usages.insert(new.to_owned(), u);
        }
        if let Some(c) = self.mcp_cut.remove(old) {
            self.mcp_cut.insert(new.to_owned(), c);
        }
        self.sync_roster();
        if let Err(e) =
            self.hub.post(SYSTEM, "join", &format!("@{old} is now @{new}: its branch is {}; its tasks and reviews went with it", worktree::branch(new)))
        {
            self.error(format!("database error: {e}"));
        }
        self.command_reply(format!("@{old} is now @{new}; it goes on with its conversation on its next message"));
    }
}
