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

//! What the person sends: a message, the slash commands, /btw and restart.

use super::*;
mod review;
pub(super) use review::ReviewDraft;

/// Why a group of one cannot delegate plan approval: the command's answer,
/// and the Tasks sheet's line where its button would be.
pub(super) const ONE_MEMBER: &str = "No other member can review a plan. Delegation does not replace user approval in a one-member group.";

pub(super) fn task_criteria(text: &str) -> String {
    text.lines().map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n")
}

/// A leading `$` and space opens the person's shell, not the group.
pub(super) const SHELL_PREFIX: &str = "$ ";

pub(super) fn shell_command(text: &str) -> Option<&str> {
    text.strip_prefix(SHELL_PREFIX).map(str::trim)
}

#[derive(Default)]
pub(crate) struct State {
    /// The /btw threads still running when the group closes.
    pub(super) side_runs: Vec<SideWork>,
    task_wait_stop: Option<Arc<AtomicBool>>,
    pub(super) quick: super::quick::State,
    /// Tool IDs ended by /stop $. On Windows their exit code does not say why.
    pub(super) stopped: HashSet<String>,
    /// When a requested restart began waiting for members to finish.
    pub(super) waited: Option<Instant>,
    pub(super) skill_menu: std::cell::RefCell<super::skill_commands::Menu>,
    pub(super) web: Option<browser_link::Link>,
    pub(super) local_files: Option<Control>,
    review_draft: Option<review::Selection>,
}

impl State {
    pub(super) fn with_web(web: Option<browser_link::Link>, local_files: Option<Control>) -> Self {
        Self { web, local_files, ..Self::default() }
    }

    pub(super) fn is_attachment(&self, path: &Path) -> bool {
        self.web.as_ref().is_some_and(|web| web.is_attachment(path)) || self.local_files.as_ref().is_some_and(|local| local.is_attachment(path))
    }
}

impl App {
    fn browser_sites(&mut self, text: &str) {
        use crate::runtime::browser_approval;

        let result = if text.is_empty() {
            browser_approval::saved(&self.hub, &|| false).map(|origins| {
                if origins.is_empty() { "No saved browser site approvals.".into() } else { format!("Saved browser site approvals:\n{}", origins.join("\n")) }
            })
        } else if let Some(url) = text.strip_prefix("revoke ") {
            crate::browser::Origin::parse(url.trim()).map_err(str::to_owned).and_then(|origin| {
                browser_approval::revoke(&self.hub, &origin)
                    .map(|removed| if removed { format!("Revoked site approval for {origin}.") } else { format!("No saved site approval for {origin}.") })
                    .map_err(|e| format!("Could not revoke site approval: {e}"))
            })
        } else {
            Err("Use /browser-sites to list approvals or /browser-sites revoke ORIGIN to remove one.".into())
        };
        match result {
            Ok(line) => self.command_reply(line),
            Err(why) => self.error(why),
        }
    }

    pub(super) fn submit(&mut self, text: &str) {
        self.submit_text(text, true);
    }

    pub(super) fn submit_text(&mut self, text: &str, reply_in_inbox: bool) {
        if Provider::is_return_address(text) {
            self.error(harness::sign_in::CLOSED_ADDRESS.into());
            return;
        }
        if let Some(command) = shell_command(text) {
            if !command.is_empty() {
                self.record_submission(text.trim_end());
                self.shell(command);
            }
            return;
        }
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.record_submission(text);
        let human = self.opts.human.clone();
        let (cmd, rest) = text.split_once(' ').map_or((text, ""), |(c, r)| (c, r.trim()));
        if !self.tern && rest.is_empty() && self.open_member_command(cmd) {
            return;
        }
        match cmd {
            "/quit" | "/exit" => {
                self.logout_stop.store(true, Ordering::Relaxed);
                self.quit = true;
            }
            "/login" if rest == "antigravity" => self.command_reply(setup::antigravity_login_help()),
            "/login" if rest == "claude" => self.command_reply("Claude Code: run `claude` in a terminal and sign in there.".into()),
            "/login" if rest == "others" => match crate::platform::paths::collab_home() {
                Ok(home) => {
                    self.cancel_model_choice(None);
                    self.other_endpoints = Some(other_endpoints::Window::new(home, self.tern && crate::platform::run::get().recording));
                }
                Err(error) => self.error(error.to_string()),
            },
            "/login" => match Provider::typed(rest) {
                Some(provider) => self.open_sign_in(provider),
                None => self.command_reply("Sign-in help: /login antigravity, /login claude, /login openai, or /login others.".into()),
            },
            "/logout" => self.logout(rest),
            "/uses" => self.uses(),
            "/status" => self.panel = self.open_models(),
            "/browser-sites" => self.browser_sites(rest),
            "/spend" | "/usage" | "/cost" => self.open_spend(),
            "/check" => self.load_project_check(true),
            "/web" => self.request_browser(),
            "/tape" => self.tape = true,
            "/restart" => self.restart(),
            "/pause" => self.pause(true),
            "/resume" => self.pause(false),
            "/rename" => self.rename(rest),
            // the stream starts over at the welcome, and every member on a new
            // conversation; spend and activity stay
            "/clear" => {
                // each word exactly @all or @member, else no one is cleared
                let member = |n: &str| n == "all" || self.agents.iter().any(|a| !a.removed && a.name == n);
                let named: Option<Vec<String>> = rest.split_whitespace().map(|w| w.strip_prefix('@').filter(|n| member(n)).map(str::to_owned)).collect();
                let Some(named) = named else {
                    return self.command_reply("/clear: the stream, the board and every member; /clear @name or @all: members only".into());
                };
                // no new conversation remembers a task the old one held; one
                // in review is finished work and stays
                let mut dropped = Vec::new();
                if named.is_empty() {
                    let note = format!("@{human} cleared the board with /clear");
                    // the tasks stay: so do the conversations and the stream
                    let result = self.hub.write(|s| {
                        let (after, _, _) = s.last_ids()?;
                        s.drop_unfinished(&note, &mut dropped)?;
                        Ok::<_, stoolap::Error>(after)
                    });
                    let after = match result {
                        Ok(after) => after,
                        Err(e) => return self.error(format!("/clear cleared nothing: dropping the unfinished tasks failed: {e}")),
                    };
                    self.inbox_history.after = after;
                    self.inbox_history.unread.clear();
                    self.reset_inbox_search();
                    if !dropped.is_empty() {
                        self.surface.web_tasks.get_mut().clear();
                        self.hub.report_changed();
                    }
                    // a task held again keeps the commit it was done at, and
                    // that commit's check may still run: its end wakes no one
                    for &id in &dropped {
                        self.hub.forget_done_at(id);
                        self.hub.forget_change(id);
                        self.hub.forget_check(id);
                    }
                }
                for i in 0..self.agents.len() {
                    let a = &self.agents[i];
                    if !a.removed && (named.is_empty() || named.iter().any(|n| n == "all" || *n == a.name)) {
                        self.clear_member(i);
                    }
                }
                // the members' notes go with the stream: one under the
                // welcome says it all
                if named.is_empty() {
                    self.drop_oldest(self.entries.len());
                    self.restore_open_questions();
                    let text = format!(
                        "Cleared: every member starts a new conversation, after its turn if it is in one. \
                         Dropped {} unfinished task{}; the tasks table keeps them. Tasks in review, finished tasks, branches, worktrees and spend stay. \
                         /clear @name clears one member and keeps the stream and the board.",
                        dropped.len(),
                        if dropped.len() == 1 { "" } else { "s" }
                    );
                    self.update_notice("cleared", text, String::new());
                    // the branches as git has them now, not at the last 15 s
                    // read: read off the screen, then said under the notice
                    self.clear_reads = Some(false);
                    self.refresh_git();
                }
            }
            // both screens list them in a panel
            "/help" => self.panel = Some((Panel::Keys, 0)),
            "/recap" => self.recap(true),
            "/copy" => {
                self.copy_pick.clear();
                self.panel = Some((Panel::Copy, 0));
            }
            "/task" if rest.is_empty() => self.command_reply(format!("/task title adds a task now. {TASK_FOLLOWS_USAGE} {TASK_AT_USAGE}")),
            "/quick" if rest.is_empty() => self.command_reply("Use /quick TEXT to give a small task to a writer.".into()),
            "/quick" => self.submit_quick(rest, human),
            // the user sees everything, so is never behind
            "/task" => {
                let (follows, rest) = match followed(rest) {
                    Ok(read) => read,
                    Err(usage) => return self.command_reply(usage.into()),
                };
                let (due, title) = match scheduled(rest, chrono::Local::now()) {
                    Ok(Some((at, who, title))) => {
                        if let Some(w) = who
                            && agents::find(&self.agents, w).is_none()
                        {
                            return self.command_reply(format!("@{w} is not a member"));
                        }
                        (Some((at, who)), title)
                    }
                    Ok(None) => (None, rest),
                    Err(e) => return self.command_reply(e),
                };
                match self.hub.add_task_wait(title, &human, None, follows, &[], i64::MAX, due, None, &mut String::new(), None, || false) {
                    Ok(Ok(_)) => {}
                    Ok(Err(why)) => self.command_reply(why),
                    Err(e) => self.error(format!("database error: {e}")),
                }
            }
            "/poll" => self.poll(rest),
            // alone, the polls put off with Esc come back; with a poll's id
            // alone, that one's card (once put off, none came back)
            "/vote" if rest.trim().is_empty() => self.put_off.clear(),
            "/vote" if let Ok(id) = rest.trim().parse::<i64>() => {
                self.put_off.remove(&id);
                self.poll_at = (id, 0);
            }
            "/vote" => {
                let mut it = rest.splitn(3, ' ');
                let (Some(Ok(id)), Some(choice), Some(why)) = (it.next().map(str::parse::<i64>), it.next(), it.next().map(str::trim).filter(|w| !w.is_empty()))
                else {
                    return self.command_reply("/vote 3 option why: the why too, as members give".into());
                };
                let mut out = String::new();
                match self.vote(id, choice, why, &mut out) {
                    Ok(_) => self.command_reply(out),
                    Err(e) => self.error(format!("database error: {e}")),
                }
            }
            "/plan-delegate" => {
                let mut words = rest.split_whitespace();
                match (words.next().and_then(|n| n.trim_start_matches('#').parse::<i64>().ok()).filter(|&n| n > 0), words.next(), words.next()) {
                    (Some(task), action @ (None | Some("revoke")), None) => self.change_plan_delegation(task, action.is_some()),
                    _ => self.command_reply("Use /plan-delegate N to delegate plan approval. Use /plan-delegate N revoke to take it back.".into()),
                }
            }
            "/review" => {
                self.send_review(text);
            }
            "/keep" => {
                let Ok(id) = rest.trim().trim_start_matches('#').parse::<i64>() else {
                    return self.command_reply("/keep 12: the message's number".into());
                };
                let said = match self.hub.write(|s| s.toggle_kept(id)) {
                    Ok(None) => return self.command_reply(format!("no message #{id}")),
                    Ok(Some(true)) => format!("@{human} keeps #{id} as a standing decision: every member's brief carries it from its next start"),
                    Ok(Some(false)) => format!("@{human} no longer keeps #{id} as a standing decision"),
                    Err(e) => return self.error(format!("database error: {e}")),
                };
                if let Err(e) = self.hub.notice_to("keep", &said, None, About::default()) {
                    self.error(format!("database error: {e}"));
                }
            }
            "/export" => self.export(rest.trim()),
            "/assign" => self.assign(rest),
            "/task-edit" | "/task-drop" | "/task-reopen" => self.task_edit_command(cmd, rest),
            "/task-wait" => self.task_wait_command(rest),
            "/merge" => self.merge(rest, None),
            "/spawn" => self.spawn(rest),
            "/kill" => self.remove(rest),
            "/rewind" => self.rewind(rest),
            "/model" => self.model(rest),
            "/effort" => self.effort(rest),
            "/fast" => self.speed(harness::Speed::Fast, rest),
            "/ultrafast" => self.speed(harness::Speed::Ultrafast, rest),
            "/role" => self.role(rest),
            "/btw" => self.btw(rest),
            "/stop" if rest == "$" => self.stop_shells(),
            "/stop" => {
                if matches!(rest, "" | "@all")
                    && let Some(link) = &mut self.commands.web
                {
                    link.stop_pairing();
                    if !self.surface.browser {
                        link.cancel();
                    }
                }
                let mut named = Vec::new();
                for_each_mention(rest, |n| named.push(n.to_owned()));
                if named.is_empty() {
                    return self.command_reply("/stop @name or /stop @all".into());
                }
                self.stop_named(&named);
            }
            "/compact" => {
                let mut named = Vec::new();
                for_each_mention(rest, |n| named.push(n.to_owned()));
                if named.is_empty() {
                    return self.command_reply(
                        "/compact @name or /compact @all. Antigravity must advertise /compact. Collab does not compact Antigravity automatically.".into(),
                    );
                }
                for i in 0..self.agents.len() {
                    if named.iter().any(|n| n == "all" || *n == self.agents[i].name)
                        && let Err(e) = self.agents[i].compact()
                    {
                        let name = self.agents[i].name.clone();
                        self.error(format!("could not reach @{name}: {e}"));
                    }
                }
            }
            "/context" => {
                let mut named = Vec::new();
                for_each_mention(rest, |n| named.push(n.to_owned()));
                // tern: the Context picker at once, on the member named or
                // the first, which is asked as it is picked; the terminal's
                // too when no one is named
                let mut members = self.agents.iter().filter(|a| !a.removed);
                let pick = match named.first() {
                    Some(n) => members.find(|a| a.name == *n),
                    None => members.next(),
                };
                if let Some(name) = pick.filter(|_| self.tern || named.is_empty()).map(|a| a.name.clone()) {
                    self.panel = Some((Panel::Context, 0));
                    return self.pick_context(&name, true);
                }
                let Some(i) = named.first().and_then(|n| self.agents.iter().position(|a| !a.removed && a.name == *n)) else {
                    return self.command_reply("/context @name: what fills that member's context".into());
                };
                let name = self.agents[i].name.clone();
                match self.agents[i].status {
                    Status::NotStarted | Status::Exited => self.command_reply(format!("@{name} is not running: it has no context")),
                    // not a failure to reach it: Codex says no categories, only a size
                    _ if !self.agents[i].harness.features().context => {
                        self.command_reply(format!("@{name}'s program does not say what fills its context, only how much: see its facts"))
                    }
                    _ => {
                        if let Err(e) = self.agents[i].ask_context(agents::ContextFor::Person) {
                            self.error(format!("could not reach @{name}: {e}"));
                        }
                    }
                }
            }
            // a path (tern's pasted screenshot) is a message, not a command
            _ if cmd.starts_with('/') && !cmd[1..].contains('/') => self.command_reply(format!("unknown command {cmd}; /help lists them")),
            _ => {
                let urgent = text.strip_prefix('!');
                let body = urgent.unwrap_or(text);
                // An explicit plan verdict already names its target. Other
                // replies in My messages quote the post they answer.
                let reply = match self.approve_written_plan(body) {
                    Some(Ok(reply)) => Some(reply),
                    Some(Err(reason)) => return self.info(reason),
                    None => reply_in_inbox.then(|| self.replying()).flatten().map(|e| {
                        let to = self.open_question(e.post).map_or(e.who.as_str(), |q| q.asker.as_str());
                        hub::reply(to, e.post, &e.detail, &human, body)
                    }),
                };
                let sent = reply.as_deref().unwrap_or(body);
                if let Some(id) = self.post_text_id(sent, reply.is_some(), None)
                    && let Some(urgent) = urgent
                {
                    let mut named = Vec::new();
                    hub::for_each_addressed(urgent, |n| named.push(n.to_owned()));
                    if !named.is_empty() {
                        self.delivery.steer_wakes.insert(id, named);
                    }
                }
            }
        }
    }

    pub(super) fn post_text(&mut self, sent: &str, replied: bool, skill: Option<&str>) -> bool {
        self.post_text_id(sent, replied, skill).is_some()
    }

    fn post_text_id(&mut self, sent: &str, replied: bool, skill: Option<&str>) -> Option<i64> {
        let human = &self.opts.human;
        let id = match self.hub.post(human, "say", sent) {
            Ok(id) => id,
            Err(e) => {
                self.error(format!("database error: {e}"));
                return None;
            }
        };
        if let Some(skill) = skill {
            self.delivery.skill_wakes.insert(id, skill.to_owned());
        }
        if let Err(e) = server::wait_answered(&self.hub, human, id, sent) {
            self.error(format!("could not update task waits: {e}"));
        }
        self.refresh_open_questions();
        if replied {
            // answered: Tern's middle window may go back
            self.surface.held = None;
            self.surface.task_wait_reply = None;
        }
        Some(id)
    }

    pub(super) fn record_submission(&mut self, text: &str) {
        self.surface.reset_recall();
        // the person is here: no recap comes for what they see now
        self.recap.disarm();
        // what Esc was put off for is written: the polls put off come back,
        // as Claude Code's question stays till it is answered
        if !self.tern {
            self.put_off.clear();
        }
        if self.sent.last().is_none_or(|l| l != text) {
            if self.sent.len() == SENT {
                self.sent.remove(0);
            }
            self.sent.push(text.to_owned());
        }
        let cmd = text.split_once(' ').map_or(text, |(c, _)| c);
        if cmd == "$" || COMMANDS.iter().any(|(c, _)| c.split(' ').next() == Some(cmd)) {
            self.used(cmd);
        }
        self.command_ran(cmd);
    }

    /// No other member runs to review a plan.
    pub(super) fn alone(&self) -> bool {
        self.agents.iter().filter(|a| !a.removed).take(2).count() < 2
    }

    pub(super) fn change_plan_delegation(&mut self, task: i64, revoke: bool) {
        if !revoke && self.alone() {
            return self.command_reply(ONE_MEMBER.into());
        }
        match self.hub.change_plan_delegation(task, revoke) {
            // the board does not change: the Tasks sheet reads the roots again
            Ok(true) => self.delegated.borrow_mut().0.clear(),
            Ok(false) if revoke => self.command_reply(format!("Task {task} has no delegation to revoke.")),
            Ok(false) if self.hub.read(|s| s.plan_delegation(task)).unwrap_or(false) => {
                self.command_reply(format!("Task {task} already has delegated plan approval."))
            }
            Ok(false) => self.command_reply(format!("Task {task} is not an active root task.")),
            Err(e) => self.error(format!("Could not change plan approval for task {task}: {e}")),
        }
    }

    fn approve_written_plan(&mut self, text: &str) -> Option<Result<String, String>> {
        let (author, reply) = text.strip_prefix('@')?.split_once(' ')?;
        let (id, verdict) = reply.trim_start().strip_prefix("re://")?.split_once(char::is_whitespace)?;
        let verdict = verdict.trim();
        if !matches!(verdict, "approved" | "approved.") && !verdict.strip_prefix("approved:").is_some_and(|note| !note.trim().is_empty()) {
            return None;
        }
        let id = id.parse().ok()?;
        let crate::store::PlanState { author: owner, step, .. } = self.hub.read(|s| s.parsed_plan(id)).ok().flatten()?;
        if owner != author {
            return None;
        }
        if let Some(reason) = step.closed_message() {
            return Some(Err(reason));
        }
        (step == crate::store::PlanStep::User).then(|| {
            let mut text = text.to_owned();
            if self.plan_followup(id, true, &mut text) { Ok(text) } else { Err(format!("Plan #{id} could not be settled.")) }
        })
    }

    /// Adds a member while the group runs, on its own model if given (an
    /// "openai/…" one runs codex); it starts on its first message.
    pub(super) fn spawn(&mut self, rest: &str) {
        let typed: Vec<&str> = rest.split_whitespace().collect();
        if let Some(at) = typed.iter().position(|w| *w == "--resume") {
            return self.spawn_resume(&typed, at);
        }
        self.sign_read();
        let mut words = typed.into_iter();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let model = words.next();
        if let Some(provider) = model.and_then(sign_in_choice) {
            self.open_sign_in(provider);
            return;
        }
        if let Some(provider) = model.and_then(Provider::for_model)
            && self.needs_sign_in(provider)
        {
            self.open_sign_in(provider);
            return;
        }
        if !valid_name(name) || name == self.opts.human || words.next().is_some() || model.is_some_and(|m| m == "default" || !self.knows_model(m)) {
            // its sign-in buttons: those needed now, a provider's id each
            self.sign_read();
            let ids = self.sign_in_rows().map(|p| p.id()).collect::<Vec<_>>().join(" ");
            let ix = self.entry(
                SYSTEM,
                None,
                Kind::Info,
                format!(
                    "/spawn name [MODEL] [--resume [SESSION]]: a name of 1 to 32 of a-z 0-9 _ -, not yours; a model of {}. \
                     --resume goes on with a copy of a Claude Code session of this folder; with no SESSION it lists them.",
                    models_shown(false)
                ),
                ids,
            );
            self.entries[ix].topic = "spawn models".into();
            return;
        }
        match agents::find(&self.agents, name) {
            Some(i) if !self.agents[i].removed => return self.command_reply(format!("@{name} is already a member")),
            // its session goes on: /model switches what it runs on
            Some(_) if model.is_some() => return self.command_reply(format!("/spawn {name} brings it back on its own model; /model @{name} then switches it")),
            Some(i) => {
                // /kill forgot the session it was to go on with
                if let (None, Some(origin)) = (&self.agents[i].session, &self.agents[i].origin)
                    && let Err(e) = self.hub.write(|s| s.save_origin(name, origin))
                {
                    return self.error(format!("could not keep @{name}'s session: {e}"));
                }
                self.agents[i].removed = false;
                self.agents[i].status = Status::NotStarted;
            }
            None => self.add_member(name, model, None),
        }
        self.sync_roster();
        self.command_reply(format!("@{name} is a member; it starts on its first message"));
        self.warn_api_window(model);
    }

    /// Member `name` is new, on `model` if given. With `origin`, it goes on
    /// with a copy of that session, in the folder the session began in.
    pub(super) fn add_member(&mut self, name: &str, model: Option<&str>, origin: Option<&str>) {
        let dir = if origin.is_some() { self.paths.root.clone() } else { worktree::workdir_for(&self.paths, name, Some(&self.hub)) };
        let mut a = Agent::new(name, dir, origin.map(str::to_owned), None);
        a.model = model.map(typed);
        a.harness = harness::Kind::of(a.model.as_deref().or(self.opts.model.as_deref()));
        self.agents.push(a);
        self.keep_picks();
        self.turns.push((false, None));
        self.runs.push(None);
        self.live.push(None);
        self.live_masks.push(Default::default());
        self.thoughts.push(Default::default());
    }

    /// /btw @name QUESTION: a fork of the member's session answers it in
    /// the background; the answer comes as `Ev::Btw`. /btw @name alone
    /// forgets the member's side thread.
    pub(super) fn btw(&mut self, rest: &str) {
        let (name, question) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let name = name.trim_start_matches('@');
        let question = question.trim();
        let usage = || {
            format!(
                "/btw @name QUESTION: a fork answers without tools; the member and group do not see it. \
                 It keeps the last {} side exchanges; /btw @name alone forgets them.",
                agents::SIDE,
            )
        };
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.command_reply(usage());
        };
        if question.is_empty() {
            let a = &mut self.agents[i];
            if a.side.is_empty() {
                return self.command_reply(usage());
            }
            a.side.clear();
            let name = a.name.clone();
            return self.command_reply(format!("@{name}'s side questions are forgotten: the next /btw starts afresh"));
        }
        // a side question is a request too: none past the plan's usage limit
        if self.agents[i].limited {
            let name = self.agents[i].name.clone();
            return self.command_reply(format!("@{name} waits for Retry after the ChatGPT plan's usage limit: no side question goes until then"));
        }
        let side = match self.agents[i].side_question(&self.paths, &self.opts, question) {
            Ok(Some(run)) => run,
            Ok(None) => return self.command_reply(format!("@{name} has no conversation yet to ask aside")),
            Err(e) => return self.error(format!("could not ask @{name} aside: {e}")),
        };
        let Some(tx) = self.tx.clone() else { return };
        let name = self.agents[i].name.clone();
        self.command_reply(format!("asking @{name} aside: {question}"));
        let question = question.to_owned();
        let hub = self.hub.clone();
        // the close waits for it: its process ends with collab
        self.commands.side_runs.retain(|run| !run.thread.is_finished());
        let stop = Arc::new(AtomicBool::new(false));
        let (worker_stop, worker_name) = (stop.clone(), name.clone());
        if let Ok(thread) = crate::platform::log::spawn(thread::Builder::new().name("btw".into()), move || {
            let answer = side.run(hub.stop_flag(), &worker_stop).map_err(|e| e.to_string());
            let _ = tx.send(Ev::Btw(worker_name, question, answer));
        }) {
            self.commands.side_runs.push(SideWork { name, stop, thread });
        }
    }

    /// The account's usage limits as a call left them, each kept by its
    /// name, as an event may carry only some; one that turns from allowed
    /// is said once, as a card.
    pub(super) fn take_limits(&mut self, limits: Vec<member_types::Limit>) {
        for mut l in limits {
            let was = self.limits.iter().position(|o| o.name == l.name);
            let antigravity = l.name.starts_with(ANTIGRAVITY_LIMIT);
            let previous = was.map(|w| &self.limits[w]).filter(|old| {
                // The first quota read of the new week can already be above the threshold.
                !(antigravity && old.resets > 0 && l.resets > old.resets && old.resets <= chrono::Utc::now().timestamp())
            });
            if let Some(old) = previous
                && antigravity
                && old.status == "rejected"
                && l.status == "allowed_warning"
            {
                l.status.clone_from(&old.status);
            }
            let changed = previous.is_none_or(|old| old.status != l.status);
            if l.status != "allowed" && changed {
                let state = if l.status == "rejected" { "is reached".to_owned() } else { format!("is {:.0}% used", l.used * 100.0) };
                // a card: its share and whether it is reached in
                // the detail, for its bar and its tone
                let mut text = format!("The account's {} usage limit {state}", limit_name(&l.name));
                if let Some(at) = resets_at(l.resets, chrono::Local::now()) {
                    use std::fmt::Write as _;
                    let _ = write!(text, " · resets {at}");
                }
                let ix = self.entry("collab", None, Kind::Info, text, format!("{} {}", l.used, l.status));
                self.entries[ix].topic = "limit".into();
            }
            match was {
                Some(w) => self.limits[w] = l,
                None => self.limits.push(l),
            }
        }
    }

    /// A side question's answer: the member's, marked btw, then what it
    /// cost; a turn that ended without one (it reached for a tool) says so.
    /// An answer joins the member's side thread.
    pub(super) fn btw_answer(&mut self, name: &str, question: String, answer: Result<harness::SideAnswer, String>) {
        let i = agents::find(&self.agents, name);
        let (text, cost, cached) = match answer {
            // an empty answer says the plan's usage too
            Ok(harness::SideAnswer::Text { text, cost, cached, limits }) => {
                self.take_limits(limits);
                if text.trim().is_empty() {
                    return self.error(format!("@{name} gave no side answer (no answer)"));
                }
                (text, cost, cached)
            }
            Ok(harness::SideAnswer::Empty(why)) => return self.error(format!("@{name} gave no side answer ({why})")),
            // the plan's usage limit holds the member as a turn's does: a
            // failed line with Retry, and nothing sent until then
            Ok(harness::SideAnswer::PlanLimit(e)) => {
                let Some(i) = i else { return self.error(format!("@{name}'s side answer failed: {e}")) };
                self.agents[i].limited = true;
                self.events.retries.remove(name);
                // its text is the question: Retry asks it again aside
                let ix = self.entry(name, Some(i), Kind::Info, question, format!("{e}; collab sends @{name} nothing until you choose Retry"));
                self.entries[ix].topic = "btw failed".into();
                return;
            }
            Err(e) => return self.error(format!("@{name}'s side answer failed: {e}")),
        };
        if let Some(i) = i {
            self.agents[i].side_answer(question, text.to_owned());
        }
        self.entry(name, i, Kind::Text, format!("**btw** {text}"), String::new());
        let cost = match cost {
            Some(harness::SideCost::Usd(usd)) => format!("${usd:.2}, "),
            Some(harness::SideCost::Unknown) => format!("{}, ", spend::PRICE_UNKNOWN),
            None => String::new(),
        };
        self.command_reply(format!("@{name}'s side answer: {cost}{}k tokens read from its cache; not in its conversation", cached / 1000));
    }

    pub(super) fn remove(&mut self, rest: &str) {
        let name = rest.trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.command_reply(format!("/kill @name: @{name} is not a member"));
        };
        self.hub.stop_question_calls(std::slice::from_ref(&self.agents[i].name));
        self.cancel_model_choice(Some(i));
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

    /// Takes back the person's post `id` that waits in members' queues:
    /// out of them, out of the group, and a line in the stream for it.
    /// Only while no member has it: none got it idle, none read it in the
    /// group. Its text is back in the composer, to mend, over
    /// a draft written meanwhile.
    pub(super) fn unsend(&mut self, id: i64) {
        if !self.cancellable(id) {
            return self.info("cancel: a member has it already".into());
        }
        for a in &mut self.agents {
            a.queue.retain(|(about, _)| *about != id);
        }
        self.held.retain(|(_, about, _)| *about != id);
        if let Err(e) = self.hub.unpost(id, &self.opts.human) {
            return self.info(format!("cancel: {e}"));
        }
        if self.refresh_open_questions() {
            self.restore_open_questions();
        }
        if let Some(e) = self.entries.iter_mut().rev().find(|e| e.post == id && e.kind == Kind::Mine) {
            let first = e.text.lines().next().unwrap_or_default();
            e.text = format!("taken back: {}", cut(first, 80));
            e.kind = Kind::Info;
            // always back to mend; a draft written meanwhile stays under it
            let taken = std::mem::take(&mut e.detail);
            let text = if self.input.is_empty() { taken } else { format!("{taken}\n{}", self.input.text()) };
            self.input.set(text);
        }
    }

    /// Whether the person's post `id` reached no member yet.
    pub(crate) fn cancellable(&self, id: i64) -> bool {
        !self.delivery.reached.contains(&id) && self.agents.iter().all(|a| self.hub.seen(&a.name) < id)
    }

    pub(super) fn stop_named(&mut self, named: &[String]) {
        if let Some(web) = &mut self.commands.web {
            web.stop_attachment();
            if named.iter().any(|n| n == "all") {
                web.stop_pairing();
            }
        }
        if let Some(local) = &self.commands.local_files {
            local.file_event(FileEvent::Cancel);
        }
        self.hub.stop_question_calls(named);
        if named.iter().any(|n| n == "all") {
            self.hub.stop_pr_poll();
            self.stop_branch_read();
            self.surface.inbox_search.stop();
            self.stop_task_search();
        }
        if named.iter().any(|n| n == "all" || Some(n.as_str()) == self.branch_pick.strip_prefix("m:")) {
            self.stop_branch_preview(true);
        }
        self.hub.stop_checks(named);
        self.hub.stop_fills(named);
        self.hub.stop_report(named);
        self.hub.stop_idle_tasks(named);
        if named.iter().any(|n| n == "all") {
            self.commands.quick.stop();
        }
        self.idle.disarm();
        self.interrupt(named);
    }

    pub(super) fn interrupt(&mut self, named: &[String]) {
        let all = named.iter().any(|n| n == "all");
        for run in &self.commands.side_runs {
            if all || named.contains(&run.name) {
                run.stop.store(true, Ordering::Release);
            }
        }
        if all {
            if let Some(stop) = &self.commands.task_wait_stop {
                stop.store(true, Ordering::Release);
            }
            self.surface.performance_stop = self.surface.performance_stop.wrapping_add(1);
            self.cancel_model_choice(None);
            self.stop_session_read();
            for who in self.merges.as_ref().map(server::Merges::stop).unwrap_or_default() {
                self.info(server::stopped(&who));
            }
            self.sign_in = None;
            self.other_endpoints = None;
            self.logout_stop.store(true, Ordering::Relaxed);
            self.picker.stop_external_models();
            self.stop_antigravity_quota();
            self.stop_codex_limits();
        }
        for i in 0..self.agents.len() {
            if all || named.contains(&self.agents[i].name) {
                self.stop_task_context(i);
                if !all {
                    self.cancel_model_choice(Some(i));
                }
                crate::runtime::grant::revoke(&self.hub.moves, &self.hub.personal_mcp, &self.agents[i].name);
                self.hub.held_calls.clear(&self.agents[i].name);
                if !all && self.agents[i].harness.features().billing == harness::Billing::Quota {
                    self.stop_antigravity_quota();
                }
                if let Err(e) = self.agents[i].interrupt() {
                    let name = self.agents[i].name.clone();
                    self.error(format!("could not interrupt @{name}: {e}"));
                } else if self.agents[i].stopped {
                    self.finish_member_job_outputs(i);
                    self.interrupt_tools(i, false);
                }
                self.remove_sign_in_waiter(i);
            }
        }
    }

    /// Starts collab again. When collab is built from this project, the
    /// new build is made first: the restart comes when it succeeds.
    pub(super) fn restart(&mut self) {
        self.sign_in = None;
        if self.building {
            return self.command_reply("/restart: the build is running; the restart follows it".into());
        }
        // the person's own /restart does not wait for a member's
        self.asked = None;
        if !self.build(true) {
            self.restart = true;
            self.quit = true;
        }
    }

    /// A member asked to restart: as /restart, but once built it waits
    /// for every member's turn to end. A second ask meanwhile is the same.
    pub(super) fn restart_asked(&mut self, who: &str) {
        if self.asked.is_some() || self.building || self.waiting {
            return;
        }
        self.asked = Some(who.to_owned());
        if !self.build(false) {
            self.waiting = true;
            self.hub.set_restarting(true);
        }
    }

    /// Restarts a waiting member's restart once no member is mid-turn; one
    /// that waits past RESTART_WAIT gives up, and what it held goes now.
    /// Its start and its give-up each say whose turns it waits for.
    pub(crate) fn restart_if_idle(&mut self) {
        if !self.waiting {
            return;
        }
        let busy = || self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking));
        if busy().next().is_none() {
            self.restart = true;
            self.quit = true;
            return;
        }
        if self.commands.waited.is_some_and(|since| since.elapsed() < RESTART_WAIT) {
            return;
        }
        // "@alice 4m, @bob 12s": no parentheses, which a notice's card reads as a task's title
        let turns = busy().map(|a| format!("@{} {}", a.name, elapsed(a.since.map_or(Duration::ZERO, |s| s.elapsed())))).collect::<Vec<_>>().join(", ");
        let wait = elapsed(RESTART_WAIT);
        let who = self.asked.clone().unwrap_or_default();
        if self.commands.waited.is_none() {
            self.commands.waited = Some(Instant::now());
            let body = format!(
                "@{who} your restart waits for these turns to end, each with its time so far: {turns}. collab gives the restart up after it waits {wait}."
            );
            let _ = self.hub.notice_to("restart", &body, None, About::of(&who, None, Some("restart.wait")));
            return;
        }
        self.waiting = false;
        self.hub.set_restarting(false);
        self.commands.waited = None;
        self.asked = None;
        let body = format!(
            "@{who} your restart waited {wait} and was given up. These turns did not end, each with its time so far: {turns}. collab goes on as it is. Call restart again after these turns end."
        );
        // the notice comes to the stream as the group's; the screen's own line only when it is not kept
        if let Err(e) = self.hub.notice_to("restart", &body, Some(&who), About::of(&who, None, Some("restart.giveup"))) {
            self.info(format!("the restart waited {wait} for {turns} and was given up; its notice to @{who} was not kept: {e}"));
        }
        // under a pause what was held waits on for /resume
        if !self.paused {
            self.deliver_held();
        }
    }

    /// Sends members what was held for them, in order, then wakes each
    /// idle member a background job's end waits for.
    pub(super) fn deliver_held(&mut self) {
        for (name, about, text) in std::mem::take(&mut self.held) {
            if let Some(i) = agents::find(&self.agents, &name) {
                self.tell(i, about, text);
            }
        }
        for i in 0..self.agents.len() {
            if let Err(e) = self.agents[i].wake_jobs() {
                let name = self.agents[i].name.clone();
                self.error(format!("could not reach @{name}: {e}"));
            }
        }
        self.flush_task_contexts();
    }

    /// /pause: members end the turns under way, and nothing new is sent to
    /// any of them; /resume sends what came meanwhile.
    pub(super) fn pause(&mut self, on: bool) {
        if !on {
            self.hub.report_changed();
            self.hub.resume_idle_tasks();
        }
        match (on, self.paused) {
            (true, true) => self.command_reply("/pause: already paused; /resume sends the members what waits".into()),
            (false, false) => self.command_reply("/resume: not paused".into()),
            (true, false) => {
                self.paused = true;
                self.hub.set_paused(true);
                self.command_reply("paused: members end the turns under way; nothing new goes to them until /resume".into());
            }
            (false, true) => {
                self.paused = false;
                self.hub.set_paused(false);
                let n = self.held.len();
                self.command_reply(format!("resumed: {n} held message(s) go to the members"));
                // a waiting restart keeps them for after it
                if !self.waiting {
                    self.deliver_held();
                }
            }
        }
        if !on && !self.waiting {
            self.resume_quick();
        }
    }

    /// Starts building collab when it is this project's own build: Ev::Built
    /// reports the end. Returns false when there is nothing to build.
    fn build(&mut self, requested: bool) -> bool {
        if self.project_control.is_some() {
            return false;
        }
        let Some(tx) = self.tx.clone().filter(|_| own_build(&self.paths.root).is_some()) else {
            return false;
        };
        self.building = true;
        let text = "/restart: building (cargo build --release); collab restarts when it is done".into();
        if requested {
            self.command_reply(text)
        } else {
            self.info(text)
        }
        let root = self.paths.root.clone();
        let spawned = thread::Builder::new().name("build".into()).spawn(move || {
            let out = std::process::Command::new("cargo").args(["build", "--release"]).current_dir(&root).output();
            let r = match out {
                Ok(o) if o.status.success() => Ok(()),
                Ok(o) => Err(String::from_utf8_lossy(&o.stderr).into_owned()),
                Err(e) => Err(format!("running cargo: {e}")),
            };
            let _ = tx.send(Ev::Built(r));
        });
        if let Err(e) = spawned {
            self.building = false;
            self.asked = None;
            self.error(format!("/restart: could not start the build: {e}"));
        }
        true
    }

    /// Names the session: kept in `.collab/`, set as the terminal's title,
    /// and given to each member's Claude Code session when it next starts.
    fn rename(&mut self, name: &str) {
        if name.starts_with('@') {
            return self.rename_member(name);
        }
        if name.is_empty() {
            let session = self.opts.name.as_ref().map_or_else(|| "No session name set.".to_owned(), |n| format!("Session name: {n}"));
            self.command_reply(format!("{session}\n/rename <title> sets the session name. /rename - clears it.\n/rename @ann bea renames member @ann to @bea between turns. Its conversation, tasks, branch and worktree go with it."));
            return;
        }
        // the person's name taken away: the members name the session by
        // its work again, else it is collab
        if name == "-" {
            let _ = std::fs::remove_file(self.paths.data.join(NAME_FILE));
            self.opts.name = None;
            self.checked = None;
            self.command_reply("This session has no name of yours now: the members name it by their work, else it is collab.".into());
            return;
        }
        if let Err(e) = std::fs::write(self.paths.data.join(NAME_FILE), name) {
            self.error(format!("saving the name: {e}"));
            return;
        }
        self.set_terminal_title(name);
        name.clone_into(&mut self.surface.title);
        self.opts.name = Some(name.to_owned());
        self.command_reply(format!("This session is now {name}. Members' Claude Code sessions take the name when they next start (/restart)."));
    }

    /// /export: every message, or task N's thread (the notices about it and
    /// the posts that name it), as markdown in the data's exports/, to keep
    /// or share a session.
    fn export(&mut self, rest: &str) {
        let task = match rest.trim_start_matches('#') {
            "" => None,
            n => match n.parse::<i64>() {
                Ok(id) => match self.hub.write(|s| s.task(id)) {
                    Ok(Some((_, _, title, _))) => Some((id, title)),
                    Ok(None) => return self.command_reply(format!("there is no task {id}")),
                    Err(e) => return self.error(format!("database error: {e}")),
                },
                Err(_) => {
                    return self.command_reply(
                        "/export 12 saves task 12's notices and posts that name it to a Markdown file in the data directory; /export alone saves every message."
                            .into(),
                    );
                }
            },
        };
        let mut all = Vec::new();
        if let Err(e) = self.hub.write(|s| s.recent(i64::MAX, &mut all)) {
            return self.error(format!("database error: {e}"));
        }
        let now = chrono::Local::now();
        let name = match &task {
            Some((id, _)) => format!("task-{id}-{}.md", now.format("%Y%m%d-%H%M%S")),
            None => format!("stream-{}.md", now.format("%Y%m%d-%H%M%S")),
        };
        let (md, n) =
            export_md(&all, task.as_ref().map(|(id, t)| (*id, t.as_str())), &self.paths.root.display().to_string(), &now.format("%Y-%m-%d %H:%M").to_string());
        let dir = self.paths.data.join("exports");
        let path = dir.join(name);
        match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, md)) {
            Ok(()) => self.command_reply(format!("wrote {n} message{} to {}", if n == 1 { "" } else { "s" }, path.display())),
            Err(e) => self.error(format!("could not write {}: {e}", path.display())),
        }
    }

    fn task_edit_command(&mut self, cmd: &str, rest: &str) {
        use crate::runtime::hub::PersonTaskChange::*;
        let (id, text) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let Some(id) = id.trim_start_matches('#').parse::<i64>().ok().filter(|id| *id > 0) else {
            return self.command_reply(format!("{cmd} <task id>"));
        };
        let change = match cmd {
            "/task-drop" => Drop(text),
            "/task-reopen" => Reopen(text),
            _ => {
                let (title, rest) = text.split_once('\n').unwrap_or((text, ""));
                let (title, rest) = if title.trim() == "--" { ("", text) } else { (title, rest) };
                let title = Some(title.trim()).filter(|title| !title.is_empty());
                let (separator, criteria) = rest.split_once('\n').unwrap_or((rest, ""));
                let accept = (separator.trim() == "--").then(|| task_criteria(criteria));
                if (!rest.is_empty() && accept.is_none()) || (title.is_none() && accept.is_none()) {
                    return self.command_reply("Use /task-edit <task id> [title]. To replace criteria, add -- on its own line above the new criteria.".into());
                }
                return self.change_person_task(id, Edit { title, accept: accept.as_deref() });
            }
        };
        self.change_person_task(id, change);
    }

    fn change_person_task(&mut self, id: i64, change: crate::runtime::hub::PersonTaskChange<'_>) {
        match self.apply_person_task_change(id, change, (None, None)) {
            Ok(Ok(reply) | Err(reply)) => self.command_reply(reply),
            Err(e) => self.error(format!("Could not change task {id}: {e}")),
        }
    }

    pub(super) fn apply_person_task_change(
        &mut self,
        id: i64,
        change: crate::runtime::hub::PersonTaskChange<'_>,
        base: (Option<&str>, Option<&str>),
    ) -> stoolap::Result<Result<String, String>> {
        let drop = matches!(change, crate::runtime::hub::PersonTaskChange::Drop(_));
        let result = if base == (None, None) {
            self.hub.person_task_change(id, &self.opts.human, change)
        } else {
            self.hub.person_task_change_from(id, &self.opts.human, change, base)
        };
        if drop && matches!(result, Ok(Ok(_))) {
            use crate::runtime::server::{parts_finished, task_wait_closed};
            if let Err(e) = task_wait_closed(&self.hub, id).and_then(|()| parts_finished(&self.hub, &self.paths.root, id)) {
                self.error(format!("Task {id} was dropped. Could not notify waiting tasks: {e}"));
            }
        }
        result
    }

    fn task_wait_command(&mut self, rest: &str) {
        use crate::store::TaskWait;
        let mut words = rest.split_whitespace();
        let usage = "Use /task-wait N to release, /task-wait N M to wait for task M, or /task-wait N reply Q to hold for the answer to #Q until release.";
        let Some(id) = words.next().and_then(|n| n.parse().ok()) else { return self.command_reply(usage.into()) };
        let Some(wait) = (match (words.next(), words.next(), words.next()) {
            (None, None, None) => Some(None),
            (Some(n), None, None) => n.parse().ok().map(|n| Some(TaskWait::Task(n))),
            (Some("reply"), Some(q), None) => q.parse().ok().map(|question| Some(TaskWait::HeldReply { question, reply: None })),
            _ => None,
        }) else {
            return self.command_reply(usage.into());
        };
        if self.commands.task_wait_stop.is_some() {
            return self.command_reply("A task wait is already being checked. Use /stop @all to stop it.".into());
        }
        if matches!(wait, Some(TaskWait::Task(_))) {
            let Some(tx) = self.tx.clone() else { return self.command_reply("Open the group to check a task dependency.".into()) };
            let (hub, root, person) = (self.hub.clone(), self.paths.root.clone(), self.opts.human.clone());
            let stop = Arc::new(AtomicBool::new(false));
            let worker_stop = stop.clone();
            match crate::platform::log::spawn(std::thread::Builder::new().name("task wait".into()), move || {
                let result = server::person_task_wait(&hub, &root, &person, id, wait, || worker_stop.load(Ordering::Acquire)).map_err(|e| e.to_string());
                let _ = tx.send(Ev::TaskWaitChanged(id, result));
            }) {
                Ok(_) => self.commands.task_wait_stop = Some(stop),
                Err(e) => self.error(format!("Could not check the wait for task {id}: {e}")),
            }
            return;
        }
        let result = server::person_task_wait(&self.hub, &self.paths.root, &self.opts.human, id, wait, || false).map_err(|e| e.to_string());
        self.task_wait_changed(id, result);
    }

    pub(super) fn task_wait_changed(&mut self, id: i64, result: Result<Result<bool, String>, String>) {
        self.commands.task_wait_stop = None;
        match result {
            Ok(Ok(true)) => self.command_reply(format!("Changed the wait for task {id}.")),
            Ok(Ok(false)) => self.command_reply(format!("The wait for task {id} is unchanged.")),
            Ok(Err(reason)) => self.command_reply(reason),
            Err(e) => self.error(format!("Could not change the wait for task {id}: {e}")),
        }
    }

    pub(super) fn assign(&mut self, rest: &str) {
        let mut parts = rest.split_whitespace();
        let (Some(id), Some(who)) = (parts.next().and_then(|s| s.parse::<i64>().ok()), parts.next().and_then(|s| s.strip_prefix('@'))) else {
            return self.command_reply("/assign <task id> @name".into());
        };
        let Some(a) = agents::find(&self.agents, who) else {
            return self.command_reply(format!("@{who} is not a member"));
        };
        // in a turn: that turn stays with the task it had
        let busy = matches!(self.agents[a].status, Status::Working | Status::Asking).then_some("assign.busy");
        let mut title = String::new();
        let trial = self.task_context_enabled(a);
        // An idle assignment already starts at a boundary. For an assignment
        // made in a turn, there is no proof the member will stop that work.
        let first = (trial && busy.is_none()).then(harness::claude::FirstTurn::generate).and_then(Result::ok);
        let claimed = self.hub.write(|s| {
            if trial {
                let fresh = first.as_ref().map(|f| (store::task_context::StartIds { session: f.session_id(), message: f.message_id() }, None));
                s.claim_with_task_context(id, who, &mut title, fresh)
            } else {
                s.claim(id, who, &mut title).map(|refused| (refused, false))
            }
        });
        match claimed {
            Ok((None, staged)) => {
                if staged {
                    self.arm_task_context(a);
                }
                let human = self.opts.human.clone();
                // its actor and task: the assigned member's part opens as
                // with a claim, live and at a start
                let about = About::of(who, Some(id), busy);
                if busy.is_some() {
                    self.delivery.assigned.push((who.to_owned(), id, None));
                }
                let _ = self.hub.post_about(&human, "assign", &format!("@{who} task {id} is yours: {title}"), &about);
            }
            Ok((Some(Refusal::NoSuchTask), _)) => self.command_reply(format!("there is no task {id}")),
            Ok((Some(Refusal::Held { status, owner, .. }), _)) => {
                self.command_reply(format!("task {id} is {status}{}", owner.map(|o| format!(" by @{o}")).unwrap_or_default()))
            }
            Err(e) => self.error(format!("database error: {e}")),
        }
    }

    /// `/poll question | option | option`, or `/poll close 3`.
    fn poll(&mut self, rest: &str) {
        let human = self.opts.human.clone();
        let mut out = String::new();
        let done = if let Some(id) = rest.strip_prefix("close ").and_then(|n| n.trim().parse::<i64>().ok()) {
            self.hub.close_poll(id, &human, true, &mut out).map(|_| ())
        } else {
            // None of these is added anyway: two others at least
            let parts: Vec<&str> = rest.split('|').map(str::trim).filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case(crate::runtime::hub::NONE)).collect();
            let [question, options @ ..] = parts.as_slice() else { return self.command_reply("/poll question | option | option".into()) };
            if options.len() < 2 {
                return self.command_reply("/poll question | option | option: two options at least".into());
            }
            // the person sees everything, so is never behind
            self.hub.open_poll(&human, question, options, i64::MAX, &mut out).map(|_| out.clear())
        };
        match done {
            Ok(()) if !out.is_empty() => self.command_reply(out),
            Ok(()) => {}
            Err(e) => self.error(format!("database error: {e}")),
        }
    }

    /// Fast-forwards the main checkout to a member's branch, as
    /// `server::merge` does, on the merge worker's thread; `merged` takes
    /// what came of it. `notice` is a ready notice's commit, as
    /// `server::merge` takes it.
    pub(super) fn merge(&mut self, rest: &str, notice: Option<&str>) {
        let Some(who) = rest.strip_prefix('@').filter(|w| !w.is_empty() && !w.contains(' ')) else {
            return self.command_reply("/merge @name".into());
        };
        match &self.merges {
            Some(merges) => merges.queue(who, notice),
            None => {
                let merged = server::merge(&self.hub, &self.paths, who, notice);
                self.merged(who, merged, notice.is_none());
            }
        }
    }

    /// A merge ended: what only the screen knows follows, the group's cost
    /// and a big context compacted.
    pub(super) fn merged(&mut self, who: &str, merged: server::Merged, requested: bool) {
        let reply = if requested { App::command_reply } else { App::info };
        match merged {
            server::Merged::Done { task, left, on_main } => {
                if on_main && let Some(link) = &mut self.commands.web {
                    link.main_merged(&self.paths.root);
                }
                // it stays with the merged task as its group cost
                let group = self.spent_since_merge();
                if let Some(task) = task {
                    let _ = self.hub.add_metric(task, SYSTEM, "group cost", group, Some("$"), None, None);
                }
                if left {
                    reply(self, format!("{} has commits after the one marked ready; they were not merged", worktree::branch(who)));
                }
                // its work is in: a big context is compacted, so each later
                // call reads less
                if let Some(i) = agents::find(&self.agents, who)
                    && compacts(self.agents[i].context, self.agents[i].window, COMPACT_AT)
                    && above_floor(self.agents[i].context, self.agents[i].floor)
                    && let Err(e) = self.agents[i].compact_automatically()
                {
                    self.error(format!("could not reach @{who}: {e}"));
                }
            }
            server::Merged::Not(why) if why.is_empty() => {}
            server::Merged::Not(why) => reply(self, why),
            server::Merged::Failed(why) => self.error(why),
        }
    }
}
